package dev.fleetlayer.mobile

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.util.Base64
import dev.fleetlayer.core.HttpRequest
import java.net.URL
import java.net.URLEncoder
import java.security.MessageDigest
import java.security.SecureRandom
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive

class SignInProblem(val text: String) : Exception(text)

/**
 * Signing this phone in at the fleet's sign-in service: OpenID Connect's authorization code flow with PKCE, as the
 * device client `mobile`. The person uses their passkey in their browser and says yes to adding the device; the token
 * response then carries a device token for the control plane.
 */
object SignIn {
    const val CLIENT = "mobile"
    const val REDIRECT = "ai.fleetlayer.mobile:/signin"

    private class Waiting(val fleet: String, val tokenEndpoint: String, val verifier: String, val state: String)

    /** The sign-in that's in the browser now. It doesn't outlive the app: a sign-in cut short starts again. */
    private var waiting: Waiting? = null

    private fun text(body: ByteArray, name: String): String? =
        runCatching { Json.parseToJsonElement(body.decodeToString()).jsonObject[name]?.jsonPrimitive?.content }.getOrNull()

    private fun random(bytes: Int): String = encoded(ByteArray(bytes).also { SecureRandom().nextBytes(it) })

    private fun encoded(bytes: ByteArray): String = Base64.encodeToString(bytes, Base64.URL_SAFE or Base64.NO_WRAP or Base64.NO_PADDING)

    private fun form(vararg fields: Pair<String, String>): String =
        fields.joinToString("&") { (name, value) -> "$name=${URLEncoder.encode(value, "UTF-8")}" }

    /** Opens the fleet's sign-in page in the browser. The answer comes back to the app as a link (`finish`). */
    suspend fun begin(context: Context, typed: String) {
        val fleet = address(typed) ?: throw SignInProblem("That isn't an address.")
        val plane = carry(HttpRequest("GET", URL(fleet, "/.well-known/fleetlayer").toString(), null, null), null)
        val service = plane?.takeIf { it.status == 200 }?.let { text(it.body, "signin") }?.let { address(it) }
            ?: throw SignInProblem("No fleet answered at that address.")
        val found = carry(HttpRequest("GET", URL(service, "/.well-known/openid-configuration").toString(), null, null), null)
            ?.takeIf { it.status == 200 } ?: throw SignInProblem("The fleet's sign-in service didn't answer.")
        val authorize = text(found.body, "authorization_endpoint")?.let { address(it) }
        val token = text(found.body, "token_endpoint")?.let { address(it) }
        // Both endpoints must be the service's own: the code and its verifier go nowhere else.
        if (authorize == null || token == null || authorize.host != service.host || token.host != service.host) {
            throw SignInProblem("That sign-in service points somewhere else.")
        }
        val asked = Waiting(fleet.toString(), token.toString(), verifier = random(48), state = random(24))
        val challenge = encoded(MessageDigest.getInstance("SHA-256").digest(asked.verifier.toByteArray()))
        val query = form(
            "response_type" to "code", "client_id" to CLIENT, "redirect_uri" to REDIRECT, "scope" to "openid",
            "state" to asked.state, "nonce" to random(24), "code_challenge" to challenge, "code_challenge_method" to "S256")
        waiting = asked
        val page = Uri.parse(authorize.toString() + (if (authorize.query == null) "?" else "&") + query)
        context.startActivity(Intent(Intent.ACTION_VIEW, page).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    }

    /** The link the sign-in page sent back: trades its code for the device's token. Null when it isn't ours. */
    suspend fun finish(back: Uri): Account? {
        val asked = waiting ?: return null
        if (back.scheme != "ai.fleetlayer.mobile" || back.path != "/signin") return null
        waiting = null
        val code = back.getQueryParameter("code")
        if (back.getQueryParameter("state") != asked.state || code == null) throw SignInProblem("Sign-in was refused.")
        val body = form(
            "grant_type" to "authorization_code", "client_id" to CLIENT, "code" to code, "redirect_uri" to REDIRECT,
            "code_verifier" to asked.verifier, "device_label" to (Build.MODEL ?: "Android phone"))
        val answer = carry(HttpRequest("POST", asked.tokenEndpoint, "application/x-www-form-urlencoded", body.toByteArray()), null)
            ?: throw SignInProblem("The sign-in service didn't answer.")
        val token = answer.takeIf { it.status == 200 }?.let { text(it.body, "fleetlayer_device_token") }
            ?: throw SignInProblem("This fleet doesn't add devices by sign-in yet.")
        return Account(asked.fleet, token)
    }
}
