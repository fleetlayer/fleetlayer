package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIError
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.Fleet
import kotlin.test.AfterTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertTrue
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TimeSource
import kotlinx.cinterop.ExperimentalForeignApi
import kotlinx.cinterop.alloc
import kotlinx.cinterop.convert
import kotlinx.cinterop.memScoped
import kotlinx.cinterop.ptr
import kotlinx.cinterop.reinterpret
import kotlinx.cinterop.sizeOf
import kotlinx.cinterop.value
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import platform.posix.AF_INET
import platform.posix.SOCK_STREAM
import platform.posix.bind
import platform.posix.close
import platform.posix.getsockname
import platform.posix.listen
import platform.posix.sockaddr
import platform.posix.sockaddr_in
import platform.posix.socket
import platform.posix.socklen_tVar

/** The real client over the Darwin engine (URLSession), against sockets on this machine. */
@OptIn(ExperimentalForeignApi::class)
class DarwinTests {
    /** A socket that takes connections and never answers: a request to it waits, as a long poll does. */
    private val listening: Int = socket(AF_INET, SOCK_STREAM, 0)
    private val port: Int = memScoped {
        val address = alloc<sockaddr_in>()
        address.sin_family = AF_INET.convert()
        // 127.0.0.1, in network byte order (the simulator runs little-endian).
        address.sin_addr.s_addr = 0x0100007fu
        address.sin_port = 0u
        check(bind(listening, address.ptr.reinterpret<sockaddr>(), sizeOf<sockaddr_in>().convert()) == 0)
        check(listen(listening, 8) == 0)
        val length = alloc<socklen_tVar>()
        length.value = sizeOf<sockaddr_in>().convert()
        getsockname(listening, address.ptr.reinterpret(), length.ptr)
        address.sin_port.toInt().let { ((it and 0xff) shl 8) or (it shr 8 and 0xff) }
    }

    @AfterTest
    fun stop() {
        close(listening)
    }

    @Test
    fun nobodyListeningIsUnreachable() = runBlocking {
        // Port 9 (discard) on this machine: nobody listens there in the simulator.
        val thrown = assertFailsWith<APIError> { Client(HttpTransport(Network.client, Endpoint("http://127.0.0.1:9", "fld_test"))).me() }
        assertEquals(APIError.Unreachable, thrown)
    }

    @Test
    fun cancellingALongPollEndsItAtOnce() = runBlocking {
        val client = Client(HttpTransport(Network.client, Endpoint("http://127.0.0.1:$port", "fld_test")))
        val waiting = async(Dispatchers.Default) { client.fleet(after = Fleet(etag = "e1")) }
        delay(300)
        assertTrue(waiting.isActive)
        val began = TimeSource.Monotonic.markNow()
        withTimeout(5.seconds) {
            waiting.cancel()
            waiting.join()
        }
        assertTrue(began.elapsedNow() < 2.seconds, "the cancel took ${began.elapsedNow()}")
    }

    @Test
    fun noByteForTooLongIsUnreachable() = runBlocking {
        val quick = Network.client(timeoutMillis = 1_000)
        val thrown = withTimeout(15.seconds) {
            assertFailsWith<APIError> { Client(HttpTransport(quick, Endpoint("http://127.0.0.1:$port", "fld_test"))).me() }
        }
        assertEquals(APIError.Unreachable, thrown)
    }
}
