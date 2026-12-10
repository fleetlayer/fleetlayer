package ai.fleetlayer.mobile.core

import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/*
 * Device chains (docs/device-chains.md, sc-10755): which devices and nodes belong to a person, as an append-only chain
 * of links, each signed on a device the person already holds and rooted in the plane root. The phone checks a chain
 * the plane serves exactly as `fleetlayer_plane::chain` does, against the same vectors
 * (crates/fleetlayer-plane/tests/fixtures/device-chain-vectors.json, DeviceChainTests).
 */

/** Why a link or a chain was refused, by the name the vectors use: what's compared, never the message. */
enum class ChainErrorKind(val wire: String) {
    MALFORMED("malformed"),
    FUTURE("future"),
    NOT_NEXT("not-next"),
    SIGNER("signer"),
    SIGNATURE("signature"),
    PROOF("proof"),
    KIND("kind"),
    DUPLICATE("duplicate"),
    LIMIT("limit"),
    PIN("pin"),
}

class ChainProblem(val kind: ChainErrorKind, message: String) : Exception(message)

private fun refuse(kind: ChainErrorKind, why: String): Nothing = throw ChainProblem(kind, why)

/** What a device is, which decides what its key may do. */
enum class DeviceKind(val wire: String, val alg: PlaneRootAlg) {
    PHONE("phone", PlaneRootAlg.ES256),
    MAC("mac", PlaneRootAlg.ES256),
    CLI("cli", PlaneRootAlg.EdDSA),
    BROWSER("browser", PlaneRootAlg.ES256),
    ;

    /** Whether a device of this kind may sign links (and, later, approvals). */
    val signsLinks: Boolean get() = this != BROWSER

    internal val hasLogin: Boolean get() = this == PHONE || this == MAC

    companion object {
        fun of(wire: String): DeviceKind = entries.firstOrNull { it.wire == wire } ?: notShaped("a device is a phone, mac, cli or browser")
    }
}

/** Whose chain it is: a person, by the plane's ID for them (`p_…`), or the plane's own. */
sealed class ChainOwner {
    data class Person(val id: String) : ChainOwner()
    data object Plane : ChainOwner()

    internal val line: String get() = when (this) {
        is Person -> "person $id"
        Plane -> "plane"
    }

    fun toJson(): JsonElement = when (this) {
        is Person -> jsonObjectOf("kind" to "person".json, "id" to id.json)
        Plane -> jsonObjectOf("kind" to "plane".json)
    }

    companion object {
        fun fromJson(json: JsonElement): ChainOwner {
            val o = json.asObject()
            return when (o.required("kind") { it.asString() }) {
                "person" -> Person(o.only("kind", "id").required("id") { it.asString() })
                "plane" -> Plane.also { o.only("kind") }
                else -> notShaped("a chain's owner is a person or the plane")
            }
        }
    }
}

/** A device on a chain: its signing key, kind, label, and for a phone or Mac a key that only signs in. */
data class ChainDevice(val key: PlaneRootAdmin, val kind: DeviceKind, val label: String, val login: PlaneRootAdmin? = null) {
    internal fun fields(): List<Pair<String, JsonElement?>> = listOf(
        "key" to key.toJson(), "kind" to kind.wire.json, "label" to label.json, "login" to login?.toJson(),
    )

    fun toJson(): JsonElement = jsonObjectOf(*fields().toTypedArray())

    companion object {
        internal val FIELDS = arrayOf("key", "kind", "label", "login")

        fun fromJson(json: JsonElement): ChainDevice = fromObject(json.asObject().only(*FIELDS))

        internal fun fromObject(o: kotlinx.serialization.json.JsonObject) = ChainDevice(
            key = o.required("key") { PlaneRootAdmin.fromJson(it) },
            kind = o.required("kind") { DeviceKind.of(it.asString()) },
            label = o.required("label") { it.asString() },
            login = o.optional("login") { PlaneRootAdmin.fromJson(it) },
        )
    }
}

/** A node on a chain: its keys as the node made them, and whether it's a machine rented for the person. */
data class ChainNode(val name: String, val sign: PlaneRootAdmin, val x25519: String, val pq: String, val rented: Boolean) {
    internal fun fields(): List<Pair<String, JsonElement?>> = listOf(
        "name" to name.json, "sign" to sign.toJson(), "x25519" to x25519.json, "pq" to pq.json, "rented" to JsonPrimitive(rented),
    )

    fun toJson(): JsonElement = jsonObjectOf(*fields().toTypedArray())

    companion object {
        internal val FIELDS = arrayOf("name", "sign", "x25519", "pq", "rented")

        fun fromJson(json: JsonElement): ChainNode = fromObject(json.asObject().only(*FIELDS))

        internal fun fromObject(o: kotlinx.serialization.json.JsonObject) = ChainNode(
            name = o.required("name") { it.asString() },
            sign = o.required("sign") { PlaneRootAdmin.fromJson(it) },
            x25519 = o.required("x25519") { it.asString() },
            pq = o.required("pq") { it.asString() },
            rented = o.required("rented") { it.asBoolean() },
        )
    }
}

/** What a link does. */
sealed class ChainOp(val wire: String) {
    data class Add(val device: ChainDevice) : ChainOp("add")
    data class Revoke(val kid: String) : ChainOp("revoke")
    data class Node(val node: ChainNode) : ChainOp("node")
    data class DropNode(val kid: String) : ChainOp("drop-node")

    /** A device replaces its own key: `old` is the signer, `device` the same kind with a new key. */
    data class Rotate(val old: String, val device: ChainDevice) : ChainOp("rotate")

    /** The key this link brings in, which must sign the proof. */
    internal val newKey: PlaneRootAdmin? get() = when (this) {
        is Add -> device.key
        is Rotate -> device.key
        is Node -> node.sign
        is Revoke, is DropNode -> null
    }

    /** The login key it names, which must sign the login proof when it's new to the chain. */
    internal val loginKey: PlaneRootAdmin? get() = when (this) {
        is Add -> device.login
        is Rotate -> device.login
        else -> null
    }

    fun toJson(): JsonElement = when (this) {
        is Add -> jsonObjectOf("kind" to wire.json, "device" to device.toJson())
        is Revoke -> jsonObjectOf("kind" to wire.json, "kid" to kid.json)
        is Node -> jsonObjectOf("kind" to wire.json, "node" to node.toJson())
        is DropNode -> jsonObjectOf("kind" to wire.json, "kid" to kid.json)
        is Rotate -> jsonObjectOf("kind" to wire.json, "old" to old.json, "device" to device.toJson())
    }

    companion object {
        fun fromJson(json: JsonElement): ChainOp {
            val o = json.asObject()
            return when (o.required("kind") { it.asString() }) {
                "add" -> Add(o.only("kind", "device").required("device") { ChainDevice.fromJson(it) })
                "revoke" -> Revoke(o.only("kind", "kid").required("kid") { it.asString() })
                "node" -> Node(o.only("kind", "node").required("node") { ChainNode.fromJson(it) })
                "drop-node" -> DropNode(o.only("kind", "kid").required("kid") { it.asString() })
                "rotate" -> o.only("kind", "old", "device").let {
                    Rotate(it.required("old") { v -> v.asString() }, it.required("device") { v -> ChainDevice.fromJson(v) })
                }
                else -> notShaped("a link adds, revokes, rotates, adds a node or drops one")
            }
        }
    }
}

/** Who signed a link: a live device on the chain, or an admin of the plane root as of its version `rootVersion`. */
sealed class ChainBy {
    abstract val kid: String

    data class Device(override val kid: String) : ChainBy()
    data class Admin(override val kid: String, val rootVersion: Long) : ChainBy()

    fun toJson(): JsonElement = when (this) {
        is Device -> jsonObjectOf("kind" to "device".json, "kid" to kid.json)
        is Admin -> jsonObjectOf("kind" to "admin".json, "kid" to kid.json, "root_version" to JsonPrimitive(rootVersion))
    }

    companion object {
        fun fromJson(json: JsonElement): ChainBy {
            val o = json.asObject()
            return when (o.required("kind") { it.asString() }) {
                "device" -> Device(o.only("kind", "kid").required("kid") { it.asString() })
                "admin" -> o.only("kind", "kid", "root_version").let {
                    Admin(it.required("kid") { v -> v.asString() }, it.required("root_version") { v -> v.asInteger().also { n -> if (n < 0) notShaped("a root version isn't negative") } })
                }
                else -> notShaped("a link is signed by a device or a root admin")
            }
        }
    }
}

/** A link before it's signed. */
data class ChainDraft(
    val plane: String,
    val root: String,
    val owner: ChainOwner,
    /** The chain's ID; null in the first link, whose hash makes it. */
    val chain: String?,
    val seq: Long,
    /** The link before's hash (hex); null in the first. */
    val prev: String?,
    val at: Long,
    val op: ChainOp,
    val by: ChainBy,
) {
    /** The bytes that are signed (by the signer, and by a new key as its proof). */
    val bytes: ByteArray
        get() {
            val lines = mutableListOf(
                "plane" to plane, "root" to root, "owner" to owner.line, "chain" to (chain ?: "-"), "seq" to seq.toString(),
                "prev" to (prev ?: "-"), "at" to at.toString(), "op" to op.wire,
            )
            fun device(d: ChainDevice) {
                lines += "device" to keyLine(d.key)
                lines += "kind" to d.kind.wire
                lines += "label" to d.label
                lines += "login" to (d.login?.let(::keyLine) ?: "-")
            }
            when (op) {
                is ChainOp.Add -> device(op.device)
                is ChainOp.Revoke -> lines += "kid" to op.kid
                is ChainOp.DropNode -> lines += "kid" to op.kid
                is ChainOp.Node -> {
                    lines += "name" to op.node.name
                    lines += "sign" to keyLine(op.node.sign)
                    lines += "x25519" to op.node.x25519
                    lines += "pq" to op.node.pq
                    lines += "rented" to if (op.node.rented) "1" else "0"
                }
                is ChainOp.Rotate -> {
                    lines += "old" to op.old
                    device(op.device)
                }
            }
            lines += "by" to when (by) {
                is ChainBy.Device -> "device ${by.kid}"
                is ChainBy.Admin -> "admin ${by.kid} ${by.rootVersion}"
            }
            return DeviceChain.signedLines(DeviceChain.HEADER, lines)
        }

    fun toJson(): JsonElement = jsonObjectOf(
        "plane" to plane.json, "root" to root.json, "owner" to owner.toJson(), "chain" to chain?.json, "seq" to JsonPrimitive(seq),
        "prev" to prev?.json, "at" to JsonPrimitive(at), "op" to op.toJson(), "by" to by.toJson(),
    )

    /** The fields' own checks, before anything about the chain. */
    internal fun wellFormed(crypto: PlaneRootCrypto) {
        if (!PlaneRoot.isPlaneId(plane)) refuse(ChainErrorKind.MALFORMED, "\"$plane\" isn't a plane ID")
        if (!DeviceChain.isId(root, "fr_")) refuse(ChainErrorKind.MALFORMED, "\"$root\" isn't a plane root's ID")
        if (owner is ChainOwner.Person && !DeviceChain.isPerson(owner.id)) refuse(ChainErrorKind.MALFORMED, "\"${owner.id}\" isn't a person's ID")
        if (chain != null && !DeviceChain.isId(chain, "fc_")) refuse(ChainErrorKind.MALFORMED, "\"$chain\" isn't a chain's ID")
        if (prev != null && !PlaneRoot.isHash(prev)) refuse(ChainErrorKind.MALFORMED, "the link before's hash is 64 hex digits")
        if (seq < 1) refuse(ChainErrorKind.MALFORMED, "a chain's links start at 1")
        if (at < 0) refuse(ChainErrorKind.MALFORMED, "a link's time is seconds since 1970")
        when (op) {
            is ChainOp.Add -> DeviceChain.deviceOk(op.device, crypto)
            is ChainOp.Rotate -> DeviceChain.deviceOk(op.device, crypto)
            is ChainOp.Node -> {
                DeviceChain.nodeNameOk(op.node.name)
                DeviceChain.keyOk(op.node.sign, crypto)
                if (op.node.sign.alg != PlaneRootAlg.EdDSA) refuse(ChainErrorKind.KIND, "a node signs with Ed25519")
                if (!AgeRecipient.isX25519(op.node.x25519)) refuse(ChainErrorKind.MALFORMED, "a node's x25519 key is an age recipient (age1…)")
                if (!AgeRecipient.isPq(op.node.pq)) refuse(ChainErrorKind.MALFORMED, "a node's pq key is a post-quantum age recipient (age1pq1…)")
            }
            is ChainOp.Revoke -> DeviceChain.kidOk(op.kid)
            is ChainOp.DropNode -> DeviceChain.kidOk(op.kid)
        }
        if (op is ChainOp.Rotate) DeviceChain.kidOk(op.old)
        DeviceChain.kidOk(by.kid)
        if (by is ChainBy.Admin && by.rootVersion == 0L) refuse(ChainErrorKind.MALFORMED, "a root's versions start at 1")
    }

    private fun keyLine(a: PlaneRootAdmin) = "${a.kid} ${a.alg.name} ${a.key}"

    companion object {
        /** A draft as written: every field the Rust side has and none it doesn't. Anything else is malformed. */
        fun fromJson(json: JsonElement): ChainDraft = try {
            fromObject(json.asObject().only("plane", "root", "owner", "chain", "seq", "prev", "at", "op", "by"))
        } catch (e: JsonShapeException) {
            refuse(ChainErrorKind.MALFORMED, e.message ?: "a link isn't shaped as the format says")
        }

        internal fun fromObject(d: kotlinx.serialization.json.JsonObject) = ChainDraft(
            plane = d.required("plane") { it.asString() },
            root = d.required("root") { it.asString() },
            owner = d.required("owner") { ChainOwner.fromJson(it) },
            chain = d.optional("chain") { it.asString() },
            seq = d.required("seq") { v -> v.asInteger().also { if (it < 0) notShaped("a link's number isn't negative") } },
            prev = d.optional("prev") { it.asString() },
            at = d.required("at") { it.asInteger() },
            op = d.required("op") { ChainOp.fromJson(it) },
            by = d.required("by") { ChainBy.fromJson(it) },
        )
    }
}

/** A signed link, as the plane stores and serves it. */
/**
 * A signed link. [attestation] is the phone's or Mac's attestation beside a link that adds or rotates in a device
 * (docs/device-chains.md, "Confirmed phones and Macs"): outside the signed bytes and the hash, kept as served until the
 * apps check it themselves.
 */
data class ChainLink(
    val link: ChainDraft,
    val sig: String,
    val proof: String? = null,
    val loginProof: String? = null,
    val attestation: JsonObject? = null,
) {
    /** The link's hash, hex: what the next link names as `prev`. */
    val hash: String get() = DeviceChain.hash(link.bytes)

    fun toJson(): JsonElement = jsonObjectOf(
        "link" to link.toJson(), "sig" to sig.json, "proof" to proof?.json, "login_proof" to loginProof?.json,
        "attestation" to attestation,
    )

    companion object {
        /** A link as served: every field the Rust side has and none it doesn't. Anything else is malformed. */
        fun fromJson(json: JsonElement): ChainLink = try {
            val o = json.asObject().only("link", "sig", "proof", "login_proof", "attestation")
            val d = o.required("link") { it.asObject().only("plane", "root", "owner", "chain", "seq", "prev", "at", "op", "by") }
            val link = ChainLink(
                ChainDraft.fromObject(d),
                sig = o.required("sig") { it.asString() },
                proof = o.optional("proof") { it.asString() },
                loginProof = o.optional("login_proof") { it.asString() },
                attestation = o.optional("attestation") { it.asObject() },
            )
            // As the Rust check: only a link that brings in a device carries one.
            if (link.attestation != null && link.link.op !is ChainOp.Add && link.link.op !is ChainOp.Rotate) {
                refuse(ChainErrorKind.KIND, "only a link that adds or rotates in a device carries an attestation")
            }
            link
        } catch (e: JsonShapeException) {
            refuse(ChainErrorKind.MALFORMED, e.message ?: "a link isn't shaped as the format says")
        }
    }
}

/** A device on a chain, with how it got there. */
data class LiveDevice(
    val device: ChainDevice,
    /** The link that added it (or rotated it in). */
    val seq: Long,
    /** The key that signed that link: a device on the chain, or a root admin. */
    val addedBy: String,
    /**
     * Added by a root admin after the chain's first link, or by a device that was: the app warns about it on the
     * person's own devices and says so to everyone else.
     */
    val byAdmin: Boolean,
) {
    fun toJson(): JsonElement =
        jsonObjectOf(*(device.fields() + listOf("seq" to JsonPrimitive(seq), "addedBy" to addedBy.json, "byAdmin" to JsonPrimitive(byAdmin))).toTypedArray())
}

/** A node on a chain, with how it got there; `byAdmin` as for [LiveDevice]: the app warns before sealing to it. */
data class LiveNode(val node: ChainNode, val seq: Long, val addedBy: String, val byAdmin: Boolean) {
    fun toJson(): JsonElement =
        jsonObjectOf(*(node.fields() + listOf("seq" to JsonPrimitive(seq), "addedBy" to addedBy.json, "byAdmin" to JsonPrimitive(byAdmin))).toTypedArray())
}

/** Where a chain's links leave it. */
data class ChainState(
    val chain: String,
    val plane: String,
    val root: String,
    val owner: ChainOwner,
    val seq: Long,
    /** The latest link's hash. */
    val hash: String,
    val at: Long,
    val devices: List<LiveDevice>,
    val nodes: List<LiveNode>,
    /** Every key that has left the chain (revoked, rotated away, dropped): none comes back. */
    val gone: List<String>,
    /** The highest root version an admin's link named: later admin links can't name an older one. */
    val adminRootVersion: Long,
) {
    fun device(kid: String): LiveDevice? = devices.firstOrNull { it.device.key.kid == kid }

    fun node(kid: String): LiveNode? = nodes.firstOrNull { it.node.sign.kid == kid }

    /**
     * The key that may sign in as `kid`, and its device: a live phone, Mac or command line's signing key, or a phone or
     * Mac's login key. Never a browser's or a node's.
     */
    fun loginKey(kid: String): Pair<PlaneRootAdmin, LiveDevice>? = devices.filter { it.device.kind.signsLinks }.firstNotNullOfOrNull { d ->
        when {
            d.device.key.kid == kid -> d.device.key to d
            d.device.login?.kid == kid -> d.device.login to d
            else -> null
        }
    }

    /** The chain's pin, to keep and check the next answer against. */
    val pin: ChainPin get() = ChainPin(chain, seq, hash)

    internal fun inUse(kid: String): Boolean =
        devices.any { it.device.key.kid == kid || it.device.login?.kid == kid } || nodes.any { it.node.sign.kid == kid } || kid in gone

    fun toJson(): JsonElement = jsonObjectOf(
        "chain" to chain.json, "plane" to plane.json, "root" to root.json, "owner" to owner.toJson(), "seq" to JsonPrimitive(seq),
        "hash" to hash.json, "at" to JsonPrimitive(at), "devices" to JsonArray(devices.map { it.toJson() }),
        "nodes" to JsonArray(nodes.map { it.toJson() }), "gone" to JsonArray(gone.map(::JsonPrimitive)),
        "adminRootVersion" to JsonPrimitive(adminRootVersion),
    )
}

/** What a verifier keeps of a chain it has seen: its ID, the latest link and that link's hash. */
data class ChainPin(val chain: String, val seq: Long, val hash: String)

object DeviceChain {
    const val HEADER = "fleetlayer device chain v1\n"
    const val LOGIN_HEADER = "fleetlayer device login v1\n"
    const val DOMAIN_HASH = "fleetlayer-device-chain-hash/1"
    const val DOMAIN_ID = "fleetlayer-device-chain-id/1"
    const val MAX_DEVICES = 32
    const val MAX_NODES = 256
    const val MAX_LINKS = 4096

    /** A device's label or a node's name, in UTF-8 bytes. */
    const val MAX_LABEL = 64

    /**
     * The code points a label may not hold, as sorted, inclusive ranges, copied as they are from `chain::HIDDEN`
     * (frozen at Unicode 15.1, so the phone refuses the same ones whatever Unicode tables it has): controls and format
     * characters, the line and paragraph separators, and characters that show as nothing.
     */
    val HIDDEN: List<Pair<Int, Int>> = listOf(
        0x0000 to 0x001F, 0x007F to 0x009F, 0x00AD to 0x00AD, 0x034F to 0x034F, 0x0600 to 0x0605, 0x061C to 0x061C,
        0x06DD to 0x06DD, 0x070F to 0x070F, 0x0890 to 0x0891, 0x08E2 to 0x08E2, 0x115F to 0x1160, 0x17B4 to 0x17B5,
        0x180B to 0x180F, 0x200B to 0x200F, 0x2028 to 0x202E, 0x2060 to 0x2064, 0x2066 to 0x206F, 0x2800 to 0x2800,
        0x3164 to 0x3164, 0xFE00 to 0xFE0F, 0xFEFF to 0xFEFF, 0xFFA0 to 0xFFA0, 0xFFF9 to 0xFFFB, 0x110BD to 0x110BD,
        0x110CD to 0x110CD, 0x13430 to 0x1343F, 0x1BCA0 to 0x1BCA3, 0x1D173 to 0x1D17A, 0xE0001 to 0xE0001,
        0xE0020 to 0xE007F, 0xE0100 to 0xE01EF,
    )

    /** Unicode's White_Space, which Rust's `str::trim` takes off: a label may not start or end with one. */
    private val WHITE_SPACE: List<Pair<Int, Int>> = listOf(
        0x0009 to 0x000D, 0x0020 to 0x0020, 0x0085 to 0x0085, 0x00A0 to 0x00A0, 0x1680 to 0x1680, 0x2000 to 0x200A,
        0x2028 to 0x2029, 0x202F to 0x202F, 0x205F to 0x205F, 0x3000 to 0x3000,
    )

    /** Whether `s` shows as what it says: none of the [HIDDEN] code points. */
    fun shownSafely(s: String): Boolean = codePoints(s).none { c -> HIDDEN.any { (lo, hi) -> c in lo..hi } }

    /** Whether a device's label (or the label it signs in with) is one a chain takes. */
    fun labelOk(s: String): Boolean {
        val points = codePoints(s)
        fun white(c: Int) = WHITE_SPACE.any { (lo, hi) -> c in lo..hi }
        return points.isNotEmpty() && s.encodeToByteArray().size <= MAX_LABEL && shownSafely(s) && !white(points.first()) && !white(points.last())
    }

    /** A link's hash, hex: SHA-256 of the domain, a zero byte and the signed bytes. */
    fun hash(bytes: ByteArray): String = PlaneRoot.hex(sha256(DOMAIN_HASH.encodeToByteArray() + byteArrayOf(0) + bytes))

    /** A chain's ID from its first link's signed bytes: `fc_` and 26 base32 characters. */
    fun chainId(first: ByteArray): String = "fc_" + PlaneRoot.base32(sha256(DOMAIN_ID.encodeToByteArray() + byteArrayOf(0) + first)).take(26)

    /** The root's states, one per version from version 1: what an admin's link is checked against. */
    fun rootStates(versions: List<PlaneRootVersion>, pinned: String?, now: Long, crypto: PlaneRootCrypto): List<PlaneRootState> {
        val out = mutableListOf<PlaneRootState>()
        for (v in versions) out += PlaneRoot.check(out.lastOrNull(), v, now, crypto)
        val last = out.lastOrNull() ?: throw PlaneRootProblem("there's no root yet")
        if (pinned != null && pinned != last.root) throw PlaneRootProblem("this root is ${last.root}, and $pinned is pinned")
        return out
    }

    /**
     * Checks the next link against where the chain stands (null for the first link) and the plane root's history, and
     * returns where it leaves the chain.
     */
    fun check(before: ChainState?, l: ChainLink, roots: List<PlaneRootState>, now: Long, crypto: PlaneRootCrypto): ChainState {
        val d = l.link
        d.wellFormed(crypto)
        val latest = roots.lastOrNull() ?: refuse(ChainErrorKind.NOT_NEXT, "the plane has no root yet")
        if (d.plane != latest.plane || d.root != latest.root) refuse(ChainErrorKind.NOT_NEXT, "the link is for another plane or plane root")
        if (d.at > now + PlaneRoot.SKEW_SECS) refuse(ChainErrorKind.FUTURE, "link ${d.seq} is dated in the future")
        val bytes = d.bytes
        val sig = unb64(l.sig)

        var s = if (before == null) {
            if (d.seq != 1L || d.chain != null || d.prev != null) {
                refuse(ChainErrorKind.NOT_NEXT, "a chain starts at link 1, with no chain ID or link before")
            }
            if (d.by !is ChainBy.Admin) refuse(ChainErrorKind.SIGNER, "a chain's first link is signed by an admin of the plane root")
            val starts = (d.owner is ChainOwner.Person && d.op is ChainOp.Add && d.op.device.kind.signsLinks) ||
                (d.owner == ChainOwner.Plane && d.op is ChainOp.Node)
            if (!starts) refuse(ChainErrorKind.KIND, "a person's chain starts by adding a phone, Mac or command line; the plane's with a node")
            ChainState(chainId(bytes), d.plane, d.root, d.owner, 0, "", d.at, emptyList(), emptyList(), emptyList(), 0)
        } else {
            if (d.chain != before.chain || d.seq != before.seq + 1 || d.prev != before.hash || d.owner != before.owner ||
                d.plane != before.plane || d.root != before.root
            ) {
                refuse(ChainErrorKind.NOT_NEXT, "link ${d.seq} doesn't follow link ${before.seq} of ${before.chain}")
            }
            if (d.at < before.at) refuse(ChainErrorKind.NOT_NEXT, "link ${d.seq} is dated before the link it follows")
            if (d.seq > MAX_LINKS) refuse(ChainErrorKind.LIMIT, "a chain has at most $MAX_LINKS links")
            before
        }

        // The signer.
        val by = d.by
        val signerKey: PlaneRootAdmin? = when (by) {
            is ChainBy.Device -> {
                if (s.owner == ChainOwner.Plane) refuse(ChainErrorKind.SIGNER, "only the plane root's admins sign the plane's chain")
                val dev = s.device(by.kid) ?: refuse(ChainErrorKind.SIGNER, "link ${d.seq} is signed by ${by.kid}, which isn't a device on this chain")
                if (!dev.device.kind.signsLinks) refuse(ChainErrorKind.SIGNER, "a ${dev.device.kind.wire} can't sign a chain's links")
                verify(dev.device.key, bytes, sig, ChainErrorKind.SIGNATURE, crypto)
                null
            }
            is ChainBy.Admin -> {
                if (by.rootVersion < s.adminRootVersion) {
                    refuse(ChainErrorKind.SIGNER, "link ${d.seq} names root version ${by.rootVersion}, older than one this chain named")
                }
                val version = roots.getOrNull((by.rootVersion - 1).coerceAtMost(Int.MAX_VALUE.toLong()).toInt())
                    ?: refuse(ChainErrorKind.SIGNER, "the plane root has no version ${by.rootVersion}")
                val admin = version.admins.firstOrNull { it.kid == by.kid }
                    ?: refuse(ChainErrorKind.SIGNER, "${by.kid} wasn't an admin in version ${by.rootVersion} of the plane root")
                verify(admin, bytes, sig, ChainErrorKind.SIGNATURE, crypto)
                // Signed while this version was the latest: a later version existing by the link's time means the signer
                // could have been removed by then, so the link is refused whether or not it was.
                val next = roots.getOrNull(by.rootVersion.coerceAtMost(Int.MAX_VALUE.toLong()).toInt())
                if (next != null && next.at <= d.at) {
                    refuse(ChainErrorKind.SIGNER, "link ${d.seq} names root version ${by.rootVersion}, which version ${next.version} had replaced by then")
                }
                s = s.copy(adminRootVersion = by.rootVersion)
                admin
            }
        }
        val byAdmin = by is ChainBy.Admin
        // Whether what this link adds carries the admin mark: an admin's link after the first, or a device that has it.
        val marked = when (by) {
            is ChainBy.Admin -> d.seq > 1 && s.owner != ChainOwner.Plane
            is ChainBy.Device -> s.device(by.kid)?.byAdmin == true
        }

        // The new key's proof: its own signature, unless it's the signer's own key (a root admin adding itself).
        val new = d.op.newKey
        if (new != null) {
            val own = byAdmin && new.kid == by.kid && signerKey == new
            val proof = l.proof
            when {
                proof == null && own -> {}
                proof != null && own -> refuse(ChainErrorKind.PROOF, "a key signing its own link carries no separate proof")
                proof == null -> refuse(ChainErrorKind.PROOF, "a link that brings in a key carries that key's own signature")
                else -> verify(new, bytes, unb64(proof), ChainErrorKind.PROOF, crypto)
            }
        } else if (l.proof != null) {
            refuse(ChainErrorKind.PROOF, "only a link that brings in a key carries a proof")
        }
        // A new login key's proof: never skipped, since a login key never signs links itself.
        val keptLogin = (d.op as? ChainOp.Rotate)?.let { s.device(it.old)?.device?.login?.kid }
        val newLogin = d.op.loginKey?.takeIf { it.kid != keptLogin }
        val loginProof = l.loginProof
        when {
            newLogin != null && loginProof != null -> verify(newLogin, bytes, unb64(loginProof), ChainErrorKind.PROOF, crypto)
            newLogin != null -> refuse(ChainErrorKind.PROOF, "a link that brings in a login key carries its own signature")
            loginProof != null -> refuse(ChainErrorKind.PROOF, "only a link that brings in a login key carries a login proof")
        }

        // What it does.
        when (val op = d.op) {
            is ChainOp.Add -> {
                if (s.owner == ChainOwner.Plane) refuse(ChainErrorKind.KIND, "the plane's chain holds nodes only")
                for (k in listOfNotNull(op.device.key, op.device.login)) {
                    if (s.inUse(k.kid)) refuse(ChainErrorKind.DUPLICATE, "key ${k.kid} is or was on this chain already")
                }
                if (s.devices.size >= MAX_DEVICES) refuse(ChainErrorKind.LIMIT, "a chain has at most $MAX_DEVICES devices")
                s = s.copy(devices = s.devices + LiveDevice(op.device, d.seq, by.kid, marked))
            }
            is ChainOp.Revoke -> {
                val gone = s.device(op.kid) ?: refuse(ChainErrorKind.NOT_NEXT, "${op.kid} isn't a device on this chain")
                s = s.copy(devices = s.devices - gone, gone = s.gone + listOfNotNull(gone.device.key.kid, gone.device.login?.kid))
            }
            is ChainOp.Node -> {
                if (s.inUse(op.node.sign.kid)) refuse(ChainErrorKind.DUPLICATE, "key ${op.node.sign.kid} is or was on this chain already")
                if (s.nodes.any { it.node.name == op.node.name }) refuse(ChainErrorKind.DUPLICATE, "this chain has a node named ${op.node.name} already")
                if (s.nodes.size >= MAX_NODES) refuse(ChainErrorKind.LIMIT, "a chain has at most $MAX_NODES nodes")
                s = s.copy(nodes = s.nodes + LiveNode(op.node, d.seq, by.kid, marked))
            }
            is ChainOp.DropNode -> {
                val gone = s.node(op.kid) ?: refuse(ChainErrorKind.NOT_NEXT, "${op.kid} isn't a node on this chain")
                s = s.copy(nodes = s.nodes - gone, gone = s.gone + gone.node.sign.kid)
            }
            is ChainOp.Rotate -> {
                if (!(by is ChainBy.Device && by.kid == op.old)) refuse(ChainErrorKind.SIGNER, "a device rotates only its own key, signing with it")
                val i = s.devices.indexOfFirst { it.device.key.kid == op.old }
                val was = s.devices[i]
                if (was.device.kind != op.device.kind) refuse(ChainErrorKind.KIND, "a rotated key keeps its device's kind")
                // The old signing key is gone before the new keys are checked, so it can't come back as either; a login
                // key kept as it was stays, one dropped or replaced is gone too.
                val keepsLogin = was.device.login != null && was.device.login == op.device.login
                val gone = s.gone + was.device.key.kid + listOfNotNull(was.device.login?.kid.takeIf { !keepsLogin })
                s = s.copy(devices = s.devices.filterIndexed { j, _ -> j != i }, gone = gone)
                for (k in listOfNotNull(op.device.key, op.device.login.takeIf { !keepsLogin })) {
                    if (s.inUse(k.kid)) refuse(ChainErrorKind.DUPLICATE, "key ${k.kid} is or was on this chain already")
                }
                val devices = s.devices.toMutableList().apply { add(i, LiveDevice(op.device, d.seq, by.kid, was.byAdmin || marked)) }
                s = s.copy(devices = devices)
            }
        }
        return s.copy(seq = d.seq, hash = hash(bytes), at = d.at)
    }

    /** Checks a whole chain from its first link. With `pinned`, it must be that chain. */
    fun replay(links: List<ChainLink>, roots: List<PlaneRootState>, pinned: String?, now: Long, crypto: PlaneRootCrypto): ChainState {
        if (links.size > MAX_LINKS) refuse(ChainErrorKind.LIMIT, "a chain has at most $MAX_LINKS links")
        var state: ChainState? = null
        for (l in links) state = check(state, l, roots, now, crypto)
        val s = state ?: refuse(ChainErrorKind.MALFORMED, "a chain has no links")
        if (pinned != null && pinned != s.chain) refuse(ChainErrorKind.PIN, "this is chain ${s.chain}, and $pinned is pinned")
        return s
    }

    /** [replay], for one owner's chain: anyone else's is refused, so a plane can't answer for one person with another's. */
    fun replayFor(links: List<ChainLink>, roots: List<PlaneRootState>, owner: ChainOwner, pinned: String?, now: Long, crypto: PlaneRootCrypto): ChainState {
        val s = replay(links, roots, pinned, now, crypto)
        if (s.owner != owner) refuse(ChainErrorKind.PIN, "this chain belongs to someone else than the one asked for")
        return s
    }

    /** Checks a replayed chain against a pin: the same chain, no fewer links, and the link seen before unchanged. */
    fun checkPin(pin: ChainPin, links: List<ChainLink>, s: ChainState) {
        if (links.size.toLong() != s.seq || links.lastOrNull()?.hash != s.hash) {
            refuse(ChainErrorKind.PIN, "the links and the state checked aren't the same chain: replay the links first")
        }
        if (pin.chain != s.chain) refuse(ChainErrorKind.PIN, "this is chain ${s.chain}, and ${pin.chain} is pinned")
        if (s.seq < pin.seq) refuse(ChainErrorKind.PIN, "chain ${pin.chain} has ${s.seq} links, and ${pin.seq} were seen: rolled back")
        val seen = if (pin.seq in 1..links.size.toLong()) links[(pin.seq - 1).toInt()] else null
        if (seen?.hash != pin.hash) refuse(ChainErrorKind.PIN, "link ${pin.seq} of chain ${pin.chain} isn't the one seen before: a fork")
    }

    /** What a device signs to sign in with a chain key: a challenge the plane gave it, for its key only. */
    fun loginBytes(plane: String, root: String, chain: String, kid: String, challenge: String, label: String): ByteArray = signedLines(
        LOGIN_HEADER,
        listOf("plane" to plane, "root" to root, "chain" to chain, "kid" to kid, "challenge" to challenge, "label" to label),
    )

    /** Checks a sign-in: `kid` may sign in on this chain and `sig` is its signature. Answers the device it signed in. */
    fun checkLogin(s: ChainState, kid: String, challenge: String, label: String, sig: ByteArray, crypto: PlaneRootCrypto): LiveDevice {
        if (!labelOk(label)) refuse(ChainErrorKind.MALFORMED, LABEL_RULE)
        if (challenge.length != 43 || PlaneRoot.unbase64url(challenge)?.size != 32) refuse(ChainErrorKind.MALFORMED, "a challenge is 32 bytes in base64url")
        val (key, dev) = s.loginKey(kid) ?: refuse(ChainErrorKind.SIGNER, "$kid can't sign in on this chain")
        verify(key, loginBytes(s.plane, s.root, s.chain, kid, challenge, label), sig, ChainErrorKind.SIGNATURE, crypto)
        return dev
    }

    internal fun signedLines(header: String, lines: List<Pair<String, String>>): ByteArray =
        (header + lines.joinToString("") { (name, value) -> "$name ${value.encodeToByteArray().size}:$value\n" }).encodeToByteArray()

    internal fun isId(s: String, prefix: String): Boolean =
        s.length == prefix.length + 26 && s.startsWith(prefix) && s.drop(prefix.length).all { it in 'a'..'z' || it in '2'..'7' }

    internal fun isPerson(s: String): Boolean =
        s.length in 3..66 && s.startsWith("p_") && s.drop(2).all { it in 'a'..'z' || it in '0'..'9' || it == '_' }

    internal fun kidOk(kid: String) {
        if (kid.length != 16 || !kid.all { it in 'a'..'z' || it in '2'..'7' }) refuse(ChainErrorKind.MALFORMED, "\"$kid\" isn't a key ID")
    }

    /** A key's own checks: written the one way, its ID its own (an Ed25519 key also not weak). */
    internal fun keyOk(a: PlaneRootAdmin, crypto: PlaneRootCrypto) {
        try {
            a.publicKey(crypto)
        } catch (e: PlaneRootProblem) {
            refuse(ChainErrorKind.MALFORMED, e.message ?: "a key isn't written as the format says")
        }
    }

    internal fun deviceOk(d: ChainDevice, crypto: PlaneRootCrypto) {
        keyOk(d.key, crypto)
        if (d.key.alg != d.kind.alg) refuse(ChainErrorKind.KIND, "a ${d.kind.wire} device signs with ${d.kind.alg.name}")
        if (!labelOk(d.label)) refuse(ChainErrorKind.MALFORMED, LABEL_RULE)
        val login = d.login ?: return
        if (!d.kind.hasLogin) refuse(ChainErrorKind.KIND, "a ${d.kind.wire} device has no separate login key")
        keyOk(login, crypto)
        if (login.alg != PlaneRootAlg.ES256) refuse(ChainErrorKind.KIND, "a login key is ES256")
        if (login.kid == d.key.kid) refuse(ChainErrorKind.DUPLICATE, "a login key is a key of its own, not the device's signing key")
    }

    internal fun nodeNameOk(s: String) {
        val ok = s.isNotEmpty() && s.length <= MAX_LABEL && s.all { it in 'a'..'z' || it in '0'..'9' || it in "-_." }
        if (!ok) refuse(ChainErrorKind.MALFORMED, "\"$s\" isn't a node name")
    }

    private const val LABEL_RULE = "a device's label is 1 to $MAX_LABEL bytes, with no control or invisible characters and no outer spaces"

    private fun unb64(s: String): ByteArray = PlaneRoot.unbase64url(s) ?: refuse(ChainErrorKind.MALFORMED, "a signature isn't base64url")

    private fun verify(key: PlaneRootAdmin, message: ByteArray, sig: ByteArray, kind: ChainErrorKind, crypto: PlaneRootCrypto) {
        try {
            key.verifies(crypto, message, sig)
        } catch (e: PlaneRootProblem) {
            refuse(kind, e.message ?: "a signature doesn't check out")
        }
    }

    /** A string's Unicode code points, a surrogate pair as one. */
    private fun codePoints(s: String): List<Int> {
        val out = ArrayList<Int>(s.length)
        var i = 0
        while (i < s.length) {
            val c = s[i]
            if (c.isHighSurrogate() && i + 1 < s.length && s[i + 1].isLowSurrogate()) {
                out += 0x10000 + ((c.code - 0xD800) shl 10) + (s[i + 1].code - 0xDC00)
                i += 2
            } else {
                out += c.code
                i += 1
            }
        }
        return out
    }
}

/**
 * An age recipient's own checks, as `age` parses one and writes it back: Bech32, lower case, the right human-readable
 * part and payload length (an X25519 key's 32 bytes; a post-quantum key's 1,216: ML-KEM-768's 1,184 and X25519's 32).
 */
object AgeRecipient {
    private const val CHARSET = "qpzry9x8gf2tvdw0s3jn54khce6mua7l"

    fun isX25519(s: String): Boolean = payload(s, "age")?.size == 32

    fun isPq(s: String): Boolean = payload(s, "age1pq")?.size == 1216

    /** The bytes a Bech32 string carries for `hrp`, or null when it isn't one, written the one way. */
    internal fun payload(s: String, hrp: String): ByteArray? {
        if (s != s.lowercase()) return null
        val sep = s.lastIndexOf('1')
        if (sep != hrp.length || !s.startsWith(hrp) || s.length < sep + 7) return null
        val values = s.substring(sep + 1).map { CHARSET.indexOf(it).takeIf { v -> v >= 0 } ?: return null }
        if (polymod(expand(hrp) + values) != 1) return null
        val data = values.dropLast(6)
        // Five-bit groups to bytes; the bits left over are padding, which must be fewer than eight and all zero.
        var acc = 0
        var bits = 0
        val out = ArrayList<Byte>(data.size * 5 / 8)
        for (v in data) {
            acc = (acc shl 5) or v
            bits += 5
            if (bits >= 8) {
                bits -= 8
                out += ((acc shr bits) and 0xff).toByte()
            }
            acc = acc and ((1 shl bits) - 1)
        }
        if (bits >= 5 || acc != 0) return null
        return out.toByteArray()
    }

    private fun expand(hrp: String): List<Int> = hrp.map { it.code shr 5 } + 0 + hrp.map { it.code and 31 }

    private fun polymod(values: List<Int>): Int {
        val gen = intArrayOf(0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3)
        var chk = 1
        for (v in values) {
            val top = chk ushr 25
            chk = ((chk and 0x1ffffff) shl 5) xor v
            for (i in 0 until 5) if ((top shr i) and 1 == 1) chk = chk xor gen[i]
        }
        return chk
    }
}
