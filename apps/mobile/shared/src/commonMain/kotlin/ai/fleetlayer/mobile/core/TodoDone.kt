package ai.fleetlayer.mobile.core

import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.longOrNull

/**
 * One thing the person answered, did, decided or dismissed in Needs you, as the control plane keeps it for good
 * (`GET /v1/todo/done`, sc-11953): what was asked and their answer as they saw it, when, from where, and the session
 * that asked. On a control plane that seals what sessions say, the words aren't kept: only the kind, who asked and
 * when (`sealed`).
 */
data class DoneItem(
    /** The row's own ID (`d_…`), for a follow-up. */
    val id: String,
    /** `question`, `task`, `page`, `approval` or `prompt`. */
    val kind: String,
    val title: String? = null,
    /** A form as it was asked, `{from, verb, to, line}` for an approval, or the prompt as shown. */
    val asked: JsonElement = JsonNull,
    /** A form's answers (one per question: `{chosen, text}`), `{approved}`, `{dismissed: true}`, or a prompt's. */
    val answer: JsonElement = JsonNull,
    val answerText: String? = null,
    val doneAt: Long = 0,
    /** `phone`, `dashboard` or `terminal`. */
    val via: String = "",
    val sealed: Boolean = false,
    val node: String = "",
    val sessionId: String = "",
    val sessionName: String = "",
    /** Its session has ended: a follow-up resumes it. */
    val ended: Boolean = false,
    /** What a follow-up's words follow, as the control plane frames one, so a sealed one reads the same (sc-12455). */
    val followUpPrefix: String? = null,
) {
    /** Who asked, as the app names a session's place: `docs on server`. */
    val who: String get() = if (node.isEmpty()) sessionName else "$sessionName on $node"

    /** Its title: the one kept, else what a request asked, else its kind and who asked. */
    val heading: String
        get() = title?.takeIf { it.isNotBlank() }?.lineSequence()?.first { it.isNotBlank() }
            ?: (asked as? JsonObject)?.text("line")?.lineSequence()?.firstOrNull()
            ?: "${kindWord()} from $sessionName"

    private fun kindWord(): String = when (kind) {
        "task", "page" -> "Task"
        "approval" -> "Request"
        else -> "Question"
    }

    /** What the person did, in a word: Answered, Done, Approved, Denied or Dismissed. */
    val outcome: String
        get() {
            val a = answer as? JsonObject
            return when {
                a?.get("dismissed")?.let { (it as? JsonPrimitive)?.booleanOrNull } == true -> "Dismissed"
                a?.get("approved") != null -> if ((a["approved"] as? JsonPrimitive)?.booleanOrNull == true) "Approved" else "Denied"
                kind == "task" || kind == "page" -> "Done"
                else -> "Answered"
            }
        }

    /** Where it was answered, as words after [outcome]: " from your phone", " in a terminal", or nothing. */
    val viaWords: String
        get() = when (via) {
            "phone" -> " from your phone"
            "terminal" -> " in a terminal"
            else -> ""
        }

    /** Each question asked with the options picked and the words typed; or what a request asked. */
    val exchange: List<Exchange>
        get() {
            val questions = ((asked as? JsonObject)?.get("questions") as? JsonArray).orEmpty()
            val answers = answer as? JsonArray
            if (questions.isNotEmpty()) {
                return questions.mapIndexed { i, q ->
                    val question = q as? JsonObject
                    val a = answers?.getOrNull(i) as? JsonObject
                    // A form's answer chooses by `chosen`; a prompt's by `pick` or `picks`.
                    val picked = listOf("chosen", "picks").flatMap { k -> (a?.get(k) as? JsonArray).orEmpty().mapNotNull { (it as? JsonPrimitive)?.longOrNull } } +
                        listOfNotNull((a?.get("pick") as? JsonPrimitive)?.longOrNull)
                    val options = (question?.get("options") as? JsonArray).orEmpty()
                    val labels = picked.mapNotNull { n -> (options.getOrNull(n.toInt()) as? JsonObject)?.text("label") }
                    Exchange(
                        question = question?.text("question").orEmpty(),
                        picked = labels.takeIf { question?.text("kind") != "done" }.orEmpty(),
                        words = a?.text("text")?.trim()?.ifEmpty { null },
                    )
                }
            }
            val line = (asked as? JsonObject)?.text("line") ?: (asked as? JsonPrimitive)?.takeIf { it.isString }?.content
            if (line != null) return listOf(Exchange(line))
            return answerText?.takeIf { it.isNotBlank() }?.let { listOf(Exchange("", words = it)) }.orEmpty()
        }

    /** A question and its answer: the options picked, by their labels, and the words typed. */
    data class Exchange(val question: String, val picked: List<String> = emptyList(), val words: String? = null)

    companion object {
        /** The rows of `GET /v1/todo/done` (`{"items": [...]}`), newest first. One row this version can't read is left out. */
        fun listFromJson(json: JsonElement): List<DoneItem> =
            json.asObject().optional("items") { list -> list.asList { it } }.orEmpty()
                .mapNotNull { lenient { fromJson(it) } }
                .sortedByDescending { it.doneAt }

        fun fromJson(json: JsonElement): DoneItem {
            val o = json.asObject()
            val session = o["session"] as? JsonObject
            val sessionId = session?.text("sessionId").orEmpty()
            return DoneItem(
                id = o.getValue("id").asString(),
                kind = o.text("kind").orEmpty(),
                title = o.text("title"),
                asked = o["asked"] ?: JsonNull,
                answer = o["answer"] ?: JsonNull,
                answerText = o.text("answerText"),
                doneAt = (o["doneAt"] as? JsonPrimitive)?.longOrNull ?: 0,
                via = o.text("via").orEmpty(),
                sealed = (o["sealed"] as? JsonPrimitive)?.booleanOrNull == true,
                node = session?.text("node").orEmpty(),
                sessionId = sessionId,
                // A sealed row has no name (a tab is a name): its session's short ID.
                sessionName = session?.text("name") ?: sessionId.take(8),
                ended = (session?.get("ended") as? JsonPrimitive)?.booleanOrNull == true,
                followUpPrefix = o.text("followUpPrefix"),
            )
        }
    }
}

private fun JsonObject.text(key: String): String? = (this[key] as? JsonPrimitive)?.takeIf { it.isString }?.contentOrNull

/** `GET /v1/todo/done`: the person's newest `limit` rows. */
fun APIRequest.Companion.todoDone(limit: Int): APIRequest = APIRequest(path = "v1/todo/done", query = listOf(QueryItem("limit", limit.toString())))

/** `POST /v1/todo/done/<id>/note`: a follow-up to the session that asked, which resumes it when it has ended. */
fun APIRequest.Companion.todoFollowUp(id: String, text: String, key: String): APIRequest =
    APIRequest(method = "POST", path = "v1/todo/done/$id/note", body = requestBody(jsonObjectOf("text" to text.json, "key" to key.json)))

/**
 * A follow-up written whole and sealed to the session's node (sc-12455): the control plane passes it on unread, under
 * `messageId`, the ID sealed in it. To a session that has ended it answers 409 `ended`, sending nothing.
 */
fun APIRequest.Companion.todoFollowUpSealed(id: String, sealed: String, messageId: String, key: String): APIRequest =
    APIRequest(method = "POST", path = "v1/todo/done/$id/note", body = requestBody(jsonObjectOf("sealed" to sealed.json, "messageId" to messageId.json, "key" to key.json)))

/** The person's newest answered items; null from a control plane that keeps no history (404). */
suspend fun <T : Transport> Client<T>.todoDone(limit: Int = 50): List<DoneItem>? = try {
    get(APIRequest.todoDone(limit)) { DoneItem.listFromJson(it) }
} catch (_: APIError.NotFound) {
    null
}

/** Sends a follow-up; what the control plane said about it, as for any Needs you action. */
suspend fun <T : Transport> Client<T>.followUp(id: String, text: String, key: String): TodoActed = TodoActed.from(raw(APIRequest.todoFollowUp(id, text, key)))
