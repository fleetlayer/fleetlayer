package ai.fleetlayer.mobile.core

import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * The key transparency log's key, vouched for by an admin of the fleet key (sc-12411; the Rust side is
 * `fleetlayer_plane::key_log`, docs/plane-root.md): an admin signs a binding of the key (a note verifier,
 * `<origin>+<id>+<base64 key>`) to the root, and machines take the key only with a binding signed by one of the root's
 * admins now. The bytes are the same as Rust's, byte for byte (KeyLogTests checks a vector Rust checks too).
 */
object KeyLog {
    private const val HEADER = "fleetlayer key log v1\n"

    /** The longest key a binding names. */
    private const val MAX_KEY = 512

    /**
     * The key of a control plane with no key_log_key_file: made from a public value, so nobody may vouch for it, and a
     * binding for it counts for nothing (Rust's `UNKEYED_KEY`).
     */
    const val UNKEYED_KEY = "fleetlayer-keys-v2/902eae81edb0b367+ca921aae+AcIKoQO5z/VhM16XZFU2HmBxDvL0F8FwKleXbocgTicW"

    /** A key's short ID, its `+<id>+` part (`1a2b3c4d`), as the person is shown it; the whole key if it has none. */
    fun id(key: String): String = key.split('+').getOrNull(1)?.takeIf { it.isNotEmpty() } ?: key

    /** The bytes a binding of `key` to `root` signs. */
    fun bytes(root: String, key: String, signer: PlaneRootAdmin, at: Long): ByteArray =
        (HEADER + listOf("root" to root, "key" to key, "signer" to "${signer.kid} ${signer.alg.name} ${signer.key}", "at" to at.toString())
            .joinToString("") { (name, value) -> "$name ${value.encodeToByteArray().size}:$value\n" })
            .encodeToByteArray()

    /** A binding as `POST /v1/key-log/bindings` takes it, `sig` being the signer's signature over [bytes]. */
    fun json(root: String, key: String, signer: PlaneRootAdmin, at: Long, sig: ByteArray): JsonObject =
        JsonObject(
            mapOf(
                "root" to JsonPrimitive(root), "key" to JsonPrimitive(key), "signer" to signer.toJson(),
                "at" to JsonPrimitive(at), "sig" to JsonPrimitive(PlaneRoot.base64url(sig)),
            ),
        )

    /** Why `key` can't be vouched for, or null when it can. */
    fun refusal(key: String): String? = when {
        key == UNKEYED_KEY ->
            "Your control plane has no key log key of its own yet: whoever runs it gives it one (key_log_key_file) first."
        key.isEmpty() || key.length > MAX_KEY || key.any { it.isWhitespace() || it.code < 0x20 || it.code == 0x7f } ->
            "Your control plane's key log key isn't one this phone can vouch for."
        else -> null
    }

    /**
     * Whether one of `bindings` (as `GET /.well-known/fleetlayer-key-log` serves them) vouches for `key` now: it binds
     * that key to the root `s`, its signer is one of `s`'s admins, and the signature checks out. As machines decide,
     * except for the clock: a binding dated in the future still counts here, since this only shows where things stand.
     */
    fun vouched(key: String, bindings: List<JsonElement>, s: PlaneRootState, crypto: PlaneRootCrypto): Boolean {
        if (refusal(key) != null) return false
        return bindings.any { b ->
            try {
                val o = b.asObject()
                val signer = PlaneRootAdmin.fromJson(o.getValue("signer"))
                val at = (o.getValue("at") as JsonPrimitive).content.toLong()
                val sig = PlaneRoot.unbase64url(o.getValue("sig").asString()) ?: return@any false
                o.getValue("root").asString() == s.root && o.getValue("key").asString() == key && signer in s.admins &&
                    run { signer.verifies(crypto, bytes(s.root, key, signer, at), sig); true }
            } catch (_: Exception) {
                false
            }
        }
    }
}
