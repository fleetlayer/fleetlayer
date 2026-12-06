package ai.fleetlayer.mobile.ui

import kotlin.test.Test
import kotlin.test.assertEquals

/** Addresses written out in a message or a question are links (sc-10509, sc-10515). */
class MarkdownLinksTests {
    private fun links(spans: List<Span>) = spans.mapNotNull { it.link }

    @Test
    fun aBareAddressIsALinkWithoutTheSentencesPunctuation() {
        val text = "preview at http://dev.example:5190/preview.html (one click signs in). See https://example.com/a_(b)."
        assertEquals(listOf("http://dev.example:5190/preview.html", "https://example.com/a_(b)"), links(Markdown.spans(text)))
        // The words around stay as they are.
        assertEquals(text, Markdown.spans(text).joinToString("") { it.text })
        assertEquals(listOf("https://x.example/q?a=1"), links(Markdown.spans("Open https://x.example/q?a=1, then reply.")))
    }

    @Test
    fun codeAndMarkdownLinksAreLeftAsTheyAre() {
        assertEquals(emptyList(), links(Markdown.spans("`curl https://x.example/api`")))
        assertEquals(listOf("https://x.example/"), links(Markdown.spans("[the page](https://x.example/)")))
        assertEquals(emptyList(), links(Markdown.spans("just https:// and nothing")))
    }

    @Test
    fun aPersonsWordsGetLinksButNoMarkdown() {
        val spans = Markdown.links("*not bold* https://x.example/b")
        assertEquals("*not bold* https://x.example/b", spans.joinToString("") { it.text })
        assertEquals(listOf("https://x.example/b"), links(spans))
        assertEquals(false, spans.any { it.bold || it.italic })
    }
}
