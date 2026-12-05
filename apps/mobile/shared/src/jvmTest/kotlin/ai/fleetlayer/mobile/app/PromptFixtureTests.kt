package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.BlockedPrompt
import ai.fleetlayer.mobile.core.PromptAnswer
import ai.fleetlayer.mobile.core.readJson
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue

/**
 * Every prompt form Claude Code shows (plugins/claude-code/fixtures/prompts, read off 2.1.337 with made-up words), as
 * the phone answers it: the card gives exactly the answers the node turns into keys, and never offers what the node
 * refuses (words where there's no "Type something", words on a permission prompt other than its "No, and tell Claude").
 * The plugin tests the hooks and the node its keys against the same files.
 */
class PromptFixtureTests {
    /** Mounted there in the test container (scripts/on-dev, mobile.yml), else beside the app in the repository. */
    private val dir = listOf(File("/prompt-fixtures"), File("../../../plugins/claude-code/fixtures/prompts")).firstOrNull { it.isDirectory }
        ?: File("../../../plugins/claude-code/fixtures/prompts")

    private fun answer(o: JsonObject) = PromptAnswer(
        pick = o["pick"]?.jsonPrimitive?.int,
        picks = o["picks"]?.jsonArray?.map { it.jsonPrimitive.int },
        text = o["text"]?.jsonPrimitive?.contentOrNull,
    )

    /** The menu a permission or plan screen shows, as the node reads it into the prompt's options. */
    private fun menu(screen: String): List<BlockedPrompt.Option> = screen.lines().mapNotNull { line ->
        Regex("""^\s*(?:❯\s*)?(\d+)\. (.+)$""").find(line)?.let { BlockedPrompt.Option(it.groupValues[1].toInt(), it.groupValues[2].trim()) }
    }

    @Test
    fun everyPromptFormIsAnsweredAsTheNodeTakesIt() {
        val files = dir.listFiles { f -> f.name.endsWith(".json") }.orEmpty()
        assertTrue(files.size >= 8, "the fixtures are read from ${dir.absolutePath}")
        for (file in files) {
            val f = readJson(file.readText()) { it.jsonObject }
            val prompt = readJson(JsonObject(f.getValue("prompt").jsonObject + ("id" to JsonPrimitive("p"))).toString()) { BlockedPrompt.fromJson(it) }
                .let { p -> if (p.kind == BlockedPrompt.Kind.QUESTION) p else p.copy(options = menu(f.getValue("screen").jsonPrimitive.content)) }
            for (case in f.getValue("answers").jsonArray.map { it.jsonObject }) {
                val answers = case.getValue("answers").jsonArray.map { answer(it.jsonObject) }
                val accepted = case["keys"] is JsonArray
                val why = case["refused"]?.jsonPrimitive?.content
                val name = "${file.name} $answers"
                when (prompt.kind) {
                    BlockedPrompt.Kind.QUESTION -> {
                        val form = PromptForm(prompt)
                        if (accepted) {
                            answers.forEachIndexed { q, a ->
                                a.pick?.let { form.tap(q, it) }
                                a.picks?.forEach { form.tap(q, it) }
                                a.text?.let { form.type(q, it) }
                            }
                            assertEquals(answers, form.answers(), name)
                        } else if (why == "no-text") {
                            answers.forEachIndexed { q, a ->
                                if (a.text == null) return@forEachIndexed
                                assertFalse(form.offersOther(q), name)
                                form.type(q, a.text!!)
                                assertNull(form.answer(q), name)
                            }
                        } else if (why == "range") {
                            // A number the node refuses is never a button.
                            answers.forEachIndexed { q, a ->
                                val offered = form.options(q).map { it.n }
                                (listOfNotNull(a.pick) + a.picks.orEmpty())
                                    .filter { n -> prompt.questions[q].options.none { it.n == n } }
                                    .forEach { assertFalse(it in offered, name) }
                            }
                        } else if (why == "count") {
                            // One answer per question, never another count: nothing goes until each has one.
                            answers.forEachIndexed { q, a -> if (q < form.questions.size) a.pick?.let { form.tap(q, it) } }
                            assertTrue(form.answers()?.size != answers.size, name)
                        }
                    }
                    else -> {
                        val words = answers.singleOrNull()?.text ?: continue
                        val form = PromptForm(prompt)
                        val takes = prompt.options.firstOrNull { it.takesFeedback || it.refusesWithWords }
                        if (prompt.kind == BlockedPrompt.Kind.PLAN) {
                            assertTrue(accepted, name)
                            form.askWords(takes!!)
                            form.words = words
                            assertEquals(PromptAnswer(text = words) to null, form.wordsAnswer(), name)
                        } else {
                            // The node takes no words on a permission prompt: the app picks the refusal and sends the
                            // words after it as a message, or offers no words at all.
                            assertFalse(accepted, name)
                            if (takes != null) {
                                assertTrue(takes.refusesWithWords, name)
                                form.askWords(takes)
                                form.words = words
                                assertEquals(PromptAnswer(pick = takes.n) to words, form.wordsAnswer(), name)
                            }
                        }
                    }
                }
            }
        }
    }
}
