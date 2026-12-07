package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIError
import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.NodeSealer
import ai.fleetlayer.mobile.core.PlaneRootCrypto
import ai.fleetlayer.mobile.core.SecretPutAnswer
import ai.fleetlayer.mobile.core.SecretPutProblem
import ai.fleetlayer.mobile.core.SecretPuts
import ai.fleetlayer.mobile.core.requestBody
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext

/**
 * Sends a secret from this phone to one of the person's machines (sc-10401). The value lives only in the call: it isn't
 * kept, logged or put in a draft.
 */
interface SecretSender {
    /**
     * Puts `value` on `node` as `name`, setting `env` in its sessions' `fleetlayer secrets run` and telling `session`
     * that it's there (never the value). Throws [SecretPutProblem] with what to show, [SignerProblem] from the prompt.
     */
    suspend fun put(node: String, name: String, value: String, env: String?, session: String?): SecretPutAnswer
}

/** Reads from the fleet's sign-in service: the status and the body. */
fun interface IssuerReads {
    suspend fun get(url: String): Pair<Int, String>
}

/**
 * The real one: the node's sealing keys from the fleet's own sign-in service (never the control plane's word), checked
 * against the workload key a person confirmed there; the put signed with the approver key behind Face ID or a
 * fingerprint; sealed to both of the node's keys, so the control plane carries only ciphertext; and the node's receipt
 * checked against the nonce inside.
 */
class SecretPutter(
    private val reads: IssuerReads,
    private val client: Client<*>,
    private val approver: Approver,
    /** The fleet's sign-in service, from the approver key's enrolment. */
    issuer: String,
    private val sealer: NodeSealer,
    private val crypto: PlaneRootCrypto,
    /** Unix milliseconds. */
    private val now: () -> Long,
) : SecretSender {
    private val issuer = issuer.trimEnd('/')

    override suspend fun put(node: String, name: String, value: String, env: String?, session: String?): SecretPutAnswer {
        if (!SecretPuts.pathSafe(node)) throw SecretPutProblem("$node isn't a machine's name.")
        if (!SecretPuts.nameOk(name)) throw SecretPutProblem("A name of letters, digits, -, _ and . (up to 64).")
        if (env != null && !SecretPuts.envOk(env)) throw SecretPutProblem("A variable in capitals ending in _KEY, _TOKEN, _SECRET or the like.")
        if (value.isEmpty()) throw SecretPutProblem("The secret is empty.")
        val pin = SecretPuts.approverPin(read("workload/approver_keys/${approver.keyID}", missing = KEY_MISSING), approver.keyID)
        val keys = SecretPuts.nodeKeys(read("workload/node_keys/${pin.tenant}/$node", missing = null), pin.tenant, node, crypto)
            ?: throw SecretPutProblem("$node hasn't given the sign-in service its keys: it takes secrets only once it has a sign-in service in node.yaml.")
        val nonce = SecretPuts.nonce(crypto.random32())
        val body = SecretPuts.body(node, name, value, pin.person, pin.tenant, now(), nonce, env, session)
        val sig = approver.signPut(body, "Send $name to $node")
        val sealed = sealer.nested(keys.x25519, keys.pq, SecretPuts.signed(body, sig, pin.person, approver.keyID))
            ?: throw SecretPutProblem("This phone can't seal to $node's keys.")
        // Once it's signed and sealed, the answer is the node's: the sheet closing doesn't cancel it.
        val answer = withContext(NonCancellable) {
            try {
                client.transport.send(APIRequest(method = "POST", path = "v1/secrets/put", body = requestBody(SecretPuts.request(node, name, sealed))))
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                throw SecretPutProblem("Couldn't reach the fleet. Sending it again is safe.")
            }
        }
        APIError.from(answer.status, answer.body)?.let { throw SecretPutProblem(it.message ?: "The fleet refused it (${answer.status}).") }
        return SecretPuts.answer(answer.body.decodeToString(), nonce)
    }

    private suspend fun read(path: String, missing: String?): String {
        val (status, body) = try {
            reads.get("$issuer/$path")
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            throw SecretPutProblem("Couldn't reach the fleet's sign-in service.")
        }
        if (status == 404 && missing != null) throw SecretPutProblem(missing)
        if (status !in 200..299) throw SecretPutProblem("The fleet's sign-in service refused ($status).")
        return body
    }

    private companion object {
        const val KEY_MISSING = "The sign-in service doesn't know this phone's approver key. Set approvals up again in Settings."
    }
}

/** The made-up fleet's: nothing leaves the phone, and the session is told when one is named. */
class DemoSecretSender : SecretSender {
    override suspend fun put(node: String, name: String, value: String, env: String?, session: String?): SecretPutAnswer {
        if (!SecretPuts.nameOk(name)) throw SecretPutProblem("A name of letters, digits, -, _ and . (up to 64).")
        if (env != null && !SecretPuts.envOk(env)) throw SecretPutProblem("A variable in capitals ending in _KEY, _TOKEN, _SECRET or the like.")
        delay(400)
        // A name that asks for it gets the refusal a machine whose keys don't check gives: the sheet's error, on screen.
        if (name.startsWith("refused")) throw SecretPutProblem("$node's keys at the sign-in service aren't signed by its key.")
        return SecretPutAnswer(told = session != null)
    }
}
