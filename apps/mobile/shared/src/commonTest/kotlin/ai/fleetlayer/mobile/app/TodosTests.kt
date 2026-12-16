package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.DoneItem
import ai.fleetlayer.mobile.core.Session
import ai.fleetlayer.mobile.core.Status
import ai.fleetlayer.mobile.core.TodoAction
import ai.fleetlayer.mobile.core.TodoActed
import ai.fleetlayer.mobile.core.TodoItem
import ai.fleetlayer.mobile.core.TodoList
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.TransportResponse
import ai.fleetlayer.mobile.demo.DemoOptions
import ai.fleetlayer.mobile.demo.DemoServer
import ai.fleetlayer.mobile.demo.DemoTransport
import ai.fleetlayer.mobile.ui.sessionsLine
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.Json
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** A control plane that can be cut off, or refuse the Needs you list's actions with a reason, in front of the made-up one. */
private class Gate(private val inner: Transport) : Transport {
    var offline = false
    var refuse: String? = null
    /** Answers the Needs you list's actions with this body (200) in place of the made-up control plane's. */
    var answer: String? = null
    /** Holds the Needs you list's actions until completed, as a slow connection does. */
    var hold: CompletableDeferred<Unit>? = null
    val acted = mutableListOf<String>()

    override suspend fun send(request: APIRequest): TransportResponse {
        if (offline) throw IllegalStateException("no connection")
        val path = "/" + request.path.trimStart('/')
        // Actions only: reading what was answered (`GET /v1/todo/done`) goes through.
        if (path.startsWith("/v1/todo/") && request.method != "GET") {
            hold?.await()
            refuse?.let { return TransportResponse(403, """{"error":"forbidden","message":"$it"}""".encodeToByteArray()) }
            acted += "${request.method} $path"
            answer?.let { return TransportResponse(200, it.encodeToByteArray()) }
        }
        return inner.send(request)
    }
}

@OptIn(ExperimentalCoroutinesApi::class)
class TodosTests {
    private fun item(id: String, where: TodoItem.Where = TodoItem.Where.Anywhere, snooze: TodoItem.Snooze? = null) =
        TodoItem(id = id, kind = TodoItem.Kind.TASK, title = id, from = TodoItem.From("docs@server"), where = where, snooze = snooze)

    @Test
    fun awayFromTheDeskWhatNeedsItFoldsIntoOneRow() {
        val items = listOf(
            item("a"),
            item("desk", TodoItem.Where.Desk),
            item("mac", TodoItem.Where.Machine("studio")),
            item("later", snooze = TodoItem.Snooze.Desk),
            item("tomorrow", snooze = TodoItem.Snooze.Until(2_000)),
            item("b"),
        )
        val away = TodoGroups.of(items, TodoList.Presence.AWAY, now = 1_000)
        assertEquals(listOf("a", "b"), away.list.map { it.id })
        assertEquals(listOf("desk", "mac", "later"), away.desk.map { it.id })
        assertEquals(listOf("tomorrow"), away.snoozed.map { it.id })

        // At the desk: one list in the order asked, what was snoozed for the desk back in it.
        val desk = TodoGroups.of(items, TodoList.Presence.DESK, now = 1_000)
        assertEquals(listOf("a", "desk", "mac", "later", "b"), desk.list.map { it.id })
        assertTrue(desk.desk.isEmpty())

        // Nobody knows where they are: nothing folds, and what waits for the desk waits with the snoozed.
        val unknown = TodoGroups.of(items, TodoList.Presence.UNKNOWN, now = 1_000)
        assertEquals(listOf("a", "desk", "mac", "b"), unknown.list.map { it.id })
        assertEquals(listOf("later", "tomorrow"), unknown.snoozed.map { it.id })

        // A snooze whose time has come is back in the list.
        assertEquals(listOf("tomorrow"), TodoGroups.of(items, TodoList.Presence.DESK, now = 3_000).list.map { it.id }.filter { it == "tomorrow" })
    }

    @Test
    fun afterAnAnswerTheItemBelowOpensElseTheOneAboveInItsOwnGroup() {
        val items = listOf(item("a"), item("desk", TodoItem.Where.Desk), item("b"), item("c"))
        val away = TodoGroups.of(items, TodoList.Presence.AWAY, now = 0)
        assertEquals("b", away.neighbour("a")?.id)
        assertEquals("c", away.neighbour("b")?.id)
        // The last one: the one above it.
        assertEquals("b", away.neighbour("c")?.id)
        // Alone in its group (the desk's): nothing, never one from another group.
        assertNull(away.neighbour("desk"))
        assertNull(away.neighbour("gone"))
        assertTrue(away.has("desk"))
        assertFalse(away.has("gone"))
    }

    @Test
    fun aPageCarriesItsAddressOnlyWhenTheFleetHasAPagesService() {
        val list = TodoList.fromJson(
            Json.parseToJsonElement(
                """{"rev":"r1","count":2,"presence":"desk","items":[
                {"id":"form:server:docs-1:p-1","kind":"page","title":"Look at the screens","from":{"session":"docs@server"},"done":"looked","page":{"space":"sam","folder":"screens","url":"https://pages.example.invalid/sam/screens/"}},
                {"id":"form:server:docs-1:p-2","kind":"page","title":"And these","from":{"session":"docs@server"},"done":"looked","page":{"space":"sam","folder":"more"}}
                ]}""",
            ),
        )
        assertEquals(listOf("https://pages.example.invalid/sam/screens/", null), list.items.map { it.page?.url })
        assertEquals(listOf("screens", "more"), list.items.map { it.page?.folder })
    }

    @Test
    fun anItemOfAKindThisAppDoesntKnowIsLeftOutNotTheList() {
        val list = TodoList.fromJson(
            Json.parseToJsonElement(
                """{"rev":"r1","count":2,"presence":"away","items":[
                {"id":"x","kind":"hologram","title":"?","from":{"session":"a@b"}},
                {"id":"form:server:docs-1:t-1","kind":"task","title":"Sign it","from":{"session":"docs@server","node":"server","sessionId":"docs-1"},"where":"machine:studio","snooze":{"desk":true},"askedAt":1796000000000}
                ]}""",
            ),
        )
        assertEquals(TodoList.Presence.AWAY, list.presence)
        val only = list.items.single()
        assertEquals(TodoItem.Where.Machine("studio"), only.where)
        assertEquals(TodoItem.Snooze.Desk, only.snooze)
        assertEquals("docs-1@server", only.sessionId)
        assertEquals("docs on server", only.from.words)
        assertEquals(1_796_000_000_000, only.askedAt)
        // A time the control plane doesn't know (0) is none.
        val unknown = TodoList.fromJson(Json.parseToJsonElement("""{"rev":"r1","count":1,"presence":"desk","items":[{"id":"p","kind":"prompt","title":"?","from":{"session":"a@b"},"askedAt":0}]}"""))
        assertNull(unknown.items.single().askedAt)
    }

    @Test
    fun aStepDoneHereStaysWithASpinnerUntilTakenThenLeaves() = runTest {
        val server = DemoServer(DemoOptions(frozen = true, numbered = false, presence = "away"), backgroundScope)
        val gate = Gate(DemoTransport(server, DemoOptions.ADDRESS))
        val store = MemoryStore()
        val todos = Todos(backgroundScope, Client(gate), store, approver = { null }) { 1_796_100_000_000 }
        todos.refresh()
        val step = "form:server:billing-1:t-1"
        assertNotNull(todos.item(step))
        val before = todos.count

        val held = CompletableDeferred<Unit>()
        gate.hold = held
        // Sent from a screen that goes away while it's on its way: that mustn't cancel it.
        val screen = launch { todos.act(TodoAction.Done(step, "Signed")) }
        runCurrent()
        assertNotNull(todos.item(step), "still listed while it's on its way")
        assertEquals(TodoState.Sending, todos.state(step))
        assertIs<TodoAction.Done>(todos.pending(step))
        assertNotNull(store.read("todo-actions.json"), "written to the phone before it's sent")
        assertEquals(before, todos.count)
        screen.cancel()
        held.complete(Unit)
        runCurrent()

        assertNull(todos.item(step))
        assertEquals(TodoState.Open, todos.state(step))
        assertNull(store.read("todo-actions.json"))
        assertEquals(before - 1, todos.count)
        assertEquals(listOf("POST /v1/todo/form:server:billing-1:t-1/done"), gate.acted)

        todos.refresh()
        assertNull(todos.list.items.firstOrNull { it.id == step })
        assertEquals(before - 1, todos.count)
    }

    @Test
    fun aLimitsItemListsItsSessionsAndATickGoesAtOnceOrComesBack() = runTest {
        val server = DemoServer(DemoOptions(frozen = true, numbered = false, limits = 3), backgroundScope)
        val gate = Gate(DemoTransport(server, DemoOptions.ADDRESS))
        val todos = Todos(backgroundScope, Client(gate), MemoryStore(), approver = { null }) { 1_796_100_000_000 }
        todos.refresh()
        val item = assertNotNull(todos.item("limits:claude"))
        assertEquals(TodoItem.Kind.LIMITS, item.kind)
        val limits = assertNotNull(item.limits)
        assertEquals("spare@example.com", limits.account)
        assertEquals(listOf("docs", "mobile", "billing"), limits.sessions.map { it.tab })
        assertEquals(listOf(false, true, false), limits.sessions.map { todos.ticked(it) })
        assertEquals("Spending about $4.20 an hour now. $423.60 is left of the $1,000 monthly limit.", ai.fleetlayer.mobile.ui.spendLine(limits))

        val docs = limits.sessions[0]
        assertNull(todos.tick(item.id, docs, on = true))
        assertTrue(todos.ticked(docs))
        assertEquals("POST /v1/todo/limits:claude/overflow", gate.acted.last())
        todos.refresh()
        assertTrue(todos.ticked(todos.item(item.id)!!.limits!!.sessions[0]), "read back as ticked")

        // Refused (not an admin): the tick goes back, with why, and nothing is kept to send later.
        gate.refuse = "only the organisation's admins choose who spends extra usage"
        assertEquals("only the organisation's admins choose who spends extra usage", todos.tick(item.id, limits.sessions[2], on = true))
        assertFalse(todos.ticked(limits.sessions[2]))
        assertTrue(todos.queued.isEmpty())
    }

    @Test
    fun aLimitsItemFromNoSessionStillReads() {
        val list = TodoList.fromJson(
            Json.parseToJsonElement(
                """{"items":[{"id":"limits:claude","kind":"limits","title":"t","askedAt":5,
                "limits":{"harness":"claude","roomAt":"2026-12-01T21:00:00Z","account":"spare@example.com","sessions":[
                {"node":"server","sessionId":"a","tab":"api","chosen":true}]}}]}""",
            ),
        )
        val item = list.items.single()
        assertEquals("Fleetlayer", item.from.session)
        assertEquals(1_796_158_800_000, item.limits?.roomAt)
        assertEquals(listOf(true), item.limits?.sessions?.map { it.chosen })
    }

    @Test
    fun aRefusalPutsTheItemBackWithTheReason() = runTest {
        val server = DemoServer(DemoOptions(frozen = true, numbered = false), backgroundScope)
        val gate = Gate(DemoTransport(server, DemoOptions.ADDRESS))
        val todos = Todos(backgroundScope, Client(gate), MemoryStore(), approver = { null }) { 1_796_100_000_000 }
        todos.refresh()
        val step = "form:server:billing-1:t-1"
        gate.refuse = "Only Dana may finish this."
        assertEquals("Only Dana may finish this.", todos.act(TodoAction.Done(step, "I'm away")))
        assertNotNull(todos.item(step))
        assertEquals(TodoState.Refused("Only Dana may finish this."), todos.state(step))
        assertTrue(todos.queued.isEmpty(), "a refused action isn't tried again")
    }

    @Test
    fun anAnswerTheControlPlaneDidntTakeKeepsTheItemWithWhy() = runTest {
        val server = DemoServer(DemoOptions(frozen = true, numbered = false), backgroundScope)
        val gate = Gate(DemoTransport(server, DemoOptions.ADDRESS))
        val todos = Todos(backgroundScope, Client(gate), MemoryStore(), approver = { null }) { 1_796_100_000_000 }
        todos.refresh()
        val step = "form:server:billing-1:t-1"
        val why = "The question changed while you were on it: have another look."
        gate.answer = """{"ok":false,"words":"$why"}"""
        assertEquals(why, todos.act(TodoAction.Done(step)))
        assertNotNull(todos.item(step), "not taken: it stays")
        assertEquals(TodoState.Refused(why), todos.state(step))
    }

    @Test
    fun theFleetsNoteAboutAnAnswerShowsForTenMinutesWithWhoAsked() = runTest {
        val server = DemoServer(DemoOptions(frozen = true, numbered = false), backgroundScope)
        val gate = Gate(DemoTransport(server, DemoOptions.ADDRESS))
        var now = 1_796_100_000_000
        val todos = Todos(backgroundScope, Client(gate), MemoryStore(), approver = { null }) { now }
        todos.refresh()
        val step = "form:server:billing-1:t-1"
        val from = todos.item(step)!!.from.words
        gate.answer = """{"ok":true,"note":"Its session had ended, and was resumed."}"""
        assertNull(todos.act(TodoAction.Done(step)))
        assertNull(todos.item(step))
        assertEquals("$from: Its session had ended, and was resumed.", todos.freshNote()?.line)
        now += 11 * 60 * 1000
        assertNull(todos.freshNote())
    }

    @Test
    fun aSnoozedItemSaysUntilWhen() {
        val now = kotlin.time.Instant.fromEpochSeconds(1_796_146_860)
        assertEquals("Snoozed until you're at your desk", ai.fleetlayer.mobile.ui.snoozedLine(TodoItem.Snooze.Desk, now))
        // The words for a time are the platform's: stand-ins here, so only what this line decides is tested.
        val time = { _: kotlin.time.Instant, weekday: Boolean -> if (weekday) "Wed 6:00 PM" else "6:00 PM" }
        val day = { a: kotlin.time.Instant, b: kotlin.time.Instant -> (a - b).inWholeHours < 12 }
        val hour = TodoItem.Snooze.Until(now.toEpochMilliseconds() + 3_600_000)
        assertEquals("Snoozed until 6:00 PM", ai.fleetlayer.mobile.ui.snoozedLine(hour, now, time, day))
        val tomorrow = TodoItem.Snooze.Until(now.toEpochMilliseconds() + 30 * 3_600_000)
        assertEquals("Snoozed until Wed 6:00 PM", ai.fleetlayer.mobile.ui.snoozedLine(tomorrow, now, time, day))
    }

    @Test
    fun anActionsAnswerReadsLeniently() {
        assertEquals(TodoActed(true), TodoActed.from(ByteArray(0)))
        assertEquals(TodoActed(true), TodoActed.from("""{"ok":true}""".encodeToByteArray()))
        assertEquals(TodoActed(false, words = "No."), TodoActed.from("""{"ok":false,"words":"No."}""".encodeToByteArray()))
        assertEquals(TodoActed(true, note = "Resumed."), TodoActed.from("""{"ok":true,"note":"Resumed.","x":1}""".encodeToByteArray()))
    }

    @Test
    fun withoutAConnectionTheActionIsKeptAndSentOnceThereIsOne() = runTest {
        val server = DemoServer(DemoOptions(frozen = true, numbered = false), backgroundScope)
        val gate = Gate(DemoTransport(server, DemoOptions.ADDRESS))
        val store = MemoryStore()
        val todos = Todos(backgroundScope, Client(gate), store, approver = { null }) { 1_796_100_000_000 }
        todos.refresh()
        val step = "form:server:deploy-1:t-2"

        gate.offline = true
        assertEquals(TODO_UNREACHED, todos.act(TodoAction.SnoozeForDesk(step)))
        assertNull(todos.item(step)?.snooze, "not shown snoozed until the control plane takes it")
        assertEquals(TodoState.Unreached, todos.state(step))
        assertEquals(1, todos.queued.size)
        assertNotNull(store.read("todo-actions.json"))

        // Kept across a restart of the app, still waiting to go.
        val again = Todos(backgroundScope, Client(gate), store, approver = { null }) { 1_796_100_000_000 }
        assertEquals(1, again.queued.size)
        assertEquals(TodoState.Unreached, again.state(step))

        gate.offline = false
        advanceTimeBy(3_000)
        runCurrent()
        assertTrue(todos.queued.isEmpty())
        assertEquals(TodoState.Open, todos.state(step))
        assertEquals(TodoItem.Snooze.Desk, todos.item(step)?.snooze, "moved once it was taken")
        assertNull(store.read("todo-actions.json"))
        assertTrue(gate.acted.contains("POST /v1/todo/form:server:deploy-1:t-2/snooze"))
        todos.refresh()
        assertEquals(TodoItem.Snooze.Desk, todos.list.items.first { it.id == step }.snooze)
    }

    @Test
    fun cancellingWhatsKeptLeavesTheItemAsItWas() = runTest {
        val server = DemoServer(DemoOptions(frozen = true, numbered = false), backgroundScope)
        val gate = Gate(DemoTransport(server, DemoOptions.ADDRESS))
        val store = MemoryStore()
        val todos = Todos(backgroundScope, Client(gate), store, approver = { null }) { 1_796_100_000_000 }
        todos.refresh()
        val step = "form:server:billing-1:t-1"
        gate.offline = true
        assertEquals(TODO_UNREACHED, todos.act(TodoAction.Done(step, null)))
        todos.cancel(step)
        assertEquals(TodoState.Open, todos.state(step))
        assertTrue(todos.queued.isEmpty())
        assertNull(store.read("todo-actions.json"))
        gate.offline = false
        advanceTimeBy(60_000)
        runCurrent()
        assertNotNull(todos.item(step))
        assertTrue(gate.acted.isEmpty(), "nothing was sent after Cancel")
    }

    @Test
    fun keptActionsReadBackAsTheyWereWritten() {
        val actions = listOf(
            TodoAction.SnoozeUntil("a", 5), TodoAction.SnoozeForDesk("b"), TodoAction.Unsnooze("c"),
            TodoAction.Note("d", "Asked Sam", "k1"), TodoAction.Done("e", null), TodoAction.Done("f", "Signed"),
        )
        for (action in actions) assertEquals(action, Todos.actionFromJson(Todos.actionToJson(action)))
        assertFalse(TodoItem.Where.Anywhere.needsDesk)
    }
}

class PushOpenTodoTests {
    @Test
    fun aTappedPushOpensItsToDoItemWhenItNamesOne() {
        val question = ai.fleetlayer.mobile.core.PushOpen.read("""{"node":"server","sessionId":"docs-1","todo":"form:server:docs-1:f-1"}""")
        assertEquals("form:server:docs-1:f-1", question?.todo)
        val approval = ai.fleetlayer.mobile.core.PushOpen.read("""{"approval":"ap_1","todo":"ap_1"}""")
        assertEquals("ap_1", approval?.approval)
        // From a control plane before Needs you: the session, as before.
        assertEquals("docs-1@server", ai.fleetlayer.mobile.core.PushOpen.read("""{"node":"server","sessionId":"docs-1"}""")?.session)
    }

    @Test
    fun aTitlesFirstLineStandsApartFromTheRest() {
        assertEquals("Rotate the key" to null, ai.fleetlayer.mobile.ui.titleParts("Rotate the key"))
        assertEquals(
            "The new VPS needs a deploy key:" to "1. Create it\n2. Paste it",
            ai.fleetlayer.mobile.ui.titleParts("The new VPS needs a deploy key:\n1. Create it\n2. Paste it\n"),
        )
    }

    @Test
    fun whatWasAnsweredIsReadWithTheListNewestFirst() = runTest {
        val server = DemoServer(DemoOptions(frozen = true, numbered = false, caughtUp = true), backgroundScope)
        val todos = Todos(backgroundScope, Client(Gate(DemoTransport(server, DemoOptions.ADDRESS))), MemoryStore(), approver = { null }) { 1_796_100_000_000 }
        todos.refresh()
        assertTrue(todos.list.items.isEmpty())
        val done = assertNotNull(todos.done)
        assertEquals(listOf("d_quickstart", "d_rotate", "d_notes", "d_empty"), done.map { it.id })
        val question = done[0]
        assertEquals("docs on server", question.who)
        assertEquals("Answered from your phone", question.outcome + question.viaWords)
        assertEquals(
            listOf(DoneItem.Exchange("Which setup should the quick start lead with?", listOf("Everything on a Mac"), "Mention the home server right after it.")),
            question.exchange,
        )
        assertEquals("Approved", done[2].outcome)
        assertEquals(listOf(DoneItem.Exchange("release on studio wants to read release-notes.md on your laptop")), done[2].exchange)
        assertEquals("Dismissed", done[3].outcome)
        assertTrue(done[3].ended)
    }

    @Test
    fun aFollowUpIsSentToTheSessionAndARefusalSaysWhy() = runTest {
        val server = DemoServer(DemoOptions(frozen = true, numbered = false, caughtUp = true), backgroundScope)
        val gate = Gate(DemoTransport(server, DemoOptions.ADDRESS))
        val todos = Todos(backgroundScope, Client(gate), MemoryStore(), approver = { null }) { 1_796_100_000_000 }
        todos.refresh()
        val item = assertNotNull(todos.done).first()
        assertNull(todos.followUp(item, "  And the VPS after that.  ", "k1"))
        assertTrue("POST /v1/todo/done/d_quickstart/note" in gate.acted)
        gate.refuse = "That session belongs to Dana."
        assertEquals("That session belongs to Dana.", todos.followUp(item, "Again", "k2"))
        gate.refuse = null
        gate.offline = true
        assertEquals(TODO_UNREACHED, todos.followUp(item, "Again", "k3"))
    }

    @Test
    fun aControlPlaneWithoutTheHistoryHasNoDoneList() = runTest {
        val server = DemoServer(DemoOptions(frozen = true, numbered = false), backgroundScope)
        val gate = Gate(DemoTransport(server, DemoOptions.ADDRESS))
        val missing = object : Transport {
            override suspend fun send(request: APIRequest): TransportResponse =
                if (request.path.trimStart('/') == "v1/todo/done") TransportResponse(404, """{"error":"not_found","message":"Not found."}""".encodeToByteArray()) else gate.send(request)
        }
        val todos = Todos(backgroundScope, Client(missing), MemoryStore(), approver = { null }) { 1_796_100_000_000 }
        todos.refresh()
        assertTrue(todos.list.items.isNotEmpty())
        assertNull(todos.done)
    }

    @Test
    fun theLineUnderAllCaughtUpCountsTheSessionsAtWork() {
        fun session(tab: String, status: Status, ended: Boolean = false) = Session(node = "server", sessionId = "$tab-1", tab = tab, status = status, ended = ended)
        assertNull(sessionsLine(emptyList()))
        assertEquals(true to "Your one session is working", sessionsLine(listOf(session("a", Status.WORKING))))
        assertEquals(false to "Your one session isn't working right now", sessionsLine(listOf(session("a", Status.IDLE), session("gone", Status.WORKING, ended = true))))
        assertEquals(false to "None of your 3 sessions is working right now", sessionsLine(List(3) { session("s$it", Status.IDLE) }))
        assertEquals(
            true to "2 of your 9 sessions are working",
            sessionsLine(List(9) { session("s$it", if (it < 2) Status.WORKING else Status.BLOCKED) }),
        )
        assertEquals(true to "1 of your 2 sessions is working", sessionsLine(listOf(session("a", Status.WORKING), session("b", Status.DONE))))
    }
}
