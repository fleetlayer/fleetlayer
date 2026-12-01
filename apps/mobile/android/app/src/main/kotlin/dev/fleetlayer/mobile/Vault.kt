package dev.fleetlayer.mobile

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/** The fleet this phone is signed in to. */
data class Account(val address: String, val token: String)

/**
 * Where the device's token is kept: sealed by a key that never leaves the Android Keystore, so the app's files hold
 * only ciphertext. It's left out of backups (the manifest turns them off).
 */
class Vault(context: Context) {
    private val prefs = context.getSharedPreferences("fleet", Context.MODE_PRIVATE)

    private fun key(): SecretKey {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (store.getKey(ALIAS, null) as? SecretKey)?.let { return it }
        val maker = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        maker.init(
            KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .build())
        return maker.generateKey()
    }

    fun account(): Account? = runCatching {
        val address = prefs.getString("address", null) ?: return null
        val sealed = Base64.decode(prefs.getString("token", null) ?: return null, Base64.NO_WRAP)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, sealed, 0, 12))
        Account(address, cipher.doFinal(sealed, 12, sealed.size - 12).decodeToString())
    }.getOrNull()

    fun keep(account: Account) {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, key())
        val sealed = cipher.iv + cipher.doFinal(account.token.toByteArray())
        prefs.edit().putString("address", account.address).putString("token", Base64.encodeToString(sealed, Base64.NO_WRAP)).apply()
    }

    fun forget() {
        prefs.edit().clear().apply()
    }

    private companion object {
        const val ALIAS = "fleetlayer.device"
    }
}
