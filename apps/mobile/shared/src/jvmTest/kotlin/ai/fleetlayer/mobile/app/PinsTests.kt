package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.app.Network.configure
import ai.fleetlayer.mobile.core.APIRequest
import com.sun.net.httpserver.HttpsConfigurator
import com.sun.net.httpserver.HttpsServer
import java.net.InetSocketAddress
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.MessageDigest
import java.security.PrivateKey
import java.security.Signature
import java.security.cert.CertificateFactory
import java.security.cert.X509Certificate
import java.security.spec.ECGenParameterSpec
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicInteger
import javax.net.ssl.KeyManagerFactory
import javax.net.ssl.SSLContext
import javax.net.ssl.TrustManagerFactory
import javax.net.ssl.X509TrustManager
import kotlin.io.encoding.Base64
import kotlin.test.AfterTest
import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.coroutines.runBlocking
import okhttp3.CertificatePinner

/**
 * Pins of a control plane's TLS key (sc-11359): the DER reader iOS's pinning uses, checked against the JDK's own
 * reading of real EC P-256 and RSA certificates, and the pinned OkHttp client (Android's) against a real TLS server.
 */
class PinsTests {
    private val ec = Made.certificate("EC")
    private val rsa = Made.certificate("RSA")

    private fun expected(made: Made): String =
        Base64.UrlSafe.withPadding(Base64.PaddingOption.ABSENT).encode(MessageDigest.getInstance("SHA-256").digest(made.certificate.publicKey.encoded))

    @Test
    fun theKeyIsReadFromRealCertificates() {
        for (made in listOf(ec, rsa)) {
            assertContentEquals(made.certificate.publicKey.encoded, Pins.spki(made.der), made.certificate.publicKey.algorithm)
            val pin = Pins.of(made.der)!!
            assertEquals(expected(made), pin)
            assertEquals(43, pin.length)
            assertTrue(Pins.valid(pin))
            // OkHttp's own pin of the same certificate is the same hash in standard base64.
            assertEquals(CertificatePinner.pin(made.certificate), "sha256/" + Pins.standard(pin))
            assertTrue(Pins.matches(made.der, listOf("x", pin)))
        }
        assertFalse(Pins.matches(ec.der, listOf(Pins.of(rsa.der)!!)))
        assertFalse(Pins.matches(ec.der, emptyList()))
    }

    @Test
    fun aCertificateCutShortOrWithMoreAfterItMatchesNothing() {
        for (made in listOf(ec, rsa)) {
            for (n in 0 until made.der.size) assertNull(Pins.spki(made.der.copyOf(n)), "cut to $n of ${made.der.size}")
            assertNull(Pins.spki(made.der + byteArrayOf(0)), "a byte after it")
            assertFalse(Pins.matches(made.der.copyOf(made.der.size - 1), listOf(expected(made))))
        }
        // An indefinite length, which DER never has.
        val indefinite = ec.der.copyOf().also { it[1] = 0x80.toByte() }
        assertNull(Pins.spki(indefinite))
        assertNull(Pins.spki(ByteArray(0)))
        assertNull(Pins.spki(byteArrayOf(0x30, 0x00)))
    }

    @Test
    fun aPinIsMadeStandardBase64ForOkHttpOnlyWhenItsOne() {
        val pin = Pins.of(ec.der)!!
        assertEquals(44, Pins.standard(pin)!!.length)
        assertTrue(Pins.standard(pin)!!.endsWith("="))
        assertNull(Pins.standard(pin.dropLast(1)))
        assertNull(Pins.standard(pin.dropLast(1) + "+"))
        assertNull(Pins.standard("sha256/$pin"))
    }

    // The pinned client (OkHttp, Android's engine) against a real TLS server on this machine.

    private val hits = AtomicInteger()
    private val server = HttpsServer.create(InetSocketAddress("127.0.0.1", 0), 0).apply {
        executor = Executors.newCachedThreadPool()
        httpsConfigurator = HttpsConfigurator(ec.serverContext())
        createContext("/v1/me") { exchange ->
            hits.incrementAndGet()
            val bytes = """{"person":{"id":"p1","handle":"sam"},"tenant":"t1","device":{"id":"d1"}}""".encodeToByteArray()
            exchange.sendResponseHeaders(200, bytes.size.toLong())
            exchange.responseBody.use { it.write(bytes) }
        }
        createContext("/away") { exchange ->
            exchange.responseHeaders.add("Location", "https://127.0.0.1:${address.port}/v1/me")
            exchange.sendResponseHeaders(302, -1)
            exchange.close()
        }
        start()
    }
    private val address = "https://127.0.0.1:${server.address.port}"

    @AfterTest
    fun stop() = server.stop(0)

    private fun client(host: String, pins: List<String>) = okHttpPinned(host, pins, { configure() }) {
        val trust = ec.trustManager()
        sslSocketFactory(SSLContext.getInstance("TLS").apply { init(null, arrayOf(trust), null) }.socketFactory, trust)
    }

    @Test
    fun thePinnedKeyIsAnswered() = runBlocking {
        val pin = Pins.of(ec.der)!!
        val http = client("127.0.0.1", listOf(Pins.of(rsa.der)!!, pin))
        assertEquals(200, Fetch(http, pinned = true).get("$address/v1/me").status)
        val answer = HttpTransport(http, Endpoint(address, "fld_test", listOf(pin))).send(APIRequest(path = "v1/me"))
        assertEquals(200, answer.status)
        assertEquals(2, hits.get())
    }

    @Test
    fun anotherKeyIsRefusedBeforeAnythingIsSent() = runBlocking {
        val other = Pins.of(rsa.der)!!
        val http = client("127.0.0.1", listOf(other))
        assertFailsWith<PinMismatch> { Fetch(http, pinned = true).postJson("$address/v1/me", """{"code":"flp_x"}""") }
        assertFailsWith<PinMismatch> { HttpTransport(http, Endpoint(address, "fld_test", listOf(other))).send(APIRequest(path = "v1/me")) }
        // Pins that aren't pins match nothing: still refused, never unpinned.
        assertFailsWith<PinMismatch> { Fetch(client("127.0.0.1", listOf("not a pin")), pinned = true).get("$address/v1/me") }
        assertFailsWith<PinMismatch> { Fetch(client("127.0.0.1", emptyList()), pinned = true).get("$address/v1/me") }
        assertEquals(0, hits.get(), "the server never saw a request")
    }

    @Test
    fun aPinnedFleetsClientSendsNothingButHttps() = runBlocking {
        // A plain-http server at a pinned host: the pinners only run in a TLS handshake, so the client itself refuses.
        val plain = com.sun.net.httpserver.HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0).apply {
            createContext("/") { exchange ->
                hits.incrementAndGet()
                exchange.sendResponseHeaders(200, -1)
                exchange.close()
            }
            start()
        }
        try {
            val at = "http://127.0.0.1:${plain.address.port}"
            val http = Network.pinned(at, listOf(Pins.of(ec.der)!!))
            assertFailsWith<PinMismatch> { Fetch(http, pinned = true).postJson("$at/v1/devices/pair", """{"code":"flp_x"}""") }
            assertFailsWith<PinMismatch> { HttpTransport(http, Endpoint(at, "fld_test", listOf(Pins.of(ec.der)!!))).send(APIRequest(path = "v1/me")) }
            assertEquals(0, hits.get(), "nothing went over http")
        } finally {
            plain.stop(0)
        }
    }

    @Test
    fun aPinnedClientGoesToNoOtherHostAndFollowsNoRedirect() = runBlocking {
        val pin = Pins.of(ec.der)!!
        // Pinned for another name: refused, though the key would match.
        assertFailsWith<PinMismatch> { Fetch(client("fleet.example.com", listOf(pin)), pinned = true).get("$address/v1/me") }
        assertEquals(0, hits.get())
        val away = Fetch(client("127.0.0.1", listOf(pin)), pinned = true).get("$address/away")
        assertEquals(302, away.status, "the redirect comes back as it is")
        assertEquals(0, hits.get(), "and isn't followed")
    }
}

/** A self-signed certificate for 127.0.0.1 and its key, made here with the JDK: DER written by hand, signed, read back by the JDK. */
private class Made(val certificate: X509Certificate, val der: ByteArray, val key: PrivateKey) {
    fun serverContext(): SSLContext {
        val password = "test".toCharArray()
        val store = KeyStore.getInstance("PKCS12").apply {
            load(null, null)
            setKeyEntry("key", key, password, arrayOf(certificate))
        }
        val keys = KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm()).apply { init(store, password) }
        return SSLContext.getInstance("TLS").apply { init(keys.keyManagers, null, null) }
    }

    fun trustManager(): X509TrustManager {
        val store = KeyStore.getInstance("PKCS12").apply {
            load(null, null)
            setCertificateEntry("cert", certificate)
        }
        return TrustManagerFactory.getInstance(TrustManagerFactory.getDefaultAlgorithm()).apply { init(store) }.trustManagers.single() as X509TrustManager
    }

    companion object {
        private fun length(n: Int): ByteArray = when {
            n < 0x80 -> byteArrayOf(n.toByte())
            n < 0x100 -> byteArrayOf(0x81.toByte(), n.toByte())
            else -> byteArrayOf(0x82.toByte(), (n shr 8).toByte(), n.toByte())
        }

        private fun tlv(tag: Int, vararg parts: ByteArray): ByteArray {
            val content = parts.fold(ByteArray(0)) { all, part -> all + part }
            return byteArrayOf(tag.toByte()) + length(content.size) + content
        }

        private fun seq(vararg parts: ByteArray) = tlv(0x30, *parts)

        private fun bytes(vararg values: Int) = ByteArray(values.size) { values[it].toByte() }

        private val COMMON_NAME = bytes(0x06, 0x03, 0x55, 0x04, 0x03)
        private val ALT_NAMES = bytes(0x06, 0x03, 0x55, 0x1D, 0x11)
        private val ECDSA_SHA256 = seq(bytes(0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02))
        private val RSA_SHA256 = seq(bytes(0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0B), bytes(0x05, 0x00))

        /** `algorithm`: `EC` (P-256) or `RSA` (2048 bits). */
        fun certificate(algorithm: String): Made {
            val pair = KeyPairGenerator.getInstance(algorithm).apply {
                if (algorithm == "EC") initialize(ECGenParameterSpec("secp256r1")) else initialize(2048)
            }.generateKeyPair()
            val (signedWith, signer) = if (algorithm == "EC") ECDSA_SHA256 to "SHA256withECDSA" else RSA_SHA256 to "SHA256withRSA"
            val name = seq(tlv(0x31, seq(COMMON_NAME, tlv(0x0C, "pin test".encodeToByteArray()))))
            val validity = seq(tlv(0x17, "250101000000Z".encodeToByteArray()), tlv(0x18, "20991231000000Z".encodeToByteArray()))
            val altNames = seq(seq(ALT_NAMES, tlv(0x04, seq(tlv(0x87, bytes(127, 0, 0, 1))))))
            val tbs = seq(tlv(0xA0, tlv(0x02, bytes(2))), tlv(0x02, bytes(0x01, 0x23)), signedWith, name, validity, name, pair.public.encoded, tlv(0xA3, altNames))
            val signature = Signature.getInstance(signer).apply {
                initSign(pair.private)
                update(tbs)
            }.sign()
            val der = seq(tbs, signedWith, tlv(0x03, bytes(0), signature))
            val certificate = CertificateFactory.getInstance("X.509").generateCertificate(der.inputStream()) as X509Certificate
            return Made(certificate, der, pair.private)
        }
    }
}
