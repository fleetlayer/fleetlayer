package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.Scripted
import ai.fleetlayer.mobile.core.HexColour
import ai.fleetlayer.mobile.core.MarkColours
import ai.fleetlayer.mobile.core.StatusMark
import ai.fleetlayer.mobile.core.ViewSettings
import ai.fleetlayer.mobile.core.WorkingStyle
import ai.fleetlayer.mobile.core.body
import kotlinx.coroutines.test.runTest
import kotlin.test.Test
import kotlin.test.assertContentEquals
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
    fun theFilterListsSessionsByNameOrMachineAndChoosesOneItShows() {
        val share = ShareIn(handoff(), tokens(home, work), { Scripted { 200 to "{}" } }, tiny)
        share.filter("SITE")
        assertEquals(listOf("site@vm"), share.listed.map { it.address })
        assertEquals("site@vm", share.chosen)
        share.filter("mac")
        assertEquals(listOf("api@mac"), share.listed.filter { it.address == "api@mac" }.map { it.address })
        assertEquals(2, share.listed.size)
        share.filter("")
        assertEquals(3, share.listed.size)
    }

    @Test
    fun aSessionWithoutAWrittenMarkTakesOneFromItsStatus() {
        assertEquals(StatusMark.NEEDS_YOU, HandoffSession("a@b", "a", "b", "blocked").shownMark)
        assertEquals(StatusMark.WORKING, HandoffSession("a@b", "a", "b", "working").shownMark)
        assertEquals(StatusMark.READ, HandoffSession("a@b", "a", "b", "idle").shownMark)
        assertEquals(StatusMark.UNREAD, HandoffSession("a@b", "a", "b", "idle", StatusMark.UNREAD).shownMark)
    }

    @Test
    fun theHandoffCarriesTheMarksAndHowThePersonDrawsThem() {
        val look = ViewSettings(working = WorkingStyle.DOT, colours = MarkColours(unread = HexColour.parse("#FF8800")), still = true)
        val written = Handoff(listOf(HandoffFleet(home, listOf(HandoffSession("api@mac", "api", "mac", "idle", StatusMark.UNREAD)))), look)
        val read = Handoff.fromJson(written.toJson())
        assertEquals(StatusMark.UNREAD, read.fleets.single().sessions.single().mark)
        assertEquals(WorkingStyle.DOT, read.look?.working)
        assertEquals(look.colours, read.look?.colours)
        assertEquals(true, read.look?.still)
        assertEquals(look.colours, read.with(HandoffFleet(work, emptyList())).look?.colours)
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

/** A folder held in memory. */
internal class MemoryFolder(override val path: String = "/memory") : Folder {
    val files = LinkedHashMap<String, ByteArray>()
    override fun read(name: String) = files[name]
    override fun write(name: String, bytes: ByteArray): Boolean {
        files[name] = bytes
        return true
    }
    override fun remove(name: String) {
        files.remove(name)
    }
    override fun names() = files.keys.toList()
    override fun modified(name: String): kotlin.time.Instant? = null
    override fun folder(name: String): Folder = MemoryFolder("$path/$name")
    override fun delete() = files.clear()
}

class SharedMessageTests {
    private val home = Account(id = "", address = "https://fleet.example.com", handle = "sam")
    private val work = Account(id = "w1", address = "https://work.example.com", handle = "sam")
    private val png = byteArrayOf(0x89.toByte(), 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0)

    @Test
    fun whatTheShareSheetSentIsLeftForTheAppAndTakenOncePerFleet() = runTest {
        val folder = MemoryFolder()
        val handoff = Handoff(listOf(HandoffFleet(home, listOf(HandoffSession("api@mac", "api", "mac", "idle")), last = "api@mac")))
        val tokens = MemoryTokens().also { it.set("token", home.tokenName) }
        val share = ShareIn(handoff, tokens, { Scripted { 200 to """{"delivered":true}""" } }, { b, _ -> b }, sentFolder = folder)
        assertTrue(share.send("Look at this", listOf(png)))
        assertEquals(2, folder.files.size, "${folder.files.keys}")
        assertEquals(emptyList(), SharedMessage.take(folder, work), "another fleet's isn't taken")
        val (message, pictures) = SharedMessage.take(folder, home).single()
        assertEquals(listOf("api@mac", "Look at this"), listOf(message.to, message.text))
        assertContentEquals(png, pictures.single())
        assertTrue(folder.files.isEmpty(), "taken once")
    }

    private val busy = """{"code":-32012,"message":"There's unsent text in api's input line that Fleetlayer didn't put there: send or clear it in its terminal"}"""

    @Test
    fun oneTheSessionCantTakeYetWaitsForTheAppWithItsReason() = runTest {
        val folder = MemoryFolder()
        val handoff = Handoff(listOf(HandoffFleet(home, listOf(HandoffSession("api@mac", "api", "mac", "idle")), last = "api@mac")))
        val tokens = MemoryTokens().also { it.set("token", home.tokenName) }
        var said: String? = null
        val share = ShareIn(handoff, tokens, { Scripted { r -> said = body(r); 409 to busy } }, { b, _ -> b }, sentFolder = folder)
        assertTrue(share.send("Look at this", listOf(png)))
        val queued = assertIs<ShareState.Queued>(share.state)
        assertTrue(queued.why!!.startsWith("There's unsent text"), queued.why)
        val (message, pictures) = SharedMessage.take(folder, home).single()
        assertTrue(message.queued)
        assertEquals(queued.why, message.waiting)
        assertFalse(message.unanswered)
        assertTrue("\"messageId\":\"${message.id}\"" in said!!, "the app sends it again under the ID the share sheet tried: $said")
        assertContentEquals(png, pictures.single())
    }

    @Test
    fun noAnswerWaitsForTheAppUnderTheSameID() = runTest {
        val folder = MemoryFolder()
        val handoff = Handoff(listOf(HandoffFleet(home, listOf(HandoffSession("api@mac", "api", "mac", "idle")), last = "api@mac")))
        val tokens = MemoryTokens().also { it.set("token", home.tokenName) }
        val share = ShareIn(handoff, tokens, { Scripted { throw IllegalStateException("offline") } }, { b, _ -> b }, sentFolder = folder)
        assertTrue(share.send("", listOf(png)))
        assertIs<ShareState.Queued>(share.state)
        assertTrue(SharedMessage.take(folder, home).single().first.unanswered)
    }

    @Test
    fun withNowhereToLeaveItTheReasonIsShown() = runTest {
        val handoff = Handoff(listOf(HandoffFleet(home, listOf(HandoffSession("api@mac", "api", "mac", "idle")), last = "api@mac")))
        val tokens = MemoryTokens().also { it.set("token", home.tokenName) }
        val share = ShareIn(handoff, tokens, { Scripted { 409 to busy } }, { b, _ -> b })
        assertFalse(share.send("hi", emptyList()))
        assertTrue((share.state as ShareState.Failed).why.startsWith("There's unsent text"))
    }
}
