package ai.fleetlayer.mobile.core

import ai.fleetlayer.mobile.app.PromptForm
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.serialization.json.Json

class AnswerDraftTests {
    private val draft = AnswerDraft(
        id = "form:server:docs-1:f-1",
        title = "How should the quick start go?",
        asker = "docs@server",
        sessionId = "s1@server",
        questions = listOf(
            AnswerDraft.Asked("Which setup first?", listOf(AnswerDraft.Asked.Option(0, "Mac"), AnswerDraft.Asked.Option(1, "Server")), picks = setOf(0)),
            AnswerDraft.Asked("Anything else?", typed = "Mention the home server right after it."),
        ),
        at = 1_000,
    )

    @Test
    fun itsWordsReadAsTheDashboardWritesThem() {
        assertEquals(
            "My answer to \"How should the quick start go?\", which you withdrew:\n\n" +
                "Which setup first?\nMac\n\nAnything else?\nMention the home server right after it.",
            draft.text,
        )
        assertEquals("docs", draft.askerName)
        assertTrue(draft.hasWords)
        assertFalse(draft.copy(questions = draft.questions.map { it.copy(typed = "  ") }).hasWords)
    }

    @Test
    fun itIsKeptAndReadBackWhole() {
        val back = AnswerDraft.mapFromJson(Json.parseToJsonElement(AnswerDraft.mapToJson(mapOf(draft.id to draft)).toString()))
        assertEquals(mapOf(draft.id to draft), back)
        // One this version can't read is left out, the rest kept.
        assertEquals(setOf(draft.id), AnswerDraft.mapFromJson(Json.parseToJsonElement("""{"x":{"title":"no id"},"${draft.id}":${draft.toJson()}}""")).keys)
        assertNull(AnswerDraft.fromJson(Json.parseToJsonElement("[]")))
    }

    @Test
    fun aKeptDraftComesBackIntoTheQuestionEvenAfterANewVersion() {
        val form = SessionForm(
            id = "f-1", version = 2,
            questions = listOf(
                SessionForm.Question(question = "Which setup first?", options = listOf(SessionForm.Option("Mac"), SessionForm.Option("Server"))),
                SessionForm.Question(question = "Anything else?", kind = SessionForm.Kind.TEXT),
            ),
        )
        val answers = PromptForm(form.asPrompt())
        // A third question the new version doesn't ask, and an option it no longer has, are left out.
        answers.restore(listOf(setOf(1, 9) to null, emptySet<Int>() to "The server too.", setOf(0) to "gone"))
        assertTrue(answers.picked(0, 1))
        assertFalse(answers.picked(0, 9))
        assertEquals("The server too.", answers.typed(1))
        assertTrue(answers.complete)
    }
}
