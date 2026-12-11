package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.PushPermission
import ai.fleetlayer.mobile.core.PushPlatform
import ai.fleetlayer.mobile.core.PushRegistration
import ai.fleetlayer.mobile.ui.toByteArray
import ai.fleetlayer.mobile.ui.toNSData
import kotlinx.cinterop.ExperimentalForeignApi
import kotlinx.cinterop.alloc
import kotlinx.cinterop.memScoped
import kotlinx.cinterop.ptr
import kotlinx.cinterop.reinterpret
import kotlinx.cinterop.value
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import platform.CoreFoundation.CFRelease
import platform.CoreFoundation.CFTypeRefVar
import platform.CoreFoundation.kCFBooleanTrue
import platform.Foundation.NSBundle
import platform.Foundation.NSData
import platform.Foundation.NSOperatingSystemVersion
import platform.Foundation.NSProcessInfo
import platform.Foundation.dataWithContentsOfFile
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
import platform.Foundation.NSURL
import platform.UIKit.UIApplication
import platform.UIKit.UIApplicationOpenSettingsURLString
import platform.UserNotifications.UNAuthorizationOptionAlert
import platform.UserNotifications.UNAuthorizationStatusDenied
import platform.UserNotifications.UNAuthorizationStatusNotDetermined
import platform.UserNotifications.UNAuthorizationOptionBadge
import platform.UserNotifications.UNAuthorizationOptionSound
import platform.UserNotifications.UNUserNotificationCenter

/**
 * What the iPhone app's Swift side does for push, which Kotlin can't: the X-Wing key's recipient (CryptoKit's, in
 * AgePq.swift), Apple's push token (the app delegate's), and a tap on a notification. The host sets [recipient] when
 * it starts and calls the others as the system does.
 */
object IosPushBridge {
    /** The `age1pq1…` recipient of the identity a 32-byte seed makes; null before iOS 26. Set by the host. */
    var recipient: ((NSData) -> String?)? = null

    /** `UIApplication.shared.registerForRemoteNotifications()`, which Kotlin can't call (extensions can't). Set by the host. */
    var askApple: (() -> Unit)? = null

    internal var waiting: CompletableDeferred<String?>? = null
    internal var lastToken: String? = null

    /** Called when the token changes, so every fleet's relay hears it. Set by the app. */
    internal var changed: (() -> Unit)? = null

    /** What a tap on a notification opens, until the app takes it: the fleet's name and the `open` JSON. */
    var tapped: Pair<String, String?>? = null
        private set
    internal var onTap: ((String, String?) -> Unit)? = null

    /** `application(_:didRegisterForRemoteNotificationsWithDeviceToken:)`. */
    fun tokenArrived(token: NSData) {
        val hex = token.toByteArray().joinToString("") { (it.toInt() and 0xff).toString(16).padStart(2, '0') }
        val before = lastToken
        lastToken = hex
        waiting?.complete(hex)
        if (before != null && before != hex) changed?.invoke()
    }

    /** `application(_:didFailToRegisterForRemoteNotificationsWithError:)`: no push on this phone for now. */
    fun tokenFailed() {
        waiting?.complete(null)
    }

    /** A notification was tapped: its `fleet` and `open` (`userInfo`, as the notification service put them). */
    fun opened(fleet: String, open: String?) {
        val handle = onTap
        if (handle != null) handle(fleet, open) else tapped = fleet to open
    }

    internal fun takeTapped(): Pair<String, String?>? = tapped.also { tapped = null }
}

/**
 * Push on the iPhone (sc-9545): only from iOS 26, whose CryptoKit has the X-Wing key the notifications are sealed to.
 * Apple's sandbox for builds signed for development (their profile says `aps-environment` development), production
 * for the App Store's. Each fleet's registration (with its key's seed) is a Keychain item in the App Group, where the
 * notification service extension reads the seeds.
 */
@OptIn(ExperimentalForeignApi::class)
class IosPush(private val group: String?) : PushPlatform {
    override val app: String = NSBundle.mainBundle.bundleIdentifier ?: "ai.fleetlayer.app"

    override val platform: String?
        get() {
        val ios26 = NSProcessInfo.processInfo.isOperatingSystemAtLeastVersion(
            kotlinx.cinterop.cValue<NSOperatingSystemVersion> {
                majorVersion = 26
                minorVersion = 0
                patchVersion = 0
            },
        )
        return if (!ios26 || IosPushBridge.recipient == null || IosPushBridge.askApple == null) null else if (sandbox()) "apns-sandbox" else "apns"
    }

    override suspend fun token(): String? = withContext(Dispatchers.Main) {
        IosPushBridge.lastToken?.let { return@withContext it }
        val allowed = CompletableDeferred<Boolean>()
        UNUserNotificationCenter.currentNotificationCenter().requestAuthorizationWithOptions(
            UNAuthorizationOptionAlert or UNAuthorizationOptionSound or UNAuthorizationOptionBadge,
        ) { granted, _ -> allowed.complete(granted) }
        if (!allowed.await()) return@withContext null
        val arrived = CompletableDeferred<String?>()
        IosPushBridge.waiting = arrived
        val askApple = IosPushBridge.askApple ?: return@withContext null
        askApple()
        withTimeoutOrNull(30_000) { arrived.await() }.also { IosPushBridge.waiting = null }
    }

    override suspend fun permission(): PushPermission {
        val read = CompletableDeferred<PushPermission>()
        UNUserNotificationCenter.currentNotificationCenter().getNotificationSettingsWithCompletionHandler { settings ->
            read.complete(
                when (settings?.authorizationStatus) {
                    UNAuthorizationStatusNotDetermined -> PushPermission.NOT_ASKED
                    UNAuthorizationStatusDenied -> PushPermission.REFUSED
                    else -> PushPermission.ALLOWED
                },
            )
        }
        return read.await()
    }

    override fun openSettings() {
        val url = NSURL.URLWithString(UIApplicationOpenSettingsURLString) ?: return
        UIApplication.sharedApplication.openURL(url, emptyMap<Any?, Any?>(), null)
    }

    // Checked: an unchecked failure would leave 32 zero bytes, a key anyone can work out, and the relay could read
    // every push.
    override fun newSeed(): ByteArray = secureBytes(32)

    override fun listen(tokenChanged: () -> Unit, tapped: (fleet: String, open: String?) -> Unit) {
        IosPushBridge.changed = tokenChanged
        IosPushBridge.onTap = tapped
        IosPushBridge.takeTapped()?.let { (fleet, open) -> tapped(fleet, open) }
    }

    /** The app opens badge updates in the background (the app delegate's remote notification handler, sc-12464). */
    override val badges: Boolean = true

    override fun badge(count: Int) {
        UNUserNotificationCenter.currentNotificationCenter().setBadgeCount(count.coerceAtLeast(0).toLong(), withCompletionHandler = null)
    }

    override fun recipient(seed: ByteArray): String? = IosPushBridge.recipient?.invoke(seed.toNSData())

    override fun load(fleet: String): PushRegistration? = Cf.scoped { cf ->
        val query = cf.dictionary(*item(cf, fleet), kSecReturnData to kCFBooleanTrue)
        memScoped {
            val out = alloc<CFTypeRefVar>()
            if (SecItemCopyMatching(query, out.ptr) != errSecSuccess) return@scoped null
            val data = out.value ?: return@scoped null
            try {
                Cf.bytes(data.reinterpret())?.decodeToString()?.let { PushRegistration.read(it) }
            } finally {
                CFRelease(data)
            }
        }
    }

    override fun save(fleet: String, registration: PushRegistration?) {
        Cf.scoped { cf ->
            SecItemDelete(cf.dictionary(*item(cf, fleet)))
            if (registration == null) return@scoped
            SecItemAdd(
                cf.dictionary(
                    *item(cf, fleet),
                    kSecValueData to cf.data(registration.toJson().toString().encodeToByteArray()),
                    // The notification service opens notifications on a locked phone, once it has been unlocked
                    // since starting.
                    kSecAttrAccessible to kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
                ),
                null,
            )
        }
    }

    private fun item(cf: Cf, fleet: String) = listOfNotNull(
        kSecClass to kSecClassGenericPassword,
        kSecAttrService to cf.string(SERVICE),
        kSecAttrAccount to cf.string(fleet),
        group?.let { kSecAttrAccessGroup to cf.string(it) },
    ).toTypedArray()

    companion object {
        /** The Keychain service the notification service extension reads (NotificationService.swift). */
        const val SERVICE = "ai.fleetlayer.mobile.push"

        /** Whether this build's profile is a development one: its push token is for Apple's sandbox. */
        private fun sandbox(): Boolean {
            val path = NSBundle.mainBundle.pathForResource("embedded", "mobileprovision") ?: return false
            val text = NSData.dataWithContentsOfFile(path)?.toByteArray()?.decodeToString() ?: return false
            val at = text.indexOf("<key>aps-environment</key>")
            if (at < 0) return false
            return text.substring(at, minOf(text.length, at + 80)).contains("<string>development</string>")
        }
    }
}
