package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.ChatEntry
import ai.fleetlayer.mobile.core.Fold
import ai.fleetlayer.mobile.core.ItemID
import ai.fleetlayer.mobile.core.TimelineItem
import ai.fleetlayer.mobile.core.TimelineRow
import ai.fleetlayer.mobile.core.ToolRow
import kotlin.test.Test
import kotlin.test.assertEquals

/** The conversation's open runs of tool steps, each in one panel, and the working line's clock. */
class ToolPanelTests {
    private fun id(n: Int) = ItemID(0, n)

    private fun fold(n: Int, open: Boolean) =
        ChatEntry("fold-$n", ChatEntry.Kind.Row(TimelineRow.Folded(Fold(first = id(n), last = id(n + 1), toolCalls = 2, expanded = open))))

    private fun tool(n: Int) = ChatEntry("tool-$n", ChatEntry.Kind.Row(TimelineRow.Tool(ToolRow(TimelineItem(id(n), TimelineItem.Kind.TOOL)))))

    private fun said(n: Int) = ChatEntry("said-$n", ChatEntry.Kind.Row(TimelineRow.Item(TimelineItem(id(n), TimelineItem.Kind.ASSISTANT, text = "Done"), final = true)))

    @Test
    fun anOpenRunAndItsStepsShareOnePanel() {
        val parts = panelParts(listOf(said(0), fold(1, open = true), tool(2), tool(3), said(4)))
        assertEquals(
            mapOf(
                "fold-1" to PanelPart(top = true, bottom = false),
                "tool-2" to PanelPart(top = false, bottom = false),
                "tool-3" to PanelPart(top = false, bottom = true),
            ),
            parts,
        )
    }

    @Test
    fun aClosedRunHasNoPanel() {
        assertEquals(emptyMap(), panelParts(listOf(fold(1, open = false), said(4))))
    }

    @Test
    fun anOpenRunWithNoStepsYetIsAPanelOfItsOwn() {
        assertEquals(mapOf("fold-1" to PanelPart(top = true, bottom = true)), panelParts(listOf(fold(1, open = true), said(4))))
    }

    @Test
    fun durationsReadInTheLargestUnitsWithNoZeros() {
        assertEquals("12s", duration(12))
        assertEquals("4m", duration(240))
        assertEquals("4m 10s", duration(250))
        assertEquals("1h", duration(3600))
        assertEquals("1h 5m", duration(3900))
    }
}
