package ai.fleetlayer.mobile.app

import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull

/**
 * The device tokens' sealing, with a software AES key standing in for the Android Keystore's (the same cipher and the
 * same bytes; only where the key lives differs).
 */
class SealingTests {
    private fun key(): SecretKey = KeyGenerator.getInstance("AES").apply { init(256) }.generateKey()

    @Test
    fun whatIsSealedOpensWithTheSameKeyOnly() {
        val key = key()
        val sealer = AesGcmSealer { key }
        val plain = """{"https://fleet.example.com":"fld_secret"}""".encodeToByteArray()
        val sealed = sealer.seal(plain)
        assertEquals(1 + 12 + plain.size + 16, sealed.size)
        assertFalse("fld_secret" in sealed.decodeToString())
        assertContentEquals(plain, sealer.open(sealed))
        // A fresh nonce each time.
        assertFalse(sealed.contentEquals(sealer.seal(plain)))
        // Another phone's key, a changed byte, a cut file: nothing opens.
        val other = key()
        assertNull(AesGcmSealer { other }.open(sealed))
        assertNull(sealer.open(sealed.copyOf().also { it[20] = (it[20].toInt() xor 1).toByte() }))
        assertNull(sealer.open(sealed.copyOf(10)))
        assertNull(sealer.open(byteArrayOf(2) + sealed.copyOfRange(1, sealed.size)))
    }

    @Test
    fun sealedTokensRoundTripThroughTheCipher() {
        val key = key()
        val folder = Folder(temporaryPath() + "/fleetlayer-sealing-" + System.nanoTime())
        try {
            SealedTokens(folder, AesGcmSealer { key }).set("fld_secret", "https://fleet.example.com")
            assertFalse("fld_secret" in folder.read(SealedTokens.FILE)!!.decodeToString())
            assertEquals("fld_secret", SealedTokens(folder, AesGcmSealer { key }).token("https://fleet.example.com"))
        } finally {
            folder.delete()
        }
    }
}
