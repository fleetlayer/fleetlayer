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
            FROM FLEETLAYER: planning@server proposes new fleet instructions for `everyone`.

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
        val json = """{"request": {"id": "ap_2", "from": "planning@server", "verb": "propose", "to": "instructions:everyone", "detail": ${JsonPrimitive(detail)}, "holdMs": 0, "createdAt": 1, "status": "pending", "detailBy": "fleetlayer"}, "line": "planning@server proposes new fleet instructions"}"""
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
}
