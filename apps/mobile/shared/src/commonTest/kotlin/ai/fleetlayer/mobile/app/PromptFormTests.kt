package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.BlockedPrompt
import ai.fleetlayer.mobile.core.PromptAnswer
import ai.fleetlayer.mobile.core.SessionForm
import ai.fleetlayer.mobile.core.readJson
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue

class PromptFormTests {
    private fun option(n: Int, label: String) = BlockedPrompt.Option(n, label)

    /** Two questions, as cigen asked: a multiple choice with "Type something", and a single choice with it. */
    private val form = BlockedPrompt(
        id = "toolu_1", kind = BlockedPrompt.Kind.QUESTION,
        questions = listOf(
            BlockedPrompt.Question("Formatters", "Which formatters?", multiSelect = true, options = (1..4).map { option(it, "f$it") } + option(5, "Type something"), other = 5),
            BlockedPrompt.Question("Tool", "Which tool?", multiSelect = false, options = listOf(option(1, "a"), option(2, "b"), option(3, "Type something")), other = 3),
        ),
    )

    @Test
    fun aFormIsSentOnceEveryQuestionHasAnAnswerInOrder() {
        val f = PromptForm(form)
        assertFalse(f.answersOnTap)
        assertEquals(listOf(1, 2, 3, 4), f.options(0).map { it.n }, "Type something isn't a button")
        f.tap(0, 3)
        f.tap(0, 1)
        assertNull(f.answers(), "the second question has no answer yet")
        f.tap(1, 2)
        assertEquals(listOf(PromptAnswer(picks = listOf(1, 3)), PromptAnswer(pick = 2)), f.answers())
        // A second tap turns a multiple choice's option off again; none left is no answer.
        f.tap(0, 1)
        f.tap(0, 3)
        assertFalse(f.complete)
    }

    @Test
    fun typedWordsReplaceASingleChoicesPickAndJoinAMultipleOnes() {
        val f = PromptForm(form)
        assertTrue(f.offersOther(0))
        assertFalse(PromptForm(form, takesOtherOnMultipleChoice = false).offersOther(0), "an older node takes no text there")
        assertTrue(f.offersOther(1))
        // On a multiple choice, words go beside the picks, or alone.
        val multi = PromptForm(form)
        multi.type(0, "black")
        assertEquals(PromptAnswer(text = "black"), multi.answer(0))
        multi.tap(0, 2)
        assertEquals(PromptAnswer(picks = listOf(2), text = "black"), multi.answer(0))
        f.tap(0, 2)
        f.tap(1, 1)
        f.type(1, "  ")
        assertFalse(f.complete, "blank words aren't an answer, and they replace the pick")
        f.type(1, " ruff ")
        assertEquals(listOf(PromptAnswer(picks = listOf(2)), PromptAnswer(text = "ruff")), f.answers())
        // Picking an option again drops the words.
        f.tap(1, 2)
        assertEquals(PromptAnswer(pick = 2), f.answer(1))
        // A node that takes no free text offers none.
        assertFalse(PromptForm(form, takesOther = false).offersOther(1))
    }

    @Test
    fun aSingleQuestionWithOnePickIsAnsweredOnTheTap() {
        val one = form.copy(questions = listOf(form.questions[1]))
        assertTrue(PromptForm(one).answersOnTap)
        assertFalse(PromptForm(form.copy(questions = listOf(form.questions[0]))).answersOnTap, "a multiple choice waits for Done")
    }

    @Test
    fun aPlansFeedbackIsItsAnswerAndAPermissionsRefusalIsAPickThenAMessage() {
        val menu = listOf(option(1, "Yes"), option(2, "Yes, and manually approve edits"), option(3, "Tell Claude what to change"))
        val plan = PromptForm(BlockedPrompt(id = "p", kind = BlockedPrompt.Kind.PLAN, options = menu))
        assertTrue(menu[2].takesFeedback)
        plan.askWords(menu[2])
        assertNull(plan.wordsAnswer(), "no words yet")
        plan.words = "shorter steps"
        assertEquals(PromptAnswer(text = "shorter steps") to null, plan.wordsAnswer())
        plan.askWords(menu[2])
        assertNull(plan.wordsFor, "a second tap closes the field")

        val no = option(3, "No, and tell Claude what to do differently")
        assertTrue(no.refusesWithWords)
        val permission = PromptForm(BlockedPrompt(id = "q", kind = BlockedPrompt.Kind.PERMISSION, options = listOf(option(1, "Yes"), no)))
        permission.askWords(no)
        permission.words = "use the staging server"
        assertEquals(PromptAnswer(pick = 3) to "use the staging server", permission.wordsAnswer())
    }

    @Test
    fun anOptionsPreviewIsRead() {
        val p = readJson(
            """{"id":"t","kind":"question","questions":[{"question":"Which?","options":[{"n":1,"label":"A","preview":"[ a ]"},{"n":2,"label":"B","preview":" "}]}]}""",
        ) { BlockedPrompt.fromJson(it) }
        assertEquals(listOf("[ a ]", null), p.questions[0].options.map { it.preview })
    }

    /** A step in a form of several (sc-10984): one Done box, sent once ticked or with words, and both together. A lone step is one tap ([SessionForm.oneClick]). */
    @Test
    fun aStepIsOneDoneBoxSentTickedWithWordsOrBoth() {
        val step = SessionForm("q_7", 1, questions = listOf(SessionForm.Question(question = "Create the deploy key", kind = SessionForm.Kind.DONE)))
        val f = PromptForm(step.asPrompt())
        assertEquals(listOf("Done"), f.options(0).map { it.label })
        assertTrue(f.isMulti(0), "a box to tick, then send")
        assertFalse(f.answersOnTap)
        assertFalse(f.complete)
        f.tap(0, 0)
        assertEquals(PromptAnswer(picks = listOf(0)), f.answer(0))
        f.type(0, " it's in the vault ")
        assertEquals(PromptAnswer(picks = listOf(0), text = "it's in the vault"), f.answer(0))
        f.tap(0, 0)
        assertEquals(PromptAnswer(text = "it's in the vault"), f.answer(0), "words alone, not ticked")
        assertEquals(listOf(ai.fleetlayer.mobile.core.FormAnswer(text = "it's in the vault")), step.answers(f.answers()!!))
    }
}
