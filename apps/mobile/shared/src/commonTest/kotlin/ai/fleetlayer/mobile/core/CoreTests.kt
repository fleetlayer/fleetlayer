package ai.fleetlayer.mobile.core

import kotlin.math.abs
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertNotEquals
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.minutes
import kotlin.time.Duration.Companion.seconds
import kotlin.time.Instant
import kotlin.time.TimeSource
import kotlin.time.measureTime
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray

private fun session(
    name: String, on: String = "server", order: Int? = null, status: Status = Status.IDLE, at: String? = null,
    unread: Boolean = false, muted: Boolean = false, running: Boolean = true,
) = Session(
    node = on, sessionId = "id-$name", tab = name, order = order, status = status, statusChangedAt = at, running = running,
    mark = SessionMark(unread = unread, muted = muted),
)

private fun item(
    id: String, kind: TimelineItem.Kind, text: String? = null, tool: String? = null, at: String? = null, error: Boolean? = null,
) = TimelineItem(
    id = ItemID.parse(id)!!, kind = kind, at = at, text = text,
    tool = tool?.let { TimelineItem.Tool(id = it, name = if (kind == TimelineItem.Kind.TOOL) "Bash" else null) }, error = error,
)

private fun page(items: List<TimelineItem>, offset: Long, next: Long, epoch: String? = "e1") =
    TimelinePage(sessionId = "s", epoch = epoch, size = next, offset = offset, next = next, items = items)

private val USER = TimelineItem.Kind.USER
private val PEER = TimelineItem.Kind.PEER
private val ASSISTANT = TimelineItem.Kind.ASSISTANT
private val THOUGHT = TimelineItem.Kind.THOUGHT
private val TOOL = TimelineItem.Kind.TOOL
private val RESULT = TimelineItem.Kind.RESULT
private val NOTICE = TimelineItem.Kind.NOTICE

class ModelsTest {
    @Test
    fun theFleetIsReadAsTheControlPlaneSendsIt() {
        val fleet = readJson(
            """
            {"nodes": [{"name": "server", "machine": "server", "user": "sam", "version": "0.4.6", "createdAt": 1,
                        "lastSeenAt": 2, "publicKey": null, "online": true}],
             "sessions": [
               {"node": "server", "sessionId": "45be65c7", "cwd": "/home/sam/app", "title": "planning",
                "meta": {"harness": "claude", "tab": "planning", "order": 3, "status": "blocked",
                         "statusChangedAt": "2026-11-29T01:02:03.250Z", "running": true, "prompt": {"id": "p1"}},
                "summary": {"text": "Split the migration?"}, "mark": {"unread": false, "muted": true}},
               {"node": "server", "sessionId": "9f1e", "meta": {"status": "resting", "prompt": null}, "ended": {"at": "x"}}
             ]}
            """,
            { Fleet.fromJson(it) },
        )
        val s = fleet.sessions[0]
        assertEquals(true, fleet.nodes[0].online)
        assertEquals("planning", s.name)
        assertEquals("planning@server", s.address)
        assertEquals(3, s.order)
        assertEquals(Status.BLOCKED, s.status)
        assertTrue(s.hasPrompt && s.mark.muted)
        assertEquals("Split the migration?", s.summary)
        assertNotNull(s.changedAt)
        val other = fleet.sessions[1]
        assertEquals(Status.UNKNOWN, other.status)
        assertFalse(other.hasPrompt)
        assertFalse(other.running)
        assertEquals("9f1e@server", other.address)
        assertEquals(SessionMark(), other.mark)
    }

    /** The control plane's summary is its `sentence`; a sealed one has no line, and keeps its envelope to open (sc-9683). */
    @Test
    fun aSealedSummaryKeepsItsEnvelopeAndNoLine() {
        val fleet = readJson(
            """
            {"nodes": [{"name": "server", "signKey": "c2lnbg"}],
             "sessions": [
               {"node": "server", "sessionId": "a", "summary": {"sentence": "Fixed CI", "paragraph": ""}},
               {"node": "server", "sessionId": "b", "summary": {"sentence": "Sealed", "sealed": {"v": 1}}}
             ]}
            """,
            { Fleet.fromJson(it) },
        )
        assertEquals("c2lnbg", fleet.nodes[0].signKey)
        assertEquals("Fixed CI", fleet.sessions[0].summary)
        assertEquals(null, fleet.sessions[0].sealedSummary)
        assertEquals(null, fleet.sessions[1].summary)
        assertNotNull(fleet.sessions[1].sealedSummary)
    }

    @Test
    fun timesWithAndWithoutFractions() {
        assertNotNull(parseTime("2026-11-29T01:02:03Z"))
        assertNotNull(parseTime("2026-11-29T01:02:03.123456Z"))
        assertNull(parseTime("yesterday"))
        assertNull(parseTime(null))
    }

    @Test
    fun itemIDsSortByOffsetThenPlace() {
        assertTrue(ItemID.parse("90.2")!! < ItemID.parse("100.0")!!)
        assertTrue(ItemID.parse("100.1")!! < ItemID.parse("100.10")!!)
        assertNull(ItemID.parse("x.1"))
        assertNull(ItemID.parse("1"))
        assertNull(ItemID.parse("1.-1"))
        val page = readJson(
            """
            {"sessionId": "s", "epoch": "ab", "size": 900, "offset": 0, "next": 900, "items": [
              {"id": "0.0", "kind": "user", "text": "fix it", "images": 1},
              {"id": "40.1", "kind": "tool", "tool": {"id": "t1", "name": "Bash", "summary": "ls"}},
              {"id": "80.0", "kind": "something new"}]}
            """,
            { TimelinePage.fromJson(it) },
        )
        assertEquals(listOf(USER, TOOL, TimelineItem.Kind.OTHER), page.items.map { it.kind })
        assertEquals("ls", page.items[1].tool?.summary)
        assertEquals(1, page.items[0].images)
    }
}

class WhatAMessageSaysTest {
    private fun session(meta: String) = readJson("""{"node":"n","sessionId":"s","meta":{$meta}}""", { Session.fromJson(it) })

    @Test
    fun aSessionSaysWhatCanBeDoneWithIt() {
        // A node that doesn't say: everything as the app always behaved, and its version decides about pictures.
        val old = session(""""status":"idle"""")
        assertTrue(old.takesMessages && old.canBeStopped && old.queueCanBeEdited && old.promptsCanBeAnswered && old.listsSubagents)
        assertNull(old.takesPictures)
        // One that says everything.
        val full = session(
            """"capabilities":{"say":{"whileWorking":"queue","multiline":true,"pictures":{"max":4}},"queue":{"edit":true,"sendNow":true},"interrupt":true,"prompts":{"kinds":["question"],"answer":{"other":true}},"subagents":true,"transcript":true}""",
        )
        assertTrue(full.takesMessages && full.takesPictures == true && full.queueCanBeSentNow && full.promptsCanBeAnswered && full.hasTranscript)
        assertEquals(Capabilities.Say.WhileWorking.QUEUE, full.capabilities?.say?.whileWorking)
        assertTrue(old.queuesWhileWorking && full.queuesWhileWorking)
        assertFalse(session(""""capabilities":{"say":{"whileWorking":"steer"}}""").queuesWhileWorking)
        // How many pictures and how big: what it says, and the app's own limits where it doesn't.
        assertEquals(4, old.mostPictures)
        assertEquals(2 shl 20, old.pictureBytes)
        val two = session(""""capabilities":{"say":{"pictures":{"max":2,"maxBytes":1000000,"totalBytes":3000000}}}""")
        assertEquals(2, two.mostPictures)
        assertEquals(1_000_000, two.pictureBytes)
        assertEquals(1, session(""""capabilities":{"say":{"pictures":{"max":0}}}""").mostPictures)
        // One that can only be read and stopped: what's missing isn't offered.
        val read = session(""""capabilities":{"interrupt":true,"prompts":{"kinds":["question"]},"transcript":true}""")
        assertFalse(read.takesMessages)
        assertEquals(false, read.takesPictures)
        assertFalse(read.queueCanBeEdited || read.promptsCanBeAnswered || read.listsSubagents)

        // OpenCode: its permission prompts are answered from here, its questions only in its terminal.
        fun answering(answer: String) = readJson(
            """{"node": "n", "sessionId": "s", "meta": {"capabilities": {"prompts": {"kinds": ["question", "permission"], $answer}}}}""",
            { Session.fromJson(it) },
        )
        fun prompt(kind: String) = readJson("""{"id": "p", "kind": "$kind", "options": []}""", { BlockedPrompt.fromJson(it) })
        val opencode = answering(""""answer": {"only": ["permission"]}""")
        assertTrue(opencode.canAnswer(prompt("permission")))
        assertFalse(opencode.canAnswer(prompt("question")))
        // Empty or missing: every kind, as before; no answer at all: none.
        assertTrue(answering(""""answer": {"only": []}""").canAnswer(prompt("question")))
        assertTrue(answering(""""answer": {}""").canAnswer(prompt("plan")))
        assertFalse(answering(""""shown": true""").canAnswer(prompt("permission")))
        assertTrue(read.canBeStopped && read.hasTranscript)
        // Its machine has no plugin for its harness: the node's words, as they are (sc-12591).
        assertEquals(null, read.missingPlugin)
        assertEquals("Codex sessions run here, but", session(""""capabilities":{"interrupt":true,"missingPlugin":"Codex sessions run here, but"}""").missingPlugin)
        // Nothing at all, and a word this version doesn't know.
        assertFalse(session(""""capabilities":{}""").canBeStopped)
        assertEquals(Capabilities.Say.WhileWorking.WAIT, session(""""capabilities":{"say":{"whileWorking":"later"}}""").capabilities?.say?.whileWorking)
    }

    @Test
    fun aPermissionPromptSaysWhatItWouldRun() {
        val json = """
            {"id":"p1","kind":"permission","tool":{"name":"Bash","input":{"command":"cd docs && make\nls","description":"Build the docs"}},
             "options":[{"n":1,"label":"Yes"},{"n":2,"label":"No"}]}
            """
        val prompt = readJson(json, { BlockedPrompt.fromJson(it) })
        assertEquals("Bash command", prompt.tool?.title)
        assertEquals("Build the docs", prompt.tool?.description)
        assertEquals("cd docs && make\nls", prompt.tool?.detail)
        assertEquals(listOf("Yes", "No"), prompt.options.map { it.label })
        // A file's call is named by its file; an input too long to send comes as its start; none at all still reads.
        val edit = readJson("""{"name":"Edit","input":{"file_path":"/home/sam/notes.md"}}""", { BlockedPrompt.Tool.fromJson(it) })
        assertEquals("Edit notes.md", edit.title)
        val long = readJson("""{"name":"Bash","input":{"truncated":true,"preview":"{\"command\":\"echo"}}""", { BlockedPrompt.Tool.fromJson(it) })
        assertEquals("""{"command":"echo""", long.detail)
        assertEquals("WebFetch", readJson("""{"name":"WebFetch"}""", { BlockedPrompt.Tool.fromJson(it) }).title)
    }

    @Test
    fun theLineANodeTypesForPicturesIsLeftOut() {
        assertEquals("Testing sending a picture", spoken("Testing sending a picture\nPicture (kept for 30 days):[Image #12]"))
        assertEquals("Two", spoken("Two\nPictures (kept for 30 days):[Image #3] [Image #4]"))
        // Pictures alone, and a message that only talks about pictures.
        assertEquals("", spoken("Picture (kept for 30 days):[Image #1]"))
        assertEquals("Picture (kept for 30 days): where?", spoken("Picture (kept for 30 days): where?"))
        // What a node types now, without the days.
        assertEquals("Look at this", spoken("Look at this\nPicture:[Image #12]"))
        assertEquals("Two", spoken("Two\nPictures:[Image #3] [Image #4]"))
        assertEquals("", spoken("Picture:[Image #1]"))
        assertEquals("Here is the\nPicture:", spoken("Here is the\nPicture:"))
        assertEquals("hello", spoken("From the phone: hello"))
    }
}

class SearchingSessionsTest {
    private fun session(tab: String) = Session(node = "server", sessionId = tab, tab = tab)

    @Test
    fun keepsTheSessionsWhoseNameHoldsWhatWasTyped() {
        val sections = listOf(
            SessionSection(title = "server", sessions = listOf(session("Fleetlayer mobile"), session("docs"))),
            SessionSection(title = "studio", sessions = listOf(session("billing"))),
        )
        val found = searched(sections, " MOB ")
        assertEquals(listOf<String?>("server"), found.map { it.title })
        assertEquals(listOf("Fleetlayer mobile"), found.first().sessions.map { it.name })
        assertEquals(sections, searched(sections, "  "))
        assertTrue(searched(sections, "zzz").isEmpty())
    }
}

class SessionListsTest {
    private val nodes = listOf(
        Node(name = "server", machine = "server"), Node(name = "server-triage", machine = "server"),
        Node(name = "laptop", machine = null),
    )
    private val sessions
        get() = listOf(
            session("deploy", order = 1, at = "2026-11-29T10:00:00Z"),
            session("api", order = 0, at = "2026-11-29T12:00:00Z"),
            session("Triage", on = "server-triage", order = 0, at = "2026-11-29T11:00:00Z"),
            session("planning", on = "laptop", at = "2026-11-29T09:00:00Z"),
            session("ci 10", on = "laptop", at = null), session("ci 9", on = "laptop", at = null),
        )

    private fun names(sections: List<SessionSection>) =
        sections.map { "${it.title ?: "-"}: ${it.sessions.joinToString(", ") { s -> s.name }}" }

    @Test
    fun groupedByMachineInTheManagersOrder() {
        assertEquals(
            listOf("laptop: ci 9, ci 10, planning", "server: api, deploy, Triage"),
            names(arrange(sessions, nodes, Grouping.MACHINE, SessionOrder.MANAGER)),
        )
    }

    @Test
    fun groupedByNode() {
        assertEquals(
            listOf("laptop: ci 9, ci 10, planning", "server: api, deploy", "server-triage: Triage"),
            names(arrange(sessions, nodes, Grouping.NODE, SessionOrder.ALPHABETICAL)),
        )
    }

    /**
     * A session shared with the person on a node they can't see: its node is listed by name only (`shared`), or not at
     * all. Grouped by machine or node it comes last, under "Shared with you", never dropped or taken for a machine.
     */
    @Test
    fun aSharedSessionOnANodeTheyCantSee() {
        val fleet = readJson(
            """
            {"nodes": [{"name": "server", "machine": "server"}, {"name": "dana-mac", "shared": true}],
             "sessions": [{"node": "server", "sessionId": "a", "meta": {"tab": "api"}},
                          {"node": "dana-mac", "sessionId": "b", "meta": {"tab": "review"}, "sharedBy": "dana"}]}
            """,
            { Fleet.fromJson(it) },
        )
        assertEquals(listOf(null, true), fleet.nodes.map { it.shared })
        for (grouping in listOf(Grouping.MACHINE, Grouping.NODE)) {
            assertEquals(
                listOf("server: api", "Shared with you: review"),
                names(arrange(fleet.sessions, fleet.nodes, grouping, SessionOrder.ALPHABETICAL)),
            )
        }
        // Not listed at all (a control plane before the node entry): the same.
        assertEquals(
            listOf("laptop: ci 9, ci 10, planning", "server: api, deploy, Triage", "Shared with you: pairing"),
            names(arrange(sessions + session("pairing", on = "lee-box"), nodes, Grouping.MACHINE, SessionOrder.MANAGER)),
        )
        assertEquals(2, arrange(fleet.sessions, fleet.nodes, Grouping.NONE, SessionOrder.ALPHABETICAL).single().sessions.size)
        // Who shared it (sc-9083): on the session itself, outside its `meta`.
        assertEquals(listOf(null, "dana"), fleet.sessions.map { it.sharedBy })
    }

    /** `sharedBy` is read leniently: of the wrong shape or empty, the session still reads, without it. */
    @Test
    fun whoSharedASessionIsReadLeniently() {
        fun by(value: String) = readJson("""{"node": "dana-mac", "sessionId": "b", "meta": {"tab": "review"}, "sharedBy": $value}""") { Session.fromJson(it) }.sharedBy
        assertEquals("team:qa", by("\"team:qa\""))
        assertNull(by("7"))
        assertNull(by("null"))
        assertNull(by("\"\""))
        assertNull(by("{\"handle\": \"dana\"}"))
        // Without a `meta`, as a session a node no longer runs.
        assertEquals("dana", readJson("""{"node": "n", "sessionId": "s", "sharedBy": "dana"}""") { Session.fromJson(it) }.sharedBy)
    }

    /** A session's shares, whom it may go to, and what sharing did, as `/v1/shares` answers (sc-9064). */
    @Test
    fun sharesAreReadAsTheControlPlaneListsThem() {
        val read = readJson(
            """
            {"shares": [
               {"id": "sh_1", "to": "session:s1@laptop", "with": {"id": "p2", "handle": "lee", "name": "Lee Chen"}, "by": "person:sam",
                "at": "2026-12-01T09:00:00Z", "until": "2026-12-07T09:41:00Z", "session": "planning@laptop", "level": "read", "agents": false},
               {"id": "sh_2", "to": "session:s1@laptop", "with": {"team": "qa"}, "by": "person:sam", "until": null, "level": "chat"},
               {"id": "sh_3", "with": {"id": "p9", "handle": null, "name": ""}, "level": "edit"},
               {"to": "no id"}
             ], "may_share": true}
            """,
        ) { SessionShares.fromJson(it) }
        assertTrue(read.mayShare)
        assertEquals(listOf("sh_1", "sh_2", "sh_3"), read.shares.map { it.id })
        assertEquals(listOf("lee", "team qa", "someone who left"), read.shares.map { it.whom })
        assertEquals(listOf(ShareLevel.READ, ShareLevel.CHAT, ShareLevel.READ), read.shares.map { it.level })
        assertEquals(Instant.parse("2026-12-07T09:41:00Z"), read.shares[0].ends)
        assertNull(read.shares[1].ends)
        // A control plane that doesn't say: not theirs to share.
        assertFalse(readJson("""{"shares": []}""") { SessionShares.fromJson(it) }.mayShare)

        val people = readJson("""{"people": [{"handle": "dana", "name": "Dana Reyes"}, {"handle": "lee", "name": "lee"}, {"name": "no handle"}], "teams": ["everyone", 3, "qa"]}""") { SharePeople.fromJson(it) }
        assertEquals(listOf("Dana Reyes (dana)", "lee"), people.people.map { it.label })
        assertEquals(listOf("everyone", "qa"), people.teams)

        val done = readJson("""{"share": {"id": "sh_4", "with": {"handle": "dana"}, "level": "chat"}}""") { Shared.fromJson(it) }
        assertEquals("dana", assertIs<Shared.Done>(done).share.whom)
        val pending = readJson("""{"pending": "ap_7", "reason": "an agent's share waits for its person"}""") { Shared.fromJson(it) }
        assertEquals("an agent's share waits for its person", assertIs<Shared.Pending>(pending).reason)
    }

    /** The requests are the dashboard's: the session by ID, the level as a verb, and an end time in UTC to the second. */
    @Test
    fun shareRequestsNameTheSessionByItsID() {
        val s = Session(node = "laptop", sessionId = "s1", tab = "planning")
        assertEquals("session:s1@laptop", s.shareTarget)
        assertEquals("https://f.example/v1/shares?target=session:s1@laptop", APIRequest.shares(s.shareTarget).url("https://f.example"))
        assertEquals("https://f.example/v1/shares/people?to=session:s1@laptop", APIRequest.sharePeople(s.shareTarget).url("https://f.example"))
        val until = ShareLength.DAY.until(Instant.parse("2026-12-01T17:41:00.250Z"))
        val made = APIRequest.share(s.shareTarget, "team:qa", ShareLevel.CHAT, until)
        assertEquals("POST", made.method)
        assertEquals(
            """{"target":"session:s1@laptop","to":"team:qa","until":"2026-12-02T17:41:00Z","verb":"chat"}""",
            made.body?.decodeToString(),
        )
        assertEquals("""{"target":"session:s1@laptop","to":"lee","verb":"read"}""", APIRequest.share(s.shareTarget, "lee", ShareLevel.READ, null).body?.decodeToString())
        assertNull(ShareLength.STOPPED.until(Instant.parse("2026-12-01T17:41:00Z")))
        assertEquals("v1/shares/sh_1/end", APIRequest.endShare("sh_1")?.path)
        // An ID that could be part of a path never goes into one.
        assertNull(APIRequest.endShare("../approvals/ap_1"))
    }

    /** "Needs you first": a session waiting on a prompt goes to the top of its group, however long ago it changed. */
    @Test
    fun sessionsThatNeedYouComeFirst() {
        val blocked = sessions.map { if (it.name == "ci 9") session("ci 9", on = "laptop", status = Status.BLOCKED) else it }
        assertEquals(listOf("-: ci 9, api, Triage, deploy, planning, ci 10"), names(arrange(blocked, nodes, Grouping.NONE, SessionOrder.RECENT, needsYouFirst = true)))
        assertEquals(listOf("laptop: ci 9, ci 10, planning", "server: api, deploy, Triage"), names(arrange(blocked, nodes, Grouping.MACHINE, SessionOrder.ALPHABETICAL, needsYouFirst = true)))
        // Off: where its time puts it.
        assertEquals(listOf("-: api, Triage, deploy, planning, ci 9, ci 10"), names(arrange(blocked, nodes, Grouping.NONE, SessionOrder.RECENT)))
        assertTrue(ViewSettings().needsYouFirst)
        assertEquals(false, readJson("""{"needsYouFirst": false}""") { ViewSettings.fromJson(it) }.needsYouFirst)
    }

    @Test
    fun oneListMostRecentFirstOrByName() {
        assertEquals(listOf("-: api, Triage, deploy, planning, ci 9, ci 10"), names(arrange(sessions, nodes, Grouping.NONE, SessionOrder.RECENT)))
        assertEquals(listOf("-: api, ci 9, ci 10, deploy, planning, Triage"), names(arrange(sessions, nodes, Grouping.NONE, SessionOrder.ALPHABETICAL)))
        assertTrue(arrange(emptyList(), nodes, Grouping.NONE, SessionOrder.RECENT).isEmpty())
    }

    @Test
    fun aSessionsMark() {
        val now = parseTime("2026-11-29T12:00:30Z")!!
        val just = "2026-11-29T12:00:00Z"
        val old = "2026-11-29T11:00:00Z"
        assertEquals(StatusMark.NEEDS_YOU, statusMark(session("a", status = Status.BLOCKED, muted = true), now))
        assertEquals(StatusMark.WORKING, statusMark(session("a", status = Status.WORKING, muted = true), now))
        assertEquals(StatusMark.MUTED_IDLE, statusMark(session("a", status = Status.DONE, at = just, unread = true, muted = true), now))
        assertEquals(StatusMark.JUST_FINISHED, statusMark(session("a", status = Status.DONE, at = just, unread = true), now))
        assertEquals(StatusMark.UNREAD, statusMark(session("a", status = Status.DONE, at = just, unread = true), now, justFinished = null))
        assertEquals(StatusMark.UNREAD, statusMark(session("a", status = Status.DONE, at = old, unread = true), now))
        assertEquals(StatusMark.READ, statusMark(session("a", status = Status.IDLE, at = just), now))
        assertEquals(StatusMark.STOPPED, statusMark(session("a", status = Status.WORKING, running = false), now))
    }

    /** Claude Code's usage-limit menu waits on nobody (sc-12808): its own mark, never Needs you, and not sorted first. */
    @Test
    fun aSessionAtItsUsageLimitNeedsNobody() {
        val now = parseTime("2026-11-29T12:00:30Z")!!
        val menu = BlockedPrompt(id = "${USAGE_LIMIT_PROMPT}0123456789abcdef", kind = BlockedPrompt.Kind.QUESTION, source = "screen")
        val out = session("a", status = Status.BLOCKED).copy(prompt = menu)
        assertTrue(out.outOfUsage)
        assertFalse(out.needsYou)
        assertEquals(StatusMark.OUT_OF_USAGE, statusMark(out, now))
        // A permission prompt is never the menu, whatever its ID; nor a question the agent asked.
        val permission = session("b", status = Status.BLOCKED).copy(prompt = menu.copy(kind = BlockedPrompt.Kind.PERMISSION))
        assertEquals(StatusMark.NEEDS_YOU, statusMark(permission, now))
        assertTrue(permission.needsYou)
        val hook = session("c", status = Status.BLOCKED).copy(prompt = menu.copy(source = "hook"))
        assertEquals(StatusMark.NEEDS_YOU, statusMark(hook, now))
        val asked = session("d", status = Status.BLOCKED).copy(prompt = menu.copy(id = "screen-0011"))
        assertEquals(StatusMark.NEEDS_YOU, statusMark(asked, now))
    }
}

class TimelinesTest {
    @Test
    fun pagesJoinForwardAndBackwardAndNothingNewChangesNothing() {
        val t = Timeline()
        assertEquals(Timeline.Change.Appended(2), t.apply(page(listOf(item("200.0", USER, "hi"), item("260.0", ASSISTANT, "hello")), offset = 200, next = 300), Timeline.Request.Newest))
        assertEquals(300L, t.next)
        assertEquals(200L, t.oldest)
        assertTrue(t.hasOlder)
        // Nothing new: the same items, and `next` still moves past records that gave none.
        assertEquals(Timeline.Change.Unchanged, t.apply(page(emptyList(), offset = 300, next = 340), Timeline.Request.After(300)))
        assertEquals(340L, t.next)
        assertEquals(Timeline.Change.Appended(1), t.apply(page(listOf(item("340.0", TOOL, tool = "t1")), offset = 340, next = 400), Timeline.Request.After(340)))
        // An answer to an older request is left out.
        assertEquals(Timeline.Change.Stale, t.apply(page(listOf(item("300.0", NOTICE, "x")), offset = 300, next = 340), Timeline.Request.After(300)))
        assertEquals(Timeline.Change.Prepended(1), t.apply(page(listOf(item("0.0", USER, "first")), offset = 0, next = 200), Timeline.Request.Before(200)))
        assertFalse(t.hasOlder)
        assertEquals(listOf("0.0", "200.0", "260.0", "340.0"), t.items.map { it.id.toString() })
        // Opening the session again: the newest page overlaps what's held.
        assertEquals(
            Timeline.Change.Appended(1),
            t.apply(page(listOf(item("340.0", TOOL, tool = "t1"), item("400.0", RESULT, tool = "t1")), offset = 340, next = 460), Timeline.Request.Newest),
        )
        assertEquals(5, t.items.size)
        assertEquals(460L, t.next)
        assertEquals(0L, t.oldest)
    }

    @Test
    fun aGapOrANewEpochDropsWhatWasHeld() {
        val t = Timeline()
        t.apply(page(listOf(item("0.0", USER, "a")), offset = 0, next = 100), Timeline.Request.Newest)
        // Long away: the newest page starts well after what's held.
        assertEquals(Timeline.Change.Reset, t.apply(page(listOf(item("5000.0", USER, "b")), offset = 5000, next = 5100), Timeline.Request.Newest))
        assertEquals(listOf("5000.0"), t.items.map { it.id.toString() })
        assertEquals(5000L, t.oldest)
        assertTrue(t.hasOlder)
        // The transcript was replaced: nothing held means the same records any more.
        assertEquals(Timeline.Change.Reset, t.apply(page(listOf(item("40.0", USER, "c")), offset = 40, next = 90, epoch = "e2"), Timeline.Request.After(5100)))
        assertTrue(t.items.isEmpty())
        assertNull(t.next)
        assertEquals(Timeline.Change.Appended(1), t.apply(page(listOf(item("0.0", USER, "c")), offset = 0, next = 90, epoch = "e2"), Timeline.Request.Newest))
        assertEquals("e2", t.epoch)
    }

    private val turn = listOf(
        item("0.0", USER, "fix the export"),
        item("10.0", ASSISTANT, "Reproducing it first."),
        item("20.0", THOUGHT, "hmm", at = "2026-11-29T10:00:00Z"),
        item("20.1", TOOL, tool = "t1", at = "2026-11-29T10:00:00Z"),
        item("30.0", RESULT, "ok", tool = "t1", at = "2026-11-29T10:00:40Z"),
        item("40.0", TOOL, tool = "t2", at = "2026-11-29T10:00:41Z"),
        item("50.0", RESULT, "boom", tool = "t2", at = "2026-11-29T10:00:48Z", error = true),
        item("60.0", ASSISTANT, "Fixed."),
        item("70.0", NOTICE, "Interrupted"),
        item("80.0", PEER, "rebase first"),
        item("90.0", RESULT, "late", tool = "t0"),
        item("95.0", ASSISTANT, "Rebasing."),
    )

    private fun shape(rows: List<TimelineRow>) = rows.map { row ->
        when (row) {
            is TimelineRow.Item -> "${row.item.kind.raw}${if (row.final) "*" else ""}"
            is TimelineRow.Folded -> "fold ${row.fold.toolCalls} ${row.fold.seconds ?: "-"}s ${row.fold.first}-${row.fold.last}"
            is TimelineRow.Tool -> {
                val t = row.row
                "tool ${t.call.tool?.id ?: "?"} ${if (t.result == null) "running" else if (t.failed) "failed" else "ok"} ${t.seconds ?: "-"}s"
            }
        }
    }

    @Test
    fun eachRunOfToolCallsFoldsToOneLine() {
        assertEquals(
            listOf("user", "assistant", "fold 2 48s 20.0-50.0", "assistant*", "notice", "peer", "assistant*"),
            shape(rows(turn, RowDetail.FOLDED)),
        )
    }

    @Test
    fun everythingJoinsEachCallWithItsResult() {
        assertEquals(
            listOf("user", "assistant", "thought", "tool t1 ok 40s", "tool t2 failed 7s", "assistant*", "notice", "peer", "result", "assistant*"),
            shape(rows(turn, RowDetail.CALLS)),
        )
        val running = listOf(item("0.0", TOOL, tool = "t9"))
        assertEquals(listOf("tool t9 running -s"), shape(rows(running, RowDetail.CALLS)))
        assertEquals(1, rows(running, RowDetail.FOLDED).size)
    }
}

class SavedTest {
    @Test
    fun aTimelineSurvivesBeingSaved() {
        val t = Timeline()
        t.apply(page(listOf(item("200.0", USER, "hi"), item("260.0", TOOL, tool = "t1")), offset = 200, next = 300), Timeline.Request.Newest)
        val back = Json.decodeFromString(Timeline.Serializer, Json.encodeToString(Timeline.Serializer, t))
        assertEquals(t, back)
        assertEquals(300L, back.next)
        assertEquals(200L, back.oldest)
    }

    @Test
    fun settingsFromAnOlderOrNewerVersionStillLoad() {
        assertEquals(ViewSettings(), readJson("{}") { ViewSettings.fromJson(it) })
        val s = readJson("""{"grouping":"by colour","order":"recent","justFinished":null,"modes":{"45be@server":"everything"}}""") { ViewSettings.fromJson(it) }
        assertEquals(Grouping.MACHINE, s.grouping)
        assertEquals(SessionOrder.RECENT, s.order)
        assertNull(s.justFinished)
        assertEquals(s, Json.decodeFromString(ViewSettings.Serializer, Json.encodeToString(ViewSettings.Serializer, s)))
    }

    @Test
    fun waitsDoubleToHalfAMinute() {
        val b = Backoff()
        assertEquals(listOf(1, 2, 4, 8, 16, 30, 30).map { it.seconds }, (0 until 7).map { b.next(jitter = 0.0) })
        assertEquals(22.5.seconds, b.next(jitter = 1.0))
        b.succeeded()
        assertEquals(0.875.seconds, b.next(jitter = 0.5))
        assertEquals(36, OutboxMessage.newID().length)
        assertNotEquals(OutboxMessage.newID(), OutboxMessage.newID())
    }
}

class FoldsTest {
    @Test
    fun aFoldSaysWhatRanAsClaudeCodeDoes() {
        val id = ItemID(offset = 0, index = 0)
        fun fold(calls: Int, shells: Int) = Fold(first = id, last = id, toolCalls = calls, shellCommands = shells, seconds = null).summary
        assertEquals("Ran 1 shell command", fold(1, 1))
        assertEquals("Ran 1 shell command and 3 tool calls", fold(4, 1))
        assertEquals("Ran 2 shell commands and 1 tool call", fold(3, 2))
        assertEquals("Ran 2 tool calls", fold(2, 0))
        assertTrue(runsShell("Bash") && runsShell("exec_command") && !runsShell("Read") && !runsShell(null))
    }
}

class PathsTest {
    @Test
    fun theSessionsOwnHomeIsShownAsATilde() {
        assertEquals("~/code/app", homeAsTilde("/Users/sam/code/app", user = "sam"))
        assertEquals("cd ~ && ls ~/x ~", homeAsTilde("cd /home/sam && ls /home/sam/x /Users/sam", user = "sam"))
        assertEquals(
            "/Users/samantha/x /home/sam.bak /mnt/Users/sam/x",
            homeAsTilde("/Users/samantha/x /home/sam.bak /mnt/Users/sam/x", user = "sam"),
        )
        assertEquals("/Users/alex/x", homeAsTilde("/Users/alex/x", user = "sam"), "another account's home stays")
        assertEquals("/Users/sam/x", homeAsTilde("/Users/sam/x", user = null))
        assertEquals("/Users/sam/x", homeAsTilde("/Users/sam/x", user = ""))
    }
}

class ConversationsTest {
    private fun item(offset: Long, kind: TimelineItem.Kind, text: String? = null, tool: TimelineItem.Tool? = null) =
        TimelineItem(id = ItemID(offset = offset, index = 0), kind = kind, text = text, tool = tool)

    @Test
    fun aSentMessagePairsWithTheSessionsCopyOfIt() {
        val items = listOf(
            item(10, USER, "hello"), item(20, ASSISTANT, "hi"), item(30, USER, "From the phone: hello"),
            item(40, USER, "hello"), item(50, USER, "two\n  lines"),
        )
        val now = Instant.fromEpochSeconds(0)
        val sent = listOf(
            SentMessage(id = "a", to = "t@n", text = "hello", after = ItemID(offset = 20, index = 0), at = now),
            SentMessage(id = "b", to = "t@n", text = "hello", after = ItemID(offset = 20, index = 0), at = now + 1.seconds),
            SentMessage(id = "c", to = "t@n", text = "two lines", after = null, at = now + 2.seconds),
            SentMessage(id = "d", to = "t@n", text = "not there yet", after = null, at = now + 3.seconds),
        )
        val pairs = pair(sent, items)
        assertNull(pairs[ItemID(offset = 10, index = 0)], "said before it was written: someone else's")
        assertEquals("a", pairs[ItemID(offset = 30, index = 0)])
        assertEquals("b", pairs[ItemID(offset = 40, index = 0)])
        assertEquals("c", pairs[ItemID(offset = 50, index = 0)])
        assertEquals(3, pairs.size)
        assertEquals("hi", spoken("From the phone: hi"))
        assertEquals("From the moon: hi", spoken("From the moon: hi"))
    }

    @Test
    fun anOldMessageWhoseCopyIsntLoadedNeverTakesANewerOnesCopy() {
        // sc-12644: "Test message" shared at 7:07 (its copy is past the page loaded) and again at 7:47.
        val sevenForty = Instant.parse("2026-12-12T06:47:00Z")
        val items = listOf(
            TimelineItem(id = ItemID(offset = 10, index = 0), kind = ASSISTANT, at = "2026-12-12T06:40:00Z", text = "Try it a few times."),
            TimelineItem(id = ItemID(offset = 20, index = 0), kind = USER, at = "2026-12-12T06:47:05Z", text = "Test message"),
        )
        val sent = listOf(
            SentMessage(id = "share-old", to = "t@n", text = "Test message", after = null, at = sevenForty - 40.minutes),
            SentMessage(id = "share-new", to = "t@n", text = "Test message", after = null, at = sevenForty),
        )
        assertEquals(mapOf(ItemID(offset = 20, index = 0) to "share-new"), pair(sent, items))
        // Its copy said before it was written, beyond the clocks' difference, is someone else's.
        assertEquals(emptyMap(), pair(sent.takeLast(1).map { it.copy(at = sevenForty + 10.minutes) }, items))
    }

    @Test
    fun aCodexApprovalReadsAsWhatItWouldDo() {
        fun prompt(tool: String) = readJson(
            """{"id": "codex-3", "kind": "permission", "optionsFrom": "hook", "tool": $tool, "options": [{"n": 1, "label": "Yes"}, {"n": 2, "label": "No"}]}""",
            { BlockedPrompt.fromJson(it) },
        )
        val shell = prompt("""{"name": "shell", "input": {"command": "make release", "description": "Build it", "cwd": "/home/sam/app"}}""")
        assertEquals("Shell command", shell.tool?.title)
        assertEquals("make release", shell.tool?.detail)
        assertEquals(2, shell.options.size)
        val patch = prompt("""{"name": "apply_patch", "input": {"description": "Fix the retry", "path": "/home/sam/app/src/retry.rs"}}""")
        assertEquals("Change retry.rs", patch.tool?.title)
        assertEquals("Fix the retry", patch.tool?.description)
    }

    @Test
    fun aSessionPausedForUsageSaysSoAndUntilWhen() {
        val json = """{"node": "server", "sessionId": "s1", "meta": {"tab": "worker-2", "status": "idle"}, "usageTier": 1, "pausedForUsage": {"since": "2026-12-01T06:00:00Z", "until": "2026-12-03T12:00:00Z", "why": "30% of the week is left"}}"""
        val paused = readJson(json, { Session.fromJson(it) })
        assertEquals(1, paused.usageTier)
        assertEquals(parseTime("2026-12-03T12:00:00Z"), paused.pausedForUsage?.resumes)
        // No end in sight, and no pause at all (every session before tiers).
        val open = readJson(
            """{"node": "server", "sessionId": "s2", "pausedForUsage": {"since": "2026-12-01T06:00:00Z", "until": null, "why": "x"}}""",
            { Session.fromJson(it) },
        )
        assertNull(assertNotNull(open.pausedForUsage).resumes)
        val plain = readJson("""{"node": "server", "sessionId": "s3"}""", { Session.fromJson(it) })
        assertNull(plain.pausedForUsage)
        assertNull(plain.usageTier)
    }

    @Test
    fun aUsageTrendSaysWhatsLeftAndWhenItRunsDry() {
        // The reference answer in docs/usage.md, with times filled in.
        val json = """
        {"now": "2026-12-01T06:00:00Z", "since": "2026-11-24T06:00:00Z",
         "accounts": [{"kind": "claude", "key": "a", "email": "sam@example.com", "number": 3, "tier": "default_claude_max_20x",
           "windows": {
             "sevenDay": {"pct": 89, "resetsAt": "2026-12-03T12:00:00Z", "ratePerHour": 1.4, "avgPerHour": 0.9, "runsOutAt": "2026-12-01T14:00:00Z", "beforeReset": true},
             "fiveHour": {"pct": 12, "resetsAt": "2026-12-01T09:00:00Z", "ratePerHour": null, "avgPerHour": null, "runsOutAt": "2026-12-02T14:00:00Z", "beforeReset": false},
             "models": {"Fable": {"pct": 40}}},
           "binding": "sevenDay", "plans": [], "series": [],
           "tokens": {"perHour": 2100000, "avgPerHour": 1800000, "costPerHour": 11.4, "avgCostPerHour": 9.8, "unpriced": []}},
          {"kind": "pi", "key": "openai", "windows": {}, "series": [], "tokens": {"perHour": 10, "costPerHour": 0.2}}],
         "fleets": {"claude": {"accounts": 5, "capacity": 500, "left": 61, "ratePerHour": 3.1, "avgPerHour": 2.2,
           "nextResetAt": "2026-12-03T12:00:00Z",
           "pacePerHour": 2.6, "basis": "the last 3 days' pace",
           "outlook": {"dryAt": "2026-12-02T01:40:00Z", "backAt": "2026-12-02T20:40:00Z", "gapHours": 19, "apiCost": 216.6},
           "tokensPerHour": 6300000, "costPerHour": 31.2, "avgCostPerHour": 26.0, "apiCostToNextReset": 1092.0,
           "series": [{"at": "2026-11-30T06:00:00Z", "left": 70, "accounts": 5, "rate": 3.0}, {"at": "2026-12-01T06:00:00Z", "left": 61}, {"at": "bad", "left": 1}]},
          "pi": {"accounts": 1, "capacity": 0, "left": 0, "outlook": null, "series": []},
          "codex": {"accounts": 1, "capacity": 100, "left": 80,
            "outlook": {"dryAt": "2026-12-04T00:00:00Z", "backAt": null, "gapHours": null}, "series": []}}}
        """
        val trend = readJson(json) { UsageTrend.fromJson(it) }
        // Claude's pool first; a pool with no limits (pi's API keys) isn't one.
        assertEquals(listOf("claude", "codex"), trend.pools.map { it.name })
        val claude = assertNotNull(trend.fleets["claude"])
        assertEquals(12.2, claude.percentLeft)
        assertEquals(2, claude.history.size)
        assertEquals(61.0, claude.history.last().left)
        val outlook = assertNotNull(claude.runsDry)
        assertEquals(parseTime("2026-12-02T01:40:00Z"), outlook.dry)
        assertEquals(19.0, outlook.gapHours)
        assertEquals("the last 3 days' pace", claude.basis)
        // The control plane's outlook as it comes, with no time to come back; none when it lasts.
        assertNull(assertNotNull(trend.fleets["codex"]?.runsDry).back)
        assertNull(trend.fleets["pi"]?.runsDry)
        // An account's window runs out only when that's before it starts again.
        assertEquals(parseTime("2026-12-01T14:00:00Z"), trend.window(of = "a", "7d")?.runsOut)
        assertNull(trend.window(of = "a", "5h")?.runsOut)
        assertNull(trend.window(of = "a", "Fable")?.runsOut)
        assertNull(trend.window(of = "zz", "7d"))

        assertEquals(listOf("30 minutes", "1 hour", "19 hours", "3 days"), listOf(0.5, 1.0, 19.2, 72.0).map(::hoursInWords))
        assertEquals(listOf("$9.50", "$31", "$1,092", "$1,234,567"), listOf(9.5, 31.2, 1092.0, 1234567.4).map(::dollars))
    }

    @Test
    fun anEnrolmentRequestSaysWhichDeviceAndItsFingerprints() {
        // The control plane's own sentence (approvers.rs, `enroll`).
        val detail = "Enrol an approver key named \"Sam\u2019s \\\"work\\\" iPhone\", from device Sam's iPhone, for person:sam. From then on it decides requests as you, after a fingerprint or Face ID on that device. Its fingerprints: sign 0a1b 2c3d 4e5f 6071 0a1b 2c3d 4e5f 6071, read 8192 a3b4 c5d6 e7f8 8192 a3b4 c5d6 e7f8. Approve only if you're setting up that device right now and it shows the same fingerprints."
        val request = Approval(id = "ap_1", from = "person:sam", verb = "enroll", to = "approver:sam/apk_9", detail = detail, holdMs = 0, createdAt = 1, status = "pending")
        assertEquals("sam", request.enrols?.handle)
        assertEquals("apk_9", request.enrols?.key)
        val read = assertNotNull(EnrolDetail.parse(request.detail))
        assertEquals("Sam\u2019s \"work\" iPhone", read.name)
        assertEquals("device Sam's iPhone", read.node)
        assertEquals("0a1b 2c3d 4e5f 6071 0a1b 2c3d 4e5f 6071", read.signFingerprint)
        assertEquals("8192 a3b4 c5d6 e7f8 8192 a3b4 c5d6 e7f8", read.readFingerprint)
        // Anything else is no enrolment, and is shown as it came.
        assertNull(EnrolDetail.parse("Its fingerprints: sign 0a1b, read 8192."))
        assertNull(EnrolDetail.parse(null))
        assertNull(request.copy(verb = "call").enrols)
        assertNull(request.copy(to = "approver:sam/somebody").enrols)

        val keys = readJson(
            """[{"id": "apk_1", "handle": "sam", "name": "Mac", "node": "device Mac", "status": "active", "request": "ap_1", "signFingerprint": "0a1b 2c3d 4e5f 6071", "readFingerprint": "8192 a3b4 c5d6 e7f8", "createdAt": 1000, "lastUsedAt": null, "usableAt": 600000}, {"id": "apk_2", "handle": "sam", "name": "Phone", "status": "pending"}]""",
        ) { list -> list.asList { ApproverKey.fromJson(it) } }
        val early = Instant.fromEpochSeconds(100)
        val late = Instant.fromEpochSeconds(601)
        assertEquals(Instant.fromEpochSeconds(600), keys[0].approvesFrom(now = early))
        assertNull(keys[0].approvesFrom(now = late))
        assertFalse(keys[1].isActive)
        assertNull(keys[1].approvesFrom(now = early))
        val row = readJson("""{"id": "ap_2", "line": "x", "from": "a@b", "verb": "call", "to": "tool:t", "strong": true}""") { ListedApproval.fromJson(it) }
        assertEquals(true, row.strong)
    }

    @Test
    fun aToolIsReadByItsKindWhateverItsHarnessCallsIt() {
        fun tool(json: String) = readJson(json, { BlockedPrompt.Tool.fromJson(it) })
        val shell = tool("""{"name": "run_terminal", "kind": "shell", "command": "make release", "description": "Build it", "input": {"script": "bash -lc 'make release'"}}""")
        assertEquals("Shell command", shell.title)
        assertEquals("make release", shell.detail)
        assertEquals("Build it", shell.description)
        assertEquals("Bash command", tool("""{"name": "Bash", "kind": "shell", "command": "ls"}""").title)
        assertEquals("Change retry.rs", tool("""{"name": "apply_patch", "kind": "edit", "file": "/home/sam/app/retry.rs"}""").title)
        assertEquals("Read notes.md", tool("""{"name": "view", "kind": "read", "file": "notes.md"}""").title)
        val web = tool("""{"name": "fetch", "kind": "web", "url": "https://example.com/docs/a"}""")
        assertEquals("Open example.com", web.title)
        assertEquals("https://example.com/docs/a", web.detail)
        assertEquals("fleetlayer: me", tool("""{"name": "mcp__fleetlayer__me", "kind": "other", "mcp": {"server": "fleetlayer", "tool": "me"}}""").title)
        // A kind this build doesn't know reads as the tool's name.
        assertEquals("Paint", tool("""{"name": "Paint", "kind": "draw"}""").title)

        // In the timeline: the fold counts shell commands by kind, and by name only when no kind came.
        val a = item(1, TOOL).copy(tool = TimelineItem.Tool(id = "t1", name = "run_terminal", kind = ToolKind.SHELL))
        val b = item(2, TOOL).copy(tool = TimelineItem.Tool(id = "t2", name = "bash", kind = ToolKind.READ))
        val c = item(3, TOOL).copy(tool = TimelineItem.Tool(id = "t3", name = "exec_command"))
        val d = item(4, TOOL).copy(tool = TimelineItem.Tool(id = "t4", name = "mcp__fleetlayer__me", kind = ToolKind.OTHER, mcp = MCPTool(server = "fleetlayer", tool = "me")))
        assertEquals(true, a.tool?.isShell)
        assertEquals(false, b.tool?.isShell)
        assertEquals(true, c.tool?.isShell)
        assertEquals("fleetlayer: me", d.tool?.label)
        assertEquals("run_terminal", a.tool?.label)
        val json = """{"id": "5.0", "kind": "tool", "tool": {"id": "t5", "name": "exec_command", "summary": "ls", "kind": "shell", "command": "ls"}}"""
        assertEquals("ls", readJson(json, { TimelineItem.fromJson(it) }).tool?.command)
    }

    @Test
    fun aNamedSpeakersLineIsLeftOutAndALookAlikeStays() {
        val line = "From Sam Lee (the Fleetlayer app):"
        val json = """
        {"id": "30.0", "kind": "user", "text": "$line ship it",
         "speaker": {"person": "p1", "name": "Sam Lee", "via": "device", "line": "$line"}}
        """
        val named = readJson(json, { TimelineItem.fromJson(it) })
        assertEquals("Sam Lee", named.speaker?.name)
        assertEquals("ship it", named.said)
        // Typed at the terminal, the same words name nobody: the bubble shows them whole.
        val typed = item(40, USER, "$line ship it")
        assertNull(typed.speaker)
        assertEquals("$line ship it", typed.said)
        // The phone's own message pairs with its named copy.
        val sent = listOf(SentMessage(id = "a", to = "t@n", text = "ship it", after = null, at = Instant.fromEpochSeconds(0)))
        assertEquals(mapOf(named.id to "a"), pair(sent, listOf(named)))
    }

    @Test
    fun aFoldOpensIntoItsCalls() {
        val items = listOf(
            item(10, USER, "go"), item(20, TOOL, tool = TimelineItem.Tool(id = "1", name = "Bash", summary = "ls")),
            item(30, RESULT, "a b", tool = TimelineItem.Tool(id = "1")), item(40, TOOL, tool = TimelineItem.Tool(id = "2", name = "Read", summary = "x")),
            item(50, ASSISTANT, "done"),
        )
        val shut = conversationRows(items)
        assertEquals(listOf("10.0", "fold-20.0", "50.0"), shut.map { it.id })
        val open = conversationRows(items, open = setOf("fold-20.0"))
        assertEquals(listOf("10.0", "fold-20.0", "20.0", "40.0", "50.0"), open.map { it.id })
        assertEquals(open, conversationRows(items, all = true))
        val fold = assertIs<TimelineRow.Folded>(open[1]).fold
        assertTrue(fold.expanded)
        assertEquals("Ran 1 shell command and 1 tool call", fold.summary)
        assertEquals("a b", assertIs<TimelineRow.Tool>(open[2]).row.result?.text)
    }

    @Test
    fun theNewestPartIsKeptFromWhereARecordStarts() {
        val t = Timeline()
        val items = (1..10).map { item(it * 10L, ASSISTANT, "m$it") }
        t.apply(TimelinePage(sessionId = "s", epoch = "e", size = 200, offset = 0, next = 110, items = items), Timeline.Request.Newest)
        val kept = t.newest(3)
        assertEquals(listOf(80L, 90L, 100L), kept.items.map { it.id.offset })
        assertEquals(80L, kept.oldest)
        assertEquals(110L, kept.next)
        assertTrue(kept.hasOlder)
        assertEquals(t, t.newest(50))
    }
}

class SayablesTest {
    @Test
    fun aMessageIsMadePlainAsTheControlPlaneDoes() {
        assertEquals("two things:\n    1. rebase\n2. push", Sayable.normal("  two things:\r\n\t1. rebase  \r\n2. push\n\n"))
        assertEquals("hi", Sayable.normal("\n\n hi \n"))
    }

    @Test
    fun whatCantBeSaidHasAReason() {
        assertNull(Sayable.problem("yes, go ahead"))
        assertNull(Sayable.problem("fine ❤️ and a/b, what!\nsecond line"))
        assertEquals(SayProblem.Empty, Sayable.problem("  \n "))
        assertEquals(SayProblem.CommandLine(1), Sayable.problem("/clear"))
        assertEquals(SayProblem.CommandLine(2), Sayable.problem("do this:\n  !rm -rf build"))
        assertEquals(SayProblem.CommandLine(2), Sayable.problem("a\n﻿/clear"), "behind a character that doesn't show")
        assertEquals(SayProblem.CommandLine(2), Sayable.problem("a\n／clear"))
        assertEquals(SayProblem.UnsayableCharacter, Sayable.problem("a\u001B[201~"))
        assertEquals(SayProblem.UnsayableCharacter, Sayable.problem("a ‮b"))
        assertNull(Sayable.problem("x".repeat(10_000)), "typed as written: nothing is put in front")
        assertEquals(SayProblem.TooLong, Sayable.problem("x".repeat(10_001)))
        assertNull(Sayable.problem(List(400) { "x" }.joinToString("\n")))
        assertEquals(SayProblem.TooManyLines, Sayable.problem(List(401) { "x" }.joinToString("\n")))
    }

    @Test
    fun aLongPasteGoesAsAFileAndNothingElseDoes() {
        val near = "x".repeat(9_990)
        val paste = "y".repeat(30)
        assertEquals(paste, Sayable.spill(near, near + paste))
        assertEquals(paste, Sayable.spill(near, near.take(5) + paste + near.drop(5)), "in the middle")
        assertEquals(paste, Sayable.spill(near + "abc", near + paste), "over what was selected")
        assertEquals("z".repeat(20_000), Sayable.spill("", "z".repeat(20_000)), "a long paste into an empty box")
        assertNull(Sayable.spill("short", "short" + paste), "under the limit it's typed")
        assertNull(Sayable.spill(near, near + "y".repeat(19)), "a short paste past the limit stays in the box")
        assertNull(Sayable.spill(near + "y".repeat(20), near + "y".repeat(21)), "a character typed past it too")
        assertNull(Sayable.spill(near + paste, near), "taking words out")
        val lines = List(390) { "x" }.joinToString("\n")
        val more = "\n" + List(20) { "line" }.joinToString("\n")
        assertEquals(more, Sayable.spill(lines, lines + more), "past the lines")
    }

    @Test
    fun theLengthShowsNearTheLimitAndPastIt() {
        assertEquals("9,412", ai.fleetlayer.mobile.ui.grouped(9_412))
        assertEquals("23,410", ai.fleetlayer.mobile.ui.grouped(23_410))
        assertEquals("999", ai.fleetlayer.mobile.ui.grouped(999))
        assertEquals("1,000,000", ai.fleetlayer.mobile.ui.grouped(1_000_000))
        fun line(text: String, asFile: Boolean = true) = ai.fleetlayer.mobile.ui.lengthLine(text, Sayable.problem(text), asFile)
        assertNull(line("x".repeat(8_999)))
        assertEquals("9,000 / 10,000 characters", line("x".repeat(9_000)))
        assertEquals("10,000 / 10,000 characters", line("x".repeat(10_000)))
        assertEquals("Over the 10,000-character limit: shorten it, or send it as a file.", line("x".repeat(10_001)))
        assertEquals("Over the 10,000-character limit: shorten it to send.", line("x".repeat(10_001), asFile = false))
        assertEquals("Over the 400-line limit: shorten it, or send it as a file.", line(List(401) { "x" }.joinToString("\n")))
    }
}

/**
 * Opening a session draws what the phone kept of it before anything is asked of the fleet, so the work between reading
 * the kept file and having rows to draw has to fit well inside the time nobody notices.
 */
class OpeningASessionTest {
    /** As many items as are kept for a session: turns of a message, a run of tool calls, and an answer. */
    private val kept: List<TimelineItem> = (0 until 25).flatMap { turn ->
        val base = turn * 100
        val items = mutableListOf(item("$base.0", USER, "what about the export? ".repeat(8)))
        for (call in 0 until 4) {
            val at = "2026-11-29T10:${turn.toString().padStart(2, '0')}:0${call}Z"
            items.add(item("${base + 10 + call * 2}.0", TOOL, tool = "t$turn-$call", at = at))
            items.add(item("${base + 11 + call * 2}.0", RESULT, "ok ".repeat(200), tool = "t$turn-$call", at = at))
        }
        items.add(item("${base + 90}.0", ASSISTANT, "Here is what I found. ".repeat(40)))
        items
    }

    @Test
    fun aKeptConversationIsReadAndLaidOutWellWithinATenthOfASecond() {
        val data = JsonArray(kept.map { it.toJson() }).toString()
        var rows = 0
        // The quickest of a few goes: a busy test machine's pauses aren't the code's.
        val took = (0 until 5).minOf {
            TimeSource.Monotonic.measureTime {
                val items = readJson(data) { list -> list.asList { TimelineItem.fromJson(it) } }
                rows = conversationRows(items).size + conversationRows(items, all = true).size
            }
        }
        assertEquals(250, kept.size)
        // Folded: a message, a fold and an answer a turn. Opened: each fold's four calls too.
        assertEquals(25 * 3 + 25 * 7, rows)
        assertTrue(took < 100.milliseconds, "reading and laying out 250 items took $took")
    }
}

class KeepingAConversationSmallTest {
    @Test
    fun aLongConversationKeepsItsNewestItemsAndCanLoadTheRestAgain() {
        val t = Timeline()
        val items = (0 until 700).map { TimelineItem(id = ItemID(offset = (it / 2 * 10).toLong(), index = it % 2), kind = ASSISTANT, text = "$it") }
        t.apply(TimelinePage(sessionId = "s", epoch = "e1", size = 3500, offset = 0, next = 3500, items = items), Timeline.Request.Newest)
        t.trim(over = 800, to = 300)
        assertEquals(700, t.items.size)
        t.trim(over = 600, to = 301)
        // Cut between records: both items of the record at the cut stay.
        assertEquals(302, t.items.size)
        assertEquals(ItemID(offset = 1990, index = 0), t.items.first().id)
        assertTrue(t.hasOlder)
        assertEquals("699", t.items.last().text)
    }
}

class SameWordsTest {
    @Test
    fun whiteSpaceBetweenAndAroundWordsDoesntCount() {
        assertTrue(sameWords("one two\n three", "  one  two three \n"))
        assertTrue(sameWords("", "  \n"))
        assertFalse(sameWords("one two", "onetwo"))
        assertFalse(sameWords("one two", "one two three"))
        assertFalse(sameWords("one two three", "one two"))
        assertFalse(sameWords("a", ""))
    }
}

class ReadingATimeTest {
    @Test
    fun withAndWithoutFractionsOfASecond() {
        val whole = Session(node = "n", sessionId = "s", statusChangedAt = "2026-11-29T10:00:00Z").changedAt
        val part = Session(node = "n", sessionId = "s", statusChangedAt = "2026-11-29T10:00:00.250Z").changedAt
        assertEquals(1_795_946_400_000L, whole?.toEpochMilliseconds())
        assertEquals(1_795_946_400_250L, part?.toEpochMilliseconds())
        assertNull(Session(node = "n", sessionId = "s", statusChangedAt = "soon").changedAt)
    }

    @Test
    fun aHundredSessionsAreArrangedInAMoment() {
        val sessions = (0 until 100).map {
            Session(node = "n${it % 4}", sessionId = "s$it", tab = "tab $it", statusChangedAt = "2026-11-29T10:${(it % 60).toString().padStart(2, '0')}:00.5Z")
        }
        // The quickest of a few goes: the first on a JVM also loads and compiles the code.
        val took = (0 until 3).minOf { TimeSource.Monotonic.measureTime { arrange(sessions, emptyList(), Grouping.NODE, SessionOrder.RECENT) } }
        assertTrue(took < 20.milliseconds, "$took")
    }
}

class ClaudeUsageTest {
    private fun readings(json: String): List<UsageReading> = readJson(json) { ReadingsAnswer.fromJson(it) }.readings

    @Test
    fun eachFigureComesFromTheNewestReadingThatHasIt() {
        val now = parseTime("2026-12-01T00:00:00Z")!!
        val accounts = claudeUsage(
            readings(
                """
                {"readings":[
                 {"kind":"claude.usage","key":"b","node":"n1","at":"2026-11-30T10:00:00Z","data":{"sevenDay":{"pct":10,"resetsAt":"2026-12-06T12:00:00Z"}}},
                 {"kind":"claude.usage","key":"a","node":"n1","at":"2026-11-30T10:00:00.5Z","data":{"fiveHour":{"pct":40,"resetsAt":"2026-12-01T03:00:00Z"},"sevenDay":{"pct":20,"resetsAt":"2026-12-06T12:00:00.000Z"},"models":{"Fable":{"pct":5,"resetsAt":"2026-12-06T11:59:59.941794+00:00"}}}},
                 {"kind":"claude.usage","key":"a","node":"n2","at":"2026-11-30T11:00:00Z","data":{"sevenDay":{"pct":24,"resetsAt":"2026-12-06T12:00:00Z"},"models":{"Fable":{"pct":8,"resetsAt":"2026-12-06T11:59:59.941794+00:00"}}}},
                 {"kind":"claude.usage","key":"a","node":"n3","at":"2026-11-30T09:00:00Z","data":{"sevenDay":{"pct":1}}},
                 {"kind":"claude.signin_age","key":"a","node":"hub","at":"2026-11-30T09:00:00Z","data":{"email":"sam@example.com","number":2,"tier":"max"}},
                 {"kind":"claude.signin_age","key":"b","node":"hub","at":"2026-11-30T09:00:00Z","data":{"email":"alex@example.com","number":1}},
                 {"kind":"claude.signin_age","key":"c","node":"hub","at":"2026-11-30T09:00:00Z","data":{"email":"unused@example.com","number":3}}
                ]}
                """,
            ),
            now = now,
        )
        assertEquals(listOf("alex@example.com", "sam@example.com"), accounts.map { it.email })
        val sam = accounts[1]
        assertEquals(24.0, sam.sevenDay?.percent)
        assertEquals(40.0, sam.fiveHour?.percent)
        assertEquals(listOf("Fable"), sam.models.map { it.name })
        assertEquals(8.0, sam.models[0].window.percent)
        assertNotNull(sam.models[0].window.resets)
        assertEquals(parseTime("2026-11-30T11:00:00Z"), sam.at)
    }

    @Test
    fun anAllowanceWhoseResetHasPassedHasStartedAgain() {
        val now = parseTime("2026-12-01T04:00:00Z")!!
        val accounts = claudeUsage(
            readings("""{"readings":[{"kind":"claude.usage","key":"a","at":"2026-11-30T23:00:00Z","data":{"fiveHour":{"pct":90,"resetsAt":"2026-12-01T03:00:00Z"},"sevenDay":{"pct":140,"resetsAt":"2026-12-06T12:00:00Z"}}}]}"""),
            now = now,
        )
        assertEquals(UsageWindow(percent = 0.0), accounts[0].fiveHour)
        assertEquals(100.0, accounts[0].sevenDay?.percent)
    }
}

class IconRulesTest {
    @Test
    fun theFirstRuleThatMatchesGivesTheIcon() {
        val rules = listOf(
            IconRule(id = "a", match = IconRule.Match.STARTS_WITH, text = "ds ", icon = IconChoice(image = "logo.png")),
            IconRule(id = "b", match = IconRule.Match.CONTAINS, text = "Review", icon = IconChoice(icon = SessionIcon(icon = "eye"))),
        )
        assertEquals("a", iconRule("DS review", rules)?.id)
        assertEquals("b", iconRule("pr review", rules)?.id)
        // Starts with, not holds; and a rule with no text matches nothing.
        assertNull(iconRule("docs ds ", rules))
        assertNull(iconRule("x", listOf(IconRule(id = "c", match = IconRule.Match.CONTAINS, text = "", icon = IconChoice()))))
    }

    @Test
    fun settingsFromBeforeIconsStillLoad() {
        val old = readJson("""{"grouping":"machine"}""") { ViewSettings.fromJson(it) }
        assertTrue(old.showIcons && old.iconRules.isEmpty() && old.pictures.isEmpty())
        val new = ViewSettings(
            iconRules = listOf(IconRule(id = "a", match = IconRule.Match.CONTAINS, text = "x", icon = IconChoice(image = "p.png"))),
            showIcons = false,
        )
        assertEquals(new, Json.decodeFromString(ViewSettings.Serializer, Json.encodeToString(ViewSettings.Serializer, new)))
    }
}

class OutboxesTest {
    private fun message(id: String, to: String = "api@server", text: String = "hi") =
        OutboxMessage(id = id, to = to, text = text, createdAt = Instant.fromEpochSeconds(0), ifStatusChangedAt = "2026-11-29T10:00:00Z")

    @Test
    fun aMessageIsQueuedOnceAndAnOutboxSavedWithOneTwiceKeepsOne() {
        // A shared message taken twice once froze the app: refusing one left the other waiting behind it for ever.
        val box = Outbox()
        box.enqueue(message("m1", text = "first"))
        box.enqueue(message("m1", text = "again"))
        assertEquals(listOf("first"), box.messages.map { it.text })
        box.sending("m1")
        box.record("m1", SendOutcome.Refused("no"))
        assertEquals(emptyList(), box.ready, "nothing left to try")

        val twice = Json.parseToJsonElement("""{"messages":[${message("m1").toJson()},${message("m1", text = "again").toJson()}]}""")
        assertEquals(listOf("hi"), Outbox.fromJson(twice).messages.map { it.text })
    }

    @Test
    fun messagesToOneSessionGoInOrder() {
        val box = Outbox()
        box.enqueue(message("m1"))
        box.enqueue(message("m2"))
        box.enqueue(message("m3", to = "ci@laptop"))
        assertEquals(listOf("api@server", "ci@laptop"), box.ready)
        assertEquals("m1", box.next("api@server")?.id)
        box.sending("m1")
        assertNull(box.next("api@server"))
        assertEquals(listOf("ci@laptop"), box.ready)
        box.record("m1", SendOutcome.TryLater("someone is typing in it"))
        assertEquals("someone is typing in it", box.messages.first().waiting)
        assertEquals("m1", box.next("api@server")?.id)
        box.sending("m1")
        box.record("m1", SendOutcome.Sent())
        assertEquals("m2", box.next("api@server")?.id)
        assertEquals(1, box.pending("api@server").size)
    }

    @Test
    fun aStaleOrUnknownMessageWaitsForThePerson() {
        val box = Outbox()
        box.enqueue(message("m1"))
        box.enqueue(message("m2"))
        box.record("m1", SendOutcome.MovedOn)
        assertNull(box.next("api@server"), "the one behind it waits too")
        box.sendAnyway("m1", newID = "m1b")
        assertEquals("m1", box.next("api@server")?.id)
        assertNull(box.next("api@server")?.ifStatusChangedAt)
        box.sending("m1")
        box.recover()
        assertEquals("m1", box.next("api@server")?.id, "closed mid-send: the same ID goes again")
        box.edit("m1", text = "other words")
        assertEquals("hi", box.messages[0].text, "it may already be held under this ID")
        box.sending("m1")
        box.record("m1", SendOutcome.NoAnswer)
        assertEquals(OutboxMessage.State.Queued, box.messages[0].state)
        assertTrue(box.messages[0].unanswered)
        box.sending("m1")
        box.record("m1", SendOutcome.OutcomeUnknown())
        assertEquals(OutboxMessage.State.Held(OutboxMessage.Held.OUTCOME_UNKNOWN), box.messages[0].state)
        box.sendAnyway("m1", newID = "m1b")
        assertEquals("m1b", box.next("api@server")?.id, "never the ID that may have been typed")
        box.record("m1b", SendOutcome.Refused("not allowed"))
        assertEquals(OutboxMessage.State.Failed("not allowed"), box.messages[0].state)
        box.discard("m1b")
        box.edit("m2", text = "changed")
        assertEquals("changed", box.next("api@server")?.text)
    }

    @Test
    fun theControlPlanesAnswers() {
        fun json(s: String) = s.encodeToByteArray()
        assertEquals(SendOutcome.Sent(), SendOutcome.from(200, json("""{"done":"typed"}""")))
        assertEquals(SendOutcome.MovedOn, SendOutcome.from(409, json("""{"error":"moved_on","statusChangedAt":null}""")))
        assertEquals(SendOutcome.OutcomeUnknown(), SendOutcome.from(409, json("""{"error":"outcome_unknown"}""")))
        // The node is offline or still typing it: a later try of the same ID may find out (sc-10645).
        val later = """{"error":"outcome_unknown","message":"this message is being typed now","askAgain":true}"""
        assertEquals(SendOutcome.OutcomeUnknown(askAgain = true), SendOutcome.from(409, json(later)))
        val never = """{"error":"outcome_unknown","message":"this message was sent before and may have been typed","askAgain":false}"""
        assertEquals(SendOutcome.OutcomeUnknown(), SendOutcome.from(409, json(never)))
        assertEquals(SendOutcome.TryLater("working"), SendOutcome.from(409, json("""{"code":-32012,"message":"working"}""")))
        assertEquals(SendOutcome.TryLater("its machine is offline"), SendOutcome.from(503, json("node laptop is offline")))
        assertEquals(SendOutcome.TryLater("its machine is offline"), SendOutcome.from(503, json("""{"code":-32010,"message":"node laptop is offline"}""")))
        // A proxy's 503 while the control plane restarts says nothing about the machine.
        assertEquals(SendOutcome.NoAnswer, SendOutcome.from(503, json("")))
        assertEquals(SendOutcome.NoAnswer, SendOutcome.from(503, json("<html><body>503 Service Unavailable</body></html>")))
        assertEquals(SendOutcome.NoAnswer, SendOutcome.from(503, json("no available server")))
        assertEquals(SendOutcome.TryLater(null), SendOutcome.from(429, json("")))
        assertEquals(SendOutcome.NoAnswer, SendOutcome.from(500, json("")))
        assertEquals(SendOutcome.NoAnswer, SendOutcome.from(504, json("")))
        assertEquals(SendOutcome.Refused("sam may not attach"), SendOutcome.from(403, json("""{"code":-32011,"message":"sam may not attach"}""")))
    }

    @Test
    fun theOutboxSurvivesBeingSaved() {
        val box = Outbox()
        box.enqueue(message("m1"))
        box.record("m1", SendOutcome.MovedOn)
        val saved = Json.encodeToString(Outbox.Serializer, box)
        assertEquals(box, Json.decodeFromString(Outbox.Serializer, saved))
        // As the iPhone app wrote it: a state is an object naming it.
        assertTrue(saved.contains(""""state":{"held":{"_0":"movedOn"}}"""), saved)
    }
}

class ColoursTest {
    @Test
    fun theWorkingMarkIsACobaltPulseOrSquareAndNeverASpinner() {
        var s = ViewSettings()
        assertEquals(WorkingStyle.PULSE, s.working)
        assertEquals("#4998fe", s.colour(of = StatusMark.WORKING, dark = true).description)
        assertEquals("#006ce2", s.colour(of = StatusMark.WORKING, dark = false).description)
        s = s.copy(working = WorkingStyle.DOT)
        assertEquals("#4998fe", s.colour(of = StatusMark.WORKING, dark = true).description)
        assertEquals(listOf(WorkingStyle.DOT, WorkingStyle.PULSE), WorkingStyle.entries)
        // Settings saved while a spinner could be chosen load as the pulse.
        val old = readJson("""{"working":"spinner","colours":{"workingSpinner":"#ffffff"}}""") { ViewSettings.fromJson(it) }
        assertEquals(WorkingStyle.PULSE, old.working)
        assertEquals("#4998fe", old.colour(of = StatusMark.WORKING, dark = true).description)
        assertEquals("#efa831", s.colour(of = StatusMark.NEEDS_YOU, dark = true).description)
        assertEquals(s.colour(of = StatusMark.MUTED_IDLE, dark = true), s.colour(of = StatusMark.STOPPED, dark = true))
    }

    @Test
    fun eachWayOfDrawingItKeepsItsOwnColour() {
        var s = ViewSettings()
        s = s.copy(colours = s.colours.withWorking(WorkingStyle.PULSE, HexColour.parse("#94E2D5")))
        s = s.copy(working = WorkingStyle.DOT)
        assertEquals("#4998fe", s.colour(of = StatusMark.WORKING, dark = true).description, "the pulse's colour isn't the dot's")
        s = s.copy(colours = s.colours.withWorking(WorkingStyle.DOT, HexColour.parse("f80")))
        s = s.copy(working = WorkingStyle.PULSE)
        assertEquals("#94e2d5", s.colour(of = StatusMark.WORKING, dark = true).description)
        assertEquals("#94e2d5", s.colour(of = StatusMark.WORKING, dark = false).description)
        s = s.copy(working = WorkingStyle.DOT)
        assertEquals("#ff8800", s.colour(of = StatusMark.WORKING, dark = false).description)
        val back = Json.decodeFromString(ViewSettings.Serializer, Json.encodeToString(ViewSettings.Serializer, s))
        assertEquals(s, back)
        s = s.copy(colours = s.colours.withWorking(WorkingStyle.DOT, null))
        assertEquals("#4998fe", s.colour(of = StatusMark.WORKING, dark = true).description)
    }

    @Test
    fun coloursAreReadCarefully() {
        assertEquals("#abcdef", HexColour.parse(" #ABCDEF ")?.description)
        assertEquals("#aabbcc", HexColour.parse("#abc")?.description)
        assertNull(HexColour.parse("#abcd"))
        assertNull(HexColour.parse("yellow"))
        assertNull(HexColour.parse("#ggg"))
        assertNull(HexColour.parse(""))
        val rgb = HexColour.parse("#ff8000")!!.rgb
        assertEquals(1.0, rgb.red)
        assertEquals(0.0, rgb.blue)
        assertTrue(abs(rgb.green - 0.502) < 0.001)
        val s = readJson("""{"working":"wobble","colours":{"unread":"blue","read":"#0f0"}}""") { ViewSettings.fromJson(it) }
        assertEquals(WorkingStyle.PULSE, s.working)
        assertNull(s.colours.unread)
        assertEquals("#00ff00", s.colours.read?.description)
        assertEquals(12, MarkColours.palette.size)
        assertEquals(12, MarkColours.palette.toSet().size)
    }
}

class DeliveryContractTest {
    private fun json(text: String) = text.encodeToByteArray()

    private fun message(id: String, to: String = "api@laptop") =
        OutboxMessage(id = id, to = to, text = id, createdAt = DisplayClock.now, ifStatusChangedAt = null)

    @Test
    fun theControlPlanesAnswersBecomeOutcomes() {
        assertEquals(SendOutcome.Sent(), SendOutcome.from(200, json("""{"done":"queued","repeat":true}""")))
        val typing = """{"code":-32012,"message":"someone is typing in api","data":{"typed":"none","reason":"typing"}}"""
        assertEquals(SendOutcome.TryLater("someone is typing in api", inputLine = true), SendOutcome.from(409, json(typing)))
        val left = """{"code":-32012,"message":"the turn ended before Enter","data":{"typed":"left","reason":"screen_changed"}}"""
        assertEquals(SendOutcome.LeftGone("the turn ended before Enter", inBox = true), SendOutcome.from(409, json(left)))
        // Left in the box under a prompt: held all the same, the reason only the why.
        val prompt = """{"code":-32012,"message":"a prompt drew over api's input box","data":{"typed":"left","reason":"prompt"}}"""
        assertEquals(SendOutcome.LeftGone("a prompt drew over api's input box", inBox = true), SendOutcome.from(409, json(prompt)))
        // Nothing typed, behind a held one: it waits for that one.
        val earlier = """{"code":-32012,"message":"an earlier message is in api's input box","data":{"typed":"none","reason":"earlier_left"}}"""
        assertEquals(SendOutcome.TryLater(SendOutcome.EARLIER_LEFT), SendOutcome.from(409, json(earlier)))
        val gone = """{"error":"left_gone","message":"waited in api's input line too long, or was sent or cleared there"}"""
        assertEquals(SendOutcome.LeftGone("waited in api's input line too long, or was sent or cleared there"), SendOutcome.from(409, json(gone)))
        assertEquals(SendOutcome.OutcomeUnknown(), SendOutcome.from(409, json("""{"error":"outcome_unknown"}""")))
        assertEquals(SendOutcome.Refused("not allowed"), SendOutcome.from(403, json("not allowed")))
        // Typed in, then the line read something else: held like left_gone, so it can go again and settles.
        val mixed = """{"code":-32003,"message":"the text went into api's input line, but the line then read something else","data":{"reason":"typing"}}"""
        assertEquals(
            SendOutcome.LeftGone("the text went into api's input line, but the line then read something else", inBox = true),
            SendOutcome.from(403, json(mixed)),
        )
        // The node took it and didn't answer in time (sc-10512): the control plane records its outcome as unknown and
        // answers 504 with the node's error (400 before sc-10531), so the phone calls it unknown too, never refused.
        val timedOut = """{"code":-32603,"message":"link/session_act_serve didn't answer within 35s"}"""
        // The next try of the same ID has the control plane ask the node how it went (sc-10645).
        assertEquals(SendOutcome.OutcomeUnknown("Its machine didn't answer in time", askAgain = true), SendOutcome.from(504, json(timedOut)))
        assertEquals(SendOutcome.OutcomeUnknown("Its machine didn't answer in time", askAgain = true), SendOutcome.from(400, json(timedOut)))
        val dropped = """{"code":-32099,"message":"the link closed"}"""
        assertEquals(SendOutcome.OutcomeUnknown("The link to its machine dropped", askAgain = true), SendOutcome.from(400, json(dropped)))
        // A refusal that typed nothing is refused, whether it says so or its code does.
        val refused = """{"code":-32011,"message":"not allowed"}"""
        assertEquals(SendOutcome.Refused("not allowed"), SendOutcome.from(403, json(refused)))
        val none = """{"code":-32603,"message":"no such tab","data":{"typed":"none"}}"""
        assertEquals("no such tab", (SendOutcome.from(400, json(none)) as SendOutcome.Refused).why)
        assertEquals(SendOutcome.Refused("messageId is 8 to 64 letters"), SendOutcome.from(400, json("messageId is 8 to 64 letters")))
    }

    private fun held(id: String) = message(id).copy(state = OutboxMessage.State.Held(OutboxMessage.Held.LEFT_GONE), inBox = true)

    private fun session(left: List<String>? = null, resolved: Map<String, String>? = null) =
        Session(node = "laptop", sessionId = "s1", tab = "api", leftSays = left, resolvedSays = resolved)

    @Test
    fun aHeldMessageFollowsWhatTheFleetSaysOfTheBox() {
        val box = Outbox()
        listOf(held("m1"), held("m2"), held("m3"), message("m4")).forEach(box::enqueue)
        val api = session(left = listOf("m1", "m3"))
        assertEquals("api@laptop", api.address)
        assertEquals(emptyList(), box.follow(listOf(api)))
        assertEquals(true, box.messages.first { it.id == "m1" }.listed)
        // Entered in the terminal: sent, and it leaves. Cleared there: gone, offered again.
        assertEquals(listOf("m1"), box.follow(listOf(session(left = listOf("m3"), resolved = mapOf("m1" to "sent", "m2" to "gone")))))
        val m2 = box.messages.first { it.id == "m2" }
        assertFalse(m2.isHeldInBox)
        assertEquals(Outbox.GONE, m2.waiting)
        // Listed before and not now, with no word of how: gone.
        box.follow(listOf(session()))
        assertFalse(box.messages.first { it.id == "m3" }.isHeldInBox)
        // A queued one is left alone.
        assertEquals(OutboxMessage.State.Queued, box.messages.first { it.id == "m4" }.state)
    }

    @Test
    fun aFleetThatDoesntListHeldMessagesLeavesThemHeld() {
        val box = Outbox()
        box.enqueue(held("m1"))
        box.follow(listOf(session()))
        assertTrue(box.messages.single().isHeldInBox)
    }

    @Test
    fun sendAnywayIsOfferedOnlyWhereTheNodesLinkAgreedIt() {
        val fleet = readJson(
            """
            {"nodes": [{"name": "new", "link": {"name": "link", "version": 1, "capabilities": ["sealed-names", "send-left"]}},
                       {"name": "sealed", "link": {"name": "link", "version": 1, "capabilities": ["sealed-names"]}},
                       {"name": "old"},
                       {"name": "odd", "link": "send-left"}],
             "sessions": []}
            """,
            { Fleet.fromJson(it) },
        )
        assertEquals(listOf(true, false, false, false), fleet.nodes.map { it.sendsLeft })
        // Kept with the fleet on the phone, and read back the same.
        val kept = fleet.nodes.first()
        assertEquals(kept, readJson(kept.toJson().toString()) { Node.fromJson(it) })
    }

    @Test
    fun retryKeepsTheIDAndASayThatEnteredItFirstClearsIt() {
        val box = Outbox()
        box.enqueue(held("m1"))
        box.retry("m1")
        assertEquals(OutboxMessage.State.Queued, box.messages.single().state)
        assertEquals("m1", box.messages.single().id)
        box.enqueue(message("m2"))
        box.record("m1", SendOutcome.LeftGone("someone is typing in api", inBox = true))
        assertTrue(box.mustWithdraw("m1"))
        box.record("m2", SendOutcome.Sent(first = listOf("m1")))
        assertEquals(emptyList(), box.messages)
    }

    @Test
    fun aSayCarriesItsIDAndNoConditionOnTheSession() {
        val m = message("m1").copy(ifStatusChangedAt = "2026-11-30T06:00:00Z")
        val body = assertNotNull(APIRequest.say(m).body)
        val sent = readJson(body.decodeToString()) { it.asObject() }
        assertEquals("m1", sent["messageId"]?.asString())
        assertNull(sent["ifStatusChangedAt"])
    }

    @Test
    fun oneNotDeliveredYetIsTriedAgainUnderTheSameIDAndSaysWhy() {
        val box = Outbox()
        box.enqueue(message("m1"))
        box.sending("m1")
        box.record("m1", SendOutcome.TryLater("the turn ended before Enter", left = true))
        val m = box.next("api@laptop")
        assertEquals("m1", m?.id)
        assertEquals("the turn ended before Enter", m?.waiting)
        assertEquals(true, m?.left)
        // Its text is in the input line: deleting it takes that back out first.
        assertTrue(box.mustWithdraw("m1"))
        box.sending("m1")
        box.record("m1", SendOutcome.TryLater("someone is typing in api"))
        assertFalse(box.mustWithdraw("m1"))
    }

    @Test
    fun oneWhoseTextIsGoneStopsAndGoesAgainOnlyUnderANewID() {
        val box = Outbox()
        box.enqueue(message("m1"))
        box.enqueue(message("m2"))
        box.sending("m1")
        box.record("m1", SendOutcome.LeftGone("waited too long"))
        assertEquals(OutboxMessage.State.Held(OutboxMessage.Held.LEFT_GONE), box.messages.first().state)
        assertEquals("waited too long", box.messages.first().waiting)
        // Never sent again or thrown away by itself, and the one behind goes (sc-10512).
        assertEquals("m2", box.next("api@laptop")?.id)
        assertEquals(0, box.stoppedAhead("m2"))
        box.sendAnyway("m1", newID = "m1b")
        assertEquals("m1b", box.next("api@laptop")?.id)
    }

    @Test
    fun oneWhoseTextIsGoneLeavesOnceTheSessionMovesOn() {
        val t0 = Instant.parse("2026-12-06T01:00:00Z")
        val box = Outbox()
        box.enqueue(message("m1"))
        box.sending("m1")
        box.record("m1", SendOutcome.LeftGone("gone from the input line"), now = t0)
        assertEquals(t0, box.messages.single().heldAt)
        // Kept through a save.
        assertEquals(t0, OutboxMessage.fromJson(box.messages.single().toJson()).heldAt)
        // Not before the session has taken a turn since, nor for another session's.
        assertEquals(emptyList(), box.settled(mapOf("api@laptop" to t0 - 1.seconds, "web@laptop" to t0 + 5.seconds)))
        assertEquals(listOf("m1"), box.settled(mapOf("api@laptop" to t0 + 5.seconds)))
    }

    @Test
    fun aLaterMessageThatGoesThroughSettlesOneWhoseTextIsGone() {
        val box = Outbox()
        box.enqueue(message("m1"))
        box.enqueue(message("m2"))
        box.enqueue(message("w1", to = "web@laptop"))
        box.sending("m1")
        box.record("m1", SendOutcome.LeftGone("gone"))
        box.sending("w1")
        box.record("w1", SendOutcome.Sent())
        assertEquals(listOf("m1", "m2"), box.messages.map { it.id })
        box.sending("m2")
        box.record("m2", SendOutcome.Sent())
        assertTrue(box.messages.isEmpty())
    }

    @Test
    fun aMessageTheControlPlaneCanStillCheckGoesAgainUnderItsID() {
        // sc-10645: the link dropped mid-say, so the next try of the same ID has the control plane ask the node.
        val box = Outbox()
        box.enqueue(message("m1"))
        box.enqueue(message("m2"))
        box.sending("m1")
        box.record("m1", SendOutcome.OutcomeUnknown("The link to its machine dropped", askAgain = true))
        val m1 = box.messages.first()
        assertEquals(OutboxMessage.State.Queued, m1.state)
        assertEquals(SendOutcome.CHECKING, m1.waiting)
        assertTrue(m1.unanswered, "its words stay as they went")
        assertEquals("m1", box.next("api@laptop")?.id, "the same ID, never a new one, and the later ones wait for it")
        // Still can't tell (the node is offline): asked again later.
        box.sending("m1")
        box.record("m1", SendOutcome.OutcomeUnknown(askAgain = true))
        assertEquals("m1", box.next("api@laptop")?.id)
        // The node can't tell: the person decides, and the rest go.
        box.sending("m1")
        box.record("m1", SendOutcome.OutcomeUnknown())
        assertEquals(OutboxMessage.State.Held(OutboxMessage.Held.OUTCOME_UNKNOWN), box.messages.first().state)
        assertEquals("m2", box.next("api@laptop")?.id)
        // It went after all (the plane answers the first try's success, with repeat): it's sent.
        val again = Outbox()
        again.enqueue(message("m1"))
        again.sending("m1")
        again.record("m1", SendOutcome.OutcomeUnknown(askAgain = true))
        again.sending("m1")
        again.record("m1", SendOutcome.from(200, """{"done":"typed","repeat":true}""".encodeToByteArray()))
        assertTrue(again.messages.isEmpty())
    }

    @Test
    fun aStoppedMessageLetsTheRestGoUnlessItsHeldInTheBox() {
        // sc-10512: one refused, or whose outcome isn't known, stays for the person and the ones after it go.
        for (stop in listOf<SendOutcome>(SendOutcome.OutcomeUnknown("Its machine didn't answer in time"), SendOutcome.Refused("not allowed"))) {
            val box = Outbox()
            for (id in listOf("m1", "m2", "m3")) box.enqueue(message(id))
            box.enqueue(message("o1", to = "web@laptop"))
            box.sending("m1")
            box.record("m1", stop)
            assertEquals("m2", box.next("api@laptop")?.id, stop.description)
            assertEquals(listOf("api@laptop", "web@laptop"), box.ready)
            assertEquals(0, box.stoppedAhead("m3"))
            // While m2 is on its way, m3 waits for it.
            box.sending("m2")
            assertNull(box.next("api@laptop"))
        }
        // Why it isn't known, for the person.
        val box = Outbox()
        box.enqueue(message("m1"))
        box.sending("m1")
        box.record("m1", SendOutcome.OutcomeUnknown("Its machine didn't answer in time"))
        assertEquals("Its machine didn't answer in time", box.messages.single().waiting)
        assertTrue(box.mustWithdraw("m1"))
        // One held in the session's input box keeps the rest waiting: the node takes nothing past it.
        val inBox = Outbox()
        inBox.enqueue(held("m1"))
        inBox.enqueue(message("m2"))
        assertNull(inBox.next("api@laptop"))
        assertTrue(inBox.ready.isEmpty())
        assertEquals(1, inBox.stoppedAhead("m2"))
    }

    @Test
    fun aTryWithNoAnswerSaysSoWhileItWaits() {
        val box = Outbox()
        box.enqueue(message("m1"))
        box.sending("m1")
        box.record("m1", SendOutcome.NoAnswer)
        assertEquals(Outbox.NO_ANSWER, box.messages.single().waiting)
        box.sending("m1")
        box.record("m1", SendOutcome.TryLater(SendOutcome.OFFLINE))
        assertEquals(SendOutcome.OFFLINE, box.messages.single().waiting)
    }

    @Test
    fun anOutboxSavedWhileHeldForASessionThatMovedOnIsSimplySent() {
        val box = Outbox()
        box.enqueue(message("m1"))
        box.sending("m1")
        box.record("m1", SendOutcome.MovedOn)
        box.recover()
        assertEquals("m1", box.next("api@laptop")?.id)
    }

    @Test
    fun waitsGrowToAMinuteAndStayThere() {
        val backoff = SayBackoff()
        assertEquals(listOf(2, 5, 10, 30, 60, 60, 60).map { it.seconds }, (0 until 7).map { backoff.next() })
    }
}

class TurnEndsTest {
    @Test
    fun aTurnIsDoneWhenItEndsOnAnAnswer() {
        val items = listOf(
            item("100.0", USER, "build it", at = "2026-12-01T09:00:00Z"),
            item("110.0", TOOL, tool = "t1", at = "2026-12-01T09:00:05Z"),
            item("120.0", RESULT, tool = "t1", at = "2026-12-01T09:00:09Z"),
            item("130.0", ASSISTANT, "Built.", at = "2026-12-01T09:01:00Z"),
            item("135.0", NOTICE, "compacted", at = "2026-12-01T09:01:30Z"),
            item("140.0", USER, "and test it", at = "2026-12-01T09:30:00Z"),
            item("150.0", TOOL, tool = "t2", at = "2026-12-01T09:30:05Z"),
            // A message that came in while it worked: the turn before it wasn't done.
            item("160.0", PEER, "CI passed", at = "2026-12-01T09:30:20Z"),
            item("170.0", ASSISTANT, "Tests pass.", at = "2026-12-01T09:32:00Z"),
        )
        val ends = turnEnds(items)
        assertEquals(mapOf(ItemID.parse("140.0")!! to TurnEnd(ItemID.parse("130.0")!!, Instant.parse("2026-12-01T09:01:00Z"))), ends.before)
        assertEquals(TurnEnd(ItemID.parse("170.0")!!, Instant.parse("2026-12-01T09:32:00Z")), ends.last)
        assertNull(turnEnds(items.take(7)).last)
    }
}
