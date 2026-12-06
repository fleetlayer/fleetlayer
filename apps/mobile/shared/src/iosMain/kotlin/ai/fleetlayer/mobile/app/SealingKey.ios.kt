package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.ui.toByteArray
import ai.fleetlayer.mobile.ui.toNSData
import kotlinx.cinterop.ExperimentalForeignApi
import kotlinx.cinterop.alloc
import kotlinx.cinterop.memScoped
import kotlinx.cinterop.ptr
import kotlinx.cinterop.reinterpret
import kotlinx.cinterop.value
import platform.CoreFoundation.CFRelease
import platform.CoreFoundation.CFTypeRef
import platform.CoreFoundation.CFTypeRefVar
import platform.CoreFoundation.kCFBooleanTrue
import platform.Foundation.NSData
import platform.Security.SecItemAdd
import platform.Security.SecItemCopyMatching
import platform.Security.SecItemDelete
import platform.Security.errSecDuplicateItem
import platform.Security.errSecSuccess
import platform.Security.kSecAttrAccessible
import platform.Security.kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
import platform.Security.kSecAttrAccount
import platform.Security.kSecAttrService
import platform.Security.kSecClass
import platform.Security.kSecClassGenericPassword
import platform.Security.kSecReturnData
import platform.Security.kSecValueData

/**
 * What the Swift side does for the sealing key, which Kotlin can't: the X-Wing key (CryptoKit, iOS 26, in AgePq.swift)
 * that a 32-byte seed makes. The host sets both when it starts; before iOS 26 they stay null and the phone has no
 * sealing key.
 */
object IosSealingBridge {
    /** The `age1pq1…` recipient of the identity a seed makes. */
    var recipient: ((NSData) -> String?)? = null

    /** The plaintext of a (dearmored) age file sealed to the identity a seed makes, or null. */
    var open: ((NSData, NSData) -> NSData?)? = null

    /** A secret put sealed to a node's X25519 and post-quantum recipients, armored, or null (AgeSeal.swift; sc-10401). */
    var sealToNode: ((String, String, NSData) -> String?)? = null
}

/**
 * This iPhone's sealing key (sc-9683): its seed made once and kept in the Keychain on this phone alone ([KeychainSeed]).
 * Kept with an add that never replaces: two first calls at once both end with the one seed that was kept. [recipientOf]
 * and [openWith] do the X-Wing part: the Swift bridge's when they're not given.
 */
@OptIn(ExperimentalForeignApi::class)
class IosSealingKey(
    private val store: SeedStore = KeychainSeed(),
    private val recipientOf: ((ByteArray) -> String?)? = null,
    private val openWith: ((ByteArray, ByteArray) -> ByteArray?)? = null,
) : SealingKey {
    private var seed: ByteArray? = null

    // The bridge is read at each call, not when the key is made: the host may set it after the app's model exists.
    private val recipientFn: ((ByteArray) -> String?)?
        get() = recipientOf ?: IosSealingBridge.recipient?.let { r -> { seed -> r(seed.toNSData()) } }
    private val openFn: ((ByteArray, ByteArray) -> ByteArray?)?
        get() = openWith ?: IosSealingBridge.open?.let { o -> { seed, file -> o(seed.toNSData(), file.toNSData())?.toByteArray() } }

    private fun seed(): ByteArray? {
        seed?.let { return it }
        // No X-Wing here (before iOS 26): no key is made that nothing could use.
        if (recipientFn == null || openFn == null) return null
        val kept = store.read() ?: secureBytes(32).let { made ->
            when (store.add(made)) {
                SeedStore.Added.KEPT -> made
                SeedStore.Added.TAKEN -> store.read()
                SeedStore.Added.FAILED -> null
            }
        }
        return kept?.takeIf { it.size == 32 }?.also { seed = it }
    }

    override fun recipient(): String? = seed()?.let { recipientFn?.invoke(it) }

    override fun open(file: ByteArray): ByteArray? = seed()?.let { openFn?.invoke(it, file) }

    /** Removes the key from this phone (tests; a person replacing their device's key). */
    fun forget() {
        seed = null
        store.delete()
    }
}

/** Where the sealing key's seed is kept: added only where there's none, so a key once kept is never replaced. */
interface SeedStore {
    enum class Added { KEPT, TAKEN, FAILED }

    fun read(): ByteArray?

    /** Keeps [seed] unless one is kept already ([Added.TAKEN]). */
    fun add(seed: ByteArray): Added

    fun delete()
}

/** The seed in the Keychain, on this phone alone: no access group, never synced, readable once unlocked since starting. */
@OptIn(ExperimentalForeignApi::class)
class KeychainSeed(private val service: String = SERVICE) : SeedStore {
    private fun item(cf: Cf): Array<Pair<CFTypeRef?, CFTypeRef?>> = arrayOf(
        kSecClass to kSecClassGenericPassword,
        kSecAttrService to cf.string(service),
        kSecAttrAccount to cf.string(ACCOUNT),
    )

    override fun add(seed: ByteArray): SeedStore.Added = Cf.scoped { cf ->
        val status = SecItemAdd(
            cf.dictionary(
                *item(cf),
                kSecValueData to cf.data(seed),
                kSecAttrAccessible to kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
            ),
            null,
        )
        when (status) {
            errSecSuccess -> SeedStore.Added.KEPT
            errSecDuplicateItem -> SeedStore.Added.TAKEN
            else -> SeedStore.Added.FAILED
        }
    }

    override fun read(): ByteArray? = Cf.scoped { cf ->
        val query = cf.dictionary(*item(cf), kSecReturnData to kCFBooleanTrue)
        memScoped {
            val out = alloc<CFTypeRefVar>()
            if (SecItemCopyMatching(query, out.ptr) != errSecSuccess) return@scoped null
            val data = out.value ?: return@scoped null
            try {
                Cf.bytes(data.reinterpret())
            } finally {
                CFRelease(data)
            }
        }
    }

    override fun delete() {
        Cf.scoped { cf -> SecItemDelete(cf.dictionary(*item(cf))) }
    }

    companion object {
        const val SERVICE = "ai.fleetlayer.mobile.sealing-key"
        private const val ACCOUNT = "device"
    }
}
