package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.TransportResponse
import io.ktor.client.HttpClient
import io.ktor.client.HttpClientConfig
import io.ktor.client.plugins.HttpTimeout
import io.ktor.client.plugins.api.createClientPlugin
import io.ktor.client.plugins.timeout
import io.ktor.client.request.forms.FormDataContent
import io.ktor.client.request.header
import io.ktor.client.request.prepareRequest
import io.ktor.client.request.request
import io.ktor.client.request.setBody
import io.ktor.client.request.url
import io.ktor.client.statement.HttpResponse
import io.ktor.client.statement.bodyAsBytes
import io.ktor.client.statement.bodyAsChannel
import io.ktor.http.ContentType
import io.ktor.http.HttpHeaders
import io.ktor.http.HttpMethod
import io.ktor.http.URLProtocol
import io.ktor.http.Url
import io.ktor.http.content.ByteArrayContent
import io.ktor.http.parameters
import io.ktor.utils.io.readRemaining
import kotlin.coroutines.cancellation.CancellationException
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TimeSource
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.io.readByteArray

/**
 * The app's network: one HTTP client for every fleet and every plain fetch, over the platform's own HTTP stack
 * (URLSession on iOS, as the iPhone app's `Network`; OkHttp on Android and the JVM), so requests share connections.
 */
object Network {
    /**
     * How long a request may go without a byte coming either way (and how long connecting may take): longer than the
     * longest wait the app asks the control plane for (50 seconds), as the iPhone app's `timeoutIntervalForRequest`.
     * A request as a whole has no limit, as there.
     */
    const val TIMEOUT_MILLIS = 75_000L

    /** The client the app uses, made on first use. */
    val client: HttpClient by lazy { client() }

    /** A client with these timeouts (a test's shorter ones). */
    fun client(timeoutMillis: Long = TIMEOUT_MILLIS): HttpClient = httpClient { configure(timeoutMillis) }

    private val pinnedClients = mutableMapOf<String, HttpClient>()

    /**
     * The client for a pinned fleet (sc-11359): it talks to `address`'s host only when the host presents one of
     * `pins`' keys, checked by the platform while the connection is set up, before any of a request goes (OkHttp's
     * `CertificatePinner` on Android and the JVM, a server-trust challenge handler on iOS); it follows no redirects, so
     * a pairing code or a device token can't be bounced to a host that isn't pinned. Pins that aren't pins match
     * nothing, and no pins at all refuses every connection. One client per host and set of pins, kept.
     */
    fun pinned(address: String, pins: List<String>): HttpClient {
        val host = Url(address).host.lowercase()
        val key = host + " " + pins.sorted().joinToString(",")
        return networkLocked {
            pinnedClients.getOrPut(key) {
                pinnedHttpClient(host, pins) {
                    configure()
                    install(HttpsOnly)
                }
            }
        }
    }

    /** What every client of the app's has, whatever its engine (a test's `MockEngine` too). */
    fun HttpClientConfig<*>.configure(timeoutMillis: Long = TIMEOUT_MILLIS) {
        // Every status is an answer the core reads (APIError.from): none is turned into an exception here.
        expectSuccess = false
        install(HttpTimeout) {
            connectTimeoutMillis = timeoutMillis
            socketTimeoutMillis = timeoutMillis
        }
    }
}

/**
 * A pinned client sends nothing but https: the pinners only run in a TLS handshake, so a request to `http://` would carry
 * the pairing code or the device token with no check at all. It's refused as a [PinMismatch] before anything goes.
 */
private val HttpsOnly = createClientPlugin("HttpsOnly") {
    onRequest { request, _ ->
        if (request.url.protocol != URLProtocol.HTTPS) throw PinMismatch()
    }
}

/** A client over the platform's engine: Darwin (URLSession) on iOS, OkHttp on Android and the JVM. */
internal expect fun httpClient(configure: HttpClientConfig<*>.() -> Unit): HttpClient

/**
 * A client over the platform's engine that connects to `host` only when it presents one of `pins`' keys ([Pins]),
 * refuses every other host, and follows no redirects (whatever `configure` says).
 */
internal expect fun pinnedHttpClient(host: String, pins: List<String>, configure: HttpClientConfig<*>.() -> Unit): HttpClient

/** Whether a request over a [pinnedHttpClient] failed because the server's key isn't one of the pins. */
internal expect fun pinMismatch(error: Throwable): Boolean

/** Runs `block` holding the network's one lock (the pinned clients' cache). */
internal expect fun <T> networkLocked(block: () -> T): T

/**
 * Whether a request failed because the phone says it isn't online. On iOS that's also how a connection to the local
 * network fails until the person has answered whether the app may reach it: [Fetch.patiently] waits through it.
 */
internal expect fun offline(error: Throwable): Boolean

/** No answer came: the core reads any exception from a transport as `APIError.Unreachable`. */
class NoAnswer(cause: Throwable? = null) : Exception("no answer", cause)

/**
 * A pinned fleet's server didn't present a pinned key (sc-11359), so nothing was sent. The core reads it as no answer,
 * as any exception from a transport; pairing names it ([NetworkSignIn.pair]).
 */
class PinMismatch(cause: Throwable? = null) : Exception("the server's key isn't the pinned one", cause)

/** `error` as a [PinMismatch] when it is one and the request was pinned; otherwise `error` itself. */
private fun refusal(pinned: Boolean, error: Throwable): Throwable = if (pinned && pinMismatch(error)) PinMismatch(error) else error

/**
 * Requests to one control plane as one device: the device's token, the request's own headers and its JSON body, and
 * the answer's status and body as they came. Anything short of an answer is thrown, and the core makes it
 * `APIError.Unreachable`; cancelling the caller (a screen going away mid long poll) cancels the request itself. A
 * pinned fleet's requests ([Endpoint.pins], over [Network.pinned]) refused for the server's key throw [PinMismatch].
 */
class HttpTransport(private val http: HttpClient, private val endpoint: Endpoint) : Transport {
    override suspend fun send(request: APIRequest): TransportResponse {
        try {
            val response = http.request {
                url(request.url(endpoint.address))
                method = HttpMethod.parse(request.method)
                for ((name, value) in request.allHeaders(endpoint.token)) {
                    // The body's type goes with the body.
                    if (!name.equals(HttpHeaders.ContentType, ignoreCase = true)) header(name, value)
                }
                request.body?.let { setBody(ByteArrayContent(it, ContentType.Application.Json)) }
                request.waitMillis?.let { wait -> timeout { socketTimeoutMillis = wait } }
            }
            return TransportResponse(response.status.value, response.bodyAsBytes())
        } catch (e: CancellationException) {
            // The caller was cancelled: so is the request. Otherwise it's a timeout that came as a cancellation, which
            // must not stop the caller's loop: it's no answer, like any other.
            currentCoroutineContext().ensureActive()
            throw refusal(endpoint.pins.isNotEmpty(), e).takeIf { it is PinMismatch } ?: NoAnswer(e)
        } catch (e: Exception) {
            throw refusal(endpoint.pins.isNotEmpty(), e)
        }
    }
}

/**
 * Plain requests outside a fleet's API: where a fleet's sign-in service is, that service's discovery and token
 * exchange, and a website's icon. Throws when no answer came. `pinned`: `http` is a [Network.pinned] client, and a
 * refusal for the server's key throws [PinMismatch].
 */
class Fetch(private val http: HttpClient, private val pinned: Boolean = false) {
    /** An answer: its status, the start of its body (at most what was asked for), its type, and where it came from after any redirects. */
    class Answer(val status: Int, val body: ByteArray, val type: String?, val url: String)

    /** `GET`s `url`. `timeoutMillis`: how long it may go without a byte. `most`: how much of the body is read. */
    suspend fun get(url: String, timeoutMillis: Long? = null, most: Int = 2_000_000): Answer = answer(most) {
        url(url)
        method = HttpMethod.Get
        if (timeoutMillis != null) timeout {
            connectTimeoutMillis = timeoutMillis
            socketTimeoutMillis = timeoutMillis
        }
    }

    /** `POST`s a form (`application/x-www-form-urlencoded`; a `+` in a value is escaped, since a form's `+` means a space). */
    suspend fun postForm(url: String, form: List<Pair<String, String>>, most: Int = 1_000_000): Answer = answer(most) {
        url(url)
        method = HttpMethod.Post
        setBody(FormDataContent(parameters { for ((name, value) in form) append(name, value) }))
    }

    /** `POST`s a JSON body. */
    suspend fun postJson(url: String, json: String, most: Int = 100_000): Answer = answer(most) {
        url(url)
        method = HttpMethod.Post
        setBody(ByteArrayContent(json.encodeToByteArray(), ContentType.Application.Json))
    }

    /**
     * Asks again while the phone says it isn't online, for up to two minutes: on iOS a fleet at a home address fails
     * that way until the person has answered whether the app may reach devices on their local network, and the next
     * try once they allow it goes through (the iPhone app's `SignIn.patiently`).
     */
    suspend fun <T> patiently(work: suspend () -> T): T {
        val end = TimeSource.Monotonic.markNow() + 120.seconds
        while (true) {
            try {
                return work()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                if (!offline(e) || end.hasPassedNow()) throw e
                delay(1.seconds)
            }
        }
    }

    private suspend fun answer(most: Int, build: io.ktor.client.request.HttpRequestBuilder.() -> Unit): Answer = try {
        http.prepareRequest(build).execute { response: HttpResponse ->
            val body = response.bodyAsChannel().readRemaining(most.toLong()).readByteArray()
            Answer(response.status.value, body, response.headers[HttpHeaders.ContentType], response.call.request.url.toString())
        }
    } catch (e: CancellationException) {
        currentCoroutineContext().ensureActive()
        throw refusal(pinned, e).takeIf { it is PinMismatch } ?: NoAnswer(e)
    } catch (e: Exception) {
        throw refusal(pinned, e)
    }
}
