package ai.fleetlayer.mobile.core

/**
 * Why a message can't be said in a session. The control plane checks the same rules; checking here lets the app say
 * so before the message is queued.
 */
sealed interface SayProblem {
    data object Empty : SayProblem

    /** More than 8000 bytes or 200 lines. */
    data object TooLong : SayProblem

    /** A character that can't be typed: a control character, or one that reorders or hides text. */
    data object UnsayableCharacter : SayProblem

    /** A line starts with `/` or `!` (a command or a shell line), at this line (from 1). */
    data class CommandLine(val line: Int) : SayProblem
}

object Sayable {
    const val MAX_BYTES = 8000
    const val MAX_LINES = 200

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
        if (normal.encodeToByteArray().size > MAX_BYTES || lines.size > MAX_LINES) return SayProblem.TooLong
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
