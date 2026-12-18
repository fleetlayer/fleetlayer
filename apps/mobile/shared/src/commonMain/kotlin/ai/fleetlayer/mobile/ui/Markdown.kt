package ai.fleetlayer.mobile.ui

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.withLink
import androidx.compose.ui.text.withStyle

/** One stretch of a message's text and how it's set. */
data class Span(val text: String, val bold: Boolean = false, val italic: Boolean = false, val code: Boolean = false, val struck: Boolean = false, val link: String? = null)

/**
 * A message's Markdown as the iPhone app shows it: inline only, the white space kept as written (a list stays its
 * lines, a heading its `#`), and fenced code on its own lines, its fences and language tag gone and nothing in it
 * read as Markdown. A fence still open (the answer is still being written) shows what there is of it.
 */
object Markdown {
    fun spans(text: String): List<Span> {
        if (!text.contains("```")) return inline(text)
        val out = mutableListOf<Span>()
        val prose = mutableListOf<String>()
        var code: MutableList<String>? = null
        fun flush() {
            if (prose.isEmpty()) return
            out += inline(prose.joinToString("\n"))
            prose.clear()
        }
        for (line in text.split('\n')) {
            val fence = line.trimStart(' ', '\t').startsWith("```")
            val lines = code
            if (lines != null) {
                if (!fence) {
                    lines += line
                    continue
                }
                out += Span(lines.joinToString("\n"), code = true)
                code = null
                prose += ""
            } else if (fence) {
                prose += ""
                flush()
                code = mutableListOf()
            } else {
                prose += line
            }
        }
        code?.let { out += Span(it.joinToString("\n"), code = true) }
        flush()
        return out.filter { it.text.isNotEmpty() }
    }

    /**
     * Inline Markdown: bold, italics, code, struck-through text and links, a bare `http(s)://` address a link too;
     * anything else as it's written.
     */
    fun inline(text: String): List<Span> {
        val out = mutableListOf<Span>()
        Reader(text, out).read(0, text.length, Span(""))
        return merge(out).flatMap(::bareLinks)
    }

    /** An address written out (`https://…`, up to white space) as a link, without the punctuation that ends a sentence. */
    private val BARE = Regex("""https?://[^\s<>"'`]+""")

    /** Text as it's written, only its addresses (`https://…`) made links: a person's own words aren't read as Markdown. */
    fun links(text: String): List<Span> = bareLinks(Span(text))

    private fun bareLinks(span: Span): List<Span> {
        if (span.code || span.link != null || !span.text.contains("://")) return listOf(span)
        val out = mutableListOf<Span>()
        var at = 0
        for (m in BARE.findAll(span.text)) {
            var url = m.value.trimEnd('.', ',', ';', ':', '!', '?', '\'', '"')
            // A closing bracket belongs to the address only when it opened one.
            while ((url.endsWith(')') && url.count { it == ')' } > url.count { it == '(' }) ||
                (url.endsWith(']') && url.count { it == ']' } > url.count { it == '[' })
            ) url = url.dropLast(1)
            if (url.length <= "https://".length) continue
            if (m.range.first > at) out += span.copy(text = span.text.substring(at, m.range.first))
            out += span.copy(text = url, link = url)
            at = m.range.first + url.length
        }
        if (at < span.text.length) out += span.copy(text = span.text.substring(at))
        return out
    }

    private fun merge(spans: List<Span>): List<Span> {
        val out = mutableListOf<Span>()
        for (span in spans) {
            if (span.text.isEmpty()) continue
            val last = out.lastOrNull()
            if (last != null && last.copy(text = "") == span.copy(text = "")) out[out.lastIndex] = last.copy(text = last.text + span.text) else out += span
        }
        return out
    }

    private class Reader(val text: String, val out: MutableList<Span>) {
        fun read(from: Int, to: Int, style: Span) {
            val plain = StringBuilder()
            fun flush() {
                if (plain.isNotEmpty()) out += style.copy(text = plain.toString())
                plain.clear()
            }
            var i = from
            while (i < to) {
                val c = text[i]
                // An escaped punctuation mark is itself.
                if (c == '\\' && i + 1 < to && text[i + 1] in PUNCTUATION) {
                    plain.append(text[i + 1])
                    i += 2
                    continue
                }
                if (c == '`') {
                    val run = run(i, to, '`')
                    val close = text.indexOf("`".repeat(run), i + run).takeIf { it in 0..to - run }
                    if (close != null) {
                        flush()
                        var inside = text.substring(i + run, close)
                        if (inside.length > 2 && inside.startsWith(" ") && inside.endsWith(" ")) inside = inside.substring(1, inside.length - 1)
                        out += style.copy(text = inside, code = true)
                        i = close + run
                        continue
                    }
                    plain.append(text, i, i + run)
                    i += run
                    continue
                }
                if (c == '[') {
                    val link = link(i, to)
                    if (link != null) {
                        flush()
                        read(i + 1, link.first, style.copy(link = link.second))
                        i = link.third
                        continue
                    }
                }
                if (c == '~' && i + 1 < to && text[i + 1] == '~') {
                    val close = closing(i + 2, to, "~~")
                    if (close != null) {
                        flush()
                        read(i + 2, close, style.copy(struck = true))
                        i = close + 2
                        continue
                    }
                }
                if (c == '*' || c == '_') {
                    val run = run(i, to, c)
                    // An underscore inside a word (snake_case) is just an underscore.
                    val wordBefore = i > 0 && text[i - 1].isLetterOrDigit()
                    val opens = i + run < to && !text[i + run].isWhitespace() && !(c == '_' && wordBefore)
                    if (opens && run >= 2) {
                        val marker = "$c$c"
                        val close = closing(i + 2, to, marker, c == '_')
                        if (close != null) {
                            flush()
                            read(i + 2, close, style.copy(bold = true))
                            i = close + 2
                            continue
                        }
                    }
                    if (opens) {
                        val close = closing(i + 1, to, "$c", c == '_')
                        if (close != null) {
                            flush()
                            read(i + 1, close, style.copy(italic = true))
                            i = close + 1
                            continue
                        }
                    }
                    plain.append(text, i, i + run)
                    i += run
                    continue
                }
                plain.append(c)
                i += 1
            }
            flush()
        }

        private fun run(at: Int, to: Int, c: Char): Int {
            var n = 0
            while (at + n < to && text[at + n] == c) n++
            return n
        }

        /** Where `marker` closes a span begun before `from`: not after white space, and on the same paragraph. */
        private fun closing(from: Int, to: Int, marker: String, wordEnd: Boolean = false): Int? {
            var i = from
            while (i <= to - marker.length) {
                if (text[i] == '\\') {
                    i += 2
                    continue
                }
                if (text[i] == '`') {
                    val run = run(i, to, '`')
                    val close = text.indexOf("`".repeat(run), i + run)
                    if (close in 0..to - run) {
                        i = close + run
                        continue
                    }
                }
                if (text.startsWith("\n\n", i)) return null
                if (text.startsWith(marker, i) && i > from && !text[i - 1].isWhitespace()) {
                    val after = i + marker.length
                    // A single marker that's part of a double one belongs to the double one.
                    val doubled = marker.length == 1 && after < to && text[after] == marker[0]
                    val inWord = wordEnd && after < to && text[after].isLetterOrDigit()
                    if (!doubled && !inWord) return i
                    if (doubled) {
                        i += 2
                        continue
                    }
                }
                i += 1
            }
            return null
        }

        /** `[text](url)` from `at`: where its text ends, its address, and where it ends. */
        private fun link(at: Int, to: Int): Triple<Int, String, Int>? {
            var depth = 0
            var i = at
            while (i < to) {
                when (text[i]) {
                    '\\' -> i += 1
                    '[' -> depth += 1
                    ']' -> {
                        depth -= 1
                        if (depth == 0) break
                    }
                    '\n' -> if (i + 1 < to && text[i + 1] == '\n') return null
                }
                i += 1
            }
            if (i >= to || i + 1 >= to || text[i + 1] != '(') return null
            val close = text.indexOf(')', i + 2).takeIf { it in 0 until to } ?: return null
            val url = text.substring(i + 2, close).trim()
            if (url.isEmpty() || url.any { it.isWhitespace() }) return null
            return Triple(i, url, close + 1)
        }
    }

    private const val PUNCTUATION = "\\`*_{}[]()#+-.!~|<>\"'"
}

/** The spans as text to draw: code in the system's monospaced face, links in the accent colour. */
/** Spans as styled text, links in `accent`; `underlined` for links on a fill of the accent, where colour alone won't show them. */
fun List<Span>.annotated(accent: Color, underlined: Boolean = false): AnnotatedString = buildAnnotatedString {
    var last: Char? = null
    for (span in this@annotated) {
        // Prose is typeset after what's drawn before it; code is drawn as written.
        val text = if (span.code) span.text else typeset(span.text, last)
        last = span.text.lastOrNull() ?: last
        val style = SpanStyle(
            fontWeight = if (span.bold) FontWeight.Bold else null,
            fontStyle = if (span.italic) FontStyle.Italic else null,
            fontFamily = if (span.code) monospaced else null,
            textDecoration = if (span.struck) TextDecoration.LineThrough else null,
        )
        val link = span.link
        if (link != null && (link.startsWith("https://") || link.startsWith("http://") || link.startsWith("mailto:"))) {
            withLink(LinkAnnotation.Url(link, TextLinkStyles(SpanStyle(color = accent, textDecoration = if (underlined) TextDecoration.Underline else null)))) { withStyle(style) { append(text) } }
        } else {
            withStyle(style) { append(text) }
        }
    }
}
