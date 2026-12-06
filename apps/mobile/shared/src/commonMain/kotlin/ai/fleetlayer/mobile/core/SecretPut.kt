package ai.fleetlayer.mobile.core

import kotlinx.serialization.json.JsonElement

// A secret put from this phone to one of the person's nodes (sc-10401, the device half of sc-10117): typed here,
// signed with the phone's approver key behind Face ID or a fingerprint, sealed to the node's own keys, and carried by
// the control plane as ciphertext it can't read (docs/protocol.md, "Secret puts"). Everything the node checks is
// built here; what the phone fetches it checks here too.

/** Why a put didn't go, in words for the screen. */
class SecretPutProblem(message: String) : Exception(message)

/** Seals bytes to a node's two age recipients, the post-quantum one inside: what `pq::seal_nested` makes on a node. */
interface NodeSealer {
    /** The armored age file, or null when this device can't seal to those keys. */
    fun nested(x25519: String, pq: String, plain: ByteArray): String?
}

/** This platform's [NodeSealer]: BouncyCastle on Android and the JVM, CryptoKit on iOS 26 and later; null elsewhere. */
expect fun platformNodeSealer(): NodeSealer?

/** A node's sealing keys, from a binding its workload key signed. */
data class NodeKeys(
    val x25519: String,
    val pq: String,
    val kid: String,
    /** The node's workload key (Ed25519, base64url), which its binding is signed with and which signs its envelopes. */
    val publicKey: String = "",
)

/** The tenant and person the sign-in service pins this phone's approver key for. */
data class ApproverPin(val tenant: String, val person: String)

/** What the node answered: whether it kept the secret, and whether it told the session. */
data class SecretPutAnswer(val told: Boolean)

object SecretPuts {
    const val KIND = "fleetlayer.dev/secret-put/1"
    private const val DEVICE_DOMAIN = "fleetlayer-secret-put/device/1\u0000"
    private const val RECEIPT_DOMAIN = "fleetlayer-secret-put-receipt/1\u0000"
    private const val BINDING_DOMAIN = "fleetlayer node sealing keys v1\n"
    val ENV_ENDINGS = listOf("_KEY", "_TOKEN", "_SECRET", "_PASSWORD", "_PASS", "_PAT", "_CREDENTIALS")

    /** A put secret's name: 1 to 64 of letters, digits, `-`, `_` and `.`, starting with a letter or digit. */
    fun nameOk(name: String): Boolean =
        name.length in 1..64 && name.first().isAsciiLetterOrDigit() &&
            name.all { it.isAsciiLetterOrDigit() || it == '-' || it == '_' || it == '.' }

    /** A variable a put secret may set: upper case, digits and `_`, ending in one of [ENV_ENDINGS], never a loader's. */
    fun envOk(name: String): Boolean =
        name.length in 2..64 && name.first() in 'A'..'Z' &&
            name.all { it in 'A'..'Z' || it in '0'..'9' || it == '_' } &&
            ENV_ENDINGS.any { name.endsWith(it) && name.length > it.length } &&
            !name.startsWith("LD_") && !name.startsWith("DYLD_")

    /** A node's name or a tenant's ID as it may go in a path. */
    fun pathSafe(s: String): Boolean =
        s.length in 1..64 && s.all { it.isAsciiLetterOrDigit() || it == '-' || it == '_' || it == '.' } && s.first() != '.'

    /** A nonce: 18 random bytes, base64url, as a node makes one (`wl::nonce`). */
    fun nonce(random: ByteArray): String = PlaneRoot.base64url(random.copyOf(18))

    /**
     * The put as the node reads it (`SecretPlain`, JSON): the body the approver key signs. `at` is Unix milliseconds;
     * the node refuses it ten minutes later.
     */
    fun body(
        target: String,
        name: String,
        value: String,
        person: String,
        tenant: String,
        at: Long,
        nonce: String,
        env: String? = null,
        session: String? = null,
    ): String = jsonObjectOf(
        "kind" to KIND.json, "action" to "put".json, "target" to target.json, "name" to name.json,
        "signer" to "person:$person".json, "value" to value.json, "at" to at.json, "nonce" to nonce.json,
        "env" to env.json, "session" to session.json, "tenant" to tenant.json,
    ).toString()

    /** What the approver key signs for `body`: its own domain, so it can stand for nothing else. */
    fun deviceMessage(body: String): ByteArray = DEVICE_DOMAIN.encodeToByteArray() + body.encodeToByteArray()

    /** The signed put (`SignedPut`), sealed as it is: `sig` is the approver key's DER signature. */
    fun signed(body: String, sig: ByteArray, person: String, approverKey: String): ByteArray = jsonObjectOf(
        "body" to body.json,
        "sig" to PlaneRoot.base64url(sig).json,
        "device" to jsonObjectOf("person" to person.json, "approverKey" to approverKey.json),
    ).toString().encodeToByteArray()

    /** The receipt a node answers a put with: proof it opened this one. */
    fun receipt(nonce: String): String = PlaneRoot.hex(sha256((RECEIPT_DOMAIN + nonce).encodeToByteArray()))

    /** The control plane's request, carrying only the sealed put and what it routes by. */
    fun request(target: String, name: String, sealed: String): JsonElement = jsonObjectOf(
        "target" to target.json, "name" to name.json, "action" to "put".json, "sealed" to sealed.json,
    )

    /** `GET {issuer}/workload/approver_keys/{key}`'s answer: the key must be the one asked about. */
    fun approverPin(answer: String, key: String): ApproverPin {
        val read = lenient {
            readJson(answer) { json ->
                val o = json.asObject()
                Triple(o.required("key") { it.asString() }, o.required("tenant") { it.asString() }, o.required("person") { it.asString() })
            }
        } ?: throw SecretPutProblem("The sign-in service's answer about this phone's key isn't readable.")
        val (said, tenant, person) = read
        if (said != key || !pathSafe(tenant) || person.isEmpty()) {
            throw SecretPutProblem("The sign-in service answered about another key.")
        }
        return ApproverPin(tenant, person)
    }

    /**
     * `GET {issuer}/workload/node_keys/{tenant}/{node}`'s answer, checked as a node checks it (`wl::verify_binding`):
     * signed by the workload key the sign-in service pinned, which it names by fingerprint, for this tenant and node.
     * Null when the node has published none.
     */
    fun nodeKeys(answer: String, tenant: String, node: String, crypto: PlaneRootCrypto): NodeKeys? {
        val outer = lenient {
            readJson(answer) { json ->
                json.asObject().optional("binding") { b ->
                    val o = b.asObject()
                    Triple(o.required("binding") { it.asString() }, o.required("signature") { it.asString() }, o.required("publicKey") { it.asString() })
                }
            }
        }
        if (outer == null && !answerSaysNone(answer)) throw SecretPutProblem("The sign-in service's answer about $node isn't readable.")
        val (body, signature, publicKey) = outer ?: return null
        val raw = PlaneRoot.unbase64url(body)?.takeIf { it.size <= 8192 }
        val public = PlaneRoot.unbase64url(publicKey)?.takeIf { it.size == 32 }
        val sig = PlaneRoot.unbase64url(signature)?.takeIf { it.size == 64 }
        if (raw == null || public == null || sig == null) throw SecretPutProblem("$node's keys at the sign-in service aren't readable.")
        if (!crypto.ed25519Verify(public, (BINDING_DOMAIN + body).encodeToByteArray(), sig)) {
            throw SecretPutProblem("$node's keys at the sign-in service aren't signed by its key.")
        }
        val binding = lenient {
            readJson(raw.decodeToString()) { json ->
                val o = json.asObject()
                listOf("tenant", "node", "kid", "x25519", "pq").map { key -> o.required(key) { it.asString() } }
            }
        } ?: throw SecretPutProblem("$node's keys at the sign-in service aren't readable.")
        val (bTenant, bNode, kid, x25519, pq) = binding
        if (kid != fingerprint(public)) throw SecretPutProblem("$node's keys at the sign-in service name another key.")
        if (bTenant != tenant || bNode != node) throw SecretPutProblem("The sign-in service answered with another node's keys.")
        return NodeKeys(x25519, pq, kid, publicKey)
    }

    private fun answerSaysNone(answer: String): Boolean =
        lenient { readJson(answer) { json -> json.asObject()["binding"]?.let { it is kotlinx.serialization.json.JsonNull } } } == true

    /** A workload key's fingerprint as people compare it: `SHA256:` and its digest's first 16 bytes, in groups of four. */
    fun fingerprint(public: ByteArray): String =
        "SHA256:" + PlaneRoot.hex(sha256(public).copyOf(16)).chunked(4).joinToString(":")

    /** `POST /v1/secrets/put`'s answer (`SecretPutResult`), held to the receipt for `nonce`. */
    fun answer(body: String, nonce: String): SecretPutAnswer {
        val read = lenient {
            readJson(body) { json ->
                val o = json.asObject()
                Triple(
                    o.optional("ok") { it.asBoolean() } ?: false,
                    o.optional("receipt") { it.asString() },
                    (o.optional("told") { it.asBoolean() } ?: false) to o.optional("error") { it.asString() },
                )
            }
        } ?: throw SecretPutProblem("The plane's answer isn't readable. The secret may have arrived.")
        val (ok, receipt, rest) = read
        val (told, error) = rest
        if (!ok) throw SecretPutProblem(error?.let(::said) ?: "The node didn't keep it.")
        if (receipt != receipt(nonce)) throw SecretPutProblem("The node's receipt doesn't match what was sent.")
        return SecretPutAnswer(told)
    }

    /** What the other side said, trimmed and without control characters, for the screen. */
    private fun said(text: String): String = text.trim().filter { !it.isISOControl() }.take(300)

    private fun Char.isAsciiLetterOrDigit() = this in 'a'..'z' || this in 'A'..'Z' || this in '0'..'9'
}
