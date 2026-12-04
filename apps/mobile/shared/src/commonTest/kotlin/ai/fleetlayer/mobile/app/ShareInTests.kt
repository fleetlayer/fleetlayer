package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.Scripted
import ai.fleetlayer.mobile.core.body
import kotlinx.coroutines.test.runTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertNull
import kotlin.test.assertTrue

class ShareInTests {
    private val home = Account(id = "", address = "https://fleet.example.com", handle = "sam")
    private val work = Account(id = "w1", address = "https://work.example.com", handle = "sam")

    private fun handoff() = Handoff(
        listOf(
            HandoffFleet(
                home,
                listOf(
                    HandoffSession("api@mac", "api", "mac", "idle"),
                    HandoffSession("docs@mac", "docs", "mac", "working"),
                    HandoffSession("site@vm", "site", "vm", "blocked"),
                ),
                last = "docs@mac",
            ),
            HandoffFleet(work, listOf(HandoffSession("ops@box", "ops", "box", "idle"))),
        ),
    )

    private fun tokens(vararg accounts: Account) = MemoryTokens().also { t -> accounts.forEach { t.set("token", it.tokenName) } }

    private val tiny: suspend (ByteArray, Int) -> ByteArray? = { bytes, _ -> bytes }

    /** The smallest PNG there is: its signature and nothing more is enough for `SayImage.from`. */
    private val png = byteArrayOf(0x89.toByte(), 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0)

    @Test
    fun theSessionOpenedLastComesFirstAndIsChosenThenThoseThatNeedThePerson() {
        val share = ShareIn(handoff(), tokens(home, work), { Scripted { 200 to "{}" } }, tiny)
        assertEquals(listOf("docs@mac", "site@vm", "api@mac"), share.sessions.map { it.address })
        assertEquals("docs@mac", share.chosen)
    }

    @Test
    fun aSuggestionPicksItsFleetAndSession() {
        val share = ShareIn(handoff(), tokens(home, work), { Scripted { 200 to "{}" } }, tiny, suggested = "ops@box")
        assertEquals(work, share.fleet?.account)
        assertEquals("ops@box", share.chosen)
    }

    @Test
    fun aFleetWithoutATokenIsNotOffered() {
        val share = ShareIn(handoff(), tokens(work), { Scripted { 200 to "{}" } }, tiny)
        assertEquals(listOf(work), share.fleets.map { it.account })
    }

    @Test
    fun sendSaysTheWordsAndPicturesToTheChosenSession() = runTest {
        val asked = mutableListOf<APIRequest>()
        val share = ShareIn(handoff(), tokens(home), { Scripted { request -> asked += request; 200 to "{}" } }, tiny)
        share.chosen = "api@mac"
        assertTrue(share.send("look at this", listOf(png)))
        assertIs<ShareState.Sent>(share.state)
        val say = asked.single { it.path == "v1/sessions/say" }
        val sent = body(say)
        assertTrue("\"to\":\"api@mac\"" in sent, sent)
        assertTrue("look at this" in sent, sent)
        assertTrue("\"mediaType\":\"image/png\"" in sent, sent)
    }

    @Test
    fun noAnswerSaysSoAndSendsNothingElse() = runTest {
        val share = ShareIn(handoff(), tokens(home), { Scripted { throw IllegalStateException("offline") } }, tiny)
        assertFalse(share.send("", listOf(png)))
        assertEquals("Couldn't reach fleet.example.com. Try again.", (share.state as ShareState.Failed).why)
    }

    @Test
    fun aPictureThatCantBeSentStopsTheMessage() = runTest {
        var said = false
        val share = ShareIn(handoff(), tokens(home), { Scripted { said = true; 200 to "{}" } }, { _, _ -> null })
        assertFalse(share.send("", listOf(png)))
        assertFalse(said)
        assertIs<ShareState.Failed>(share.state)
    }

    @Test
    fun refreshTakesTheFleetsSessionsAndKeepsTheChoice() = runTest {
        val fleet = """{"nodes":[],"sessions":[{"node":"mac","sessionId":"1","meta":{"tab":"docs"},"status":"working"},{"node":"mac","sessionId":"2","meta":{"tab":"new"},"status":"idle"}]}"""
        val share = ShareIn(handoff(), tokens(home), { Scripted { 200 to fleet } }, tiny)
        share.refresh()
        assertEquals(listOf("docs@mac", "new@mac"), share.sessions.map { it.address })
        assertEquals("docs@mac", share.chosen)
    }

    @Test
    fun theHandoffKeepsOtherFleetsWhenOneChangesAndDropsSignedOutOnes() {
        val changed = handoff().with(HandoffFleet(home, emptyList(), last = null))
        assertEquals(2, changed.fleets.size)
        assertNull(changed.fleets.first { it.account == home }.last)
        assertEquals(listOf(work), changed.keeping(listOf(work)).fleets.map { it.account })
        assertEquals(changed, Handoff.fromJson(changed.toJson()))
    }
}
