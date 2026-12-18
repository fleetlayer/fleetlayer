package ai.fleetlayer.mobile.ui

/**
 * The text as the app draws it: straight apostrophes and quotes made typographic (’ ‘ “ ”), as DESIGN.md asks of every
 * typeset surface. Sources (the copy deck, the app's strings, the server's messages) are written straight, so the
 * renderer curls them here, and only here (sc-13060).
 *
 * Code stays straight, since people copy it: a `backtick` span, a ``` block, the rest of a line from a `fleetlayer`
 * command on, and any word that looks like code (holding one of `{}[]<>=/\|$`, or starting with `-`), which covers
 * paths, flags and JSON. Each quote becomes one character, so the text keeps its length and a span's offsets still hold.
 * `before` is the character drawn just before the text, for a piece of a longer line (a Markdown span, a part of a
 * control plane's sentence): it decides whether a quote at the start opens or closes.
 */
fun typeset(text: String, before: Char? = null): String {
    if ('\'' !in text && '"' !in text) return text
    val out = StringBuilder(text.length)
    var code = false // inside a `span` or a ``` block
    var fence = false // the code is a ``` block
    var command = false // the rest of the line is a command
    var i = 0
    while (i < text.length) {
        val c = text[i]
        when {
            text.startsWith("```", i) -> {
                if (!code || fence) {
                    code = !code
                    fence = code
                }
                out.append("```")
                i += 3
                continue
            }
            c == '`' && !fence -> code = !code
            c == '\n' -> command = false
            !code && !command && text.startsWith("fleetlayer ", i) && wordStart(text, i) &&
                text.getOrNull(i + 11)?.isLowerCase() == true -> command = true
        }
        out.append(if ((c == '\'' || c == '"') && !code && !command && !codeWord(text, i)) curl(text, i, before) else c)
        i++
    }
    return out.toString()
}

private fun wordStart(text: String, i: Int) = i == 0 || text[i - 1].isWhitespace() || text[i - 1] in "(“\"'"

/** The quote at `i` as it should be drawn, from what's before it. */
private fun curl(text: String, i: Int, start: Char?): Char {
    val before = if (i == 0) start else text[i - 1]
    val opens = before == null || before.isWhitespace() || before in "([{—–-/“‘"
    return when (text[i]) {
        '"' -> if (opens) '“' else '”'
        // An apostrophe after a letter (don't, fleet's) or a closing quote after anything else.
        else -> if (opens && text.getOrNull(i + 1)?.let { !it.isWhitespace() } == true) '‘' else '’'
    }
}

/** Whether the whitespace-separated word around `i` looks like code. */
private fun codeWord(text: String, i: Int): Boolean {
    var start = i
    while (start > 0 && !text[start - 1].isWhitespace()) start--
    var end = i
    while (end < text.length && !text[end].isWhitespace()) end++
    val word = text.substring(start, end)
    return word.startsWith('-') || word.any { it in "{}[]<>=/\\|$" }
}
