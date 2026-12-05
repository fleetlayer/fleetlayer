package ai.fleetlayer.mobile.core

import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonPrimitive

/**
 * A browser waiting to be paired with a plane (sc-9994, docs/browser-keys.md): what its pairing page's QR code or Copy
 * code carries. The browser made `key` (P-256, kept where its page can use it and never read) on `origin`, and calls
 * itself `label`. All of it is the browser's own claim: the app checks the plane and the origin against the plane's own
 * before the person is asked.
 */
class BrowserCode(val plane: String, val key: ByteArray, val origin: String, val label: String) {
    val keyText: String get() = PlaneRoot.base64url(key)

    /** The key's fingerprint as the pairing page shows it beside the code. */
    val fingerprint: String get() = ApproverBytes.fingerprint(key)
}

/** Who the paired browser acts for: a new person the plane makes on first use, or one it already has. */
sealed class BrowserPerson(val handle: String) {
    class New(handle: String, val name: String) : BrowserPerson(handle)

    class Existing(handle: String) : BrowserPerson(handle)
}

/** A browser a plane has paired, as it lists them. Times in milliseconds. */
data class BrowserKey(
    val kid: String,
    val handle: String,
    val label: String,
    val origin: String,
    val revoked: Boolean,
    val createdAt: Long,
    val lastUsedAt: Long?,
    val fingerprint: String,
)

/**
 * The signed statements that pair a browser, list the paired ones and unpair one, in the plane root's form: a header,
 * then one `name length:value` line per field, the length in UTF-8 bytes. Each is signed by one of the root's admin keys
 * (`by`, its kid) and sent with no token: the plane checks it against its root.
 */
object BrowserKeys {
    const val CODE_PREFIX = "fleetlayer-browser:1?"
    const val ENROL = "fleetlayer browser key v1\n"
    const val LIST = "fleetlayer browser keys list v1\n"
    const val REVOKE = "fleetlayer browser key revoke v1\n"
    const val SCOPE = "view"
    const val MAX_LABEL_BYTES = 64
    const val MAX_NAME = 100

    private val handlePattern = Regex("^[a-z0-9][a-z0-9._-]{0,63}$")

    /** The pairing code read from a QR or pasted. Throws [PlaneRootProblem] with what's wrong with it. */
    fun parse(text: String, crypto: PlaneRootCrypto): BrowserCode {
        val raw = text.trim()
        if (!raw.startsWith(CODE_PREFIX)) throw PlaneRootProblem("That isn't a browser's pairing code.")
        val fields = mutableMapOf<String, String>()
        for (part in raw.removePrefix(CODE_PREFIX).split('&')) {
            if (part.isEmpty()) continue
            val eq = part.indexOf('=')
            if (eq <= 0) throw PlaneRootProblem("That pairing code is damaged.")
            val name = part.substring(0, eq)
            val value = unescape(part.substring(eq + 1)) ?: throw PlaneRootProblem("That pairing code is damaged.")
            if (fields.put(name, value) != null) throw PlaneRootProblem("That pairing code is damaged.")
        }
        fun field(name: String) = fields[name] ?: throw PlaneRootProblem("That pairing code has no $name.")
        val plane = field("plane")
        if (!PlaneRoot.isPlaneId(plane)) throw PlaneRootProblem("That pairing code names no plane.")
        val key = PlaneRoot.unbase64url(field("key"))
        if (key == null || key.size != 65 || key[0] != 4.toByte() || !crypto.p256OnCurve(key)) {
            throw PlaneRootProblem("That pairing code's key isn't a browser key.")
        }
        val origin = origin(field("origin")) ?: throw PlaneRootProblem("That pairing code's address isn't a secure web address.")
        val label = field("label")
        labelProblem(label)?.let { throw PlaneRootProblem(it) }
        return BrowserCode(plane, key, origin, label)
    }

    /**
     * An origin as the plane compares them: `https://host[:port]`, lowercased, with no path, query, user or fragment, and
     * the default port left out. Null for anything else.
     */
    fun origin(raw: String): String? {
        val s = raw.trim().lowercase()
        if (!s.startsWith("https://")) return null
        val rest = s.removePrefix("https://").removeSuffix("/")
        if (rest.isEmpty() || rest.any { it in "/?#@\\ " || it.isWhitespace() || it.code < 0x21 || it.code > 0x7e }) return null
        val host = rest.substringBefore(':')
        val port = rest.substringAfter(':', "")
        if (host.isEmpty() || (rest.contains(':') && (port.isEmpty() || port.any { !it.isDigit() } || port.length > 5))) return null
        return if (port == "443") "https://$host" else "https://$rest"
    }

    /** What's wrong with a browser's label, or null: 1 to 64 bytes, with no control or invisible formatting characters. */
    fun labelProblem(label: String): String? = when {
        label.isEmpty() -> "That pairing code has no name for its browser."
        label.encodeToByteArray().size > MAX_LABEL_BYTES -> "That browser's name is too long."
        label.any(::hidden) -> "That browser's name has hidden characters."
        else -> null
    }

    /**
     * What's wrong with a handle, or null: a lowercase letter or digit, then letters, digits, `.`, `_` or `-`, up to 64,
     * and never starting `p_` (the plane's own person IDs).
     */
    fun handleProblem(handle: String): String? = when {
        !handlePattern.matches(handle) -> "A handle is lowercase letters, digits, dots, dashes and underscores, starting with a letter or digit."
        handle.startsWith("p_") -> "A handle can't start with p_."
        else -> null
    }

    /** What's wrong with a new person's name, or null: 1 to 100 characters, with no control characters. */
    fun nameProblem(name: String): String? = when {
        name.isBlank() -> "Give them a name."
        codePoints(name) > MAX_NAME -> "A name is at most $MAX_NAME characters."
        name.any(::hidden) -> "A name can't have hidden characters."
        else -> null
    }

    /** The statement that pairs `code`'s browser with `person`, from admin `by` of root `root`, at `at` (seconds). */
    fun enrolBytes(code: BrowserCode, root: String, person: BrowserPerson, at: Long, by: String): ByteArray =
        statement(ENROL, enrolFields(code, root, person, at, by))

    fun enrolFields(code: BrowserCode, root: String, person: BrowserPerson, at: Long, by: String): List<Pair<String, String>> = listOf(
        "plane" to code.plane, "root" to root, "key" to code.keyText, "origin" to code.origin, "label" to code.label,
        "handle" to person.handle, "person" to if (person is BrowserPerson.New) "new" else "existing",
        "name" to if (person is BrowserPerson.New) person.name else "", "scope" to SCOPE, "at" to at.toString(), "by" to by,
    )

    fun listFields(plane: String, root: String, at: Long, by: String): List<Pair<String, String>> =
        listOf("plane" to plane, "root" to root, "at" to at.toString(), "by" to by)

    fun revokeFields(plane: String, root: String, kid: String, at: Long, by: String): List<Pair<String, String>> =
        listOf("plane" to plane, "root" to root, "kid" to kid, "at" to at.toString(), "by" to by)

    fun statement(header: String, fields: List<Pair<String, String>>): ByteArray =
        (header + fields.joinToString("") { (name, value) -> "$name ${value.encodeToByteArray().size}:$value\n" }).encodeToByteArray()

    /** A statement's fields as the request carries them: `at` as a number, the rest as strings. */
    fun json(fields: List<Pair<String, String>>): JsonElement = jsonObjectOf(
        *fields.map { (name, value) -> name to if (name == "at") JsonPrimitive(value.toLong()) else JsonPrimitive(value) }.toTypedArray(),
    )

    /** Percent-decoding as a query string has it (`+` is a space). Null for a broken escape or bytes that aren't UTF-8. */
    private fun unescape(s: String): String? {
        val out = mutableListOf<Byte>()
        var i = 0
        while (i < s.length) {
            val c = s[i]
            when {
                c == '+' -> out += ' '.code.toByte()
                c == '%' -> {
                    if (i + 2 >= s.length) return null
                    val v = s.substring(i + 1, i + 3).toIntOrNull(16) ?: return null
                    out += v.toByte()
                    i += 2
                }
                else -> out += c.toString().encodeToByteArray().toList()
            }
            i++
        }
        val bytes = out.toByteArray()
        val text = bytes.decodeToString()
        return text.takeIf { it.encodeToByteArray().contentEquals(bytes) }
    }

    /**
     * Control and invisible formatting characters: the plane's list (U+00AD, U+061C, U+180E, U+200B to U+200F, U+202A to
     * U+202E, U+2060 to U+206F, U+FEFF, U+FFF9 to U+FFFB), and whatever else the platform calls formatting or a separator.
     */
    private fun hidden(c: Char): Boolean {
        val n = c.code
        return c.isISOControl() || n == 0xAD || n == 0x61C || n == 0x180E || n in 0x200B..0x200F || n in 0x202A..0x202E ||
            n in 0x2060..0x206F || n == 0xFEFF || n in 0xFFF9..0xFFFB ||
            c.category == CharCategory.FORMAT || c.category == CharCategory.LINE_SEPARATOR || c.category == CharCategory.PARAGRAPH_SEPARATOR
    }

    private fun codePoints(s: String): Int = s.length - s.count { it.isLowSurrogate() }
}
