package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.BrowserCode
import ai.fleetlayer.mobile.core.BrowserKey
import ai.fleetlayer.mobile.core.BrowserKeys
import ai.fleetlayer.mobile.core.BrowserPerson
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.PlaneRoot
import ai.fleetlayer.mobile.core.PlaneRootCrypto
import ai.fleetlayer.mobile.core.PlaneRootProblem
import ai.fleetlayer.mobile.core.TransportResponse
import ai.fleetlayer.mobile.core.asArray
import ai.fleetlayer.mobile.core.asObject
import ai.fleetlayer.mobile.core.jsonObjectOf
import ai.fleetlayer.mobile.core.lenient
import ai.fleetlayer.mobile.core.readJson
import ai.fleetlayer.mobile.core.requestBody
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.longOrNull

/**
 * Pairing a browser with the plane (sc-9994, docs/browser-keys.md): the plane's view-only dashboard signs in with a key
 * the browser keeps, and this phone, as one of the root's admins, says whose it is. The code comes from the browser's
 * pairing page (its QR code, or Copy code), and is checked here against the plane's own ID and its own dashboard's
 * address before the person is asked: anyone can make a code that names any address.
 */
class BrowserPairing(
    private val client: Client<*>,
    private val roots: PlaneRoots,
    private val crypto: PlaneRootCrypto,
    /** Seconds since 1970. */
    private val now: () -> Long,
) {
    /** Reads a pairing code and checks it's for this plane and its own dashboard. Throws [PlaneRootProblem] otherwise. */
    suspend fun check(text: String): BrowserCode {
        val code = BrowserKeys.parse(text, crypto)
        val made = roots.standing() as? RootStanding.Made ?: throw PlaneRootProblem("Your fleet has no recovery kit yet: make it first.")
        if (code.plane != made.plane) throw PlaneRootProblem("That code is for control plane ${code.plane}, not this one (${made.plane}).")
        if (!made.admin) throw PlaneRootProblem("This phone isn't one of your fleet's admin devices.")
        val dashboard = dashboard() ?: throw PlaneRootProblem("Your control plane has no dashboard address set, so no browser can be paired with it.")
        if (code.origin != dashboard) {
            throw PlaneRootProblem("That code comes from ${code.origin}, which isn't your fleet's dashboard ($dashboard). Don't pair it.")
        }
        return code
    }

    /** Signs the pairing with this phone's admin key (asking for the person's face or fingerprint) and sends it. */
    suspend fun pair(code: BrowserCode, person: BrowserPerson): BrowserKey {
        BrowserKeys.handleProblem(person.handle)?.let { throw PlaneRootProblem(it) }
        if (person is BrowserPerson.New) BrowserKeys.nameProblem(person.name)?.let { throw PlaneRootProblem(it) }
        val at = now()
        lateinit var fields: List<Pair<String, String>>
        val signed = roots.signAsAdmin("Pair ${code.label} with your fleet") { state, kid ->
            fields = BrowserKeys.enrolFields(code, state.root, person, at, kid)
            BrowserKeys.statement(BrowserKeys.ENROL, fields)
        }
        // Once the signed statement has gone, the answer is the plane's: the screen closing doesn't cancel it.
        val answer = withContext(NonCancellable) { post("v1/browser_keys", fields, signed.signature) }
        val o = lenient { readJson(answer.body.decodeToString()) { it.asObject() } }
            ?: throw PlaneRootProblem("The control plane paired it, but its answer couldn't be read. Check the list of browsers.")
        fun str(name: String) = (o[name] as? JsonPrimitive)?.takeIf { it.isString }?.content
        return BrowserKey(
            kid = str("kid") ?: "", handle = str("handle") ?: person.handle, label = str("label") ?: code.label, origin = code.origin,
            revoked = false, createdAt = at * 1000, lastUsedAt = null, fingerprint = str("fingerprint") ?: code.fingerprint,
        )
    }

    /** The browsers paired with the plane, the oldest first, unpaired ones included. Signed, so it asks for a face too. */
    suspend fun list(): List<BrowserKey> {
        val at = now()
        lateinit var fields: List<Pair<String, String>>
        val signed = roots.signAsAdmin("See the browsers paired with your fleet") { state, kid ->
            fields = BrowserKeys.listFields(state.plane, state.root, at, kid)
            BrowserKeys.statement(BrowserKeys.LIST, fields)
        }
        val answer = post("v1/browser_keys/list", fields, signed.signature)
        return lenient {
            readJson(answer.body.decodeToString()) { json ->
                json.asObject()["keys"]?.asArray()?.mapNotNull { item ->
                    val k = item.asObject()
                    fun str(name: String) = (k[name] as? JsonPrimitive)?.takeIf { it.isString }?.content
                    fun num(name: String) = (k[name] as? JsonPrimitive)?.takeIf { !it.isString }?.longOrNull
                    BrowserKey(
                        kid = str("kid") ?: return@mapNotNull null, handle = str("handle") ?: "", label = str("label") ?: "",
                        origin = str("origin") ?: "", revoked = str("status") == "revoked", createdAt = num("createdAt") ?: 0,
                        lastUsedAt = num("lastUsedAt"), fingerprint = str("fingerprint") ?: "",
                    )
                } ?: emptyList()
            }
        } ?: throw PlaneRootProblem("The control plane's list of browsers couldn't be read.")
    }

    /** Unpairs a browser: its dashboard sign-in stops working. Safe to send again. */
    suspend fun unpair(kid: String) {
        val at = now()
        lateinit var fields: List<Pair<String, String>>
        val signed = roots.signAsAdmin("Unpair a browser from your fleet") { state, by ->
            fields = BrowserKeys.revokeFields(state.plane, state.root, kid, at, by)
            BrowserKeys.statement(BrowserKeys.REVOKE, fields)
        }
        withContext(NonCancellable) { send("DELETE", "v1/browser_keys/$kid", fields, signed.signature) }
    }

    /** The plane's own dashboard address, as its control plane publishes it (`/.well-known/fleetlayer`, `dashboard`). */
    private suspend fun dashboard(): String? {
        val answer = try {
            client.transport.send(APIRequest(path = ".well-known/fleetlayer"))
        } catch (e: kotlin.coroutines.cancellation.CancellationException) {
            throw e
        } catch (_: Exception) {
            throw PlaneRootProblem("Couldn't reach the control plane.")
        }
        if (answer.status != 200) throw PlaneRootProblem("Couldn't read the control plane's address card (${answer.status}).")
        val raw = lenient { readJson(answer.body.decodeToString()) { (it.asObject()["dashboard"] as? JsonPrimitive)?.takeIf { p -> p.isString }?.content } }
        return raw?.let(BrowserKeys::origin)
    }

    private suspend fun post(path: String, fields: List<Pair<String, String>>, signature: ByteArray) = send("POST", path, fields, signature)

    private suspend fun send(method: String, path: String, fields: List<Pair<String, String>>, signature: ByteArray): TransportResponse {
        val body = jsonObjectOf("statement" to BrowserKeys.json(fields), "sig" to JsonPrimitive(PlaneRoot.base64url(signature)))
        val answer = try {
            client.transport.send(APIRequest(method = method, path = path, body = requestBody(body)))
        } catch (e: kotlin.coroutines.cancellation.CancellationException) {
            throw e
        } catch (_: Exception) {
            throw PlaneRootProblem("Couldn't reach the control plane. Asking again is safe.")
        }
        if (answer.status in 200..299) return answer
        throw PlaneRootProblem(refusal(answer))
    }

    companion object {
        /** The plane's refusal as the person reads it: its own words (plain text), or what its status means. */
        internal fun refusal(answer: TransportResponse): String {
            val said = answer.body.decodeToString().trim().filter { !it.isISOControl() }.take(300)
            if (said.isNotEmpty() && !said.startsWith("<") && !said.startsWith("{")) return said
            return when (answer.status) {
                400 -> "The control plane couldn't read that."
                403 -> "The control plane refused it: check this phone's clock, and that it's still one of your fleet's admin devices."
                404 -> "The control plane doesn't have that."
                409 -> "The control plane already has that."
                in 500..599 -> "The control plane isn't ready: try again in a minute."
                else -> "The control plane refused it (${answer.status})."
            }
        }
    }
}
