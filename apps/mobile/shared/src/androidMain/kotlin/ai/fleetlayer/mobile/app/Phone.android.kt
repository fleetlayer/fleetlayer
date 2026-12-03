package ai.fleetlayer.mobile.app

import android.content.Context
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager

/**
 * The Android app's places: its files and cache folders, its preferences as a file among its files, and the DSN its
 * build put in the manifest (`ai.fleetlayer.sentry-dsn`, from `SENTRY_DSN`).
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
    return Phone(
        files = files,
        cache = Folder(context.cacheDir.path),
        preferences = FilePreferences(files),
        sentryDsn = dsn?.takeIf { it.startsWith("https://") } ?: "",
        release = release,
        debug = context.applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE != 0,
    )
}
