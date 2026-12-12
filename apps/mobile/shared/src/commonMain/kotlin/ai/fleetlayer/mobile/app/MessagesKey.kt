package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.SealedSays

/**
 * This phone's messages key for one fleet (sc-10486 stage 3), `<tag>.messages` beside its approver keys: made in secure
 * hardware with no prompt, so a chat message is signed without Face ID or a fingerprint each time. It signs says only
 * ([signSay] puts the say's domain in front of what it signs, and there's no other way to sign with it), and counts at
 * a node only through the approver key's vouch for it ([Approver.signMessagesKey]).
 */
class MessagesKey(
    private val hardware: ApproverHardware,
    tag: String,
    /**
     * Where an earlier app kept the key: in the app's own part of the Keychain, which the share sheet can't reach. It's
     * removed when a key is made where the share sheet can use it (sc-12541).
     */
    private val previous: ApproverHardware? = null,
) {
    private val name = "$tag.messages"

    /** Its public half (X9.63, 65 bytes), or null when there's none or it isn't in secure hardware. Never prompts. */
    fun publicKey(): ByteArray? = held()?.publicKey

    /** Makes a new one, replacing any before it; its public half. Throws [SignerProblem.Refused]. */
    suspend fun make(): ByteArray {
        hardware.delete(name)
        previous?.delete(name)
        try {
            hardware.make(name, presence = false)
        } catch (e: HardwareProblem) {
            throw SignerProblem.Refused(e.why)
        }
        return held()?.publicKey ?: run {
            hardware.delete(name)
            throw SignerProblem.Refused(HardwareSigner.NOT_MADE)
        }
    }

    /** Signs a say's body (`SayPlain` JSON) under the say's domain, with no prompt. Throws [SignerProblem]. */
    suspend fun signSay(body: String): ByteArray {
        val key = held() ?: throw SignerProblem.Missing
        return when (val signed = hardware.sign(key, SealedSays.deviceMessage(body), prompt = null)) {
            is HardwareSigned.Signature -> signed.bytes
            HardwareSigned.Cancelled -> throw SignerProblem.Cancelled
            HardwareSigned.Gone -> throw SignerProblem.Missing
            is HardwareSigned.Failed -> throw SignerProblem.Refused(signed.why)
        }
    }

    fun remove() {
        hardware.delete(name)
        previous?.delete(name)
    }

    /** The key as the hardware holds it, only when it's in secure hardware: one outside it is never signed with. */
    private fun held(): HeldKey? = try {
        hardware.find(name)?.takeIf { it.inHardware }
    } catch (_: HardwareProblem) {
        null
    }
}
