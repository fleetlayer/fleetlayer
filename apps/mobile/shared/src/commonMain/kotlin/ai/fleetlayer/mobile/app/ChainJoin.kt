package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIError
import ai.fleetlayer.mobile.core.ChainSigner
import ai.fleetlayer.mobile.core.EnrolJoinRun
import ai.fleetlayer.mobile.core.JoinHost
import ai.fleetlayer.mobile.core.JoinOutcome
import ai.fleetlayer.mobile.core.PlaneRootCrypto
import ai.fleetlayer.mobile.core.PlaneRootProblem
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.asObject
import ai.fleetlayer.mobile.core.asString
import ai.fleetlayer.mobile.core.json
import ai.fleetlayer.mobile.core.jsonObjectOf
import ai.fleetlayer.mobile.core.lenient
import ai.fleetlayer.mobile.core.readJson
import ai.fleetlayer.mobile.core.required
import kotlin.coroutines.cancellation.CancellationException

/**
 * This phone's place on its person's chain on one fleet: the plane and root it pinned, the chain, its device key's
 * kid and the device the control plane made for it. What it signs approval decisions as ([signer]).
 */
data class ChainRecord(val plane: String, val root: String, val chain: String, val kid: String, val device: String) {
    val signer: ChainSigner get() = ChainSigner(plane, root, chain, kid)

    fun toJson() = jsonObjectOf("plane" to plane.json, "root" to root.json, "chain" to chain.json, "kid" to kid.json, "device" to device.json)

    companion object {
        fun parse(text: String): ChainRecord? = lenient {
            readJson(text) { j ->
                val o = j.asObject()
                ChainRecord(
                    o.required("plane") { it.asString() }, o.required("root") { it.asString() }, o.required("chain") { it.asString() },
                    o.required("kid") { it.asString() }, o.required("device") { it.asString() },
                )
            }
        }
    }
}

/** How joining ended: on the chain with a device token for the fleet, or not, in words to show. */
sealed class JoinResult {
    class Joined(val record: ChainRecord, val token: String) : JoinResult() {
        override fun toString(): String = "Joined(${record.chain}, ${record.device})"
    }

    data class NotJoined(val words: String) : JoinResult()
}

/**
 * This phone joining its person's chain on a fleet with the code a device that's already theirs shows (sc-10755).
 *
 * The plane's root comes from the fleet's own address, so until the join proves it, it's only the plane's word: it's
 * checked from version 1 and against any pin this phone has, held unconfirmed, and pinned only once the device that's
 * already the person's has named that very root in the link it signed and the chain read back checks out against it.
 * Until then nothing it lists is trusted, and the only token is the relay's, good for this enrolment alone. When the
 * join fails for any reason, the new keys go and nothing about the root is kept.
 */
class ChainJoin(
    /** The fleet's address, with no token. */
    private val transport: Transport,
    private val roots: JoinRoots,
    private val hardware: ApproverHardware,
    private val crypto: PlaneRootCrypto,
    /** Seconds since 1970. */
    private val now: () -> Long,
    private val retryEvery: Long = 2_000,
) {
    /** Why this phone can't join (no secure hardware, no face or fingerprint set up); null when it can. */
    fun unavailable(): String? = hardware.unavailable()

    /**
     * `inUse`: whether a fleet this phone keeps is on a chain with this plane's keys. Joining makes the keys afresh, so
     * then it refuses before anything is touched, as `fleetlayer plane chain join` does (sc-11504): a mistyped code or
     * a Cancel must never cost the phone the keys it approves with.
     */
    suspend fun run(code: String, label: String, host: JoinHost, inUse: (plane: String) -> Boolean = { false }): JoinResult {
        val served = try {
            roots.served()
        } catch (e: CancellationException) {
            throw e
        } catch (e: PlaneRootProblem) {
            return JoinResult.NotJoined(e.message ?: "This fleet's plane root doesn't check out.")
        } catch (_: APIError.Unreachable) {
            return JoinResult.NotJoined("No answer from that address.")
        } catch (_: Exception) {
            return JoinResult.NotJoined("That address didn't answer as a Fleetlayer control plane.")
        }
        if (inUse(served.plane)) return JoinResult.NotJoined(ALREADY_JOINED)
        val keys = ChainKeys(hardware, served.plane)
        val device = try {
            keys.make(label)
        } catch (e: HardwareProblem) {
            return JoinResult.NotJoined(e.why)
        }
        val run = EnrolJoinRun(
            transport, served.plane, served.state.root, served.states, device, keys.signer("Add this phone to your chain"),
            keys.loginSigner, crypto, now, retryEvery,
        )
        val out = try {
            run.run(code, host)
        } catch (e: CancellationException) {
            keys.remove()
            throw e
        } catch (_: Exception) {
            JoinOutcome.NotJoined("Something went wrong. Nothing was kept: start again.")
        }
        when (out) {
            is JoinOutcome.Joined -> {
                // The chain read back is on the root this phone offered (the run checks it, and the link E signed names
                // it): only now is that root pinned.
                if (out.joined.state.plane != served.plane || out.joined.state.root != served.state.root) {
                    keys.remove()
                    return JoinResult.NotJoined("The chain is on another plane or root than this fleet's address serves. Nothing was kept.")
                }
                try {
                    roots.pinJoined(served)
                } catch (e: PlaneRootProblem) {
                    keys.remove()
                    return JoinResult.NotJoined(e.message ?: "This fleet's address showed another plane before.")
                }
                return JoinResult.Joined(ChainRecord(served.plane, served.state.root, out.chain, device.key.kid, out.device), out.token)
            }
            is JoinOutcome.NotJoined -> {
                keys.remove()
                val words = if (out.keep) {
                    "This phone couldn't tell whether it joined, so it forgot its new keys. If your other device lists it, remove it there, then start again."
                } else {
                    out.words
                }
                return JoinResult.NotJoined(words)
            }
        }
    }
}

internal const val ALREADY_JOINED = "This phone is on your chain there already. To join again, sign out of that fleet first."
