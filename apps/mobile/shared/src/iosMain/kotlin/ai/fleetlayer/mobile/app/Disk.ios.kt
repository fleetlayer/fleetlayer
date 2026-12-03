package ai.fleetlayer.mobile.app

import kotlin.time.Instant
import kotlinx.cinterop.BetaInteropApi
import kotlinx.cinterop.ExperimentalForeignApi
import kotlinx.cinterop.addressOf
import kotlinx.cinterop.convert
import kotlinx.cinterop.readBytes
import kotlinx.cinterop.usePinned
import platform.Foundation.NSData
import platform.Foundation.NSDataWritingAtomic
import platform.Foundation.NSDataWritingFileProtectionCompleteUntilFirstUserAuthentication
import platform.Foundation.NSDate
import platform.Foundation.NSFileManager
import platform.Foundation.NSFileModificationDate
import platform.Foundation.NSTemporaryDirectory
import platform.Foundation.NSUserDefaults
import platform.Foundation.create
import platform.Foundation.dataWithContentsOfFile
import platform.Foundation.timeIntervalSince1970
import platform.Foundation.writeToFile
import platform.Security.SecRandomCopyBytes
import platform.Security.errSecSuccess
import platform.Security.kSecRandomDefault

actual fun Folder(path: String): Folder = IosFolder(path)

@OptIn(ExperimentalForeignApi::class, BetaInteropApi::class)
private class IosFolder(override val path: String) : Folder {
    private val files get() = NSFileManager.defaultManager

    private fun at(name: String) = "$path/$name"

    override fun read(name: String): ByteArray? {
        if (!fileName(name)) return null
        val data = NSData.dataWithContentsOfFile(at(name)) ?: return null
        val size = data.length.toInt()
        if (size == 0) return ByteArray(0)
        return data.bytes?.readBytes(size)
    }

    override fun write(name: String, bytes: ByteArray): Boolean {
        if (!fileName(name)) return false
        if (!files.createDirectoryAtPath(path, withIntermediateDirectories = true, attributes = null, error = null)) return false
        val data = if (bytes.isEmpty()) {
            NSData()
        } else {
            bytes.usePinned { NSData.create(bytes = it.addressOf(0), length = bytes.size.convert()) }
        }
        // Written beside it and renamed over it, and readable only once the phone has been unlocked since starting.
        return data.writeToFile(at(name), options = NSDataWritingAtomic or NSDataWritingFileProtectionCompleteUntilFirstUserAuthentication, error = null)
    }

    override fun remove(name: String) {
        if (fileName(name)) files.removeItemAtPath(at(name), error = null)
    }

    override fun names(): List<String> =
        files.contentsOfDirectoryAtPath(path, error = null).orEmpty().mapNotNull { it as? String }.filter(::fileName)

    override fun modified(name: String): Instant? {
        if (!fileName(name)) return null
        val date = files.attributesOfItemAtPath(at(name), error = null)?.get(NSFileModificationDate) as? NSDate ?: return null
        return Instant.fromEpochMilliseconds((date.timeIntervalSince1970 * 1000).toLong())
    }

    override fun folder(name: String): Folder {
        require(fileName(name)) { "not a folder's name: $name" }
        return IosFolder(at(name))
    }

    override fun delete() {
        files.removeItemAtPath(path, error = null)
    }
}

internal actual fun temporaryPath(): String = NSTemporaryDirectory().trimEnd('/')

@OptIn(ExperimentalForeignApi::class)
internal actual fun secureBytes(count: Int): ByteArray {
    val out = ByteArray(count)
    if (count == 0) return out
    val done = out.usePinned { SecRandomCopyBytes(kSecRandomDefault, count.convert(), it.addressOf(0)) }
    check(done == errSecSuccess) { "no secure random bytes" }
    return out
}

/** The iPhone app's `UserDefaults.standard`, under the same keys. */
class UserDefaultsPreferences : Preferences {
    private val defaults get() = NSUserDefaults.standardUserDefaults

    override fun string(key: String): String? = defaults.stringForKey(key)

    override fun bool(key: String): Boolean? = if (defaults.objectForKey(key) == null) null else defaults.boolForKey(key)

    override fun set(key: String, value: Any?) {
        when (value) {
            null -> defaults.removeObjectForKey(key)
            is String -> defaults.setObject(value, forKey = key)
            is Boolean -> defaults.setBool(value, forKey = key)
            else -> throw IllegalArgumentException("only strings and Booleans are kept")
        }
    }
}
