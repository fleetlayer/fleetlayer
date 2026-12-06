package ai.fleetlayer.mobile.push

import org.bouncycastle.math.ec.rfc7748.X25519
import java.security.SecureRandom
import java.util.Base64
import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

/**
 * What the phone seals for a node (sc-10401). age 1.3.2 opened this sealer's files when it was written (nested, several
 * chunks, and empty); these keep the round trips and the nesting.
 */
class AgeSealTests {
    private val pq = AgePqIdentity.generate()
    private val xSecret = ByteArray(32).also { SecureRandom().nextBytes(it) }
    private val xPublic = ByteArray(32).also { X25519.scalarMultBase(xSecret, 0, it, 0) }
    private val xRecipient = Bech32.encode("age", xPublic)

    @Test
    fun theIdentityOpensWhatWasSealedToIt() {
        for (size in listOf(0, 1, 64 * 1024, 64 * 1024 + 1, 200_000)) {
            val plain = ByteArray(size) { (it % 251).toByte() }
            val sealed = AgeSeal.seal(plain, AgeSeal.pqStanza(AgeSeal.pqKey(pq.recipient)))
            assertContentEquals(plain, pq.open(sealed), "$size bytes")
        }
        assertNull(AgePqIdentity.generate().open(AgeSeal.seal(byteArrayOf(1), AgeSeal.pqStanza(AgeSeal.pqKey(pq.recipient)))))
    }

    @Test
    fun aNestedFileNeedsBothKeys() {
        val plain = """{"kind":"fleetlayer.dev/secret-put/1"}""".encodeToByteArray()
        val armored = AgeSeal.nested(xRecipient, pq.recipient, plain)
        assertTrue(armored.startsWith("-----BEGIN AGE ENCRYPTED FILE-----\n"))
        assertTrue(armored.endsWith("\n-----END AGE ENCRYPTED FILE-----\n"))
        assertTrue(armored.lines().all { it.length <= 64 })
        val file = dearmor(armored)
        assertNull(pq.open(file), "the post-quantum key alone opens nothing")
        val inner = assertNotNull(openX25519(file))
        assertTrue(inner.decodeToString(0, 21) == "age-encryption.org/v1")
        assertContentEquals(plain, pq.open(inner))
    }

    @Test
    fun recipientsOfTheWrongKindAreRefused() {
        assertFailsWith<IllegalArgumentException> { AgeSeal.x25519Key(pq.recipient) }
        assertFailsWith<IllegalArgumentException> { AgeSeal.pqKey(xRecipient) }
        assertFailsWith<IllegalArgumentException> { AgeSeal.nested("age1nope", pq.recipient, byteArrayOf()) }
    }

    private fun dearmor(s: String): ByteArray =
        Base64.getDecoder().decode(s.lines().filter { it.isNotEmpty() && !it.startsWith("-----") }.joinToString(""))

    /** age's X25519 recipient type, opened the way age opens it. */
    private fun openX25519(file: ByteArray): ByteArray? = openAge(file) { args, body ->
        if (args.size != 2 || args[0] != "X25519") return@openAge null
        val share = Base64.getDecoder().decode(args[1])
        val shared = ByteArray(32).also { X25519.scalarMult(xSecret, 0, share, 0, it, 0) }
        val wrap = hkdf(share + xPublic, shared, "age-encryption.org/v1/X25519".encodeToByteArray(), 32)
        chacha(wrap, ByteArray(12), body, decrypt = true)
    }
}
