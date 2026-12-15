package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.Scripted
import ai.fleetlayer.mobile.core.Sealing
import ai.fleetlayer.mobile.core.SealedSays
import ai.fleetlayer.mobile.core.SaySealing
import ai.fleetlayer.mobile.core.SayImage
import ai.fleetlayer.mobile.core.SayFile
import ai.fleetlayer.mobile.core.OutboxMessage
import ai.fleetlayer.mobile.core.HexColour
import ai.fleetlayer.mobile.core.SessionIcon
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
    private val picture get() = SharedItem(null, png, png.size.toLong())
    private val pdf = "%PDF-1.7 a report".encodeToByteArray()

    /** The fleet's answer for `api@mac`, which takes files when `files`. */
    private fun fleet(files: Boolean): String {
        val takes = if (files) ""","files":{"max":4,"maxBytes":100,"totalBytes":1000}""" else ""
        return """{"nodes":[],"sessions":[{"node":"mac","sessionId":"1","meta":{"tab":"api","capabilities":{"say":{"pictures":{"max":4}$takes}}},"status":"idle"}]}"""
    }

    @Test
    fun aFileGoesAsItIsToASessionThatTakesFiles() = runTest {
        val asked = mutableListOf<APIRequest>()
        val share = ShareIn(handoff(), tokens(home), { Scripted { r -> asked += r; if (r.path == "v1/fleet") 200 to fleet(true) else 200 to "{}" } }, tiny)
        share.refresh()
        share.chosen = "api@mac"
        assertTrue(share.send("", listOf(SharedItem("../Q3 report.pdf", pdf, pdf.size.toLong()), picture)))
        val sent = body(asked.single { it.path == "v1/sessions/say" })
        assertTrue(""""files":[{"data":"${kotlin.io.encoding.Base64.Default.encode(pdf)}","name":"Q3 report.pdf"}]""" in sent, sent)
        assertTrue(""""mediaType":"image/png"""" in sent, sent)
    }

    @Test
    fun aFileIsRefusedHereWhenItsTooBigOrTheSessionTakesNone() = runTest {
        var said = false
        val share = ShareIn(handoff(), tokens(home), { Scripted { r -> if (r.path == "v1/fleet") 200 to fleet(false) else { said = true; 200 to "{}" } } }, tiny)
        share.refresh()
        share.chosen = "api@mac"
        assertFalse(share.send("", listOf(SharedItem("report.pdf", pdf, pdf.size.toLong()))))
        assertEquals("This session takes pictures, not other files.", (share.state as ShareState.Failed).why)
        val big = ShareIn(handoff(), tokens(home), { Scripted { r -> if (r.path == "v1/fleet") 200 to fleet(true) else { said = true; 200 to "{}" } } }, tiny)
        big.refresh()
        big.chosen = "api@mac"
        assertFalse(big.send("", listOf(SharedItem("film.mov", null, 9_000_000))))
        assertEquals("film.mov is too big to send: at most 1 KB a file.", (big.state as ShareState.Failed).why)
        assertFalse(said)
    }

    @Test
    fun aMessagePastTheLimitCanGoAsAFileOnlyToASessionThatTakesFiles() = runTest {
        // sc-10565: the share sheet offers "Send as a file" only where the file can go.
        val takes = ShareIn(handoff(), tokens(home), { Scripted { r -> if (r.path == "v1/fleet") 200 to fleet(true) else 200 to "{}" } }, tiny)
        takes.refresh()
        takes.chosen = "api@mac"
        assertTrue(takes.takesFiles)
        val words = ShareIn(handoff(), tokens(home), { Scripted { r -> if (r.path == "v1/fleet") 200 to fleet(false) else 200 to "{}" } }, tiny)
        words.refresh()
        words.chosen = "api@mac"
        assertFalse(words.takesFiles)
        // One the fleet hasn't answered for yet is taken to: the fleet checks the file when it goes.
        val unknown = ShareIn(handoff(), tokens(home), { Scripted { 200 to "{}" } }, tiny)
        unknown.chosen = "docs@mac"
        assertTrue(unknown.takesFiles)
        // The words, moved into a file, go as one beside an empty message.
        val asked = mutableListOf<APIRequest>()
        val share = ShareIn(handoff(), tokens(home), { Scripted { r -> asked += r; if (r.path == "v1/fleet") 200 to fleet(true) else 200 to "{}" } }, tiny)
        share.refresh()
        share.chosen = "api@mac"
        val long = "x".repeat(60).encodeToByteArray()
        assertTrue(share.send("", listOf(SharedItem("message-20261208.txt", long, long.size.toLong()))))
        val sent = body(asked.single { it.path == "v1/sessions/say" })
        assertTrue(""""name":"message-20261208.txt"""" in sent, sent)
    }

    /** A raw photo, or anything the platform called a picture, is drawn afresh or refused: never sent with its metadata. */
    @Test
    fun aPictureThatCantBeDrawnAfreshIsRefusedNotSentAsItIs() = runTest {
        var said = false
        val tiff = byteArrayOf(0x49, 0x49, 0x2A, 0, 8, 0, 0, 0, 1, 2, 3)
        for (item in listOf(SharedItem("IMG_1.DNG", tiff, tiff.size.toLong()), SharedItem("photo", pdf, pdf.size.toLong(), image = true))) {
            val share = ShareIn(handoff(), tokens(home), { Scripted { r -> if (r.path == "v1/fleet") 200 to fleet(true) else { said = true; 200 to "{}" } } }, { _, _ -> null })
            share.refresh()
            share.chosen = "api@mac"
            assertTrue(item.picture)
            assertFalse(share.send("", listOf(item)))
        }
        assertFalse(said)
    }

    @Test
    fun theSessionOpenedLastComesFirstAndIsChosenThenThoseThatNeedThePerson() {
        val share = ShareIn(handoff(), tokens(home, work), { Scripted { 200 to "{}" } }, tiny)
        assertEquals(listOf("docs@mac", "site@vm", "api@mac"), share.sessions.map { it.address })
        assertEquals("docs@mac", share.chosen)
    }

    @Test
    fun aSessionAtItsUsageLimitIsNotSortedWithThoseThatNeedThePerson() {
        val sessions = listOf(
            HandoffSession("api@mac", "api", "mac", "idle"),
            HandoffSession("search@mac", "search", "mac", "blocked", StatusMark.OUT_OF_USAGE),
            HandoffSession("site@vm", "site", "vm", "blocked", StatusMark.NEEDS_YOU),
        )
        assertEquals(listOf("site@vm", "api@mac", "search@mac"), ShareIn.order(sessions, null).map { it.address })
        assertEquals(StatusMark.OUT_OF_USAGE, sessions[1].shownMark)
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
        assertTrue(share.send("look at this", listOf(picture)))
        assertIs<ShareState.Sent>(share.state)
        val say = asked.single { it.path == "v1/sessions/say" }
        val sent = body(say)
        assertTrue("\"to\":\"api@mac\"" in sent, sent)
        assertTrue("look at this" in sent, sent)
        assertTrue("\"mediaType\":\"image/png\"" in sent, sent)
    }

    /** The fleet's answer for `api@mac`, on a machine that takes sealed messages. */
    private val sealedFleet =
        """{"nodes":[{"name":"mac","link":{"capabilities":["${SealedSays.CAPABILITY}"]}}],"sessions":[{"node":"mac","sessionId":"1","meta":{"tab":"api"},"status":"idle"}]}"""

    /** Seals as `answer` says, recording where each message was going. */
    private class Sealer(val answer: Sealing) : SaySealing {
        val targets = mutableListOf<SealTarget?>()
        var target: (String) -> SealTarget? = { null }
        override suspend fun seal(message: OutboxMessage, images: List<SayImage>, files: List<SayFile>): Sealing {
            targets += target(message.to)
            return answer
        }
    }

    private fun sealing(sealer: Sealer): (HandoffFleet, (String) -> SealTarget?) -> SaySealing? = { _, target -> sealer.also { it.target = target } }

    @Test
    fun theShareSheetSendsSealedWhereItCan() = runTest {
        val asked = mutableListOf<APIRequest>()
        val sealer = Sealer(Sealing.Sealed("sealed-bytes"))
        val share = ShareIn(
            handoff(), tokens(home), { Scripted { r -> asked += r; if (r.path == "v1/fleet") 200 to sealedFleet else 200 to "{}" } }, tiny,
            sealingFor = sealing(sealer),
        )
        share.chosen = "api@mac"
        assertTrue(share.send("hello", emptyList()))
        assertEquals(listOf<SealTarget?>(SealTarget("mac", "1", true)), sealer.targets, "it asked the fleet which machines take sealed messages first")
        val sent = body(asked.single { it.path == "v1/sessions/say" })
        assertTrue("\"sealed\":\"sealed-bytes\"" in sent, sent)
        assertFalse("hello" in sent, sent)
    }

    /** A share sheet for `api@mac` on [sealedFleet]: counts what it says, and leaves what waits in its own folder. */
    private class Counted(val share: ShareIn, val says: () -> Int, val left: MemoryFolder)

    private fun counted(sealingFor: (HandoffFleet, (String) -> SealTarget?) -> SaySealing?, fleet: String = sealedFleet, answer: Pair<Int, String> = 200 to "{}"): Counted {
        var says = 0
        val left = MemoryFolder()
        val share = ShareIn(
            handoff(), tokens(home), { Scripted { r -> if (r.path == "v1/fleet") 200 to fleet else { says++; answer } } }, tiny,
            sentFolder = left, sealingFor = sealingFor,
        )
        share.chosen = "api@mac"
        return Counted(share, { says }, left)
    }

    @Test
    fun aMessageTheShareSheetCantSealNeverGoesInTheClearToAMachineThatTakesSealedOnes() = runTest {
        // However it comes to be unsealed: no sealing for the fleet (the phone doesn't approve, or the app hasn't said
        // who seals), or a sealer that answers Clear (the key isn't vouched yet, the approver can't be read), or one
        // that refuses. Each waits for the app under its own ID, and nothing is said.
        for (sealingFor in listOf<(HandoffFleet, (String) -> SealTarget?) -> SaySealing?>(
            { _, _ -> null },
            sealing(Sealer(Sealing.Clear)),
            sealing(Sealer(Sealing.Refused("Not sent."))),
        )) {
            val c = counted(sealingFor)
            assertTrue(c.share.send("hello", emptyList()))
            assertEquals(0, c.says(), "never said in the clear")
            assertEquals(ShareState.Queued(ShareIn.SEALED_BY_APP), c.share.state)
            assertTrue(c.left.names().any { it.endsWith(".json") }, "left for the app")
        }
        // The sign-in service can't be reached: it waits for the app, saying so.
        val later = counted(sealing(Sealer(Sealing.TryLater(SaySealer.UNREACHABLE))))
        assertTrue(later.share.send("hello", emptyList()))
        assertEquals(0, later.says())
        assertEquals(ShareState.Queued(SaySealer.UNREACHABLE), later.share.state)
    }

    @Test
    fun aMachineThatDoesntTakeSealedMessagesGetsItInTheClear() = runTest {
        val plain = """{"nodes":[{"name":"mac"}],"sessions":[{"node":"mac","sessionId":"1","meta":{"tab":"api"},"status":"idle"}]}"""
        val c = counted(sealing(Sealer(Sealing.Clear)), fleet = plain)
        assertTrue(c.share.send("hello", emptyList()))
        assertEquals(1, c.says())
        assertIs<ShareState.Sent>(c.share.state)
    }

    @Test
    fun turnedAwayInTheClearWhereTheFleetDidntSayWhereItGoesItWaitsForTheApp() = runTest {
        // The fleet's answer doesn't list the session, and its machine refuses a message in the clear.
        val c = counted(sealing(Sealer(Sealing.Clear)), fleet = """{"nodes":[],"sessions":[]}""", answer = 403 to """{"error":"this node takes people's messages only sealed to it"}""")
        assertTrue(c.share.send("hello", emptyList()))
        assertEquals(1, c.says())
        assertEquals(ShareState.Queued(ShareIn.SEALED_BY_APP), c.share.state)
    }

    @Test
    fun theHandoffCarriesWhoSeals() {
        val fleet = HandoffFleet(home, emptyList(), sealing = HandoffSealing("apk_1", "https://signin.example"))
        assertEquals(fleet, HandoffFleet.fromJson(fleet.toJson()))
        assertNull(HandoffFleet.fromJson(HandoffFleet(home, emptyList()).toJson()).sealing)
    }

    @Test
    fun noAnswerSaysSoAndSendsNothingElse() = runTest {
        val share = ShareIn(handoff(), tokens(home), { Scripted { throw IllegalStateException("offline") } }, tiny)
        assertFalse(share.send("", listOf(picture)))
        assertEquals("Couldn't reach fleet.example.com. Try again.", (share.state as ShareState.Failed).why)
    }

    @Test
    fun aPictureThatCantBeSentStopsTheMessage() = runTest {
        var said = false
        val share = ShareIn(handoff(), tokens(home), { Scripted { said = true; 200 to "{}" } }, { _, _ -> null })
        assertFalse(share.send("", listOf(picture)))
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
    private val picture get() = SharedItem(null, png, png.size.toLong())

    @Test
    fun whatTheShareSheetSentIsLeftForTheAppAndTakenOncePerFleet() = runTest {
        val folder = MemoryFolder()
        val handoff = Handoff(listOf(HandoffFleet(home, listOf(HandoffSession("api@mac", "api", "mac", "idle")), last = "api@mac")))
        val tokens = MemoryTokens().also { it.set("token", home.tokenName) }
        val share = ShareIn(handoff, tokens, { Scripted { 200 to """{"delivered":true}""" } }, { b, _ -> b }, sentFolder = folder)
        assertTrue(share.send("Look at this", listOf(picture)))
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
        assertTrue(share.send("Look at this", listOf(picture)))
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
    fun aQueuedSharesFilesWaitWithItAndASentOnesAreOnlyNamed() = runTest {
        val handoff = Handoff(listOf(HandoffFleet(home, listOf(HandoffSession("api@mac", "api", "mac", "idle")), last = "api@mac")))
        val tokens = MemoryTokens().also { it.set("token", home.tokenName) }
        val pdf = "%PDF-1.7".encodeToByteArray()
        val file = SharedItem("plan.pdf", pdf, pdf.size.toLong())
        val queued = MemoryFolder()
        ShareIn(handoff, tokens, { Scripted { 409 to busy } }, { b, _ -> b }, sentFolder = queued).send("", listOf(file))
        val waiting = SharedMessage.take(queued, home).single().first
        assertEquals("plan.pdf", waiting.files.single().name)
        assertContentEquals(pdf, waiting.files.single().bytes)
        val went = MemoryFolder()
        ShareIn(handoff, tokens, { Scripted { 200 to "{}" } }, { b, _ -> b }, sentFolder = went).send("", listOf(file))
        assertEquals(1, went.files.size, "${went.files.keys}")
        val sent = SharedMessage.take(went, home).single().first
        assertEquals(SharedFile("plan.pdf", pdf.size), sent.files.single())
    }

    @Test
    fun noAnswerWaitsForTheAppUnderTheSameID() = runTest {
        val folder = MemoryFolder()
        val handoff = Handoff(listOf(HandoffFleet(home, listOf(HandoffSession("api@mac", "api", "mac", "idle")), last = "api@mac")))
        val tokens = MemoryTokens().also { it.set("token", home.tokenName) }
        val share = ShareIn(handoff, tokens, { Scripted { throw IllegalStateException("offline") } }, { b, _ -> b }, sentFolder = folder)
        assertTrue(share.send("", listOf(picture)))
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

    private fun tokens(vararg accounts: Account) = MemoryTokens().also { t -> accounts.forEach { t.set("token", it.tokenName) } }

    private val tiny: suspend (ByteArray, Int) -> ByteArray? = { bytes, _ -> bytes }

    private fun one() = Handoff(listOf(HandoffFleet(home, listOf(HandoffSession("api@mac", "api", "mac", "idle")), last = "api@mac")))

    private val leftUnchecked = """{"code":-32012,"message":"Its first line is shown as a pasted block","data":{"reason":"left_unchecked","typed":"left"}}"""

    /** A long first line left as a pasted block is held in the box, not failed: Send anyway enters it under its ID (sc-10412). */
    @Test
    fun aMessageHeldInTheBoxIsSentAnywayUnderItsID() = runTest {
        val folder = MemoryFolder()
        val asked = mutableListOf<APIRequest>()
        val share = ShareIn(one(), tokens(home), {
            Scripted { r ->
                asked += r
                if (r.path == "v1/sessions/say") 409 to leftUnchecked else 200 to """{"done":"sent","with":["x"]}"""
            }
        }, tiny, sentFolder = folder)
        assertFalse(share.send("a long first paragraph", emptyList()))
        val held = assertIs<ShareState.Held>(share.state)
        assertTrue("pasted block" in held.why, held.why)
        assertTrue(folder.files.isEmpty(), "nothing for the app: it's in the session's box, ${folder.files.keys}")
        assertTrue(share.sendAnyway())
        assertIs<ShareState.Sent>(share.state)
        val id = Regex("\"messageId\":\"([^\"]+)\"").find(body(asked.first { it.path == "v1/sessions/say" }))!!.groupValues[1]
        val anyway = asked.single { it.path == "v1/sessions/send-anyway" }
        assertTrue("\"messageId\":\"$id\"" in body(anyway), body(anyway))
        assertEquals("a long first paragraph", SharedMessage.take(folder, home).single().first.text)
    }

    @Test
    fun aBoxEmptiedMeanwhileIsntCalledSent() = runTest {
        val share = ShareIn(one(), tokens(home), {
            Scripted { r -> if (r.path == "v1/sessions/say") 409 to leftUnchecked else 409 to """{"error":"nothing"}""" }
        }, tiny, sentFolder = MemoryFolder())
        share.send("hi", emptyList())
        assertFalse(share.sendAnyway())
        assertTrue("empty" in (share.state as ShareState.Failed).why)
    }

    /** Send again after no answer goes under the same ID, so the control plane never types it twice (sc-10411). */
    @Test
    fun sendAgainReusesTheIDUntilTheWordsChange() = runTest {
        val ids = mutableListOf<String>()
        var answer = false
        val share = ShareIn(one(), tokens(home), {
            Scripted { r ->
                ids += Regex("\"messageId\":\"([^\"]+)\"").find(body(r))!!.groupValues[1]
                if (answer) 200 to "{}" else throw IllegalStateException("offline")
            }
        }, tiny)
        assertFalse(share.send("hello", emptyList()))
        assertFalse(share.send("hello", emptyList()))
        assertEquals(ids[0], ids[1])
        answer = true
        assertTrue(share.send("hello there", emptyList()))
        assertTrue(ids[2] != ids[0], "changed words are a new message")
    }

    /** What was typed isn't lost when it can't go: the app takes it as the session's draft, and a later send removes it. */
    @Test
    fun whatCouldntGoIsLeftAsTheAppsDraft() = runTest {
        val folder = MemoryFolder()
        var ok = false
        val share = ShareIn(one(), tokens(home), { Scripted { if (ok) 200 to "{}" else 403 to """{"message":"not allowed"}""" } }, tiny, sentFolder = folder)
        assertFalse(share.send("my long thoughts", emptyList()))
        val draft = SharedMessage.take(MemoryFolder().also { copy -> folder.files.forEach { (k, v) -> copy.write(k, v) } }, home).single().first
        assertTrue(draft.draft)
        assertEquals(listOf("api@mac", "my long thoughts"), listOf(draft.to, draft.text))
        ok = true
        assertTrue(share.send("my long thoughts", emptyList()))
        val left = SharedMessage.take(folder, home)
        assertEquals(listOf(false), left.map { it.first.draft }, "only the sent one is left")
    }

    @Test
    fun cancellingBeforeAnyTryKeepsNoDraft() {
        val folder = MemoryFolder()
        ShareIn(one(), tokens(home), { Scripted { 200 to "{}" } }, tiny, sentFolder = folder).keepDraft("never mind")
        assertTrue(folder.files.isEmpty())
    }

    @Test
    fun initialsAreTheFirstLettersOfTheFirstTwoWords() {
        assertEquals("F", initials("fleetlayer"))
        assertEquals("FM", initials("Fleetlayer mobile"))
        assertEquals("HP", initials("homeserver-pve"))
        assertEquals("A1", initials("api 1 x"))
        assertEquals("É", initials("élan"))
        assertEquals("", initials(""))
    }

    @Test
    fun aSuggestionTakesItsIconElseInitialsOnAColourItsNameKeeps() {
        val red = HexColour.parse("#FF0000")!!
        assertEquals(SuggestionArt(red.rgb, HexColour.Rgb(1.0, 1.0, 1.0), "★", glyph = true), SuggestionArt.of("x", SessionIcon(icon = "star", colour = red)) { "★" })
        assertEquals("FL", SuggestionArt.of("x", SessionIcon(text = "FL")) { null }.text)
        val plain = SuggestionArt.of("fleetlayer mobile", null) { null }
        assertEquals("FM", plain.text)
        assertEquals(plain, SuggestionArt.of("fleetlayer mobile", null) { null })
        assertEquals(HexColour.Rgb(0.1, 0.1, 0.1), SuggestionArt.of("y", SessionIcon(colour = HexColour.parse("#FFFFFF")!!)) { null }.ink)
    }

    /** A fleet pinned to its control plane's key (sc-11359). */
    private val pinned = home.copy(pins = listOf("q1-v_Z8KdRgXh0bN3cWm4yTfLpA2sE7uJiO9xYz6Hk0"))

    @Test
    fun aPinnedFleetsPinsGoWithItToTheShareSheetAndBack() = runTest {
        val written = Handoff(listOf(HandoffFleet(pinned, listOf(HandoffSession("api@mac", "api", "mac", "idle")), last = "api@mac")))
        val read = Handoff.fromJson(written.toJson())
        assertEquals(pinned.pins, read.fleets.single().account.pins)
        assertEquals(emptyList(), Handoff.fromJson(written.copy(fleets = written.fleets.map { it.copy(account = home) }).toJson()).fleets.single().account.pins, "a handoff without pins reads as none")
        // The share sheet's requests carry the device token: over the fleet's pins.
        val endpoints = mutableListOf<Endpoint>()
        val folder = MemoryFolder()
        val share = ShareIn(read, tokens(pinned), { endpoints += it; Scripted { 200 to """{"delivered":true}""" } }, tiny, sentFolder = folder)
        assertTrue(share.send("Look at this", emptyList()))
        assertTrue(endpoints.isNotEmpty() && endpoints.all { it.pins == pinned.pins }, "$endpoints")
        assertEquals(pinned.pins, SharedMessage.take(folder, pinned).single().first.account.pins)
    }
}
