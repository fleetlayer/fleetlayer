package ai.fleetlayer.mobile.app

import kotlin.coroutines.cancellation.CancellationException

/**
 * Where this phone's approver keys live, and the few things done with them: the Secure Enclave on iOS
 * (`SecureEnclaveKeys`), the Android Keystore's StrongBox or TEE on Android (`KeystoreKeys`). It does only what it's
 * asked; the rules of [ApprovalSigner] are [HardwareSigner]'s, the same on both platforms, so a platform can't loosen
 * them.
 */
interface ApproverHardware {
    /**
     * Why this phone can't make or use keys that approve, in words for the screen (no Secure Enclave, no face or
     * fingerprint set up, a simulator); null when it can. Never prompts.
     */
    fun unavailable(): String?

    /**
     * Makes the key `name` in secure hardware, never anywhere else. `presence`: the hardware itself refuses to sign
     * with it until the person's face or fingerprint has been checked for that signature. Throws [HardwareProblem].
     */
    suspend fun make(name: String, presence: Boolean)

    /** The key `name` as the hardware holds it, or null when there's none. Never prompts. Throws [HardwareProblem]. */
    fun find(name: String): HeldKey?

    /**
     * Signs `bytes` with `key` (ECDSA P-256 over their SHA-256, ASN.1 DER). With `prompt`, through the platform's own
     * face or fingerprint prompt showing it, which the signature can't happen without; without, with no prompt.
     */
    suspend fun sign(key: HeldKey, bytes: ByteArray, prompt: String?): HardwareSigned

    /** Removes the key `name`, if there is one. */
    fun delete(name: String)
}

/** The hardware couldn't do what was asked: `why` is shown as it is. */
class HardwareProblem(val why: String) : Exception(why)

/** One approver key as the hardware holds it, and what the hardware says about it. */
class HeldKey(
    val name: String,
    /** The public half, as the control plane takes it (X9.63, 65 bytes). */
    val publicKey: ByteArray,
    /** It's in secure hardware (the Secure Enclave, StrongBox or a TEE), never in ordinary storage. */
    val inHardware: Boolean,
    /** The hardware refuses every signature with it until the person's face or fingerprint is checked for that one. */
    val presenceEveryUse: Boolean,
    /** The platform's own handle on the key. */
    val handle: Any? = null,
)

/** How a signature with the hardware went. */
sealed class HardwareSigned {
    class Signature(val bytes: ByteArray) : HardwareSigned()

    /** The person cancelled the prompt. */
    data object Cancelled : HardwareSigned()

    /** The key can't sign any more: the face or fingerprints it was tied to changed. */
    data object Gone : HardwareSigned()

    /** It couldn't sign: `why`, in words for the screen. */
    data class Failed(val why: String) : HardwareSigned()
}

/** The start of a fleet's key names: the iPhone app's `Approvals.keys(of:)`, so the keys it enrolled are found. */
fun approverTag(account: Account): String = "ai.fleetlayer.approver" + if (account.id.isEmpty()) "" else ".${account.id}"

/**
 * This phone's two approver keys for one fleet, in `hardware`, named `<tag>.sign` and `<tag>.read` (the iPhone app's
 * `ApproverKeys` tags). The one place [ApprovalSigner]'s rules are kept:
 * - The approving key is used only when the hardware says it's in secure hardware and refuses to sign without the
 *   person's face or fingerprint every time, and only through the platform's prompt. Anything else is a refusal with
 *   its reason, never a signature: it never falls back to the reading key, to a key in ordinary storage, or to one
 *   made afresh.
 * - Keys are made only in secure hardware; a pair the hardware doesn't vouch for as above is removed again.
 */
class HardwareSigner(private val hardware: ApproverHardware, private val tag: String) : ApprovalSigner {
    private fun name(kind: ApproverKeyKind) = tag + if (kind == ApproverKeyKind.SIGN) ".sign" else ".read"

    override suspend fun make(): PublicKeys {
        hardware.unavailable()?.let { throw SignerProblem.Refused(it) }
        remove()
        try {
            hardware.make(name(ApproverKeyKind.SIGN), presence = true)
            hardware.make(name(ApproverKeyKind.READ), presence = false)
            val sign = hardware.find(name(ApproverKeyKind.SIGN)) ?: throw HardwareProblem(NOT_MADE)
            val read = hardware.find(name(ApproverKeyKind.READ)) ?: throw HardwareProblem(NOT_MADE)
            vouch(sign, ApproverKeyKind.SIGN)
            vouch(read, ApproverKeyKind.READ)
            return PublicKeys(sign = sign.publicKey, read = read.publicKey)
        } catch (e: CancellationException) {
            remove()
            throw e
        } catch (e: HardwareProblem) {
            remove()
            throw SignerProblem.Refused(e.why)
        } catch (e: SignerProblem) {
            remove()
            throw e
        }
    }

    override suspend fun sign(bytes: ByteArray, with: ApproverKeyKind, reason: String): ByteArray {
        // Approving needs a face or fingerprint the phone can check now: without one it's refused before anything.
        if (with == ApproverKeyKind.SIGN) hardware.unavailable()?.let { throw SignerProblem.Refused(it) }
        val key = try {
            hardware.find(name(with))
        } catch (e: HardwareProblem) {
            throw SignerProblem.Refused(e.why)
        } ?: throw SignerProblem.Missing
        vouch(key, with)
        val prompt = if (with == ApproverKeyKind.SIGN) reason.ifEmpty { "Approve" } else null
        return when (val signed = hardware.sign(key, bytes, prompt)) {
            is HardwareSigned.Signature -> signed.bytes
            HardwareSigned.Cancelled -> throw SignerProblem.Cancelled
            HardwareSigned.Gone -> throw SignerProblem.Missing
            is HardwareSigned.Failed -> throw SignerProblem.Refused(signed.why)
        }
    }

    override fun remove() {
        hardware.delete(name(ApproverKeyKind.SIGN))
        hardware.delete(name(ApproverKeyKind.READ))
    }

    /** Refuses a key the hardware doesn't hold as its kind needs: never signed with, whatever it is. */
    private fun vouch(key: HeldKey, kind: ApproverKeyKind) {
        if (!key.inHardware) throw SignerProblem.Refused(NOT_IN_HARDWARE)
        if (kind == ApproverKeyKind.SIGN && !key.presenceEveryUse) throw SignerProblem.Refused(NO_PRESENCE)
    }

    companion object {
        const val NOT_MADE = "This phone didn't make its keys. Try again."
        const val NOT_IN_HARDWARE = "This phone's key isn't kept in its secure hardware, so it can't approve. Remove it and set up again."
        const val NO_PRESENCE = "This phone's key doesn't ask for your face or fingerprint, so it can't approve. Remove it and set up again."
    }
}

/** A phone with nowhere to keep approver keys: everything is refused, with `why`. */
class RefusingSigner(private val why: String) : ApprovalSigner {
    override suspend fun make(): PublicKeys = throw SignerProblem.Refused(why)

    override suspend fun sign(bytes: ByteArray, with: ApproverKeyKind, reason: String): ByteArray = throw SignerProblem.Refused(why)

    override fun remove() {}
}
