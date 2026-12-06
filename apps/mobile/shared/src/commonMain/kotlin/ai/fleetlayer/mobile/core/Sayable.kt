package ai.fleetlayer.mobile.core

/**
 * Why a message can't be said in a session. The control plane checks the same rules; checking here lets the app say
 * so before the message is queued.
 */
sealed interface SayProblem {
    data object Empty : SayProblem

    /** More than [Sayable.MAX_CHARS] characters. */
    data object TooLong : SayProblem

    /** More than [Sayable.MAX_LINES] lines. */
    data object TooManyLines : SayProblem

    /** A character that can't be typed: a control character, or one that reorders or hides text. */
    data object UnsayableCharacter : SayProblem

    /** A line starts with `/` or `!` (a command or a shell line), at this line (from 1). */
    data class CommandLine(val line: Int) : SayProblem
}

object Sayable {
    /**
     * The most characters (code points) a person sends in one message (sc-10555), the same in the pages chat
     * (sc-10554). The control plane takes 12,000 (`SAY_MAX`): the rest is room for what a page's chat puts in front.
     */
    const val MAX_CHARS = 10_000

    /** The most bytes (`SAY_MAX_BYTES`): more than 10,000 code points can take, so never the limit a person meets. */
    const val MAX_BYTES = 48_000
    const val MAX_LINES = 400

    /** From this many characters the count shows above the message box. */
    const val COUNT_FROM = 9_000

    /** The message's length as it's checked: code points of the text as it will be typed. */
    fun length(text: String): Int = codePoints(normal(text))

    /** Characters (code points) in `text` as it is. */
    fun codePoints(text: String): Int {
        var n = 0
        var i = 0
        while (i < text.length) {
            i += charCount(text.codePointAt(i))
            n++
        }
        return n
    }

    /** Whether a message is past what can be sent in one: too many characters or lines. */
    fun overCap(text: String): Boolean {
        val normal = normal(text)
        return codePoints(normal) > MAX_CHARS || normal.encodeToByteArray().size > MAX_BYTES || normal.count { it == '\n' } + 1 > MAX_LINES
    }

    /**
     * What a paste put in, when the message box went from [old] to [new] by putting in at least [SPILL_FROM]
     * characters at one place (replacing what was selected there) and that takes the message past what can be sent:
     * it goes as a file instead (sc-10555). Null for anything else: what's typed, an autocorrection or a short paste
     * past the limit stays in the box, never cut, with the limit shown above it.
     */
    fun spill(old: String, new: String): String? {
        if (new.length - old.length <= 0 || !overCap(new)) return null
        val most = minOf(old.length, new.length)
        var start = 0
        while (start < most && old[start] == new[start]) start++
        var end = 0
        while (end < most - start && old[old.length - 1 - end] == new[new.length - 1 - end]) end++
        return new.substring(start, new.length - end).takeIf { codePoints(it) >= SPILL_FROM }
    }

    /** The shortest paste that goes as a file rather than past the limit: longer than a word or two typed or said. */
    const val SPILL_FROM = 20

    /** The message as it will be typed (line ends made plain, a tab as four spaces, trailing spaces gone). */
    fun normal(text: String): String {
        val plain = text.replace("\r\n", "\n")
            .replace("\r", "\n")
            .replace(" ", "\n")
            .replace(" ", "\n")
            .replace("\t", "    ")
        val lines = plain.split('\n').map { it.trimEndWhiteSpace() }.toMutableList()
        while (lines.firstOrNull()?.isEmpty() == true) lines.removeAt(0)
        while (lines.lastOrNull()?.isEmpty() == true) lines.removeAt(lines.lastIndex)
        if (lines.isNotEmpty()) lines[0] = lines[0].trimStartWhiteSpace()
        return lines.joinToString("\n")
    }

    /** What's wrong with a message, or null when it can be said. */
    fun problem(text: String): SayProblem? {
        val normal = normal(text)
        if (normal.isEmpty()) return SayProblem.Empty
        val lines = normal.split('\n')
        if (codePoints(normal) > MAX_CHARS || normal.encodeToByteArray().size > MAX_BYTES) return SayProblem.TooLong
        if (lines.size > MAX_LINES) return SayProblem.TooManyLines
        normal.forEachCodePoint { _, v ->
            if (v != 0x0A &&
                (v < 0x20 || v in 0x7F..0x9F || v in 0x202A..0x202E || v in 0x2066..0x2069 || v in 0xE0000..0xE007F)
            ) {
                return SayProblem.UnsayableCharacter
            }
        }
        for ((i, line) in lines.withIndex()) {
            var at = 0
            while (at < line.length) {
                val cp = line.codePointAt(at)
                if (!isWhiteSpace(cp) && !hidden(cp)) break
                at += charCount(cp)
            }
            if (at < line.length && line.codePointAt(at) in COMMAND_STARTS) return SayProblem.CommandLine(i + 1)
        }
        return null
    }

    private val COMMAND_STARTS = setOf('/'.code, '!'.code, 0xFF0F, 0xFF01)

    /** Characters that don't show (zero-width, soft hyphen, variation selectors, marks): the control plane's list. */
    private fun hidden(v: Int): Boolean =
        v == 0x00AD || v == 0x061C || v == 0x115F || v == 0x1160 || v == 0x180E || v in 0x200B..0x200F ||
            v in 0x202A..0x202E || v in 0x2060..0x206F || v == 0x3164 || v in 0xFE00..0xFE0F || v == 0xFEFF ||
            v == 0xFFA0 || v in 0xE0000..0xE007F
}
