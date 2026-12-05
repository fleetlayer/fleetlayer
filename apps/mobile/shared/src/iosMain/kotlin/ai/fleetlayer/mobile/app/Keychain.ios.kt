package ai.fleetlayer.mobile.app

import kotlinx.cinterop.CPointer
import kotlinx.cinterop.ExperimentalForeignApi
import kotlinx.cinterop.IntVar
import kotlinx.cinterop.UByteVar
import kotlinx.cinterop.addressOf
import kotlinx.cinterop.alloc
import kotlinx.cinterop.convert
import kotlinx.cinterop.memScoped
import kotlinx.cinterop.ptr
import kotlinx.cinterop.readBytes
import kotlinx.cinterop.reinterpret
import kotlinx.cinterop.usePinned
import kotlinx.cinterop.value
import platform.CoreFoundation.CFDataCreate
import platform.CoreFoundation.CFDataGetBytePtr
import platform.CoreFoundation.CFDataGetLength
import platform.CoreFoundation.CFDataRef
import platform.CoreFoundation.CFDictionaryCreateMutable
import platform.CoreFoundation.CFDictionarySetValue
import platform.CoreFoundation.CFNumberCreate
import platform.CoreFoundation.CFMutableDictionaryRef
import platform.CoreFoundation.CFRelease
import platform.CoreFoundation.CFStringCreateWithCString
import platform.CoreFoundation.CFTypeRef
import platform.CoreFoundation.CFTypeRefVar
import platform.CoreFoundation.kCFAllocatorDefault
import platform.CoreFoundation.kCFBooleanTrue
import platform.CoreFoundation.kCFNumberSInt32Type
import platform.CoreFoundation.kCFStringEncodingUTF8
import platform.CoreFoundation.kCFTypeDictionaryKeyCallBacks
import platform.CoreFoundation.kCFTypeDictionaryValueCallBacks
import platform.Security.SecItemAdd
import platform.Security.SecItemCopyMatching
import platform.Security.SecItemDelete
import platform.Security.errSecSuccess
import platform.Security.kSecAttrAccessGroup
import platform.Security.kSecAttrAccessible
import platform.Security.kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
import platform.Security.kSecAttrAccount
import platform.Security.kSecAttrService
import platform.Security.kSecClass
import platform.Security.kSecClassGenericPassword
import platform.Security.kSecReturnData
import platform.Security.kSecValueData

/**
 * The device tokens in the Keychain, exactly as the iPhone app keeps them (its `Keychain` in Storage.swift): a generic
 * password per fleet, service `ai.fleetlayer.mobile.device-token`, account the fleet's [Account.tokenName], readable
 * only on this phone once it has been unlocked since starting. No access group is named, so the items are in the
 * app's own (its team's prefix and bundle ID): the app that replaces the iPhone app, under the same ID and team,
 * reads the tokens it saved.
 *
 * With [shared] (the App Group the share extension is in), each token also has a copy in that group, the only one the
 * extension can read: written and deleted with the app's own, and made for a token saved before there was a copy the
 * first time the app reads it. The extension reads the copy the same way (its query names no group either).
 */
@OptIn(ExperimentalForeignApi::class)
class KeychainTokens(private val shared: String? = null, private val service: String = SERVICE) : TokenStore {
    /** The tokens this run has checked have their copy in [shared]. */
    private val copied = mutableSetOf<String>()

    override fun token(name: String): String? = read(name, group = null)?.also { token ->
        if (shared != null && copied.add(name) && read(name, shared) == null) add(token, name, shared)
    }

    override fun set(token: String?, name: String) {
        Cf.scoped { cf ->
            // With no group named, this deletes the token's items in every group the app can reach; the copy is named
            // as well, so it never outlives the app's own.
            SecItemDelete(cf.dictionary(*item(cf, name)))
            if (shared != null) SecItemDelete(cf.dictionary(*item(cf, name, shared)))
        }
        if (token == null) return
        add(token, name, group = null)
        if (shared != null) {
            add(token, name, shared)
            copied += name
        }
    }

    private fun item(cf: Cf, name: String, group: String? = null): Array<Pair<CFTypeRef?, CFTypeRef?>> = listOfNotNull(
        kSecClass to kSecClassGenericPassword,
        kSecAttrService to cf.string(service),
        kSecAttrAccount to cf.string(name),
        group?.let { kSecAttrAccessGroup to cf.string(it) },
    ).toTypedArray()

    private fun add(token: String, name: String, group: String?) {
        Cf.scoped { cf ->
            val add = cf.dictionary(
                *item(cf, name, group),
                kSecValueData to cf.data(token.encodeToByteArray()),
                // Readable only on this phone, and only once it has been unlocked since starting.
                kSecAttrAccessible to kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
            )
            SecItemAdd(add, null)
        }
    }

    private fun read(name: String, group: String?): String? = Cf.scoped { cf ->
        val query = cf.dictionary(*item(cf, name, group), kSecReturnData to kCFBooleanTrue)
        memScoped {
            val out = alloc<CFTypeRefVar>()
            if (SecItemCopyMatching(query, out.ptr) != errSecSuccess) return@scoped null
            val data = out.value ?: return@scoped null
            try {
                Cf.bytes(data.reinterpret())?.decodeToString()
            } finally {
                CFRelease(data)
            }
        }
    }

    companion object {
        /** The iPhone app's `Keychain.service`. */
        const val SERVICE = "ai.fleetlayer.mobile.device-token"

        /** Secrets the app keeps on this phone alone ([ai.fleetlayer.mobile.app.Phone.secrets]), with no copy in the App Group. */
        const val SECRETS = "ai.fleetlayer.mobile.secrets"
    }
}

/** Core Foundation values made for one call, released together when it ends. */
@OptIn(ExperimentalForeignApi::class)
internal class Cf private constructor() {
    private val made = mutableListOf<CFTypeRef>()

    /** Keeps `value` until the scope ends, and answers it. */
    fun <T : CPointer<*>> own(value: T?): T? {
        value?.let { made += it.reinterpret() }
        return value
    }

    fun string(text: String): CFTypeRef? = own(CFStringCreateWithCString(kCFAllocatorDefault, text, kCFStringEncodingUTF8))

    fun number(value: Int): CFTypeRef? = own(
        memScoped {
            val held = alloc<IntVar>()
            held.value = value
            CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, held.ptr)
        },
    )

    fun data(bytes: ByteArray): CFTypeRef? = own(
        if (bytes.isEmpty()) {
            CFDataCreate(kCFAllocatorDefault, null, 0)
        } else {
            bytes.usePinned { CFDataCreate(kCFAllocatorDefault, it.addressOf(0).reinterpret<UByteVar>(), bytes.size.convert()) }
        },
    )

    fun dictionary(vararg pairs: Pair<CFTypeRef?, CFTypeRef?>): CFMutableDictionaryRef? {
        val dictionary = own(CFDictionaryCreateMutable(kCFAllocatorDefault, 0, kCFTypeDictionaryKeyCallBacks.ptr, kCFTypeDictionaryValueCallBacks.ptr))
        for ((key, value) in pairs) CFDictionarySetValue(dictionary, key, value)
        return dictionary
    }

    private fun release() {
        for (value in made.asReversed()) CFRelease(value)
        made.clear()
    }

    companion object {
        fun <R> scoped(work: (Cf) -> R): R {
            val cf = Cf()
            try {
                return work(cf)
            } finally {
                cf.release()
            }
        }

        /** A `CFData`'s bytes. */
        fun bytes(data: CFDataRef?): ByteArray? {
            data ?: return null
            val size = CFDataGetLength(data).toInt()
            if (size == 0) return ByteArray(0)
            return CFDataGetBytePtr(data)?.readBytes(size)
        }
    }
}
