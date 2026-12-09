package ai.fleetlayer.mobile.core

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.serialization.json.Json

/** Questions an agent asks without stopping (sc-10287): read from a session's meta, answered in the forms API's shape. */
class FormTests {
    private fun session(meta: String): Session =
        Session.fromJson(Json.parseToJsonElement("""{"node":"server","sessionId":"docs-1","meta":{"tab":"docs","status":"working",$meta}}"""))

    @Test
    fun aSessionsFormsAreReadOldestFirstAndOneThatCantBeReadDoesntHideTheOthers() {
        val s = session(
            """"forms":[
              {"id":"f-1","version":2,"plugin":"questions","title":"Before I publish","topic":"docs","to":"sam","askedAt":"2026-12-06T01:00:00Z",
               "questions":[
                 {"header":"Lead with","question":"Which setup first?","kind":"one","recommended":1,
                  "options":[{"label":"Mac","description":"Five minutes"},{"label":"Server","preview":"fleetlayer up"}]},
                 {"question":"Which ones?","kind":"many","other":false,"options":[{"label":"A"},{"label":"B"}]},
                 {"question":"Ship it?","kind":"yesNo"},
                 {"question":"Anything else?","kind":"text"},
                 {"question":"Create the key","kind":"done","options":[{"label":"Done"}]}]},
              {"version":1,"questions":[]},
              {"id":"f-2","version":1,"questions":[{"question":"A kind from later","kind":"rank","options":[{"label":"X"}]}]}
            ]""",
        )
        val forms = s.forms!!
        assertEquals(listOf("f-1", "f-2"), forms.map { it.id })
        val f = forms[0]
        assertEquals(2, f.version)
        assertEquals("sam", f.to)
        assertEquals(listOf(SessionForm.Kind.ONE, SessionForm.Kind.MANY, SessionForm.Kind.YES_NO, SessionForm.Kind.TEXT, SessionForm.Kind.DONE), f.questions.map { it.kind })
        assertEquals(listOf("Done"), f.questions[4].choices.map { it.label })
        assertEquals(1, f.questions[0].recommended)
        assertEquals("fleetlayer up", f.questions[0].options[1].preview)
        // Words are on unless the form says otherwise; a text question always takes them.
        assertTrue(f.questions[0].takesWords)
        assertFalse(f.questions[1].takesWords)
        assertTrue(f.questions[3].takesWords)
        // A yes-or-no question with no options listed offers Yes and No; a text question offers none.
        assertEquals(listOf("Yes", "No"), f.questions[2].choices.map { it.label })
        assertEquals(emptyList(), f.questions[3].choices)
        assertEquals(SessionForm.Kind.ONE, forms[1].questions[0].kind)
        assertNull(session("\"forms\":[]").forms)
        assertNull(session("\"forms\":\"nonsense\"").forms)
    }

    @Test
    fun aFormAddressedToSomeoneElseIsntThisPersons() {
        val f = SessionForm("f-1", 1, to = "dana")
        assertFalse(f.forPerson("sam"))
        assertTrue(f.forPerson("dana"))
        assertTrue(SessionForm("f-2", 1).forPerson("sam"))
    }

    @Test
    fun aFormIsFilledInAsAPromptAndAnsweredInTheFormsShape() {
        val f = SessionForm(
            "f-1", 3,
            questions = listOf(
                SessionForm.Question(question = "One", options = listOf(SessionForm.Option("a"), SessionForm.Option("b"))),
                SessionForm.Question(question = "Many", kind = SessionForm.Kind.MANY, other = false, options = listOf(SessionForm.Option("a"), SessionForm.Option("b"))),
                SessionForm.Question(question = "Words", kind = SessionForm.Kind.TEXT),
            ),
        )
        val prompt = f.asPrompt()
        assertEquals(BlockedPrompt.Kind.QUESTION, prompt.kind)
        // Options keep their place in the form as their number; "write your own" is never one of them.
        assertEquals(listOf(0, 1), prompt.questions[0].options.map { it.n })
        assertEquals(SessionForm.WORDS, prompt.questions[0].other)
        assertEquals(true, prompt.questions[1].multiSelect)
        assertNull(prompt.questions[1].other)
        assertEquals(SessionForm.WORDS, prompt.questions[2].other)

        val answers = f.answers(listOf(PromptAnswer(pick = 1), PromptAnswer(picks = listOf(0, 1)), PromptAnswer(text = "  Keep it short ")))
        assertEquals(listOf(FormAnswer(chosen = listOf(1)), FormAnswer(chosen = listOf(0, 1)), FormAnswer(text = "Keep it short")), answers)
        assertEquals("""{"chosen":[1]}""", answers[0].toJson().toString())
        assertEquals("""{"text":"Keep it short"}""", answers[2].toJson().toString())

        val body = APIRequest.answerForm("docs@server", "f-1", 3, answers).body!!.decodeToString()
        assertEquals(
            """{"answers":[{"chosen":[1]},{"chosen":[0,1]},{"text":"Keep it short"}],"formId":"f-1","to":"docs@server","version":3}""",
            body,
        )
    }

    @Test
    fun aKeptAnswerIsSavedAndReadBack() {
        val kept = QueuedFormAnswer("docs@server", "f-1", 3, listOf(FormAnswer(chosen = listOf(0, 2), text = "And docs"), FormAnswer(text = "No")))
        assertEquals(kept, QueuedFormAnswer.fromJson(Json.parseToJsonElement(kept.toJson().toString())))
        assertEquals("docs@server/f-1/3", kept.key)
    }

    @Test
    fun whatBecameOfAnAnswerIsRead() {
        fun acted(json: String) = FormActed.fromJson(Json.parseToJsonElement(json))
        assertTrue(acted("""{"node":"server","sessionId":"docs-1","done":"taken","form":{"taken":true}}""").taken)
        val first = acted("""{"done":"refused","form":{"taken":false,"reason":"answered","answeredBy":{"person":"dana","from":"Dana's iPhone","at":"2026-12-06T01:00:00Z"}}}""")
        assertFalse(first.taken)
        assertEquals("dana", first.answeredBy)
        assertEquals("Dana's iPhone", first.answeredFrom)
        assertEquals("version", acted("""{"done":"refused","form":{"taken":false,"reason":"version"}}""").reason)
        // A reply with no form still says whether it was taken.
        assertTrue(acted("""{"done":"taken"}""").taken)
        assertNull(acted("""{"done":"taken"}""").note)
        assertEquals("dismissed", acted("""{"done":"refused","form":{"taken":false,"reason":"dismissed"}}""").reason)
        // An answer to an ended session's question says what became of the session.
        val resumed = acted("""{"done":"taken","form":{"taken":true,"note":"Its session had ended: answering resumed it (docs@server)."}}""")
        assertTrue(resumed.taken)
        assertEquals("Its session had ended: answering resumed it (docs@server).", resumed.note)
        assertNull(acted("""{"done":"taken","form":{"taken":true,"note":"  "}}""").note)
    }

    @Test
    fun aDismissalIsSentAndKeptWithNoAnswers() {
        val body = APIRequest.answerForm("docs@server", "f-1", 3, emptyList(), dismiss = true).body!!.decodeToString()
        assertEquals("""{"answers":[],"dismiss":true,"formId":"f-1","to":"docs@server","version":3}""", body)
        // An answer never says dismiss.
        assertFalse(APIRequest.answerForm("docs@server", "f-1", 3, emptyList()).body!!.decodeToString().contains("dismiss"))

        val kept = QueuedFormAnswer("docs@server", "f-1", 3, emptyList(), dismiss = true)
        assertEquals(kept, QueuedFormAnswer.fromJson(Json.parseToJsonElement(kept.toJson().toString())))
        // One kept by an older version, with no dismiss, reads as an answer.
        assertFalse(QueuedFormAnswer.fromJson(Json.parseToJsonElement("""{"to":"a@b","formId":"f","version":1,"answers":[]}""")).dismiss)
    }

    @Test
    fun anEndedSessionsQuestionsAreReadAndItsCardSaysAnsweringResumesIt() {
        val ended = Session.fromJson(
            Json.parseToJsonElement(
                """{"node":"server","sessionId":"docs-1","ended":"2026-12-08T01:00:00Z","meta":{"tab":"docs","running":false,
                   "forms":[{"id":"f-1","version":1,"questions":[{"question":"Ship it?","kind":"yesNo"}]}]}}""",
            ),
        )
        assertTrue(ended.ended)
        assertFalse(ended.running)
        assertEquals(listOf("f-1"), ended.forms?.map { it.id })
        assertEquals("This session has ended: answering resumes it.", formSessionMark(ended))
        val running = session(""""forms":[{"id":"f-1","version":1,"questions":[]}]""")
        assertFalse(running.ended)
        assertNull(formSessionMark(running))
    }

    /** A lone step is answered in one tap (Nathan, 8 Dec, q_37): Done, or only a note saying what's in the way. */
    @Test
    fun aLoneStepIsAnsweredWithDoneOrANote() {
        val step = SessionForm("q_7", 1, questions = listOf(SessionForm.Question(question = "Create the key", kind = SessionForm.Kind.DONE)))
        assertTrue(step.oneClick)
        assertEquals(listOf(FormAnswer(chosen = listOf(0))), step.stepAnswers())
        assertEquals(listOf(FormAnswer(text = "the console is down")), step.stepAnswers("  the console is down "))
        assertEquals(listOf(FormAnswer(chosen = listOf(0))), step.stepAnswers("   "), "a blank note is Done")
        val two = SessionForm("q_8", 1, questions = step.questions + SessionForm.Question(question = "Anything else?", kind = SessionForm.Kind.TEXT))
        assertFalse(two.oneClick, "in a form of several, Done is a box to tick")
    }
}
