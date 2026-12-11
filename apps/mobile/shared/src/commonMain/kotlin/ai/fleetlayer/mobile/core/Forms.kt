package ai.fleetlayer.mobile.core

import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonPrimitive

/**
 * Questions an agent put to a person on its session without stopping (sc-10149, sc-10287): a session's meta carries
 * them as `forms`, oldest first. The session keeps working while one waits; the person answers when they like, and the
 * answer reaches the agent as a message. A question outlives its session: it stays until the agent withdraws it or the
 * person answers or dismisses it, and answering one whose session has ended resumes the session with the answer.
 */
data class SessionForm(
    val id: String,
    /** Goes up when the agent replaces the question: an answer names the one it was given to. */
    val version: Int,
    val plugin: String? = null,
    val title: String? = null,
    val topic: String? = null,
    val priority: String? = null,
    /** The handle of the one person who may answer; null: anyone who may answer the session's prompts. */
    val to: String? = null,
    val askedAt: String? = null,
    val expiresAt: String? = null,
    val questions: List<Question> = emptyList(),
) {
    enum class Kind(val raw: String) {
        ONE("one"), MANY("many"), YES_NO("yesNo"), TEXT("text"),

        /** A step the person does (sc-10984): Done, or their own words instead (a lone step is one tap: [oneClick]). */
        DONE("done");

        companion object {
            /** A kind this version doesn't know reads as a single choice, which every answer form can give: an app
             * from before [DONE] shows a step as a choice of Done, or words in its place. */
            fun of(raw: String?): Kind = entries.firstOrNull { it.raw == raw } ?: ONE
        }
    }

    data class Option(val label: String, val description: String? = null, val preview: String? = null)

    data class Question(
        val header: String? = null,
        val question: String,
        val kind: Kind = Kind.ONE,
        val options: List<Option> = emptyList(),
        /** The option the agent recommends, by its place in [options]. */
        val recommended: Int? = null,
    ) {
        /** What's offered to choose from: a yes-or-no question's Yes and No when the form didn't list them; a step's Done. */
        val choices: List<Option>
            get() = when {
                kind == Kind.TEXT -> emptyList()
                kind == Kind.YES_NO && options.isEmpty() -> listOf(Option("Yes"), Option("No"))
                kind == Kind.DONE -> listOf(Option("Done"))
                else -> options
            }
    }

    /**
     * One step for the person and nothing else (Nathan, 8 Dec, q_37): answered with one tap on Done, with words or
     * without, or with words alone. A form of several questions ticks a step's Done like any other box.
     */
    val oneClick: Boolean get() = questions.size == 1 && questions[0].kind == Kind.DONE

    /**
     * A one-click step's answers: Done, with the person's words when they wrote any, or (Send, [done] false) their
     * words alone. Blank words are no words, so Send with none is Done.
     */
    fun stepAnswers(note: String? = null, done: Boolean = true): List<FormAnswer> {
        val words = note?.trim()?.ifEmpty { null }
        return listOf(FormAnswer(chosen = if (done || words == null) listOf(0) else null, text = words))
    }

    /** Whether this person may answer it: it names nobody, or names them. */
    fun forPerson(handle: String?): Boolean = to == null || handle == null || to == handle

    /**
     * The form as a question prompt, so the chat shows and fills it in as it does a blocked session's questions. Options
     * keep their place in the form as their number; words come from the field beside them.
     */
    fun asPrompt(): BlockedPrompt = BlockedPrompt(
        id = "form:$id",
        kind = BlockedPrompt.Kind.QUESTION,
        questions = questions.map { q ->
            BlockedPrompt.Question(
                header = q.header,
                question = q.question,
                // A step's Done is a box to tick, then send, with words beside it: a pick-any of one.
                multiSelect = q.kind == Kind.MANY || q.kind == Kind.DONE,
                options = q.choices.mapIndexed { i, o -> BlockedPrompt.Option(i, o.label, o.description, o.preview) },
                // Every question takes words (Nathan, 9 Dec): they're how the person redirects the agent.
                other = WORDS,
            )
        },
    )

    /** The answers to send, one per question in order, from what the prompt's card gathered. */
    fun answers(given: List<PromptAnswer>): List<FormAnswer> = given.map { a ->
        FormAnswer(chosen = a.picks ?: a.pick?.let { listOf(it) }, text = a.text?.trim()?.ifEmpty { null })
    }

    companion object {
        /** The number the prompt shape gives "write your own": never one of the form's options. */
        const val WORDS = -1

        fun fromJson(json: JsonElement): SessionForm {
            val o = json.asObject()
            return SessionForm(
                id = o.required("id") { it.asString() },
                version = o.optional("version") { it.asInt() } ?: 0,
                plugin = lenient { o.optional("plugin") { it.asString() } },
                title = lenient { o.optional("title") { it.asString() } }?.takeIf { it.isNotBlank() },
                topic = lenient { o.optional("topic") { it.asString() } }?.takeIf { it.isNotBlank() },
                priority = lenient { o.optional("priority") { it.asString() } },
                to = lenient { o.optional("to") { it.asString() } }?.takeIf { it.isNotBlank() },
                askedAt = lenient { o.optional("askedAt") { it.asString() } },
                expiresAt = lenient { o.optional("expiresAt") { it.asString() } },
                questions = o.optional("questions") { list -> list.asList { questionFromJson(it) } } ?: emptyList(),
            )
        }

        private fun questionFromJson(json: JsonElement): Question {
            val o = json.asObject()
            return Question(
                header = lenient { o.optional("header") { it.asString() } }?.takeIf { it.isNotBlank() },
                question = o.required("question") { it.asString() },
                kind = Kind.of(lenient { o.optional("kind") { it.asString() } }),
                options = o.optional("options") { list ->
                    list.asList { op ->
                        val p = op.asObject()
                        Option(
                            label = p.required("label") { it.asString() },
                            description = lenient { p.optional("description") { it.asString() } }?.takeIf { it.isNotBlank() },
                            preview = lenient { p.optional("preview") { it.asString() } }?.takeIf { it.isNotBlank() },
                        )
                    }
                } ?: emptyList(),
                recommended = lenient { o.optional("recommended") { it.asInt() } },
            )
        }
    }
}

/**
 * One question's answer: the options chosen, by their place in the form, and the person's own words; or, as it's sent
 * to a machine that takes sealed messages, the words and the same choice sealed to it (`sealed`, sc-12477), never kept.
 */
data class FormAnswer(val chosen: List<Int>? = null, val text: String? = null, val sealed: String? = null) {
    fun toJson(): JsonElement = jsonObjectOf("chosen" to chosen.jsonNumbers, "text" to text.json, "sealed" to sealed.json)

    companion object {
        fun fromJson(json: JsonElement): FormAnswer {
            val o = json.asObject()
            return FormAnswer(
                chosen = lenient { o.optional("chosen") { list -> list.asList { it.asInt() } } },
                text = lenient { o.optional("text") { it.asString() } },
            )
        }
    }
}

/**
 * An answer kept on the phone until it reaches its session: there was no connection when it was sent. It names the
 * form's version, so sending it again can never answer a question the agent has since changed. A dismissal is kept the
 * same way, with no answers.
 */
data class QueuedFormAnswer(val to: String, val formId: String, val version: Int, val answers: List<FormAnswer>, val dismiss: Boolean = false) {
    val key: String get() = formKey(to, formId, version)

    fun toJson(): JsonElement = jsonObjectOf(
        "to" to to.json,
        "formId" to formId.json,
        "version" to JsonPrimitive(version),
        "answers" to formAnswersJson(answers),
        "dismiss" to (if (dismiss) JsonPrimitive(true) else null),
    )

    companion object {
        fun fromJson(json: JsonElement): QueuedFormAnswer {
            val o = json.asObject()
            return QueuedFormAnswer(
                to = o.required("to") { it.asString() },
                formId = o.required("formId") { it.asString() },
                version = o.required("version") { it.asInt() },
                answers = o.required("answers") { list -> list.asList { FormAnswer.fromJson(it) } },
                dismiss = lenient { o.optional("dismiss") { it.asBoolean() } } ?: false,
            )
        }
    }
}

/** One version of one form on one session, as the phone keeps track of its answer. */
fun formKey(to: String, formId: String, version: Int): String = "$to/$formId/$version"

/**
 * What became of an answer or a dismissal: taken, or refused with why (someone answered first, a newer version,
 * withdrawn, dismissed, gone). [note] is a sentence for the person about a taken answer: its session had ended, and
 * answering resumed it, or couldn't and the answer is kept.
 */
data class FormActed(
    val taken: Boolean,
    val reason: String? = null,
    val answeredBy: String? = null,
    val answeredFrom: String? = null,
    val note: String? = null,
) {
    companion object {
        fun fromJson(json: JsonElement): FormActed {
            val o = json.asObject()
            val form = lenient { o.optional("form") { it.asObject() } }
            val by = form?.let { f -> lenient { f.optional("answeredBy") { it.asObject() } } }
            return FormActed(
                taken = form?.let { f -> lenient { f.optional("taken") { it.asBoolean() } } } ?: (lenient { o.optional("done") { it.asString() } } == "taken"),
                reason = form?.let { f -> lenient { f.optional("reason") { it.asString() } } },
                answeredBy = by?.let { b -> lenient { b.optional("person") { it.asString() } } },
                answeredFrom = by?.let { b -> lenient { b.optional("from") { it.asString() } } },
                note = form?.let { f -> lenient { f.optional("note") { it.asString() } } }?.takeIf { it.isNotBlank() },
            )
        }
    }
}

/**
 * What a question's card says about its session, when there's something to say: its session has ended (its questions
 * outlive it), and an answer starts it again.
 */
fun formSessionMark(session: Session): String? = if (session.ended) FORM_ENDED_MARK else null

const val FORM_ENDED_MARK = "This session has ended: answering resumes it."

internal fun formAnswersJson(answers: List<FormAnswer>): JsonElement = JsonArray(answers.map { it.toJson() })
