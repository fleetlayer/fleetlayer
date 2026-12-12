package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.ShareState
import ai.fleetlayer.mobile.demoShareIn
import androidx.compose.runtime.snapshots.Snapshot
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** What the share sheet says and allows, which Android's Compose screen and the iPhone's SwiftUI one both draw (sc-12579). */
class ShareInPageTests {
    private val closed = mutableListOf<Boolean>()

    private fun page(scope: CoroutineScope, vararg more: String, to: String = "planning@server") =
        demoShareIn(listOf("-demo", "-place.sessions", to) + more, scope) { closed += it }

    private fun TestScope.settle() {
        Snapshot.sendApplyNotifications()
        runCurrent()
    }

    @Test
    fun readyToSendToTheSessionPicked() = runTest {
        val page = page(backgroundScope, "-demoTyped", "Here's the failing build.")
        settle()
        assertEquals("Send to", page.title)
        assertEquals("Cancel", page.leading.label)
        assertEquals("Send", page.trailing.label)
        assertTrue(page.trailing.enabled)
        assertTrue(page.writing)
        assertNull(page.notice)
        assertEquals(1, page.pictures.size)
        assertEquals("planning@server", page.rows.single { it.chosen }.session.address)
        // Send waits for what's still being read.
        page.loading = true
        assertFalse(page.trailing.enabled)
    }

    @Test
    fun wordsPastTheLimitCanGoAsAFile() = runTest {
        // A session whose machine takes files (`-demoExtras`).
        val page = page(backgroundScope, "-demoExtras", "-demoTyped", "over", to = "api@studio")
        settle()
        assertTrue(page.lengthOver)
        assertTrue(page.offersFile)
        assertFalse(page.trailing.enabled)
        page.sendAsFile()
        assertEquals("", page.text)
        assertTrue(page.files.single().first.startsWith("message-"))
        assertTrue(page.trailing.enabled)
    }

    @Test
    fun withNoFleetItAsksForASignInFirst() = runTest {
        val page = page(backgroundScope, "-fresh")
        settle()
        assertTrue(page.signedOut)
        assertFalse(page.writing)
        assertFalse(page.trailing.enabled)
    }

    @Test
    fun cancelClosesWithNothingSent() = runTest {
        val page = page(backgroundScope)
        page.tapLeading()
        assertEquals(listOf(false), closed)
    }

    @Test
    fun aSentMessageClosesTheSheetAMomentLater() = runTest {
        val page = page(backgroundScope, "-demoTyped", "Here's the failing build.")
        // Words only: shrinking a picture needs the platform's image code, which Android's host tests don't have
        // (ShareInTests sends pictures).
        page.items = emptyList()
        settle()
        page.tapTrailing()
        // The made-up fleet answers on its own dispatcher, outside the test's clock.
        withContext(Dispatchers.Default) {
            withTimeout(5_000) { while (page.share.state != ShareState.Sent) delay(10) }
        }
        settle()
        assertEquals(ShareState.Sent, page.share.state)
        assertEquals("Sent", page.title)
        assertFalse(page.editable)
        assertEquals("Here's the failing build.", page.sentWords)
        assertTrue(closed.isEmpty())
        settle()
        advanceTimeBy(ShareInPage.SENT_MS + 1)
        assertEquals(listOf(true), closed)
    }
}
