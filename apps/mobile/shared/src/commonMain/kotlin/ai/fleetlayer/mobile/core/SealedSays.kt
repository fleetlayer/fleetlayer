package ai.fleetlayer.mobile.core

import kotlin.io.encoding.Base64
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonPrimitive

// What a person says, sealed to the session's node (sc-10486 stage 3, docs/envelopes.md "People's messages"): signed
// with this phone's messages key, which signs without a prompt and only says, and which the approver key vouched for
// once at the sign-in service. The node opens it, checks the vouch against the approver key itself, and types it; the
// control plane carries it unread. Everything the node checks is built here, the same bytes as
// `fleetlayer_protocol::sealed_say` and `messages_key`.

/** Whether a message goes sealed, how, or why it can't go at all. */
sealed interface Sealing {
    /** Sealed to the session's node: [sealed] is the armored age file the say carries instead of its words. */
    data class Sealed(val sealed: String) : Sealing

    /** In the clear, as before sealing: the node doesn't take sealed messages yet, or this phone can't seal. */
    data object Clear : Sealing

    /** Not now, and never in the clear: [why], in words for the screen. */
    data class Refused(val why: String) : Sealing

    /** Not now: the sign-in service couldn't be reached. Sent again later, still sealed. */
    data class TryLater(val why: String) : Sealing
}

/** Seals an outbox message for its session's node, for each try (a sealed message is good for ten minutes). */
interface SaySealing {
    suspend fun seal(message: OutboxMessage, images: List<SayImage>, files: List<SayFile>): Sealing

    /**
     * An answer to one question of a form on session `to` (`<tab or ID>@<node>`), sealed under `id`
     * ([SealedSays.answerId]) with its words (empty for none) and its chosen options (sc-12477), as [seal] seals a
     * message: the same rules for when it goes clear, is refused or waits.
     */
    suspend fun sealAnswer(to: String, id: String, text: String, chosen: List<Int>): Sealing

    /** What the composer says about a message to `to` (`<tab or ID>@<node>`) before it's sent; never prompts. */
    fun mark(to: String): SealMark = SealMark.Sealed
}

/** What the composer shows about the message being written. */
sealed interface SealMark {
    /** It goes sealed (or the phone will ask once to set that up): nothing to say. */
    data object Sealed : SealMark

    /** It goes in the clear: `node` doesn't take sealed messages yet, or null when it's this phone that can't seal now. */
    data class Clear(val node: String?) : SealMark

    /** It won't be sent: this phone has sealed to `node` before and can't seal to it now. */
    data class Blocked(val node: String) : SealMark
}

object SealedSays {
    /** `SayPlain::KIND`. */
    const val KIND = "fleetlayer.say/1"
    private const val DEVICE_DOMAIN = "fleetlayer-say/device/1\u0000"

    /** `SignedSay::MESSAGES`: the say is signed with the messages key, not the approver key. */
    const val MESSAGES = "messages"

    /** The link capability of a node that takes says signed with a messages key. */
    const val CAPABILITY = "say-messages-key"

    /** Where the person wrote it, for the line a node writes naming them. */
    const val VIA = "the Fleetlayer app"

    /**
     * The say as the node reads it (`SayPlain`, JSON): what the messages key signs. `session` is the session's ID, `id`
     * the outbox message's, `at` Unix milliseconds (the node refuses it ten minutes later).
     */
    fun body(
        node: String,
        session: String,
        id: String,
        person: String,
        at: Long,
        text: String,
        images: List<SayImage>,
        files: List<SayFile>,
    ): String = jsonObjectOf(
        "kind" to KIND.json, "node" to node.json, "session" to session.json, "id" to id.json, "person" to person.json,
        "via" to VIA.json, "at" to at.json, "text" to text.json,
        "images" to images.takeIf { it.isNotEmpty() }?.let { list -> JsonArray(list.map { it.toJson() }) },
        "files" to files.takeIf { it.isNotEmpty() }?.let { list -> JsonArray(list.map { it.toJson() }) },
    ).toString()

    /** `SayPlain::ANSWER_KIND`: a person's answer to one question of a form (sc-12477). */
    const val ANSWER_KIND = "fleetlayer.answer/1"
    private const val ANSWER_ID_DOMAIN = "fleetlayer-answer-id/1\u0000"

    /**
     * The ID an answer to question `question` (from 0) of version `version` of form `formId` is sealed with
     * (`sealed_say::answer_id`): `answer:<form>:<version>:<question>` when that's at most 64 characters with no `/`,
     * otherwise its SHA-256 under the answer ID's domain, in lowercase hex. The node builds it again from the answer.
     */
    fun answerId(formId: String, version: Int, question: Int): String {
        val whole = "answer:$formId:$version:$question"
        if (whole.encodeToByteArray().size <= 64 && '/' !in whole) return whole
        return PlaneRoot.hex(sha256(ANSWER_ID_DOMAIN.encodeToByteArray() + whole.encodeToByteArray()))
    }

    /**
     * An answer as the node reads it (`SayPlain` of [ANSWER_KIND], JSON): its words (maybe none) and its chosen options,
     * which the node holds the plane's copy to, under [answerId].
     */
    fun answerBody(node: String, session: String, id: String, person: String, at: Long, text: String, chosen: List<Int>): String =
        jsonObjectOf(
            "kind" to ANSWER_KIND.json, "node" to node.json, "session" to session.json, "id" to id.json, "person" to person.json,
            "via" to VIA.json, "at" to at.json, "text" to text.json, "chosen" to JsonArray(chosen.map { JsonPrimitive(it) }),
        ).toString()

    /** What the messages key signs for `body`: the say's domain, so it stands for nothing else. */
    fun deviceMessage(body: String): ByteArray = DEVICE_DOMAIN.encodeToByteArray() + body.encodeToByteArray()

    /** The signed say (`SignedSay`), sealed as it is: `sig` is the messages key's DER signature. */
    fun signed(body: String, sig: ByteArray, person: String, approverKey: String): ByteArray = jsonObjectOf(
        "body" to body.json,
        "sig" to PlaneRoot.base64url(sig).json,
        "device" to jsonObjectOf("person" to person.json, "approverKey" to approverKey.json),
        "signedWith" to MESSAGES.json,
    ).toString().encodeToByteArray()
}

/** The approver key's vouch for this phone's messages key (`MessagesKeyAdd`), posted to the sign-in service once. */
object MessagesKeyAdds {
    private const val DOMAIN = "fleetlayer-messages-key/device/1\u0000"

    /** The vouch as JSON bytes, exactly what the approver key signs and the node later checks. */
    fun body(issuer: String, tenant: String, person: String, approverKey: String, messagesKey: ByteArray, at: Long): ByteArray =
        jsonObjectOf(
            "v" to 1.json, "issuer" to issuer.json, "tenant" to tenant.json, "person" to person.json,
            "approverKey" to approverKey.json, "messagesKey" to Base64.Default.encode(messagesKey).json, "at" to at.json,
        ).toString().encodeToByteArray()

    /** What the approver key signs for `body`: its own domain. */
    fun message(body: ByteArray): ByteArray = DOMAIN.encodeToByteArray() + body

    /** `POST /workload/messages_keys`' body. */
    fun request(body: ByteArray, sig: ByteArray): String =
        jsonObjectOf("body" to PlaneRoot.base64url(body).json, "sig" to PlaneRoot.base64url(sig).json).toString()

    /**
     * The messages key `GET /workload/messages_keys/<approver key>` answers for `approverKey`, as standard base64; null
     * when the answer is about another key or unreadable.
     */
    fun kept(answer: String, approverKey: String): String? = lenient {
        readJson(answer) { json ->
            val o = json.asObject()
            val key = o.required("key") { it.asString() }
            o.required("messagesKey") { it.asString() }.takeIf { key == approverKey }
        }
    }
}
