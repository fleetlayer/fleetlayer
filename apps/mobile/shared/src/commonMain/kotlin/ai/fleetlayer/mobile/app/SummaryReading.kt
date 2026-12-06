package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.SealKeyAdds
import ai.fleetlayer.mobile.core.SecretPutProblem
import ai.fleetlayer.mobile.core.SecretPuts
import ai.fleetlayer.mobile.core.asObject
import ai.fleetlayer.mobile.core.asString
import ai.fleetlayer.mobile.core.json
import ai.fleetlayer.mobile.core.jsonObjectOf
import ai.fleetlayer.mobile.core.lenient
import ai.fleetlayer.mobile.core.optional
import ai.fleetlayer.mobile.core.readJson
import ai.fleetlayer.mobile.core.required
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlin.coroutines.cancellation.CancellationException

/**
 * This phone as a reader of what the person's own machines seal for her (sc-10382): its key, signed with the approver
 * key she confirmed, added at the fleet's sign-in service with her passkey there. Her machines learn of it from the
 * sign-in service, never from the control plane. The phone only knows what the page told it when it sent her back:
 * a removal at the sign-in service's devices page isn't seen here.
 */
@Stable
class SummaryReading(
    private val reads: IssuerReads,
    private val key: SealingKey,
    private val signIn: SignIn,
    /** The fleet's own store: what was added, kept as `reader`. */
    private val store: PhoneStore,
    private val deviceName: String,
    /** Unix milliseconds. */
    private val now: () -> Long,
) {
    private data class Added(val key: String, val recipient: String)

    private var saved: Added? by mutableStateOf(
        store.read(FILE)?.let { text ->
            lenient { readJson(text) { val o = it.asObject(); Added(o.required("key") { k -> k.asString() }, o.required("recipient") { r -> r.asString() }) } }
        },
    )

    var busy: Boolean by mutableStateOf(false)
        private set
    var problem: String? by mutableStateOf(null)
        private set

    /** The fingerprint the sign-in page shows for this phone's key; null when the phone can't make one. */
    val fingerprint: String? by lazy { recipient()?.let(SealKeyAdds::fingerprint) }

    private fun recipient(): String? = key.recipient()?.takeIf(SealKeyAdds::recipientOk)

    /** Whether the sign-in service took this phone's key, signed by the approver key `keyID`. */
    fun isAdded(keyID: String): Boolean = saved?.let { it.key == keyID && it.recipient == recipient() } == true

    /**
     * Signs the add (her face or finger) and opens the sign-in page, where her passkey confirms it within ten minutes.
     * Closing the sheet or the prompt changes nothing.
     */
    suspend fun add(approver: Approver) {
        busy = true
        problem = null
        try {
            val base = approver.fleet?.issuer?.trimEnd('/')?.takeIf { it.startsWith("https://") }
                ?: throw SecretPutProblem("This fleet has no sign-in service.")
            val recipient = recipient() ?: throw SecretPutProblem("This phone can't make a key for that.")
            // The issuer exactly as discovery names it: the page refuses any other spelling.
            val issuer = lenient { readJson(read("$base/.well-known/openid-configuration")) { it.asObject().optional("issuer") { i -> i.asString() } } }
                ?.takeIf { it.trimEnd('/') == base } ?: throw SecretPutProblem("The fleet's sign-in service didn't say who it is.")
            val pin = SecretPuts.approverPin(read("$base/workload/approver_keys/${approver.keyID}"), approver.keyID)
            val body = SealKeyAdds.body(issuer, pin.tenant, pin.person, approver.keyID, recipient, SealKeyAdds.name(deviceName), now())
            val signature = try {
                approver.signSealKey(body, "Read your machines' summaries on this phone")
            } catch (_: SignerProblem.Cancelled) {
                return
            }
            val back = signIn.visit(SealKeyAdds.link(base, body, signature), SealKeyAdds.CALLBACK)
            if (SealKeyAdds.status(back) == true) {
                val added = Added(approver.keyID, recipient)
                store.write(FILE, jsonObjectOf("key" to added.key.json, "recipient" to added.recipient.json).toString())
                saved = added
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: SecretPutProblem) {
            problem = e.message
        } catch (e: SignerProblem.Refused) {
            problem = e.why
        } catch (_: SignerProblem.Missing) {
            problem = "This phone's approver key is gone. Set approvals up again."
        } catch (_: Exception) {
            problem = "That didn't go through. Try again."
        } finally {
            busy = false
        }
    }

    private suspend fun read(url: String): String {
        val (status, body) = try {
            reads.get(url)
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            throw SecretPutProblem("Couldn't reach the fleet's sign-in service.")
        }
        if (status == 404 && "/approver_keys/" in url) throw SecretPutProblem("The sign-in service doesn't know this phone's approver key. Set approvals up again.")
        if (status !in 200..299) throw SecretPutProblem("The fleet's sign-in service refused ($status).")
        return body
    }

    private companion object {
        const val FILE = "reader"
    }
}
