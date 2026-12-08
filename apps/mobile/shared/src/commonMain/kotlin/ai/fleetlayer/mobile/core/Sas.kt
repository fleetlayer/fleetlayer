package ai.fleetlayer.mobile.core

import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.longOrNull

// Short authentication strings (sc-10755): Matrix's `m.sas.v1`, as fleetlayer-plane's sas.rs builds it, for enrolling
// a device on a chain by comparing a short code instead of trusting the plane between the two devices. Checked against
// crates/fleetlayer-plane/tests/fixtures/sas-vectors.json (SasTests), which sas.rs checks too, bit for bit against
// vodozemac.
//
// - Key agreement `curve25519-hkdf-sha256`: X25519, refused when the shared secret is all zeroes.
// - Commitment (`sha256`): unpadded base64 of SHA-256 over the accepting device's public key (unpadded base64) and the
//   start message's canonical JSON, checked before any code is shown.
// - The code: HKDF-SHA256 (no salt) over the shared secret with the SAS info string, six bytes: three numbers from 1000
//   to 9191 (what enrolment shows), or seven indexes into the specification's 64 emoji.
// - MACs `hkdf-hmac-sha256.v2`: a 32-byte key from HKDF-SHA256 with the MAC info string, then HMAC-SHA256, unpadded
//   base64, checked in constant time.
//
// The info strings are built only from the keys actually received and from IDs in a fixed format ([SasDevice]): never a
// display name, never a '|'.

/** Why a verification can't go on. */
class SasProblem(message: String) : Exception(message)

/** One side of a verification as the info strings name it: a user's ID and a device's ID, never display names. */
class SasDevice(val user: String, val device: String) {
    init {
        if (!Sas.idOk(user)) throw SasProblem("\"$user\" isn't a user ID a verification can name")
        if (!Sas.idOk(device)) throw SasProblem("\"$device\" isn't a device ID a verification can name")
    }
}

/** This device's side of one attempt: a fresh key pair, never used for another attempt. */
class Sas private constructor(private val secret: ByteArray, private val crypto: PlaneRootCrypto) {
    val publicKey: ByteArray = crypto.x25519Public(secret)

    // One agreement per key pair (hosted audit, #92): the secret is wiped once it's agreed, or the attempt ends.
    private var spent = false

    /** The public key as the messages carry it: unpadded base64. */
    val publicB64: String get() = b64(publicKey)

    /** Agrees with the other side's public key (unpadded base64), refusing one that makes no secret. */
    fun agree(theirs: String): SasEstablished {
        if (spent) throw SasProblem("this key has been used: every attempt starts with a fresh one")
        spent = true
        try {
            return agreeOnce(theirs)
        } finally {
            wipe()
        }
    }

    /** Ends this key pair without agreeing: its secret is wiped and it can't be used again. */
    fun wipe() {
        spent = true
        secret.fill(0)
    }

    private fun agreeOnce(theirs: String): SasEstablished {
        // The same words as sas.rs, which the enrolment vectors' cancels carry.
        val decoded = unb64(theirs) ?: throw SasProblem("the other device's key isn't base64")
        val bytes = decoded.takeIf { it.size == 32 } ?: throw SasProblem("the other device's key isn't 32 bytes")
        val shared = crypto.x25519Agree(secret, bytes)?.takeIf { s -> s.size == 32 && s.any { it != 0.toByte() } }
            ?: throw SasProblem("the other device's key is one that makes no secret: refused")
        return SasEstablished(shared)
    }

    companion object {
        /** A fresh key pair, for one attempt. */
        fun fresh(crypto: PlaneRootCrypto): Sas = Sas(crypto.random32(), crypto)

        /** From a fixed secret: for the vectors only. */
        internal fun fromSecret(secret: ByteArray, crypto: PlaneRootCrypto): Sas = Sas(secret.copyOf(), crypto)

        /** The commitment the accepting device sends for its public key and the start message's canonical JSON. */
        fun commitment(publicB64: String, startCanonicalJson: String): String =
            b64(sha256((publicB64 + startCanonicalJson).encodeToByteArray()))

        /** Whether `commitment` is the one for `publicB64` and that start message, compared in constant time. */
        fun checkCommitment(commitment: String, publicB64: String, startCanonicalJson: String): Boolean =
            same(commitment(publicB64, startCanonicalJson).encodeToByteArray(), commitment.encodeToByteArray())

        /** The code's info string: the device that sent the start message first, each with the key it actually sent. */
        fun sasInfo(starter: SasDevice, starterKey: String, other: SasDevice, otherKey: String, transaction: String): String {
            keyOk(starterKey)
            keyOk(otherKey)
            transactionOk(transaction)
            return "MATRIX_KEY_VERIFICATION_SAS|${starter.user}|${starter.device}|$starterKey|${other.user}|${other.device}|$otherKey|$transaction"
        }

        /** A MAC's info string: from the device sending it to the one receiving it, for `keyId` (or `KEY_IDS`). */
        fun macInfo(sender: SasDevice, receiver: SasDevice, transaction: String, keyId: String): String {
            transactionOk(transaction)
            if (!idOk(keyId)) throw SasProblem("\"$keyId\" isn't a key ID a MAC can name")
            return "MATRIX_KEY_VERIFICATION_MAC${sender.user}${sender.device}${receiver.user}${receiver.device}$transaction$keyId"
        }

        /** Three numbers from 1000 to 9191, from the first five bytes: 13 bits each. */
        fun decimals(b: ByteArray): List<Int> {
            require(b.size == 6) { "the code comes from six bytes" }
            val u = b.map { it.toInt() and 0xff }
            return listOf(
                ((u[0] shl 5) or (u[1] shr 3)) + 1000,
                (((u[1] and 0x7) shl 10) or (u[2] shl 2) or (u[3] shr 6)) + 1000,
                (((u[3] and 0x3f) shl 7) or (u[4] shr 1)) + 1000,
            )
        }

        /** Seven indexes into the specification's 64 emoji: the first 42 bits, six at a time (enrolment shows decimals only). */
        fun emojiIndexes(b: ByteArray): List<Int> {
            require(b.size == 6) { "the code comes from six bytes" }
            val n = b.fold(0L) { n, x -> (n shl 8) or (x.toLong() and 0xff) }
            return (0 until 7).map { i -> ((n shr (42 - 6 * i)) and 0x3f).toInt() }
        }

        /**
         * Canonical JSON of a start message, written exactly as fleetlayer-plane's `canonical` writes it (serde_json's
         * output with keys sorted by their UTF-8 bytes and no white space): text as UTF-8 with only `"`, `\\` and
         * control characters escaped, as serde_json escapes them. Only what a start message holds is taken (strings,
         * whole numbers, booleans, null, arrays and objects): anything else is refused rather than guessed at.
         */
        fun canonicalJson(e: JsonElement): String = when (e) {
            is JsonObject -> e.keys.sortedWith(UTF8_ORDER).joinToString(",", "{", "}") { quote(it) + ":" + canonicalJson(e.getValue(it)) }
            is JsonArray -> e.joinToString(",", "[", "]") { canonicalJson(it) }
            JsonNull -> "null"
            is JsonPrimitive -> when {
                e.isString -> quote(e.content)
                e.booleanOrNull != null -> e.content
                e.longOrNull != null -> e.longOrNull.toString()
                else -> throw SasProblem("a start message holds only whole numbers")
            }
        }

        private val UTF8_ORDER = Comparator<String> { a, b ->
            val x = a.encodeToByteArray()
            val y = b.encodeToByteArray()
            (0 until minOf(x.size, y.size)).firstOrNull { x[it] != y[it] }
                ?.let { (x[it].toInt() and 0xff) - (y[it].toInt() and 0xff) } ?: (x.size - y.size)
        }

        // serde_json's escapes: the short ones it has, \u00xx (lower-case hex) for other control characters, nothing else.
        private fun quote(s: String): String = buildString {
            append('"')
            var i = 0
            while (i < s.length) {
                val c = s[i]
                if (c.isHighSurrogate() && (i + 1 >= s.length || !s[i + 1].isLowSurrogate())) throw SasProblem("a start message's text isn't valid Unicode")
                if (c.isLowSurrogate() && (i == 0 || !s[i - 1].isHighSurrogate())) throw SasProblem("a start message's text isn't valid Unicode")
                when {
                    c == '"' -> append("\\\"")
                    c == '\\' -> append("\\\\")
                    c == '\b' -> append("\\b")
                    c == '\u000c' -> append("\\f")
                    c == '\n' -> append("\\n")
                    c == '\r' -> append("\\r")
                    c == '\t' -> append("\\t")
                    c.code < 0x20 -> append("\\u00").append(c.code.toString(16).padStart(2, '0'))
                    else -> append(c)
                }
                i++
            }
            append('"')
        }

        /** IDs the info strings may name: 1 to 128 visible ASCII characters, none of them '|'. */
        internal fun idOk(s: String) = s.length in 1..128 && s.all { it.code in 0x21..0x7e && it != '|' }

        private fun transactionOk(t: String) {
            if (!idOk(t)) throw SasProblem("\"$t\" isn't a transaction ID a verification can name")
        }

        private fun keyOk(k: String) {
            if (unb64(k)?.size != 32) throw SasProblem("a verification's key is 32 bytes of unpadded base64")
        }

        /** HKDF-SHA256 (RFC 5869) with no salt: `length` bytes from `ikm` and `info`. */
        internal fun hkdf(ikm: ByteArray, info: ByteArray, length: Int): ByteArray {
            require(length in 1..255 * 32)
            val prk = PlaneRoot.hmacSha256(ByteArray(32), ikm)
            val out = ByteArray(length)
            var t = ByteArray(0)
            var at = 0
            var i = 1
            // Every intermediate buffer is wiped: they're as secret as what comes out (hosted audit, #125).
            try {
                while (at < length) {
                    val input = t + info + byteArrayOf(i.toByte())
                    t.fill(0)
                    t = PlaneRoot.hmacSha256(prk, input)
                    input.fill(0)
                    t.copyInto(out, at, 0, minOf(t.size, length - at))
                    at += t.size
                    i++
                }
            } finally {
                prk.fill(0)
                t.fill(0)
            }
            return out
        }

        private val B64 = kotlin.io.encoding.Base64.Default.withPadding(kotlin.io.encoding.Base64.PaddingOption.ABSENT)

        internal fun b64(data: ByteArray): String = B64.encode(data)

        /** Unpadded standard base64, and only its one canonical spelling. */
        internal fun unb64(s: String): ByteArray? = try {
            B64.decode(s).takeIf { b64(it) == s }
        } catch (_: IllegalArgumentException) {
            null
        }

        internal fun same(a: ByteArray, b: ByteArray): Boolean {
            if (a.size != b.size) return false
            var d = 0
            for (i in a.indices) d = d or (a[i].toInt() xor b[i].toInt())
            return d == 0
        }
    }
}

/** Both sides' keys agreed: the code and the MACs. */
class SasEstablished internal constructor(private val shared: ByteArray) {
    /** The six bytes the code comes from, for `info` ([Sas.sasInfo]). */
    fun bytes(info: String): ByteArray = Sas.hkdf(shared, info.encodeToByteArray(), 6)

    fun decimals(info: String): List<Int> = bytes(info).let { b -> Sas.decimals(b).also { b.fill(0) } }

    fun emojiIndexes(info: String): List<Int> = bytes(info).let { b -> Sas.emojiIndexes(b).also { b.fill(0) } }

    private fun macOf(input: String, info: String): ByteArray {
        val key = Sas.hkdf(shared, info.encodeToByteArray(), 32)
        try {
            return PlaneRoot.hmacSha256(key, input.encodeToByteArray())
        } finally {
            key.fill(0)
        }
    }

    /** `hkdf-hmac-sha256.v2` over `input` with `info` ([Sas.macInfo]), unpadded base64. */
    fun mac(input: String, info: String): String = Sas.b64(macOf(input, info))

    /** Whether `mac` is the other side's MAC over `input`, compared in constant time. */
    fun checkMac(input: String, info: String, mac: String): Boolean {
        val theirs = Sas.unb64(mac) ?: return false
        return Sas.same(macOf(input, info), theirs)
    }

    /** Wipes the shared secret once the attempt is over. */
    fun wipe() = shared.fill(0)
}
