package ai.fleetlayer.mobile.core

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlin.time.Duration.Companion.milliseconds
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
        assertNull(Sayable.problem("x".repeat(8000)), "typed as written: nothing is put in front")
        assertEquals(SayProblem.TooLong, Sayable.problem("x".repeat(8001)))
        assertNull(Sayable.problem("x".repeat(7984)))
        assertEquals(SayProblem.TooLong, Sayable.problem(List(201) { "x" }.joinToString("\n")))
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
