package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIError
import ai.fleetlayer.mobile.core.Approval
import ai.fleetlayer.mobile.core.ApprovalAnswer
import ai.fleetlayer.mobile.core.ApproverBytes
import ai.fleetlayer.mobile.core.ApproverFleet
import ai.fleetlayer.mobile.core.ApproverKey
import ai.fleetlayer.mobile.core.ApproverSignature
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.Decided
import ai.fleetlayer.mobile.core.ListedApproval
import ai.fleetlayer.mobile.core.MessagesKeyAdds
import ai.fleetlayer.mobile.core.OtherFleet
import ai.fleetlayer.mobile.core.SealKeyAdds
import ai.fleetlayer.mobile.core.SecretPuts
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.approval
import ai.fleetlayer.mobile.core.approvals
import ai.fleetlayer.mobile.core.approverFleet
import ai.fleetlayer.mobile.core.approverKeys
import ai.fleetlayer.mobile.core.asBoolean
import ai.fleetlayer.mobile.core.asObject
import ai.fleetlayer.mobile.core.asSavedTime
import ai.fleetlayer.mobile.core.asString
import ai.fleetlayer.mobile.core.decide
import ai.fleetlayer.mobile.core.enrolApprover
import ai.fleetlayer.mobile.core.json
import ai.fleetlayer.mobile.core.jsonObjectOf
import ai.fleetlayer.mobile.core.lenient
import ai.fleetlayer.mobile.core.optional
import ai.fleetlayer.mobile.core.readJson
import ai.fleetlayer.mobile.core.removeApproverKey
import ai.fleetlayer.mobile.core.required
import ai.fleetlayer.mobile.core.toSavedJson
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlin.coroutines.cancellation.CancellationException
import kotlin.random.Random
import kotlin.time.Clock
import kotlin.time.Duration.Companion.minutes
import kotlin.time.Duration.Companion.seconds
import kotlin.time.Instant
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonElement

/** One of this phone's two approver keys. */
enum class ApproverKeyKind {
    /** Behind the person's face or fingerprint: signs approvals. */
    SIGN,

    /** No prompt: signs reads of the requests, and refusals. */
    READ,
}

/** Both public keys, as the control plane takes them (X9.63, 65 bytes each). */
class PublicKeys(val sign: ByteArray, val read: ByteArray)

/** Why the signer signed nothing. */
sealed class SignerProblem(message: String) : Exception(message) {
    /** The person cancelled the Face ID, Touch ID or fingerprint prompt: nothing to say. */
    data object Cancelled : SignerProblem("cancelled")

    /** This phone has no such key: it was never made, or the face or fingerprints it was tied to changed. */
    data object Missing : SignerProblem("missing")

    /** It can't sign as the contract requires (no strong biometrics, a locked keystore): `why` is shown as it is. */
    data class Refused(val why: String) : SignerProblem(why)
}

/**
 * This phone's two approver keys for one fleet, and the only thing that signs with them: [HardwareSigner] over the
 * Secure Enclave on iOS (the Swift app's `ApproverKeys`, the same tags and access control) or the Android Keystore's
 * StrongBox or TEE on Android. The made-up fleet has [DemoSigner], which signs nothing real.
 *
 * The contract, binding on every implementation:
 * - [ApproverKeyKind.SIGN] signs only after the person proves they're there, every time: Face ID or Touch ID on iOS
 *   (a key made with `biometryCurrentSet`, signed through an `LAContext` with no reuse of an earlier unlock), a strong
 *   biometric on Android (`BiometricPrompt` with `BIOMETRIC_STRONG` and a `CryptoObject`, a key made with user
 *   authentication required for every use and invalidated when a new fingerprint or face is enrolled). It never signs
 *   with a key, a context or a prompt that skips that (an unlock a moment ago, the device's passcode alone, a key
 *   without the requirement).
 * - It never falls back to a weaker key: not the read key, not a key in ordinary storage, not one made afresh. When
 *   it can't sign as above it throws [SignerProblem.Refused] with a short reason the screen shows as it is, and signs
 *   nothing; [SignerProblem.Cancelled] when the person cancelled the prompt; [SignerProblem.Missing] when the key is
 *   gone (its face or fingerprints changed).
 * - Private keys never leave the hardware that made them and are never exported, backed up or synced.
 * - [ApproverKeyKind.READ] signs without a prompt, and only reads and refusals: a refusal can't do harm.
 */
interface ApprovalSigner {
    /**
     * Makes both keys (new ones every time: whatever was there before is removed) and answers their public halves.
     * Throws [SignerProblem.Refused] when this phone can't hold keys that approve.
     */
    suspend fun make(): PublicKeys

    /** Signs `bytes` (ECDSA P-256 over their SHA-256, ASN.1 DER); with [ApproverKeyKind.SIGN] after the prompt, showing `reason`. */
    suspend fun sign(bytes: ByteArray, with: ApproverKeyKind, reason: String): ByteArray

    /** Removes both keys from this phone. */
    fun remove()
}

/**
 * The made-up fleet's signer: no keys and no prompt. Its public keys are made-up bytes, so the fingerprints look like
 * real ones, and its "signature" says it's the demo's: the made-up control plane only checks one is there, and no
 * real control plane takes it.
 */
class DemoSigner : ApprovalSigner {
    private var made = 0

    override suspend fun make(): PublicKeys {
        val random = Random(made++)
        fun key() = byteArrayOf(4) + random.nextBytes(64)
        return PublicKeys(sign = key(), read = key())
    }

    override suspend fun sign(bytes: ByteArray, with: ApproverKeyKind, reason: String): ByteArray =
        "demo signature, not a real one".encodeToByteArray()

    override fun remove() {}
}

/** A key whose fleet the phone hasn't saved yet: it signs nothing until it has. */
class NoFleet : Exception("no fleet") {
    val description: String
        get() = "This device doesn't know which fleet it approves for yet. Open the app once while it can reach Fleetlayer."
}

/** This phone's approver key for one fleet, as the app remembers it. The keys themselves stay with the signer. */
data class Enrolment(
    /** The key's ID at the control plane (`apk_…`). */
    val key: String,
    /** The request the person answers with their passkey to make the key count. */
    val request: String,
    /** Whether the control plane takes this key's signatures yet. */
    val active: Boolean,
    val signFingerprint: String,
    val readFingerprint: String,
    /** When the keys were handed over: unconfirmed, they lapse 15 minutes later. */
    val at: Instant? = null,
    /** The fleet the key approves for, saved when it enrolled: every decision is bound to it. */
    val fleet: ApproverFleet? = null,
) {
    /** The iPhone app's shape, `at` as Swift's `Codable` writes a date. */
    fun toJson(): JsonElement = jsonObjectOf(
        "key" to key.json, "request" to request.json, "active" to active.json,
        "signFingerprint" to signFingerprint.json, "readFingerprint" to readFingerprint.json,
        "at" to at?.toSavedJson(), "fleet" to fleet?.toJson(),
    )

    companion object {
        fun fromJson(json: JsonElement): Enrolment {
            val o = json.asObject()
            return Enrolment(
                key = o.required("key") { it.asString() },
                request = o.required("request") { it.asString() },
                active = o.required("active") { it.asBoolean() },
                signFingerprint = o.required("signFingerprint") { it.asString() },
                readFingerprint = o.required("readFingerprint") { it.asString() },
                at = o.optional("at") { it.asSavedTime() },
                fleet = o.optional("fleet") { ApproverFleet.fromJson(it) },
            )
        }
    }
}

/**
 * What reads and answers requests for this phone: its approver key ([Approver]), or its key on the person's chain
 * ([ChainApprover], sc-11243). Either way a decision is signed from an [ApprovalAnswer] it fetched.
 */
interface Decider {
    suspend fun pending(): List<ListedApproval>

    suspend fun fetch(id: String): ApprovalAnswer

    suspend fun decide(fetched: ApprovalAnswer, approve: Boolean, reason: String): Decided
}

/**
 * The control plane as this phone's approver key: every call signed by one of its keys.
 *
 * The rule it keeps: a decision is signed from an [ApprovalAnswer] this fetched, which is also what the screen is drawn
 * from. Nothing else (an argument, a notification, a list row) can be approved.
 */
class Approver(
    private val client: Client<Transport>,
    private val signer: ApprovalSigner,
    /** The key's ID from enrolment (`apk_…`). */
    val keyID: String,
    /** The fleet the phone saved when it enrolled the key: nothing is approved without it. */
    val fleet: ApproverFleet?,
    private val now: () -> Instant = { Clock.System.now() },
) : Decider {
    private suspend fun read(request: String): ApproverSignature {
        val at = now().toEpochMilliseconds()
        val signature = signer.sign(ApproverBytes.read(keyID, request, at), ApproverKeyKind.READ, reason = "")
        return ApproverSignature(keyID, signature, at)
    }

    /** The pending requests, newest first. */
    override suspend fun pending(): List<ListedApproval> = client.approvals(read("*"))

    /** A fresh signature for reading every request, as `GET /v1/todo` takes it too. */
    suspend fun readAll(): ApproverSignature = read("*")

    /** One request, as the control plane holds it now. */
    override suspend fun fetch(id: String): ApprovalAnswer {
        if (!Approval.isID(id)) throw APIError.NotFound
        return client.approval(id, read(id))
    }

    /**
     * Signs a secret put's body (sc-10401) with the key that approves, after the person's face or finger, showing
     * `reason`. Only under the device-put domain ([SecretPuts.deviceMessage]), so it can't stand for a decision.
     */
    suspend fun signPut(body: String, reason: String): ByteArray =
        signer.sign(SecretPuts.deviceMessage(body), ApproverKeyKind.SIGN, reason)

    /**
     * Signs an add of this phone as a reader of the person's machines (sc-10382) with the key that approves, after her
     * face or finger, under the seal-key domain ([SealKeyAdds.message]) only.
     */
    suspend fun signSealKey(body: String, reason: String): ByteArray =
        signer.sign(SealKeyAdds.message(body), ApproverKeyKind.SIGN, reason)

    /**
     * Vouches for this phone's messages key (sc-10486 stage 3) with the key that approves, after her face or finger, under
     * the messages-key domain ([MessagesKeyAdds.message]) only: the one prompt that lets her messages be signed without one.
     */
    suspend fun signMessagesKey(body: ByteArray, reason: String): ByteArray =
        signer.sign(MessagesKeyAdds.message(body), ApproverKeyKind.SIGN, reason)

    /** Approves (with the person's face or finger, showing `reason`) or refuses (no prompt) the request as it was fetched. */
    override suspend fun decide(fetched: ApprovalAnswer, approve: Boolean, reason: String): Decided {
        val fleet = fleet ?: throw NoFleet()
        val bytes = ApproverBytes.decision(fetched, approve, pairedWith = fleet)
        val signature = signer.sign(bytes, if (approve) ApproverKeyKind.SIGN else ApproverKeyKind.READ, reason)
        return client.decide(fetched.request.id, approve, ApproverSignature(keyID, signature))
    }
}

/**
 * What agents are waiting on the person for, in the fleet being shown, and this phone's part in answering: its key's
 * enrolment, the list of requests, and the person's approving devices. The port of the iPhone app's `Approvals`.
 */
@Stable
class Approvals(
    private val scope: CoroutineScope,
    private val client: Client<Transport>,
    private val signer: ApprovalSigner,
    /** Where the enrolment is kept (`approver`), the fleet's own store. */
    private val store: PhoneStore,
    /** The fleet's address and who the person is there. */
    private val fleet: String,
    private val handle: String,
    private val signIn: SignIn,
    /** What the control plane lists this phone as. */
    private val deviceName: String,
    /** Adding this phone as a reader of the person's machines (sc-10382): null where it can't be (the demo). */
    val reading: SummaryReading? = null,
    private val now: () -> Instant = { Clock.System.now() },
    /**
     * This phone's key on the person's chain at this fleet (sc-11243), when it joined one: decisions are signed with
     * it, and the approver key isn't needed to answer.
     */
    val chain: ChainApprover? = null,
) {
    var enrolment: Enrolment? by mutableStateOf(null)
        private set
    var pending: List<ListedApproval> by mutableStateOf(emptyList())
        private set

    /** The person's approving devices, read while Settings shows them. */
    var devices: List<ApproverKey> by mutableStateOf(emptyList())
        private set

    /** Why the phone has to be set up again, when the control plane stopped taking its key. */
    var ended: String? by mutableStateOf(null)
        private set

    /** Setting up or removing the key, while Settings waits on it. */
    var busy: Boolean by mutableStateOf(false)
        private set

    /** What went wrong setting up, until the next try. */
    var problem: String? by mutableStateOf(null)
        private set

    /**
     * True when this phone's key came to count while the app watched (just set up): Settings then offers adding the
     * phone as a reader by itself, once.
     */
    var justActive: Boolean by mutableStateOf(false)

    /** True once the sign-in page has been shown for this key: what's left then may be another device's yes. */
    var confirmed: Boolean by mutableStateOf(false)
        private set

    private var watchingState by mutableStateOf(false)

    /** Reads the list every few seconds while set, and rarely otherwise (Needs you reads approvals itself; this keeps the key confirmed). */
    var watching: Boolean
        get() = watchingState
        set(value) {
            val was = watchingState
            watchingState = value
            if (value && !was) scope.launch { refresh() }
        }

    private var following: Job? = null

    init {
        enrolment = store.read(FILE)?.let { text -> lenient { readJson(text) { Enrolment.fromJson(it) } } }
        if (enrolment != null || chain != null) follow()
    }

    val approver: Approver?
        get() = enrolment?.let { Approver(client, signer, it.key, it.fleet, now) }

    /** What answers requests here: the chain key when this phone is on the person's chain, else the approver key. */
    val decider: Decider? get() = chain ?: approver

    /** This phone's key as the control plane lists it. */
    val listed: ApproverKey? get() = devices.firstOrNull { it.id == enrolment?.key }

    /** Whether another device of the person's already approves: a new one then needs its yes too. */
    val hasAnother: Boolean get() = devices.any { it.isActive && it.id != enrolment?.key }

    fun stop() {
        following?.cancel()
    }

    private fun follow() {
        following?.cancel()
        following = scope.launch {
            while (true) {
                refresh()
                delay(if (watching) 4.seconds else 30.seconds)
            }
        }
    }

    /** Reads the waiting requests. The first read the control plane takes says the key counts now. */
    suspend fun refresh() {
        chain?.let { chain ->
            try {
                val found = chain.pending()
                if (found != pending) pending = found
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                // No connection: what's shown stays.
            }
            return
        }
        val approver = approver ?: return
        val enrolled = enrolment ?: return
        try {
            val found = approver.pending()
            if (found != pending) pending = found
            if (!enrolled.active || enrolled.fleet == null) {
                // A key enrolled before decisions named their fleet: save it once, from this fleet's control plane.
                val fleet = enrolled.fleet ?: runCatching { client.approverFleet() }.getOrNull()
                save(enrolled.copy(active = true, fleet = fleet))
                if (!enrolled.active) justActive = true
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: APIError.Refused) {
            // Not taken yet (the sign-in page is still to do), or not any more: a key that lapsed (15 minutes
            // unconfirmed) or was removed (the fingerprints didn't match, or it was taken away) is dropped.
            val late = !enrolled.active && now() - (enrolled.at ?: Instant.DISTANT_PAST) > 15.minutes
            if (enrolment != enrolled) return
            if ("is removed" in e.reason) {
                drop("This phone's key was removed. Set up again.")
            } else if ("is lapsed" in e.reason || late) {
                drop("That took too long. Set up again.")
            }
        } catch (_: Exception) {
            // No connection: what's shown stays.
        }
    }

    /** Reads the person's approving devices: this phone's and the others'. */
    suspend fun readDevices() {
        val all = try {
            client.approverKeys()
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            return
        }
        val mine = all.filter { it.handle == handle }
        if (mine != devices) devices = mine
    }

    /** Takes another of the person's devices off their account; this phone's own, from this phone too. */
    suspend fun remove(device: ApproverKey) {
        if (device.id == enrolment?.key) return remove()
        runCatching { client.removeApproverKey(device.id) }
        readDevices()
    }

    /** Takes this phone's key off the person's account and off the phone. */
    suspend fun remove() {
        val enrolment = enrolment ?: return
        following?.cancel()
        runCatching { client.removeApproverKey(enrolment.key) }
        drop(null)
    }

    private fun drop(why: String?) {
        following?.cancel()
        signer.remove()
        store.write(FILE, null)
        enrolment = null
        pending = emptyList()
        ended = why
        confirmed = false
        justActive = false
    }

    private fun save(enrolled: Enrolment) {
        enrolment = enrolled
        store.write(FILE, enrolled.toJson().toString())
    }

    /** Makes this phone's keys and hands their public halves to the control plane. */
    suspend fun enrol() {
        // New keys every time: a lapsed or refused pair is never offered again.
        signer.remove()
        ended = null
        val made = signer.make()
        val answer = client.enrolApprover(deviceName, made.sign, made.read)
        save(
            Enrolment(
                key = answer.id, request = answer.request, active = false,
                signFingerprint = ApproverBytes.fingerprint(made.sign), readFingerprint = ApproverBytes.fingerprint(made.read),
                at = now(), fleet = answer.fleet,
            ),
        )
        follow()
    }

    /** Settings' Set up: the keys, then the sign-in page when the control plane doesn't take them yet. */
    suspend fun setUp() {
        busy = true
        try {
            enrol()
            problem = null
            refresh()
            if (enrolment?.active == false) confirm()
        } catch (e: CancellationException) {
            throw e
        } catch (_: APIError.NotFound) {
            problem = "This fleet doesn't take approvals from devices yet."
        } catch (e: SignerProblem.Refused) {
            // This phone can't hold keys that approve: why, and nothing was sent.
            problem = e.why
        } catch (_: Exception) {
            problem = "That didn't go through. Try again."
        } finally {
            busy = false
        }
    }

    /** Opens the sign-in page where the person's passkey makes the key count, and reads again once it's closed. */
    suspend fun confirm() {
        val page = passkeyPage()
        if (page == null) {
            problem = "This fleet's sign-in page couldn't be found."
            return
        }
        // Closed by the person or by the page: either way the next read says whether the key counts.
        runCatching { signIn.open(page, callbackScheme = SignIn.SCHEME) }
        confirmed = true
        refresh()
        readDevices()
    }

    /** Settings' Remove from this phone, with the screen waiting on it. */
    suspend fun removeHere() {
        busy = true
        try {
            remove()
        } finally {
            busy = false
        }
    }

    /**
     * The sign-in service's page where the person's passkey makes the key count. It names the fleet (`tenant`) as well
     * as the request: the page shows nothing without both.
     */
    suspend fun passkeyPage(): String? {
        val enrolment = enrolment ?: return null
        if (!Approval.isID(enrolment.request)) return null
        val service = signIn.service(fleet) ?: return null
        val base = SignIn.url(service) ?: return null
        val tenant = (enrolment.fleet ?: runCatching { client.approverFleet() }.getOrNull())?.id ?: return null
        val query = listOf("tenant" to tenant, "approval" to enrolment.request, "return" to "${SignIn.SCHEME}:/stepup")
            .joinToString("&") { (name, value) -> "$name=${percentEncoded(value)}" }
        return base.trimEnd('/') + "/stepup?" + query
    }

    companion object {
        private const val FILE = "approver"

        /** Everything the phone kept for a fleet that's being disconnected. */
        fun forget(signer: ApprovalSigner, store: PhoneStore) {
            signer.remove()
            store.write(FILE, null)
        }
    }
}

/** A value made safe for a URL's query: everything but letters, digits and `-._~` escaped. */
internal fun percentEncoded(value: String): String = buildString {
    for (b in value.encodeToByteArray()) {
        val c = b.toInt() and 0xff
        val ch = c.toChar()
        if (ch in 'A'..'Z' || ch in 'a'..'z' || ch in '0'..'9' || ch in "-._~") append(ch) else append('%').append(HEX[c shr 4]).append(HEX[c and 15])
    }
}

private const val HEX = "0123456789ABCDEF"

/**
 * One request on screen: fetched by its ID and drawn from what came back, and decided by signing that same value. It
 * takes nothing but the ID, so nothing passed in by whoever opened it can be shown or signed.
 */
@Stable
class ApprovalDetail(private val approvals: Approvals, private val scope: CoroutineScope, val id: String) {
    /** The request as the control plane holds it: all that's drawn, and all a decision signs. */
    var shown: ApprovalAnswer? by mutableStateOf(null)
        private set
    var problem: String? by mutableStateOf(null)
        private set
    var busy: Boolean by mutableStateOf(false)
        private set

    /** True once it's been answered, here or elsewhere, or is gone: the screen closes. */
    var gone: Boolean by mutableStateOf(false)
        private set

    /** Reads the request now and every two seconds: when another device answers it, the screen closes. */
    suspend fun follow() {
        while (!gone) {
            read()
            delay(2.seconds)
        }
    }

    suspend fun read() {
        val approver = approvals.decider ?: return close()
        try {
            val answer = approver.fetch(id)
            if (answer.request.id != id || !answer.request.isPending) return close()
            if (answer != shown) shown = answer
            if (!busy) problem = null
        } catch (e: CancellationException) {
            throw e
        } catch (_: APIError.NotFound) {
            close()
        } catch (_: Exception) {
            if (shown == null) problem = "Can't reach the fleet."
        }
    }

    private fun close() {
        scope.launch { approvals.refresh() }
        gone = true
    }

    /** Approves or refuses what was fetched: the signer asks for the person's face or finger to approve. */
    suspend fun decide(approve: Boolean) {
        val shown = shown ?: return
        val approver = approvals.decider ?: return
        if (busy) return
        busy = true
        try {
            approver.decide(shown, approve, shown.reason())
            if (shown.request.enrols != null) scope.launch { approvals.readDevices() }
            close()
        } catch (e: CancellationException) {
            throw e
        } catch (_: SignerProblem.Cancelled) {
            return
        } catch (e: SignerProblem.Refused) {
            problem = e.why
        } catch (_: SignerProblem.Missing) {
            problem = "This phone's key is gone. Set it up again in Settings."
        } catch (e: OtherFleet) {
            problem = e.description
        } catch (e: NoFleet) {
            problem = e.description
        } catch (e: APIError.Refused) {
            problem = e.reason
        } catch (_: Exception) {
            problem = "That didn't go through. Try again."
        } finally {
            busy = false
        }
    }
}
