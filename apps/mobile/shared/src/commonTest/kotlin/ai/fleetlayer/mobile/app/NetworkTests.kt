package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.app.Network.configure
import ai.fleetlayer.mobile.core.APIError
import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.OutboxMessage
import ai.fleetlayer.mobile.core.QueryItem
import io.ktor.client.HttpClient
import io.ktor.client.engine.mock.MockEngine
import io.ktor.client.engine.mock.MockRequestHandleScope
import io.ktor.client.engine.mock.respond
import io.ktor.client.engine.mock.toByteArray
import io.ktor.client.request.HttpRequestData
import io.ktor.client.request.HttpResponseData
import io.ktor.http.HttpHeaders
import io.ktor.http.HttpStatusCode
import io.ktor.http.headersOf
import io.ktor.utils.io.ByteReadChannel
import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.test.runTest

class NetworkTests {
    private val endpoint = Endpoint("https://fleet.example.com", "fld_test")

    /** A client over a made-up engine that answers with `answer`, and every request it saw. */
    private class Mock(answer: suspend MockRequestHandleScope.(HttpRequestData) -> HttpResponseData) {
        val seen = mutableListOf<HttpRequestData>()
        val http = HttpClient(MockEngine { request -> seen += request; answer(request) }) { configure() }
    }

    private fun json(text: String, status: HttpStatusCode = HttpStatusCode.OK): suspend MockRequestHandleScope.(HttpRequestData) -> HttpResponseData =
        { respond(ByteReadChannel(text), status, headersOf(HttpHeaders.ContentType, "application/json")) }

    @Test
    fun aRequestGoesWithTheTokenItsHeadersAndItsBody() = runTest {
        val mock = Mock(json("""{"ok":true}"""))
        val request = APIRequest(
            method = "POST", path = "v1/sessions/say", query = listOf(QueryItem("to", "a b+c@node")),
            body = """{"to":"x"}""".encodeToByteArray(), headers = mapOf("X-Approver-Signature" to "sig"),
        )
        val answer = HttpTransport(mock.http, endpoint).send(request)
        assertEquals(200, answer.status)
        assertEquals("""{"ok":true}""", answer.body.decodeToString())
        val sent = mock.seen.single()
        assertEquals("POST", sent.method.value)
        // The address exactly as the core makes it: a `+` stays encoded, or a server reads a space.
        assertEquals(request.url(endpoint.address), sent.url.toString())
        assertEquals("https://fleet.example.com/v1/sessions/say?to=a%20b%2Bc@node", sent.url.toString())
        assertEquals("Bearer fld_test", sent.headers[HttpHeaders.Authorization])
        assertEquals("sig", sent.headers["X-Approver-Signature"])
        assertEquals("application/json", sent.body.contentType.toString())
        assertContentEquals("""{"to":"x"}""".encodeToByteArray(), sent.body.toByteArray())
    }

    @Test
    fun aGetHasNoBody() = runTest {
        val mock = Mock(json("{}"))
        HttpTransport(mock.http, endpoint).send(APIRequest.fleet)
        val sent = mock.seen.single()
        assertEquals("GET", sent.method.value)
        assertEquals(0, sent.body.toByteArray().size)
        assertNull(sent.body.contentType)
    }

    @Test
    fun everyStatusIsAnAnswerTheCoreReads() = runTest {
        for ((status, error) in listOf(
            401 to APIError.SignedOut, 404 to APIError.NotFound, 429 to APIError.TooManyRequests,
            503 to APIError.Server(503), 500 to APIError.Server(500), 409 to APIError.Conflict("busy", code = "busy"),
        )) {
            val mock = Mock(json("""{"error":"busy"}""", HttpStatusCode.fromValue(status)))
            val thrown = assertFailsWith<APIError> { Client(HttpTransport(mock.http, endpoint)).me() }
            assertEquals(error, thrown, "status $status")
        }
    }

    @Test
    fun noAnswerIsUnreachable() = runTest {
        val mock = Mock { throw IllegalStateException("connection refused") }
        val thrown = assertFailsWith<APIError> { Client(HttpTransport(mock.http, endpoint)).me() }
        assertEquals(APIError.Unreachable, thrown)
        // A message that got no answer is recorded as such, never as refused.
        val outcome = Client(HttpTransport(mock.http, endpoint)).say(OutboxMessage(id = "m1", to = "a@node", text = "hi", createdAt = kotlin.time.Instant.fromEpochSeconds(1_796_146_860), ifStatusChangedAt = null))
        assertEquals(ai.fleetlayer.mobile.core.SendOutcome.NoAnswer, outcome)
    }

    @Test
    fun aLongPollEndsWhenItsCallerIsCancelled() = runTest {
        val asked = CompletableDeferred<Unit>()
        val mock = Mock {
            asked.complete(Unit)
            awaitCancellation()
        }
        val waiting = async { HttpTransport(mock.http, endpoint).send(APIRequest.fleet(unless = "e1", wait = 50)) }
        asked.await()
        waiting.cancel()
        assertTrue(runCatching { waiting.await() }.exceptionOrNull() is kotlinx.coroutines.CancellationException)
        assertEquals("https://fleet.example.com/v1/fleet?unless=e1&wait=50", mock.seen.single().url.toString())
    }

    @Test
    fun aTimeoutThatComesAsACancellationIsNoAnswer() = runTest {
        // Not the caller's cancellation: the caller's loop must keep going, as after any other failure.
        val mock = Mock { throw kotlinx.coroutines.CancellationException("timed out") }
        val thrown = assertFailsWith<APIError> { Client(HttpTransport(mock.http, endpoint)).me() }
        assertEquals(APIError.Unreachable, thrown)
    }

    @Test
    fun aFetchReadsAtMostWhatItAsksFor() = runTest {
        val mock = Mock { respond(ByteReadChannel("x".repeat(1000)), HttpStatusCode.OK, headersOf(HttpHeaders.ContentType, "text/html")) }
        val answer = Fetch(mock.http).get("https://example.com/", most = 100)
        assertEquals(100, answer.body.size)
        assertEquals("text/html", answer.type)
        assertEquals("https://example.com/", answer.url)
    }

    @Test
    fun aFormEscapesAPlus() = runTest {
        val mock = Mock(json("{}"))
        Fetch(mock.http).postForm("https://signin.example.com/token", listOf("code" to "a+b c", "device_label" to "Sam's phone"))
        val body = mock.seen.single().body.toByteArray().decodeToString()
        assertEquals("code=a%2Bb+c&device_label=Sam%27s+phone", body)
    }
}
