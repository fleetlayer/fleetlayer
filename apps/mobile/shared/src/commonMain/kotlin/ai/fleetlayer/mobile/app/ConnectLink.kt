package ai.fleetlayer.mobile.app

/**
 * A link that opens the app on a fleet (sc-10202): `ai.fleetlayer.mobile:/connect?fleet=<the fleet's address,
 * URL-encoded>`, which a fleet's sign-in service shows after someone accepts an invite (a button and a QR code). The app
 * only fills the address in: a link any web page can open never signs in by itself.
 *
 * A scheme rather than a universal link: an app's associated domains are fixed when it's built, so a self-hosted fleet's
 * own address could never open it.
 */
object ConnectLink {
    const val SCHEME = "ai.fleetlayer.mobile"

    /** Whether `link` is meant for this (and not a sign-in sheet's answer, which comes back on the same scheme). */
    fun isConnect(link: String): Boolean = path(link) == "connect"

    /**
     * The fleet's address a link names, as the app keeps addresses (`https://fleet.example.com`, no trailing slash), or
     * null for anything else: another scheme or path, no `fleet`, an address that isn't https (`http://localhost` too
     * when `local`, for debug builds), or one carrying a user name, a query or a fragment.
     */
    fun fleet(link: String, local: Boolean = false): String? {
        if (!isConnect(link)) return null
        val query = link.trim().substringAfter('?', "").substringBefore('#')
        val raw = query.split('&').firstNotNullOfOrNull { pair ->
            pair.split('=', limit = 2).takeIf { it.size == 2 && it[0] == "fleet" }?.get(1)
        } ?: return null
        return checked(decode(raw) ?: return null, local)
    }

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
