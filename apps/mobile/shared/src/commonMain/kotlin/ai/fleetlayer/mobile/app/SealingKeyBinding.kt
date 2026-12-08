package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.Envelopes
import ai.fleetlayer.mobile.core.PlaneRootAdmin
import ai.fleetlayer.mobile.core.PlaneRootProblem
import ai.fleetlayer.mobile.core.requestBody
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.withContext

/**
 * Making this phone a reader of the plane's sealed summaries (sc-9683, docs/plugins/summaries.md): its sealing key's
 * binding, signed with this phone's admin key, goes to `POST /v1/seal-keys`. The admin key asks for the person's face
 * or fingerprint each time, so only a person's tap binds a key: nothing does it by itself. Nodes on the admins'
 * machines then seal each summary to this phone too, once they've checked the binding against the root they pinned.
 */
class SealingKeyBinding(
    private val client: Client<*>,
    private val roots: PlaneRoots,
    private val key: SealingKey,
    /** Seconds since 1970. */
    private val now: () -> Long,
) {
    /** Signs the binding (asking for the person's face or fingerprint) and sends it. */
    suspend fun bind() {
        val recipient = key.recipient() ?: throw PlaneRootProblem("This phone can't make a key to read sealed summaries with.")
        val at = now()
        lateinit var signer: PlaneRootAdmin
        lateinit var root: String
        val signed = roots.signAsAdmin("Read sealed summaries on this phone") { state, kid ->
            signer = state.admins.firstOrNull { it.kid == kid } ?: throw PlaneRootProblem("This phone isn't one of your fleet's admin devices.")
            root = state.root
            Envelopes.bindingBytes(root, signer, recipient, at)
        }
        val body = Envelopes.bindingJson(root, signer, recipient, at, signed.signature)
        // Once the signed binding has gone, the answer is the plane's: the screen closing doesn't cancel it.
        val answer = withContext(NonCancellable) {
            try {
                client.transport.send(APIRequest(method = "POST", path = "v1/seal-keys", body = requestBody(body)))
            } catch (e: kotlin.coroutines.cancellation.CancellationException) {
                throw e
            } catch (_: Exception) {
                throw PlaneRootProblem("Couldn't reach the control plane. Asking again is safe.")
            }
        }
        if (answer.status !in 200..299) throw PlaneRootProblem(BrowserPairing.refusal(answer))
    }
}
