package ai.fleetlayer.mobile.core

import kotlin.io.encoding.Base64
import kotlinx.serialization.json.JsonElement

/** A piece of an assistant's message: its text, or an image it shows on a line of its own. */
sealed interface MessagePart {
    data class Text(val text: String) : MessagePart

    data class Image(val image: ShownImage) : MessagePart
}

/** An image a message shows: `![caption](path)` alone on a line, the path absolute or under `~/`. */
data class ShownImage(val caption: String, val path: String) {
    companion object {
        /**
         * The image a line shows, when it's nothing else. The same rule the node applies before it serves the file
         * (`image_line` in the protocol crate): both are tested with the same lines.
         */
        fun parse(line: String): ShownImage? {
            val trimmed = line.trimCodePoints(::isSpaceOrTab)
            if (!trimmed.startsWith("![") || !trimmed.endsWith(")")) return null
            val middle = trimmed.indexOf("](")
            if (middle < 0) return null
            val caption = trimmed.substring(2, middle)
            val path = trimmed.substring(middle + 2, trimmed.length - 1)
            if (!plain(caption) || !plain(path) || '[' in caption || ']' in caption ||
                !(path.startsWith("/") || path.startsWith("~/")) || '(' in path || ')' in path ||
                path.encodeToByteArray().size > 4096
            ) {
                return null
            }
            return ShownImage(caption, path)
        }

        /** No control characters and none that change how text looks without showing themselves. */
        private fun plain(text: String): Boolean {
            text.forEachCodePoint { _, v ->
                val hidden = v < 0x20 || v in 0x7F..0x9F || v == 0x00AD || v == 0x061C || v == 0x115F || v == 0x1160 ||
                    v == 0x180E || v in 0x200B..0x200F || v in 0x202A..0x202E || v in 0x2060..0x206F || v == 0x3164 ||
                    v in 0xFE00..0xFE0F || v == 0xFEFF || v == 0xFFA0 || v in 0xE0000..0xE007F
                if (hidden) return false
            }
            return true
        }

        /** A message's text and images in order. Lines inside a code fence stay text. */
        fun parts(text: String): List<MessagePart> {
            if (!text.contains("![")) return listOf(MessagePart.Text(text))
            val parts = mutableListOf<MessagePart>()
            val lines = mutableListOf<String>()
            var fenced = false
            fun flush() {
                val joined = lines.joinToString("\n").trimCodePoints(::isLineEnd)
                if (joined.isNotEmpty()) parts.add(MessagePart.Text(joined))
                lines.clear()
            }
            // Split on the newline alone: a line that ended in CR LF keeps its CR until it's taken off here.
            for (raw in text.split('\n')) {
                val line = raw.removeSuffix("\r")
                if (line.trimStart(' ', '\t').startsWithCharacters("```")) {
                    fenced = !fenced
                    lines.add(line)
                    continue
                }
                val image = if (fenced) null else parse(line)
                if (image != null) {
                    flush()
                    parts.add(MessagePart.Image(image))
                } else {
                    lines.add(line)
                }
            }
            flush()
            return parts
        }
    }
}

/** A picture sent with a message: its bytes as base64, and what kind its first bytes say it is. */
data class SayImage(val mediaType: String, val data: String) {
    fun toJson(): JsonElement = jsonObjectOf("mediaType" to mediaType.json, "data" to data.json)

    companion object {
        /** The most pictures with one message, the most bytes in one, and in all of a message's. */
        const val MOST = 4
        const val MAX_BYTES = 5 shl 20
        const val MAX_TOTAL = 8 shl 20

        /** Null for anything that isn't a PNG or a JPEG, or is over the size one picture may be. */
        fun from(bytes: ByteArray): SayImage? {
            val type = imageType(bytes)
            if ((type != "png" && type != "jpeg") || bytes.size > MAX_BYTES) return null
            return SayImage("image/$type", Base64.Default.encode(bytes))
        }
    }
}

/** An image's type by its first bytes: the node's rule (`image_type`). Nothing else is decoded. */
fun imageType(data: ByteArray): String? {
    fun startsWith(vararg head: Int) = data.size >= head.size && head.indices.all { data[it] == head[it].toByte() }
    fun startsWith(head: String) = startsWith(*head.encodeToByteArray().map { it.toInt() }.toIntArray())
    if (startsWith(0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A)) return "png"
    if (startsWith(0xFF, 0xD8, 0xFF)) return "jpeg"
    if (startsWith("GIF87a") || startsWith("GIF89a")) return "gif"
    if (data.size >= 12 && startsWith("RIFF") && (8 until 12).all { data[it] == "WEBP"[it - 8].code.toByte() }) return "webp"
    return null
}

/** The most bytes a drawing (SVG) may have to be used as an icon. */
const val SVG_MOST = 300_000

/**
 * An icon's type by its first bytes: a picture's ([imageType]), or "ico" for a Windows icon and "svg" for a drawing,
 * which a website may offer as its icon and nothing else may be.
 */
fun iconType(data: ByteArray): String? {
    imageType(data)?.let { return it }
    // ICONDIR: reserved 0, type 1, then how many pictures it holds.
    if (data.size >= 6 && data[0] == 0.toByte() && data[1] == 0.toByte() && data[2] == 1.toByte() && data[3] == 0.toByte()) {
        val count = (data[4].toInt() and 0xFF) or ((data[5].toInt() and 0xFF) shl 8)
        if (count in 1..255) return "ico"
    }
    if (data.size <= SVG_MOST && svgLike(data)) return "svg"
    return null
}

/** Whether the text starts, after any XML declaration, comments and doctype, with an `<svg` element. */
private fun svgLike(data: ByteArray): Boolean {
    var rest = data.copyOf(minOf(data.size, 4096)).decodeToString().removePrefix("\uFEFF")
    while (true) {
        rest = rest.trimStart()
        rest = when {
            rest.startsWith("<?") -> rest.substringAfter("?>", "")
            rest.startsWith("<!--") -> rest.substringAfter("-->", "")
            rest.startsWith("<!") -> rest.substringAfter(">", "")
            else -> break
        }
    }
    return rest.length > 4 && rest.startsWith("<svg") && (rest[4].isWhitespace() || rest[4] == '>' || rest[4] == '/')
}

/** An image as the fleet sent it. */
class LoadedImage(val type: String, val data: ByteArray) {
    override fun equals(other: Any?): Boolean = other is LoadedImage && other.type == type && other.data.contentEquals(data)

    override fun hashCode(): Int = type.hashCode() * 31 + data.contentHashCode()

    override fun toString(): String = "LoadedImage(type=$type, ${data.size} bytes)"
}

/** One piece of an image, as `GET /v1/sessions/image` sends it. */
internal class ImagePiece(val type: String, val size: Int, val offset: Int, val next: Int, val data: String) {
    companion object {
        fun fromJson(json: JsonElement): ImagePiece {
            val o = json.asObject()
            return ImagePiece(
                type = o.required("type") { it.asString() },
                size = o.required("size") { it.asInt() },
                offset = o.required("offset") { it.asInt() },
                next = o.required("next") { it.asInt() },
                data = o.required("data") { it.asString() },
            )
        }
    }
}

/** The longest image the app reads: what the node serves at most. */
const val IMAGE_MAX = 20 shl 20
