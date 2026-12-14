import Foundation
import Testing

@testable import FleetlayerCore

private func decode<T: Decodable>(_ json: String) throws -> T {
    try JSONDecoder().decode(T.self, from: Data(json.utf8))
}

private func session(
    _ name: String, on node: String = "server", order: Int? = nil, status: Status = .idle, at: String? = nil,
    unread: Bool = false, muted: Bool = false, running: Bool = true
) -> Session {
    Session(
        node: node, sessionId: "id-\(name)", tab: name, order: order, status: status, statusChangedAt: at,
        running: running, mark: SessionMark(unread: unread, muted: muted))
}

private func item(_ id: String, _ kind: TimelineItem.Kind, _ text: String? = nil, tool: String? = nil, at: String? = nil, error: Bool? = nil)
    -> TimelineItem
{
    TimelineItem(
        id: ItemID(id)!, kind: kind, at: at, text: text,
        tool: tool.map { TimelineItem.Tool(id: $0, name: kind == .tool ? "Bash" : nil) }, error: error)
}

private func page(_ items: [TimelineItem], offset: UInt64, next: UInt64, epoch: String? = "e1") -> TimelinePage {
    TimelinePage(sessionId: "s", epoch: epoch, size: next, offset: offset, next: next, items: items)
}

@Suite struct Models {
    @Test func theFleetIsReadAsTheControlPlaneSendsIt() throws {
        let fleet: Fleet = try decode(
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
            """)
        let s = fleet.sessions[0]
        #expect(fleet.nodes[0].online == true)
        #expect(s.name == "planning" && s.address == "planning@server" && s.order == 3)
        #expect(s.status == .blocked && s.hasPrompt && s.mark.muted && s.summary == "Split the migration?")
        #expect(s.changedAt != nil)
        let other = fleet.sessions[1]
        #expect(other.status == .unknown && !other.hasPrompt && !other.running && other.address == "9f1e@server")
        #expect(other.mark == SessionMark())
    }

    @Test func timesWithAndWithoutFractions() {
        #expect(parseTime("2026-11-29T01:02:03Z") != nil)
        #expect(parseTime("2026-11-29T01:02:03.123456Z") != nil)
        #expect(parseTime("yesterday") == nil && parseTime(nil) == nil)
    }

    @Test func itemIDsSortByOffsetThenPlace() throws {
        #expect(ItemID("90.2")! < ItemID("100.0")!)
        #expect(ItemID("100.1")! < ItemID("100.10")!)
        #expect(ItemID("x.1") == nil && ItemID("1") == nil && ItemID("1.-1") == nil)
        let page: TimelinePage = try decode(
            """
            {"sessionId": "s", "epoch": "ab", "size": 900, "offset": 0, "next": 900, "items": [
              {"id": "0.0", "kind": "user", "text": "fix it", "images": 1},
              {"id": "40.1", "kind": "tool", "tool": {"id": "t1", "name": "Bash", "summary": "ls"}},
              {"id": "80.0", "kind": "something new"}]}
            """)
        #expect(page.items.map(\.kind) == [.user, .tool, .other])
        #expect(page.items[1].tool?.summary == "ls" && page.items[0].images == 1)
    }
}

@Suite struct WhatAMessageSays {
    @Test func aSessionSaysWhatCanBeDoneWithIt() throws {
        func session(_ meta: String) throws -> Session {
            try JSONDecoder().decode(Session.self, from: Data(#"{"node":"n","sessionId":"s","meta":{\#(meta)}}"#.utf8))
        }
        // A node that doesn't say: everything as the app always behaved, and its version decides about pictures.
        let old = try session(#""status":"idle""#)
        // Why it needs a restart (sc-10469): none when the node doesn't say, or says something of the wrong shape.
        #expect(try old.restartNeeded.isEmpty && session(#""restartNeeded":"yes""#).restartNeeded.isEmpty)
        // A node's rolling restart: in words, and none when it's of the wrong shape (the fleet still reads).
        let node = { (json: String) throws in try JSONDecoder().decode(Node.self, from: Data(json.utf8)) }
        let rolling = try node(#"{"name":"n","restarting":{"of":3,"done":1,"current":"s1","skipped":["s2"],"ended":false}}"#)
        let name = { (id: String) in id == "s1" ? "api" : nil }
        #expect(rolling.restarting?.words(name: name) == "Restarting 1 of 3: api, 1 passed over")
        #expect(NodeRestart(of: 2, done: 1, failed: "s9", ended: true).words(name: name) == "Restarted 1 of 2, stopped at a session")
        #expect(try node(#"{"name":"n","restarting":{"of":"3"}}"#).restarting == nil)
        // Stopping it (sc-10491): only whoever started it, while it runs; then it says it was stopped.
        let mine = try node(#"{"name":"n","restarting":{"of":3,"done":1,"current":"s1","skipped":[],"ended":false,"yours":true}}"#).restarting!
        #expect(mine.canStop)
        var theirs = mine
        theirs.yours = false
        #expect(!theirs.canStop)
        var stopping = mine
        stopping.stopped = true
        #expect(!stopping.canStop)
        #expect(stopping.words(name: name) == "Stopping after this one: 1 of 3: api")
        #expect(NodeRestart(of: 3, done: 2, ended: true, stopped: true).words(name: name) == "Stopped after 2 of 3")
        let stop = APIRequest.stopNodeRestart("box")
        #expect(stop.method == "DELETE" && stop.path == "v1/nodes/restart" && stop.query == [URLQueryItem(name: "node", value: "box")])
        #expect(try session(#""restartNeeded":["Claude Code 2.1.338 is installed, and it runs 2.1.337"]"#).restartNeeded.count == 1)
        #expect(old.takesMessages && old.canBeStopped && old.queueCanBeEdited && old.promptsCanBeAnswered && old.listsSubagents)
        #expect(old.takesPictures == nil)
        // One that says everything.
        let full = try session(
            #""capabilities":{"say":{"whileWorking":"queue","multiline":true,"pictures":{"max":4}},"queue":{"edit":true,"sendNow":true},"interrupt":true,"prompts":{"kinds":["question"],"answer":{"other":true}},"subagents":true,"transcript":true}"#)
        #expect(full.takesMessages && full.takesPictures == true && full.queueCanBeSentNow && full.promptsCanBeAnswered && full.hasTranscript)
        #expect(full.capabilities?.say?.whileWorking == .queue)
        #expect(old.queuesWhileWorking && full.queuesWhileWorking)
        #expect(try !session(#""capabilities":{"say":{"whileWorking":"steer"}}"#).queuesWhileWorking)
        // How many pictures and how big: what it says, and the app's own limits where it doesn't.
        #expect(old.mostPictures == 4 && old.pictureBytes == 2 << 20)
        let two = try session(#""capabilities":{"say":{"pictures":{"max":2,"maxBytes":1000000,"totalBytes":3000000}}}"#)
        #expect(two.mostPictures == 2 && two.pictureBytes == 1_000_000)
        #expect(try session(#""capabilities":{"say":{"pictures":{"max":0}}}"#).mostPictures == 1)
        // One that can only be read and stopped: what's missing isn't offered.
        let read = try session(#""capabilities":{"interrupt":true,"prompts":{"kinds":["question"]},"transcript":true}"#)
        #expect(!read.takesMessages && read.takesPictures == false && !read.queueCanBeEdited && !read.promptsCanBeAnswered && !read.listsSubagents)

        // OpenCode: its permission prompts are answered from here, its questions only in its terminal.
        func answering(_ answer: String) throws -> Session {
            try JSONDecoder().decode(Session.self, from: Data(#"{"node": "n", "sessionId": "s", "meta": {"capabilities": {"prompts": {"kinds": ["question", "permission"], \#(answer)}}}}"#.utf8))
        }
        func prompt(_ kind: String) throws -> BlockedPrompt {
            try JSONDecoder().decode(BlockedPrompt.self, from: Data(#"{"id": "p", "kind": "\#(kind)", "options": []}"#.utf8))
        }
        let opencode = try answering(#""answer": {"only": ["permission"]}"#)
        #expect(try opencode.canAnswer(prompt("permission")) && !(try opencode.canAnswer(prompt("question"))))
        // Empty or missing: every kind, as before; no answer at all: none.
        #expect(try answering(#""answer": {"only": []}"#).canAnswer(prompt("question")))
        #expect(try answering(#""answer": {}"#).canAnswer(prompt("plan")))
        #expect(!(try answering(#""shown": true"#).canAnswer(prompt("permission"))))
        #expect(read.canBeStopped && read.hasTranscript)
        // Its machine has no plugin for its harness: the node's words, as they are (sc-12591).
        #expect(read.missingPlugin == nil)
        #expect(try session(#""capabilities":{"interrupt":true,"missingPlugin":"Codex sessions run here, but"}"#).missingPlugin == "Codex sessions run here, but")
        // Nothing at all, and a word this version doesn't know.
        #expect(try !session(#""capabilities":{}"#).canBeStopped)
        #expect(try session(#""capabilities":{"say":{"whileWorking":"later"}}"#).capabilities?.say?.whileWorking == .wait)
    }

    @Test func aPermissionPromptSaysWhatItWouldRun() throws {
        let json = """
            {"id":"p1","kind":"permission","tool":{"name":"Bash","input":{"command":"cd docs && make\\nls","description":"Build the docs"}},
             "options":[{"n":1,"label":"Yes"},{"n":2,"label":"No"}]}
            """
        let prompt = try JSONDecoder().decode(BlockedPrompt.self, from: Data(json.utf8))
        #expect(prompt.tool?.title == "Bash command")
        #expect(prompt.tool?.description == "Build the docs")
        #expect(prompt.tool?.detail == "cd docs && make\nls")
        #expect(prompt.options.map(\.label) == ["Yes", "No"])
        // A file's call is named by its file; an input too long to send comes as its start; none at all still reads.
        let edit = try JSONDecoder().decode(BlockedPrompt.Tool.self, from: Data(#"{"name":"Edit","input":{"file_path":"/home/sam/notes.md"}}"#.utf8))
        #expect(edit.title == "Edit notes.md")
        let long = try JSONDecoder().decode(BlockedPrompt.Tool.self, from: Data(#"{"name":"Bash","input":{"truncated":true,"preview":"{\"command\":\"echo"}}"#.utf8))
        #expect(long.detail == #"{"command":"echo"#)
        #expect(try JSONDecoder().decode(BlockedPrompt.Tool.self, from: Data(#"{"name":"WebFetch"}"#.utf8)).title == "WebFetch")
    }

    @Test func theLineANodeTypesForPicturesIsLeftOut() {
        #expect(spoken("Testing sending a picture\nPicture (kept for 30 days):[Image #12]") == "Testing sending a picture")
        #expect(spoken("Two\nPictures (kept for 30 days):[Image #3] [Image #4]") == "Two")
        // Pictures alone, and a message that only talks about pictures.
        #expect(spoken("Picture (kept for 30 days):[Image #1]") == "")
        #expect(spoken("Picture (kept for 30 days): where?") == "Picture (kept for 30 days): where?")
        // What a node types now, without the days.
        #expect(spoken("Look at this\nPicture:[Image #12]") == "Look at this")
        #expect(spoken("Two\nPictures:[Image #3] [Image #4]") == "Two")
        #expect(spoken("Picture:[Image #1]") == "")
        #expect(spoken("Here is the\nPicture:") == "Here is the\nPicture:")
        #expect(spoken("From the phone: hello") == "hello")
    }
}

@Suite struct ClaudeUsage {
    private func readings(_ json: String) -> [UsageReading] {
        try! JSONDecoder().decode(ReadingsAnswer.self, from: Data(json.utf8)).readings
    }

    @Test func eachFigureComesFromTheNewestReadingThatHasIt() {
        let now = parseTime("2026-12-01T00:00:00Z")!
        let accounts = claudeUsage(
            from: readings(
                #"""
                {"readings":[
                 {"kind":"claude.usage","key":"b","node":"n1","at":"2026-11-30T10:00:00Z","data":{"sevenDay":{"pct":10,"resetsAt":"2026-12-06T12:00:00Z"}}},
                 {"kind":"claude.usage","key":"a","node":"n1","at":"2026-11-30T10:00:00.5Z","data":{"fiveHour":{"pct":40,"resetsAt":"2026-12-01T03:00:00Z"},"sevenDay":{"pct":20,"resetsAt":"2026-12-06T12:00:00.000Z"},"models":{"Fable":{"pct":5,"resetsAt":"2026-12-06T11:59:59.941794+00:00"}}}},
                 {"kind":"claude.usage","key":"a","node":"n2","at":"2026-11-30T11:00:00Z","data":{"sevenDay":{"pct":24,"resetsAt":"2026-12-06T12:00:00Z"},"models":{"Fable":{"pct":8,"resetsAt":"2026-12-06T11:59:59.941794+00:00"}}}},
                 {"kind":"claude.usage","key":"a","node":"n3","at":"2026-11-30T09:00:00Z","data":{"sevenDay":{"pct":1}}},
                 {"kind":"claude.signin_age","key":"a","node":"hub","at":"2026-11-30T09:00:00Z","data":{"email":"sam@example.com","number":2,"tier":"max"}},
                 {"kind":"claude.signin_age","key":"b","node":"hub","at":"2026-11-30T09:00:00Z","data":{"email":"alex@example.com","number":1}},
                 {"kind":"claude.signin_age","key":"c","node":"hub","at":"2026-11-30T09:00:00Z","data":{"email":"unused@example.com","number":3}}
                ]}
                """#), now: now)
        #expect(accounts.map(\.email) == ["alex@example.com", "sam@example.com"])
        let sam = accounts[1]
        #expect(sam.sevenDay?.percent == 24)
        #expect(sam.fiveHour?.percent == 40)
        #expect(sam.models.map(\.name) == ["Fable"])
        #expect(sam.models[0].window.percent == 8)
        #expect(sam.models[0].window.resets != nil)
        #expect(sam.at == parseTime("2026-11-30T11:00:00Z"))
    }

    @Test func anAllowanceWhoseResetHasPassedHasStartedAgain() {
        let now = parseTime("2026-12-01T04:00:00Z")!
        let accounts = claudeUsage(
            from: readings(#"{"readings":[{"kind":"claude.usage","key":"a","at":"2026-11-30T23:00:00Z","data":{"fiveHour":{"pct":90,"resetsAt":"2026-12-01T03:00:00Z"},"sevenDay":{"pct":140,"resetsAt":"2026-12-06T12:00:00Z"}}}]}"#),
            now: now)
        #expect(accounts[0].fiveHour == UsageWindow(percent: 0))
        #expect(accounts[0].sevenDay?.percent == 100)
    }
}

@Suite struct IconRules {
    @Test func theFirstRuleThatMatchesGivesTheIcon() {
        let rules = [
            IconRule(id: "a", match: .startsWith, text: "ds ", icon: IconChoice(image: "logo.png")),
            IconRule(id: "b", match: .contains, text: "Review", icon: IconChoice(icon: SessionIcon(icon: "eye"))),
        ]
        #expect(iconRule(for: "DS review", in: rules)?.id == "a")
        #expect(iconRule(for: "pr review", in: rules)?.id == "b")
        // Starts with, not holds; and a rule with no text matches nothing.
        #expect(iconRule(for: "docs ds ", in: rules) == nil)
        #expect(iconRule(for: "x", in: [IconRule(id: "c", match: .contains, text: "", icon: IconChoice())]) == nil)
    }

    @Test func settingsFromBeforeIconsStillLoad() throws {
        let old = try JSONDecoder().decode(ViewSettings.self, from: Data(#"{"grouping":"machine"}"#.utf8))
        #expect(old.showIcons && old.iconRules.isEmpty && old.pictures.isEmpty)
        var new = ViewSettings()
        new.iconRules = [IconRule(id: "a", match: .contains, text: "x", icon: IconChoice(image: "p.png"))]
        new.showIcons = false
        #expect(try JSONDecoder().decode(ViewSettings.self, from: JSONEncoder().encode(new)) == new)
    }
}

@Suite struct SearchingSessions {
    private func session(_ tab: String) -> Session {
        Session(node: "server", sessionId: tab, tab: tab)
    }

    @Test func keepsTheSessionsWhoseNameHoldsWhatWasTyped() {
        let sections = [
            SessionSection(title: "server", sessions: [session("Fleetlayer mobile"), session("docs")]),
            SessionSection(title: "studio", sessions: [session("billing")]),
        ]
        let found = searched(sections, for: " MOB ")
        #expect(found.map(\.title) == ["server"])
        #expect(found.first?.sessions.map(\.name) == ["Fleetlayer mobile"])
        #expect(searched(sections, for: "  ") == sections)
        #expect(searched(sections, for: "zzz").isEmpty)
    }
}

@Suite struct SessionLists {
    let nodes = [
        Node(name: "server", machine: "server"), Node(name: "server-triage", machine: "server"),
        Node(name: "laptop", machine: nil),
    ]
    var sessions: [Session] {
        [
            session("deploy", order: 1, at: "2026-11-29T10:00:00Z"),
            session("api", order: 0, at: "2026-11-29T12:00:00Z"),
            session("Triage", on: "server-triage", order: 0, at: "2026-11-29T11:00:00Z"),
            session("planning", on: "laptop", at: "2026-11-29T09:00:00Z"),
            session("ci 10", on: "laptop", at: nil), session("ci 9", on: "laptop", at: nil),
        ]
    }

    private func names(_ sections: [SessionSection]) -> [String] {
        sections.map { "\($0.title ?? "-"): \($0.sessions.map(\.name).joined(separator: ", "))" }
    }

    @Test func groupedByMachineInTheManagersOrder() {
        #expect(
            names(arrange(sessions, nodes: nodes, grouping: .machine, order: .manager)) == [
                "laptop: ci 9, ci 10, planning", "server: api, deploy, Triage",
            ])
    }

    @Test func groupedByNode() {
        #expect(
            names(arrange(sessions, nodes: nodes, grouping: .node, order: .alphabetical)) == [
                "laptop: ci 9, ci 10, planning", "server: api, deploy", "server-triage: Triage",
            ])
    }

    /// A session shared with the person on a node they can't see: its node is listed by name only (`shared`), or not at
    /// all. Grouped by machine or node it comes last, under "Shared with you", never dropped or taken for a machine.
    @Test func aSharedSessionOnANodeTheyCantSee() throws {
        let fleet = try JSONDecoder().decode(
            Fleet.self,
            from: Data(
                #"{"nodes":[{"name":"server","machine":"server"},{"name":"dana-mac","shared":true}],"sessions":[{"node":"server","sessionId":"a","meta":{"tab":"api"}},{"node":"dana-mac","sessionId":"b","meta":{"tab":"review"},"sharedBy":"dana"}]}"#
                    .utf8))
        #expect(fleet.nodes.map(\.shared) == [nil, true])
        for grouping in [Grouping.machine, .node] {
            #expect(
                names(arrange(fleet.sessions, nodes: fleet.nodes, grouping: grouping, order: .alphabetical)) == [
                    "server: api", "Shared with you: review",
                ])
        }
        // Not listed at all (a control plane before the node entry): the same.
        let unlisted = sessions + [session("pairing", on: "lee-box")]
        #expect(
            names(arrange(unlisted, nodes: nodes, grouping: .machine, order: .manager)) == [
                "laptop: ci 9, ci 10, planning", "server: api, deploy, Triage", "Shared with you: pairing",
            ])
        #expect(arrange(fleet.sessions, nodes: fleet.nodes, grouping: .none, order: .alphabetical).first?.sessions.count == 2)
    }

    @Test func oneListMostRecentFirstOrByName() {
        #expect(
            names(arrange(sessions, nodes: nodes, grouping: .none, order: .recent)) == [
                "-: api, Triage, deploy, planning, ci 9, ci 10"
            ])
        #expect(
            names(arrange(sessions, nodes: nodes, grouping: .none, order: .alphabetical)) == [
                "-: api, ci 9, ci 10, deploy, planning, Triage"
            ])
        #expect(arrange([], nodes: nodes, grouping: .none, order: .recent).isEmpty)
    }

    @Test func aSessionsMark() {
        let now = parseTime("2026-11-29T12:00:30Z")!
        let just = "2026-11-29T12:00:00Z"
        let old = "2026-11-29T11:00:00Z"
        #expect(statusMark(session("a", status: .blocked, muted: true), now: now) == .needsYou)
        #expect(statusMark(session("a", status: .working, muted: true), now: now) == .working)
        #expect(statusMark(session("a", status: .done, at: just, unread: true, muted: true), now: now) == .mutedIdle)
        #expect(statusMark(session("a", status: .done, at: just, unread: true), now: now) == .justFinished)
        #expect(statusMark(session("a", status: .done, at: just, unread: true), now: now, justFinished: nil) == .unread)
        #expect(statusMark(session("a", status: .done, at: old, unread: true), now: now) == .unread)
        #expect(statusMark(session("a", status: .idle, at: just), now: now) == .read)
        #expect(statusMark(session("a", status: .working, running: false), now: now) == .stopped)
    }
}

@Suite struct Timelines {
    @Test func pagesJoinForwardAndBackwardAndNothingNewChangesNothing() {
        var t = Timeline()
        #expect(t.apply(page([item("200.0", .user, "hi"), item("260.0", .assistant, "hello")], offset: 200, next: 300), for: .newest) == .appended(2))
        #expect(t.next == 300 && t.oldest == 200 && t.hasOlder)
        // Nothing new: the same items, and `next` still moves past records that gave none.
        #expect(t.apply(page([], offset: 300, next: 340), for: .after(300)) == .unchanged)
        #expect(t.next == 340)
        #expect(t.apply(page([item("340.0", .tool, tool: "t1")], offset: 340, next: 400), for: .after(340)) == .appended(1))
        // An answer to an older request is left out.
        #expect(t.apply(page([item("300.0", .notice, "x")], offset: 300, next: 340), for: .after(300)) == .stale)
        #expect(t.apply(page([item("0.0", .user, "first")], offset: 0, next: 200), for: .before(200)) == .prepended(1))
        #expect(!t.hasOlder && t.items.map(\.id.description) == ["0.0", "200.0", "260.0", "340.0"])
        // Opening the session again: the newest page overlaps what's held.
        #expect(t.apply(page([item("340.0", .tool, tool: "t1"), item("400.0", .result, tool: "t1")], offset: 340, next: 460), for: .newest) == .appended(1))
        #expect(t.items.count == 5 && t.next == 460 && t.oldest == 0)
    }

    @Test func aGapOrANewEpochDropsWhatWasHeld() {
        var t = Timeline()
        _ = t.apply(page([item("0.0", .user, "a")], offset: 0, next: 100), for: .newest)
        // Long away: the newest page starts well after what's held.
        #expect(t.apply(page([item("5000.0", .user, "b")], offset: 5000, next: 5100), for: .newest) == .reset)
        #expect(t.items.map(\.id.description) == ["5000.0"] && t.oldest == 5000 && t.hasOlder)
        // The transcript was replaced: nothing held means the same records any more.
        #expect(t.apply(page([item("40.0", .user, "c")], offset: 40, next: 90, epoch: "e2"), for: .after(5100)) == .reset)
        #expect(t.items.isEmpty && t.next == nil)
        #expect(t.apply(page([item("0.0", .user, "c")], offset: 0, next: 90, epoch: "e2"), for: .newest) == .appended(1))
        #expect(t.epoch == "e2")
    }

    let turn: [TimelineItem] = [
        item("0.0", .user, "fix the export"),
        item("10.0", .assistant, "Reproducing it first."),
        item("20.0", .thought, "hmm", at: "2026-11-29T10:00:00Z"),
        item("20.1", .tool, tool: "t1", at: "2026-11-29T10:00:00Z"),
        item("30.0", .result, "ok", tool: "t1", at: "2026-11-29T10:00:40Z"),
        item("40.0", .tool, tool: "t2", at: "2026-11-29T10:00:41Z"),
        item("50.0", .result, "boom", tool: "t2", at: "2026-11-29T10:00:48Z", error: true),
        item("60.0", .assistant, "Fixed."),
        item("70.0", .notice, "Interrupted"),
        item("80.0", .peer, "rebase first"),
        item("90.0", .result, "late", tool: "t0"),
        item("95.0", .assistant, "Rebasing."),
    ]

    private func shape(_ rows: [TimelineRow]) -> [String] {
        rows.map { row in
            switch row {
            case .item(let i, let final): return "\(i.kind.rawValue)\(final ? "*" : "")"
            case .fold(let f): return "fold \(f.toolCalls) \(f.seconds.map(String.init) ?? "-")s \(f.first)-\(f.last)"
            case .tool(let t): return "tool \(t.call.tool?.id ?? "?") \(t.result == nil ? "running" : t.failed ? "failed" : "ok") \(t.seconds.map(String.init) ?? "-")s"
            }
        }
    }

    @Test func eachRunOfToolCallsFoldsToOneLine() {
        #expect(
            shape(rows(turn, .folded)) == [
                "user", "assistant", "fold 2 48s 20.0-50.0", "assistant*", "notice", "peer", "assistant*",
            ])
    }

    @Test func everythingJoinsEachCallWithItsResult() {
        #expect(
            shape(rows(turn, .calls)) == [
                "user", "assistant", "thought", "tool t1 ok 40s", "tool t2 failed 7s", "assistant*", "notice", "peer",
                "result", "assistant*",
            ])
        let running = [item("0.0", .tool, tool: "t9")]
        #expect(shape(rows(running, .calls)) == ["tool t9 running -s"])
        #expect(rows(running, .folded).count == 1)
    }
}

@Suite struct Outboxes {
    private func message(_ id: String, to: String = "api@server", _ text: String = "hi") -> OutboxMessage {
        OutboxMessage(id: id, to: to, text: text, createdAt: Date(timeIntervalSince1970: 0), ifStatusChangedAt: "2026-11-29T10:00:00Z")
    }

    @Test func messagesToOneSessionGoInOrder() {
        var box = Outbox()
        box.enqueue(message("m1"))
        box.enqueue(message("m2"))
        box.enqueue(message("m3", to: "ci@laptop"))
        #expect(box.ready == ["api@server", "ci@laptop"])
        #expect(box.next(for: "api@server")?.id == "m1")
        box.sending("m1")
        #expect(box.next(for: "api@server") == nil && box.ready == ["ci@laptop"])
        box.record("m1", .tryLater("someone is typing in it"))
        #expect(box.messages.first?.waiting == "someone is typing in it")
        #expect(box.next(for: "api@server")?.id == "m1")
        box.sending("m1")
        box.record("m1", .sent)
        #expect(box.next(for: "api@server")?.id == "m2" && box.pending(for: "api@server").count == 1)
    }

    @Test func aStaleOrUnknownMessageWaitsForThePerson() {
        var box = Outbox()
        box.enqueue(message("m1"))
        box.enqueue(message("m2"))
        box.record("m1", .movedOn)
        #expect(box.next(for: "api@server") == nil, "the one behind it waits too")
        box.sendAnyway("m1", newID: "m1b")
        #expect(box.next(for: "api@server")?.id == "m1" && box.next(for: "api@server")?.ifStatusChangedAt == nil)
        box.sending("m1")
        box.recover()
        #expect(box.next(for: "api@server")?.id == "m1", "closed mid-send: the same ID goes again")
        box.edit("m1", text: "other words")
        #expect(box.messages[0].text == "hi", "it may already be held under this ID")
        box.sending("m1")
        box.record("m1", .noAnswer)
        #expect(box.messages[0].state == .queued && box.messages[0].unanswered)
        box.sending("m1")
        box.record("m1", .outcomeUnknown)
        #expect(box.messages[0].state == .held(.outcomeUnknown))
        box.sendAnyway("m1", newID: "m1b")
        #expect(box.next(for: "api@server")?.id == "m1b", "never the ID that may have been typed")
        box.record("m1b", .refused("not allowed"))
        #expect(box.messages[0].state == .failed("not allowed"))
        box.discard("m1b")
        box.edit("m2", text: "changed")
        #expect(box.next(for: "api@server")?.text == "changed")
    }

    @Test func theControlPlanesAnswers() {
        let json = { (s: String) in Data(s.utf8) }
        #expect(SendOutcome(status: 200, body: json(#"{"done":"typed"}"#)) == .sent)
        #expect(SendOutcome(status: 409, body: json(#"{"error":"moved_on","statusChangedAt":null}"#)) == .movedOn)
        #expect(SendOutcome(status: 409, body: json(#"{"error":"outcome_unknown"}"#)) == .outcomeUnknown)
        #expect(SendOutcome(status: 409, body: json(#"{"code":-32012,"message":"working"}"#)) == .tryLater("working"))
        #expect(SendOutcome(status: 503, body: json("node laptop is offline")) == .tryLater("its machine is offline"))
        #expect(SendOutcome(status: 429, body: json("")) == .tryLater(nil))
        #expect(SendOutcome(status: 500, body: json("")) == .noAnswer)
        #expect(SendOutcome(status: 504, body: json("")) == .noAnswer)
        #expect(SendOutcome(status: 403, body: json(#"{"code":-32011,"message":"sam may not attach"}"#)) == .refused("sam may not attach"))
    }

    @Test func theOutboxSurvivesBeingSaved() throws {
        var box = Outbox()
        box.enqueue(message("m1"))
        box.record("m1", .movedOn)
        let saved = try JSONEncoder().encode(box)
        #expect(try JSONDecoder().decode(Outbox.self, from: saved) == box)
    }
}

@Suite struct Saved {
    @Test func settingsFromAnOlderOrNewerVersionStillLoad() throws {
        #expect(try decode("{}") as ViewSettings == ViewSettings())
        let s: ViewSettings = try decode(#"{"grouping":"by colour","order":"recent","justFinished":null,"modes":{"45be@server":"everything"}}"#)
        #expect(s.grouping == .machine && s.order == .recent && s.justFinished == nil)
        #expect(try JSONDecoder().decode(ViewSettings.self, from: JSONEncoder().encode(s)) == s)
    }

    @Test func aTimelineSurvivesBeingSaved() throws {
        var t = Timeline()
        _ = t.apply(page([item("200.0", .user, "hi"), item("260.0", .tool, tool: "t1")], offset: 200, next: 300), for: .newest)
        let back = try JSONDecoder().decode(Timeline.self, from: JSONEncoder().encode(t))
        #expect(back == t && back.next == 300 && back.oldest == 200)
    }

    @Test func waitsDoubleToHalfAMinute() {
        var b = Backoff()
        #expect((0..<7).map { _ in b.next(jitter: 0) } == [1, 2, 4, 8, 16, 30, 30])
        #expect(b.next(jitter: 1) == 22.5)
        b.succeeded()
        #expect(b.next(jitter: 0.5) == 0.875)
        #expect(OutboxMessage.newID().count == 36 && OutboxMessage.newID() != OutboxMessage.newID())
    }
}

@Suite struct Folds {
    @Test func aFoldSaysWhatRanAsClaudeCodeDoes() {
        let id = ItemID(offset: 0, index: 0)
        func fold(_ calls: Int, _ shells: Int) -> String {
            Fold(first: id, last: id, toolCalls: calls, shellCommands: shells, seconds: nil).summary
        }
        #expect(fold(1, 1) == "Ran 1 shell command")
        #expect(fold(4, 1) == "Ran 1 shell command and 3 tool calls")
        #expect(fold(3, 2) == "Ran 2 shell commands and 1 tool call")
        #expect(fold(2, 0) == "Ran 2 tool calls")
        #expect(runsShell("Bash") && runsShell("exec_command") && !runsShell("Read") && !runsShell(nil))
    }
}

@Suite struct Paths {
    @Test func theSessionsOwnHomeIsShownAsATilde() {
        #expect(homeAsTilde("/Users/sam/code/app", user: "sam") == "~/code/app")
        #expect(homeAsTilde("cd /home/sam && ls /home/sam/x /Users/sam", user: "sam") == "cd ~ && ls ~/x ~")
        #expect(homeAsTilde("/Users/samantha/x /home/sam.bak /mnt/Users/sam/x", user: "sam") == "/Users/samantha/x /home/sam.bak /mnt/Users/sam/x")
        #expect(homeAsTilde("/Users/alex/x", user: "sam") == "/Users/alex/x", "another account's home stays")
        #expect(homeAsTilde("/Users/sam/x", user: nil) == "/Users/sam/x" && homeAsTilde("/Users/sam/x", user: "") == "/Users/sam/x")
    }
}

@Suite struct Conversations {
    private func item(_ offset: UInt64, _ kind: TimelineItem.Kind, _ text: String? = nil, tool: TimelineItem.Tool? = nil) -> TimelineItem {
        TimelineItem(id: ItemID(offset: offset, index: 0), kind: kind, text: text, tool: tool)
    }

    @Test func aSentMessagePairsWithTheSessionsCopyOfIt() {
        let items = [
            item(10, .user, "hello"), item(20, .assistant, "hi"), item(30, .user, "From the phone: hello"),
            item(40, .user, "hello"), item(50, .user, "two\n  lines"),
        ]
        let now = Date(timeIntervalSince1970: 0)
        let sent = [
            SentMessage(id: "a", to: "t@n", text: "hello", after: ItemID(offset: 20, index: 0), at: now),
            SentMessage(id: "b", to: "t@n", text: "hello", after: ItemID(offset: 20, index: 0), at: now.addingTimeInterval(1)),
            SentMessage(id: "c", to: "t@n", text: "two lines", after: nil, at: now.addingTimeInterval(2)),
            SentMessage(id: "d", to: "t@n", text: "not there yet", after: nil, at: now.addingTimeInterval(3)),
        ]
        let pairs = pair(sent, with: items)
        #expect(pairs[ItemID(offset: 10, index: 0)] == nil, "said before it was written: someone else's")
        #expect(pairs[ItemID(offset: 30, index: 0)] == "a" && pairs[ItemID(offset: 40, index: 0)] == "b")
        #expect(pairs[ItemID(offset: 50, index: 0)] == "c" && pairs.count == 3)
        #expect(spoken("From the phone: hi") == "hi" && spoken("From the moon: hi") == "From the moon: hi")
    }

    @Test func aCodexApprovalReadsAsWhatItWouldDo() throws {
        func prompt(_ tool: String) throws -> BlockedPrompt {
            let json = #"{"id": "codex-3", "kind": "permission", "optionsFrom": "hook", "tool": \#(tool), "options": [{"n": 1, "label": "Yes"}, {"n": 2, "label": "No"}]}"#
            return try JSONDecoder().decode(BlockedPrompt.self, from: Data(json.utf8))
        }
        let shell = try prompt(#"{"name": "shell", "input": {"command": "make release", "description": "Build it", "cwd": "/home/sam/app"}}"#)
        #expect(shell.tool?.title == "Shell command" && shell.tool?.detail == "make release" && shell.options.count == 2)
        let patch = try prompt(#"{"name": "apply_patch", "input": {"description": "Fix the retry", "path": "/home/sam/app/src/retry.rs"}}"#)
        #expect(patch.tool?.title == "Change retry.rs" && patch.tool?.description == "Fix the retry")
    }

    @Test func aSessionPausedForUsageSaysSoAndUntilWhen() throws {
        let json = #"{"node": "server", "sessionId": "s1", "meta": {"tab": "worker-2", "status": "idle"}, "usageTier": 1, "pausedForUsage": {"since": "2026-12-01T06:00:00Z", "until": "2026-12-03T12:00:00Z", "why": "30% of the week is left"}}"#
        let paused = try JSONDecoder().decode(Session.self, from: Data(json.utf8))
        #expect(paused.usageTier == 1 && paused.pausedForUsage?.resumes == parseTime("2026-12-03T12:00:00Z"))
        // No end in sight, and no pause at all (every session before tiers).
        let open = try JSONDecoder().decode(Session.self, from: Data(#"{"node": "server", "sessionId": "s2", "pausedForUsage": {"since": "2026-12-01T06:00:00Z", "until": null, "why": "x"}}"#.utf8))
        #expect(open.pausedForUsage != nil && open.pausedForUsage?.resumes == nil)
        let plain = try JSONDecoder().decode(Session.self, from: Data(#"{"node": "server", "sessionId": "s3"}"#.utf8))
        #expect(plain.pausedForUsage == nil && plain.usageTier == nil)
    }

    @Test func aUsageTrendSaysWhatsLeftAndWhenItRunsDry() throws {
        // The reference answer in docs/usage.md, with times filled in.
        let json = #"""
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
        """#
        let trend = try JSONDecoder().decode(UsageTrend.self, from: Data(json.utf8))
        // Claude's pool first; a pool with no limits (pi's API keys) isn't one.
        #expect(trend.pools.map(\.name) == ["claude", "codex"])
        let claude = try #require(trend.fleets["claude"])
        #expect(claude.percentLeft == 12.2 && claude.history.count == 2 && claude.history.last?.left == 61)
        let outlook = try #require(claude.runsDry)
        #expect(outlook.dry == parseTime("2026-12-02T01:40:00Z") && outlook.gapHours == 19 && claude.basis == "the last 3 days' pace")
        // The control plane's outlook as it comes, with no time to come back; none when it lasts.
        #expect(trend.fleets["codex"]?.runsDry?.back == nil && trend.fleets["pi"]?.runsDry == nil)
        // An account's window runs out only when that's before it starts again.
        #expect(trend.window(of: "a", "7d")?.runsOut == parseTime("2026-12-01T14:00:00Z"))
        #expect(trend.window(of: "a", "5h")?.runsOut == nil && trend.window(of: "a", "Fable")?.runsOut == nil)
        #expect(trend.window(of: "zz", "7d") == nil)

        #expect(hoursInWords(0.5) == "30 minutes" && hoursInWords(1) == "1 hour" && hoursInWords(19.2) == "19 hours" && hoursInWords(72) == "3 days")
        #expect(dollars(9.5) == "$9.50" && dollars(31.2) == "$31" && dollars(1092) == "$1,092" && dollars(1234567.4) == "$1,234,567")
    }

    @Test func anEnrolmentRequestSaysWhichDeviceAndItsFingerprints() throws {
        // The control plane's own sentence (approvers.rs, `enroll`).
        let detail = #"Enrol an approver key named "Sam\u{2019}s \"work\" iPhone", from device Sam's iPhone, for person:sam. From then on it decides requests as you, after a fingerprint or Face ID on that device. Its fingerprints: sign 0a1b 2c3d 4e5f 6071 0a1b 2c3d 4e5f 6071, read 8192 a3b4 c5d6 e7f8 8192 a3b4 c5d6 e7f8. Approve only if you're setting up that device right now and it shows the same fingerprints."#
            .replacingOccurrences(of: "\\u{2019}", with: "\u{2019}")
        let request = Approval(id: "ap_1", from: "person:sam", verb: "enroll", to: "approver:sam/apk_9", detail: detail, holdMs: 0, createdAt: 1, status: "pending")
        #expect(request.enrols?.handle == "sam" && request.enrols?.key == "apk_9")
        let read = try #require(EnrolDetail(request.detail))
        #expect(read.name == "Sam\u{2019}s \"work\" iPhone" && read.node == "device Sam's iPhone")
        #expect(read.signFingerprint == "0a1b 2c3d 4e5f 6071 0a1b 2c3d 4e5f 6071" && read.readFingerprint == "8192 a3b4 c5d6 e7f8 8192 a3b4 c5d6 e7f8")
        // Anything else is no enrolment, and is shown as it came.
        #expect(EnrolDetail("Its fingerprints: sign 0a1b, read 8192.") == nil && EnrolDetail(nil) == nil)
        var other = request
        other.verb = "call"
        #expect(other.enrols == nil)
        other = request
        other.to = "approver:sam/somebody"
        #expect(other.enrols == nil)

        let keys = try JSONDecoder().decode([ApproverKey].self, from: Data(#"[{"id": "apk_1", "handle": "sam", "name": "Mac", "node": "device Mac", "status": "active", "request": "ap_1", "signFingerprint": "0a1b 2c3d 4e5f 6071", "readFingerprint": "8192 a3b4 c5d6 e7f8", "createdAt": 1000, "lastUsedAt": null, "usableAt": 600000}, {"id": "apk_2", "handle": "sam", "name": "Phone", "status": "pending"}]"#.utf8))
        let early = Date(timeIntervalSince1970: 100), late = Date(timeIntervalSince1970: 601)
        #expect(keys[0].approvesFrom(now: early) == Date(timeIntervalSince1970: 600) && keys[0].approvesFrom(now: late) == nil)
        #expect(!keys[1].isActive && keys[1].approvesFrom(now: early) == nil)
        let row = try JSONDecoder().decode(ListedApproval.self, from: Data(#"{"id": "ap_2", "line": "x", "from": "a@b", "verb": "call", "to": "tool:t", "strong": true}"#.utf8))
        #expect(row.strong == true)
    }

    @Test func aToolIsReadByItsKindWhateverItsHarnessCallsIt() throws {
        func tool(_ json: String) throws -> BlockedPrompt.Tool {
            try JSONDecoder().decode(BlockedPrompt.Tool.self, from: Data(json.utf8))
        }
        let shell = try tool(#"{"name": "run_terminal", "kind": "shell", "command": "make release", "description": "Build it", "input": {"script": "bash -lc 'make release'"}}"#)
        #expect(shell.title == "Shell command" && shell.detail == "make release" && shell.description == "Build it")
        #expect(try tool(#"{"name": "Bash", "kind": "shell", "command": "ls"}"#).title == "Bash command")
        #expect(try tool(#"{"name": "apply_patch", "kind": "edit", "file": "/home/sam/app/retry.rs"}"#).title == "Change retry.rs")
        #expect(try tool(#"{"name": "view", "kind": "read", "file": "notes.md"}"#).title == "Read notes.md")
        let web = try tool(#"{"name": "fetch", "kind": "web", "url": "https://example.com/docs/a"}"#)
        #expect(web.title == "Open example.com" && web.detail == "https://example.com/docs/a")
        #expect(try tool(#"{"name": "mcp__fleetlayer__me", "kind": "other", "mcp": {"server": "fleetlayer", "tool": "me"}}"#).title == "fleetlayer: me")
        // A kind this build doesn't know reads as the tool's name.
        #expect(try tool(#"{"name": "Paint", "kind": "draw"}"#).title == "Paint")

        // In the timeline: the fold counts shell commands by kind, and by name only when no kind came.
        var a = item(1, .tool, nil); a.tool = .init(id: "t1", name: "run_terminal", kind: .shell)
        var b = item(2, .tool, nil); b.tool = .init(id: "t2", name: "bash", kind: .read)
        var c = item(3, .tool, nil); c.tool = .init(id: "t3", name: "exec_command")
        var d = item(4, .tool, nil); d.tool = .init(id: "t4", name: "mcp__fleetlayer__me", kind: .other, mcp: .init(server: "fleetlayer", tool: "me"))
        #expect(a.tool?.isShell == true && b.tool?.isShell == false && c.tool?.isShell == true)
        #expect(d.tool?.label == "fleetlayer: me" && a.tool?.label == "run_terminal")
        let json = #"{"id": "5.0", "kind": "tool", "tool": {"id": "t5", "name": "exec_command", "summary": "ls", "kind": "shell", "command": "ls"}}"#
        #expect(try JSONDecoder().decode(TimelineItem.self, from: Data(json.utf8)).tool?.command == "ls")
    }

    @Test func aNamedSpeakersLineIsLeftOutAndALookAlikeStays() throws {
        let line = "From Sam Lee (the Fleetlayer app):"
        let json = """
        {"id": "30.0", "kind": "user", "text": "\(line) ship it",
         "speaker": {"person": "p1", "name": "Sam Lee", "via": "device", "line": "\(line)"}}
        """
        let named = try JSONDecoder().decode(TimelineItem.self, from: Data(json.utf8))
        #expect(named.speaker?.name == "Sam Lee" && named.said == "ship it")
        // Typed at the terminal, the same words name nobody: the bubble shows them whole.
        let typed = item(40, .user, "\(line) ship it")
        #expect(typed.speaker == nil && typed.said == "\(line) ship it")
        // The phone's own message pairs with its named copy.
        let sent = [SentMessage(id: "a", to: "t@n", text: "ship it", after: nil, at: Date(timeIntervalSince1970: 0))]
        #expect(pair(sent, with: [named]) == [named.id: "a"])
    }

    @Test func aFoldOpensIntoItsCalls() {
        let items = [
            item(10, .user, "go"), item(20, .tool, tool: .init(id: "1", name: "Bash", summary: "ls")),
            item(30, .result, "a b", tool: .init(id: "1")), item(40, .tool, tool: .init(id: "2", name: "Read", summary: "x")),
            item(50, .assistant, "done"),
        ]
        let shut = conversationRows(items)
        #expect(shut.map(\.id) == ["10.0", "fold-20.0", "50.0"])
        let open = conversationRows(items, open: ["fold-20.0"])
        #expect(open.map(\.id) == ["10.0", "fold-20.0", "20.0", "40.0", "50.0"])
        #expect(conversationRows(items, all: true) == open)
        if case .fold(let f) = open[1] { #expect(f.expanded && f.summary == "Ran 1 shell command and 1 tool call") } else { Issue.record("no fold") }
        if case .tool(let t) = open[2] { #expect(t.result?.text == "a b") } else { Issue.record("no tool row") }
    }

    @Test func theNewestPartIsKeptFromWhereARecordStarts() {
        var t = Timeline()
        let items = (1...10).map { item(UInt64($0 * 10), .assistant, "m\($0)") }
        _ = t.apply(TimelinePage(sessionId: "s", epoch: "e", size: 200, offset: 0, next: 110, items: items), for: .newest)
        let kept = t.newest(3)
        #expect(kept.items.map(\.id.offset) == [80, 90, 100] && kept.oldest == 80 && kept.next == 110 && kept.hasOlder)
        #expect(t.newest(50) == t)
    }
}

@Suite struct Colours {
    @Test func theWorkingMarkIsAYellowPulseOrDotAndNeverASpinner() throws {
        var s = ViewSettings()
        #expect(s.working == .pulse && s.colour(of: .working, dark: true).description == "#f2cb62")
        #expect(s.colour(of: .working, dark: false).description == "#df8e1d")
        s.working = .dot
        #expect(s.colour(of: .working, dark: true).description == "#f2cb62")
        #expect(WorkingStyle.allCases == [.dot, .pulse])
        // Settings saved while a spinner could be chosen load as the pulse.
        let old: ViewSettings = try decode(##"{"working":"spinner","colours":{"workingSpinner":"#ffffff"}}"##)
        #expect(old.working == .pulse && old.colour(of: .working, dark: true).description == "#f2cb62")
        #expect(s.colour(of: .needsYou, dark: true).description == "#ea4350" && s.colour(of: .stopped, dark: true) == s.colour(of: .mutedIdle, dark: true))
    }

    @Test func eachWayOfDrawingItKeepsItsOwnColour() throws {
        var s = ViewSettings()
        s.colours[working: .pulse] = HexColour("#94E2D5")
        s.working = .dot
        #expect(s.colour(of: .working, dark: true).description == "#f2cb62", "the pulse's colour isn't the dot's")
        s.colours[working: .dot] = HexColour("f80")
        s.working = .pulse
        #expect(s.colour(of: .working, dark: true).description == "#94e2d5" && s.colour(of: .working, dark: false).description == "#94e2d5")
        s.working = .dot
        #expect(s.colour(of: .working, dark: false).description == "#ff8800")
        let back = try JSONDecoder().decode(ViewSettings.self, from: JSONEncoder().encode(s))
        #expect(back == s)
        s.colours[working: .dot] = nil
        #expect(s.colour(of: .working, dark: true).description == "#f2cb62")
    }

    @Test func coloursAreReadCarefully() throws {
        #expect(HexColour(" #ABCDEF ")?.description == "#abcdef" && HexColour("#abc")?.description == "#aabbcc")
        #expect(HexColour("#abcd") == nil && HexColour("yellow") == nil && HexColour("#ggg") == nil && HexColour("") == nil)
        let rgb = HexColour("#ff8000")!.rgb
        #expect(rgb.red == 1 && rgb.blue == 0 && abs(rgb.green - 0.502) < 0.001)
        let s: ViewSettings = try decode(##"{"working":"wobble","colours":{"unread":"blue","read":"#0f0"}}"##)
        #expect(s.working == .pulse && s.colours.unread == nil && s.colours.read?.description == "#00ff00")
        #expect(MarkColours.palette.count == 12 && Set(MarkColours.palette).count == 12)
    }
}

@Suite struct Sayables {
    @Test func aMessageIsMadePlainAsTheControlPlaneDoes() {
        #expect(Sayable.normal("  two things:\r\n\t1. rebase  \r\n2. push\n\n") == "two things:\n    1. rebase\n2. push")
        #expect(Sayable.normal("\n\n hi \n") == "hi")
    }

    @Test func whatCantBeSaidHasAReason() {
        #expect(Sayable.problem("yes, go ahead") == nil)
        #expect(Sayable.problem("fine \u{2764}\u{FE0F} and a/b, what!\nsecond line") == nil)
        #expect(Sayable.problem("  \n ") == .empty)
        #expect(Sayable.problem("/clear") == .commandLine(1))
        #expect(Sayable.problem("do this:\n  !rm -rf build") == .commandLine(2))
        #expect(Sayable.problem("a\n\u{FEFF}/clear") == .commandLine(2), "behind a character that doesn't show")
        #expect(Sayable.problem("a\n\u{FF0F}clear") == .commandLine(2))
        #expect(Sayable.problem("a\u{1B}[201~") == .unsayableCharacter)
        #expect(Sayable.problem("a \u{202E}b") == .unsayableCharacter)
        #expect(Sayable.problem(String(repeating: "x", count: 10000)) == nil, "typed as written: nothing is put in front")
        #expect(Sayable.problem(String(repeating: "x", count: 10001)) == .tooLong)
        #expect(Sayable.problem(String(repeating: "\u{1F600}", count: 10000)) == nil, "counted in code points")
        #expect(Sayable.problem(Array(repeating: "x", count: 401).joined(separator: "\n")) == .tooLong)
    }
}

/// Opening a session draws what the phone kept of it before anything is asked of the fleet, so the work between
/// reading the kept file and having rows to draw has to fit well inside the time nobody notices.
@Suite struct OpeningASession {
    /// As many items as are kept for a session: turns of a message, a run of tool calls, and an answer.
    static let kept: [TimelineItem] = (0..<25).flatMap { turn -> [TimelineItem] in
        let base = turn * 100
        var items = [item("\(base).0", .user, String(repeating: "what about the export? ", count: 8))]
        for call in 0..<4 {
            let at = "2026-11-29T10:\(String(format: "%02d", turn)):0\(call)Z"
            items.append(item("\(base + 10 + call * 2).0", .tool, tool: "t\(turn)-\(call)", at: at))
            items.append(
                item("\(base + 11 + call * 2).0", .result, String(repeating: "ok ", count: 200), tool: "t\(turn)-\(call)", at: at))
        }
        items.append(item("\(base + 90).0", .assistant, String(repeating: "Here is what I found. ", count: 40)))
        return items
    }

    @Test func aKeptConversationIsReadAndLaidOutWellWithinATenthOfASecond() throws {
        let data = try JSONEncoder().encode(Self.kept)
        let clock = ContinuousClock()
        var rows = 0
        // The quickest of a few goes: a busy test machine's pauses aren't the code's.
        let took = try (0..<5).map { _ in
            try clock.measure {
                let items = try JSONDecoder().decode([TimelineItem].self, from: data)
                rows = conversationRows(items).count + conversationRows(items, all: true).count
            }
        }.min()!
        #expect(Self.kept.count == 250)
        // Folded: a message, a fold and an answer a turn. Opened: each fold's four calls too.
        #expect(rows == 25 * 3 + 25 * 7)
        #expect(took < .milliseconds(100), "reading and laying out 250 items took \(took)")
    }
}

@Suite struct KeepingAConversationSmall {
    @Test func aLongConversationKeepsItsNewestItemsAndCanLoadTheRestAgain() {
        var t = Timeline()
        let items = (0..<700).map { TimelineItem(id: ItemID(offset: UInt64($0 / 2 * 10), index: $0 % 2), kind: .assistant, text: "\($0)") }
        _ = t.apply(TimelinePage(sessionId: "s", epoch: "e1", size: 3500, offset: 0, next: 3500, items: items), for: .newest)
        t.trim(over: 800, to: 300)
        #expect(t.items.count == 700)
        t.trim(over: 600, to: 301)
        // Cut between records: both items of the record at the cut stay.
        #expect(t.items.count == 302 && t.items.first?.id == ItemID(offset: 1990, index: 0))
        #expect(t.hasOlder && t.items.last?.text == "699")
    }
}

@Suite struct DeliveryContract {
    private func json(_ text: String) -> Data { Data(text.utf8) }
    private func message(_ id: String, to: String = "api@laptop") -> OutboxMessage {
        OutboxMessage(id: id, to: to, text: id, createdAt: .now, ifStatusChangedAt: nil)
    }

    @Test func theControlPlanesAnswersBecomeOutcomes() {
        #expect(SendOutcome(status: 200, body: json(#"{"done":"queued","repeat":true}"#)) == .sent)
        let typing = #"{"code":-32012,"message":"someone is typing in api","data":{"typed":"none","reason":"typing"}}"#
        #expect(SendOutcome(status: 409, body: json(typing)) == .tryLater("someone is typing in api"))
        let left = #"{"code":-32012,"message":"the turn ended before Enter","data":{"typed":"left","reason":"screen_changed"}}"#
        #expect(SendOutcome(status: 409, body: json(left)) == .tryLater("the turn ended before Enter", left: true))
        let gone = #"{"error":"left_gone","message":"waited in api's input line too long, or was sent or cleared there"}"#
        #expect(SendOutcome(status: 409, body: json(gone)) == .leftGone("waited in api's input line too long, or was sent or cleared there"))
        #expect(SendOutcome(status: 409, body: json(#"{"error":"outcome_unknown"}"#)) == .outcomeUnknown)
        #expect(SendOutcome(status: 403, body: json("not allowed")) == .refused("not allowed"))
    }

    @Test func aSayCarriesItsIDAndNoConditionOnTheSession() throws {
        var m = message("m1")
        m.ifStatusChangedAt = "2026-11-30T06:00:00Z"
        let body = try #require(APIRequest.say(m).body)
        let sent = try #require(JSONSerialization.jsonObject(with: body) as? [String: Any])
        #expect(sent["messageId"] as? String == "m1" && sent["ifStatusChangedAt"] == nil)
    }

    @Test func oneNotDeliveredYetIsTriedAgainUnderTheSameIDAndSaysWhy() {
        var box = Outbox()
        box.enqueue(message("m1"))
        box.sending("m1")
        box.record("m1", .tryLater("the turn ended before Enter", left: true))
        let m = box.next(for: "api@laptop")
        #expect(m?.id == "m1" && m?.waiting == "the turn ended before Enter" && m?.left == true)
        // Its text is in the input line: deleting it takes that back out first.
        #expect(box.mustWithdraw("m1"))
        box.sending("m1")
        box.record("m1", .tryLater("someone is typing in api"))
        #expect(!box.mustWithdraw("m1"))
    }

    @Test func oneWhoseTextIsGoneStopsAndGoesAgainOnlyUnderANewID() {
        var box = Outbox()
        box.enqueue(message("m1"))
        box.enqueue(message("m2"))
        box.sending("m1")
        box.record("m1", .leftGone("waited too long"))
        #expect(box.messages.first?.state == .held(.leftGone) && box.messages.first?.waiting == "waited too long")
        // Never sent again or thrown away by itself, and the one behind waits.
        #expect(box.ready.isEmpty && box.next(for: "api@laptop") == nil && box.stoppedAhead(of: "m2") == 1)
        box.sendAnyway("m1", newID: "m1b")
        #expect(box.next(for: "api@laptop")?.id == "m1b" && box.stoppedAhead(of: "m2") == 0)
    }

    @Test func aMessageBehindAStoppedOneCanGoFirst() {
        var box = Outbox()
        for id in ["m1", "m2", "m3"] { box.enqueue(message(id)) }
        box.enqueue(message("o1", to: "web@laptop"))
        box.sending("m1")
        box.record("m1", .outcomeUnknown)
        #expect(box.mustWithdraw("m1") && box.stoppedAhead(of: "m3") == 1 && box.stoppedAhead(of: "o1") == 0)
        box.skipAhead("m3")
        #expect(box.pending(for: "api@laptop").map(\.id) == ["m3", "m1", "m2"])
        #expect(box.next(for: "api@laptop")?.id == "m3" && box.stoppedAhead(of: "m3") == 0)
        // The other session's message stays where it was.
        #expect(box.messages.map(\.id) == ["m3", "m1", "m2", "o1"])
    }

    @Test func anOutboxSavedWhileHeldForASessionThatMovedOnIsSimplySent() {
        var box = Outbox()
        box.enqueue(message("m1"))
        box.sending("m1")
        box.record("m1", .movedOn)
        box.recover()
        #expect(box.next(for: "api@laptop")?.id == "m1")
    }

    @Test func waitsGrowToAMinuteAndStayThere() {
        var backoff = SayBackoff()
        #expect((0..<7).map { _ in backoff.next() } == [2, 5, 10, 30, 60, 60, 60])
    }
}

@Suite struct SameWords {
    @Test func whiteSpaceBetweenAndAroundWordsDoesntCount() {
        #expect(sameWords("one two\n three", "  one  two three \n"))
        #expect(sameWords("", "  \n"))
        #expect(!sameWords("one two", "onetwo"))
        #expect(!sameWords("one two", "one two three"))
        #expect(!sameWords("one two three", "one two"))
        #expect(!sameWords("a", ""))
    }
}

@Suite struct ReadingATime {
    @Test func withAndWithoutFractionsOfASecond() {
        let whole = Session(node: "n", sessionId: "s", statusChangedAt: "2026-11-29T10:00:00Z").changedAt
        let part = Session(node: "n", sessionId: "s", statusChangedAt: "2026-11-29T10:00:00.250Z").changedAt
        #expect(whole?.timeIntervalSince1970 == 1_795_946_400)
        #expect(part?.timeIntervalSince1970 == 1_795_946_400.25)
        #expect(Session(node: "n", sessionId: "s", statusChangedAt: "soon").changedAt == nil)
    }

    @Test func aHundredSessionsAreArrangedInAMoment() {
        let sessions = (0..<100).map {
            Session(node: "n\($0 % 4)", sessionId: "s\($0)", tab: "tab \($0)", statusChangedAt: "2026-11-29T10:\(String(format: "%02d", $0 % 60)):00.5Z")
        }
        let clock = ContinuousClock()
        let took = clock.measure { _ = arrange(sessions, nodes: [], grouping: .node, order: .recent) }
        #expect(took < .milliseconds(20), "\(took)")
    }
}
