package ai.fleetlayer.mobile.core

import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

// Adding a device to a person's chain with a typed code (sc-10755): fleetlayer-plane's enrol.rs (docs/device-chains.md,
// "Add a device"), both roles, checked against its transcript vectors (EnrolTests).
//
// A new device N joins person P's chain, and a device E already on it signs the link that adds it. The plane only relays
// the messages, and can't swap N's key without the person noticing:
//
// 1. N sends a start: exactly m.sas.v1 and one choice in each list (so a plane can't relay a downgrade), a fresh
//    transaction ID, and the device N is.
// 2. E answers with an accept: the same choices, its signing key, and a commitment to its SAS key over the start's
//    canonical JSON. E shows "Add <label> (<kind>) to <P>?" from that start ([EnrolExisting.asks]).
// 3. N sends its SAS key, then E its own. N checks E's commitment against the start N sent before showing any number.
// 4. N shows three numbers; the person types them on E, which compares them with its own and never shows them.
// 5. Only after a match, E shows a six-digit confirmation from the same shared secret under its own info string, and
//    the person types it on N. So N goes on only once the person has seen E accept the numbers: a plane that ran the
//    SAS with N itself holds no screen to show the code on (hosted audit, sc-11039).
// 6. N MACs its device's keys; E checks them and MACs its signing key; N checks E's. E builds the link adding exactly
//    the device N's MACs cover. N checks that link (its own device, on the plane and root N pinned, P's chain, signed by
//    the key E's MACs cover) and signs its proof over it.
// 7. E signs the link and gives it to the plane. N fetches P's chain, checks it against its pinned root, and finds the
//    very link it proved, signed by the key E's MACs covered ([EnrolNew.joined]).
//
// Each attempt has fresh SAS keys and a fresh transaction ID, and any failure ends it for good on that side: the person
// starts again.

/** Why an enrolment ended: [code] for the other side (`m.mismatched_sas`, `fleetlayer.bad_link`…), [reason] for the person. */
class EnrolEnded(val code: String, val reason: String) : Exception(reason) {
    /** The message that tells the other side. */
    fun cancel(transactionId: String): EnrolMessage = EnrolMessage.Cancel(transactionId, code, reason)
}

/** One relayed message, as `{"type": "start", …}`: exactly the fields enrol.rs has, nothing else. */
sealed class EnrolMessage {
    abstract val transactionId: String
    internal abstract val type: String
    internal abstract fun body(): List<Pair<String, JsonElement?>>

    fun toJson(): JsonObject = jsonObjectOf("type" to type.json, *body().toTypedArray())

    data class Start(
        override val transactionId: String,
        val fromDevice: String,
        val method: String,
        val keyAgreementProtocols: List<String>,
        val hashes: List<String>,
        val messageAuthenticationCodes: List<String>,
        val shortAuthenticationString: List<String>,
        val device: ChainDevice,
    ) : EnrolMessage() {
        override val type get() = "start"
        override fun body() = listOf(
            "transaction_id" to transactionId.json, "from_device" to fromDevice.json, "method" to method.json,
            "key_agreement_protocols" to strings(keyAgreementProtocols), "hashes" to strings(hashes),
            "message_authentication_codes" to strings(messageAuthenticationCodes),
            "short_authentication_string" to strings(shortAuthenticationString), "device" to device.toJson(),
        )
    }

    data class Accept(
        override val transactionId: String,
        val fromDevice: String,
        val method: String,
        val keyAgreementProtocol: String,
        val hash: String,
        val messageAuthenticationCode: String,
        val shortAuthenticationString: List<String>,
        val commitment: String,
        /** E's signing key, which signs the link and which E's MACs cover. */
        val key: PlaneRootAdmin,
    ) : EnrolMessage() {
        override val type get() = "accept"
        override fun body() = listOf(
            "transaction_id" to transactionId.json, "from_device" to fromDevice.json, "method" to method.json,
            "key_agreement_protocol" to keyAgreementProtocol.json, "hash" to hash.json,
            "message_authentication_code" to messageAuthenticationCode.json,
            "short_authentication_string" to strings(shortAuthenticationString), "commitment" to commitment.json,
            "key" to key.toJson(),
        )
    }

    /** A side's SAS public key (unpadded base64). */
    data class Key(override val transactionId: String, val key: String) : EnrolMessage() {
        override val type get() = "key"
        override fun body() = listOf("transaction_id" to transactionId.json, "key" to key.json)
    }

    /** A side's MACs: one per key ID, and one over the sorted, comma-joined key IDs. */
    data class Mac(override val transactionId: String, val mac: Map<String, String>, val keys: String) : EnrolMessage() {
        override val type get() = "mac"
        override fun body() = listOf(
            "transaction_id" to transactionId.json, "mac" to JsonObject(mac.mapValues { JsonPrimitive(it.value) }), "keys" to keys.json,
        )
    }

    /** E's link for N to prove. */
    data class Link(override val transactionId: String, val link: ChainDraft) : EnrolMessage() {
        override val type get() = "link"
        override fun body() = listOf("transaction_id" to transactionId.json, "link" to link.toJson())
    }

    /** N's proof (and login proof, for a device that names a login key) over the link's bytes, base64url. */
    data class Proof(override val transactionId: String, val proof: String, val loginProof: String? = null) : EnrolMessage() {
        override val type get() = "proof"
        override fun body() = listOf("transaction_id" to transactionId.json, "proof" to proof.json, "login_proof" to loginProof?.json)
    }

    /** Either side ending it, and why. */
    data class Cancel(override val transactionId: String, val code: String, val reason: String) : EnrolMessage() {
        override val type get() = "cancel"
        override fun body() = listOf("transaction_id" to transactionId.json, "code" to code.json, "reason" to reason.json)
    }

    companion object {
        private fun strings(list: List<String>) = JsonArray(list.map { JsonPrimitive(it) })

        private fun JsonElement.asStrings(): List<String> = (this as? JsonArray ?: notShaped("a list")).map { it.asString() }

        /**
         * A relayed message as its text: [fromJson], after refusing an object that names a field twice (serde refuses
         * those in enrol.rs; a JSON parser that keeps the last one would read a message the Rust side never could).
         */
        fun parse(text: String): EnrolMessage {
            if (repeatsAKey(text)) throw Enrol.unexpected("a message that names a field twice")
            val json = try {
                kotlinx.serialization.json.Json.parseToJsonElement(text)
            } catch (_: Exception) {
                throw Enrol.unexpected("a message that isn't JSON")
            }
            return fromJson(json)
        }

        /** Whether any object in `text` names a key twice. Text that isn't JSON is left to the parser to refuse. */
        internal fun repeatsAKey(text: String): Boolean {
            val keys = ArrayDeque<MutableSet<String>?>()
            var i = 0
            while (i < text.length) {
                when (text[i]) {
                    '{' -> keys.addLast(mutableSetOf())
                    '[' -> keys.addLast(null)
                    '}', ']' -> keys.removeLastOrNull()
                    '"' -> {
                        val start = i
                        i++
                        while (i < text.length && text[i] != '"') i += if (text[i] == '\\') 2 else 1
                        val raw = text.substring(start, minOf(i + 1, text.length))
                        var j = i + 1
                        while (j < text.length && text[j].isWhitespace()) j++
                        val inObject = keys.lastOrNull()
                        if (j < text.length && text[j] == ':' && inObject != null) {
                            val key = try {
                                kotlinx.serialization.json.Json.parseToJsonElement(raw).asString()
                            } catch (_: Exception) {
                                return false
                            }
                            if (!inObject.add(key)) return true
                        }
                    }
                }
                i++
            }
            return false
        }

        /** A relayed message, or [EnrolEnded] (`m.unexpected_message`) for anything not shaped as one. */
        fun fromJson(json: JsonElement): EnrolMessage = try {
            val o = json.asObject()
            fun only(vararg fields: String) = o.only("type", *fields)
            when (o.required("type") { it.asString() }) {
                "start" -> only(
                    "transaction_id", "from_device", "method", "key_agreement_protocols", "hashes",
                    "message_authentication_codes", "short_authentication_string", "device",
                ).let { m ->
                    Start(
                        m.required("transaction_id") { it.asString() }, m.required("from_device") { it.asString() },
                        m.required("method") { it.asString() }, m.required("key_agreement_protocols") { it.asStrings() },
                        m.required("hashes") { it.asStrings() }, m.required("message_authentication_codes") { it.asStrings() },
                        m.required("short_authentication_string") { it.asStrings() }, m.required("device") { ChainDevice.fromJson(it) },
                    )
                }
                "accept" -> only(
                    "transaction_id", "from_device", "method", "key_agreement_protocol", "hash", "message_authentication_code",
                    "short_authentication_string", "commitment", "key",
                ).let { m ->
                    Accept(
                        m.required("transaction_id") { it.asString() }, m.required("from_device") { it.asString() },
                        m.required("method") { it.asString() }, m.required("key_agreement_protocol") { it.asString() },
                        m.required("hash") { it.asString() }, m.required("message_authentication_code") { it.asString() },
                        m.required("short_authentication_string") { it.asStrings() }, m.required("commitment") { it.asString() },
                        m.required("key") { PlaneRootAdmin.fromJson(it) },
                    )
                }
                "key" -> only("transaction_id", "key").let { m -> Key(m.required("transaction_id") { it.asString() }, m.required("key") { it.asString() }) }
                "mac" -> only("transaction_id", "mac", "keys").let { m ->
                    Mac(
                        m.required("transaction_id") { it.asString() },
                        m.required("mac") { e -> e.asObject().mapValues { it.value.asString() } },
                        m.required("keys") { it.asString() },
                    )
                }
                "link" -> only("transaction_id", "link").let { m ->
                    Link(m.required("transaction_id") { it.asString() }, m.required("link") { ChainDraft.fromJson(it) })
                }
                "proof" -> only("transaction_id", "proof", "login_proof").let { m ->
                    Proof(m.required("transaction_id") { it.asString() }, m.required("proof") { it.asString() }, m.optional("login_proof") { it.asString() })
                }
                "cancel" -> only("transaction_id", "code", "reason").let { m ->
                    Cancel(m.required("transaction_id") { it.asString() }, m.required("code") { it.asString() }, m.required("reason") { it.asString() })
                }
                else -> notShaped("a message of a type this device doesn't know")
            }
        } catch (e: JsonShapeException) {
            throw Enrol.unexpected("a message that isn't shaped as one (${e.message})")
        } catch (e: ChainProblem) {
            throw Enrol.unexpected("a message that isn't shaped as one (${e.message})")
        } catch (e: PlaneRootProblem) {
            throw Enrol.unexpected("a message that isn't shaped as one (${e.message})")
        }
    }
}

/** What N joined: the chain, the link that added N as it's on the chain, and the label of the device that signed it. */
data class EnrolJoined(val state: ChainState, val link: ChainLink, val addedBy: String)

/** The chain N means to join: the plane and root it pinned, and the person whose chain it is (N shows them first). */
data class EnrolTarget(val plane: String, val root: String, val person: String)

/** Signs bytes with one of this device's keys (its secure hardware may ask the person first), or null if it can't. */
typealias EnrolSigner = suspend (ByteArray) -> ByteArray?

object Enrol {
    const val METHOD = "m.sas.v1"
    const val KEY_AGREEMENT = "curve25519-hkdf-sha256"
    const val HASH = "sha256"
    const val MAC = "hkdf-hmac-sha256.v2"
    const val SAS_METHOD = "decimal"

    /** What E says when the typed numbers aren't its own. */
    const val MISMATCH = "the numbers didn't match: someone may have been in between the two devices. Nothing was " +
        "added. Start again from add-device on the device that's already on the chain"

    /** What N says when the typed confirmation isn't the one it worked out. */
    const val CONFIRMATION_MISMATCH = "that isn't the confirmation the other device would show: if it said the " +
        "numbers didn't match, someone may have been in between. Nothing was added. Start again from add-device on " +
        "the device that's already on the chain"

    internal fun end(code: String, reason: String) = EnrolEnded(code, reason)

    internal fun unexpected(what: String) = end("m.unexpected_message", "$what: this enrolment has ended")

    internal fun unknownMethod() =
        end("m.unknown_method", "the other device offered a method this one doesn't use: this enrolment has ended")

    /** A key's ID in the MACs: `ed25519:<kid>` or `p256:<kid>`. */
    fun macKeyId(a: PlaneRootAdmin): String = when (a.alg) {
        PlaneRootAlg.EdDSA -> "ed25519:${a.kid}"
        PlaneRootAlg.ES256 -> "p256:${a.kid}"
    }

    /** The keys a device's MACs cover: its signing key, and its login key if it names one. */
    internal fun deviceKeys(d: ChainDevice): List<PlaneRootAdmin> = listOfNotNull(d.key, d.login)

    internal fun one(v: List<String>, want: String) = v.size == 1 && v[0] == want

    /** A start's canonical JSON (without its `type`), which E's commitment covers. */
    fun startCanonical(s: EnrolMessage.Start): String = Sas.canonicalJson(jsonObjectOf(*s.body().toTypedArray()))

    /** A fresh transaction ID: 128 random bits, lower-case hex. */
    fun transactionId(crypto: PlaneRootCrypto): String = crypto.random32().take(16).joinToString("") { (it.toInt() and 0xff).toString(16).padStart(2, '0') }

    internal fun transactionOk(t: String) = t.length == 32 && t.all { it in '0'..'9' || it in 'a'..'f' }

    /** A device ID in the info strings: a key ID, 16 base32 characters (never a name, never a '|'). */
    internal fun deviceIdOk(s: String) = s.length == 16 && s.all { it in 'a'..'z' || it in '2'..'7' }

    /** The device a start may add: one that signs links, with valid keys for its kind and a label a chain takes. */
    internal fun deviceOk(d: ChainDevice, crypto: PlaneRootCrypto) {
        fun bad(m: String): Nothing = throw end("fleetlayer.bad_device", m)
        if (!d.kind.signsLinks) bad("a ${d.kind.wire} can't be added this way")
        if (!DeviceChain.labelOk(d.label) || !Enrol.validUnicode(d.label)) bad("that device's label can't go on a chain")
        try {
            DeviceChain.deviceOk(d, crypto)
        } catch (_: ChainProblem) {
            bad("that device's keys aren't valid for its kind")
        }
    }

    /** Whether `s` has no lone surrogate, which no JSON from the Rust side can carry and canonical JSON refuses. */
    internal fun validUnicode(s: String): Boolean = s.indices.all { i ->
        val c = s[i]
        when {
            c.isHighSurrogate() -> i + 1 < s.length && s[i + 1].isLowSurrogate()
            c.isLowSurrogate() -> i > 0 && s[i - 1].isHighSurrogate()
            else -> true
        }
    }

    /** The confirmation's info string: the code's, after `FLEETLAYER_ENROL_CONFIRMATION|`. */
    fun confirmationInfo(codeInfo: String) = "FLEETLAYER_ENROL_CONFIRMATION|$codeInfo"

    /** The confirmation, below a million: the first four bytes HKDF gives for [confirmationInfo], big-endian, mod 1,000,000. */
    internal fun confirmation(est: SasEstablished, codeInfo: String): Int {
        val b = est.bytes(confirmationInfo(codeInfo))
        val n = b.take(4).fold(0L) { n, x -> (n shl 8) or (x.toLong() and 0xff) }
        b.fill(0)
        return (n % 1_000_000).toInt()
    }

    /** A confirmation as shown: `123 456`. */
    fun showConfirmation(c: Int): String = "${(c / 1000).toString().padStart(3, '0')} ${(c % 1000).toString().padStart(3, '0')}"

    /** A typed confirmation: six digits, spaces and dashes ignored; null for anything else. */
    fun readConfirmation(typed: String): Int? {
        val d = typed.filter { it != ' ' && it != '-' }
        return if (d.length == 6 && d.all { it in '0'..'9' }) d.toInt() else null
    }

    internal fun macs(est: SasEstablished, keys: List<PlaneRootAdmin>, sender: SasDevice, receiver: SasDevice, txn: String): EnrolMessage.Mac {
        val mac = keys.map { k -> macKeyId(k) to est.mac(k.key, Sas.macInfo(sender, receiver, txn, macKeyId(k))) }
            .sortedWith(compareBy(ID_ORDER) { it.first }).toMap()
        val ids = mac.keys.joinToString(",")
        return EnrolMessage.Mac(txn, mac, est.mac(ids, Sas.macInfo(sender, receiver, txn, "KEY_IDS")))
    }

    /** Whether `m` covers exactly `keys`, every MAC checking. */
    internal fun macsCheck(est: SasEstablished, m: EnrolMessage.Mac, keys: List<PlaneRootAdmin>, sender: SasDevice, receiver: SasDevice, txn: String): Boolean {
        val want = keys.map(::macKeyId).sortedWith(ID_ORDER)
        val got = m.mac.keys.sortedWith(ID_ORDER)
        if (got != want || !est.checkMac(want.joinToString(","), Sas.macInfo(sender, receiver, txn, "KEY_IDS"), m.keys)) return false
        return keys.all { k ->
            val id = macKeyId(k)
            m.mac[id]?.let { est.checkMac(k.key, Sas.macInfo(sender, receiver, txn, id), it) } == true
        }
    }

    // Key IDs are ASCII, so their UTF-16 order is the byte order enrol.rs's BTreeMap sorts by.
    private val ID_ORDER = naturalOrder<String>()
}

/**
 * One side's latch, as enrol.rs's `latched!`: a step runs only while the side hasn't ended, and ends it for good if it
 * fails. A [SasProblem] from the key agreement ends it as `m.key_mismatch`.
 */
abstract class EnrolSide internal constructor() {
    var ended: Boolean = false
        private set

    internal abstract fun wipe()

    /** Ends this attempt: nothing more is taken, and its secrets are wiped. */
    fun end() {
        ended = true
        wipe()
    }

    /** A message of a kind this side never takes (or a cancel from the other side): this side ends, and says why. */
    fun wrongMessage(): EnrolEnded {
        end()
        return Enrol.unexpected("a message this device doesn't take")
    }

    internal inline fun <T> latched(block: () -> T): T {
        if (ended) throw Enrol.unexpected("a message after this enrolment ended")
        try {
            return block()
        } catch (e: EnrolEnded) {
            end()
            throw e
        } catch (e: SasProblem) {
            end()
            throw Enrol.end("m.key_mismatch", e.message ?: "the other device's key doesn't work")
        } catch (e: Throwable) {
            // Anything else (a signer that threw, the person cancelling Face ID's coroutine) ends it too (hosted audit, #125).
            end()
            throw e
        }
    }

    /**
     * Signs with this device's key inside the latch: the side may end while the phone asks for Face ID (the other side
     * cancelled, the person gave up), and then nothing signed is given out.
     */
    internal suspend fun signed(sign: EnrolSigner, bytes: ByteArray, cant: String): ByteArray = latched {
        val sig = sign(bytes) ?: throw Enrol.end("fleetlayer.bad_device", cant)
        if (ended) throw Enrol.unexpected("a message after this enrolment ended")
        sig
    }
}

/** The new device's side: a fresh SAS key and transaction for each attempt. */
class EnrolNew private constructor(
    val target: EnrolTarget,
    val start: EnrolMessage.Start,
    private val sas: Sas,
    private val crypto: PlaneRootCrypto,
) : EnrolSide() {
    private var accept: EnrolMessage.Accept? = null
    private var est: SasEstablished? = null
    private var theirSasKey: String? = null
    private var confirmation: Int? = null
    private var confirmed = false
    private var macsOk = false
    private var proved: ChainDraft? = null

    val transactionId: String get() = start.transactionId

    private val me get() = SasDevice(target.person, start.fromDevice)
    private fun them(a: EnrolMessage.Accept) = SasDevice(target.person, a.fromDevice)

    override fun wipe() {
        sas.wipe()
        est?.wipe()
        confirmation = null
    }

    /** E's accept: only exactly our choices. Answers with N's SAS key. */
    fun accepted(a: EnrolMessage.Accept): EnrolMessage = latched {
        if (accept != null || a.transactionId != transactionId) throw Enrol.unexpected("an accept out of turn")
        if (a.method != Enrol.METHOD || a.keyAgreementProtocol != Enrol.KEY_AGREEMENT || a.hash != Enrol.HASH ||
            a.messageAuthenticationCode != Enrol.MAC || !Enrol.one(a.shortAuthenticationString, Enrol.SAS_METHOD)
        ) {
            throw Enrol.unknownMethod()
        }
        val keyOk = a.key.kid == a.fromDevice && runCatching { a.key.publicKey(crypto) }.isSuccess && Enrol.deviceIdOk(a.fromDevice)
        if (!keyOk || a.fromDevice == start.fromDevice) throw Enrol.unexpected("an accept from a device that isn't one")
        accept = a
        EnrolMessage.Key(transactionId, sas.publicB64)
    }

    /**
     * E's SAS key, checked against E's commitment over the start N sent before anything else. Then the three numbers to
     * show. N sends nothing until the person types the confirmation E shows once they match ([confirmed]).
     */
    fun theirKey(k: EnrolMessage.Key): List<Int> = latched {
        val a = accept ?: throw Enrol.unexpected("a key before the accept")
        if (est != null || k.transactionId != transactionId) throw Enrol.unexpected("a key out of turn")
        if (!Sas.checkCommitment(a.commitment, k.key, Enrol.startCanonical(start))) {
            throw Enrol.end(
                "m.mismatched_commitment",
                "the other device's key isn't the one it committed to: someone may be in between. Nothing was added: start again",
            )
        }
        val mine = sas.publicB64
        val e = sas.agree(k.key)
        est = e
        theirSasKey = k.key
        val info = Sas.sasInfo(me, mine, them(a), k.key, transactionId)
        confirmation = Enrol.confirmation(e, info)
        e.decimals(info)
    }

    /** The confirmation the person typed from E's screen. One try: a wrong one ends it. The right one answers with N's MACs. */
    fun confirmed(typed: Int): EnrolMessage = latched {
        val want = confirmation ?: throw Enrol.unexpected("a confirmation out of turn")
        confirmation = null
        if ((want xor typed) != 0) throw Enrol.end("fleetlayer.mismatched_confirmation", Enrol.CONFIRMATION_MISMATCH)
        confirmed = true
        val e = est
        val a = accept
        if (e == null || a == null || theirSasKey == null) throw Enrol.unexpected("no keys")
        Enrol.macs(e, Enrol.deviceKeys(start.device), me, them(a), transactionId)
    }

    /** E's MACs over the signing key it sent in its accept. */
    fun theirMacs(m: EnrolMessage.Mac): Unit = latched {
        val e = est
        val a = accept
        if (e == null || a == null || theirSasKey == null) throw Enrol.unexpected("MACs before the keys")
        if (!confirmed || macsOk || m.transactionId != transactionId) throw Enrol.unexpected("MACs out of turn")
        if (!Enrol.macsCheck(e, m, listOf(a.key), them(a), me, transactionId)) {
            throw Enrol.end("m.key_mismatch", "the other device's MACs don't check: nothing was added. Start again")
        }
        macsOk = true
        // Nothing after the MACs needs the shared secret.
        e.wipe()
    }

    /**
     * E's link: N's own device, onto the target's chain after its first link, signed by the key E's MACs covered. N
     * signs its proof over its bytes (and its login proof, if it names a login key).
     */
    suspend fun toProve(t: EnrolMessage.Link, sign: EnrolSigner, signLogin: EnrolSigner?): EnrolMessage {
        val d = latched {
            val a = accept ?: throw Enrol.unexpected("a link before the accept")
            if (!macsOk || proved != null || t.transactionId != transactionId) throw Enrol.unexpected("a link out of turn")
            val d = t.link
            fun bad(m: String): Nothing = throw Enrol.end("fleetlayer.bad_link", "$m: nothing was signed. Start again")
            val op = d.op
            if (op !is ChainOp.Add || op.device != start.device) bad("the link the other device sent doesn't add this device as it is")
            if (d.plane != target.plane || d.root != target.root) bad("that link is for another plane or root than this device trusts")
            if (d.owner != ChainOwner.Person(target.person)) bad("that link is for someone else's chain")
            if (d.by != ChainBy.Device(a.key.kid)) bad("that link isn't signed by the device this one checked")
            if (d.chain == null || d.prev == null || d.seq < 2) bad("that link doesn't add to a chain that exists")
            if (start.device.login != null && signLogin == null) throw Enrol.end("fleetlayer.bad_device", "this device names a login key it can't use")
            d
        }
        val bytes = d.bytes
        val proof = signed(sign, bytes, "this device's key can't sign that")
        val loginProof = signLogin?.takeIf { start.device.login != null }?.let { signed(it, bytes, "this device's login key can't sign") }
        // Proved only once it's signed: a side that ended meanwhile never counts the link as its own.
        latched {
            if (proved != null) throw Enrol.unexpected("a link out of turn")
            proved = d
        }
        return EnrolMessage.Proof(transactionId, PlaneRoot.base64url(proof), loginProof?.let(PlaneRoot::base64url))
    }

    /**
     * After E posts the link: the target's chain as the plane serves it, checked from its first link against the root
     * states from N's pinned root. N is on it only if the very link it proved is there, signed by the key E's MACs covered.
     */
    fun joined(links: List<ChainLink>, roots: List<PlaneRootState>, now: Long): EnrolJoined {
        val d = proved
        val a = accept
        if (d == null || a == null) throw Enrol.unexpected("nothing proved yet")
        fun bad(m: String): Nothing = throw Enrol.end("fleetlayer.bad_link", m)
        val state = try {
            DeviceChain.replayFor(links, roots, ChainOwner.Person(target.person), null, now, crypto)
        } catch (e: ChainProblem) {
            bad("that chain doesn't check: ${e.message}")
        }
        if (state.plane != target.plane || state.root != target.root) bad("that chain is on another plane or root than this device trusts")
        val i = links.indexOfFirst { it.link == d }.takeIf { it >= 0 } ?: bad("the chain doesn't hold the link this device proved: it hasn't joined")
        // The signer as of just before that link: the key E's MACs covered.
        val before = try {
            DeviceChain.replay(links.take(i), roots, null, now, crypto)
        } catch (e: ChainProblem) {
            bad("that chain doesn't check: ${e.message}")
        }
        val signer = before.device(a.key.kid)?.takeIf { it.device.key == a.key }
            ?: bad("the link that added this device wasn't signed by the device it checked")
        if (state.device(start.device.key.kid) == null) bad("this device isn't on that chain any more")
        return EnrolJoined(state, links[i], signer.device.label)
    }

    companion object {
        /** Starts enrolling `device` onto the target's chain, with a fresh SAS key and transaction. */
        fun start(target: EnrolTarget, device: ChainDevice, crypto: PlaneRootCrypto): Pair<EnrolNew, EnrolMessage> =
            startWith(target, device, Sas.fresh(crypto), Enrol.transactionId(crypto), crypto)

        /** As [start], with a fixed SAS key and transaction: for the vectors. */
        internal fun startWith(target: EnrolTarget, device: ChainDevice, sas: Sas, txn: String, crypto: PlaneRootCrypto): Pair<EnrolNew, EnrolMessage> {
            try {
                // Either kind of plane ID: set up by hand (fp_) or from its owner's kit (fk_), as every hosted one is.
                if (!PlaneRoot.isPlaneId(target.plane) || !DeviceChain.isId(target.root, "fr_") || !DeviceChain.isPerson(target.person)) {
                    throw Enrol.end("fleetlayer.bad_link", "that isn't a plane, a root and a person a chain can name")
                }
                Enrol.deviceOk(device, crypto)
            } catch (e: EnrolEnded) {
                sas.wipe()
                throw e
            }
            val start = EnrolMessage.Start(
                txn, device.key.kid, Enrol.METHOD, listOf(Enrol.KEY_AGREEMENT), listOf(Enrol.HASH), listOf(Enrol.MAC),
                listOf(Enrol.SAS_METHOD), device,
            )
            return EnrolNew(target, start, sas, crypto) to start
        }
    }
}

/** The existing device's side: it never shows its own numbers, only the confirmation once the typed ones match. */
class EnrolExisting private constructor(
    private val person: String,
    private val own: PlaneRootAdmin,
    val start: EnrolMessage.Start,
    private val sas: Sas,
    private val crypto: PlaneRootCrypto,
) : EnrolSide() {
    private var est: SasEstablished? = null
    private var theirSasKey: String? = null
    private var numbers: List<Int>? = null
    private var typedOk = false
    private var macsOk = false
    private var sent: ChainDraft? = null

    val transactionId: String get() = start.transactionId

    /** What to ask the person before they type the numbers: the device the start would add. */
    val asks: ChainDevice get() = start.device

    /** Whether both halves are done: the numbers matched and N's MACs checked. */
    val verified: Boolean get() = typedOk && macsOk && !ended

    private val me get() = SasDevice(person, own.kid)
    private val n get() = SasDevice(person, start.fromDevice)

    override fun wipe() {
        numbers = null
        sas.wipe()
        est?.wipe()
    }

    /** N's SAS key: answers with E's. E works out the numbers and keeps them to itself. */
    fun theirKey(k: EnrolMessage.Key): EnrolMessage = latched {
        if (est != null || k.transactionId != transactionId) throw Enrol.unexpected("a key out of turn")
        val mine = sas.publicB64
        val e = sas.agree(k.key)
        est = e
        theirSasKey = k.key
        numbers = e.decimals(Sas.sasInfo(n, k.key, me, mine, transactionId))
        EnrolMessage.Key(transactionId, mine)
    }

    /**
     * The numbers the person typed. One try: a mismatch ends it ([Enrol.MISMATCH]). A match gives the confirmation to
     * show ([Enrol.showConfirmation]), which the person types on the new device.
     */
    fun typed(typed: List<Int>): Int = latched {
        val want = numbers ?: throw Enrol.unexpected("numbers out of turn")
        numbers = null
        var diff = if (typed.size == want.size) 0 else 1
        for (i in want.indices) diff = diff or (want[i] xor (typed.getOrNull(i) ?: -1))
        if (diff != 0) throw Enrol.end("m.mismatched_sas", Enrol.MISMATCH)
        typedOk = true
        val e = est
        val theirs = theirSasKey
        if (e == null || theirs == null) throw Enrol.unexpected("no keys")
        Enrol.confirmation(e, Sas.sasInfo(n, theirs, me, sas.publicB64, transactionId))
    }

    /** N's MACs over its device's keys, sent once the person typed the confirmation there: checked, and answered with E's. */
    fun theirMacs(m: EnrolMessage.Mac): EnrolMessage = latched {
        if (!typedOk || macsOk || m.transactionId != transactionId) throw Enrol.unexpected("MACs out of turn")
        val e = est ?: throw Enrol.unexpected("no keys")
        if (theirSasKey == null) throw Enrol.unexpected("no keys")
        if (!Enrol.macsCheck(e, m, Enrol.deviceKeys(start.device), n, me, transactionId)) {
            throw Enrol.end("m.key_mismatch", "the new device's MACs don't check: nothing was added. Start again")
        }
        val reply = Enrol.macs(e, listOf(own), me, n, transactionId)
        macsOk = true
        // Nothing after the MACs needs the shared secret.
        e.wipe()
        reply
    }

    /** The link adding exactly the device N's MACs covered, after `head` (P's chain as this device checked it). */
    fun link(head: ChainState, at: Long): EnrolMessage = latched {
        if (!verified || sent != null) throw Enrol.unexpected("a link before both devices checked")
        if (head.owner != ChainOwner.Person(person) || head.device(own.kid) == null) {
            throw Enrol.end("fleetlayer.bad_link", "this device isn't on that person's chain")
        }
        val d = ChainDraft(
            plane = head.plane, root = head.root, owner = head.owner, chain = head.chain, seq = head.seq + 1, prev = head.hash,
            at = at, op = ChainOp.Add(start.device), by = ChainBy.Device(own.kid),
        )
        sent = d
        EnrolMessage.Link(transactionId, d)
    }

    /** N's proof over the link: checked with N's own keys, then E signs it. The link to give to the plane. */
    suspend fun proved(p: EnrolMessage.Proof, sign: EnrolSigner): ChainLink {
        val (d, proof, loginProof) = latched {
            if (p.transactionId != transactionId) throw Enrol.unexpected("a proof for another enrolment")
            val d = sent ?: throw Enrol.unexpected("a proof before the link")
            sent = null
            val bytes = d.bytes
            fun bad(): Nothing = throw Enrol.end("fleetlayer.bad_link", "the new device's proof doesn't check: nothing was added. Start again")
            // Kept as this device encodes it, never the other device's spelling of the same bytes.
            fun verified(key: PlaneRootAdmin, sig: String) = try {
                val raw = PlaneRoot.unbase64url(sig) ?: bad()
                key.verifies(crypto, bytes, raw)
                PlaneRoot.base64url(raw)
            } catch (_: PlaneRootProblem) {
                bad()
            }
            val proof = verified(start.device.key, p.proof)
            val login = start.device.login
            val loginProof = when {
                login == null && p.loginProof == null -> null
                login != null && p.loginProof != null -> verified(login, p.loginProof)
                else -> bad()
            }
            Triple(d, proof, loginProof)
        }
        val sig = signed(sign, d.bytes, "this device's key can't sign that")
        return ChainLink(d, PlaneRoot.base64url(sig), proof, loginProof)
    }

    companion object {
        /**
         * N's start, for `person`'s chain, on which `own` is this device's signing key. Only exactly our choices, and a
         * device a chain can take. Answers with E's accept; show [asks] before going on.
         */
        fun started(person: String, own: PlaneRootAdmin, s: EnrolMessage.Start, crypto: PlaneRootCrypto): Pair<EnrolExisting, EnrolMessage> =
            startedWith(person, own, s, Sas.fresh(crypto), crypto)

        /** As [started], with a fixed SAS key: for the vectors. */
        internal fun startedWith(person: String, own: PlaneRootAdmin, s: EnrolMessage.Start, sas: Sas, crypto: PlaneRootCrypto): Pair<EnrolExisting, EnrolMessage> {
            try {
                if (s.method != Enrol.METHOD || !Enrol.one(s.keyAgreementProtocols, Enrol.KEY_AGREEMENT) || !Enrol.one(s.hashes, Enrol.HASH) ||
                    !Enrol.one(s.messageAuthenticationCodes, Enrol.MAC) || !Enrol.one(s.shortAuthenticationString, Enrol.SAS_METHOD)
                ) {
                    throw Enrol.unknownMethod()
                }
                if (!Enrol.transactionOk(s.transactionId) || s.fromDevice != s.device.key.kid || !Enrol.deviceIdOk(s.fromDevice)) {
                    throw Enrol.unexpected("a start that isn't well formed")
                }
                if (!DeviceChain.isPerson(person)) throw Enrol.end("fleetlayer.bad_link", "that isn't a person a chain can name")
                Enrol.deviceOk(s.device, crypto)
                if (s.device.key == own) throw Enrol.unexpected("a start from this very device")
            } catch (e: EnrolEnded) {
                sas.wipe()
                throw e
            }
            val commitment = try {
                Sas.commitment(sas.publicB64, Enrol.startCanonical(s))
            } catch (_: SasProblem) {
                sas.wipe()
                throw Enrol.unexpected("a start that isn't well formed")
            }
            val accept = EnrolMessage.Accept(
                s.transactionId, own.kid, Enrol.METHOD, Enrol.KEY_AGREEMENT, Enrol.HASH, Enrol.MAC, listOf(Enrol.SAS_METHOD),
                commitment, own,
            )
            return EnrolExisting(person, own, s, sas, crypto) to accept
        }
    }
}
