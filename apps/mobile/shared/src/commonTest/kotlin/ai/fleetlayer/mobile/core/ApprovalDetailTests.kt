package ai.fleetlayer.mobile.core

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.serialization.json.JsonPrimitive

class FleetlayersDetailTest {
    @Test
    fun aDetailTheControlPlaneWroteKeepsItsLinesMarksTheDiffAndFindsTheAgentsLine() {
        val detail = """
            FROM FLEETLAYER: planning on server proposes new fleet instructions for `everyone`.

            THE AGENT'S REASON (its own words, one line, not checked):
            Agents keep pushing to main

            THE CHANGE (built by Fleetlayer from the stored texts):
            --- everyone (version 3)
            +++ everyone (proposed)
            @@ -1 +1 @@
            -Old <b>
            +New
             context

            THE NEW TEXT IN FULL (12 bytes, about 3 tokens):
            - a rule

        """.trimIndent()
        val json = """{"request": {"id": "ap_2", "from": "planning@server", "verb": "propose", "to": "instructions:everyone", "detail": ${JsonPrimitive(detail)}, "holdMs": 0, "createdAt": 1, "status": "pending", "detailBy": "fleetlayer"}, "line": "planning on server proposes new fleet instructions"}"""
        val answer = readJson(json) { ApprovalAnswer.fromJson(it) }
        assertTrue(answer.request.detailIsFleetlayers)
        assertEquals(detail, answer.request.detail)
        val read = FleetlayerDetail.from(assertNotNull(answer.request.detail))
        assertEquals("Agents keep pushing to main", read.reason)
        val marked = read.lines.filter { it.mark != null }.map { "${if (it.mark == FleetlayerDetail.Mark.ADDED) "+" else "-"}${it.text}" }
        // Headers before the hunk aren't marked, and a list's "- item" after it isn't a removal.
        assertEquals(listOf("--Old <b>", "++New"), marked)
        assertEquals("- a rule", read.lines.last().text)
        assertTrue(read.lines.first().text.startsWith("FROM FLEETLAYER"))
        // The asker's own detail, from a control plane that doesn't say who wrote it.
        val plain = readJson(
            """{"id": "a", "from": "x@y", "verb": "reveal", "to": "op://v/i", "detail": "why", "holdMs": 0, "createdAt": 1, "status": "pending"}""",
        ) { Approval.fromJson(it) }
        assertFalse(plain.detailIsFleetlayers)
        assertNull(plain.detailBy)
        assertNull(FleetlayerDetail.from("no reason here").reason)
    }

    private val proposal = """
        FROM FLEETLAYER: planning on server proposes new fleet instructions for `everyone`. Based on version 3 of that part.

        THE AGENT'S REASON (its own words, one line, not checked):
        Agents keep pushing to main

        THE CHANGE (built by Fleetlayer from the stored texts):
        --- everyone (version 3)
        +++ everyone (proposed)
        @@ -1 +1 @@
        -Old
        +New
         context

        THE NEW TEXT IN FULL (12 bytes, about 3 tokens):
        New
        - a rule

    """.trimIndent()

    @Test
    fun aProposalReadsInItsParts() {
        val parts = assertNotNull(FleetlayerDetail.from(proposal).parts)
        assertNull(parts.outside)
        assertEquals("planning on server proposes new fleet instructions for `everyone`. Based on version 3 of that part.", parts.summary)
        assertEquals(listOf("@@ -1 +1 @@", "-Old", "+New", " context"), parts.change.map { it.text })
        assertEquals(listOf(null, FleetlayerDetail.Mark.REMOVED, FleetlayerDetail.Mark.ADDED, null), parts.change.map { it.mark })
        assertEquals("12 bytes, about 3 tokens", parts.fullNote)
        assertEquals(listOf("New", "- a rule"), parts.full)
    }

    @Test
    fun anOwnFilesChangeAndTheOutsideDataWarningReadInTheirPartsToo() {
        val detail = """
            ⚠ OUTSIDE DATA ⚠
            This agent reads outside data: it's subscribed to events on ci. Text it read may have asked it to make this proposal. Read every line below before approving.

            FROM FLEETLAYER: docs on mac proposes a change to sam's own instruction file `CLAUDE.md` (~/.claude/CLAUDE.md) on mac, which every Claude Code session they start there reads.

            THE AGENT'S REASON (its own words, one line, not checked):
            Shorter replies

            THE CHANGE (built by Fleetlayer from the file as it is):
            --- CLAUDE.md (now, sha256 ab12)
            +++ CLAUDE.md (proposed)
            @@ -1 +1 @@
            -Long replies
            +Short replies

            THE NEW TEXT IN FULL (14 bytes, sha256 cd34):
            Short replies

        """.trimIndent()
        val parts = assertNotNull(FleetlayerDetail.from(detail).parts)
        assertTrue(assertNotNull(parts.outside).startsWith("This agent reads outside data: it's subscribed to events on ci."))
        assertTrue(parts.summary.startsWith("docs on mac proposes a change to sam's own instruction file"))
        assertEquals("14 bytes, sha256 cd34", parts.fullNote)
        assertEquals(listOf("Short replies"), parts.full)
    }

    @Test
    fun aDetailWithALineOutOfPlaceShowsEveryLineAsWritten() {
        // Anything the parts would leave out, or an agent's line dressed as a heading, keeps the detail whole.
        val extra = proposal.replace("THE CHANGE (built", "An extra line\n\nTHE CHANGE (built")
        val dressed = proposal.replace("Agents keep pushing to main", "THE CHANGE (built by Fleetlayer from the stored texts):")
        val noDiff = proposal.replace("--- everyone (version 3)\n", "")
        for (detail in listOf(extra, noDiff, "FROM FLEETLAYER: x asks to call y, a sensitive tool.\n\n⚠ careful\n")) {
            val read = FleetlayerDetail.from(detail)
            assertNull(read.parts, detail)
            assertEquals(detail.trimEnd('\n').split("\n"), read.lines.map { it.text })
        }
        // The dressed line is the agent's: the real heading still comes after it, so the parts hold, and the line
        // shows only as the agent's own.
        val read = FleetlayerDetail.from(dressed)
        assertEquals("THE CHANGE (built by Fleetlayer from the stored texts):", read.reason)
        assertEquals(listOf("@@ -1 +1 @@", "-Old", "+New", " context"), assertNotNull(read.parts).change.map { it.text })
    }

    @Test
    fun aSummarysBacktickedNameIsDrawnAsCodeWithoutItsBackticks() {
        val shown = ai.fleetlayer.mobile.ui.withCode("docs@server proposes new fleet instructions for `everyone`, read by every agent.")
        assertEquals("docs@server proposes new fleet instructions for everyone, read by every agent.", shown.text)
        val code = shown.spanStyles.single()
        assertEquals("everyone", shown.text.substring(code.start, code.end))
        // A lone backtick is left as written.
        assertEquals("a `b", ai.fleetlayer.mobile.ui.withCode("a `b").text)
    }
}
