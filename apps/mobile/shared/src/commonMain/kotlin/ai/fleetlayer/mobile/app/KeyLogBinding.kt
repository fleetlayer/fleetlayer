package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.KeyLog
import ai.fleetlayer.mobile.core.PlaneRootAdmin
import ai.fleetlayer.mobile.core.PlaneRootCrypto
import ai.fleetlayer.mobile.core.PlaneRootProblem
import ai.fleetlayer.mobile.core.PlaneRootState
import ai.fleetlayer.mobile.core.asArray
import ai.fleetlayer.mobile.core.asObject
import ai.fleetlayer.mobile.core.asString
import ai.fleetlayer.mobile.core.readJson
import ai.fleetlayer.mobile.core.requestBody
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonPrimitive

/** Where the key log's key stands for the fleet key ([KeyLogBinding.standing]). */
sealed class KeyLogStanding {
    /** One of the fleet key's admins vouches for the key the control plane serves: machines check records against it. */
    data class Vouched(val key: String) : KeyLogStanding()

    /**
     * No admin vouches for the key served now. `previous`: the last key this phone vouched for or saw vouched for
     * (sc-12423), or else the key the newest binding for another key named, when it differs: the control plane's key
     * log key has changed since, which only its operator should ever do.
     */
    data class NotVouched(val key: String, val previous: String?) : KeyLogStanding()

    /** The control plane serves no key of its own (no key_log_key_file), or none at all: nothing to vouch for. */
    data class NoKey(val why: String) : KeyLogStanding()
}

/**
 * Vouching for the control plane's key log key with this phone's admin key (sc-12411, docs/plane-root.md): the
 * binding, signed with the admin key, goes to `POST /v1/key-log/bindings`, as `fleetlayer plane root key-log` sends
 * one from a command line admin. Machines take records only with a log key one of the fleet key's admins vouches for
 * now, so a fleet whose only admin is a phone needs this. The admin key asks for the person's face or fingerprint each
 * time.
 */
class KeyLogBinding(
    private val client: Client<*>,
    private val roots: PlaneRoots,
    private val crypto: PlaneRootCrypto,
    /** Seconds since 1970. */
    private val now: () -> Long,
) {
    /** Where the key log's key stands for the fleet key `s`, from what the control plane serves now. */
    suspend fun standing(s: PlaneRootState): KeyLogStanding {
        val (key, bindings) = served() ?: return KeyLogStanding.NoKey(NO_LOG)
        KeyLog.refusal(key)?.let { return KeyLogStanding.NoKey(it) }
        if (KeyLog.vouched(key, bindings, s, crypto)) {
            roots.keepLogKey(s.root, key)
            return KeyLogStanding.Vouched(key)
        }
        val served = bindings.mapNotNull { b ->
            runCatching {
                val o = b.asObject()
                if (o.getValue("root").asString() != s.root) return@runCatching null
                (o.getValue("at") as JsonPrimitive).content.toLong() to o.getValue("key").asString()
            }.getOrNull()
            // A binding naming the served key is never the key before it: an unsigned one would read "changed from K to K".
        }.filter { it.second != key }.maxByOrNull { it.first }?.second
        // What this phone kept comes first: the plane's bindings aren't checked here, and dropping or making them up
        // mustn't make a changed key look like the first one, which vouchFirstTime would sign by itself.
        val kept = roots.keptLogKeys(s.root).lastOrNull()?.takeIf { it != key }
        return KeyLogStanding.NotVouched(key, kept ?: served)
    }

    /**
     * Vouches by itself, as just after making the kit or recovering, only the first time: when nothing was ever bound
     * for this fleet key, as far as the plane serves and this phone remembers, so there's no earlier key to compare with
     * (trust on first use, as the command line's `init`). A phone that recovers on a new device remembers nothing yet.
     * A key that changed since another binding is never vouched for without the person seeing both and asking for it:
     * catching a key nobody chose is what the binding is for. Whether it vouched.
     */
    suspend fun vouchFirstTime(s: PlaneRootState): Boolean {
        val standing = standing(s)
        if (standing !is KeyLogStanding.NotVouched || standing.previous != null) return false
        vouch(standing.key)
        return true
    }

    /**
     * Signs the binding of `key`, the one the person was shown (asking for their face or fingerprint), and sends it.
     * Refused when the control plane serves another key by now: nothing is signed that the person didn't see.
     */
    suspend fun vouch(key: String) {
        val (served, _) = served() ?: throw PlaneRootProblem(NO_LOG)
        if (served != key) throw PlaneRootProblem("Your control plane's key log key changed while you looked: check it again.")
        KeyLog.refusal(key)?.let { throw PlaneRootProblem(it) }
        val at = now()
        lateinit var signer: PlaneRootAdmin
        lateinit var root: String
        val signed = roots.signAsAdmin("Vouch for key log key ${KeyLog.id(key)}") { state, kid ->
            signer = state.admins.firstOrNull { it.kid == kid } ?: throw PlaneRootProblem("This phone isn't one of your fleet's admin devices.")
            root = state.root
            KeyLog.bytes(root, key, signer, at)
        }
        val body = KeyLog.json(root, key, signer, at, signed.signature)
        // Once the signed binding has gone, the answer is the control plane's: the screen closing doesn't cancel it.
        val answer = withContext(NonCancellable) {
            try {
                client.transport.send(APIRequest(method = "POST", path = "v1/key-log/bindings", body = requestBody(body)))
            } catch (e: kotlin.coroutines.cancellation.CancellationException) {
                throw e
            } catch (_: Exception) {
                throw PlaneRootProblem("Couldn't reach the control plane. Asking again is safe.")
            }
        }
        if (answer.status !in 200..299) throw PlaneRootProblem(BrowserPairing.refusal(answer))
        roots.keepLogKey(root, key)
    }

    /** The key log's key and its bindings, as `GET /.well-known/fleetlayer-key-log` serves them; null when it serves none. */
    private suspend fun served(): Pair<String, List<JsonElement>>? {
        val answer = try {
            client.transport.send(APIRequest(path = ".well-known/fleetlayer-key-log"))
        } catch (e: kotlin.coroutines.cancellation.CancellationException) {
            throw e
        } catch (_: Exception) {
            throw PlaneRootProblem("Couldn't reach the control plane.")
        }
        if (answer.status == 404) return null
        if (answer.status !in 200..299) throw PlaneRootProblem(BrowserPairing.refusal(answer))
        return try {
            readJson(answer.body.decodeToString()) { json ->
                val o = json.asObject()
                o.getValue("key").asString() to (o["bindings"]?.asArray() ?: emptyList())
            }
        } catch (_: Exception) {
            throw PlaneRootProblem("The control plane's key log answer isn't one this phone reads.")
        }
    }

    private companion object {
        const val NO_LOG = "Your control plane doesn't keep a key log yet."
    }
}
