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

    @Test
    fun theBarIsNeverShorterThanItsShortestAndHasNoneWhereThatDoesntFit() {
        val place = ScrollPlace(at = 0.5f, shown = 0.01f)
        // A long page: the bar is its shortest, halfway down the room left.
        assertEquals(36f to 32f, thumbOn(track = 100f, min = 36f, place = place))
        // A track shorter than that (a keyboard up on a small window, sc-13335): no bar, where this used to throw.
        assertNull(thumbOn(track = 20f, min = 36f, place = place))
        assertNull(thumbOn(track = 0f, min = 36f, place = place))
        // Exactly its shortest: the bar fills the track.
        assertEquals(36f to 0f, thumbOn(track = 36f, min = 36f, place = place))
    }
}
