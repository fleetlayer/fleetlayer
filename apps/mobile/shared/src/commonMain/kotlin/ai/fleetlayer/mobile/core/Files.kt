package ai.fleetlayer.mobile.core

import kotlin.io.encoding.Base64
import kotlinx.serialization.json.JsonElement

/** A file of any kind sent with a message: the name it goes under, and its bytes as base64, exactly as they are. */
data class SayFile(val name: String, val data: String) {
    fun toJson(): JsonElement = jsonObjectOf("name" to name.json, "data" to data.json)

    companion object {
        /** The most files with one message, and the most bytes in one (all of a message's: the session's `totalBytes`). */
        const val MOST = 4
        const val MAX_BYTES = 5 shl 20

        /** Null for one over the size a file may be, or with no name that can be kept. */
        fun from(name: String, bytes: ByteArray): SayFile? {
            if (bytes.size > MAX_BYTES) return null
            return SayFile(sayFileName(name) ?: return null, Base64.Default.encode(bytes))
        }
    }
}

/** The most bytes of UTF-8 a file's name may be once it's made safe. */
private const val FILE_NAME_MAX = 100

/**
 * The name a file goes under, as the control plane makes it (`link::file_name`), so the phone shows the name the agent
 * gets: only the last part of a path; letters, digits, `. _ - ( ) + ,` and spaces (one at a time), every other
 * character `_`; no dot or space at either end; at most 100 bytes, an extension of up to 10 kept. Null when nothing
 * is left.
 */
fun sayFileName(name: String): String? {
    val last = name.substring(maxOf(name.lastIndexOf('/'), name.lastIndexOf('\\')) + 1)
    val out = StringBuilder()
    var i = 0
    while (i < last.length) {
        val cp = codePointAt(last, i)
        i += if (cp >= 0x10000) 2 else 1
        val keep = (isLetterOrNumber(cp) && !hiddenInName(cp)) || cp in KEPT
        when {
            keep -> appendCodePoint(out, cp)
            cp == ' '.code -> if (!out.endsWith(" ")) out.append(' ')
            else -> out.append('_')
        }
    }
    val trimmed = out.toString().trim('.', ' ')
    if (trimmed.isEmpty() || trimmed.all { it == '_' }) return null
    if (trimmed.encodeToByteArray().size <= FILE_NAME_MAX) return trimmed
    val dot = trimmed.lastIndexOf('.')
    val ext = if (dot >= 0 && trimmed.substring(dot).encodeToByteArray().size <= 10) trimmed.substring(dot) else ""
    var stem = trimmed.substring(0, trimmed.length - ext.length)
    val room = FILE_NAME_MAX - ext.encodeToByteArray().size
    while (stem.encodeToByteArray().size > room) {
        // One character off the end at a time, never half of one.
        stem = stem.substring(0, stem.length - if (stem.length >= 2 && stem[stem.length - 1].isLowSurrogate()) 2 else 1)
    }
    return stem.trimEnd('.', ' ') + ext
}

private val KEPT = ".-_()+,".map { it.code }.toSet()

/** The protocol's hidden characters (`plain::is_hidden`) that count as letters: never in a name. */
private fun hiddenInName(cp: Int): Boolean =
    cp == 0x115F || cp == 0x1160 || cp == 0x3164 || cp == 0xFFA0 || cp in 0x1BCA0..0x1BCA3

private fun codePointAt(s: String, i: Int): Int {
    val c = s[i]
    if (c.isHighSurrogate() && i + 1 < s.length && s[i + 1].isLowSurrogate()) {
        return 0x10000 + ((c.code - 0xD800) shl 10) + (s[i + 1].code - 0xDC00)
    }
    return c.code
}

private fun appendCodePoint(out: StringBuilder, cp: Int) {
    if (cp < 0x10000) {
        out.append(cp.toChar())
    } else {
        val v = cp - 0x10000
        out.append((0xD800 + (v shr 10)).toChar()).append((0xDC00 + (v and 0x3FF)).toChar())
    }
}

/** How a file's size reads under its name: `812 KB`, `2.4 MB`. */
fun fileSize(bytes: Long): String = when {
    bytes >= 1L shl 20 -> {
        val tenths = (bytes * 10 + (1L shl 19)) / (1L shl 20)
        "${tenths / 10}.${tenths % 10} MB"
    }
    else -> "${maxOf(1L, (bytes + 512) / 1024)} KB"
}

/**
 * The files a person's message came with, by their names, from the `File: <path>` lines a node puts after the words
 * (before any line of pictures), in order. Only a line naming a file in a session's inbox counts: a path through
 * `fleetlayer/inbox/<session>/`, whose last part is `<message key>-f<n>-<name>`. Each name is made safe again as the
 * control plane makes it, so a line someone typed to look like one can't show hidden or reordering characters.
 */
fun sentFiles(text: String): List<String> = fileLines(text).second

/** `text` without its file lines at the end, and the names they gave, in order. */
internal fun fileLines(text: String): Pair<String, List<String>> {
    var rest = text
    val names = ArrayDeque<String>()
    while (true) {
        val start = rest.lastIndexOf('\n') + 1
        val name = inboxFileName(rest.substring(start).trimEnd()) ?: break
        names.addFirst(name)
        rest = rest.substring(0, maxOf(0, start - 1))
    }
    return rest to names.toList()
}

private val INBOX_NAME = Regex("^(?:[0-9a-f]{16}|[0-9]+-[0-9a-f]+)-f[1-9][0-9]*-(.+)$")

/** The file's name from a line `File: <path>`, when the path's last part is one a node keeps a file under. */
private fun inboxFileName(line: String): String? {
    if (!line.startsWith("File: ")) return null
    val path = line.substring(6)
    if (!path.startsWith("/")) return null
    val parts = path.split('/')
    if (parts.size < 4 || parts[parts.size - 3] != "inbox" || parts[parts.size - 4] != "fleetlayer") return null
    val name = INBOX_NAME.find(parts.last())?.groupValues?.get(1) ?: return null
    // Exactly as the control plane would name it, or not one it kept.
    return sayFileName(name)?.takeIf { it == name }
}

/**
 * What one message to a session may carry with its words: pictures (none when it takes none), how big each picture is
 * made at most, files (none when it takes none), how big each file may be, and how big they may all be together.
 */
data class AttachLimits(val pictures: Int, val pictureBytes: Int, val files: Int, val fileBytes: Int, val total: Int) {
    companion object {
        /** As `session` takes them; `pictures` says whether it takes pictures (its node's version may decide). */
        fun of(session: Session, pictures: Boolean): AttachLimits = AttachLimits(
            pictures = if (pictures) session.mostPictures else 0,
            pictureBytes = session.pictureBytes,
            files = session.mostFiles,
            fileBytes = session.fileBytes,
            total = if (session.takesFiles) session.attachedBytes else (session.capabilities?.say?.pictures?.totalBytes ?: SayImage.MAX_TOTAL),
        )

        /** For a session the phone knows nothing of yet: pictures as every node takes them, and no files. */
        val UNKNOWN = AttachLimits(SayImage.MOST, SayImage.MAX_BYTES, 0, SayFile.MAX_BYTES, SayImage.MAX_TOTAL)
    }
}

/**
 * Whether a file's first bytes say it's a picture, to be drawn afresh as a JPEG (or refused when it can't be, never
 * sent as it is, with its metadata): a PNG, JPEG, GIF or WebP, a TIFF or a raw photo built on one, a JPEG XL, or a
 * HEIC, HEIF or AVIF (an ISO media file of a picture's brand). Only the first bytes are read.
 */
fun pictureLike(data: ByteArray): Boolean {
    if (imageType(data) != null) return true
    fun starts(vararg head: Int) = data.size >= head.size && head.indices.all { data[it] == head[it].toByte() }
    // TIFF (and the raw photos built on it, DNG among them), and JPEG XL's container.
    if (starts(0x49, 0x49, 0x2A, 0x00) || starts(0x4D, 0x4D, 0x00, 0x2A)) return true
    if (starts(0, 0, 0, 0x0C, 0x4A, 0x58, 0x4C, 0x20)) return true
    if (data.size < 12 || data.decodeToString(4, 8) != "ftyp") return false
    return data.decodeToString(8, 12) in setOf("heic", "heix", "hevc", "hevx", "heim", "heis", "mif1", "msf1", "avif", "avis")
}

/** The name a picture goes under when it's sent as a file (to a session that takes files but not pictures): a JPEG's. */
fun pictureFileName(name: String?): String {
    val stem = name?.substringBeforeLast('.')?.takeIf { it.isNotBlank() } ?: "picture"
    return "$stem.jpg"
}
