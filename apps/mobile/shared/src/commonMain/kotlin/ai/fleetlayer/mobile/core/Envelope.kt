package ai.fleetlayer.mobile.core

import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.longOrNull

// Sealed envelopes (docs/envelopes.md): a payload the control plane routes and stores without reading it, signed by its
// sender and sealed to each reader's post-quantum sealing key. The same format as `fleetlayer_plane::envelope` in Rust
// and `Envelope.swift`, checked against their test vector (EnvelopeTests). This file has the JSON shapes, the bytes a
// sender signs, a sealing key's binding and the epoch, and the checks an opener makes on what it decrypted; the age
// decryption (`mlkem768x25519`) of the dearmored file is the platform's ([ai.fleetlayer.mobile.app.SealingKey]).

/** What the plane sees. */
data class SealedEnvelope(
    val v: Int,
    val suite: String,
    val kind: String,
    /** The sender's signing key ID. */
    val from: String,
    val epoch: String,
    /** The readers' sealing key IDs, sorted. */
    val to: List<String>,
    /** An armored age file. */
    val sealed: String,
) {
    companion object {
        /** An envelope's JSON, or null when it isn't one. */
        fun fromJson(json: JsonElement?): SealedEnvelope? {
            val o = json as? JsonObject ?: return null
            return SealedEnvelope(
                v = o.long("v")?.toInt() ?: return null,
                suite = o.string("suite") ?: return null,
                kind = o.string("kind") ?: return null,
                from = o.string("from") ?: return null,
                epoch = o.string("epoch") ?: return null,
                to = o.strings("to") ?: return null,
                sealed = o.string("sealed") ?: return null,
            )
        }
    }
}

/** What's inside the age file, signed by its sender. */
data class EnvelopeInside(
    val kind: String,
    val subject: String,
    val from: PlaneRootAdmin,
    val seq: Long,
    val at: Long,
    val epoch: String,
    val to: List<String>,
    /** base64url. */
    val body: String,
    /** base64url: 64 bytes for EdDSA, ASN.1 DER for ES256. */
    val sig: String,
) {
    companion object {
        fun fromJson(json: JsonElement?): EnvelopeInside? {
            val o = json as? JsonObject ?: return null
            return EnvelopeInside(
                kind = o.string("kind") ?: return null,
                subject = o.string("subject") ?: return null,
                from = runCatching { PlaneRootAdmin.fromJson(o["from"] ?: return null) }.getOrNull() ?: return null,
                seq = o.long("seq") ?: return null,
                at = o.long("at") ?: return null,
                epoch = o.string("epoch") ?: return null,
                to = o.strings("to") ?: return null,
                body = o.string("body") ?: return null,
                sig = o.string("sig") ?: return null,
            )
        }
    }
}

/** Why an envelope wasn't opened. */
enum class OpenError { Version, NotAReader, Untrusted, Relabelled, WrongSubject, Body, Signature }

class EnvelopeProblem(val why: OpenError) : Exception(why.name)

object Envelopes {
    const val HEADER = "fleetlayer envelope v1\n"
    const val BINDING_HEADER = "fleetlayer seal key v1\n"
    const val SUITE = "age-pq/1"
    const val EPOCH_DOMAIN = "fleetlayer-envelope-epoch/1"

    private fun lines(header: String, fields: List<Pair<String, String>>): ByteArray =
        (header + fields.joinToString("") { (name, value) -> "$name ${value.encodeToByteArray().size}:$value\n" })
            .encodeToByteArray()

    private fun admin(a: PlaneRootAdmin) = "${a.kid} ${a.alg.name} ${a.key}"

    /** A reader set's epoch from its sealing key IDs. */
    fun epoch(kids: List<String>): String {
        val sorted = kids.toSet().sortedWith { x, y -> compareBytes(x.encodeToByteArray(), y.encodeToByteArray()) }
        val input = EPOCH_DOMAIN.encodeToByteArray() + byteArrayOf(0) + sorted.joinToString("\n").encodeToByteArray()
        return PlaneRoot.hex(sha256(input))
    }

    /** The bytes a sender signs. */
    fun signedBytes(
        kind: String, subject: String, from: PlaneRootAdmin, seq: Long, at: Long, epoch: String, to: List<String>, body: ByteArray,
    ): ByteArray {
        val fields = mutableListOf(
            "kind" to kind, "subject" to subject, "from" to admin(from), "seq" to seq.toULong().toString(), "at" to at.toString(),
            "epoch" to epoch, "to" to to.size.toString(),
        )
        fields += to.map { "reader" to it }
        fields += "body-sha256" to PlaneRoot.hex(sha256(body))
        return lines(HEADER, fields)
    }

    /** The bytes a sealing key's binding signs. */
    fun bindingBytes(root: String, signer: PlaneRootAdmin, recipient: String, at: Long): ByteArray =
        lines(BINDING_HEADER, listOf("root" to root, "signer" to admin(signer), "recipient" to recipient, "at" to at.toString()))

    /** A binding as `POST /v1/seal-keys` takes it, `sig` being the signer's signature over [bindingBytes]. */
    fun bindingJson(root: String, signer: PlaneRootAdmin, recipient: String, at: Long, sig: ByteArray): JsonObject =
        JsonObject(
            mapOf(
                "root" to JsonPrimitive(root), "signer" to signer.toJson(), "recipient" to JsonPrimitive(recipient),
                "at" to JsonPrimitive(at), "sig" to JsonPrimitive(PlaneRoot.base64url(sig)),
            ),
        )

    /**
     * The checks an opener makes once it has decrypted an envelope: it's sealed to this reader (`me`, its sealing key
     * ID), the sender is the key the opener trusts for its ID, the outside matches the inside, it's the kind and subject
     * being read, and the sender signed it. Returns the body. It keeps no state: to refuse an older envelope served
     * again, keep the highest `seq` opened for each sender, kind and subject.
     */
    fun check(
        env: SealedEnvelope,
        inside: EnvelopeInside,
        me: String,
        trusted: (String) -> PlaneRootAdmin?,
        expect: Pair<String, String>,
        verify: (PlaneRootAdmin, ByteArray, ByteArray) -> Boolean,
    ): ByteArray {
        fun no(why: OpenError): Nothing = throw EnvelopeProblem(why)
        if (env.v != 1 || env.suite != SUITE) no(OpenError.Version)
        if (me !in env.to) no(OpenError.NotAReader)
        val sender = trusted(env.from)
        if (sender == null || sender != inside.from) no(OpenError.Untrusted)
        if (inside.kind != env.kind || inside.epoch != env.epoch || inside.to != env.to || inside.epoch != epoch(inside.to)) {
            no(OpenError.Relabelled)
        }
        if (inside.kind != expect.first || inside.subject != expect.second) no(OpenError.WrongSubject)
        val body = PlaneRoot.unbase64url(inside.body) ?: no(OpenError.Body)
        val sig = PlaneRoot.unbase64url(inside.sig) ?: no(OpenError.Body)
        val signed = signedBytes(inside.kind, inside.subject, inside.from, inside.seq, inside.at, inside.epoch, inside.to, body)
        if (!verify(inside.from, signed, sig)) no(OpenError.Signature)
        return body
    }

    private const val ARMOR_BEGIN = "-----BEGIN AGE ENCRYPTED FILE-----"
    private const val ARMOR_END = "-----END AGE ENCRYPTED FILE-----"

    /**
     * An armored age file's bytes: the BEGIN and END lines around standard base64 in lines of 64 columns, the last one
     * shorter, as age writes it (whitespace around it and CRLF line ends taken). Null for anything else.
     */
    fun dearmor(armored: String): ByteArray? {
        val lines = armored.trim().split('\n').map { it.removeSuffix("\r") }
        if (lines.size < 3 || lines.first() != ARMOR_BEGIN || lines.last() != ARMOR_END) return null
        val body = lines.subList(1, lines.size - 1)
        if (body.dropLast(1).any { it.length != 64 } || body.last().isEmpty() || body.last().length > 64) return null
        if (body.any { line -> line.any { !(it.isLetterOrDigit() && it.code < 128) && it != '+' && it != '/' && it != '=' } }) return null
        return try {
            kotlin.io.encoding.Base64.Default.decode(body.joinToString(""))
        } catch (_: IllegalArgumentException) {
            null
        }
    }

    private fun compareBytes(a: ByteArray, b: ByteArray): Int {
        for (i in 0 until minOf(a.size, b.size)) {
            val c = (a[i].toInt() and 0xff).compareTo(b[i].toInt() and 0xff)
            if (c != 0) return c
        }
        return a.size.compareTo(b.size)
    }
}

private fun JsonObject.string(name: String): String? = (this[name] as? JsonPrimitive)?.takeIf { it.isString }?.content

private fun JsonObject.long(name: String): Long? = (this[name] as? JsonPrimitive)?.takeIf { !it.isString }?.longOrNull

private fun JsonObject.strings(name: String): List<String>? =
    (this[name] as? JsonArray)?.map { (it as? JsonPrimitive)?.takeIf { p -> p.isString }?.content ?: return null }
