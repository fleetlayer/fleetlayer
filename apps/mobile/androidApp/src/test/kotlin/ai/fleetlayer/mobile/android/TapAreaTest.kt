package ai.fleetlayer.mobile.android

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.click
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * MiniButton's pill is about 24 dp tall and needs no bigger box around it (sc-12896): Compose sends a tap within its
 * minimum touch target (48 by 48 dp, on Android and, through DefaultViewConfiguration, on the iPhone) to the nearest
 * small clickable, even when the tap lands on a clickable parent, as a pill in a row or a bubble does. If an update
 * changes that, this fails, and MiniButton needs a tap area of its own.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], qualifiers = "w411dp-h914dp-420dpi")
class TapAreaTest {
    @get:Rule val rule = createComposeRule()

    private var taps by mutableIntStateOf(0)
    private var parentTaps by mutableIntStateOf(0)

    private fun pill() {
        rule.setContent {
            Column(Modifier.clickable { parentTaps++ }) {
                Spacer(Modifier.size(100.dp))
                Box(Modifier.size(80.dp, 24.dp).testTag("pill").clickable { taps++ })
                Spacer(Modifier.size(100.dp))
            }
        }
    }

    /** A tap [dy] dp above the pill's top edge (negative: below its bottom edge), in its middle. */
    private fun tapOutside(dy: Float) {
        // The clickable parent merges the pill into its own node: find the pill in the tree as laid out.
        rule.onNodeWithTag("pill", useUnmergedTree = true).performTouchInput {
            val y = if (dy > 0) -dy.dp.toPx() else height + (-dy).dp.toPx()
            click(Offset(centerX, y))
        }
        rule.waitForIdle()
    }

    @Test
    fun aTapWithinFortyEightGoesToThePill() {
        pill()
        tapOutside(10f)
        tapOutside(-10f)
        assertEquals(2, taps)
        assertEquals(0, parentTaps)
    }

    @Test
    fun aTapPastFortyEightGoesToTheParent() {
        pill()
        tapOutside(20f)
        tapOutside(-20f)
        assertEquals(0, taps)
        assertEquals(2, parentTaps)
    }
}
