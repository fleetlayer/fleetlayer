package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.asList
import ai.fleetlayer.mobile.core.asString
import ai.fleetlayer.mobile.core.json
import ai.fleetlayer.mobile.core.optional
import ai.fleetlayer.mobile.core.sha256
import kotlin.io.encoding.Base64
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject

/**
 * Pins of a control plane's TLS key (sc-11359): the SHA-256 of its certificate's SubjectPublicKeyInfo (DER), base64url
 * without padding, 43 characters. The QR code `fleetlayer up` prints carries one (`pin=`); the control plane keeps that
 * key across renewals, so a certificate someone else got for the same name (whoever runs a relay in between, say)
 * doesn't match it. A pinned fleet's pairing code and device token go only to a server presenting a pinned key
 * ([Network.pinned]).
 */
object Pins {
    private val FORMAT = Regex("[A-Za-z0-9_-]{43}")
    private val URL = Base64.UrlSafe.withPadding(Base64.PaddingOption.ABSENT)

    /** `pins` as the files keep them beside an account (`"pins"`): left out when there are none, so older files read the same. */
    internal fun json(pins: List<String>): JsonElement? = pins.takeIf { it.isNotEmpty() }.json

    /**
     * The pins kept in a record ([json]): none when it has none. Pins of the wrong shape make the record unreadable, as
     * any other field of the wrong shape, never unpinned.
     */
    internal fun read(record: JsonObject): List<String> = record.optional("pins") { it.asList { pin -> pin.asString() } } ?: emptyList()

    /** Whether `pin` has a pin's shape. */
    fun valid(pin: String): Boolean = FORMAT.matches(pin)

    /** The pin as OkHttp's `CertificatePinner` takes it after `sha256/`: standard base64 with its padding; null when it isn't a pin. */
    fun standard(pin: String): String? {
        if (!valid(pin)) return null
        val bytes = runCatching { URL.decode(pin) }.getOrNull()?.takeIf { it.size == 32 } ?: return null
        return Base64.Default.encode(bytes)
    }

    /** The pin of a certificate (DER), or null when it can't be read: a certificate that can't be read matches nothing. */
    fun of(certificate: ByteArray): String? = spki(certificate)?.let { URL.encode(sha256(it)) }

    /** Whether the certificate (DER) carries one of `pins`' keys: never for one that can't be read, or no pins. */
    fun matches(certificate: ByteArray, pins: List<String>): Boolean {
        val pin = of(certificate) ?: return false
        return pins.any { it == pin }
    }

    /**
     * The SubjectPublicKeyInfo of an X.509 certificate (DER), its whole TLV as it was sent, or null for anything that
     * isn't one: strict DER lengths (definite, within what's there), the certificate exactly filling the bytes, and
     * `tbsCertificate`'s fields in their order up to the key, which must be a SEQUENCE of an algorithm and a BIT STRING.
     */
    fun spki(der: ByteArray): ByteArray? {
        val certificate = tlv(der, 0, der.size) ?: return null
        if (certificate.tag != SEQUENCE || certificate.end != der.size) return null
        val tbs = tlv(der, certificate.content, certificate.end) ?: return null
        if (tbs.tag != SEQUENCE) return null
        var at = tbs.content
        var field = tlv(der, at, tbs.end) ?: return null
        // version [0] EXPLICIT, absent in a v1 certificate.
        if (field.tag == VERSION) {
            at = field.end
            field = tlv(der, at, tbs.end) ?: return null
        }
        // serialNumber, signature, issuer, validity, subject.
        for (tag in listOf(INTEGER, SEQUENCE, SEQUENCE, SEQUENCE, SEQUENCE)) {
            if (field.tag != tag) return null
            at = field.end
            field = tlv(der, at, tbs.end) ?: return null
        }
        if (field.tag != SEQUENCE) return null
        val algorithm = tlv(der, field.content, field.end) ?: return null
        if (algorithm.tag != SEQUENCE) return null
        val key = tlv(der, algorithm.end, field.end) ?: return null
        if (key.tag != BIT_STRING || key.end != field.end || key.end == key.content) return null
        return der.copyOfRange(field.start, field.end)
    }

    private const val INTEGER = 0x02
    private const val BIT_STRING = 0x03
    private const val SEQUENCE = 0x30
    private const val VERSION = 0xA0

    /** One DER element: its tag, where it starts, where its content starts and where it ends. */
    private class Tlv(val tag: Int, val start: Int, val content: Int, val end: Int)

    /** The element at `at`, which must end by `limit`; null when it's cut short, has an indefinite length or a long tag. */
    private fun tlv(der: ByteArray, at: Int, limit: Int): Tlv? {
        if (at < 0 || limit > der.size || at + 2 > limit) return null
        val tag = der[at].toInt() and 0xff
        if (tag and 0x1f == 0x1f) return null
        var p = at + 1
        val first = der[p++].toInt() and 0xff
        val length: Int
        if (first < 0x80) {
            length = first
        } else {
            val count = first and 0x7f
            // 0x80 is an indefinite length, which DER never has; more than three bytes is more than any certificate.
            if (count == 0 || count > 3 || p + count > limit) return null
            var n = 0
            repeat(count) { n = (n shl 8) or (der[p++].toInt() and 0xff) }
            length = n
        }
        val end = p + length
        if (length < 0 || end > limit) return null
        return Tlv(tag, at, p, end)
    }
}
