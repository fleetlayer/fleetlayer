package ai.fleetlayer.mobile.app

/**
 * What a link that opens the app on a fleet offers: the fleet's address, and a one-time pairing code when it came from
 * `fleetlayer up` (sc-11018), with the pin of the control plane's TLS key when there is one (sc-11359: the SHA-256 of
 * its certificate's SubjectPublicKeyInfo, base64url without padding, [Pins]). Either way the person says yes first: a
 * link any web page can open never connects by itself.
 */
data class Invite(val fleet: String, val pair: String? = null, val pin: String? = null)

/**
 * A link that opens the app on a fleet, in two forms:
 * - `ai.fleetlayer.mobile:/connect?fleet=<the fleet's address, URL-encoded>[&pair=<code>][&pin=<pin>]` (sc-10202), which
 *   a fleet's sign-in service shows after someone accepts an invite (a button and a QR code), and which fleetlayer.ai's
 *   page forwards the QR code below to;
 * - `https://fleetlayer.ai/connect#fleet=<host[:port]>&pair=<code>[&pin=<pin>]` (sc-11018), the QR code `fleetlayer up` prints: a
 *   universal link on a phone with the app, the App Store on one without. Everything rides in the fragment, which never
 *   reaches fleetlayer.ai's server, and the address is a bare host with https implied.
 *
 * A self-hosted fleet's own address can't be a universal link (an app's associated domains are fixed when it's built),
 * hence fleetlayer.ai's.
 */
object ConnectLink {
    const val SCHEME = "ai.fleetlayer.mobile"
    private val WEB = listOf("https://fleetlayer.ai/connect", "https://www.fleetlayer.ai/connect")
    private val PAIR = Regex("flp_[a-z2-7]{32}")
    private val READ = setOf("fleet", "pair", "pin")

    /**
     * The fleet, pairing code and pin a link offers, or null for anything else: another scheme, host or path, a `fleet`,
     * `pair` or `pin` that appears twice, an address that isn't https (`http://localhost` too when `local`), or a pairing
     * code or pin that isn't one.
     */
    fun read(link: String, local: Boolean = false): Invite? {
        val text = link.trim()
        val web = WEB.firstOrNull { text.startsWith("$it#", ignoreCase = true) || text.startsWith("$it/#", ignoreCase = true) }
        val fields = if (web != null) {
            pairs(text.substringAfter('#'))
        } else {
            if (!isConnect(text)) return null
            pairs(text.substringAfter('?', "").substringBefore('#'))
        } ?: return null
        val raw = fields["fleet"] ?: return null
        val decoded = decode(raw) ?: return null
        val fleet = if (web != null) {
            // A bare host[:port]: nothing that could carry a scheme, a path, a user, a query or a fragment.
            if (decoded.any { it == '/' || it == '@' || it == '?' || it == '#' || it == '\\' }) return null
            checked("https://$decoded", local = false)
        } else {
            checked(decoded, local)
        } ?: return null
        val pair = fields["pair"]?.let { code -> decode(code)?.takeIf { PAIR.matches(it) } ?: return null }
        val pin = fields["pin"]?.let { raw -> decode(raw)?.takeIf(Pins::valid) ?: return null }
        return Invite(fleet, pair, pin)
    }

    /** `name=value` pairs, or null when a name we read appears twice. */
    private fun pairs(query: String): Map<String, String>? {
        val out = mutableMapOf<String, String>()
        for (pair in query.split('&')) {
            val parts = pair.split('=', limit = 2)
            if (parts.size != 2) continue
            if (parts[0] in READ && parts[0] in out) return null
            out[parts[0]] = parts[1]
        }
        return out
    }

    /** Whether `link` is meant for this (and not a sign-in sheet's answer, which comes back on the same scheme). */
    fun isConnect(link: String): Boolean = path(link) == "connect"

    /**
     * The fleet's address a link names, as the app keeps addresses (`https://fleet.example.com`, no trailing slash), or
     * null for anything else: another scheme or path, no `fleet`, an address that isn't https (`http://localhost` too
     * when `local`, for debug builds), or one carrying a user name, a query or a fragment.
     */
    fun fleet(link: String, local: Boolean = false): String? = read(link, local)?.fleet

    private fun path(link: String): String? {
        val text = link.trim()
        if (!text.startsWith("$SCHEME:", ignoreCase = true)) return null
        return text.substring(SCHEME.length + 1).substringBefore('?').substringBefore('#').trim('/')
    }

    private val HOST = Regex("[A-Za-z0-9]([A-Za-z0-9-]*[A-Za-z0-9])?(\\.[A-Za-z0-9]([A-Za-z0-9-]*[A-Za-z0-9])?)*")
    private val LOCAL = setOf("localhost", "127.0.0.1", "[::1]")

    private fun checked(address: String, local: Boolean): String? {
        if (address.any { it.isWhitespace() || it.code < 0x20 || it == '\\' }) return null
        val scheme = address.substringBefore("://", "").lowercase()
        val rest = address.substringAfter("://", "")
        if ('?' in rest || '#' in rest) return null
        val authority = rest.substringBefore('/').lowercase()
        val path = rest.substring(authority.length).trimEnd('/')
        if ('@' in authority) return null
        val host = if (authority.startsWith("[")) authority.substringBefore(']') + "]" else authority.substringBefore(':')
        val after = authority.substring(host.length)
        if (after.isNotEmpty()) {
            val port = after.removePrefix(":")
            if (port == after || port.isEmpty() || port.length > 5 || port.any { !it.isDigit() } || port.toInt() !in 1..65535) return null
        }
        if (host != "[::1]" && !HOST.matches(host)) return null
        when (scheme) {
            "https" -> Unit
            "http" -> if (!local || host !in LOCAL) return null
            else -> return null
        }
        return "$scheme://$authority$path"
    }

    /** Percent-decoding as UTF-8; null when it's malformed. */
    private fun decode(text: String): String? {
        val bytes = ArrayList<Byte>(text.length)
        var i = 0
        while (i < text.length) {
            val c = text[i]
            if (c == '%') {
                if (i + 3 > text.length) return null
                val byte = text.substring(i + 1, i + 3).toIntOrNull(16) ?: return null
                bytes.add(byte.toByte())
                i += 3
            } else {
                c.toString().encodeToByteArray().forEach { bytes.add(it) }
                i++
            }
        }
        return try {
            bytes.toByteArray().decodeToString(throwOnInvalidSequence = true)
        } catch (_: CharacterCodingException) {
            null
        }
    }
}

/**
 * The links the platform opened the app with ([ConnectLink]), handed to the app's model once it's listening: a link
 * that launched the app arrives before the model is made.
 */
object Links {
    private var pending: String? = null
    private var listener: ((String) -> Unit)? = null

    /** iOS's `onOpenURL`, Android's activity intent: on the main thread. */
    fun arrived(link: String) {
        val to = listener
        if (to == null) pending = link else to(link)
    }

    fun listen(to: (String) -> Unit) {
        listener = to
        pending?.let {
            pending = null
            to(it)
        }
    }
}
