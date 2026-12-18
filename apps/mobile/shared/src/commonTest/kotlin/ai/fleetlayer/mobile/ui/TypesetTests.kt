package ai.fleetlayer.mobile.ui

import kotlin.test.Test
import kotlin.test.assertEquals

class TypesetTests {
    @Test
    fun apostrophesAndQuotesCurl() {
        assertEquals("Don’t ask again for the fleet’s address.", typeset("Don't ask again for the fleet's address."))
        assertEquals("It said “ready” and ‘done’.", typeset("It said \"ready\" and 'done'."))
        assertEquals("(“quoted”)", typeset("(\"quoted\")"))
        assertEquals("The agents’ tabs", typeset("The agents' tabs"))
    }

    @Test
    fun textWithoutQuotesIsTheSameString() {
        val text = "Nothing to curl here"
        assertEquals(text, typeset(text))
    }

    @Test
    fun aBacktickedCommandStaysStraight() {
        assertEquals(
            "It’s ready: run `git commit -m 'fix'` and I’ll push.",
            typeset("It's ready: run `git commit -m 'fix'` and I'll push."),
        )
    }

    @Test
    fun aCodeBlockStaysStraight() {
        val message = "Here’s the script:\n```sh\necho 'it's done' > \"out.txt\"\n```\nThat’s all."
        assertEquals(message, typeset("Here's the script:\n```sh\necho 'it's done' > \"out.txt\"\n```\nThat's all."))
    }

    @Test
    fun aFleetlayerCommandStaysStraightToTheEndOfItsLine() {
        assertEquals(
            "Send it: fleetlayer msg send --to 'ci@studio' \"hi\"\nThat’s it.",
            typeset("Send it: fleetlayer msg send --to 'ci@studio' \"hi\"\nThat's it."),
        )
    }

    @Test
    fun pathsFlagsAndJsonStayStraight() {
        assertEquals("Open ~/it's/here and don’t move it.", typeset("Open ~/it's/here and don't move it."))
        assertEquals("Pass --name='x' once.", typeset("Pass --name='x' once."))
        assertEquals("It sent {\"ok\":true} back.", typeset("It sent {\"ok\":true} back."))
    }

    @Test
    fun aPieceIsTypesetAfterWhatsDrawnBeforeIt() {
        // **Sam**'s fleet: the apostrophe starts its span but follows a letter.
        assertEquals("’s fleet", typeset("'s fleet", before = 'm'))
        assertEquals("“quoted”", typeset("\"quoted\"", before = ' '))
    }

    @Test
    fun eachQuoteKeepsItsLengthSoSpansStillLineUp() {
        val text = "It's \"here\", isn't it?"
        assertEquals(text.length, typeset(text).length)
    }
}
