package ai.fleetlayer.mobile.app

import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyInfo
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.KeyProperties
import android.security.keystore.StrongBoxUnavailableException
import androidx.biometric.BiometricManager
import androidx.biometric.BiometricManager.Authenticators.BIOMETRIC_STRONG
import androidx.biometric.BiometricManager.Authenticators.BIOMETRIC_WEAK
import androidx.biometric.BiometricManager.Authenticators.DEVICE_CREDENTIAL
import androidx.biometric.BiometricPrompt
import androidx.core.content.ContextCompat
import java.math.BigInteger
import java.security.KeyFactory
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.PrivateKey
import java.security.Signature
import java.security.interfaces.ECPublicKey
import java.security.spec.ECGenParameterSpec
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import kotlin.coroutines.resume
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext

private const val KEYSTORE = "AndroidKeyStore"

private fun keyStore(): KeyStore = KeyStore.getInstance(KEYSTORE).apply { load(null) }

/**
 * The approver keys in the Android Keystore: P-256 keys made in StrongBox when the phone has it, else in its TEE, and
 * never anywhere else (a key the Keystore says isn't in secure hardware is never used). The approving key needs a
 * strong biometric for every signature (no time window, no screen-lock fallback, as the iPhone app's
 * `biometryCurrentSet`), is invalidated when a fingerprint or face is enrolled, and is usable only while the phone is
 * unlocked; it's used only through `BiometricPrompt` with a `CryptoObject`, so the Keystore signs nothing until the
 * prompt has been answered. The reading key has no prompt. Named as the iPhone app's tags (`<tag>.sign`, `<tag>.read`).
 */
class KeystoreKeys(private val context: Context) : ApproverHardware {
    override fun unavailable(): String? = when (BiometricManager.from(context).canAuthenticate(BIOMETRIC_STRONG)) {
        BiometricManager.BIOMETRIC_SUCCESS -> null
        BiometricManager.BIOMETRIC_ERROR_NONE_ENROLLED -> "Set up a fingerprint or face unlock on this phone first: approving needs it."
        BiometricManager.BIOMETRIC_ERROR_NO_HARDWARE, BiometricManager.BIOMETRIC_ERROR_UNSUPPORTED ->
            "This phone has no fingerprint or face sensor strong enough to approve with."
        BiometricManager.BIOMETRIC_ERROR_HW_UNAVAILABLE -> "The fingerprint or face sensor isn't available right now. Try again."
        BiometricManager.BIOMETRIC_ERROR_SECURITY_UPDATE_REQUIRED -> "This phone needs a security update before it can approve."
        else -> "This phone can't check your fingerprint or face now, so it can't approve."
    }

    override suspend fun make(name: String, presence: Boolean) = withContext(Dispatchers.IO) {
        val strongBox = Build.VERSION.SDK_INT >= 28 && context.packageManager.hasSystemFeature(PackageManager.FEATURE_STRONGBOX_KEYSTORE)
        try {
            try {
                generate(name, presence, strongBox)
            } catch (_: StrongBoxUnavailableException) {
                // Said to have StrongBox, but it can't hold this key: the TEE does, and find() checks it's there.
                generate(name, presence, strongBox = false)
            }
        } catch (e: HardwareProblem) {
            throw e
        } catch (e: Exception) {
            throw HardwareProblem("This phone couldn't make its key in its secure hardware, so it can't approve.")
        }
    }

    private fun generate(name: String, presence: Boolean, strongBox: Boolean) {
        val spec = KeyGenParameterSpec.Builder(name, KeyProperties.PURPOSE_SIGN)
            .setAlgorithmParameterSpec(ECGenParameterSpec("secp256r1"))
            .setDigests(KeyProperties.DIGEST_SHA256)
            .setIsStrongBoxBacked(strongBox)
        if (presence) {
            spec.setUserAuthenticationRequired(true)
                .setInvalidatedByBiometricEnrollment(true)
                .setUnlockedDeviceRequired(true)
            // Every signature: a strong biometric for that one, never a window after an unlock, never the screen lock.
            if (Build.VERSION.SDK_INT >= 30) {
                spec.setUserAuthenticationParameters(0, KeyProperties.AUTH_BIOMETRIC_STRONG)
            } else {
                @Suppress("DEPRECATION")
                spec.setUserAuthenticationValidityDurationSeconds(-1)
            }
        }
        KeyPairGenerator.getInstance(KeyProperties.KEY_ALGORITHM_EC, KEYSTORE).apply { initialize(spec.build()) }.generateKeyPair()
    }

    override fun find(name: String): HeldKey? {
        val entry = try {
            keyStore().getEntry(name, null) as? KeyStore.PrivateKeyEntry
        } catch (_: Exception) {
            // A key whose fingerprints or face changed can't even be read: it's gone.
            null
        } ?: return null
        val private = entry.privateKey
        val info = try {
            KeyFactory.getInstance(private.algorithm, KEYSTORE).getKeySpec(private, KeyInfo::class.java)
        } catch (_: Exception) {
            throw HardwareProblem("This phone couldn't read its key's settings, so it can't use it.")
        }
        val public = entry.certificate.publicKey as? ECPublicKey ?: throw HardwareProblem("This phone's key isn't a P-256 key.")
        return HeldKey(name, x963(public), inHardware = inHardware(info), presenceEveryUse = presenceEveryUse(info), handle = private)
    }

    override suspend fun sign(key: HeldKey, bytes: ByteArray, prompt: String?): HardwareSigned {
        val private = key.handle as? PrivateKey ?: return HardwareSigned.Gone
        val signature = Signature.getInstance("SHA256withECDSA")
        try {
            signature.initSign(private)
        } catch (_: KeyPermanentlyInvalidatedException) {
            return HardwareSigned.Gone
        } catch (_: Exception) {
            return HardwareSigned.Failed("This phone couldn't use its key, so nothing was signed.")
        }
        if (prompt == null) {
            return withContext(Dispatchers.IO) {
                try {
                    signature.update(bytes)
                    HardwareSigned.Signature(signature.sign())
                } catch (_: Exception) {
                    HardwareSigned.Failed("This phone couldn't sign with its key.")
                }
            }
        }
        return withContext(Dispatchers.Main) { prompted(signature, bytes, prompt) }
    }

    /** The prompt, with the signature as its `CryptoObject`: the Keystore lets it sign only once the prompt succeeded. */
    private suspend fun prompted(signature: Signature, bytes: ByteArray, prompt: String): HardwareSigned {
        val activity = Foreground.activity ?: return HardwareSigned.Failed("Open Fleetlayer to approve.")
        return suspendCancellableCoroutine { going ->
            val asking = BiometricPrompt(
                activity,
                ContextCompat.getMainExecutor(activity),
                object : BiometricPrompt.AuthenticationCallback() {
                    override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) {
                        // Only the signature the prompt unlocked: none other is ever used.
                        val unlocked = result.cryptoObject?.signature
                        val answer = if (unlocked == null) {
                            HardwareSigned.Failed("The prompt didn't unlock the key, so nothing was approved.")
                        } else {
                            try {
                                unlocked.update(bytes)
                                HardwareSigned.Signature(unlocked.sign())
                            } catch (_: Exception) {
                                HardwareSigned.Failed("This phone couldn't sign with its key, so nothing was approved.")
                            }
                        }
                        if (going.isActive) going.resume(answer)
                    }

                    override fun onAuthenticationError(code: Int, words: CharSequence) {
                        if (going.isActive) going.resume(promptError(code, words))
                    }
                },
            )
            val info = BiometricPrompt.PromptInfo.Builder()
                .setTitle("Approve")
                .setDescription(prompt)
                .setNegativeButtonText("Cancel")
                .setAllowedAuthenticators(BIOMETRIC_STRONG)
                .setConfirmationRequired(true)
                .build()
            asking.authenticate(info, BiometricPrompt.CryptoObject(signature))
            going.invokeOnCancellation { asking.cancelAuthentication() }
        }
    }

    override fun delete(name: String) {
        try {
            keyStore().deleteEntry(name)
        } catch (_: Exception) {
        }
    }

    private companion object {
        fun inHardware(info: KeyInfo): Boolean = if (Build.VERSION.SDK_INT >= 31) {
            info.securityLevel == KeyProperties.SECURITY_LEVEL_TRUSTED_ENVIRONMENT || info.securityLevel == KeyProperties.SECURITY_LEVEL_STRONGBOX
        } else {
            @Suppress("DEPRECATION")
            info.isInsideSecureHardware
        }

        /** Whether the secure hardware itself asks for a strong biometric for every signature, and only that. */
        fun presenceEveryUse(info: KeyInfo): Boolean {
            if (!info.isUserAuthenticationRequired || !info.isUserAuthenticationRequirementEnforcedBySecureHardware) return false
            if (!info.isInvalidatedByBiometricEnrollment) return false
            // No time window (0 or -1: for every use)...
            if (info.userAuthenticationValidityDurationSeconds > 0) return false
            // ...and a strong biometric only, never the screen lock. Before Android 11 a key needing authentication for
            // every use can only be unlocked by a biometric prompt for that one operation.
            return Build.VERSION.SDK_INT < 30 || info.userAuthenticationType == KeyProperties.AUTH_BIOMETRIC_STRONG
        }

        /** The public key as the control plane takes it: X9.63, 0x04 then X and Y of 32 bytes each. */
        fun x963(key: ECPublicKey): ByteArray = byteArrayOf(4) + fixed(key.w.affineX) + fixed(key.w.affineY)

        private fun fixed(value: BigInteger): ByteArray {
            val bytes = value.toByteArray().dropWhile { it == 0.toByte() }.toByteArray()
            require(bytes.size <= 32) { "not a P-256 coordinate" }
            return ByteArray(32 - bytes.size) + bytes
        }

        fun promptError(code: Int, words: CharSequence): HardwareSigned = when (code) {
            BiometricPrompt.ERROR_USER_CANCELED, BiometricPrompt.ERROR_NEGATIVE_BUTTON, BiometricPrompt.ERROR_CANCELED -> HardwareSigned.Cancelled
            BiometricPrompt.ERROR_LOCKOUT, BiometricPrompt.ERROR_LOCKOUT_PERMANENT ->
                HardwareSigned.Failed("The fingerprint or face sensor is locked after too many tries. Unlock the phone, then try again.")
            BiometricPrompt.ERROR_NO_BIOMETRICS -> HardwareSigned.Failed("Set up a fingerprint or face unlock on this phone first: approving needs it.")
            BiometricPrompt.ERROR_HW_NOT_PRESENT, BiometricPrompt.ERROR_HW_UNAVAILABLE ->
                HardwareSigned.Failed("The fingerprint or face sensor isn't available right now, so nothing was approved.")
            else -> HardwareSigned.Failed("$words. Nothing was approved.")
        }
    }
}

/**
 * The device tokens' key: AES-256-GCM in the Android Keystore, needing no prompt (the tokens are read at every start),
 * made the first time it's needed. A file sealed with it is useless anywhere else.
 */
fun keystoreSealer(): Sealer = AesGcmSealer {
    val store = keyStore()
    (store.getKey(TOKENS_KEY, null) as? SecretKey) ?: KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, KEYSTORE).run {
        init(
            KeyGenParameterSpec.Builder(TOKENS_KEY, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build(),
        )
        generateKey()
    }
}

private const val TOKENS_KEY = "ai.fleetlayer.mobile.device-token"

/**
 * The phone's own lock: `BiometricPrompt` allowing a fingerprint or face or the screen lock, as the iPhone app's
 * `deviceOwnerAuthentication` allows Face ID, Touch ID or the passcode. A phone with no screen lock stays open. Before
 * Android 11 a screen-lock prompt can only be paired with any biometric, so it allows weak ones too there.
 */
class PhoneLock(private val context: Context) : DeviceLock {
    private val allowed = if (Build.VERSION.SDK_INT >= 30) BIOMETRIC_STRONG or DEVICE_CREDENTIAL else BIOMETRIC_WEAK or DEVICE_CREDENTIAL

    override fun available(): Boolean = BiometricManager.from(context).canAuthenticate(allowed) == BiometricManager.BIOMETRIC_SUCCESS

    override suspend fun unlock(reason: String): Boolean = withContext(Dispatchers.Main) {
        val activity = Foreground.activity ?: return@withContext false
        suspendCancellableCoroutine { going ->
            val asking = BiometricPrompt(
                activity,
                ContextCompat.getMainExecutor(activity),
                object : BiometricPrompt.AuthenticationCallback() {
                    override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) {
                        if (going.isActive) going.resume(true)
                    }

                    override fun onAuthenticationError(code: Int, words: CharSequence) {
                        if (going.isActive) going.resume(false)
                    }
                },
            )
            asking.authenticate(BiometricPrompt.PromptInfo.Builder().setTitle(reason).setAllowedAuthenticators(allowed).build())
            going.invokeOnCancellation { asking.cancelAuthentication() }
        }
    }
}
