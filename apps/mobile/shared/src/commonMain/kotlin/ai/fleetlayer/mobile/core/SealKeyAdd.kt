package ai.fleetlayer.mobile.core

import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put

/**
 * Adding this phone as a reader of what the person's own machines seal for her (sc-10321, sc-10382): the phone signs a
 * `SealKeyAdd` (`fleetlayer_protocol::seal_key`) with its approver key and opens the sign-in service's
 * `/account/devices/add`, where her passkey confirms it. Her machines then learn of the phone from the sign-in service.
 */
object SealKeyAdds {
    /** `SEAL_KEY_DOMAIN`: what's signed starts with it, so no other signature of the key stands for an add. */
    val DOMAIN: ByteArray = "fleetlayer-seal-key/device/1\u0000".encodeToByteArray()

    /** The callback the sign-in service sends the person back to (`workload.device_callbacks`). */
    const val CALLBACK = "ai.fleetlayer.mobile"

    /** The JSON bytes signed and sent, as `SealKeyAdd` reads them (camelCase, no other fields). */
    fun body(issuer: String, tenant: String, person: String, approverKey: String, recipient: String, name: String, at: Long): String =
        buildJsonObject {
            put("v", 1)
            put("issuer", issuer)
            put("tenant", tenant)
            put("person", person)
            put("approverKey", approverKey)
            put("recipient", recipient)
            put("name", name)
            put("at", JsonPrimitive(at))
        }.toString()

    /** What the approver key signs (ECDSA P-256, SHA-256, DER): the domain, then the body as sent. */
    fun message(body: String): ByteArray = DOMAIN + body.encodeToByteArray()

    /** The page's fingerprint of a recipient: the first 8 bytes of its SHA-256, in hex, in groups of 4 (`ab12 cd34 ef56 7890`). */
    fun fingerprint(recipient: String): String =
        PlaneRoot.hex(sha256(recipient.encodeToByteArray()).copyOf(8)).chunked(4).joinToString(" ")

    /** Whether the sign-in service takes it as a recipient: post-quantum only, at most 4096 characters. */
    fun recipientOk(r: String): Boolean =
        r.length <= 4096 && r.startsWith("age1pq1") && r.length >= 7 + 32 && r.drop(7).all { it in BECH32 }

    /**
     * The phone's name as the page lists it: 1 to 64 characters, no control or invisible formatting characters, no
     * spaces at either end. `Phone` when nothing's left.
     */
    fun name(deviceName: String): String {
        val kept = deviceName.filterNot { it.isISOControl() || it in '\u200b'..'\u200f' || it in '\u202a'..'\u202e' || it in '\u2066'..'\u2069' || it == '\ufeff' }
        // Counted in code points, as the service counts characters, and never splitting a pair.
        val out = StringBuilder()
        var count = 0
        var i = 0
        val trimmed = kept.trim()
        while (i < trimmed.length && count < 64) {
            val step = if (trimmed[i].isHighSurrogate() && i + 1 < trimmed.length && trimmed[i + 1].isLowSurrogate()) 2 else 1
            out.append(trimmed, i, i + step)
            i += step
            count += 1
        }
        return out.toString().trim().ifEmpty { "Phone" }
    }

    /** The sign-in service's page that adds it, at `service` (its address). */
    fun link(service: String, body: String, signature: ByteArray): String =
        service.trimEnd('/') + "/account/devices/add?body=" + PlaneRoot.base64url(body.encodeToByteArray()) +
            "&sig=" + PlaneRoot.base64url(signature) + "&callback=" + CALLBACK

    /**
     * What the page sent the person back with: true for `ai.fleetlayer.mobile://seal-key?status=added`, false for
     * cancelled, null for anything else (the sheet closed, another address).
     */
    fun status(back: String?): Boolean? {
        val rest = back?.removePrefix("$CALLBACK://seal-key?")?.takeIf { it != back } ?: return null
        val status = rest.split('&').firstNotNullOfOrNull { it.split('=', limit = 2).takeIf { p -> p[0] == "status" && p.size == 2 }?.get(1) }
        return when (status) {
            "added" -> true
            "cancelled" -> false
            else -> null
        }
    }

    private const val BECH32 = "qpzry9x8gf2tvdw0s3jn54khce6mua7l"
}
