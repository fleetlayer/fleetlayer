package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.BlockedPrompt
import ai.fleetlayer.mobile.core.PromptAnswer
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

/**
 * What the person has chosen so far on a blocked prompt's card: a pick, several picks or typed words for each question
 * of a form, or the words for a plan's "Tell Claude what to change" and a permission prompt's "No, and tell Claude what
 * to do differently". Answers go together, once every question has one, as `fleetlayer session answer` sends them (one
 * per question, in order).
 */
class PromptForm(
    val prompt: BlockedPrompt,
    private val takesOther: Boolean = true,
    private val takesOtherOnMultipleChoice: Boolean = true,
) {
    /** Each question's picked option numbers. */
    private val picks = mutableStateMapOf<Int, Set<Int>>()

    /** Each question's typed words, while its "Type something" is chosen (beside the picks, on a multiple choice). */
    private val typed = mutableStateMapOf<Int, String>()

    /** A plan's or permission prompt's option that takes words, once tapped, and the words. */
    var wordsFor: BlockedPrompt.Option? by mutableStateOf(null)
        private set
    var words by mutableStateOf("")

    val questions: List<BlockedPrompt.Question> get() = prompt.questions

    /** One question with one pick: a tap answers it at once, as in the terminal. */
    val answersOnTap: Boolean get() = questions.size == 1 && questions[0].multiSelect != true

    fun isMulti(q: Int) = questions.getOrNull(q)?.multiSelect == true

    /** The options a question lists as buttons: "Type something" is a field of its own. */
    fun options(q: Int): List<BlockedPrompt.Option> = questions[q].let { question -> question.options.filter { it.n != question.other } }

    /** Whether a question offers typed words: one with "Type something", on a node that takes them there. */
    fun offersOther(q: Int): Boolean =
        takesOther && questions[q].other != null && (!isMulti(q) || takesOtherOnMultipleChoice)

    fun picked(q: Int, option: Int): Boolean = option in picks[q].orEmpty()

    fun typing(q: Int): Boolean = q in typed

    fun typed(q: Int): String = typed[q].orEmpty()

    /** A tap on an option: chooses it (a single choice) or turns it on or off (a multiple choice). */
    fun tap(q: Int, option: Int) {
        if (isMulti(q)) {
            val now = picks[q].orEmpty()
            picks[q] = if (option in now) now - option else now + option
        } else {
            picks[q] = setOf(option)
            typed.remove(q)
        }
    }

    /** Chooses a question's "Type something", or changes its words: in place of the pick of a single choice, beside the
     * picks of a multiple choice. */
    fun type(q: Int, text: String) {
        if (!offersOther(q)) return
        if (!isMulti(q)) picks.remove(q)
        typed[q] = text
    }

    /** Each question's picks, as they stand: for keeping a draft. */
    fun picks(q: Int): Set<Int> = picks[q].orEmpty()

    /**
     * Puts back a kept draft (sc-12201): each question's picks and typed words, by its place. A question that isn't
     * there any more (a new version asked fewer), or an option it no longer has, is left out.
     */
    fun restore(kept: List<Pair<Set<Int>, String?>>) {
        kept.forEachIndexed { q, (p, words) ->
            if (q !in questions.indices) return@forEachIndexed
            val known = questions[q].options.map { it.n }.toSet()
            val still = p.filter { it in known }.toSet()
            if (still.isNotEmpty()) picks[q] = if (isMulti(q)) still else setOf(still.first())
            if (words != null && offersOther(q)) {
                if (!isMulti(q)) picks.remove(q)
                typed[q] = words
            }
        }
    }

    /** One question's answer so far, or null while it has none. */
    fun answer(q: Int): PromptAnswer? {
        val words = typed[q]?.trim()?.ifEmpty { null }
        val p = picks[q].orEmpty().sorted()
        return when {
            isMulti(q) && words != null -> PromptAnswer(picks = p.ifEmpty { null }, text = words)
            isMulti(q) -> if (p.isEmpty()) null else PromptAnswer(picks = p)
            q in typed -> words?.let { PromptAnswer(text = it) }
            p.isEmpty() -> null
            else -> PromptAnswer(pick = p.first())
        }
    }

    val complete: Boolean get() = questions.isNotEmpty() && questions.indices.all { answer(it) != null }

    /** Every question's answer, in order: null until each has one. */
    fun answers(): List<PromptAnswer>? = if (complete) questions.indices.map { answer(it)!! } else null

    /** A tap on a plan's or permission prompt's option that takes words: the field opens (a second tap closes it). */
    fun askWords(option: BlockedPrompt.Option) {
        wordsFor = if (wordsFor == option) null else option
    }

    /**
     * What sending the words does: a plan's feedback is its answer (`{text}`, typed into "Tell Claude what to change");
     * a permission prompt's refusal picks the option, and the words go after it as a message.
     */
    fun wordsAnswer(): Pair<PromptAnswer, String?>? {
        val option = wordsFor ?: return null
        val text = words.trim().ifEmpty { return null }
        return if (prompt.kind == BlockedPrompt.Kind.PLAN) PromptAnswer(text = text) to null else PromptAnswer(pick = option.n) to text
    }
}
