package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIError
import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.Fleet
import com.sun.net.httpserver.HttpServer
import java.net.InetSocketAddress
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.test.AfterTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertTrue
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TimeSource
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout

/** The real client, over OkHttp (Android's engine), against a real server on this machine. */
class LocalServerTests {
    private val server = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0).apply { executor = java.util.concurrent.Executors.newCachedThreadPool() }
    private val address get() = "http://127.0.0.1:${server.address.port}"

    /** Released when a held request's connection is closed by the client. */
    private val closed = CountDownLatch(1)

    init {
        server.createContext("/v1/me") { exchange ->
            val token = exchange.requestHeaders.getFirst("Authorization")
            val (status, body) = if (token == "Bearer fld_test") 200 to """{"person":{"id":"p1","handle":"sam"},"tenant":"t1","device":{"id":"d1"}}""" else 401 to "{}"
            val bytes = body.encodeToByteArray()
            exchange.sendResponseHeaders(status, bytes.size.toLong())
            exchange.responseBody.use { it.write(bytes) }
        }
        server.createContext("/v1/fleet") { exchange ->
            // A long poll that never answers: holds the connection until the client goes, then notices.
            exchange.sendResponseHeaders(200, 0)
            try {
                repeat(600) {
                    Thread.sleep(50)
                    exchange.responseBody.write(' '.code)
                    exchange.responseBody.flush()
                }
            } catch (_: java.io.IOException) {
                closed.countDown()
            } finally {
                exchange.close()
            }
        }
        server.createContext("/slow") { exchange ->
            Thread.sleep(3_000)
            exchange.sendResponseHeaders(200, -1)
            exchange.close()
        }
        server.start()
    }

    @AfterTest
    fun stop() = server.stop(0)

    @Test
    fun aRequestIsAnswered() = runBlocking {
        val me = Client(HttpTransport(Network.client, Endpoint(address, "fld_test"))).me()
        assertEquals("sam", me.person.handle)
        assertFailsWith<APIError.SignedOut> { Client(HttpTransport(Network.client, Endpoint(address, "fld_wrong"))).me() }
        Unit
    }

    @Test
    fun cancellingALongPollClosesItsConnection() = runBlocking {
        val client = Client(HttpTransport(Network.client, Endpoint(address, "fld_test")))
        val waiting = async(Dispatchers.IO) { client.fleet(after = Fleet(etag = "e1")) }
        Thread.sleep(300)
        val began = TimeSource.Monotonic.markNow()
        waiting.cancel()
        waiting.join()
        assertTrue(began.elapsedNow() < 2.seconds, "the cancel took ${began.elapsedNow()}")
        // The server sees the connection go: nothing keeps waiting on the phone's behalf.
        assertTrue(withContext(Dispatchers.IO) { closed.await(5, TimeUnit.SECONDS) }, "the connection stayed open")
    }

    @Test
    fun noByteForTooLongIsUnreachable() = runBlocking {
        val quick = Network.client(timeoutMillis = 500)
        val thrown = withTimeout(10.seconds) {
            assertFailsWith<APIError> { Client(HttpTransport(quick, Endpoint(address, "fld_test"))).raw(APIRequest(path = "slow")) }
        }
        assertEquals(APIError.Unreachable, thrown)
    }

    @Test
    fun nobodyListeningIsUnreachable() = runBlocking {
        val port = java.net.ServerSocket(0).use { it.localPort }
        val thrown = assertFailsWith<APIError> { Client(HttpTransport(Network.client, Endpoint("http://127.0.0.1:$port", "fld_test"))).me() }
        assertEquals(APIError.Unreachable, thrown)
    }
}
