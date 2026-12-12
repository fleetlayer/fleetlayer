package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.asObject
import ai.fleetlayer.mobile.core.asString
import ai.fleetlayer.mobile.core.jsonObjectOf
import ai.fleetlayer.mobile.core.lenient
import ai.fleetlayer.mobile.core.optional
import ai.fleetlayer.mobile.core.readJson
import ai.fleetlayer.mobile.core.required
import ai.fleetlayer.mobile.core.sha256
import ai.fleetlayer.mobile.demo.DemoOptions
import io.ktor.http.URLBuilder
import io.ktor.http.Url
import io.ktor.http.parseQueryString
import kotlin.coroutines.cancellation.CancellationException
import kotlin.io.encoding.Base64
import kotlinx.serialization.json.JsonPrimitive

/**
 * The system's own sign-in sheet: `ASWebAuthenticationSession` on iOS (`WebSheet`), a Custom Tab on Android
 * (`CustomTabSheet`). [NoSheet] stands in where there's none (tests, the JVM).
 */
interface SignInSheet {
    /**
     * Shows `url` until the service sends the person back to `callbackScheme`: the address it sent them back to, or
     * null when the person closed the sheet. Throws [SignInProblem] when the sheet couldn't be shown or failed.
     */
    suspend fun authenticate(url: String, callbackScheme: String): String?

    /** Shows a page until it's closed or sends the person back to `callbackScheme`. */
    suspend fun open(page: String, callbackScheme: String)
}

/** No sign-in sheet (tests, the JVM): signing in at a service doesn't finish. */
object NoSheet : SignInSheet {
    override suspend fun authenticate(url: String, callbackScheme: String): String? = throw SignInProblem("Sign-in didn't finish.")

    override suspend fun open(page: String, callbackScheme: String) {}
}

/**
 * Signing this phone in at the fleet's sign-in service, over the network: the iPhone app's `SignIn`. OpenID Connect's
 * authorization code flow with PKCE as the device client [SignIn.CLIENT]; the person uses their passkey in `sheet` and
 * says yes to adding the device, and the token response carries a device token for the control plane.
 */
class NetworkSignIn(
    private val fetch: Fetch,
    private val sheet: SignInSheet,
    /** What the control plane lists this phone as. */
    private val deviceName: String,
    /** Plain requests that go only to a server presenting one of these keys ([Network.pinned]): a pinned pairing's. */
    private val pinnedFetch: (address: String, pins: List<String>) -> Fetch = { address, pins -> Fetch(Network.pinned(address, pins), pinned = true) },
) : SignIn {
    override suspend fun service(fleet: String): String? {
        val base = SignIn.url(fleet) ?: return null
        val answer = try {
            fetch.patiently { fetch.get(join(base, ".well-known/fleetlayer"), timeoutMillis = 15_000) }
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            return null
        }
        if (answer.status != 200) return null
        return lenient { readJson(answer.body.decodeToString()) { it.asObject().optional("signin") { s -> s.asString() } } }
    }

    override suspend fun run(service: String): String? {
        val base = SignIn.url(service) ?: throw SignInProblem("That isn't an address.")
        val found = try {
            val answer = fetch.patiently { fetch.get(join(base, ".well-known/openid-configuration")) }
            readJson(answer.body.decodeToString()) { json ->
                val o = json.asObject()
                Discovery(o.required("authorization_endpoint") { it.asString() }, o.required("token_endpoint") { it.asString() })
            }
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            throw SignInProblem("No sign-in service answered at that address.")
        }
        // Both endpoints must be the service's own: the code and its verifier go nowhere else.
        val home = Url(base)
        val asks = runCatching { Url(found.authorization) }.getOrNull()
        val takes = runCatching { Url(found.token) }.getOrNull()
        if (asks == null || takes == null || asks.host != home.host || takes.host != home.host || takes.protocol != home.protocol) {
            throw SignInProblem("That sign-in service points somewhere else.")
        }

        val verifier = random(48)
        val state = random(24)
        val challenge = encoded(sha256(verifier.encodeToByteArray()))
        val asking = URLBuilder(found.authorization).apply {
            parameters.append("response_type", "code")
            parameters.append("client_id", SignIn.CLIENT)
            parameters.append("redirect_uri", SignIn.REDIRECT)
            parameters.append("scope", "openid")
            parameters.append("state", state)
            parameters.append("nonce", random(24))
            parameters.append("code_challenge", challenge)
            parameters.append("code_challenge_method", "S256")
        }.buildString()

        val back = sheet.authenticate(asking, SignIn.SCHEME) ?: return null
        // The address it was sent back to (`ai.fleetlayer.mobile:/signin?code=…&state=…`), by its query alone.
        val answer = runCatching { parseQueryString(back.substringAfter('?', "").substringBefore('#')) }.getOrNull()
        val code = answer?.get("code")
        if (answer?.get("state") != state || code == null) throw SignInProblem("Sign-in was refused.")

        val tokens = try {
            fetch.postForm(
                found.token,
                listOf(
                    "grant_type" to "authorization_code",
                    "client_id" to SignIn.CLIENT,
                    "code" to code,
                    "redirect_uri" to SignIn.REDIRECT,
                    "code_verifier" to verifier,
                    "device_label" to deviceName,
                ),
            )
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            throw SignInProblem("The sign-in service didn't answer.")
        }
        if (tokens.status != 200) throw SignInProblem("This fleet doesn't add devices by sign-in yet.")
        val token = try {
            readJson(tokens.body.decodeToString()) { json -> json.asObject().optional("fleetlayer_device_token") { it.asString() } }
        } catch (_: Exception) {
            throw SignInProblem("The sign-in service didn't answer.")
        }
        return token ?: throw SignInProblem("This fleet doesn't add devices by sign-in yet.")
    }

    override suspend fun pair(fleet: String, code: String, pins: List<String>): String {
        val base = SignIn.url(fleet) ?: throw PairProblem("That isn't an address.", final = true)
        val body = jsonObjectOf("code" to JsonPrimitive(code), "label" to JsonPrimitive(deviceLabel(deviceName))).toString()
        val host = base.removePrefix("https://")
        // A link with a pin: the code goes only to the server whose key it names, never to one in the middle.
        val over = if (pins.isEmpty()) fetch else pinnedFetch(base, pins)
        val answer = try {
            over.patiently { over.postJson(join(base, "v1/devices/pair"), body) }
        } catch (e: CancellationException) {
            throw e
        } catch (_: PinMismatch) {
            // Nothing was sent, so the code isn't used up.
            throw PairProblem("This code came from a different computer than the one answering at $host. Run fleetlayer phone on that computer again and scan the new code.", final = false)
        } catch (_: Exception) {
            // The code isn't used up when no answer came: trying again may work.
            throw PairProblem("No answer from $host. Check your phone is on your tailnet, then try again.", final = false)
        }
        val text = answer.body.decodeToString()
        return when (answer.status) {
            200 -> try {
                readJson(text) { it.asObject().required("token") { t -> t.asString() } }
            } catch (_: Exception) {
                throw PairProblem("That address didn't answer as a Fleetlayer fleet.", final = false)
            }
            // The reason picks the app's own words; a fleet that gives none gets the words that cover all three.
            403 -> throw PairProblem(refusedWords(text), final = true)
            // Fixed words: the link chose this fleet, so it doesn't get to write the app's text.
            409 -> throw PairProblem("You have 20 devices on this computer's fleet already. Remove one, then scan again.", final = true)
            404, 405 -> throw PairProblem("This fleet doesn't pair phones with a code yet: update Fleetlayer on your computer.", final = true)
            else -> throw PairProblem("That address didn't answer as a Fleetlayer fleet.", final = false)
        }
    }

    private fun refusedWords(body: String): String {
        val reason = try {
            readJson(body) { it.asObject().optional("reason") { r -> r.asString() } }
        } catch (_: Exception) {
            null
        }
        return when (reason) {
            "used" -> "That code was used already. Run fleetlayer phone on your computer for a new one."
            "expired" -> "That code expired: a code works for 10 minutes. Run fleetlayer phone on your computer for a new one."
            "wrong" -> "That computer didn't make this code. Run fleetlayer phone on the computer you mean and scan its new code."
            else -> "That code is wrong, used or expired. Run fleetlayer phone on your computer for a new one."
        }
    }

    override suspend fun open(page: String, callbackScheme: String) = sheet.open(page, callbackScheme)

    override suspend fun visit(page: String, callbackScheme: String): String? = sheet.authenticate(page, callbackScheme)

    /**
     * The made-up fleets (answered inside the app) ask for nothing. For any other fleet the control plane takes a chat
     * share only with a passkey used in the last ten minutes in the sign-in session that added this device (its
     * `sid`). The sign-in service's `/login` asks for the passkey again in that session (the sheet shares the
     * browser's cookies, where the device was approved) and then sends the sheet to exactly the `return` address,
     * adding nothing: the control plane is what says whether it counted.
     */
    override suspend fun passkeyAgain(fleet: String): PasskeyAgain {
        if (fleet == DemoOptions.ADDRESS || fleet == DemoOptions.SECOND) return PasskeyAgain.Done
        val base = service(fleet)?.let { SignIn.url(it) } ?: return PasskeyAgain.Unavailable(NO_SERVICE)
        val asking = join(base, "login") + "?return=" + percentEncoded(PASSKEY_RETURN)
        val back = try {
            sheet.authenticate(asking, SignIn.SCHEME)
        } catch (e: SignInProblem) {
            return PasskeyAgain.Unavailable(e.message ?: NO_SERVICE)
        } ?: return PasskeyAgain.Cancelled
        return if (back.substringBefore('?').substringBefore('#') == PASSKEY_RETURN) PasskeyAgain.Done else PasskeyAgain.Cancelled
    }

    private class Discovery(val authorization: String, val token: String)

    companion object {
        /** Where `/login` sends the sheet back after the passkey: a plain path the sign-in service accepts. */
        const val PASSKEY_RETURN = "${SignIn.SCHEME}:/passkey"
        const val NO_SERVICE = "Couldn't reach this fleet's sign-in. Try again."

        /** `path` under the address `base`, as `URL.appending(path:)` makes it. */
        internal fun join(base: String, path: String): String {
            val end = base.indexOfAny(charArrayOf('?', '#')).let { if (it < 0) base.length else it }
            return base.substring(0, end).trimEnd('/') + "/" + path
        }

        private fun random(bytes: Int): String = encoded(secureBytes(bytes))

        private fun encoded(data: ByteArray): String = Base64.UrlSafe.withPadding(Base64.PaddingOption.ABSENT).encode(data)
    }
}
