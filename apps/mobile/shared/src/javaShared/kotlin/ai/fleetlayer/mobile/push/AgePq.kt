// Compiled into both Android and the JVM (shared/build.gradle.kts adds this folder to each). Self-contained on purpose,
// so another Kotlin app can copy this one file (Apache-2.0): it needs only BouncyCastle (MIT).
package ai.fleetlayer.mobile.push

import java.io.ByteArrayOutputStream
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.Base64
import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec
import org.bouncycastle.crypto.digests.SHA3Digest
import org.bouncycastle.crypto.digests.SHAKEDigest
import org.bouncycastle.crypto.kems.MLKEMExtractor
import org.bouncycastle.crypto.kems.MLKEMGenerator
import org.bouncycastle.crypto.modes.ChaCha20Poly1305
import org.bouncycastle.crypto.params.AEADParameters
import org.bouncycastle.crypto.params.KeyParameter
import org.bouncycastle.crypto.params.MLKEMParameters
import org.bouncycastle.crypto.params.MLKEMPrivateKeyParameters
import org.bouncycastle.crypto.params.MLKEMPublicKeyParameters
import org.bouncycastle.math.ec.rfc7748.X25519

/**
 * age's hybrid post-quantum recipient type, `mlkem768x25519` (the C2SP age spec): an identity is 32 random bytes, the
 * X-Wing KEM's seed; a file is opened with HPKE (X-Wing, HKDF-SHA256, ChaCha20-Poly1305) and age's own header MAC and
 * STREAM. The phone makes its key and opens pushes with it; [AgeSeal] seals what the phone sends a node.
 */
class AgePqIdentity(private val seed: ByteArray) {
    init {
        require(seed.size == 32) { "an identity is 32 bytes" }
    }

    private val mlkem: MLKEMPrivateKeyParameters
    private val skX: ByteArray
    private val pkX = ByteArray(32)

    init {
        // X-Wing's key generation: SHAKE256(seed) gives ML-KEM-768's (d, z), then the X25519 secret.
        val shake = SHAKEDigest(256)
        shake.update(seed, 0, seed.size)
        val expanded = ByteArray(96)
        shake.doFinal(expanded, 0, 96)
        mlkem = MLKEMPrivateKeyParameters(MLKEMParameters.ml_kem_768, expanded.copyOfRange(0, 64))
        skX = expanded.copyOfRange(64, 96)
        X25519.scalarMultBase(skX, 0, pkX, 0)
    }

    /** The recipient a sender seals to: `age1pq1…`. */
    val recipient: String by lazy { Bech32.encode("age1pq", mlkem.publicKeyParameters.encoded + pkX) }

    /** The file's plaintext, or null when it isn't an age file sealed to this identity, or was changed. */
    fun open(file: ByteArray): ByteArray? =
        openAge(file) { args, body -> if (args.size == 2 && args[0] == TAG) unwrap(args[1], body) else null }

    /** The file key from one stanza, if it's sealed to this identity. */
    private fun unwrap(arg: String, body: ByteArray): ByteArray? {
        val enc = b64(arg) ?: return null
        if (enc.size != 1120 || body.size != 32) return null
        val ctM = enc.copyOfRange(0, 1088)
        val ctX = enc.copyOfRange(1088, 1120)
        val ssM = MLKEMExtractor(mlkem).extractSecret(ctM)
        val ssX = ByteArray(32)
        X25519.scalarMult(skX, 0, ctX, 0, ssX, 0)
        if (ssX.all { it == 0.toByte() }) return null
        val sha3 = SHA3Digest(256)
        for (part in listOf(ssM, ssX, ctX, pkX, XWING_LABEL)) sha3.update(part, 0, part.size)
        val shared = ByteArray(32).also { sha3.doFinal(it, 0) }
        val (key, nonce) = Hpke.keySchedule(shared, INFO)
        return chacha(key, nonce, body, decrypt = true)
    }

    companion object {
        const val TAG = "mlkem768x25519"
        internal val INFO = "age-encryption.org/mlkem768x25519".encodeToByteArray()
        internal val XWING_LABEL = byteArrayOf(0x5c, 0x2e, 0x2f, 0x2f, 0x5e, 0x5c)

        fun generate(): AgePqIdentity = AgePqIdentity(ByteArray(32).also { SecureRandom().nextBytes(it) })

        /** An `AGE-SECRET-KEY-PQ-1…` string (tests read age's own). */
        fun parse(s: String): AgePqIdentity? {
            val (hrp, data) = Bech32.decode(s) ?: return null
            return if (hrp == "age-secret-key-pq-" && data.size == 32) AgePqIdentity(data) else null
        }
    }
}

/**
 * age files sealed on the phone (sc-10401): a secret put to a node is sealed to both of its keys, the post-quantum one
 * inside and the X25519 one outside, as `pq::seal_nested` does on a node, so it opens only with both.
 */
object AgeSeal {
    private const val ARMOR_BEGIN = "-----BEGIN AGE ENCRYPTED FILE-----"
    private const val ARMOR_END = "-----END AGE ENCRYPTED FILE-----"
    private val random = SecureRandom()

    /** `plain` sealed to the post-quantum recipient (`age1pq1…`), then that file to the X25519 one (`age1…`), armored. */
    fun nested(x25519: String, pq: String, plain: ByteArray): String =
        armor(seal(seal(plain, pqStanza(pqKey(pq))), x25519Stanza(x25519Key(x25519))))

    /** The 32-byte key of an `age1…` (X25519) recipient. */
    fun x25519Key(s: String): ByteArray {
        val (hrp, data) = Bech32.decode(s) ?: throw IllegalArgumentException("not an age recipient")
        require(hrp == "age" && data.size == 32) { "not an age X25519 recipient" }
        return data
    }

    /** The X-Wing public key of an `age1pq1…` recipient: ML-KEM-768's (1184 bytes), then X25519's. */
    fun pqKey(s: String): ByteArray {
        val (hrp, data) = Bech32.decode(s) ?: throw IllegalArgumentException("not an age recipient")
        require(hrp == "age1pq" && data.size == 1216) { "not an age post-quantum recipient" }
        return data
    }

    /** One age file (binary) holding `plain`, its file key wrapped by `stanza`. */
    fun seal(plain: ByteArray, stanza: (ByteArray) -> String): ByteArray {
        val fileKey = bytes(16)
        val header = ("age-encryption.org/v1\n" + stanza(fileKey) + "---").encodeToByteArray()
        val mac = hmac(hkdf(ByteArray(0), fileKey, "header".encodeToByteArray(), 32), header)
        val out = ByteArrayOutputStream()
        out.write(header)
        out.write(" ${b64(mac)}\n".encodeToByteArray())
        out.write(Stream.seal(fileKey, plain, bytes(16)))
        return out.toByteArray()
    }

    fun x25519Stanza(to: ByteArray): (ByteArray) -> String = { fileKey ->
        val e = bytes(32)
        val share = ByteArray(32).also { X25519.scalarMultBase(e, 0, it, 0) }
        val shared = ByteArray(32).also { X25519.scalarMult(e, 0, to, 0, it, 0) }
        require(!shared.all { it == 0.toByte() }) { "a recipient that can't be sealed to" }
        val wrap = hkdf(share + to, shared, "age-encryption.org/v1/X25519".encodeToByteArray(), 32)
        "-> X25519 ${b64(share)}\n" + lines(chacha(wrap, ByteArray(12), fileKey, decrypt = false)!!)
    }

    /** HPKE base mode with X-Wing: ML-KEM-768 and an ephemeral X25519, combined as X-Wing combines them. */
    fun pqStanza(to: ByteArray): (ByteArray) -> String = { fileKey ->
        val pkM = to.copyOfRange(0, 1184)
        val pkX = to.copyOfRange(1184, 1216)
        val m = MLKEMGenerator(random).generateEncapsulated(MLKEMPublicKeyParameters(MLKEMParameters.ml_kem_768, pkM))
        val ssM = m.secret
        val ctM = m.encapsulation
        val e = bytes(32)
        val ctX = ByteArray(32).also { X25519.scalarMultBase(e, 0, it, 0) }
        val ssX = ByteArray(32).also { X25519.scalarMult(e, 0, pkX, 0, it, 0) }
        require(!ssX.all { it == 0.toByte() }) { "a recipient that can't be sealed to" }
        val sha3 = SHA3Digest(256)
        for (part in listOf(ssM, ssX, ctX, pkX, AgePqIdentity.XWING_LABEL)) sha3.update(part, 0, part.size)
        val shared = ByteArray(32).also { sha3.doFinal(it, 0) }
        val (key, nonce) = Hpke.keySchedule(shared, AgePqIdentity.INFO)
        "-> ${AgePqIdentity.TAG} ${b64(ctM + ctX)}\n" + lines(chacha(key, nonce, fileKey, decrypt = false)!!)
    }

    /** ASCII armor: standard base64 with padding, 64 columns. */
    fun armor(file: ByteArray): String =
        "$ARMOR_BEGIN\n" + Base64.getEncoder().encodeToString(file).chunked(64).joinToString("\n") + "\n$ARMOR_END\n"

    /** A stanza's body: base64 without padding in 64-column lines, the last one shorter (an empty line when even). */
    private fun lines(body: ByteArray): String {
        val rows = b64(body).chunked(64).toMutableList()
        if (rows.isEmpty() || rows.last().length == 64) rows += ""
        return rows.joinToString("") { "$it\n" }
    }

    private fun b64(b: ByteArray) = Base64.getEncoder().withoutPadding().encodeToString(b)

    private fun bytes(n: Int) = ByteArray(n).also { random.nextBytes(it) }
}

/**
 * An age file's plaintext, its file key from the first stanza `unwrap` opens (given the stanza's arguments and body),
 * or null when none does, the header's MAC is wrong or the payload was changed.
 */
internal fun openAge(file: ByteArray, unwrap: (List<String>, ByteArray) -> ByteArray?): ByteArray? = try {
    openAgeOrThrow(file, unwrap)
} catch (_: Exception) {
    null
}

private fun openAgeOrThrow(file: ByteArray, unwrap: (List<String>, ByteArray) -> ByteArray?): ByteArray? {
    val header = Header.parse(file) ?: return null
    val fileKey = header.stanzas.asSequence().mapNotNull { unwrap(it.args, it.body) }.firstOrNull() ?: return null
    val macKey = hkdf(ByteArray(0), fileKey, "header".encodeToByteArray(), 32)
    if (!MessageDigest.isEqual(hmac(macKey, header.macInput), header.mac)) return null
    return Stream.open(fileKey, file, header.payloadStart)
}

private class Stanza(val args: List<String>, val body: ByteArray)

private class Header(val stanzas: List<Stanza>, val macInput: ByteArray, val mac: ByteArray, val payloadStart: Int) {
    companion object {
        fun parse(file: ByteArray): Header? {
            var pos = 0
            fun line(): String? {
                val end = (pos until file.size).firstOrNull { file[it] == '\n'.code.toByte() } ?: return null
                return String(file, pos, end - pos, Charsets.US_ASCII).also { pos = end + 1 }
            }
            if (line() != "age-encryption.org/v1") return null
            val stanzas = mutableListOf<Stanza>()
            while (true) {
                val start = pos
                val l = line() ?: return null
                if (l.startsWith("--- ")) {
                    val macInput = file.copyOfRange(0, start + 3)
                    val mac = b64(l.substring(4)) ?: return null
                    return Header(stanzas, macInput, mac, pos)
                }
                if (!l.startsWith("-> ")) return null
                val args = l.substring(3).split(' ')
                val body = ByteArrayOutputStream()
                while (true) {
                    val b = line() ?: return null
                    body.write(b64(b) ?: return null)
                    if (b.length < 64) break
                }
                stanzas += Stanza(args, body.toByteArray())
            }
        }
    }
}

/** age's payload: a 16-byte nonce, then 64 KiB chunks under ChaCha20-Poly1305, the last one marked. */
private object Stream {
    private const val CHUNK = 64 * 1024 + 16

    /** The payload for `plain`: `salt`, then its chunks (an empty plaintext is one empty last chunk). */
    fun seal(fileKey: ByteArray, plain: ByteArray, salt: ByteArray): ByteArray {
        val key = hkdf(salt, fileKey, "payload".encodeToByteArray(), 32)
        val out = ByteArrayOutputStream()
        out.write(salt)
        var pos = 0
        var counter = 0L
        do {
            val end = minOf(pos + CHUNK - 16, plain.size)
            val last = end == plain.size
            val nonce = ByteArray(12)
            for (i in 0 until 8) nonce[10 - i] = (counter ushr (8 * i)).toByte()
            nonce[11] = if (last) 1 else 0
            out.write(chacha(key, nonce, plain.copyOfRange(pos, end), decrypt = false)!!)
            pos = end
            counter++
        } while (!last)
        return out.toByteArray()
    }

    fun open(fileKey: ByteArray, file: ByteArray, start: Int): ByteArray? {
        if (file.size < start + 16 + 16) return null
        val key = hkdf(file.copyOfRange(start, start + 16), fileKey, "payload".encodeToByteArray(), 32)
        val out = ByteArrayOutputStream()
        var pos = start + 16
        var counter = 0L
        while (pos < file.size) {
            val end = minOf(pos + CHUNK, file.size)
            val last = end == file.size
            val nonce = ByteArray(12)
            for (i in 0 until 8) nonce[10 - i] = (counter ushr (8 * i)).toByte()
            nonce[11] = if (last) 1 else 0
            out.write(chacha(key, nonce, file.copyOfRange(pos, end), decrypt = true) ?: return null)
            pos = end
            counter++
        }
        return out.toByteArray()
    }
}

/** RFC 9180's key schedule, base mode, for X-Wing (0x647a), HKDF-SHA256 (1) and ChaCha20-Poly1305 (3). */
private object Hpke {
    private val SUITE = "HPKE".encodeToByteArray() + byteArrayOf(0x64, 0x7a, 0, 1, 0, 3)
    private val V1 = "HPKE-v1".encodeToByteArray()

    private fun labeledExtract(salt: ByteArray, label: String, ikm: ByteArray) =
        hmac(if (salt.isEmpty()) ByteArray(32) else salt, V1 + SUITE + label.encodeToByteArray() + ikm)

    private fun labeledExpand(prk: ByteArray, label: String, info: ByteArray, n: Int) =
        expand(prk, byteArrayOf(0, n.toByte()) + V1 + SUITE + label.encodeToByteArray() + info, n)

    fun keySchedule(shared: ByteArray, info: ByteArray): Pair<ByteArray, ByteArray> {
        val pskIdHash = labeledExtract(ByteArray(0), "psk_id_hash", ByteArray(0))
        val infoHash = labeledExtract(ByteArray(0), "info_hash", info)
        val context = byteArrayOf(0) + pskIdHash + infoHash
        val secret = labeledExtract(shared, "secret", ByteArray(0))
        return labeledExpand(secret, "key", context, 32) to labeledExpand(secret, "base_nonce", context, 12)
    }
}

private fun hmac(key: ByteArray, data: ByteArray): ByteArray =
    Mac.getInstance("HmacSHA256").run {
        init(SecretKeySpec(if (key.isEmpty()) ByteArray(32) else key, "HmacSHA256"))
        doFinal(data)
    }

private fun expand(prk: ByteArray, info: ByteArray, n: Int): ByteArray {
    val out = ByteArrayOutputStream()
    var t = ByteArray(0)
    var i = 1
    while (out.size() < n) {
        t = hmac(prk, t + info + byteArrayOf(i.toByte()))
        out.write(t)
        i++
    }
    return out.toByteArray().copyOf(n)
}

internal fun hkdf(salt: ByteArray, ikm: ByteArray, info: ByteArray, n: Int) = expand(hmac(salt, ikm), info, n)

internal fun chacha(key: ByteArray, nonce: ByteArray, input: ByteArray, decrypt: Boolean): ByteArray? = try {
    val c = ChaCha20Poly1305()
    c.init(!decrypt, AEADParameters(KeyParameter(key), 128, nonce))
    val out = ByteArray(c.getOutputSize(input.size))
    val n = c.processBytes(input, 0, input.size, out, 0)
    c.doFinal(out, n)
    out
} catch (_: Exception) {
    null
}

/** age's base64: the standard alphabet, no padding, canonical. */
private fun b64(s: String): ByteArray? = try {
    if (s.contains('=')) null else Base64.getDecoder().decode(s)
} catch (_: IllegalArgumentException) {
    null
}

/** Bech32 (BIP 173), without its 90-character limit, as age uses it. */
internal object Bech32 {
    private const val CHARS = "qpzry9x8gf2tvdw0s3jn54khce6mua7l"
    private val GEN = intArrayOf(0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3)

    private fun polymod(values: IntArray): Int {
        var chk = 1
        for (v in values) {
            val b = chk ushr 25
            chk = ((chk and 0x1ffffff) shl 5) xor v
            for (i in 0 until 5) if ((b ushr i) and 1 == 1) chk = chk xor GEN[i]
        }
        return chk
    }

    private fun expandHrp(hrp: String) =
        hrp.map { it.code ushr 5 }.toIntArray() + intArrayOf(0) + hrp.map { it.code and 31 }.toIntArray()

    private fun convert(data: IntArray, from: Int, to: Int, pad: Boolean): IntArray? {
        var acc = 0
        var bits = 0
        val out = mutableListOf<Int>()
        val max = (1 shl to) - 1
        for (v in data) {
            acc = (acc shl from) or v
            bits += from
            while (bits >= to) {
                bits -= to
                out += (acc ushr bits) and max
            }
        }
        if (pad) {
            if (bits > 0) out += (acc shl (to - bits)) and max
        } else if (bits >= from || ((acc shl (to - bits)) and max) != 0) {
            return null
        }
        return out.toIntArray()
    }

    fun encode(hrp: String, data: ByteArray): String {
        val values = convert(data.map { it.toInt() and 0xff }.toIntArray(), 8, 5, true)!!
        val mod = polymod(expandHrp(hrp) + values + IntArray(6)) xor 1
        val checksum = IntArray(6) { (mod ushr (5 * (5 - it))) and 31 }
        return hrp + "1" + (values + checksum).map { CHARS[it] }.joinToString("")
    }

    fun decode(s: String): Pair<String, ByteArray>? {
        val lower = s.lowercase()
        if (lower != s && s.uppercase() != s) return null
        val sep = lower.lastIndexOf('1')
        if (sep < 1 || sep + 7 > lower.length) return null
        val hrp = lower.substring(0, sep)
        val values = lower.substring(sep + 1).map { CHARS.indexOf(it).takeIf { i -> i >= 0 } ?: return null }.toIntArray()
        if (polymod(expandHrp(hrp) + values) != 1) return null
        val data = convert(values.copyOf(values.size - 6), 5, 8, false) ?: return null
        return hrp to ByteArray(data.size) { data[it].toByte() }
    }
}
