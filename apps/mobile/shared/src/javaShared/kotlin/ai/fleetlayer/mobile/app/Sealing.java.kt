// Compiled into both Android and the JVM (shared/build.gradle.kts adds this folder to each).
package ai.fleetlayer.mobile.app

import java.security.GeneralSecurityException
import javax.crypto.Cipher
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * Seals with AES-GCM under `key` (on Android the Keystore's, which never leaves it): a version byte, the 12-byte nonce
 * the cipher chose, then the ciphertext and its 16-byte tag. Anything changed, or sealed under another key, doesn't open.
 */
class AesGcmSealer(private val key: () -> SecretKey) : Sealer {
    override fun seal(plain: ByteArray): ByteArray {
        val cipher = Cipher.getInstance(TRANSFORMATION)
        // The cipher picks the nonce: the Android Keystore allows nothing else.
        cipher.init(Cipher.ENCRYPT_MODE, key())
        cipher.updateAAD(AAD)
        val sealed = cipher.doFinal(plain)
        val nonce = cipher.iv
        require(nonce.size == NONCE) { "unexpected nonce size ${nonce.size}" }
        return byteArrayOf(VERSION) + nonce + sealed
    }

    override fun open(sealed: ByteArray): ByteArray? {
        if (sealed.size < 1 + NONCE + TAG / 8 || sealed[0] != VERSION) return null
        return try {
            val cipher = Cipher.getInstance(TRANSFORMATION)
            cipher.init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(TAG, sealed, 1, NONCE))
            cipher.updateAAD(AAD)
            cipher.doFinal(sealed, 1 + NONCE, sealed.size - 1 - NONCE)
        } catch (_: GeneralSecurityException) {
            null
        } catch (_: IllegalArgumentException) {
            null
        }
    }

    private companion object {
        const val TRANSFORMATION = "AES/GCM/NoPadding"
        const val VERSION: Byte = 1
        const val NONCE = 12
        const val TAG = 128

        /** What the sealed bytes are for: a file sealed for something else under the same key doesn't open as this. */
        val AAD = "ai.fleetlayer.mobile device tokens v1".encodeToByteArray()
    }
}
