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
 * own lock. With an App Group ([appGroup]), the share sheet's [Handoff] goes in its folder and each token has a copy
 * there in the Keychain, for the share extension.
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
        tokens = KeychainTokens(shared = appGroup()),
        secrets = KeychainTokens(service = KeychainTokens.SECRETS),
        approverKeys = SecureEnclaveKeys(),
        // The messages key where the share extension can seal with it too (sc-12541).
        messagesKeys = appGroup()?.let { SecureEnclaveKeys(group = it) },
        sheet = WebSheet(),
        lock = PhoneLock(),
        handoff = groupFolder(),
        suggestions = IntentSuggestions(),
        push = IosPush(appGroup()),
        sealingKey = IosSealingKey(),
    )
}

/**
 * The App Group the app and its share extension are in, as the build put it in Info.plist (`FleetlayerAppGroup`, from
 * `APP_GROUP`); null when the build has none or isn't signed for it, and then there's no share sheet.
 */
fun appGroup(): String? = (NSBundle.mainBundle.objectForInfoDictionaryKey("FleetlayerAppGroup") as? String)
    ?.takeIf { it.isNotBlank() && groupURL(it) != null }

/** The App Group's own folder: what the app writes there, the share extension reads. */
fun groupFolder(): Folder? = appGroup()?.let(::groupURL)?.path?.let(::Folder)

private fun groupURL(group: String): NSURL? = NSFileManager.defaultManager.containerURLForSecurityApplicationGroupIdentifier(group)
