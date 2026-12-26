package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.QueryItem
import ai.fleetlayer.mobile.core.AnswerDraft
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.SessionForm
import ai.fleetlayer.mobile.core.FormAnswer
import ai.fleetlayer.mobile.core.DraftFiles
import ai.fleetlayer.mobile.core.OutboxFile
import ai.fleetlayer.mobile.core.TimelineItem
import ai.fleetlayer.mobile.core.PromptAnswer
import ai.fleetlayer.mobile.core.SayImage
import ai.fleetlayer.mobile.core.Session
import ai.fleetlayer.mobile.core.Status
import ai.fleetlayer.mobile.core.TimelineRow
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.TransportResponse
import ai.fleetlayer.mobile.demo.DemoOptions
import ai.fleetlayer.mobile.demo.DemoServer
import ai.fleetlayer.mobile.demo.DemoTransport
import ai.fleetlayer.mobile.ui.Markdown
import ai.fleetlayer.mobile.ui.Span
import kotlin.test.AfterTest
import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertSame
import kotlin.test.assertTrue
import kotlin.time.Duration.Companion.hours
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlin.time.Duration.Companion.minutes
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put

/** The made-up fleet, except that answers to questions don't get there while [cut]. */
private class CutAnswers(private val inner: Transport) : Transport {
    var cut = true

    override suspend fun send(request: APIRequest): TransportResponse {
        if (cut && request.path.endsWith("sessions/form-answer")) throw IllegalStateException("no connection")
        return inner.send(request)
    }
}

/** The made-up fleet, holding each answer to a question until it's let go. */
private class HeldAnswers(private val inner: Transport) : Transport {
    val held = kotlinx.coroutines.CompletableDeferred<Unit>()
    var asked = 0

    override suspend fun send(request: APIRequest): TransportResponse {
        if (request.path.endsWith("sessions/form-answer")) {
            asked++
            held.await()
        }
        return inner.send(request)
    }
}

/**
 * The made-up fleet, keeping the body of every answer to a question that got there, and answering with [reply] in
 * place of the fleet when it's set. Answers don't get there while [cut].
 */
private class FormAnswers(private val inner: Transport) : Transport {
    var cut = false
    var reply: String? = null
    val sent = mutableListOf<String>()

    override suspend fun send(request: APIRequest): TransportResponse {
        if (!request.path.endsWith("sessions/form-answer")) return inner.send(request)
        if (cut) throw IllegalStateException("no connection")
        sent += request.body?.decodeToString().orEmpty()
        return reply?.let { TransportResponse(200, it.encodeToByteArray()) } ?: inner.send(request)
    }
}

/** The made-up fleet, except that nothing said to a session gets there. */
private class NoSaying(private val inner: Transport) : Transport {
    override suspend fun send(request: APIRequest): TransportResponse {
        if (request.path.endsWith("sessions/say")) throw IllegalStateException("no connection")
        return inner.send(request)
    }
}

/**
 * The made-up fleet, except that `to`'s transcript is [count] messages of 1,000 bytes each, as long as the test makes
 * it. Like a node, a forward read (`after`) sends at most [forward] messages, and a tail the messages that begin in it.
 * Every page asked for is kept in [asked].
 */
private class LongTranscript(private val inner: Transport, private val to: String) : Transport {
    var count = 0
    val forward = 20
    val asked = mutableListOf<List<QueryItem>>()

    override suspend fun send(request: APIRequest): TransportResponse {
        val query = request.query.associate { it.name to it.value }
        if (!request.path.endsWith("sessions/timeline") || query["to"] != to || query["agentId"] != null) return inner.send(request)
        asked += request.query
        val size = count * STEP
        val after = query["after"]?.toLong()
        val from = after ?: ((size - (query["tail"]?.toLong() ?: (2L shl 20))).coerceAtLeast(0) + STEP - 1) / STEP * STEP
        val to = if (after != null) minOf(size, after + forward * STEP) else size
        val items = (from / STEP until to / STEP).map { n ->
            buildJsonObject {
                put("id", "${n * STEP}.0")
                put("kind", "assistant")
                put("text", "Message $n")
            }
        }
        val page = buildJsonObject {
            put("sessionId", "long-1")
            put("epoch", "a")
            put("size", size)
            put("offset", from)
            put("next", to)
            put("items", JsonArray(items))
        }
        return TransportResponse(200, page.toString().encodeToByteArray())
    }

    companion object {
        const val STEP = 1000L
    }
}

@OptIn(ExperimentalCoroutinesApi::class)
class ChatsTests {
    private val options = DemoOptions(frozen = true, numbered = false)
    private val account = Account(id = "", address = DemoOptions.ADDRESS, handle = "sam")

    @AfterTest
    fun unfreeze() {
        DisplayClock.fixed = null
    }

    /** A model on the made-up fleet, with its fleet heard, keeping what it saves in [store]. */
    private fun TestScope.model(
        store: PhoneStore = MemoryStore(),
        options: DemoOptions = this@ChatsTests.options,
        sharedSent: Folder? = null,
        transport: ((Transport) -> Transport)? = null,
    ): AppModel {
        DisplayClock.fixed = options.launched
        val server = DemoServer(options, backgroundScope)
        val scope = CoroutineScope(backgroundScope.coroutineContext + Job(backgroundScope.coroutineContext[Job]))
        val model = AppModel(
            scope,
            { DemoTransport(server, it.address).let { inner -> transport?.invoke(inner) ?: inner } },
            listOf(account),
            keepSettings = {},
            jitter = { 0.0 },
            stores = { store },
            sharedSent = sharedSent,
        )
        runCurrent()
        return model
    }

    private fun AppModel.tab(tab: String): Session = fleet.sessions.first { it.tab == tab }

    private fun AppModel.chats(): Chats = assertNotNull(chats)

    /** A control plane that refuses Clear and Stop with `body` (409). */
    private class Refusing(private val inner: Transport, private val body: String) : Transport {
        override suspend fun send(request: APIRequest): TransportResponse =
            if (request.path.endsWith("clear-input") || request.path.endsWith("interrupt")) TransportResponse(409, body.encodeToByteArray())
            else inner.send(request)
    }

    @Test
    fun aRefusedClearSaysTheNodesWhy() = runTest {
        val why = """{"message":"web is waiting on a prompt: answer it first, so nothing was cleared"}"""
        val model = model(transport = { Refusing(it, why) })
        val session = model.fleet.sessions.first()
        assertEquals("Web is waiting on a prompt: answer it first, so nothing was cleared.", model.chats().clearInput(session))
        // A proxy's page, or nothing, says the plain line.
        for (body in listOf("<html><body>409</body></html>", "")) {
            val plain = model(transport = { Refusing(it, body) })
            assertEquals("It can't be cleared right now.", plain.chats().clearInput(plain.fleet.sessions.first()))
        }
    }

    /** A control plane that answers Send anyway with `status` and `body`, keeping what it was asked. */
    private class SendsAnyway(private val inner: Transport, var status: Int, var body: String) : Transport {
        val asked = mutableListOf<String>()
        override suspend fun send(request: APIRequest): TransportResponse {
            if (!request.path.endsWith("send-anyway")) return inner.send(request)
            asked += request.body?.decodeToString().orEmpty()
            return TransportResponse(status, body.encodeToByteArray())
        }
    }

    @Test
    fun aHeldMessageTheOutboxNoLongerHasCanBeSentAnyway() = runTest {
        var plane: SendsAnyway? = null
        val model = model(transport = { SendsAnyway(it, 200, "{}").also { t -> plane = t } })
        val chats = model.chats()
        val session = model.fleet.sessions.first()
        assertEquals(emptyList(), chats.heldElsewhere(session.copy(leftSays = null)))
        // Counted as sent here, or sent from another device, and put back in the box: offered for Send anyway.
        val held = session.copy(leftSays = listOf("m-elsewhere"))
        assertEquals(listOf("m-elsewhere"), chats.heldElsewhere(held))
        assertNull(chats.sendHeld(held, "m-elsewhere"))
        val asked = assertNotNull(plane).asked.single()
        assertTrue("\"messageId\":\"m-elsewhere\"" in asked && "\"to\":\"${held.address}\"" in asked, asked)
        // Gone from the box meanwhile, or the node says why not.
        plane!!.status = 409
        plane!!.body = """{"error":"nothing"}"""
        assertEquals("It's no longer in the input box.", chats.sendHeld(held, "m-elsewhere"))
        plane!!.body = """{"error":"conflict","data":{"reason":"prompt"}}"""
        assertEquals("The session is showing a prompt. Answer it first, then send this.", chats.sendHeld(held, "m-elsewhere"))
    }

    @Test
    fun aConversationShowsItsNewestPageThenOlderOnesAsTheyAreAskedFor() = runTest {
        val model = model()
        val chats = model.chats()
        val planning = model.tab("planning")
        val conversation = chats.conversation(planning)
        chats.refresh(planning)
        assertTrue(conversation.loaded)
        assertNull(conversation.problem)
        val first = chats.entries(planning)
        assertTrue(first.isNotEmpty())
        val count = conversation.timeline.items.size
        if (conversation.timeline.hasOlder) {
            assertEquals("older", first.first().id)
            chats.older(planning)
            assertTrue(conversation.timeline.items.size > count)
        }
        // Every row has its own key, so the list keeps its place as rows arrive.
        val ids = chats.entries(planning).map { it.id }
        assertEquals(ids.size, ids.toSet().size)
    }

    @Test
    /** sc-12967: the account rotation's move, at its place in time. */
    fun theMoveSitsBetweenWhatCameBeforeItAndAfter() = runTest {
        val model = model()
        val chats = model.chats()
        val planning = model.tab("planning")
        chats.refresh(planning)
        val entries = chats.entries(planning)
        val moves = entries.filter { it.kind is ChatEntry.Kind.Moved }
        assertEquals(1, moves.size)
        val move = moves.single().kind as ChatEntry.Kind.Moved
        assertEquals("account rotation", move.by)
        // Everything above it is older, everything under it newer: here, under the last turn's time and above the next ask.
        val at = entries.indexOf(moves.single())
        assertTrue(entries[at - 1].kind is ChatEntry.Kind.Done)
        val next = ((entries[at + 1].kind as ChatEntry.Kind.Row).row as TimelineRow.Item).item
        assertEquals(TimelineItem.Kind.USER, next.kind)
        assertTrue(next.date!! > move.at)
        assertTrue(entries.take(at).mapNotNull { it.rowAt() }.all { it <= move.at })
        assertTrue(entries.drop(at + 1).mapNotNull { it.rowAt() }.all { it > move.at })
    }

    @Test
    fun aMoveAfterEverythingComesLastAndOneOlderThanThePageWaits() = runTest {
        val model = model()
        val chats = model.chats()
        val planning = model.tab("planning")
        chats.refresh(planning)
        val items = chats.conversation(planning).timeline.items
        val newest = items.mapNotNull { it.date }.max()
        val late = planning.copy(moved = Session.Move((newest + 1.hours).toString(), "account rotation"))
        val lateEntries = chats.entries(late)
        val after = lateEntries.indexOfFirst { it.kind is ChatEntry.Kind.Moved }
        assertTrue(after > 0)
        assertTrue(lateEntries.take(after).mapNotNull { it.rowAt() }.all { it < newest + 1.hours })
        // Older than the oldest loaded item while older pages remain: it shows once they're loaded, never at the top.
        if (chats.conversation(planning).timeline.hasOlder) {
            val oldest = items.mapNotNull { it.date }.min()
            val early = planning.copy(moved = Session.Move((oldest - 1.hours).toString(), "account rotation"))
            assertTrue(chats.entries(early).none { it.kind is ChatEntry.Kind.Moved })
        }
    }

    private fun ChatEntry.rowAt(): kotlin.time.Instant? = (kind as? ChatEntry.Kind.Row)?.row?.at

    @Test
    fun theEntriesAreMadeOnceUntilSomethingTheyShowChanges() = runTest {
        val model = model()
        val chats = model.chats()
        val planning = model.tab("planning")
        chats.refresh(planning)
        val first = chats.entries(planning)
        assertSame(first, chats.entries(planning))
        chats.conversation(planning).open = setOf("anything")
        assertTrue(first !== chats.entries(planning))
    }

    /** The messages held for `session`, by number, oldest first. */
    private fun Chats.held(session: Session): List<Long> =
        conversation(session).timeline.items.map { it.id.offset / LongTranscript.STEP }

    @Test
    fun openingASessionLongAfterLandsOnItsNewestMessagesInOneAsk() = runTest {
        // Nathan, 22 Dec 2026 (sc-13389): back on the phone after hours on the computer, the conversation crept
        // forward page after page instead of showing the latest at once.
        lateinit var long: LongTranscript
        val model = model(transport = { inner -> LongTranscript(inner, "planning@server").also { long = it } })
        val chats = model.chats()
        val planning = model.tab("planning")
        long.count = 50
        chats.refresh(planning, newest = true)
        assertEquals((0L until 50).toList(), chats.held(planning))
        // Hours of work elsewhere: 5,000 messages, 5 MB.
        long.count = 5000
        long.asked.clear()
        chats.refresh(planning, newest = true)
        assertEquals(1, long.asked.size, "one ask: ${long.asked}")
        assertNull(long.asked.single().firstOrNull { it.name == "after" })
        assertEquals(4999L, chats.held(planning).last())
        assertTrue(chats.conversation(planning).timeline.hasOlder, "what came between loads on scrolling up")
        chats.older(planning)
        assertEquals(4999L, chats.held(planning).last())
        assertTrue(chats.held(planning).first() < 4904L)
    }

    @Test
    fun aFewNewMessagesJoinWhatsHeldOnOpening() = runTest {
        lateinit var long: LongTranscript
        val model = model(transport = { inner -> LongTranscript(inner, "planning@server").also { long = it } })
        val chats = model.chats()
        val planning = model.tab("planning")
        long.count = 50
        chats.refresh(planning, newest = true)
        long.count = 53
        chats.refresh(planning, newest = true)
        assertEquals((0L until 53).toList(), chats.held(planning), "nothing held is dropped when the newest page joins it")
    }

    @Test
    fun fallingFarBehindWhileReadingTheNewestSkipsToItButNotWhenScrolledUp() = runTest {
        lateinit var long: LongTranscript
        val model = model(transport = { inner -> LongTranscript(inner, "planning@server").also { long = it } })
        val chats = model.chats()
        val planning = model.tab("planning")
        long.count = 50
        chats.refresh(planning, newest = true)
        long.count = 5000
        // Scrolled up: reading on from where it was, a page at a time, keeps what's being read.
        long.asked.clear()
        chats.refresh(planning, jump = false)
        assertEquals(listOf("after"), long.asked.map { q -> q.first { it.name != "to" }.name })
        assertEquals(0L, chats.held(planning).first())
        assertEquals(69L, chats.held(planning).last())
        // At the newest: one page shows how far behind it is, and the next ask is the newest page.
        long.asked.clear()
        chats.refresh(planning)
        assertEquals(2, long.asked.size, "${long.asked}")
        assertEquals(4999L, chats.held(planning).last())
    }

    @Test
    fun aMessageToAnIdleSessionShowsAtOnceAndKeepsItsPlaceWhenTheSessionHasIt() = runTest {
        val model = model()
        val chats = model.chats()
        val planning = model.tab("planning")
        chats.refresh(planning)
        chats.say("Check the release notes", planning)
        val id = chats.sent.single().id
        val mine = chats.entries(planning).single { it.id == "sent-$id" }
        assertTrue(mine.kind is ChatEntry.Kind.Mine)
        runCurrent()
        // Delivered: nothing waits.
        assertTrue(chats.outbox.pending(planning.address).isEmpty())
        chats.refresh(planning)
        val shown = chats.entries(planning).single { it.id == "sent-$id" }
        val row = (shown.kind as ChatEntry.Kind.Row).row as TimelineRow.Item
        assertEquals(TimelineItem.Kind.USER, row.item.kind)
        assertEquals("Check the release notes", row.item.text)
        advanceTimeBy(2.seconds)
        runCurrent()
        chats.refresh(planning)
        val last = chats.entries(planning).mapNotNull { ((it.kind as? ChatEntry.Kind.Row)?.row as? TimelineRow.Item)?.item }.last()
        assertEquals("Done. You said: Check the release notes", last.text)
    }

    @Test
    fun aMessageWithAPictureKeepsItsPictureOnceTheSessionHasIt() = runTest {
        val model = model()
        val chats = model.chats()
        val planning = model.tab("planning")
        chats.refresh(planning)
        for (words in listOf("Look at this", "")) {
            val picture = assertNotNull(chats.pictures.keep(ai.fleetlayer.mobile.demo.DemoPicture.png, 1 shl 22))
            chats.say(words, planning, listOf(picture))
            val id = chats.sent.last().id
            runCurrent()
            chats.refresh(planning)
            val shown = chats.entries(planning).single { it.id == "sent-$id" }
            assertTrue(shown.kind is ChatEntry.Kind.Row, "the session's copy, paired: $shown")
            assertEquals(listOf(picture), chats.sent.single { it.id == id }.images)
            // Long after: still paired, the picture still kept.
            advanceTimeBy(30.minutes)
            runCurrent()
            chats.tidySent()
            chats.refresh(planning)
            assertTrue(chats.entries(planning).single { it.id == "sent-$id" }.kind is ChatEntry.Kind.Row)
            assertNotNull(chats.pictures.read(picture))
        }
    }

    @Test
    fun aMessageToAWorkingSessionWaitsInItsQueueAndCanBeSentNow() = runTest {
        val model = model()
        val chats = model.chats()
        val docs = model.tab("docs")
        assertEquals(Status.WORKING, docs.status)
        chats.refresh(docs)
        chats.say("Also fix the typo", docs)
        val id = chats.sent.single().id
        // Drawn as waiting from the start, with Send now under it.
        val early = chats.entries(docs).last()
        assertEquals("sent-$id", early.id)
        assertEquals(ChatEntry.Kind.Queued("Also fix the typo", last = true), early.kind)
        // The fleet has it in the session's queue: still its own row, by the same key.
        advanceTimeBy(4.seconds)
        runCurrent()
        val queued = chats.entries(model.tab("docs")).single { it.id == "sent-$id" }
        assertTrue(queued.kind is ChatEntry.Kind.Queued)
        val stale = model.tab("docs")
        assertTrue(stale.queued.orEmpty().any { it.messageId == id })
        assertNull(chats.sendNow(model.tab("docs")))
        chats.refresh(model.tab("docs"))
        val texts = chats.conversation(docs).timeline.items.map { it.text }
        assertTrue("Also fix the typo" in texts)
        // The timeline has it while the fleet still lists it as queued: one row, never two with one key (two stopped
        // the iPhone app's list).
        val both = chats.entries(stale).map { it.id }
        assertEquals(both.distinct(), both)
        assertEquals(1, both.count { it == "sent-$id" })
        // Nothing is left to send now.
        assertEquals("It can't take it right now.", chats.sendNow(model.tab("docs")))
    }

    @Test
    fun aQueuedMessageIsTakenBackToTheMessageBoxToBeChanged() = runTest {
        val model = model()
        val chats = model.chats()
        chats.say("Rename the guide", model.tab("docs"))
        val id = chats.sent.single().id
        advanceTimeBy(4.seconds)
        runCurrent()
        val docs = model.tab("docs")
        assertNull(chats.edit(id, docs, "Rename the guide"))
        assertEquals("Rename the guide", chats.edits[docs.address])
        assertTrue(chats.sent.none { it.id == id })
        // Once it's gone from the session, it can't be taken back again.
        assertEquals("The session already has it.", chats.edit(id, docs, "Rename the guide"))
    }

    @Test
    fun aPromptIsAnsweredOnceAndASecondAnswerIsToldItsGone() = runTest {
        val model = model()
        val chats = model.chats()
        val deploy = model.tab("deploy")
        val prompt = assertNotNull(deploy.prompt)
        assertEquals("prompt-${prompt.id}", chats.entries(deploy).last { it.kind is ChatEntry.Kind.Prompt }.id)
        assertNull(chats.answer(deploy, prompt, listOf(PromptAnswer(pick = 0))))
        assertEquals("That prompt is gone.", chats.answer(deploy, prompt, listOf(PromptAnswer(pick = 0))))
    }

    @Test
    fun aMessageThatCantBeDeliveredWaitsIsKeptOnThePhoneAndCanBeDeleted() = runTest {
        val store = MemoryStore()
        val model = model(store) { NoSaying(it) }
        val chats = model.chats()
        val planning = model.tab("planning")
        chats.say("Is the build green?", planning)
        runCurrent()
        val id = chats.sent.single().id
        assertEquals(listOf(id), chats.outbox.pending(planning.address).map { it.id })
        assertTrue(chats.entries(planning).single { it.id == "sent-$id" }.kind is ChatEntry.Kind.Mine)
        assertNotNull(store.read("outbox"))
        // The app starting again finds it still waiting.
        val again = model(store) { NoSaying(it) }.chats()
        assertEquals(listOf(id), again.outbox.messages.map { it.id })
        assertEquals(listOf(id), again.sent.map { it.id })
        chats.discard(id)
        runCurrent()
        assertTrue(chats.outbox.messages.none { it.id == id })
        assertTrue(chats.sent.none { it.id == id })
        assertTrue(chats.entries(planning).none { it.id == "sent-$id" })
    }

    @Test
    fun aShareTheSessionCouldntTakeYetWaitsInTheOutboxUnderItsIDAndAShareThatWentDoesnt() = runTest {
        val model = model { NoSaying(it) }
        val chats = model.chats()
        val planning = model.tab("planning")
        val at = DisplayClock.now
        chats.adopt(SharedMessage(account, "share-1", planning.address, "Look", at, queued = true, waiting = "someone is typing in it"), emptyList())
        chats.adopt(SharedMessage(account, "share-2", planning.address, "Went", at), emptyList())
        chats.adopt(SharedMessage(account, "share-1", planning.address, "Look", at, queued = true), emptyList())
        runCurrent()
        val waiting = chats.outbox.messages.single()
        assertEquals("share-1", waiting.id)
        assertEquals("someone is typing in it", waiting.waiting)
        assertEquals(listOf("share-1", "share-2"), chats.sent.map { it.id })
    }

    /**
     * A share sheet shown over the app (from the screenshot editor) never sends it to the background, so what it sent
     * is taken when the app is in use again, with its picture (sc-12641).
     */
    @Test
    fun whatAShareSheetOverTheAppSentIsTakenWhenTheAppIsInUseAgain() = runTest {
        val folder = MemoryFolder()
        val model = model(sharedSent = folder)
        val planning = model.tab("planning")
        val picture = kotlin.io.encoding.Base64.Default.encode(ai.fleetlayer.mobile.demo.DemoPicture.png)
        assertTrue(SharedMessage(account, "share-7", planning.address, "Look at this", DisplayClock.now).leave(folder, listOf(SayImage("image/png", picture))))
        model.active()
        // The take reads the folder on the IO dispatcher, outside the test's clock.
        kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.Default) {
            kotlinx.coroutines.withTimeout(5_000) { while (model.chats().sent.none { it.id == "share-7" }) kotlinx.coroutines.delay(10) }
        }
        val sent = model.chats().sent.single { it.id == "share-7" }
        assertEquals(1, sent.images?.size)
        assertTrue(folder.names().isEmpty())
    }

    /** What the share sheet couldn't send becomes the session's draft, after what's typed there, and only once. */
    @Test
    fun aShareThatDidntGoBecomesTheSessionsDraft() = runTest {
        val model = model { NoSaying(it) }
        val chats = model.chats()
        val planning = model.tab("planning")
        val at = DisplayClock.now
        chats.draft(planning.address, "half a thought")
        chats.adopt(SharedMessage(account, "share-1", planning.address, "my long message", at, draft = true), emptyList())
        chats.adopt(SharedMessage(account, "share-1", planning.address, "my long message", at, draft = true), emptyList())
        runCurrent()
        assertEquals("half a thought\n\nmy long message", chats.drafts[planning.address])
        assertTrue(chats.outbox.messages.isEmpty())
        assertTrue(chats.sent.none { it.id == "share-1" })
    }

    @Test
    fun aQueuedSharesFilesAreKeptToGoWithItAndASentOnesAreOnlyNamed() = runTest {
        val model = model { NoSaying(it) }
        val chats = model.chats()
        val planning = model.tab("planning")
        val at = DisplayClock.now
        val bytes = "a,b\n1,2".encodeToByteArray()
        chats.adopt(SharedMessage(account, "share-1", planning.address, "", at, queued = true, files = listOf(SharedFile("t.csv", bytes.size, bytes))), emptyList())
        chats.adopt(SharedMessage(account, "share-2", planning.address, "", at, files = listOf(SharedFile("u.csv", 9))), emptyList())
        runCurrent()
        val file = chats.outbox.messages.single().files!!.single()
        assertEquals("t.csv", file.name)
        assertContentEquals(bytes, chats.pictures.read(file.stored))
        assertEquals(listOf(OutboxFile("u.csv", "", 9)), chats.sent.single { it.id == "share-2" }.files)
    }

    @Test
    fun whatsTypedIsKeptOnceTypingPauses() = runTest {
        val store = MemoryStore()
        val model = model(store)
        val chats = model.chats()
        val planning = model.tab("planning")
        chats.draft(planning.address, "Half a thought")
        assertEquals("Half a thought", chats.drafts[planning.address])
        assertNull(store.read("drafts"))
        advanceTimeBy(500)
        runCurrent()
        assertEquals("Half a thought", model(store).chats().drafts[planning.address])
        chats.draft(planning.address, "")
        assertNull(chats.drafts[planning.address])
    }

    @Test
    fun aQuestionsDraftIsKeptWhileItHasWordsAndGoesWhenItsDoneWith() = runTest {
        val store = MemoryStore()
        val chats = model(store).chats()
        val asked = AnswerDraft.Asked("Which setup first?", listOf(AnswerDraft.Asked.Option(0, "Mac"), AnswerDraft.Asked.Option(1, "Server")), picks = setOf(1))
        // A pick alone isn't kept, as the dashboard keeps only drafts with words.
        chats.answerDraft(AnswerDraft("form:server:docs-1:f-1", "Setup", "docs@server", "s1@server", listOf(asked)))
        assertNull(chats.answerDrafts["form:server:docs-1:f-1"])
        val typed = asked.copy(typed = "Lead with the Mac, then the server.")
        chats.answerDraft(AnswerDraft("form:server:docs-1:f-1", "Setup", "docs@server", "s1@server", listOf(typed)))
        chats.keepDrafts()
        // There after the app starts again, words, pick and all.
        val again = model(store).chats().answerDrafts.getValue("form:server:docs-1:f-1")
        assertEquals(listOf(typed), again.questions)
        assertEquals("docs@server", again.asker)
        // Answered, dismissed or discarded: gone from the phone at once.
        chats.dropAnswerDraft("form:server:docs-1:f-1")
        assertNull(chats.answerDrafts["form:server:docs-1:f-1"])
        assertNull(store.read("answer-drafts"))
    }

    @Test
    fun aDraftsPicturesAndFilesAreKeptWithItAndMoveWithIt() = runTest {
        val store = MemoryStore()
        val model = model(store)
        val chats = model.chats()
        val planning = model.tab("planning").address
        val other = model.fleet.sessions.first { it.address != planning }.address
        val picture = OutboxFile("p.jpg", "p.jpg", 10)
        val file = OutboxFile("t.csv", "t.file", 7)
        chats.draftFiles(planning, DraftFiles(listOf(picture), listOf(file)))
        chats.draft(planning, "Look at these")
        chats.keepDrafts()
        // Written at once, and there after the app starts again.
        val again = model(store).chats()
        assertEquals(DraftFiles(listOf(picture), listOf(file)), again.draftFiles[planning])
        assertEquals(listOf("p.jpg", "t.file"), again.draftFiles.getValue(planning).stored)
        assertEquals(17, again.draftFiles.getValue(planning).size)

        // Moved to another session (followed, or sent from an ended one's bar): after what that one already had.
        val theirs = OutboxFile("q.jpg", "q.jpg", 5)
        chats.draftFiles(other, DraftFiles(pictures = listOf(theirs)))
        chats.moveDraft(planning, other)
        assertNull(chats.draftFiles[planning])
        assertEquals(DraftFiles(listOf(theirs, picture), listOf(file)), chats.draftFiles[other])
        // Only words moving: the files stay where they are.
        chats.draft(planning, "Just words")
        chats.moveDraft(planning, other)
        assertEquals(DraftFiles(listOf(theirs, picture), listOf(file)), chats.draftFiles[other])

        // Sent or removed: gone, and the file with them.
        chats.draftFiles(other, DraftFiles())
        assertNull(chats.draftFiles[other])
        assertNull(store.read("draft-files"))
    }

    @Test
    fun aQuestionAskedWithoutStoppingIsAnsweredOnceAndASecondAnswerIsToldWhoAnswered() = runTest {
        val model = model(options = options.copy(extras = true))
        val chats = model.chats()
        val docs = model.tab("docs")
        // The session keeps working while its question waits.
        assertEquals(Status.WORKING, docs.status)
        val form = chats.forms(docs).single()
        assertEquals("Before I publish the install guide", form.title)
        assertEquals(0, form.questions[0].recommended)
        assertTrue(chats.entries(docs).any { (it.kind as? ChatEntry.Kind.Form)?.form?.id == "f-1" }, "the question's card in the chat")

        val answers = listOf(FormAnswer(chosen = listOf(0)), FormAnswer(text = "Pricing"))
        assertNull(chats.answerForm(docs, form, answers))
        // Another device's answer, or a second one from here, is told who answered first.
        assertEquals("Answered by dana from Dana's iPhone.", chats.answerForm(docs, form, answers))
    }

    @Test
    fun aRefusedAnswerSaysWhyInWords() {
        // The questions plugin's reasons, as the node passes them on.
        assertEquals("The question changed. Look again and answer.", formRefusal("changed"))
        assertEquals("The agent took that question back.", formRefusal("withdrawn"))
        assertEquals("That question is gone.", formRefusal("gone"))
        assertEquals("this question is for someone else", formRefusal("this question is for someone else"))
        assertEquals("That answer wasn't taken.", formRefusal(null))
        assertEquals("That question was dismissed.", formRefusal("dismissed"))
    }

    @Test
    fun anAnswerSentWithNoConnectionIsKeptThroughARestartAndGoesOnceTheConnectionIsBack() = runTest {
        val store = MemoryStore()
        var cutting: CutAnswers? = null
        val first = model(store, options.copy(extras = true)) { inner -> CutAnswers(inner).also { cutting = it } }
        val chats = first.chats()
        val docs = first.tab("docs")
        val form = chats.forms(docs).single()
        val answers = listOf(FormAnswer(chosen = listOf(0)), FormAnswer(text = "Pricing"))
        // Not taken: the question stays, says why, and keeps the answer to send again.
        assertEquals(ANSWER_UNREACHED, chats.answerForm(docs, form, answers))
        assertEquals(Chats.FormState.Unreached, chats.formState(docs, form))
        assertEquals(listOf(form), chats.forms(docs), "it stays in the list until it's taken")
        assertNotNull(store.read("form-answers"))
        advanceTimeBy(20.seconds)
        assertEquals(Chats.FormState.Unreached, chats.formState(docs, form), "still kept while there's no connection")
        chats.close()

        // The app opens again with the connection back: the kept answer goes by itself.
        val again = model(store, options.copy(extras = true))
        val reopened = again.chats()
        assertEquals(1, reopened.queuedFormAnswers.size)
        assertEquals(Chats.FormState.Unreached, reopened.formState(docs, form))
        advanceTimeBy(3.seconds)
        runCurrent()
        assertEquals(emptyList(), reopened.queuedFormAnswers)
        assertNull(store.read("form-answers"))
        assertEquals(Chats.FormState.Open, reopened.formState(docs, form))
        assertEquals(emptyList(), reopened.forms(again.tab("docs")), "taken: it leaves the list")
        // It was taken: another answer now is told it was answered.
        assertEquals("Answered by dana from Dana's iPhone.", reopened.answerForm(again.tab("docs"), form, answers))
        assertNotNull(cutting)
    }

    @Test
    fun aKeptAnswerThatsRefusedOnceSentSaysWhy() = runTest {
        val store = MemoryStore()
        var cutting: CutAnswers? = null
        val model = model(store, options.copy(extras = true)) { inner -> CutAnswers(inner).also { cutting = it } }
        val chats = model.chats()
        val docs = model.tab("docs")
        val form = chats.forms(docs).single()
        val answers = listOf(FormAnswer(chosen = listOf(0)), FormAnswer(text = "Pricing"))
        // Taken once already: the made-up fleet names someone else as having answered it.
        cutting!!.cut = false
        assertNull(chats.answerForm(docs, form, answers))
        cutting!!.cut = true
        assertEquals(ANSWER_UNREACHED, chats.answerForm(docs, form, answers))
        assertEquals(Chats.FormState.Unreached, chats.formState(docs, form))
        cutting!!.cut = false
        advanceTimeBy(3.seconds)
        runCurrent()
        assertTrue(chats.queuedFormAnswers.isEmpty())
        assertEquals(Chats.FormState.Refused("Answered by dana from Dana's iPhone."), chats.formState(docs, form))
    }

    @Test
    fun anAnswerStaysWithASpinnerUntilTakenAndAScreenThatGoesCantCancelIt() = runTest {
        // sc-11445: build 2612082246 hid a question on Send, which took its card off screen and cancelled the answer
        // 1-15 ms in (the control plane logged 499s). The answer now goes from the model, kept on the phone first.
        val store = MemoryStore()
        var holding: HeldAnswers? = null
        val model = model(store, options.copy(extras = true)) { inner -> HeldAnswers(inner).also { holding = it } }
        val chats = model.chats()
        val docs = model.tab("docs")
        val form = chats.forms(docs).single()
        val answers = listOf(FormAnswer(chosen = listOf(0)), FormAnswer(text = "Pricing"))
        val screen = kotlinx.coroutines.CoroutineScope(coroutineContext + Job())
        screen.launch { chats.answerForm(docs, form, answers) }
        runCurrent()
        assertEquals(1, holding!!.asked)
        assertEquals(Chats.FormState.Sending, chats.formState(docs, form))
        assertEquals(listOf(form), chats.forms(docs), "it stays while it goes")
        assertNotNull(store.read("form-answers"), "kept on the phone before it's sent")

        // The card goes (the screen closed, or the list scrolled it away) while the answer is out.
        screen.coroutineContext[Job]!!.cancel()
        runCurrent()
        holding!!.held.complete(Unit)
        runCurrent()
        assertTrue(chats.queuedFormAnswers.isEmpty())
        assertNull(store.read("form-answers"))
        assertEquals(emptyList(), chats.forms(docs), "taken: now it leaves")
    }

    @Test
    fun aDismissalIsSentOnceWithNoAnswers() = runTest {
        var answers: FormAnswers? = null
        val model = model(options = options.copy(extras = true)) { inner -> FormAnswers(inner).also { answers = it } }
        val chats = model.chats()
        val docs = model.tab("docs")
        val form = chats.forms(docs).single()
        assertNull(chats.dismissForm(docs, form))
        assertEquals(listOf("""{"answers":[],"dismiss":true,"formId":"f-1","to":"${docs.address}","version":${form.version}}"""), answers!!.sent)
        assertEquals(Chats.FormState.Open, chats.formState(docs, form))
        assertEquals(emptyList(), chats.forms(docs), "dismissed: it leaves the lists")
        // It's over: an answer after it is told so.
        assertEquals("Answered by dana from Dana's iPhone.", chats.answerForm(docs, form, listOf(FormAnswer(chosen = listOf(0)))))
    }

    @Test
    fun aDismissalWithNoConnectionIsKeptAndSentOnceTheConnectionIsBack() = runTest {
        val store = MemoryStore()
        var answers: FormAnswers? = null
        val model = model(store, options.copy(extras = true)) { inner -> FormAnswers(inner).also { answers = it; it.cut = true } }
        val chats = model.chats()
        val docs = model.tab("docs")
        val form = chats.forms(docs).single()
        assertEquals(ANSWER_UNREACHED, chats.dismissForm(docs, form))
        assertEquals(Chats.FormState.Unreached, chats.formState(docs, form))
        assertEquals(listOf(true), chats.queuedFormAnswers.map { it.dismiss })
        assertTrue(store.read("form-answers")!!.contains("\"dismiss\":true"))
        answers!!.cut = false
        advanceTimeBy(3.seconds)
        runCurrent()
        assertEquals(Chats.FormState.Open, chats.formState(docs, form))
        assertEquals(emptyList(), chats.forms(docs))
        assertEquals(1, answers!!.sent.size, "sent once")
        assertTrue(answers!!.sent.single().contains("\"dismiss\":true"))
        advanceTimeBy(2.minutes)
        assertEquals(1, answers!!.sent.size, "and not again")
    }

    @Test
    fun anEndedSessionsQuestionIsListedAndWhatTheFleetSaysOfTheAnswerIsShown() = runTest {
        var answers: FormAnswers? = null
        val model = model { inner -> FormAnswers(inner).also { answers = it } }
        val chats = model.chats()
        val docs = model.tab("docs").copy(running = false, ended = true, forms = listOf(SessionForm("f-7", 2)))
        // Its questions outlive it: still in the chat and on the Questions screen.
        assertEquals(listOf("f-7"), chats.waitingForms(listOf(docs)).map { it.second.id })
        assertTrue(chats.entries(docs).any { (it.kind as? ChatEntry.Kind.Form)?.form?.id == "f-7" })
        assertNotNull(ai.fleetlayer.mobile.core.formSessionMark(docs))

        val note = "Its session had ended: answering resumed it (docs@server)."
        answers!!.reply = """{"done":"taken","form":{"taken":true,"note":"$note"}}"""
        assertNull(chats.answerForm(docs, docs.forms!!.single(), listOf(FormAnswer(text = "Yes"))))
        assertEquals(note, chats.formNote(docs))
        assertEquals(listOf(docs.address to note), chats.formNotes(listOf(docs)).map { it.first.address to it.second })
        val noted = docs.copy(forms = null)
        assertTrue(chats.entries(noted).any { (it.kind as? ChatEntry.Kind.FormNote)?.text == note }, "the note in the chat, after the card has gone")
        assertNull(chats.formNote(model.tab("deploy")))
    }

    @Test
    fun aQuestionForSomeoneElseIsLeftOut() = runTest {
        val model = model()
        val chats = model.chats()
        val docs = model.tab("docs").copy(forms = listOf(SessionForm("f-9", 1, to = "dana"), SessionForm("f-8", 1)))
        assertEquals(listOf("f-8"), chats.forms(docs).map { it.id })
    }

    @Test
    fun theFleetsQuestionsComeHighPriorityFirstThenTheOldest() = runTest {
        val model = model()
        val chats = model.chats()
        val docs = model.tab("docs").copy(
            forms = listOf(
                SessionForm("new", 1, askedAt = "2026-12-06T03:00:00Z"),
                SessionForm("someone-else", 1, to = "dana", priority = "high", askedAt = "2026-12-06T00:00:00Z"),
            ),
        )
        val deploy = model.tab("deploy").copy(
            forms = listOf(
                SessionForm("old", 1, askedAt = "2026-12-06T01:00:00Z"),
                SessionForm("urgent", 1, priority = "high", askedAt = "2026-12-06T04:00:00Z"),
                SessionForm("undated", 1),
            ),
        )
        val waiting = chats.waitingForms(listOf(docs, deploy))
        assertEquals(listOf("urgent", "old", "new", "undated"), waiting.map { it.second.id })
        assertEquals(listOf("deploy", "deploy", "docs", "deploy"), waiting.map { it.first.name })
    }

    @Test
    fun picturesAreOfferedFromTheVersionThatTakesThem() {
        assertFalse(picturesOffered(null))
        assertFalse(picturesOffered("0.4.13"))
        assertFalse(picturesOffered("0.3.99"))
        assertTrue(picturesOffered("0.4.15"))
        assertTrue(picturesOffered("0.4.15-12-gabc123"))
        assertTrue(picturesOffered("0.5.0"))
        assertTrue(picturesOffered("1.0.0"))
        // A version that can't be read counts as new.
        assertTrue(picturesOffered("main"))
    }

    @Test
    fun markdownIsReadAsTheIPhoneAppReadsIt() {
        assertEquals(
            listOf(Span("Run "), Span("this", bold = true), Span(" and "), Span("that", italic = true), Span(" with "), Span("make", code = true)),
            Markdown.spans("Run **this** and *that* with `make`"),
        )
        assertEquals(listOf(Span("docs", link = "https://example.com")), Markdown.spans("[docs](https://example.com)"))
        assertEquals(listOf(Span("not *this*")), Markdown.spans("not \\*this\\*"))
        val fenced = Markdown.spans("Before\n```\nlet x = 1\n```\nAfter")
        assertTrue(Span("let x = 1", code = true) in fenced)
        assertEquals("Before", fenced.first().text.trim())
        assertEquals("After", fenced.last().text.trim())
    }
}
