package ai.fleetlayer.mobile.app

import kotlin.experimental.ExperimentalNativeApi
import platform.Foundation.NSApplicationSupportDirectory
import platform.Foundation.NSBundle
import platform.Foundation.NSCachesDirectory
import platform.Foundation.NSFileManager
import platform.Foundation.NSURL
import platform.Foundation.NSUserDomainMask

/**
 * The iPhone's places, the iPhone app's own: Application Support for what's kept, Caches for the images, its
 * `UserDefaults`, and the DSN its build put in Info.plist (`SentryDSN`, from `SENTRY_DSN`); the device tokens in its
 * Keychain items, the approver keys in the Secure Enclave, `ASWebAuthenticationSession` for signing in and the phone's
 * own lock.
 */
@OptIn(ExperimentalNativeApi::class)
fun iosPhone(): Phone {
    fun folder(kind: ULong): Folder {
        val url = NSFileManager.defaultManager.URLsForDirectory(kind, NSUserDomainMask).firstOrNull() as? NSURL
        return Folder(url?.path ?: (temporaryPath() + "/fleetlayer"))
    }
    val info = NSBundle.mainBundle
    fun value(key: String): String? = info.objectForInfoDictionaryKey(key) as? String
    val dsn = value("SentryDSN")?.takeIf { it.startsWith("https://") } ?: ""
    val release = "${info.bundleIdentifier ?: "ai.fleetlayer.app"}@${value("CFBundleShortVersionString") ?: "?"}+${value("CFBundleVersion") ?: "?"}"
    return Phone(
        files = folder(NSApplicationSupportDirectory),
        cache = folder(NSCachesDirectory),
        preferences = UserDefaultsPreferences(),
        sentryDsn = dsn,
        release = release,
        debug = Platform.isDebugBinary,
        tokens = KeychainTokens(),
        approverKeys = SecureEnclaveKeys(),
        sheet = WebSheet(),
        lock = PhoneLock(),
    )
}
