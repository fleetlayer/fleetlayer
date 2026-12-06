package ai.fleetlayer.mobile.app

import android.content.Context
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager

/**
 * The Android app's places: its files and cache folders, its preferences as a file among its files, and the DSN its
 * build put in the manifest (`ai.fleetlayer.sentry-dsn`, from `SENTRY_DSN`); the device tokens in a file sealed by a
 * key in the Android Keystore, the approver keys in its StrongBox or TEE, Custom Tabs for signing in and the phone's
 * own lock, and the share activity's [Handoff] and suggestions (sharing shortcuts). The host calls [Foreground.attach] with its activity, which the prompts and the sheet need.
 */
fun androidPhone(context: Context): Phone {
    val files = Folder(context.filesDir.path)
    val name = context.packageName
    val dsn = try {
        @Suppress("DEPRECATION")
        context.packageManager.getApplicationInfo(name, PackageManager.GET_META_DATA).metaData?.getString("ai.fleetlayer.sentry-dsn")
    } catch (_: PackageManager.NameNotFoundException) {
        null
    }
    val release = try {
        val info = context.packageManager.getPackageInfo(name, 0)
        "$name@${info.versionName ?: "?"}+${info.longVersionCode}"
    } catch (_: PackageManager.NameNotFoundException) {
        "$name@?+?"
    }
    val secrets = SealedTokens(files, keystoreSealer(), file = "secrets.sealed")
    return Phone(
        files = files,
        cache = Folder(context.cacheDir.path),
        preferences = FilePreferences(files),
        sentryDsn = dsn?.takeIf { it.startsWith("https://") } ?: "",
        release = release,
        debug = context.applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE != 0,
        tokens = SealedTokens(files, keystoreSealer()),
        secrets = secrets,
        approverKeys = KeystoreKeys(context),
        // The seed of this device's sealing key, kept with the other secrets the Keystore seals.
        sealingKey = AgePqSealingKey(
            load = { secrets.token(SEALING_KEY)?.let(::unhex) },
            keep = { seed ->
                secrets.set(seed.joinToString("") { b -> (b.toInt() and 0xff).toString(16).padStart(2, '0') }, SEALING_KEY)
                secrets.token(SEALING_KEY) != null
            },
        ),
        sheet = CustomTabSheet(),
        lock = PhoneLock(context),
        handoff = files.folder("share"),
        suggestions = ShortcutSuggestions(context),
    )
}

private const val SEALING_KEY = "sealing-key"

private fun unhex(s: String): ByteArray? =
    if (s.length % 2 != 0) null else runCatching { ByteArray(s.length / 2) { s.substring(it * 2, it * 2 + 2).toInt(16).toByte() } }.getOrNull()
