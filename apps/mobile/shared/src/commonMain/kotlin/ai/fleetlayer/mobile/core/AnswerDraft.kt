package ai.fleetlayer.mobile.core

import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.longOrNull

/**
 * What the person has typed and chosen in a question in Needs you, kept on this phone as they go (sc-12201, the phone's
 * half of sc-12196): by the question whatever its version, so leaving, a restart or a new version of the question
 * (`fleetlayer ask --replaces`) never loses it. Kept only once there are words, as the dashboard keeps its drafts.
 *
 * It also keeps what the question asked and who asked it, so that when the question is withdrawn under the person its
 * card can stay with their words (Send it to the session as a message, Copy, Discard) after the question is gone.
 */
data class AnswerDraft(
    /** The Needs you item's ID, which a new version of the question keeps. */
    val id: String,
    val title: String,
    /** The session that asked, as `<tab>@<node>`. */
    val asker: String,
    /** Its session's ID in the fleet (`<sessionId>@<node>`), for finding it to send the words. */
    val sessionId: String? = null,
    /** Each question as it was asked, with the person's answer so far. */
    val questions: List<Asked> = emptyList(),
    /** When it was last typed in, for letting old ones go. */
    val at: Long = 0,
) {
    /** One question: its words, the options by their labels, which were picked (by number), and the words typed. */
    data class Asked(
        val question: String,
        val options: List<Option> = emptyList(),
        val picks: Set<Int> = emptySet(),
        val typed: String? = null,
    ) {
        data class Option(val n: Int, val label: String)

        val picked: List<String> get() = options.filter { it.n in picks }.map { it.label }
    }

    /** The asking session's name, as the person knows it (its tab). */
    val askerName: String get() = asker.substringBefore('@').ifEmpty { asker }

    /** There's something of the person's here worth keeping: words in a box. */
    val hasWords: Boolean get() = questions.any { !it.typed.isNullOrBlank() }

    /** Their answer as words to send or copy: each question and what they gave it, as the dashboard writes it. */
    val text: String
        get() {
            val parts = questions.mapNotNull { q ->
                val said = (q.picked + listOfNotNull(q.typed?.trim()?.ifEmpty { null })).joinToString("\n")
                if (said.isEmpty()) null else if (q.question.isBlank()) said else "${q.question.trim()}\n$said"
            }
            val head = if (title.isBlank()) "My answer to the question you withdrew" else "My answer to \"${title.trim()}\", which you withdrew"
            return "$head:\n\n${parts.joinToString("\n\n")}"
        }

    fun toJson(): JsonObject = JsonObject(
        buildMap {
            put("id", JsonPrimitive(id))
            put("title", JsonPrimitive(title))
            put("asker", JsonPrimitive(asker))
            sessionId?.let { put("sessionId", JsonPrimitive(it)) }
            put("at", JsonPrimitive(at))
            put(
                "questions",
                JsonArray(
                    questions.map { q ->
                        JsonObject(
                            buildMap {
                                put("question", JsonPrimitive(q.question))
                                put("options", JsonArray(q.options.map { JsonObject(mapOf("n" to JsonPrimitive(it.n), "label" to JsonPrimitive(it.label))) }))
                                put("picks", JsonArray(q.picks.sorted().map { JsonPrimitive(it) }))
                                q.typed?.let { put("typed", JsonPrimitive(it)) }
                            },
                        )
                    },
                ),
            )
        },
    )

    companion object {
        /** A kept draft, or null for one this version can't read. */
        fun fromJson(json: JsonElement): AnswerDraft? {
            val o = json as? JsonObject ?: return null
            fun JsonObject.text(key: String) = (this[key] as? JsonPrimitive)?.takeIf { it.isString }?.contentOrNull
            val id = o.text("id") ?: return null
            return AnswerDraft(
                id = id,
                title = o.text("title").orEmpty(),
                asker = o.text("asker").orEmpty(),
                sessionId = o.text("sessionId"),
                at = (o["at"] as? JsonPrimitive)?.longOrNull ?: 0,
                questions = (o["questions"] as? JsonArray).orEmpty().mapNotNull { q ->
                    val p = q as? JsonObject ?: return@mapNotNull null
                    Asked(
                        question = p.text("question").orEmpty(),
                        options = (p["options"] as? JsonArray).orEmpty().mapNotNull { option ->
                            val e = option as? JsonObject ?: return@mapNotNull null
                            val n = (e["n"] as? JsonPrimitive)?.intOrNull ?: return@mapNotNull null
                            Asked.Option(n, e.text("label").orEmpty())
                        },
                        picks = (p["picks"] as? JsonArray).orEmpty().mapNotNull { (it as? JsonPrimitive)?.intOrNull }.toSet(),
                        typed = p.text("typed"),
                    )
                },
            )
        }

        /** The kept drafts (`{"<id>": draft}`), leaving out any this version can't read. */
        fun mapFromJson(json: JsonElement): Map<String, AnswerDraft> =
            (json as? JsonObject).orEmpty().mapNotNull { (key, value) -> fromJson(value)?.let { key to it } }.toMap()

        fun mapToJson(drafts: Map<String, AnswerDraft>): JsonObject = JsonObject(drafts.mapValues { it.value.toJson() })
    }
}
