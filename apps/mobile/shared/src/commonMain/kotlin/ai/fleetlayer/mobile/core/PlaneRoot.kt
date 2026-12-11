package ai.fleetlayer.mobile.core

import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

// A plane's root (docs/plane-root.md): its admins' device keys and its recovery key's hash, made and signed on a
// person's own device, never by the plane. The same format and rules as `fleetlayer_plane::root` in Rust
// (crates/fleetlayer-plane/src/root.rs), checked against its test vector (PlaneRootTests). The app checks every chain
// the plane serves from version 1 before acting on it, and keeps a pin (the root's ID, the latest version and its hash)
// that catches a plane swapping, rolling back or forking the root, as the command line's plane-roots.json does.

/** The cryptography a root needs that the core doesn't have: Ed25519 and P-256 verification, from the platform. */
interface PlaneRootCrypto {
    /** An Ed25519 key's 32-byte public half from its 32-byte seed. */
    fun ed25519Public(seed: ByteArray): ByteArray

    /** An Ed25519 signature (64 bytes) over `message` with the key from `seed`. */
    fun ed25519Sign(seed: ByteArray, message: ByteArray): ByteArray

    fun ed25519Verify(publicKey: ByteArray, message: ByteArray, signature: ByteArray): Boolean

    /**
     * Whether `publicKey` decodes to a point on Ed25519. CryptoKit can't tell, so on iOS it's only the length: a key
     * that isn't a point can't verify any signature, so all that lets through is a version listing an admin who can
     * never sign. The small-order keys every platform refuses are the core's ([PlaneRoot.ed25519SmallOrder]).
     */
    fun ed25519OnCurve(publicKey: ByteArray): Boolean

    /**
     * Whether `signature` (ASN.1 DER) is the P-256 key's ECDSA signature over `message`'s SHA-256. `publicKey` is an
     * uncompressed point (65 bytes from 0x04); a point that isn't on the curve is false, never an exception.
     */
    fun p256Verify(publicKey: ByteArray, message: ByteArray, signature: ByteArray): Boolean

    /** Whether `publicKey` is an uncompressed P-256 point on the curve. */
    fun p256OnCurve(publicKey: ByteArray): Boolean

    /** An X25519 key's 32-byte public half from its 32-byte secret (RFC 7748; the platform clamps it). */
    fun x25519Public(secret: ByteArray): ByteArray

    /**
     * The X25519 shared secret of `secret` and the other side's 32-byte public key, or null when the platform refuses
     * it. The core refuses an all-zero result itself ([Sas.agree]), whatever the platform does.
     */
    fun x25519Agree(secret: ByteArray, theirPublic: ByteArray): ByteArray?

    /** 32 random bytes from the platform's secure generator. */
    fun random32(): ByteArray
}

/** A root's version didn't check out, or a chain isn't the one this phone pinned: `message` says how. */
class PlaneRootProblem(message: String) : Exception(message)

private fun problem(why: String): Nothing = throw PlaneRootProblem(why)

enum class PlaneRootAlg {
    /** Ed25519: a 32-byte key (a command line device's). */
    EdDSA,

    /** ECDSA P-256 with SHA-256: a 65-byte uncompressed point, ASN.1 DER signatures (a phone's or Mac's). */
    ES256,
}

/** One admin: a device's public key. */
data class PlaneRootAdmin(val kid: String, val alg: PlaneRootAlg, val key: String) {
    /** The public key's bytes, checked for the algorithm and against the ID. */
    fun publicKey(crypto: PlaneRootCrypto): ByteArray {
        val bytes = PlaneRoot.unbase64url(key) ?: problem("admin $kid's key isn't base64url")
        when (alg) {
            PlaneRootAlg.EdDSA -> {
                if (bytes.size != 32) problem("an EdDSA key is 32 bytes")
                if (PlaneRoot.ed25519SmallOrder(bytes)) problem("admin $kid's key is a weak (small-order) Ed25519 key")
                if (!PlaneRoot.ed25519Canonical(bytes) || !crypto.ed25519OnCurve(bytes)) {
                    problem("admin $kid's key isn't an Ed25519 point")
                }
            }
            PlaneRootAlg.ES256 -> {
                if (bytes.size != 65 || bytes[0] != 4.toByte()) {
                    problem("an ES256 key is an uncompressed P-256 point: 65 bytes, starting 0x04")
                }
                if (!crypto.p256OnCurve(bytes)) problem("admin $kid's key isn't a point on P-256")
            }
        }
        if (PlaneRoot.kid(bytes) != kid) problem("admin $kid has another key's ID")
        return bytes
    }

    internal fun verifies(crypto: PlaneRootCrypto, message: ByteArray, signature: ByteArray) {
        val public = publicKey(crypto)
        val ok = when (alg) {
            PlaneRootAlg.EdDSA -> signature.size == 64 && crypto.ed25519Verify(public, message, signature)
            PlaneRootAlg.ES256 -> crypto.p256Verify(public, message, signature)
        }
        if (!ok) problem("admin $kid's signature doesn't check out")
    }

    fun toJson(): JsonElement = jsonObjectOf("kid" to kid.json, "alg" to alg.name.json, "key" to key.json)

    companion object {
        /** An admin from a public key, with its ID worked out. */
        fun of(alg: PlaneRootAlg, publicKey: ByteArray): PlaneRootAdmin =
            PlaneRootAdmin(PlaneRoot.kid(publicKey), alg, PlaneRoot.base64url(publicKey))

        fun fromJson(json: JsonElement): PlaneRootAdmin {
            val o = json.asObject().only("kid", "alg", "key")
            return PlaneRootAdmin(
                kid = o.required("kid") { it.asString() },
                alg = o.required("alg") { a -> PlaneRootAlg.entries.firstOrNull { it.name == a.asString() } ?: notShaped("an alg is EdDSA or ES256") },
                key = o.required("key") { it.asString() },
            )
        }
    }
}

/** Who signed a version. */
sealed class PlaneRootBy {
    /** An admin of the version before (for version 1, of the version itself), by key ID. */
    data class Admin(val kid: String) : PlaneRootBy()

    /** The recovery key the version before names, with its public half (Ed25519, base64url). */
    data class Recovery(val key: String) : PlaneRootBy()

    fun toJson(): JsonElement = when (this) {
        is Admin -> jsonObjectOf("kind" to "admin".json, "kid" to kid.json)
        is Recovery -> jsonObjectOf("kind" to "recovery".json, "key" to key.json)
    }

    companion object {
        fun fromJson(json: JsonElement): PlaneRootBy {
            val o = json.asObject()
            return when (val kind = o.required("kind") { it.asString() }) {
                "admin" -> Admin(o.only("kind", "kid").required("kid") { it.asString() })
                "recovery" -> Recovery(o.only("kind", "key").required("key") { it.asString() })
                else -> notShaped("signed by $kind")
            }
        }
    }
}

/** A version before it's signed. */
data class PlaneRootDraft(
    /** The plane's ID (`fp_…`, or `fk_…` for a plane its owner's app set up), from its card. */
    val plane: String,
    val version: Long,
    /** The version before's hash (hex), null for version 1. */
    val prev: String?,
    /** When it was made, in seconds. */
    val at: Long,
    /** The recovery key's SHA-256, hex. */
    val recovery: String,
    val admins: List<PlaneRootAdmin>,
    val by: PlaneRootBy,
) {
    /** The bytes that are signed: a header, then one `name length:value` line per field (length in UTF-8 bytes). */
    val bytes: ByteArray
        get() {
            val lines = mutableListOf(
                "plane" to plane, "version" to version.toString(), "prev" to (prev ?: "-"), "at" to at.toString(),
                "recovery" to recovery, "admins" to admins.size.toString(),
            )
            admins.forEach { lines += "admin" to "${it.kid} ${it.alg.name} ${it.key}" }
            lines += "by" to when (by) {
                is PlaneRootBy.Admin -> "admin ${by.kid}"
                is PlaneRootBy.Recovery -> "recovery ${by.key}"
            }
            return (PlaneRoot.HEADER + lines.joinToString("") { (name, value) -> "$name ${value.encodeToByteArray().size}:$value\n" })
                .encodeToByteArray()
        }

    fun signed(signature: ByteArray): PlaneRootVersion = PlaneRootVersion(this, PlaneRoot.base64url(signature))

    /** The fields' own checks, before any signature: the plane's ID, the hashes, the admins. */
    internal fun wellFormed(crypto: PlaneRootCrypto) {
        if (!PlaneRoot.isPlaneId(plane)) problem("\"$plane\" isn't a plane ID")
        if (!PlaneRoot.isHash(recovery)) problem("the recovery key's hash is 64 hex digits")
        if (prev != null && !PlaneRoot.isHash(prev)) problem("the version before's hash is 64 hex digits")
        if (admins.isEmpty()) problem("a root needs at least one admin")
        if (admins.size > PlaneRoot.MAX_ADMINS) problem("a root has at most ${PlaneRoot.MAX_ADMINS} admins")
        val seen = mutableSetOf<String>()
        for (a in admins) {
            a.publicKey(crypto)
            if (!seen.add(a.kid)) problem("admin ${a.kid} is listed twice")
        }
    }
}

/** A signed version, as the plane stores and serves it: the draft's fields and `sig` in one object. */
data class PlaneRootVersion(val draft: PlaneRootDraft, val sig: String) {
    fun toJson(): JsonElement = jsonObjectOf(
        "plane" to draft.plane.json,
        "version" to JsonPrimitive(draft.version),
        "prev" to draft.prev?.json,
        "at" to JsonPrimitive(draft.at),
        "recovery" to draft.recovery.json,
        "admins" to JsonArray(draft.admins.map { it.toJson() }),
        "by" to draft.by.toJson(),
        "sig" to sig.json,
    )

    companion object {
        /** A version as served: every field the Rust side has, and none it doesn't (as `deny_unknown_fields`). */
        fun fromJson(json: JsonElement): PlaneRootVersion {
            val o = json.asObject().only("plane", "version", "prev", "at", "recovery", "admins", "by", "sig")
            return PlaneRootVersion(
                PlaneRootDraft(
                    plane = o.required("plane") { it.asString() },
                    version = o.required("version") { v -> v.asInteger().also { if (it < 0) notShaped("a version isn't negative") } },
                    prev = o.optional("prev") { it.asString() },
                    at = o.required("at") { it.asInteger() },
                    recovery = o.required("recovery") { it.asString() },
                    admins = o.required("admins") { a -> a.asList { PlaneRootAdmin.fromJson(it) } },
                    by = o.required("by") { PlaneRootBy.fromJson(it) },
                ),
                sig = o.required("sig") { it.asString() },
            )
        }
    }
}

/** Where a chain of versions leaves the root. */
data class PlaneRootState(
    val root: String,
    val plane: String,
    val version: Long,
    /** The latest version's hash. */
    val hash: String,
    val at: Long,
    val recovery: String,
    val admins: List<PlaneRootAdmin>,
    /** The latest version was signed by the recovery key. */
    val recovered: Boolean,
)

/** What this phone has seen of a plane's root: its ID, the latest version and that version's hash. */
data class PlaneRootPin(
    val root: String,
    val version: Long,
    val hash: String,
    /** This phone's admin key's ID on that root, when it is one. */
    val device: String? = null,
) {
    fun toJson(): JsonElement =
        jsonObjectOf("root" to root.json, "version" to JsonPrimitive(version), "hash" to hash.json, "device" to device?.json)

    companion object {
        fun of(state: PlaneRootState, device: String?) = PlaneRootPin(state.root, state.version, state.hash, device)

        fun fromJson(json: JsonElement): PlaneRootPin {
            val o = json.asObject()
            return PlaneRootPin(
                root = o.required("root") { it.asString() },
                version = o.required("version") { it.asUnsigned() },
                hash = o.required("hash") { it.asString() },
                device = o.optional("device") { it.asString() },
            )
        }
    }
}

object PlaneRoot {
    const val HEADER = "fleetlayer plane root v1\n"
    const val HASH_DOMAIN = "fleetlayer-plane-root-hash/1"
    const val ID_DOMAIN = "fleetlayer-plane-root-id/1"
    const val KIT_DOMAIN = "fleetlayer-recovery-kit/1"
    const val PLANE_ID_DOMAIN = "fleetlayer-plane-id/1"
    /** The ID's domain on a plane whose recovery key came from its owner's kit (`fleetlayer_plane::DOMAIN_ID_KIT`). */
    const val PLANE_ID_DOMAIN_KIT = "fleetlayer-plane-id-kit/1"
    /** A card's `recovery` on such a plane (`fleetlayer_plane::RECOVERY_KIT`). */
    const val RECOVERY_KIT = "kit"
    const val KIT_PREFIX = "FLR1"
    const val SIGNER_RECOVERY_INFO = "fleetlayer-plane-signer-recovery/1"
    const val MAX_ADMINS = 16

    /** How far into the future a version's time may be, for clocks that disagree (`fleetlayer_plane::SKEW_SECS`). */
    const val SKEW_SECS = 300L

    /** The first version of a root: this device as its only admin, and the recovery key's hash. */
    fun first(plane: String, device: PlaneRootAdmin, recoveryPublic: ByteArray, at: Long) = PlaneRootDraft(
        plane = plane, version = 1, prev = null, at = at, recovery = hex(sha256(recoveryPublic)), admins = listOf(device),
        by = PlaneRootBy.Admin(device.kid),
    )

    /** The next version after `state`, signed by the recovery key: new admins and a new recovery key. */
    fun nextByRecovery(state: PlaneRootState, recoveryPublic: ByteArray, admins: List<PlaneRootAdmin>, newRecoveryPublic: ByteArray, at: Long) =
        PlaneRootDraft(
            plane = state.plane, version = state.version + 1, prev = state.hash, at = at,
            recovery = hex(sha256(newRecoveryPublic)), admins = admins, by = PlaneRootBy.Recovery(base64url(recoveryPublic)),
        )

    /** Checks the next version against where the chain stands (null for version 1), and returns where it leaves it. */
    fun check(before: PlaneRootState?, v: PlaneRootVersion, now: Long, crypto: PlaneRootCrypto): PlaneRootState {
        val d = v.draft
        d.wellFormed(crypto)
        if (d.at > now + SKEW_SECS) problem("version ${d.version} is dated in the future")
        val bytes = d.bytes
        val sig = unbase64url(v.sig) ?: problem("version ${d.version}'s signature isn't base64url")
        if (before == null) {
            if (d.version != 1L || d.prev != null) problem("a root starts at version 1, with no version before")
            val by = d.by as? PlaneRootBy.Admin ?: problem("version 1 is signed by its first device, not a recovery key")
            val admin = d.admins.firstOrNull { it.kid == by.kid } ?: problem("version 1 is signed by a key it doesn't list")
            admin.verifies(crypto, bytes, sig)
        } else {
            if (d.plane != before.plane) problem("version ${d.version} is for plane ${d.plane}, and this root is ${before.plane}'s")
            if (d.version != before.version + 1) problem("version ${d.version} doesn't follow version ${before.version}")
            if (d.prev != before.hash) problem("version ${d.version} names another version before it")
            if (d.at < before.at) problem("version ${d.version} is dated before the version it follows")
            when (val by = d.by) {
                is PlaneRootBy.Admin -> {
                    val admin = before.admins.firstOrNull { it.kid == by.kid }
                        ?: problem("version ${d.version} is signed by ${by.kid}, who isn't an admin")
                    admin.verifies(crypto, bytes, sig)
                    if (d.recovery != before.recovery) problem("only the recovery key can change the recovery key")
                }
                is PlaneRootBy.Recovery -> {
                    val public = unbase64url(by.key)?.takeIf { it.size == 32 } ?: problem("a recovery key is 32 bytes of base64url")
                    if (hex(sha256(public)) != before.recovery) {
                        problem("version ${d.version} is signed by a recovery key this root doesn't have")
                    }
                    if (sig.size != 64 || !crypto.ed25519Verify(public, bytes, sig)) {
                        problem("the recovery key's signature doesn't check out")
                    }
                    if (d.recovery == before.recovery) problem("a recovery replaces the recovery key: a kit that has been used is spent")
                }
            }
        }
        return PlaneRootState(
            root = before?.root ?: rootId(bytes), plane = d.plane, version = d.version, hash = hash(bytes), at = d.at,
            recovery = d.recovery, admins = d.admins, recovered = d.by is PlaneRootBy.Recovery,
        )
    }

    /** Checks a whole chain from version 1. With `pinned`, the chain must start from that root. */
    fun replay(versions: List<PlaneRootVersion>, pinned: String?, now: Long, crypto: PlaneRootCrypto): PlaneRootState {
        var state: PlaneRootState? = null
        for (v in versions) state = check(state, v, now, crypto)
        val s = state ?: problem("there's no root yet")
        if (pinned != null && pinned != s.root) problem("this chain starts from root ${s.root}, and $pinned is pinned")
        return s
    }

    /**
     * Whether a checked chain is the one this phone pinned: the same root, no fewer versions, and the version it saw
     * unchanged. Each failure means the control plane is showing something other than what the plane's devices signed.
     */
    fun checkPin(pin: PlaneRootPin?, versions: List<PlaneRootVersion>, state: PlaneRootState) {
        pin ?: return
        if (pin.root != state.root) {
            problem(
                "This plane now serves root ${state.root}, and this phone pinned ${pin.root}: the control plane may have " +
                    "been taken over. Don't act on it; check with your plane's other admins.",
            )
        }
        if (state.version < pin.version) {
            problem("This plane serves version ${state.version} of its root, and this phone has seen version ${pin.version}: a rolled-back chain.")
        }
        val seen = versions.getOrNull((pin.version - 1).toInt())
        if (seen == null || hash(seen.draft.bytes) != pin.hash) {
            problem(
                "This plane's version ${pin.version} of its root isn't the one this phone saw: a forked chain, which a " +
                    "removed admin key could sign. Don't act on it; check with your plane's other admins.",
            )
        }
    }

    /** A version's hash, hex: what the next version names as `prev`. */
    fun hash(bytes: ByteArray): String = hex(sha256(HASH_DOMAIN.encodeToByteArray() + byteArrayOf(0) + bytes))

    /** The root's ID from version 1's bytes: `fr_` and 26 base32 characters. */
    fun rootId(first: ByteArray): String = "fr_" + base32(sha256(ID_DOMAIN.encodeToByteArray() + byteArrayOf(0) + first)).take(26)

    /** A key's ID: the first 16 base32 characters of its SHA-256. */
    fun kid(publicKey: ByteArray): String = base32(sha256(publicKey)).take(16)

    /**
     * Whether a 32-byte Ed25519 key is one of the eight points of small order (the identity, the point of order 2,
     * those of order 4 and 8), in any encoding that decodes to one: either sign bit, and y written as p or p + 1 for 0
     * and 1. A signature from such a key proves nothing, so Rust refuses them (`VerifyingKey::is_weak`); the list is
     * the same as libsodium's, and `fleetlayer_plane`'s tests check each is weak there.
     */
    fun ed25519SmallOrder(key: ByteArray): Boolean {
        if (key.size != 32) return false
        val masked = key.copyOf().also { it[31] = (it[31].toInt() and 0x7f).toByte() }
        return ED25519_SMALL_ORDER.any { it.contentEquals(masked) }
    }

    /**
     * Whether a 32-byte Ed25519 key writes its y below p = 2^255 - 19, the one way to write each point. Rust
     * (`fleetlayer_plane::public_from_b64`) and Bouncy Castle refuse the other ways; this makes iOS refuse them too.
     */
    fun ed25519Canonical(key: ByteArray): Boolean {
        if (key.size != 32) return false
        if (key[31].toInt() and 0x7f != 0x7f) return true
        for (i in 30 downTo 1) if (key[i] != 0xff.toByte()) return true
        return (key[0].toInt() and 0xff) < 0xed
    }

    private val ED25519_SMALL_ORDER: List<ByteArray> = listOf(
        "0000000000000000000000000000000000000000000000000000000000000000", // order 4 (x = ±√-1, y = 0)
        "0100000000000000000000000000000000000000000000000000000000000000", // the identity
        "26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc05", // order 8
        "c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac037a", // order 8
        "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f", // order 2 (y = p - 1)
        "edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f", // y = p, that is 0
        "eeffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f", // y = p + 1, that is 1
    ).map { hex -> ByteArray(32) { i -> hex.substring(i * 2, i * 2 + 2).toInt(16).toByte() } }

    /** A recovery key's seed as people write it down: `FLR1-`, then the seed and a two-byte check in base32, in fives. */
    fun recoveryCode(seed: ByteArray): String =
        (listOf(KIT_PREFIX) + base32(seed + check(seed)).uppercase().chunked(5)).joinToString("-")

    /** A recovery key's seed from its code, as typed or pasted: case, spaces and dashes don't matter; the check must hold. */
    fun parseRecoveryCode(code: String): ByteArray {
        val squashed = code.filter { !it.isWhitespace() && it != '-' }.lowercase()
        if (!squashed.startsWith(KIT_PREFIX.lowercase())) problem("A recovery code starts with $KIT_PREFIX-.")
        val bytes = unbase32(squashed.drop(KIT_PREFIX.length)) ?: problem("A recovery code is letters A to Z and digits 2 to 7.")
        if (bytes.size != 34) problem("That recovery code is too short or too long: check it was copied whole.")
        val seed = bytes.copyOfRange(0, 32)
        if (!check(seed).contentEquals(bytes.copyOfRange(32, 34))) {
            problem("That recovery code doesn't check out: a character is wrong or missing.")
        }
        return seed
    }

    /**
     * The recovery kit as a page to print or save: the code, what it's for, and what it can't do. Each paragraph is one
     * line, so it wraps to whatever shows it (the phone's sheet, a password manager's note).
     */
    fun kitText(plane: String, root: String, address: String, seed: ByteArray, made: String): String =
        """
        |Fleetlayer recovery kit
        |
        |Control plane: $plane
        |Address:       $address
        |Fleet key:     $root
        |Made:          $made
        |
        |Recovery code: ${recoveryCode(seed)}
        |
        |Lost every admin device, or one was stolen? This code makes a new admin device and replaces all the old ones.
        |
        |On your phone: in the Fleetlayer app, open Settings, then Recovery kit.
        |On a computer, run:
        |
        |fleetlayer recover --url $address --kit-out new-recovery-kit.txt
        |
        |Either way you get a new recovery kit (on a computer, in new-recovery-kit.txt), and this one stops working.
        |
        |Keep it where only you can reach it: printed, or in your own password manager. Not anywhere an agent can read. Nobody can recover the fleet without it or one of its admin devices, not even whoever runs its control plane.
        |
        """.trimMargin()

    /**
     * The plane's ID from its card (`/.well-known/fleetlayer-plane`), once it's checked to come from the card's genesis
     * key and recovery hash (`fleetlayer_plane::plane_id_from_hash`). The card's signature and key history aren't
     * checked here: the person compares the ID with the one their plane's page shows.
     */
    fun planeIdFromCard(answer: JsonElement): String = cardOf(answer).id

    /**
     * A plane's card as the app reads it: the plane's ID, checked as [planeIdFromCard] says, the recovery key's hash,
     * and whether that key came from its owner's recovery kit (`"recovery": "kit"`, bound into the ID: sc-10929).
     */
    class Card(val id: String, val recoveryHash: ByteArray, val kit: Boolean = false)

    fun cardOf(answer: JsonElement): Card {
        val card = (answer.asObject()["card"] ?: problem("no card")).asObject()
        val payload = (card["payload"] ?: problem("a card without its payload")).asObject()
        fun field(name: String) = (payload[name] as? JsonPrimitive)?.takeIf { it.isString }?.content ?: problem("a card without $name")
        if ((payload["v"] as? JsonPrimitive)?.takeIf { !it.isString }?.content != "1") problem("a card of another version")
        val id = field("id")
        val genesis = unbase64url(field("genesis"))?.takeIf { it.size == 32 } ?: problem("a card's genesis key is 32 bytes")
        val recoveryHash = unbase64url(field("recovery_hash"))?.takeIf { it.size == 32 } ?: problem("a card's recovery hash is 32 bytes")
        // A null `recovery` is no field at all, as serde reads it.
        val recovery = payload["recovery"]?.takeUnless { it is JsonNull }
        val kit = recovery != null
        if (kit && (recovery as? JsonPrimitive)?.takeIf { it.isString }?.content != RECOVERY_KIT) {
            problem("a card whose recovery the app doesn't know: update the app")
        }
        if (planeId(genesis, recoveryHash, kit) != id) problem("the card's ID doesn't come from its keys")
        return Card(id, recoveryHash, kit)
    }

    /** A plane's ID from its genesis key and the recovery key's hash. */
    fun planeId(genesis: ByteArray, recoveryHash: ByteArray, kit: Boolean = false): String =
        (if (kit) "fk_" else "fp_") +
            base32(sha256((if (kit) PLANE_ID_DOMAIN_KIT else PLANE_ID_DOMAIN).encodeToByteArray() + genesis + recoveryHash)).take(26)

    /** A recovery key's hash as a root holds it. */
    fun recoveryHash(recoveryPublic: ByteArray): String = hex(sha256(recoveryPublic))

    /**
     * The plane signer's recovery key (its 32-byte Ed25519 seed) from the root's recovery kit seed, for a plane set up
     * by its owner's app (docs/plane-identity.md): HKDF-SHA256 (RFC 5869) with no salt, info [SIGNER_RECOVERY_INFO],
     * 32 bytes. So the one kit recovers both, and the plane's host never holds either.
     */
    fun signerRecoverySeed(kitSeed: ByteArray): ByteArray {
        require(kitSeed.size == 32) { "a kit's seed is 32 bytes" }
        val prk = hmacSha256(ByteArray(32), kitSeed)
        return hmacSha256(prk, SIGNER_RECOVERY_INFO.encodeToByteArray() + byteArrayOf(1))
    }

    /** The header a root's version 1 carries on a plane set up by its owner's app ([kitProof]). */
    const val KIT_PROOF_HEADER = "fleetlayer-kit-proof"

    /**
     * Proof that whoever sends version 1 of a plane set up through `v1/plane/init` holds its kit (`fleetlayer_plane::kit`):
     * the kit's root recovery key and the plane signer's recovery key derived from it ([signerRecoverySeed]) each sign
     * the plane, version 1's hash and both keys, so a setup code alone can't make the root. Sent as
     * [KIT_PROOF_HEADER]: base64url of the JSON `{root_recovery, plane_recovery, root_sig, plane_sig}`.
     */
    fun kitProof(plane: String, version1: PlaneRootDraft, kitSeed: ByteArray, crypto: PlaneRootCrypto): String {
        val rootRecovery = base64url(crypto.ed25519Public(kitSeed))
        val signerSeed = signerRecoverySeed(kitSeed)
        val planeRecovery = base64url(crypto.ed25519Public(signerSeed))
        val signed = kitProofBytes(plane, hash(version1.bytes), rootRecovery, planeRecovery)
        val proof = jsonObjectOf(
            "root_recovery" to rootRecovery.json,
            "plane_recovery" to planeRecovery.json,
            "root_sig" to base64url(crypto.ed25519Sign(kitSeed, signed)).json,
            "plane_sig" to base64url(crypto.ed25519Sign(signerSeed, signed)).json,
        )
        return base64url(proof.toString().encodeToByteArray())
    }

    private const val KIT_PROOF_SIGNED = "fleetlayer plane root kit v1\n"

    private val KIT_PROOF_FIELDS = setOf("root_recovery", "plane_recovery", "root_sig", "plane_sig")

    /** The bytes both recovery keys sign in a kit proof (`fleetlayer_plane::kit::bytes`). */
    internal fun kitProofBytes(plane: String, version1Hash: String, rootRecovery: String, planeRecovery: String): ByteArray {
        val lines = listOf("plane" to plane, "version" to version1Hash, "root_recovery" to rootRecovery, "plane_recovery" to planeRecovery)
        return (KIT_PROOF_SIGNED + lines.joinToString("") { (name, value) -> "$name ${value.encodeToByteArray().size}:$value\n" })
            .encodeToByteArray()
    }

    /**
     * Checks the root a plane serves against its card, as `fleetlayer_plane::kit::check_served` does (sc-10810,
     * sc-10930). A kit card (`"recovery": "kit"`, an `fk_` ID) is a plane its owner's app set up: its version 1 counts
     * only with the kit proof served beside the root (`kit_proof`), whose root recovery key is the one version 1 names
     * and whose plane recovery key is the one the card was made around, each signing the plane, version 1's hash and
     * both keys. Otherwise whoever hosts the plane could have made the root around a recovery key of its own. Any
     * other card is a plane set up by hand: there's nothing to check.
     */
    fun checkKitServed(card: Card, versions: List<PlaneRootVersion>, proof: JsonElement?, crypto: PlaneRootCrypto) {
        if (!card.kit) return
        val v1 = versions.firstOrNull()?.takeIf { it.draft.version == 1L } ?: problem("your fleet's keys have no first version")
        val p = proof?.takeIf { it !is JsonNull }
            ?: problem("this control plane was set up from your recovery kit, and it serves no kit proof for your fleet key: the key may not be yours")
        val o = p as? JsonObject ?: problem("your fleet key's kit proof doesn't check out: it isn't an object")
        o.keys.firstOrNull { it !in KIT_PROOF_FIELDS }?.let { problem("your fleet key's kit proof doesn't check out: it has a field it shouldn't ($it)") }
        fun field(name: String): String = (o[name] as? JsonPrimitive)?.takeIf { it.isString }?.content
            ?: problem("your fleet key's kit proof doesn't check out: it has no $name")
        val rootRecovery = field("root_recovery")
        val planeRecovery = field("plane_recovery")
        // As ed25519-dalek's verify_strict: no small-order or non-canonical key.
        fun key(b64: String, whose: String): ByteArray = unbase64url(b64)
            ?.takeIf { it.size == 32 && !ed25519SmallOrder(it) && ed25519Canonical(it) && crypto.ed25519OnCurve(it) }
            ?: problem("your fleet key's kit proof doesn't check out: the $whose recovery key isn't an Ed25519 key")
        val rr = key(rootRecovery, "fleet key's")
        val pr = key(planeRecovery, "control plane's")
        if (recoveryHash(rr) != v1.draft.recovery) {
            problem("your fleet key's kit proof doesn't check out: the fleet key's recovery key in the proof isn't the one its first version names")
        }
        if (!sha256(pr).contentEquals(card.recoveryHash)) {
            problem("your fleet key's kit proof doesn't check out: the control plane's recovery key in the proof isn't the one it was set up with")
        }
        val msg = kitProofBytes(v1.draft.plane, hash(v1.draft.bytes), rootRecovery, planeRecovery)
        for ((key, sig, whose) in listOf(Triple(rr, field("root_sig"), "root's"), Triple(pr, field("plane_sig"), "plane's"))) {
            val signature = unbase64url(sig)?.takeIf { it.size == 64 }
            if (signature == null || !crypto.ed25519Verify(key, msg, signature)) {
                problem("your fleet key's kit proof doesn't check out: the $whose recovery key's signature doesn't verify")
            }
        }
    }

    /** HMAC-SHA256 (RFC 2104). */
    internal fun hmacSha256(key: ByteArray, data: ByteArray): ByteArray {
        val k = (if (key.size > 64) sha256(key) else key).copyOf(64)
        val inner = ByteArray(64) { (k[it].toInt() xor 0x36).toByte() }
        val outer = ByteArray(64) { (k[it].toInt() xor 0x5c).toByte() }
        return sha256(outer + sha256(inner + data))
    }

    private fun check(seed: ByteArray): ByteArray = sha256(KIT_DOMAIN.encodeToByteArray() + byteArrayOf(0) + seed).copyOfRange(0, 2)

    internal fun isHash(s: String) = s.length == 64 && s.all { it in '0'..'9' || it in 'a'..'f' }

    /** A plane ID of either kind: `fp_` (set up by hand) or `fk_` (from its owner's kit), and 26 base32 letters. */
    internal fun isPlaneId(s: String) =
        s.length == 29 && (s.startsWith("fp_") || s.startsWith("fk_")) && s.drop(3).all { it in 'a'..'z' || it in '2'..'7' }

    fun hex(data: ByteArray): String = data.joinToString("") { (it.toInt() and 0xff).toString(16).padStart(2, '0') }

    /** RFC 4648 base32, lower case, no padding. */
    fun base32(data: ByteArray): String {
        val alphabet = "abcdefghijklmnopqrstuvwxyz234567"
        val out = StringBuilder()
        var buf = 0
        var bits = 0
        for (byte in data) {
            buf = (buf shl 8) or (byte.toInt() and 0xff)
            bits += 8
            while (bits >= 5) {
                out.append(alphabet[(buf shr (bits - 5)) and 31])
                bits -= 5
            }
            buf = buf and ((1 shl bits) - 1)
        }
        if (bits > 0) out.append(alphabet[(buf shl (5 - bits)) and 31])
        return out.toString()
    }

    /** Base32 back to bytes; null for any other character, or trailing bits that aren't zero. */
    fun unbase32(s: String): ByteArray? {
        val out = mutableListOf<Byte>()
        var buf = 0
        var bits = 0
        for (c in s) {
            val v = when (c) {
                in 'a'..'z' -> c - 'a'
                in '2'..'7' -> c - '2' + 26
                else -> return null
            }
            buf = (buf shl 5) or v
            bits += 5
            if (bits >= 8) {
                out += (buf shr (bits - 8)).toByte()
                bits -= 8
                buf = buf and ((1 shl bits) - 1)
            }
        }
        return if (buf == 0) out.toByteArray() else null
    }

    fun base64url(data: ByteArray): String = kotlin.io.encoding.Base64.UrlSafe.withPadding(kotlin.io.encoding.Base64.PaddingOption.ABSENT).encode(data)

    /** base64url without padding back to bytes; null when it isn't. */
    fun unbase64url(s: String): ByteArray? = try {
        if (s.any { it == '=' || it == '+' || it == '/' }) null
        else kotlin.io.encoding.Base64.UrlSafe.withPadding(kotlin.io.encoding.Base64.PaddingOption.ABSENT).decode(s)
    } catch (_: IllegalArgumentException) {
        null
    }
}

/** This object with no keys but `allowed`: a field the other side doesn't know is a reason to refuse, not to skip. */
internal fun JsonObject.only(vararg allowed: String): JsonObject {
    keys.firstOrNull { it !in allowed }?.let { notShaped("unexpected field \"$it\"") }
    return this
}

/** This platform's [PlaneRootCrypto]: BouncyCastle on Android and the JVM, CryptoKit (through the iOS host) on iOS; null where it has none. */
expect fun platformPlaneRootCrypto(): PlaneRootCrypto?
