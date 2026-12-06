import Foundation

#if canImport(FoundationNetworking)
    import FoundationNetworking
#endif
import Testing

@testable import FleetlayerCore

private struct Offline: Error {}

/// Answers every request from a closure, and can be told there's no connection.
struct Scripted: Transport {
    var answer: @Sendable (APIRequest) throws -> (Int, String)

    func send(_ request: APIRequest) async throws -> (status: Int, body: Data) {
        let (status, body) = try answer(request)
        return (status, Data(body.utf8))
    }
}

private func body(_ request: APIRequest) -> String {
    String(decoding: request.body ?? Data(), as: UTF8.self)
}

@Suite struct Requests {
    let planning = Session(node: "server", sessionId: "45be", tab: "planning")

    @Test func aRequestCarriesTheDevicesTokenAndKeepsAPlusSign() {
        let request = APIRequest.timeline("c++ build@server", .after(4096), agentId: "a1")
            .urlRequest(base: URL(string: "https://fleet.example/base")!, token: "fld_abc")
        #expect(request.url?.absoluteString == "https://fleet.example/base/v1/sessions/timeline?to=c%2B%2B%20build@server&after=4096&agentId=a1")
        #expect(request.value(forHTTPHeaderField: "Authorization") == "Bearer fld_abc")
        #expect(request.httpMethod == "GET" && request.httpBody == nil)
    }

    @Test func pagesAndRecords() {
        #expect(APIRequest.timeline("planning@server", .newest).query == [URLQueryItem(name: "to", value: "planning@server")])
        #expect(APIRequest.timeline("planning@server", .before(900)).query.last == URLQueryItem(name: "before", value: "900"))
        #expect(APIRequest.timeline("planning@server", .newest, tail: 65536).query.last == URLQueryItem(name: "tail", value: "65536"))
        #expect(APIRequest.timeline("planning@server", .after(9), tail: 65536).query.count == 2, "after takes no tail")
        let record = APIRequest.record("planning@server", of: ItemID("4096.2")!)
        #expect(record.path == "v1/sessions/record" && record.query.last == URLQueryItem(name: "at", value: "4096"))
    }

    @Test func whatIsPosted() {
        let message = OutboxMessage(
            id: "m-0001-abcd", to: "planning@server", text: "yes, split it", createdAt: Date(timeIntervalSince1970: 0),
            ifStatusChangedAt: "2026-11-29T10:00:00Z")
        let say = APIRequest.say(message)
        #expect(say.method == "POST" && say.path == "v1/sessions/say")
        #expect(
            body(say)
                == #"{"from":"the phone","messageId":"m-0001-abcd","text":"yes, split it","to":"planning@server"}"#
        )
        var anyway = message
        anyway.ifStatusChangedAt = nil
        #expect(!body(.say(anyway)).contains("ifStatusChangedAt"))
        #expect(
            body(.answer("planning@server", prompt: "p1", answers: [PromptAnswer(pick: 2), PromptAnswer(picks: [1, 3]), PromptAnswer(text: "later")]))
                == #"{"answers":[{"pick":2},{"picks":[1,3]},{"text":"later"}],"prompt":"p1","to":"planning@server"}"#)
        #expect(APIRequest.interrupt("planning@server").path == "v1/sessions/interrupt" && body(.interrupt("planning@server")) == #"{"to":"planning@server"}"#)
        #expect(APIRequest.sendNow("planning@server").path == "v1/sessions/send-now" && body(.sendNow("planning@server")) == #"{"to":"planning@server"}"#)
        #expect(APIRequest.restart("planning@server").path == "v1/sessions/restart" && body(.restart("planning@server")) == #"{"to":"planning@server"}"#)
        let own = FleetView(icons: ["planning@server": SessionIcon(text: "$", colour: HexColour("#2dd4bf"))], groups: [ViewGroup(id: "g1", label: "Work")])
        #expect(
            body(.putView(own, rev: 3))
                == ##"{"rev":3,"view":{"groups":[{"id":"g1","label":"Work","sessions":[]}],"icons":{"planning@server":{"colour":"#2dd4bf","text":"$"}}}}"##)
        var moved = own
        moved.groups.append(ViewGroup(id: "g2", label: "Home", sessions: ["planning@server"]))
        moved.move("planning@server", to: "g1")
        #expect(moved.groups.map(\.sessions) == [["planning@server"], []] && moved.group(of: "planning@server")?.id == "g1")
        moved.move("planning@server", to: nil)
        #expect(moved.group(of: "planning@server") == nil)
        let custom = arrange([planning], nodes: [], grouping: .custom, order: .alphabetical, view: own)
        #expect(custom.map(\.title) == ["Work", "Ungrouped"] && custom.map(\.sessions.count) == [0, 1] && custom[0].id == "group:g1")
        #expect(arrange([planning], nodes: [], grouping: .custom, order: .alphabetical, view: nil).map(\.title) == [nil])
        #expect(APIRequest.subagents("planning@server").path == "v1/sessions/subagents")
        let now = Date(timeIntervalSince1970: 1_796_000_000)
        let at = { (ago: TimeInterval) in ISO8601DateFormatter().string(from: now.addingTimeInterval(-ago)) }
        let agents = [
            Subagent(agentId: "a1", description: "Old and done", startedAt: at(9000), updatedAt: at(8000), finished: true),
            Subagent(agentId: "a2", kind: "Explore", startedAt: at(300), updatedAt: at(5)),
            Subagent(agentId: "a3", startedAt: at(4000), updatedAt: at(3000)),
            Subagent(agentId: "a4", startedAt: at(100), updatedAt: at(1), finished: true),
        ]
        #expect(agents.map { $0.running(now: now) } == [false, true, false, false], "one that stopped growing isn't running")
        #expect(subagentOrder(agents, now: now).map(\.agentId) == ["a2", "a4", "a3", "a1"])
        #expect(agents.map(\.name) == ["Old and done", "Explore", "a3", "a4"])
        #expect(body(.mark(planning, read: false)) == #"{"node":"server","read":false,"sessionId":"45be"}"#)
        #expect(body(.mark(planning, muted: true)) == #"{"muted":true,"node":"server","sessionId":"45be"}"#)
        #expect(body(.resume(planning)) == #"{"node":"server","sessionId":"45be"}"#)
        #expect(APIRequest.removeDevice("d1") == APIRequest(method: "DELETE", path: "v1/devices/d1"))
    }
}

@Suite struct Clients {
    let planning = Session(node: "server", sessionId: "45be", tab: "planning")

    @Test func answersAreRead() async throws {
        let client = Client(
            Scripted { request in
                switch request.path {
                case "v1/me": (200, #"{"person":{"id":"p_1","handle":"sam"},"tenant":"default","device":{"id":"d1","label":"Phone"}}"#)
                case "v1/devices": (200, #"{"devices":[{"id":"d1","label":"Phone","createdAt":1764400000000,"lastUsedAt":null,"current":true}]}"#)
                case "v1/sessions/mark": (200, #"{"mark":{"unread":true,"muted":false}}"#)
                case "v1/sessions/record": (200, #"{"sessionId":"45be","format":"claude-jsonl","record":{"type":"user"}}"#)
                default: (200, #"{"nodes":[],"sessions":[{"node":"server","sessionId":"45be","meta":{"status":"blocked","prompt":{"id":"p1","kind":"question","at":"2026-11-29T10:00:00Z","source":"hook","questions":[{"header":"Split","question":"Split the migration?","multiSelect":false,"options":[{"n":1,"label":"Yes"},{"n":2,"label":"No","description":"One step"}],"other":3}]}}}]}"#)
                }
            })
        #expect(try await client.me().person.handle == "sam")
        #expect(try await client.devices().first?.current == true)
        #expect(try await client.mark(planning, read: false) == SessionMark(unread: true, muted: false))
        #expect(try await client.record("planning@server", of: ItemID("0.0")!).count > 10)
        let prompt = try #require(try await client.fleet().sessions.first?.prompt)
        #expect(prompt.kind == .question && prompt.questions[0].options.map(\.label) == ["Yes", "No"])
        #expect(prompt.questions[0].other == 3 && prompt.options.isEmpty)
    }

    @Test func theFleetIsFollowedByWaitingForItToChange() async throws {
        let client = Client(
            Scripted { request in
                switch request.query.first?.value {
                case nil: (200, #"{"etag":"e1","nodes":[],"sessions":[]}"#)
                case "e1": (200, #"{"etag":"e2","nodes":[{"name":"server"}],"sessions":[]}"#)
                default: (200, #"{"unchanged":true,"etag":"e2"}"#)
                }
            })
        let first = try await client.fleet()
        #expect(first.etag == "e1")
        let second = try #require(try await client.fleet(after: first))
        #expect(second.etag == "e2" && second.nodes.map(\.name) == ["server"])
        #expect(try await client.fleet(after: second) == nil)
        #expect(APIRequest.fleet(unless: "e2", wait: 50).query.map(\.value) == ["e2", "50"])
    }

    @Test func whatGoesWrongHasAName() async {
        func failure(_ status: Int, _ text: String = "") async -> APIError? {
            do {
                _ = try await Client(Scripted { _ in (status, text) }).fleet()
                return nil
            } catch {
                return error
            }
        }
        #expect(await failure(401) == .signedOut)
        #expect(await failure(403, #"{"code":-32011,"message":"sam may not read it"}"#) == .refused("sam may not read it"))
        #expect(await failure(404) == .notFound)
        #expect(await failure(409, "the prompt is gone") == .conflict("the prompt is gone"))
        #expect(await failure(429) == .tooManyRequests)
        #expect(await failure(503) == .nodeOffline)
        #expect(await failure(500) == .server(500))
        #expect(await failure(200, "<html>") == .unreadable)
        let offline = Client(Scripted { _ in throw Offline() })
        do {
            _ = try await offline.fleet()
            Issue.record("no connection is an error")
        } catch {
            #expect(error == .unreachable && error.isTemporary)
        }
        #expect(APIError.signedOut.isTemporary == false)
    }

    @Test func aSendThatGotNoAnswerIsTriedAgainWithTheSameID() async {
        let message = OutboxMessage(id: "m-0001-abcd", to: "planning@server", text: "go", createdAt: Date(), ifStatusChangedAt: nil)
        #expect(await Client(Scripted { _ in throw Offline() }).say(message) == .noAnswer)
        #expect(await Client(Scripted { _ in (200, #"{"done":"typed","repeat":true}"#) }).say(message) == .sent)
        #expect(await Client(Scripted { _ in (409, #"{"error":"outcome_unknown"}"#) }).say(message) == .outcomeUnknown)
    }
}

/// What a scripted control plane was sent, and what it answers next.
private final class Line: @unchecked Sendable {
    private let lock = NSLock()
    private var answers: [(Int, String)?]
    private(set) var sent: [String] = []
    private(set) var saves = 0

    init(_ answers: [(Int, String)?]) { self.answers = answers }

    func answer(_ request: APIRequest) throws -> (Int, String) {
        lock.lock()
        defer { lock.unlock() }
        struct Said: Decodable { var messageId: String }
        sent.append((try? JSONDecoder().decode(Said.self, from: request.body ?? Data()))?.messageId ?? "?")
        guard let next = answers.isEmpty ? (200, "{}") : answers.removeFirst() else { throw Offline() }
        return next
    }

    func saved() {
        lock.lock()
        saves += 1
        lock.unlock()
    }
}

@Suite struct Senders {
    private func message(_ id: String, to: String = "api@server") -> OutboxMessage {
        OutboxMessage(id: id, to: to, text: "go", createdAt: Date(timeIntervalSince1970: 0), ifStatusChangedAt: nil)
    }

    @Test func eachSessionsMessagesGoInOrderAndABusyOneWaitsItsTurn() async {
        // api is working when its first message arrives; ci's goes through.
        let line = Line([(409, #"{"code":-32012,"message":"working"}"#), (200, "{}")])
        let sender = Sender(Client(Scripted { try line.answer($0) }), outbox: Outbox()) { _ in line.saved() }
        await sender.enqueue(message("a1-000000"))
        await sender.enqueue(message("a2-000000"))
        await sender.enqueue(message("c1-000000", to: "ci@laptop"))
        #expect(await sender.drain() == true)
        #expect(line.sent == ["a1-000000", "c1-000000"], "a2 never overtakes a1")
        #expect(await sender.outbox.messages.map(\.id) == ["a1-000000", "a2-000000"])
        #expect(await sender.drain() == false)
        #expect(line.sent == ["a1-000000", "c1-000000", "a1-000000", "a2-000000"])
        #expect(await sender.outbox.messages.isEmpty && line.saves == 3 + 8)
    }

    @Test func noAnswerMeansTheSameIDAgainAndAHeldMessageStopsItsSession() async {
        let line = Line([nil, (200, #"{"repeat":true}"#), (409, #"{"error":"moved_on"}"#)])
        let sender = Sender(Client(Scripted { try line.answer($0) }), outbox: Outbox()) { _ in }
        await sender.enqueue(message("a1-000000"))
        #expect(await sender.drain() == true)
        #expect(await sender.outbox.messages[0].unanswered)
        await sender.enqueue(message("a2-000000"))
        await sender.enqueue(message("a3-000000"))
        #expect(await sender.drain() == false, "a2 is held for the person: nothing to try again by itself")
        #expect(line.sent == ["a1-000000", "a1-000000", "a2-000000"])
        #expect(await sender.outbox.messages.map(\.state) == [.held(.movedOn), .queued])
        await sender.change { $0.sendAnyway("a2-000000", newID: "unused") }
        #expect(await sender.drain() == false)
        #expect(await sender.outbox.messages.isEmpty && line.sent.suffix(2) == ["a2-000000", "a3-000000"])
    }

    @Test func aMessageOnItsWayWhenTheAppClosedGoesAgain() async {
        var saved = Outbox()
        saved.enqueue(message("a1-000000"))
        saved.sending("a1-000000")
        let line = Line([])
        let sender = Sender(Client(Scripted { try line.answer($0) }), outbox: saved) { _ in }
        #expect(await sender.drain() == false)
        #expect(line.sent == ["a1-000000"])
    }
}

@Suite struct TakingAMessageBack {
    private func withdrawn(_ status: Int, _ body: String) async throws -> Withdrawn {
        try await Client(Scripted { request in
            #expect(request.path == "v1/sessions/withdraw")
            return (status, body)
        }).withdraw("api@laptop", messageId: "m1")
    }

    @Test func onlyDeliveredMeansItWentIn() async throws {
        #expect(try await withdrawn(200, #"{"done":"withdrawn"}"#) == .clear)
        #expect(try await withdrawn(404, "") == .clear)
        // Out of the session's queue, with its text to change.
        #expect(try await withdrawn(200, #"{"done":"unqueued","text":"Add a section"}"#) == .unqueued("Add a section", others: []))
        #expect(try await withdrawn(200, #"{"done":"withdrawn","with":["m2","m3"]}"#) == .tookOut(with: ["m2", "m3"]))
        #expect(try await withdrawn(200, #"{"done":"withdrawn"}"#) == .clear)
        #expect(try await withdrawn(409, #"{"error":"queue_in_box","message":"x","data":{"inBox":[{"messageId":"m1","text":"a"},{"messageId":"m2","text":"b"}]}}"#) == .notYet("Your 2 waiting messages are in the session's input line now. Edit one again to take them out."))
        #expect(try await withdrawn(200, #"{"done":"unqueued","text":"a","others":[{"messageId":"m2","text":"b"}],"left":[{"messageId":"m3","text":"c"}]}"#) == .unqueued("a", others: ["b"]))
        #expect(try await withdrawn(409, #"{"error":"conflict","message":"It's being read.","data":{"reason":"read"}}"#) == .notYet("It's being read."))
        #expect(try await withdrawn(409, #"{"error":"delivered"}"#) == .delivered)
        #expect(try await withdrawn(409, #"{"error":"in_flight"}"#) == .notYet(nil))
        let prompt = #"{"code":-32012,"message":"api is showing a prompt","data":{"reason":"prompt"}}"#
        #expect(try await withdrawn(409, prompt) == .notYet("api is showing a prompt"))
        await #expect(throws: APIError.self) { try await withdrawn(400, "another session's message") }
    }
}

@Suite struct ImagesInAMessage {
    static let png = Data([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 1, 2])
    let shown = ShownImage(caption: "", path: "/tmp/a.png")

    /// Pieces of four bytes of `whole`, as a fleet that says the image is `type` and `size(offset)` long.
    fileprivate static func fleet(_ whole: Data, type: String = "png", size: @escaping @Sendable (Int) -> Int) -> Client<Scripted> {
        Client(Scripted { request in
            let query = Dictionary(uniqueKeysWithValues: request.query.map { ($0.name, $0.value ?? "") })
            #expect(request.path == "v1/sessions/image" && query["at"] == "4096" && query["path"] == "/tmp/a.png")
            let from = Int(query["offset"] ?? "0")!
            let piece = Data(whole[from..<min(from + 4, whole.count)])
            return (200, #"{"sessionId":"s","type":"\#(type)","size":\#(size(from)),"offset":\#(from),"next":\#(from + piece.count),"data":"\#(piece.base64EncodedString())"}"#)
        })
    }

    @Test func anImageIsALineOfItsOwnWithAnAbsolutePath() {
        let text = "Here it is:\r\n\r\n![the page](/tmp/shot one.png)\r\n\nand ![x](/tmp/b.png) inline\n```\n![in code](/tmp/c.png)\n```\n![](~/shots/d.jpg)"
        #expect(ShownImage.parts(of: text) == [
            .text("Here it is:"),
            .image(ShownImage(caption: "the page", path: "/tmp/shot one.png")),
            .text("and ![x](/tmp/b.png) inline\n```\n![in code](/tmp/c.png)\n```"),
            .image(ShownImage(caption: "", path: "~/shots/d.jpg")),
        ])
        #expect(ShownImage.parts(of: "plain") == [.text("plain")])
    }

    /// The lines the node's own rule is tested with: the app draws exactly the images a node serves.
    @Test func theAppAndTheNodeAgreeOnWhichLinesAreImages() throws {
        struct Case: Decodable {
            var text: String
            var paths: [String]
        }
        let file = URL(fileURLWithPath: #filePath).deletingLastPathComponent().appendingPathComponent("image-lines.json")
        let cases = try JSONDecoder().decode([Case].self, from: Data(contentsOf: file))
        #expect(cases.count > 10)
        for c in cases {
            let paths = ShownImage.parts(of: c.text).compactMap { part -> String? in
                if case .image(let image) = part { image.path } else { nil }
            }
            #expect(paths == c.paths, "\(c.text.debugDescription)")
        }
    }

    @Test func anImageIsReadInPiecesUntilItsWhole() async throws {
        let image = try await Self.fleet(Self.png) { _ in 10 }.image("api@laptop", shown, in: ItemID(offset: 4096, index: 0))
        #expect(image == LoadedImage(type: "png", data: Self.png))
    }

    @Test func onlyAnImageThatIsWhatItSaysIsKept() async {
        let tiff = Data([0x49, 0x49, 0x2A, 0x00, 1, 2, 3, 4, 5, 6])
        let item = ItemID(offset: 4096, index: 0)
        // Other bytes under a type the app shows, a type it doesn't, a length that changes, more than it said.
        for client in [
            Self.fleet(tiff) { _ in 10 }, Self.fleet(Self.png, type: "tiff") { _ in 10 },
            Self.fleet(Self.png) { $0 == 0 ? 10 : 9 }, Self.fleet(Self.png) { _ in 6 },
        ] {
            await #expect(throws: APIError.unreadable) { _ = try await client.image("api@laptop", shown, in: item) }
        }
    }

    @Test func anImageThatNeverArrivesOrIsRefusedPartWayIsGivenUpOn() async {
        let item = ItemID(offset: 0, index: 0)
        let empty = Client(Scripted { _ in (200, #"{"sessionId":"s","type":"png","size":10,"offset":0,"next":0,"data":""}"#) })
        await #expect(throws: APIError.unreadable) { _ = try await empty.image("api@laptop", shown, in: item) }
        let limited = Client(Scripted { request in
            request.query.contains { $0.name == "offset" }
                ? (429, "too many images this minute")
                : (200, #"{"sessionId":"s","type":"png","size":10,"offset":0,"next":4,"data":"\#(Self.png.prefix(4).base64EncodedString())"}"#)
        })
        await #expect(throws: APIError.self) { _ = try await limited.image("api@laptop", shown, in: item) }
    }
}

@Suite struct ALeftMessageTheNodeCantCheck {
    let body = #"{"code":-32012,"message":"it's in the input line as a pasted block","data":{"typed":"left","reason":"left_unchecked"}}"#

    @Test func stopsBeingTriedAndIsShown() {
        #expect(SendOutcome(status: 409, body: Data(body.utf8)) == .leftGone("it's in the input line as a pasted block"))
        // Behind a prompt it's still on its way: tried again.
        let prompt = #"{"code":-32012,"message":"behind a prompt","data":{"typed":"left","reason":"prompt"}}"#
        #expect(SendOutcome(status: 409, body: Data(prompt.utf8)) == .tryLater("behind a prompt", left: true))
    }

    @Test func isSimplyRemovedWhenDeleted() async throws {
        let body = body
        let client = Client(Scripted { _ in (409, body) })
        #expect(try await client.withdraw("api@laptop", messageId: "m1") == .clear)
    }
}

@Suite struct PicturesWithAMessage {
    private let png = Data([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4])

    @Test func aSayCarriesItsPicturesAsBase64WithTheirKind() throws {
        let message = OutboxMessage(id: "m-12345678", to: "planning@server", text: "", createdAt: .now, ifStatusChangedAt: nil, images: ["a.png"])
        let image = try #require(SayImage(png))
        let body = String(decoding: try #require(APIRequest.say(message, images: [image]).body), as: UTF8.self)
        #expect(body.contains(#""images":[{"#) && body.contains(#""mediaType":"image\/png""#) && body.contains(png.base64EncodedString()))
        #expect(!String(decoding: try #require(APIRequest.say(message).body), as: UTF8.self).contains("images"))
        #expect(SayImage(Data("#!/bin/sh".utf8)) == nil)
        #expect(SayImage(png + Data(count: SayImage.maxBytes)) == nil)
    }

    @Test func aMessageWhosePictureIsGoneIsNotSentWithoutIt() async {
        let asked = Counter()
        let client = Client(Scripted { _ in
            asked.add()
            return (200, #"{"done":"typed"}"#)
        })
        var outbox = Outbox()
        outbox.enqueue(OutboxMessage(id: "m-12345678", to: "planning@server", text: "look", createdAt: .now, ifStatusChangedAt: nil, images: ["gone.png"]))
        let sender = Sender(client, outbox: outbox) { _ in }
        await sender.pictures { _ in nil }
        await sender.drain()
        #expect(asked.count == 0)
        if case .failed(let why) = await sender.outbox.messages.first?.state { #expect(why.contains("picture")) } else { Issue.record("not failed") }
    }

    @Test func anOutboxSavedBeforePicturesStillLoads() throws {
        let old = #"{"id":"m-12345678","to":"a@b","text":"hi","createdAt":0,"state":{"queued":{}},"unanswered":false}"#
        let message = try JSONDecoder().decode(OutboxMessage.self, from: Data(old.utf8))
        #expect(message.images == nil && message.text == "hi")
    }
}

private final class Counter: @unchecked Sendable {
    private let lock = NSLock()
    private var n = 0
    var count: Int { lock.withLock { n } }
    func add() { lock.withLock { n += 1 } }
}
