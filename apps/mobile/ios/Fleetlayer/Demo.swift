import FleetlayerCore
import Foundation

/// A made-up fleet served inside the app, for anyone without a fleet of their own yet (the sign-in screen offers it)
/// and for whoever reviews the app. Nothing leaves the phone: its address can't exist on any network.
///
/// The simulator and the UI tests launch a debug build with `-demo`: no sign-in, no lock, and what the app had saved
/// is cleared first, so every launch starts the same.
nonisolated enum Demo {
    static let on: Bool = {
        #if DEBUG
            ProcessInfo.processInfo.arguments.contains("-demo")
        #else
            false
        #endif
    }()

    static let address = URL(string: "https://demo.invalid")!
    /// A second made-up fleet, signed in as well when the app is launched with `-two-fleets`.
    static let second = URL(string: "https://work.invalid")!
    static let two: Bool = on && ProcessInfo.processInfo.arguments.contains("-two-fleets")
    /// The tests find their place in the long conversation by a number on each message. Someone looking around the
    /// demo fleet, and the pictures of the app (`-plain`), get the conversation without them.
    static let numbered: Bool = on && !ProcessInfo.processInfo.arguments.contains("-plain")
    /// The pictures of the app (`-frozen`) are taken at one fixed moment, so every run draws the same times and a
    /// changed picture means changed code. Otherwise the made-up fleet's times are counted back from its launch.
    /// (Tuesday 1 December 2026, 9:41 in the morning in California, where the tests set the clock's time zone.)
    static let frozen: Bool = on && ProcessInfo.processInfo.arguments.contains("-frozen")
    static let launched: Date = frozen ? Date(timeIntervalSince1970: 1_796_146_860) : Date()
    /// The pictures of the first run (sc-11014): `-demo -fresh` opens on the sign-in screen, as just installed, and
    /// `-demoFleet one` signs in to a made-up fleet of one computer with no sessions yet.
    static let fresh: Bool = on && ProcessInfo.processInfo.arguments.contains("-fresh")
    static let one: Bool = {
        let a = ProcessInfo.processInfo.arguments
        return on && a.firstIndex(of: "-demoFleet").map { a.indices.contains($0 + 1) && a[$0 + 1] == "one" } == true
    }()
}

/// A time in words against the moment the app shows times against ("in 2 hours", "yesterday"), so the made-up fleet's
/// fixed moment holds for these too.
nonisolated func inWords(_ date: Date) -> String {
    let words = RelativeDateTimeFormatter()
    words.dateTimeStyle = .named
    return words.localizedString(for: date, relativeTo: DisplayClock.now)
}

/// The same, as short as it goes ("4 min. ago", "2d ago"), for the sessions list. Under a minute either way is "now":
/// a server's clock a few seconds ahead of the phone's would otherwise read "in 3 sec.".
nonisolated func shortly(_ date: Date) -> String {
    if abs(date.timeIntervalSince(DisplayClock.now)) < 60 { return "now" }
    let words = RelativeDateTimeFormatter()
    words.unitsStyle = .abbreviated
    return words.localizedString(for: date, relativeTo: DisplayClock.now)
}

#if DEBUG
    extension Demo {
        /// Everything the last launch saved goes.
        static func reset() {
            let folder = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            for url in (try? FileManager.default.contentsOfDirectory(at: folder, includingPropertiesForKeys: nil)) ?? [] {
                try? FileManager.default.removeItem(at: url)
            }
            if let bundle = Bundle.main.bundleIdentifier { UserDefaults.standard.removePersistentDomain(forName: bundle) }
        }
    }
#endif

/// The control plane's answers, made up. Every item of the conversation counts as 1,000 bytes of transcript.
nonisolated final class DemoServer: URLProtocol, @unchecked Sendable {
    private static let lock = NSLock()
    nonisolated(unsafe) private static var items: [[String: Any]] = DemoServer.history()
    /// `docs` is always working: what's said to it waits in its queue until Send now.
    nonisolated(unsafe) private static var docs: [[String: Any]] = [
        ["id": "0.0", "kind": "user", "text": "Rewrite the install guide", "at": "2026-11-29T09:00:00Z"],
        ["id": "1000.0", "kind": "assistant", "text": "On it. Reading the current guide first.", "at": "2026-11-29T09:00:20Z"],
    ]
    nonisolated(unsafe) private static var docsQueue: [[String: Any]] = []
    nonisolated(unsafe) private static var view: [String: Any] = ["groups": [Any](), "icons": [String: Any]()]
    nonisolated(unsafe) private static var viewRev = 0
    nonisolated(unsafe) private static var rev = 1
    nonisolated(unsafe) private static var working = false
    /// Whether the session that asks for permission still does.
    nonisolated(unsafe) private static var asking = true
    /// Whether the phone has enrolled an approver key, and whether the one made-up request still waits.
    nonisolated(unsafe) private static var enrolled = false
    nonisolated(unsafe) private static var approving = true
    /// Whether the made-up Mac still approves.
    nonisolated(unsafe) private static var macApproves = true
    /// The fleet an approver key decides for (sc-8761), as the control plane gives it with enrolment and every request:
    /// a v2 decision is bound to it, so without it the phone signs nothing.
    private static let approverFleet: [String: String] = ["id": "t1", "name": "Sam's fleet"]
    private static let approvalLine = "release on studio wants to call “reveal/deploy”, a tool of the 1password plugin on secrets"
    /// The same line in pieces, as the control plane sends it with each request.
    private static let approvalParts: [[String: String]] = [
        ["t": "name", "s": "release"], ["t": "text", "s": " on "], ["t": "machine", "s": "studio"],
        ["t": "text", "s": " wants to call "], ["t": "code", "s": "“reveal/deploy”"], ["t": "text", "s": ", a tool of the "],
        ["t": "name", "s": "1password"], ["t": "text", "s": " plugin on "], ["t": "machine", "s": "secrets"],
    ]
    private static let step: UInt64 = 1000
    private var stopped = false

    override class func canInit(with request: URLRequest) -> Bool { [Demo.address.host(), Demo.second.host()].contains(request.url?.host()) }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() { stopped = true }

    override func startLoading() {
        let request = self.request
        let body = Self.body(of: request)
        DispatchQueue.global().async {
            let (status, json) = self.answer(request, body)
            guard !self.stopped, let url = request.url else { return }
            let data = (try? JSONSerialization.data(withJSONObject: json)) ?? Data()
            let response = HTTPURLResponse(
                url: url, statusCode: status, httpVersion: "HTTP/1.1", headerFields: ["Content-Type": "application/json"])!
            self.client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            self.client?.urlProtocol(self, didLoad: data)
            self.client?.urlProtocolDidFinishLoading(self)
        }
    }

    private static func body(of request: URLRequest) -> [String: Any] {
        var data = request.httpBody ?? Data()
        if data.isEmpty, let stream = request.httpBodyStream {
            stream.open()
            var buffer = [UInt8](repeating: 0, count: 65536)
            while stream.hasBytesAvailable {
                let n = stream.read(&buffer, maxLength: buffer.count)
                if n <= 0 { break }
                data.append(buffer, count: n)
            }
            stream.close()
        }
        return (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] ?? [:]
    }

    private func answer(_ request: URLRequest, _ body: [String: Any]) -> (Int, [String: Any]) {
        guard let url = request.url, let parts = URLComponents(url: url, resolvingAgainstBaseURL: false) else {
            return (400, [:])
        }
        var query: [String: String] = [:]
        for item in parts.queryItems ?? [] { query[item.name] = item.value }
        switch (request.httpMethod ?? "GET", parts.path) {
        case ("GET", "/v1/me"):
            return (200, ["person": ["id": "p1", "handle": "sam"], "tenant": "t1", "device": ["id": "d1", "label": "Simulator"]])
        case ("POST", "/v1/approver_keys"):
            Self.locked { Self.enrolled = true }
            return (200, ["id": "apk_demo", "request": "ap_enrol", "fleet": Self.approverFleet])
        case ("GET", "/v1/approver_keys"):
            var keys: [[String: Any]] = []
            if Self.locked({ Self.macApproves }) {
                keys.append(["id": "apk_mac", "handle": "sam", "name": "Studio Mac", "node": "device Studio Mac", "status": "active", "createdAt": 1_795_000_000_000, "lastUsedAt": 1_795_900_000_000])
            }
            if Self.locked({ Self.enrolled }) {
                keys.append(["id": "apk_demo", "handle": "sam", "name": "Simulator", "node": "device Simulator", "status": "active", "createdAt": 1_796_000_000_000])
            }
            return (200, ["keys": keys, "fleet": Self.approverFleet])
        case ("DELETE", "/v1/approver_keys/apk_mac"):
            Self.locked { Self.macApproves = false }
            return (200, [:])
        case ("DELETE", "/v1/approver_keys/apk_demo"):
            Self.locked { Self.enrolled = false }
            return (200, [:])
        case ("GET", "/v1/approvals"):
            guard Self.locked({ Self.enrolled }) else { return (403, ["error": "key not active"]) }
            let waiting = Self.locked { Self.approving }
            var list: [[String: Any]] = []
            if waiting {
                list.append(["id": "ap_1", "line": Self.approvalLine, "parts": Self.approvalParts, "askedBy": "release on studio", "from": "release@studio", "verb": "call", "to": "tool:1password/reveal/deploy@secrets", "status": "pending", "strong": true])
            }
            if Self.locked({ Self.proposing }) {
                list.append(["id": "ap_2", "line": Self.proposalLine, "parts": Self.proposalParts, "askedBy": "docs on server", "from": "docs@server", "verb": "update", "to": "instructions:everyone", "status": "pending", "strong": true, "detailBy": "fleetlayer"])
            }
            return (200, ["approvals": list])
        case ("GET", "/v1/approvals/ap_2"):
            guard Self.locked({ Self.proposing }) else { return (404, [:]) }
            return (
                200,
                [
                    "request": [
                        "id": "ap_2", "from": "docs@server", "verb": "update", "to": "instructions:everyone",
                        "detail": Self.proposal, "detailBy": "fleetlayer", "holdMs": 0, "createdAt": 1_796_000_000_000, "status": "pending",
                    ] as [String: Any], "line": Self.proposalLine, "parts": Self.proposalParts, "askedBy": "docs on server", "fleet": Self.approverFleet,
                ]
            )
        case ("POST", "/v1/approvals/ap_2"):
            guard request.value(forHTTPHeaderField: "Fleetlayer-Approver-Signature")?.isEmpty == false else { return (403, [:]) }
            Self.locked { Self.proposing = false }
            return (200, ["id": "ap_2", "approved": body["approve"] as? Bool ?? false])
        case ("GET", "/v1/approvals/ap_1"):
            guard Self.locked({ Self.approving }) else { return (404, [:]) }
            let detail = #"{"refs":["op://infra/registry/password"],"command":"make release","cwd":"/home/sam/app","why":"Publishing this week's release."}"#
            return (
                200,
                [
                    "request": [
                        "id": "ap_1", "from": "release@studio", "verb": "call", "to": "tool:1password/reveal/deploy@secrets",
                        "detail": detail, "holdMs": 600_000, "createdAt": 1_796_000_000_000, "status": "pending",
                    ] as [String: Any], "line": Self.approvalLine, "parts": Self.approvalParts, "askedBy": "release on studio", "fleet": Self.approverFleet,
                ]
            )
        case ("POST", "/v1/approvals/ap_1"):
            guard request.value(forHTTPHeaderField: "Fleetlayer-Approver-Signature")?.isEmpty == false else { return (403, [:]) }
            Self.locked { Self.approving = false }
            return (200, ["id": "ap_1", "approved": body["approve"] as? Bool ?? false])
        case ("GET", "/v1/fleet") where url.host() == Demo.second.host():
            // The second fleet never changes: a wait is held open, as the control plane does.
            if query["unless"] == "w1" {
                let until = Date().addingTimeInterval(Double(query["wait"] ?? "") ?? 50)
                while !stopped, Date() < until { Thread.sleep(forTimeInterval: 0.05) }
                return (200, ["unchanged": true])
            }
            return (200, Self.work())
        case ("GET", "/v1/fleet"):
            if let unless = query["unless"] {
                // Held open until something changes, as the control plane does.
                let until = Date().addingTimeInterval(Double(query["wait"] ?? "") ?? 50)
                while !stopped, Date() < until, Self.locked({ "e\(Self.rev)" }) == unless {
                    Thread.sleep(forTimeInterval: 0.05)
                }
                if Self.locked({ "e\(Self.rev)" }) == unless { return (200, ["unchanged": true]) }
            }
            return (200, Self.locked { Self.fleet() })
        case ("GET", "/v1/sessions/timeline"):
            if query["to"]?.hasPrefix("docs@") == true, query["agentId"] == "a1" {
                // Its conversation takes a moment to arrive, as a far machine's does.
                Thread.sleep(forTimeInterval: 0.6)
                let lines = (0..<40).map { i -> [String: Any] in
                    ["id": "\(UInt64(i) * Self.step).0", "kind": "assistant", "text": "Link \(i + 1) of the guide answers.\n\nChecked it twice.", "at": Self.time(Date())]
                }
                // Its newest stretch has no message in it (one huge line, in a real transcript): the page is
                // empty and says where it starts, and the messages are in the page before it.
                if query["after"] == nil, query["before"] == nil {
                    let end = UInt64(lines.count) * Self.step
                    return (200, ["sessionId": "docs-1", "epoch": "a", "size": end + Self.step, "offset": end, "next": end + Self.step, "items": [Any]()])
                }
                if let after = UInt64(query["after"] ?? ""), after > UInt64(lines.count) * Self.step {
                    return (200, ["sessionId": "docs-1", "epoch": "a", "size": after, "offset": after, "next": after, "items": [Any]()])
                }
                return (200, Self.page(query, of: lines, id: "docs-1"))
            }
            if query["to"]?.hasPrefix("docs@") == true, query["agentId"] == nil {
                return (200, Self.locked { Self.page(query, of: Self.docs, id: "docs-1") })
            }
            guard query["to"]?.hasPrefix("planning@") == true, query["agentId"] == nil else {
                return (200, ["sessionId": "other", "epoch": "a", "size": 0, "offset": 0, "next": 0, "items": [Any]()])
            }
            return (200, Self.locked { Self.page(query, of: Self.items, id: "planning-1") })
        case ("POST", "/v1/sessions/say"):
            let text = body["text"] as? String ?? ""
            let pictures = (body["images"] as? [[String: Any]])?.count ?? 0
            guard !text.isEmpty || pictures > 0 else { return (400, ["error": "bad_request", "message": "no text"]) }
            if (body["to"] as? String)?.hasPrefix("docs@") == true {
                // As slow as a real say to a far machine, then queued behind the session's work.
                Thread.sleep(forTimeInterval: 3)
                Self.locked {
                    Self.docsQueue.append(["text": text, "at": Self.time(Date()), "from": "person:sam", "messageId": body["messageId"] as? String ?? ""])
                    Self.rev += 1
                }
                return (200, ["delivered": true])
            }
            Self.locked {
                // As a node types it: the words, then a line for the pictures.
                Self.add("user", pictures > 0 ? "\(text)\nPicture\(pictures == 1 ? "" : "s"):" + (1...pictures).map { "[Image #\($0)]" }.joined(separator: " ") : text)
                Self.working = true
                Self.rev += 1
            }
            DispatchQueue.global().asyncAfter(deadline: .now() + 1.5) {
                Self.locked {
                    Self.add("assistant", "Done. You said: \(text)")
                    Self.working = false
                    Self.rev += 1
                }
            }
            return (200, ["delivered": true])
        case ("POST", "/v1/sessions/withdraw"):
            return Self.locked {
                guard let at = Self.docsQueue.firstIndex(where: { $0["messageId"] as? String == body["messageId"] as? String }) else {
                    return (409, ["error": "delivered", "message": "It was delivered."])
                }
                let text = Self.docsQueue.remove(at: at)["text"] as? String ?? ""
                Self.rev += 1
                return (200, ["done": "unqueued", "text": text])
            }
        case ("POST", "/v1/sessions/answer"):
            return Self.locked {
                guard Self.asking else { return (409, ["error": "conflict", "message": "That prompt is gone."]) }
                Self.asking = false
                Self.rev += 1
                return (200, ["done": "answered"])
            }
        case ("POST", "/v1/sessions/send-now"):
            return Self.locked {
                guard !Self.docsQueue.isEmpty else { return (409, ["error": "conflict", "message": "Nothing is queued."]) }
                for line in Self.docsQueue {
                    Self.docs.append(["id": "\(UInt64(Self.docs.count) * Self.step).0", "kind": "user", "text": line["text"] ?? "", "at": Self.time(Date())])
                }
                Self.docsQueue = []
                Self.rev += 1
                return (200, ["done": "sent"])
            }
        case ("GET", "/v1/sessions/subagents"):
            guard query["to"]?.hasPrefix("docs@") == true else { return (200, ["subagents": [Any]()]) }
            let now = Self.time(DisplayClock.now)
            return (200, ["subagents": [["agentId": "a1", "description": "Check the links", "kind": "general-purpose", "startedAt": now, "updatedAt": now]]])
        case ("POST", "/v1/search"):
            return (200, Self.locked { Self.search(body["q"] as? String ?? "") })
        case ("GET", "/v1/usage/trend"):
            let week = Self.time(DisplayClock.now.addingTimeInterval(4 * 86400))
            let series = (0..<48).map { i -> [String: Any] in
                // Two days of steady use, with one account's reset a day ago.
                let hoursAgo = Double(47 - i)
                let left = 96 - Double(i) * 1.2 + (i > 24 ? 22 : 0)
                return ["at": Self.time(DisplayClock.now.addingTimeInterval(-hoursAgo * 3600)), "left": left]
            }
            return (
                200,
                [
                    "now": Self.time(DisplayClock.now),
                    "accounts": [
                        ["kind": "claude", "key": "a", "windows": ["sevenDay": ["pct": 63, "resetsAt": week], "fiveHour": ["pct": 41], "models": ["Fable": ["pct": 92, "resetsAt": week, "runsOutAt": Self.time(DisplayClock.now.addingTimeInterval(9 * 3600)), "beforeReset": true]]]],
                        ["kind": "claude", "key": "b", "windows": ["sevenDay": ["pct": 8, "resetsAt": week]]],
                    ],
                    "fleets": [
                        "claude": [
                            "accounts": 2, "capacity": 200, "left": 61.6, "ratePerHour": 3.1, "avgPerHour": 2.2,
                            "atRate": ["dryAt": Self.time(DisplayClock.now.addingTimeInterval(20 * 3600)), "backAt": week, "gapHours": 76, "apiCost": 2371],
                            "costPerHour": 31.2, "avgCostPerHour": 26.0, "series": series,
                        ] as [String: Any]
                    ],
                ]
            )
        case ("GET", "/v1/readings"):
            // A newcomer's fleet has read no account yet, so its pictures have no Usage tab.
            if Demo.one { return (200, ["readings": [] as [Any]]) }
            let week = Self.time(DisplayClock.now.addingTimeInterval(4 * 86400))
            return (
                200,
                [
                    "readings": [
                        ["kind": "claude.usage", "key": "a", "node": "server", "at": Self.time(DisplayClock.now), "data": ["fiveHour": ["pct": 41, "resetsAt": Self.time(DisplayClock.now.addingTimeInterval(7200))], "sevenDay": ["pct": 63, "resetsAt": week], "models": ["Fable": ["pct": 92, "resetsAt": week]]]],
                        ["kind": "claude.usage", "key": "b", "node": "server", "at": Self.time(DisplayClock.now), "data": ["sevenDay": ["pct": 8, "resetsAt": week]]],
                        ["kind": "claude.signin_age", "key": "a", "node": "server", "at": Self.time(DisplayClock.now), "data": ["email": "sam@example.com", "number": 1]],
                        ["kind": "claude.signin_age", "key": "b", "node": "server", "at": Self.time(DisplayClock.now), "data": ["email": "sam.work@example.com", "number": 2]],
                    ]
                ]
            )
        case ("GET", "/v1/me/view"): return Self.locked { (200, ["rev": Self.viewRev, "view": Self.view]) }
        case ("PUT", "/v1/me/view"):
            return Self.locked {
                Self.view = body["view"] as? [String: Any] ?? Self.view
                Self.viewRev += 1
                Self.rev += 1
                return (200, ["rev": Self.viewRev, "view": Self.view])
            }
        case ("POST", "/v1/sessions/mark"): return (200, ["mark": ["unread": false, "muted": false]])
        default: return (404, ["error": "not_found", "message": "The demo fleet has no \(parts.path)."])
        }
    }

    private static func locked<V>(_ work: () -> V) -> V {
        lock.lock()
        defer { lock.unlock() }
        return work()
    }

    private static func add(_ kind: String, _ text: String) {
        items.append(["id": "\(UInt64(items.count) * step).0", "kind": kind, "text": text, "at": time(Date())])
    }

    private static func time(_ date: Date) -> String { date.formatted(.iso8601) }

    private static func page(_ query: [String: String], of items: [[String: Any]], id: String) -> [String: Any] {
        let size = UInt64(items.count) * step
        let tail = UInt64(query["tail"] ?? "") ?? 2 << 20
        var from: UInt64 = size > tail ? size - tail : 0
        var to = size
        if let after = UInt64(query["after"] ?? "") { from = min(after, size) }
        if let before = UInt64(query["before"] ?? "") {
            to = min(before, size)
            from = to > tail ? to - tail : 0
        }
        let slice = items[Int(from / step)..<Int(to / step)]
        return ["sessionId": id, "epoch": "a", "size": size, "offset": from, "next": to, "items": Array(slice)]
    }

    /// A search of the demo's conversations, as a fleet answers one: the newest lines holding every word, three a
    /// session, and the machine that's offline named.
    nonisolated(unsafe) private static var proposing = true
    private static let proposalLine = "docs on server proposes new fleet instructions for everyone"
    private static let proposalParts: [[String: String]] = [
        ["t": "name", "s": "docs"], ["t": "text", "s": " on "], ["t": "machine", "s": "server"],
        ["t": "text", "s": " proposes new fleet instructions for everyone"],
    ]
    /// A proposed change to the fleet's instructions, as the control plane writes its detail.
    private static let proposal = """
        FROM FLEETLAYER: docs@server proposes new fleet instructions for `everyone`, read by every agent on every node in every session. Based on version 4 of that part.

        THE AGENT'S REASON (its own words, one line, not checked):
        Three sessions this week wrote dates as 12/03, which reads differently in different countries.

        THE CHANGE (built by Fleetlayer from the stored texts):
        --- everyone (version 4)
        +++ everyone (proposed)
        @@ -2,3 +2,4 @@
         Run the tests before you push.
        -Write dates however you like.
        +Write dates as 3 Dec 2026, never 12/03.
        +Times carry their zone.
         Ask before deleting anything.

        THE NEW TEXT IN FULL (139 bytes, about 35 tokens):
        Keep commits small.
        Run the tests before you push.
        Write dates as 3 Dec 2026, never 12/03.
        Times carry their zone.
        Ask before deleting anything.

        """

    private static func search(_ q: String) -> [String: Any] {
        let words = q.lowercased().split(whereSeparator: \.isWhitespace).map(String.init)
        var hits: [[String: Any]] = []
        for (tab, lines) in [("planning", items), ("docs", docs)] {
            var found = 0
            for line in lines.reversed() where found < 3 {
                guard let text = line["text"] as? String, ["user", "assistant", "peer"].contains(line["kind"] as? String ?? "") else { continue }
                guard words.allSatisfy(text.localizedCaseInsensitiveContains), let first = words.first,
                    let at = text.range(of: first, options: .caseInsensitive)
                else { continue }
                let from = text.index(at.lowerBound, offsetBy: -60, limitedBy: text.startIndex) ?? text.startIndex
                let to = text.index(at.upperBound, offsetBy: 120, limitedBy: text.endIndex) ?? text.endIndex
                let cut = String(text[from..<to])
                let excerpt = (from > text.startIndex ? "…" : "") + cut + (to < text.endIndex ? "…" : "")
                let offset = UInt64((line["id"] as? String ?? "0").split(separator: ".").first ?? "0") ?? 0
                hits.append([
                    "node": "server", "sessionId": "\(tab)-1", "tab": tab, "offset": offset, "kind": line["kind"] ?? "",
                    "timestamp": line["at"] ?? "", "excerpt": excerpt, "score": 1000 - hits.count,
                ])
                found += 1
            }
        }
        return ["hits": hits, "missing": [["node": "laptop", "why": "offline"]]]
    }

    /// The second fleet: one machine, two sessions, one of them waiting on the person.
    private static func work() -> [String: Any] {
        func session(_ tab: String, _ status: String, _ order: Int) -> [String: Any] {
            [
                "node": "office", "sessionId": "\(tab)-1", "cwd": "/home/sam/\(tab)", "title": tab,
                "meta": ["harness": "claude", "tab": tab, "order": order, "status": status, "running": true],
                "mark": ["unread": false, "muted": false],
            ]
        }
        return [
            "etag": "w1",
            "nodes": [["name": "office", "machine": "office", "user": "sam", "version": "0.4.15", "online": true]],
            "sessions": [session("payroll", "blocked", 1), session("website", "idle", 2)],
        ]
    }

    private static func fleet() -> [String: Any] {
        if Demo.one {
            return [
                "etag": "e\(rev)",
                "nodes": [["name": "laptop", "machine": "laptop", "user": "sam", "version": "0.4.15", "online": true]],
                "sessions": [Any](), "view": view, "viewRev": viewRev,
            ]
        }
        func session(_ node: String, _ tab: String, _ status: String, _ order: Int, _ ago: Double, unread: Bool = false) -> [String: Any] {
            let queued: [[String: Any]] = tab == "docs" ? docsQueue : []
            return [
                "node": node, "sessionId": "\(tab)-1", "cwd": "/home/sam/\(tab)", "title": tab,
                "meta": [
                    "harness": "claude", "tab": tab, "order": order, "status": status, "running": true, "queued": queued,
                    "statusChangedAt": time(Demo.launched.addingTimeInterval(-ago)),
                ],
                "mark": ["unread": unread, "muted": false],
            ]
        }
        var sessions = [session("server", "planning", working ? "working" : "idle", 1, 60)]
        let names = ["billing", "search", "docs", "release", "onboarding", "api", "mobile", "infra", "support", "design"]
        for (i, name) in names.enumerated() {
            sessions.append(session(i % 2 == 0 ? "server" : "studio", name, ["done", "idle", "working"][i % 3], i + 2, Double(i) * 900 + 240, unread: i % 4 == 0))
        }
        // One the fleet paused while usage is low.
        if let at = sessions.firstIndex(where: { ($0["title"] as? String) == "support" }) {
            sessions[at]["usageTier"] = 1
            sessions[at]["pausedForUsage"] = ["since": time(DisplayClock.now.addingTimeInterval(-1800)), "until": time(DisplayClock.now.addingTimeInterval(4 * 86400)), "why": "30% of the week is left"]
        }
        // One that stopped to ask whether it may run a command.
        var deploy = session("server", "deploy", asking ? "blocked" : "working", names.count + 2, 30)
        if asking, var meta = deploy["meta"] as? [String: Any] {
            meta["prompt"] = [
                "id": "ask-1", "kind": "permission", "source": "hook", "optionsFrom": "screen",
                "tool": [
                    "name": "Bash",
                    "input": [
                        "command": "cd site/content && python3 - <<'EOF'\np = 'guide.md'\ns = open(p).read()\nopen(p, 'w').write(s.replace('$HOME', '$$HOME'))\nEOF\ngrep -n HOME guide.md | head",
                        "description": "Make the guide's example read its variables at run time",
                    ],
                ],
                "options": [["n": 1, "label": "Yes"], ["n": 2, "label": "No"]],
            ]
            deploy["meta"] = meta
        }
        sessions.append(deploy)
        // One on a harness the node can read and stop but not type into.
        var review = session("server", "review", "working", names.count + 3, 45)
        if var meta = review["meta"] as? [String: Any] {
            meta["harness"] = "pi"
            meta["capabilities"] = ["interrupt": true, "prompts": ["kinds": ["question"]], "transcript": true]
            review["meta"] = meta
        }
        sessions.append(review)
        return [
            "etag": "e\(rev)",
            "nodes": [
                ["name": "server", "machine": "server", "user": "sam", "version": "0.4.15", "online": true],
                ["name": "studio", "machine": "studio", "user": "sam", "version": "0.4.13", "online": true],
                ["name": "laptop", "machine": "laptop", "user": "sam", "version": "0.4.12", "online": false],
            ],
            "sessions": sessions,
            "view": view, "viewRev": viewRev,
        ]
    }

    /// A long conversation with the kinds of rows a real one has: short asks, long answers, lists, code, tools.
    private static func history() -> [[String: Any]] {
        let asks = ["Can you check why the build is slow?", "Ship it.", "What changed in the last release?", "Try again with the cache off", "Why do some rows show twice?"]
        let answers = [
            "The build spends most of its time linking. I moved the link step to the fast linker and it now takes **41 seconds**, down from 3 minutes.",
            "Three things changed:\n\n- The list keeps its place when older messages load.\n- Images are shown in the conversation.\n- A queued message can be sent now.\n\nNothing else is different.",
            "Here's the command I ran:\n\n```sh\ncargo build --release --timings\n```\n\nThe report is in `target/cargo-timings`. The slowest crate is the parser, which rebuilds whenever the grammar file changes, and that happens on every run because a build script touches it. I've stopped the script touching the file when nothing in it changed, and the second build is now a no-op as it should be.",
            "Done.",
            "I looked at four places this could come from and ruled out three. The remaining one is the retry loop: when the first request times out it starts a second while the first is still open, and both answers are applied. That explains the doubled rows you saw.\n\nI've made the second request wait for the first to end. A test now covers it.",
        ]
        var out: [[String: Any]] = []
        let start = Demo.launched.addingTimeInterval(-600 * 240)
        for i in 0..<600 {
            let at = time(start.addingTimeInterval(Double(i) * 240))
            let id = "\(UInt64(i) * step).0"
            switch i % 4 {
            case 0: out.append(["id": id, "kind": "user", "text": asks[(i / 4) % asks.count] + (Demo.numbered ? " (\(i / 4 + 1))" : ""), "at": at])
            case 1: out.append(["id": id, "kind": "tool", "at": at, "tool": ["id": "t\(i)", "name": "Bash", "summary": "cargo build --release"]])
            case 2: out.append(["id": id, "kind": "result", "at": at, "tool": ["id": "t\(i - 1)"], "text": "Finished in 41.2s"])
            default: out.append(["id": id, "kind": "assistant", "text": answers[(i / 4) % answers.count] + (Demo.numbered ? "\n\nAnswer \(i / 4 + 1)." : ""), "at": at])
            }
        }
        return out
    }
}
