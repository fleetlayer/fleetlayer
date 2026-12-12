package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.app.Network.configure
import ai.fleetlayer.mobile.core.sha256
import ai.fleetlayer.mobile.demo.DemoOptions
import io.ktor.client.HttpClient
import io.ktor.client.engine.mock.MockEngine
import io.ktor.client.engine.mock.respond
import io.ktor.client.engine.mock.toByteArray
import io.ktor.http.HttpHeaders
import io.ktor.http.HttpStatusCode
import io.ktor.http.Url
import io.ktor.http.headersOf
import io.ktor.http.parseQueryString
import io.ktor.utils.io.ByteReadChannel
import kotlin.io.encoding.Base64
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.coroutines.test.runTest

class NetworkSignInTests {
    private val json = headersOf(HttpHeaders.ContentType, "application/json")

    /** A sign-in service at `signin.example.com`; `token` is what its token endpoint answers, `form` what it was sent. */
    private class Service(val discovery: String, val token: String = """{"fleetlayer_device_token":"fld_new"}""") {
        var form: Map<String, String> = emptyMap()
    }

    private fun http(service: Service) = HttpClient(
        MockEngine { request ->
            val headers = headersOf(HttpHeaders.ContentType, "application/json")
            when (request.url.toString()) {
                "https://fleet.example.com/.well-known/fleetlayer" -> respond(ByteReadChannel("""{"signin":"https://signin.example.com"}"""), HttpStatusCode.OK, headers)
                "https://signin.example.com/.well-known/openid-configuration" -> respond(ByteReadChannel(service.discovery), HttpStatusCode.OK, headers)
                "https://signin.example.com/token" -> {
                    service.form = parseQueryString(request.body.toByteArray().decodeToString()).entries().associate { it.key to it.value.single() }
                    respond(ByteReadChannel(service.token), HttpStatusCode.OK, headers)
                }
                else -> respond(ByteReadChannel("{}"), HttpStatusCode.NotFound, headers)
            }
        },
    ) { configure() }

    /** A sheet where the person signs in at once: the service sends them back with a code and the state it was given. */
    private class Agreeing : SignInSheet {
        var asked: Url? = null

        override suspend fun authenticate(url: String, callbackScheme: String): String {
            asked = Url(url)
            return "$callbackScheme:/signin?code=c1&state=${asked!!.parameters["state"]}"
        }

        override suspend fun open(page: String, callbackScheme: String) {}
    }

    private val good = """{"authorization_endpoint":"https://signin.example.com/authorize","token_endpoint":"https://signin.example.com/token"}"""

    /** A sheet that answers what the sign-in service would, and keeps the address it was opened at. */
    private class ComingBack(val answer: String?) : SignInSheet {
        var asked: String? = null

        override suspend fun authenticate(url: String, callbackScheme: String): String? {
            asked = url
            return answer
        }

        override suspend fun open(page: String, callbackScheme: String) {}
    }

    /**
     * A real fleet's passkey is asked for again at its sign-in service's `/login`, which sends the sheet back to the
     * app's own address; only that address counts as done. The made-up fleets, answered inside the app, ask for nothing.
     */
    @Test
    fun aPasskeyAgainIsAskedForAtTheSignInServiceAndCountsOnlyWhenItComesBack() = runTest {
        val back = ComingBack("ai.fleetlayer.mobile:/passkey")
        assertEquals(PasskeyAgain.Done, NetworkSignIn(Fetch(http(Service(good))), back, "Sam's phone").passkeyAgain("https://fleet.example.com"))
        assertEquals("https://signin.example.com/login?return=ai.fleetlayer.mobile%3A%2Fpasskey", back.asked)
        // Closed, or sent anywhere else (a service from before it could send the phone back): not done.
        assertEquals(PasskeyAgain.Cancelled, NetworkSignIn(Fetch(http(Service(good))), ComingBack(null), "Sam's phone").passkeyAgain("https://fleet.example.com"))
        assertEquals(PasskeyAgain.Cancelled, NetworkSignIn(Fetch(http(Service(good))), ComingBack("ai.fleetlayer.mobile:/signin?code=x"), "Sam's phone").passkeyAgain("https://fleet.example.com"))
        // A fleet that doesn't say where its sign-in is.
        assertEquals(
            PasskeyAgain.Unavailable(NetworkSignIn.NO_SERVICE),
            NetworkSignIn(Fetch(http(Service(good))), back, "Sam's phone").passkeyAgain("https://other.example.com"),
        )
        val signIn = NetworkSignIn(Fetch(http(Service(good))), NoSheet, "Sam's phone")
        assertEquals(PasskeyAgain.Done, signIn.passkeyAgain(DemoOptions.ADDRESS))
        assertEquals(PasskeyAgain.Done, DemoSignIn().passkeyAgain(DemoOptions.ADDRESS))
    }

    @Test
    fun theFleetSaysWhereItsSignInServiceIs() = runTest {
        val signIn = NetworkSignIn(Fetch(http(Service(good))), NoSheet, "Sam's phone")
        assertEquals("https://signin.example.com", signIn.service("fleet.example.com"))
        assertNull(signIn.service("other.example.com"))
        assertNull(signIn.service("not an address"))
    }

    @Test
    fun signingInGivesTheDeviceToken() = runTest {
        val service = Service(good)
        val sheet = Agreeing()
        val token = NetworkSignIn(Fetch(http(service)), sheet, "Sam's phone").run("signin.example.com")
        assertEquals("fld_new", token)
        val asked = sheet.asked!!
        assertEquals("signin.example.com", asked.host)
        assertEquals("/authorize", asked.encodedPath)
        assertEquals("mobile", asked.parameters["client_id"])
        assertEquals("ai.fleetlayer.mobile:/signin", asked.parameters["redirect_uri"])
        assertEquals("S256", asked.parameters["code_challenge_method"])
        // The verifier sent with the code is the one the challenge was made from.
        val verifier = service.form.getValue("code_verifier")
        val challenge = Base64.UrlSafe.withPadding(Base64.PaddingOption.ABSENT).encode(sha256(verifier.encodeToByteArray()))
        assertEquals(challenge, asked.parameters["code_challenge"])
        assertEquals("c1", service.form["code"])
        assertEquals("authorization_code", service.form["grant_type"])
        assertEquals("Sam's phone", service.form["device_label"])
    }

    @Test
    fun aServiceThatPointsElsewhereIsRefused() = runTest {
        val elsewhere = """{"authorization_endpoint":"https://signin.example.com/authorize","token_endpoint":"https://evil.example.com/token"}"""
        val problem = assertFailsWith<SignInProblem> { NetworkSignIn(Fetch(http(Service(elsewhere))), Agreeing(), "phone").run("signin.example.com") }
        assertEquals("That sign-in service points somewhere else.", problem.text)
    }

    @Test
    fun aFleetThatDoesntAddDevicesBySignInSaysSo() = runTest {
        val problem = assertFailsWith<SignInProblem> {
            NetworkSignIn(Fetch(http(Service(good, token = """{"access_token":"x"}"""))), Agreeing(), "phone").run("signin.example.com")
        }
        assertEquals("This fleet doesn't add devices by sign-in yet.", problem.text)
        val none = assertFailsWith<SignInProblem> { NetworkSignIn(Fetch(http(Service(good))), Agreeing(), "phone").run("nobody.example.com") }
        assertEquals("No sign-in service answered at that address.", none.text)
    }

    @Test
    fun aDifferentStateIsRefused() = runTest {
        val forged = object : SignInSheet {
            override suspend fun authenticate(url: String, callbackScheme: String) = "$callbackScheme:/signin?code=c1&state=other"
            override suspend fun open(page: String, callbackScheme: String) {}
        }
        val problem = assertFailsWith<SignInProblem> { NetworkSignIn(Fetch(http(Service(good))), forged, "phone").run("signin.example.com") }
        assertEquals("Sign-in was refused.", problem.text)
    }

    /** A sheet that sends back whatever `back` makes of the state it was given. */
    private class Answering(val back: (state: String) -> String?) : SignInSheet {
        override suspend fun authenticate(url: String, callbackScheme: String): String? = back(Url(url).parameters["state"]!!)

        override suspend fun open(page: String, callbackScheme: String) {}
    }

    @Test
    fun whatTheServiceSendsBackIsReadByItsQuery() = runTest {
        fun signIn(back: (String) -> String?) = NetworkSignIn(Fetch(http(Service(good))), Answering(back), "phone")
        // The person closed the sheet: no token, and nothing to say.
        assertNull(signIn { null }.run("signin.example.com"))
        // The service refused (they said no to adding the device): its error and the state, no code.
        val refused = assertFailsWith<SignInProblem> { signIn { "ai.fleetlayer.mobile:/signin?error=access_denied&state=$it" }.run("signin.example.com") }
        assertEquals("Sign-in was refused.", refused.text)
        // A code without the state, or in the fragment, is never taken.
        assertFailsWith<SignInProblem> { signIn { "ai.fleetlayer.mobile:/signin?code=c1" }.run("signin.example.com") }
        assertFailsWith<SignInProblem> { signIn { "ai.fleetlayer.mobile:/signin#code=c1&state=$it" }.run("signin.example.com") }
        // Escaped values read as they were sent, a fragment after the query ignored.
        val service = Service(good)
        val token = NetworkSignIn(Fetch(http(service)), Answering { "ai.fleetlayer.mobile:/signin?code=c%2B1&state=$it#x" }, "phone").run("signin.example.com")
        assertEquals("fld_new", token)
        assertEquals("c+1", service.form["code"])
    }

    @Test
    fun addressesJoinAsURLAppendingDoes() {
        assertEquals("https://a.example.com/.well-known/x", NetworkSignIn.join("https://a.example.com", ".well-known/x"))
        assertEquals("https://a.example.com/base/.well-known/x", NetworkSignIn.join("https://a.example.com/base/", ".well-known/x"))
    }

    @Test
    fun aLinkResolvesAgainstItsPage() {
        assertEquals("https://example.com/icon.png", Favicon.resolve("/icon.png", "https://example.com/docs/page"))
        assertEquals("https://example.com/docs/icon.png", Favicon.resolve("icon.png", "https://example.com/docs/page"))
        assertEquals("https://cdn.example.com/i.png", Favicon.resolve("//cdn.example.com/i.png", "https://example.com/"))
        assertEquals("https://other.example.com/i.png", Favicon.resolve("https://other.example.com/i.png", "https://example.com/"))
        assertEquals("https://example.com/icon.png", Favicon.resolve("icon.png", "https://example.com"))
    }

    @Test
    fun aWebsitesLargestIconIsFound() = runTest {
        val page = """<html><head><link rel="icon" href="/small.ico"><link rel="apple-touch-icon" sizes="180x180" href="/apple.png"></head></html>"""
        val http = HttpClient(
            MockEngine { request ->
                when (request.url.encodedPath) {
                    "/" -> respond(ByteReadChannel(page), HttpStatusCode.OK, headersOf(HttpHeaders.ContentType, "text/html"))
                    "/apple.png" -> respond(ByteReadChannel("PNG!"), HttpStatusCode.OK, headersOf(HttpHeaders.ContentType, "image/png"))
                    else -> respond(ByteReadChannel("nope"), HttpStatusCode.NotFound, json)
                }
            },
        ) { configure() }
        assertEquals("PNG!", Favicon.find(Fetch(http), "Example.com/some/page") { it.decodeToString() == "PNG!" }?.decodeToString())
        assertNull(Favicon.find(Fetch(http), "not a site") { true })
    }

    @Test
    fun aPinnedCodeGoesOnlyOverItsPinAndAnotherKeySaysWhereTheCodeCameFrom() = runTest {
        val code = "flp_abcdefghijklmnopqrstuvwxyz234567"
        val pin = "q1-v_Z8KdRgXh0bN3cWm4yTfLpA2sE7uJiO9xYz6Hk0"
        val asked = mutableListOf<String>()
        val plain = HttpClient(MockEngine { request -> asked += "plain ${request.url}"; respond(ByteReadChannel("{}"), HttpStatusCode.NotFound, json) }) { configure() }
        val overPin = HttpClient(MockEngine { request -> asked += "pinned ${request.url}"; respond(ByteReadChannel("""{"token":"fld_paired"}"""), HttpStatusCode.OK, json) }) { configure() }
        val made = mutableListOf<Pair<String, List<String>>>()
        val signIn = NetworkSignIn(Fetch(plain), NoSheet, "phone") { address, pins -> made += address to pins; Fetch(overPin, pinned = true) }
        assertEquals("fld_paired", signIn.pair("https://laptop.example.com:8443", code, listOf(pin)))
        assertEquals(listOf("pinned https://laptop.example.com:8443/v1/devices/pair"), asked)
        assertEquals(listOf("https://laptop.example.com:8443" to listOf(pin)), made)

        // A server with another key: nothing went, so the code isn't spent, and the screen says where it came from.
        val refused = HttpClient(MockEngine { throw PinMismatch() }) { configure() }
        val refusing = NetworkSignIn(Fetch(plain), NoSheet, "phone") { _, _ -> Fetch(refused, pinned = true) }
        val problem = assertFailsWith<PairProblem> { refusing.pair("https://laptop.example.com:8443", code, listOf(pin)) }
        assertEquals(
            "This code came from a different computer than the one answering at laptop.example.com:8443. Run fleetlayer phone on that computer again and scan the new code.",
            problem.text,
        )
        assertFalse(problem.final)

        // A link without a pin: the app's one client, as before.
        asked.clear()
        assertFailsWith<PairProblem> { signIn.pair("https://laptop.example.com", code) }
        assertEquals(listOf("plain https://laptop.example.com/v1/devices/pair"), asked)
    }

    @Test
    fun aRefusedCodeSaysWhyInTheAppsOwnWords() = runTest {
        val code = "flp_abcdefghijklmnopqrstuvwxyz234567"
        suspend fun refusedWith(body: String): PairProblem {
            val http = HttpClient(MockEngine { respond(ByteReadChannel(body), HttpStatusCode.Forbidden, json) }) { configure() }
            return assertFailsWith<PairProblem> { NetworkSignIn(Fetch(http), NoSheet, "phone").pair("https://laptop.example.com", code) }
        }
        val used = refusedWith("""{"error":"anything the fleet says","reason":"used"}""")
        assertEquals("That code was used already. Run fleetlayer phone on your computer for a new one.", used.text)
        assertTrue(used.final)
        assertEquals(
            "That code expired: a code works for 10 minutes. Run fleetlayer phone on your computer for a new one.",
            refusedWith("""{"reason":"expired"}""").text,
        )
        assertEquals(
            "That computer didn't make this code. Run fleetlayer phone on the computer you mean and scan its new code.",
            refusedWith("""{"reason":"wrong"}""").text,
        )
        // An older fleet answers in plain words: the words that cover all three.
        assertEquals(
            "That code is wrong, used or expired. Run fleetlayer phone on your computer for a new one.",
            refusedWith("that code is wrong, used or expired: make a new one on your computer").text,
        )
    }
}
