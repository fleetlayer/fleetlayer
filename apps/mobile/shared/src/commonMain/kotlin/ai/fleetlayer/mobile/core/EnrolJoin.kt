package ai.fleetlayer.mobile.core

import kotlinx.coroutines.delay
import kotlinx.serialization.json.Json

/**
 * What the screens give a phone joining a person's chain (sc-10755, the new device N): the person's answers. Each
 * suspends until they answer.
 */
interface JoinHost {
    /** Whether to join this person's chain; `handle` is the plane's word for them, only when it's fit to show. */
    suspend fun join(person: String, handle: String?): Boolean

    /**
     * Shows `numbers` to type on the device that's already theirs; answers the confirmation that device shows once
     * they match, as typed ([Enrol.readConfirmation]), or null when the person stops.
     */
    suspend fun confirmation(numbers: List<Int>): Int?

    /** The step it's on, to show (joining, waiting for the other device, checking the chain). */
    fun step(step: JoinStep) {}
}

enum class JoinStep { JOINING, WAITING, PROVING, CHECKING }

/** How a join ended. */
sealed class JoinOutcome {
    /** On the chain, read back and checked from its first link, with the device token its login key signed in for. */
    data class Joined(val joined: EnrolJoined, val chain: String, val token: String, val device: String) : JoinOutcome() {
        override fun toString(): String = "Joined(chain=$chain, device=$device)"
    }

    /** Not joined: what to tell the person. `keep`: the key proved a link and the chain couldn't be read, so keep it. */
    data class NotJoined(val words: String, val keep: Boolean = false) : JoinOutcome()
}

/**
 * N's whole run over the relay, as the command line's `fleetlayer plane chain join` runs it: join with the code, ask
 * the person, the SAS, the confirmation, the proof, then sign in with the new login key and read the chain. What the
 * relay says never decides it: the chain does.
 *
 * `plane` and `root` are this phone's own pins (never the plane's word), `device` the chain device it offers (its new
 * chain key and login key, made in the Secure Enclave or StrongBox), `sign` and `signLogin` their signers (one Face ID
 * prompt for both).
 */
class EnrolJoinRun(
    private val transport: Transport,
    private val plane: String,
    private val root: String,
    private val roots: List<PlaneRootState>,
    private val device: ChainDevice,
    private val sign: EnrolSigner,
    private val signLogin: EnrolSigner?,
    private val crypto: PlaneRootCrypto,
    private val now: () -> Long,
    private val retryEvery: Long = 2_000,
) {
    private class Relay(val transport: Transport, val id: String, val token: String) {
        var after = 0L

        suspend fun post(m: EnrolMessage): TransportResponse? = EnrolRelay.post(id, m, token)?.let { transport.send(it) }

        /** The other side's next message; its cancel, or the relay's ending, ends it here. */
        suspend fun next(): EnrolMessage {
            while (true) {
                val r = transport.send(EnrolRelay.read(id, after, token) ?: throw Enrol.unexpected("a bad enrolment"))
                if (r.status != 200) throw Stop(EnrolRelay.refusal(r.status, r.body.decodeToString(), joining = false).words)
                val read = RelayRead.parse(r.body.decodeToString(), after)
                after = read.last(after)
                read.messages.firstOrNull()?.let { (seq, m) ->
                    after = seq
                    if (m is EnrolMessage.Cancel) throw Stop(cancelWords(m.code, m.reason))
                    return m
                }
                read.ended?.let { throw Stop(cancelWords(it.code ?: "", it.reason)) }
            }
        }

        /** Waits until the relay says it ended (E has put the link on the chain, or stopped); never decides anything. */
        suspend fun ended() {
            repeat(4) {
                val r = EnrolRelay.read(id, after, token)?.let { runCatching { transport.send(it) }.getOrNull() } ?: return
                if (r.status != 200) return
                val read = runCatching { RelayRead.parse(r.body.decodeToString(), after) }.getOrNull() ?: return
                after = read.last(after)
                if (read.ended != null) return
            }
        }

        suspend fun end() {
            EnrolRelay.end(id, token)?.let { runCatching { transport.send(it) } }
        }
    }

    private class Stop(val words: String) : Exception(words)

    suspend fun run(code: String, host: JoinHost): JoinOutcome {
        val joinRequest = EnrolRelay.join(code) ?: return JoinOutcome.NotJoined("That isn't a code: it's ten letters and digits, like ABCDE-FGHIJ.")
        host.step(JoinStep.JOINING)
        val answer = transport.send(joinRequest)
        if (answer.status != 200) return JoinOutcome.NotJoined(EnrolRelay.refusal(answer.status, answer.body.decodeToString(), joining = true).words)
        val join = try {
            EnrolmentJoin.fromJson(Json.parseToJsonElement(answer.body.decodeToString()))
        } catch (_: Exception) {
            return JoinOutcome.NotJoined("The fleet's answer didn't make sense. Start again.")
        }
        val relay = Relay(transport, join.id, join.token)
        if (!host.join(join.person, EnrolRelay.handleShown(join.handle))) {
            relay.end()
            return JoinOutcome.NotJoined("Not joined: nothing was sent.")
        }
        var side: EnrolNew? = null
        try {
            val (n, start) = EnrolNew.start(EnrolTarget(plane, root, join.person), device, crypto)
            side = n
            relay.sends(start)
            host.step(JoinStep.WAITING)
            relay.sends(n.accepted(relay.next() as? EnrolMessage.Accept ?: throw n.wrongMessage()))
            val numbers = n.theirKey(relay.next() as? EnrolMessage.Key ?: throw n.wrongMessage())
            val typed = host.confirmation(numbers) ?: run {
                n.end()
                throw EnrolEnded("m.user", "stopped on this phone")
            }
            relay.sends(n.confirmed(typed))
            n.theirMacs(relay.next() as? EnrolMessage.Mac ?: throw n.wrongMessage())
            val link = relay.next() as? EnrolMessage.Link ?: throw n.wrongMessage()
            host.step(JoinStep.PROVING)
            relay.sends(n.toProve(link, sign, signLogin))
            host.step(JoinStep.CHECKING)
            relay.ended()
            return onChain(n, link.link.chain ?: return JoinOutcome.NotJoined("The other device's link names no chain.", keep = false))
        } catch (e: EnrolEnded) {
            side?.let { n -> runCatching { relay.post(e.cancel(n.transactionId)) } }
            relay.end()
            return JoinOutcome.NotJoined(cancelWords(e.code, null))
        } catch (e: Stop) {
            side?.end()
            relay.end()
            return JoinOutcome.NotJoined(e.words)
        }
    }

    private suspend fun Relay.sends(m: EnrolMessage) {
        val r = post(m) ?: throw Enrol.unexpected("a message too big to send")
        if (r.status != 200) throw Stop(EnrolRelay.refusal(r.status, r.body.decodeToString(), joining = false).words)
    }

    /** Sign in with the new login key, read the chain and look for the link N proved: a few tries while E finishes. */
    private suspend fun onChain(n: EnrolNew, chain: String): JoinOutcome {
        var last: JoinOutcome = JoinOutcome.NotJoined("The fleet didn't answer, so this phone can't tell whether it joined. Its key is kept: try again later.", keep = true)
        repeat(5) { i ->
            if (i > 0) delay(retryEvery)
            last = try {
                lookOnce(n, chain) ?: return@repeat
            } catch (e: kotlin.coroutines.cancellation.CancellationException) {
                throw e
            } catch (_: Exception) {
                // No answer from the fleet: look again.
                return@repeat
            }
            if (last is JoinOutcome.Joined) return last
        }
        return last
    }

    /** One look: Joined, NotJoined (the plane refused the key, or the chain lacks the link), or null (no answer yet). */
    private suspend fun lookOnce(n: EnrolNew, chain: String): JoinOutcome? {
        val login = device.login ?: device.key
        val signer = if (device.login != null) signLogin ?: return JoinOutcome.NotJoined("This phone has no login key.") else sign
        val asked = transport.send(ChainSignIn.challenge(chain, login.kid))
        when (asked.status) {
            in 200..299 -> {}
            400, 401, 403, 404 -> return JoinOutcome.NotJoined("The fleet says this phone's key isn't on that chain: the other device didn't add it.")
            else -> return null
        }
        val challenge = ChainSignIn.challengeOf(asked.body) ?: return null
        val bytes = DeviceChain.loginBytes(plane, root, chain, login.kid, challenge, device.label)
        val sig = signer(bytes) ?: return JoinOutcome.NotJoined("This phone didn't sign in: Face ID was cancelled.", keep = true)
        val verified = transport.send(ChainSignIn.verify(chain, login.kid, challenge, device.label, sig))
        if (verified.status != 200) return null
        val signedIn = ChainSignIn.tokenOf(verified.body) ?: return null
        val read = transport.send(ChainSignIn.read(chain, signedIn.first))
        if (read.status != 200) return null
        val links = ChainSignIn.linksOf(read.body) ?: return null
        return try {
            JoinOutcome.Joined(n.joined(links, roots, now()), chain, signedIn.first, signedIn.second)
        } catch (e: EnrolEnded) {
            JoinOutcome.NotJoined(e.reason)
        }
    }

    companion object {
        /** Our own words for the endings we know; another side's reason only when it hides nothing. */
        fun cancelWords(code: String, reason: String?): String = when (code) {
            "m.mismatched_sas" -> "The numbers didn't match: someone may have been in between. Start again."
            "fleetlayer.mismatched_confirmation" -> "That isn't the confirmation the other device showed: someone may have been in between. Start again."
            "m.user", "fleetlayer.ended" -> "Stopped. Nothing was added."
            "m.timeout", "fleetlayer.expired" -> "This took too long. Start again."
            "fleetlayer.raced" -> "Someone else used this code. Start again on the device that's already yours, and type the new code only here."
            else -> EnrolRelay.reasonShown(reason)?.let { "Stopped: $it" } ?: "Stopped. Nothing was added. Start again."
        }
    }
}

/** Signing in with a key on a chain (`docs/device-chains.md`, "Signing in with a chain key"). */
object ChainSignIn {
    fun challenge(chain: String, kid: String): APIRequest =
        APIRequest(method = "POST", path = "v1/chains/challenge", body = requestBody(jsonObjectOf("chain" to chain.json, "kid" to kid.json)))

    fun verify(chain: String, kid: String, challenge: String, label: String, sig: ByteArray): APIRequest = APIRequest(
        method = "POST", path = "v1/chains/verify",
        body = requestBody(
            jsonObjectOf(
                "chain" to chain.json, "kid" to kid.json, "challenge" to challenge.json, "label" to label.json,
                "sig" to PlaneRoot.base64url(sig).json,
            ),
        ),
    )

    /** The chain, read as the device signed in (`token`). Only an ID-shaped chain goes in the path. */
    fun read(chain: String, token: String): APIRequest =
        APIRequest(path = "v1/chains/${chain.filter { it.isLetterOrDigit() || it == '_' }}", headers = mapOf("Authorization" to "Bearer $token"))

    internal fun challengeOf(body: ByteArray): String? = runCatching {
        Json.parseToJsonElement(body.decodeToString()).asObject().required("challenge") { it.asString() }
    }.getOrNull()

    /** The token and the device's ID. */
    internal fun tokenOf(body: ByteArray): Pair<String, String>? = runCatching {
        val o = Json.parseToJsonElement(body.decodeToString()).asObject()
        o.required("token") { it.asString() } to o.required("device") { it.asString() }
    }.getOrNull()

    internal fun linksOf(body: ByteArray): List<ChainLink>? = runCatching {
        Json.parseToJsonElement(body.decodeToString()).asObject().required("links") { it.asArray() }.map { ChainLink.fromJson(it) }
    }.getOrNull()
}
