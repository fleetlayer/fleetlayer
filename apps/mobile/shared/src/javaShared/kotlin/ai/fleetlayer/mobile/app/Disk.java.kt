// Compiled into both Android and the JVM (shared/build.gradle.kts adds this folder to each).
package ai.fleetlayer.mobile.app

import java.io.File
import java.io.IOException
import java.nio.file.AtomicMoveNotSupportedException
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.security.SecureRandom
import kotlin.time.Instant

actual fun Folder(path: String): Folder = JavaFolder(path)

private class JavaFolder(override val path: String) : Folder {
    private val dir = File(path)

    override fun read(name: String): ByteArray? {
        if (!fileName(name)) return null
        return try {
            File(dir, name).takeIf { it.isFile }?.readBytes()
        } catch (_: IOException) {
            null
        }
    }

    override fun write(name: String, bytes: ByteArray): Boolean {
        if (!fileName(name)) return false
        val target = File(dir, name)
        var temporary: File? = null
        return try {
            dir.mkdirs()
            temporary = File.createTempFile(".$name.", ".tmp", dir)
            temporary.writeBytes(bytes)
            try {
                Files.move(temporary.toPath(), target.toPath(), StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING)
            } catch (_: AtomicMoveNotSupportedException) {
                // Every folder the app writes to can rename in place; this is only for a file system that can't.
                Files.move(temporary.toPath(), target.toPath(), StandardCopyOption.REPLACE_EXISTING)
            }
            true
        } catch (_: IOException) {
            temporary?.delete()
            false
        } catch (_: SecurityException) {
            temporary?.delete()
            false
        }
    }

    override fun remove(name: String) {
        if (fileName(name)) File(dir, name).delete()
    }

    override fun names(): List<String> = dir.list()?.filter { fileName(it) && File(dir, it).isFile }.orEmpty()

    override fun modified(name: String): Instant? {
        if (!fileName(name)) return null
        val file = File(dir, name)
        if (!file.isFile) return null
        return Instant.fromEpochMilliseconds(file.lastModified())
    }

    override fun folder(name: String): Folder {
        require(fileName(name)) { "not a folder's name: $name" }
        return JavaFolder(File(dir, name).path)
    }

    override fun delete() {
        dir.deleteRecursively()
    }
}

internal actual fun temporaryPath(): String = System.getProperty("java.io.tmpdir") ?: "/tmp"

private val random = SecureRandom()

internal actual fun secureBytes(count: Int): ByteArray = ByteArray(count).also { random.nextBytes(it) }
