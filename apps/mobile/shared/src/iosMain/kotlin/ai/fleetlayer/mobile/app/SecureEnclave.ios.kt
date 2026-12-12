package ai.fleetlayer.mobile.app

import kotlinx.cinterop.BetaInteropApi
import kotlinx.cinterop.ExperimentalForeignApi
import kotlinx.cinterop.ObjCObjectVar
import kotlinx.cinterop.alloc
import kotlinx.cinterop.memScoped
import kotlinx.cinterop.ptr
import kotlinx.cinterop.reinterpret
import kotlinx.cinterop.value
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import platform.CoreFoundation.CFDictionaryGetValue
import platform.CoreFoundation.CFDictionaryRef
import platform.CoreFoundation.CFStringCompare
import platform.CoreFoundation.kCFCompareEqualTo
import platform.CoreFoundation.CFErrorGetCode
import platform.CoreFoundation.CFErrorRefVar
import platform.CoreFoundation.CFRelease
import platform.CoreFoundation.CFTypeRef
import platform.CoreFoundation.CFTypeRefVar
import platform.CoreFoundation.kCFAllocatorDefault
import platform.CoreFoundation.kCFBooleanTrue
import platform.Foundation.CFBridgingRetain
import platform.Foundation.NSError
import platform.Foundation.NSProcessInfo
import platform.LocalAuthentication.LAContext
import platform.LocalAuthentication.LAPolicyDeviceOwnerAuthenticationWithBiometrics
import platform.Security.SecAccessControlCreateWithFlags
import platform.Security.SecItemCopyMatching
import platform.Security.SecItemDelete
import platform.Security.SecKeyCopyAttributes
import platform.Security.SecKeyCopyExternalRepresentation
import platform.Security.SecKeyCopyPublicKey
import platform.Security.SecKeyCreateRandomKey
import platform.Security.SecKeyCreateSignature
import platform.Security.SecKeyRef
import platform.Security.errSecItemNotFound
import platform.Security.errSecSuccess
import platform.Security.kSecAccessControlBiometryCurrentSet
import platform.Security.kSecAccessControlPrivateKeyUsage
import platform.Security.kSecAttrAccessControl
import platform.Security.kSecAttrAccessGroup
import platform.Security.kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
import platform.Security.kSecAttrAccessibleWhenUnlockedThisDeviceOnly
import platform.Security.kSecAttrApplicationTag
import platform.Security.kSecAttrIsPermanent
import platform.Security.kSecAttrKeySizeInBits
import platform.Security.kSecAttrKeyType
import platform.Security.kSecAttrKeyTypeECSECPrimeRandom
import platform.Security.kSecAttrTokenID
import platform.Security.kSecAttrTokenIDSecureEnclave
import platform.Security.kSecClass
import platform.Security.kSecClassKey
import platform.Security.kSecKeyAlgorithmECDSASignatureMessageX962SHA256
import platform.Security.kSecPrivateKeyAttrs
import platform.Security.kSecReturnRef
import platform.Security.kSecUseAuthenticationContext
import platform.Security.kSecUseDataProtectionKeychain

/** Whether this build runs on a simulator, which has no Secure Enclave (the iPhone app's `targetEnvironment(simulator)`). */
internal expect val simulatorBuild: Boolean

/**
 * The approver keys in the iPhone's Secure Enclave, made as the iPhone app's `ApproverKeys` makes them (Keys.swift):
 * P-256 keys made in the Secure Enclave and never exportable, found by their application tag (`<tag>.sign`,
 * `<tag>.read`) in the app's own access group of the data protection keychain. The approving key has
 * `privateKeyUsage` and `biometryCurrentSet` (Face ID or Touch ID, tied to the faces and fingers enrolled when it was
 * made) and is usable only while the phone is unlocked; the reading key has `privateKeyUsage` alone, from the first
 * unlock on. So the keys the iPhone app enrolled are found and used as they are.
 *
 * Unlike the iPhone app, a simulator never gets a stand-in key in the ordinary keychain: there's no Secure Enclave
 * there, so it can't approve, and says so.
 *
 * With [group] (the App Group), its keys are made and found in that group alone: where the messages key is kept, so the
 * share sheet seals what it sends (sc-12541). Every program in the App Group can sign with a key there: the share
 * extension and the notifications extension, both our own. The messages key signs only says, so that's all they could
 * sign. Keys that approve are never made with a group.
 */
@OptIn(ExperimentalForeignApi::class, BetaInteropApi::class)
class SecureEnclaveKeys(private val group: String? = null) : ApproverHardware {
    override fun unavailable(): String? {
        if (simulatorBuild || NSProcessInfo.processInfo.environment["SIMULATOR_DEVICE_NAME"] != null) return SIMULATOR
        val context = LAContext()
        val code = memScoped {
            val error = alloc<ObjCObjectVar<NSError?>>()
            if (context.canEvaluatePolicy(LAPolicyDeviceOwnerAuthenticationWithBiometrics, error.ptr)) return null
            error.value?.code ?: 0L
        }
        return when (code) {
            LA_BIOMETRY_NOT_ENROLLED -> "Set up Face ID or Touch ID on this phone first: approving needs it."
            LA_PASSCODE_NOT_SET -> "Set a passcode and Face ID or Touch ID on this phone first: approving needs them."
            LA_BIOMETRY_LOCKOUT -> LOCKED_OUT
            LA_BIOMETRY_NOT_AVAILABLE -> "Face ID or Touch ID isn't available to Fleetlayer. Allow it in Settings, then try again."
            else -> "This phone can't check your face or fingerprint now, so it can't approve."
        }
    }

    override suspend fun make(name: String, presence: Boolean) = withContext(Dispatchers.Default) {
        Cf.scoped { cf ->
            memScoped {
                val error = alloc<CFErrorRefVar>()
                // Exactly the iPhone app's: the approving key only while the phone is unlocked, behind the faces or
                // fingers enrolled now; the reading key from the first unlock on, with no prompt.
                val flags = if (presence) kSecAccessControlPrivateKeyUsage or kSecAccessControlBiometryCurrentSet else kSecAccessControlPrivateKeyUsage
                val accessible = if (presence) kSecAttrAccessibleWhenUnlockedThisDeviceOnly else kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
                val access = cf.own(SecAccessControlCreateWithFlags(kCFAllocatorDefault, accessible, flags, error.ptr))
                    ?: throw HardwareProblem("This phone couldn't make its key. Try again.")
                val private = cf.dictionary(
                    *listOfNotNull(
                        kSecAttrIsPermanent to kCFBooleanTrue,
                        kSecAttrApplicationTag to cf.data(name.encodeToByteArray()),
                        kSecAttrAccessControl to access,
                        group?.let { kSecAttrAccessGroup to cf.string(it) },
                    ).toTypedArray(),
                )
                val attributes = cf.dictionary(
                    kSecAttrKeyType to kSecAttrKeyTypeECSECPrimeRandom,
                    kSecAttrKeySizeInBits to cf.number(256),
                    kSecUseDataProtectionKeychain to kCFBooleanTrue,
                    kSecPrivateKeyAttrs to private,
                    *listOfNotNull(group?.let { kSecAttrAccessGroup to cf.string(it) }).toTypedArray(),
                    // In the Secure Enclave, never anywhere else: with no enclave this fails, and nothing stands in.
                    kSecAttrTokenID to kSecAttrTokenIDSecureEnclave,
                )
                val key = SecKeyCreateRandomKey(attributes, error.ptr)
                    ?: throw HardwareProblem("This phone couldn't make its key in its Secure Enclave, so it can't approve.")
                CFRelease(key)
            }
        }
    }

    override fun find(name: String): HeldKey? = Cf.scoped { cf ->
        // Finding a key never prompts: only signing with the approving one does.
        val context = LAContext().apply { interactionNotAllowed = true }
        val key = lookUp(cf, name, context) ?: return@scoped null
        val public = publicKey(key)
        val inEnclave = tokenIsEnclave(key)
        // The approving key must refuse to sign without a face or fingerprint: tried here with no prompt allowed, it
        // signs nothing. A key that signs anyway skips the person, and is never used to approve.
        val refusesUnasked = probe(key) == null
        HeldKey(name, public, inHardware = inEnclave, presenceEveryUse = refusesUnasked)
    }

    override suspend fun sign(key: HeldKey, bytes: ByteArray, prompt: String?): HardwareSigned =
        if (prompt != null) ai.fleetlayer.mobile.ui.OwnPrompt.during { signNow(key, bytes, prompt) } else signNow(key, bytes, null)

    private suspend fun signNow(key: HeldKey, bytes: ByteArray, prompt: String?): HardwareSigned = withContext(Dispatchers.Default) {
        Cf.scoped { cf ->
            // A context of its own for this signature: an unlock a moment ago never counts (no reuse), and with
            // `prompt` the Secure Enclave asks for the face or finger it was made with before it signs.
            val context = LAContext()
            context.touchIDAuthenticationAllowableReuseDuration = 0.0
            if (prompt != null) context.localizedReason = prompt
            val found = try {
                lookUp(cf, key.name, context)
            } catch (e: HardwareProblem) {
                return@scoped HardwareSigned.Failed(e.why)
            } ?: return@scoped HardwareSigned.Gone
            // The very key that was vouched for, not one put in its place since.
            if (!publicKey(found).contentEquals(key.publicKey)) return@scoped HardwareSigned.Failed(CHANGED)
            memScoped {
                val error = alloc<CFErrorRefVar>()
                val data = cf.data(bytes)
                val signature = SecKeyCreateSignature(found, kSecKeyAlgorithmECDSASignatureMessageX962SHA256, data?.reinterpret(), error.ptr)
                if (signature != null) {
                    try {
                        return@memScoped HardwareSigned.Signature(Cf.bytes(signature) ?: ByteArray(0))
                    } finally {
                        CFRelease(signature)
                    }
                }
                val failure = error.value
                val code = failure?.let { CFErrorGetCode(it) } ?: 0L
                failure?.let { CFRelease(it) }
                outcome(code)
            }
        }
    }

    override fun delete(name: String) {
        Cf.scoped { cf -> SecItemDelete(query(cf, name)) }
    }

    private fun query(cf: Cf, name: String) = cf.dictionary(
        *listOfNotNull(
            kSecClass to kSecClassKey,
            kSecAttrKeyType to kSecAttrKeyTypeECSECPrimeRandom,
            kSecAttrApplicationTag to cf.data(name.encodeToByteArray()),
            kSecUseDataProtectionKeychain to kCFBooleanTrue,
            group?.let { kSecAttrAccessGroup to cf.string(it) },
        ).toTypedArray(),
    )

    /** The private key tagged `name`, used through `context`; null when there's none. */
    private fun lookUp(cf: Cf, name: String, context: LAContext): SecKeyRef? {
        val query = query(cf, name)
        platform.CoreFoundation.CFDictionarySetValue(query, kSecReturnRef, kCFBooleanTrue)
        val bridged: CFTypeRef? = cf.own(CFBridgingRetain(context)?.reinterpret())
        platform.CoreFoundation.CFDictionarySetValue(query, kSecUseAuthenticationContext, bridged)
        return memScoped {
            val out = alloc<CFTypeRefVar>()
            when (val status = SecItemCopyMatching(query, out.ptr)) {
                errSecSuccess -> cf.own(out.value)?.reinterpret()
                errSecItemNotFound -> null
                else -> throw HardwareProblem("This phone couldn't read its key (keychain error $status).")
            }
        }
    }

    private fun publicKey(key: SecKeyRef): ByteArray = memScoped {
        val half = SecKeyCopyPublicKey(key) ?: throw HardwareProblem("This phone's key has no public half.")
        try {
            val data = SecKeyCopyExternalRepresentation(half, null) ?: throw HardwareProblem("This phone's key has no public half.")
            try {
                Cf.bytes(data) ?: throw HardwareProblem("This phone's key has no public half.")
            } finally {
                CFRelease(data)
            }
        } finally {
            CFRelease(half)
        }
    }

    /** Whether the key is the Secure Enclave's, as the keychain says. */
    private fun tokenIsEnclave(key: SecKeyRef): Boolean {
        val attributes: CFDictionaryRef = SecKeyCopyAttributes(key) ?: return false
        try {
            val token = CFDictionaryGetValue(attributes, kSecAttrTokenID) ?: return false
            return CFStringCompare(token.reinterpret(), kSecAttrTokenIDSecureEnclave, 0u) == kCFCompareEqualTo
        } finally {
            CFRelease(attributes)
        }
    }

    /** A signature of bytes no request can be, with a key found through a context that allows no prompt. */
    private fun probe(key: SecKeyRef): ByteArray? = Cf.scoped { cf ->
        val signature = SecKeyCreateSignature(key, kSecKeyAlgorithmECDSASignatureMessageX962SHA256, cf.data(PROBE)?.reinterpret(), null)
            ?: return@scoped null
        try {
            Cf.bytes(signature)
        } finally {
            CFRelease(signature)
        }
    }

    /** What a failed signature's error code means: LocalAuthentication's codes, or the keychain's. */
    private fun outcome(code: Long): HardwareSigned = when (code) {
        LA_USER_CANCEL, LA_SYSTEM_CANCEL, LA_APP_CANCEL, LA_USER_FALLBACK, ERR_SEC_USER_CANCELED -> HardwareSigned.Cancelled
        ERR_SEC_ITEM_NOT_FOUND -> HardwareSigned.Gone
        LA_AUTHENTICATION_FAILED -> HardwareSigned.Failed("Face ID or Touch ID didn't recognise you, so nothing was approved.")
        LA_BIOMETRY_LOCKOUT -> HardwareSigned.Failed(LOCKED_OUT)
        LA_BIOMETRY_NOT_ENROLLED, LA_BIOMETRY_NOT_AVAILABLE, LA_PASSCODE_NOT_SET ->
            HardwareSigned.Failed("This phone can't check your face or fingerprint now, so nothing was approved.")
        else -> HardwareSigned.Failed("This phone couldn't sign with its key (error $code), so nothing was approved.")
    }

    private companion object {
        const val SIMULATOR = "A simulator has no Secure Enclave, so it can't approve. Use a phone."
        const val LOCKED_OUT = "Face ID or Touch ID is locked after too many tries. Unlock the phone with its passcode, then try again."
        const val CHANGED = "This phone's key changed while it was being used, so nothing was approved. Try again."

        /** No request's bytes start this way (`fleetlayer approver read v1`, `fleetlayer approval decision v2`). */
        val PROBE = "fleetlayer approver presence check: not a request".encodeToByteArray()

        // LAError's codes.
        const val LA_AUTHENTICATION_FAILED = -1L
        const val LA_USER_CANCEL = -2L
        const val LA_USER_FALLBACK = -3L
        const val LA_SYSTEM_CANCEL = -4L
        const val LA_PASSCODE_NOT_SET = -5L
        const val LA_BIOMETRY_NOT_AVAILABLE = -6L
        const val LA_BIOMETRY_NOT_ENROLLED = -7L
        const val LA_BIOMETRY_LOCKOUT = -8L
        const val LA_APP_CANCEL = -9L

        // The keychain's.
        const val ERR_SEC_USER_CANCELED = -128L
        const val ERR_SEC_ITEM_NOT_FOUND = -25300L
    }
}
