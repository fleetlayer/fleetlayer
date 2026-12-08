package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.ChainDevice
import ai.fleetlayer.mobile.core.DeviceKind
import ai.fleetlayer.mobile.core.EnrolSigner
import ai.fleetlayer.mobile.core.PlaneRootAdmin
import ai.fleetlayer.mobile.core.PlaneRootAlg
import kotlin.coroutines.cancellation.CancellationException

/**
 * This phone's two keys on its person's chain for one plane (sc-10755, sc-11243), in secure hardware:
 * - the **device key** asks for the person's face or fingerprint at every use, and signs chain links and approval
 *   decisions;
 * - the **login key** never prompts, and only signs in (`POST /v1/chains/verify`), so the phone can get a new device
 *   token without asking.
 * Keys the hardware doesn't vouch for as that are removed again, never used.
 */
class ChainKeys(private val hardware: ApproverHardware, plane: String) {
    private val keyName = "ai.fleetlayer.chain.$plane.key"
    private val loginName = "ai.fleetlayer.chain.$plane.login"

    /** Makes both keys afresh (any left from before are removed) and answers the device a chain would add. */
    suspend fun make(label: String): ChainDevice {
        hardware.unavailable()?.let { throw HardwareProblem(it) }
        remove()
        try {
            hardware.make(keyName, presence = true)
            hardware.make(loginName, presence = false)
            return device(label) ?: throw HardwareProblem(HardwareSigner.NOT_MADE)
        } catch (e: CancellationException) {
            remove()
            throw e
        } catch (e: HardwareProblem) {
            remove()
            throw e
        }
    }

    /** The device these keys make, when both are here and vouched for; null otherwise. Never prompts. */
    fun device(label: String): ChainDevice? {
        val key = hardware.find(keyName)?.takeIf { it.inHardware && it.presenceEveryUse } ?: return null
        val login = hardware.find(loginName)?.takeIf { it.inHardware } ?: return null
        return ChainDevice(
            key = PlaneRootAdmin.of(PlaneRootAlg.ES256, key.publicKey),
            kind = DeviceKind.PHONE,
            label = label,
            login = PlaneRootAdmin.of(PlaneRootAlg.ES256, login.publicKey),
        )
    }

    /** Signs with the device key through the platform's face or fingerprint prompt showing `prompt`; null when cancelled or refused. */
    fun signer(prompt: String): EnrolSigner = { bytes ->
        hardware.find(keyName)?.takeIf { it.inHardware && it.presenceEveryUse }?.let { key ->
            (hardware.sign(key, bytes, prompt.ifEmpty { "Add this phone" }) as? HardwareSigned.Signature)?.bytes
        }
    }

    /** Signs with the login key, with no prompt; null when it isn't here or the hardware refused. */
    val loginSigner: EnrolSigner = { bytes ->
        hardware.find(loginName)?.takeIf { it.inHardware }?.let { key -> (hardware.sign(key, bytes, null) as? HardwareSigned.Signature)?.bytes }
    }

    fun remove() {
        hardware.delete(keyName)
        hardware.delete(loginName)
    }
}
