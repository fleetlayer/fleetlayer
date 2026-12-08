package ai.fleetlayer.mobile.ui

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull

class ScrollBarTests {
    @Test
    fun aPageThatFitsHasNoBar() {
        assertNull(scrollPlace(value = 0, max = 0, viewport = 800))
    }

    @Test
    fun theBarSaysHowFarAndHowMuchShows() {
        // A page three windows tall, scrolled halfway: the bar is a third of the track, halfway down it.
        val place = scrollPlace(value = 800, max = 1600, viewport = 800)!!
        assertEquals(0.5f, place.at)
        assertEquals(1f / 3f, place.shown, 0.0001f)
        assertEquals(1f, scrollPlace(value = 1700, max = 1600, viewport = 800)!!.at)
    }
}
