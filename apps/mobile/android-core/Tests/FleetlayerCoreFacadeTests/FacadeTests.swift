import Foundation
import Testing

@testable import FleetlayerCoreFacade

private func call(_ method: String, _ input: String) throws -> [String: Any] {
    let out = Facade.call(method, Data(input.utf8))
    return try #require(try JSONSerialization.jsonObject(with: out) as? [String: Any])
}

@Suite struct TheFacade {
    @Test func whatAMessageSays() throws {
        let out = try call("spoken", #"{"text": "From the phone: Two\nPictures:[Image #3] [Image #4]"}"#)
        #expect(out["ok"] as? String == "Two")
    }

    @Test func aMethodItDoesNotHaveIsAnError() throws {
        let error = try #require(try call("nothing", "{}")["error"] as? [String: Any])
        #expect(error["kind"] as? String == "unknownMethod")
    }

    @Test func theOutboxKeepsItsOrder() throws {
        let first = try call("outbox", #"{"op": {"kind": "enqueue", "id": "m1", "to": "planning@server", "text": "hi", "createdAtMs": 1}}"#)
        let held = try JSONSerialization.data(withJSONObject: try #require((first["ok"] as? [String: Any])?["outbox"]))
        let recorded = try call(
            "outbox",
            #"{"outbox": \#(String(decoding: held, as: UTF8.self)), "op": {"kind": "record", "id": "m1", "status": 409, "body": "{\"error\": \"outcome_unknown\"}"}}"#)
        let messages = try #require((recorded["ok"] as? [String: Any])?["messages"] as? [[String: Any]])
        #expect(messages.first?["state"] as? String == "held" && messages.first?["why"] as? String == "outcomeUnknown")
    }

    /// Whatever an app hands over, the answer is `ok` or `error`: a trap here would take the whole app down.
    @Test func inputThatMakesNoSenseIsAnErrorNotACrash() throws {
        let big = "18446744073709551615"
        let inputs = [
            "", "[]", "null", "{}", #"{"text": 5}"#, #"{"fleet": {}}"#, #"{"fleet": {"nodes": [], "sessions": [{}]}}"#,
            #"{"fleet": {"nodes": [], "sessions": []}, "nowMs": 1e300, "justFinished": -1e300, "grouping": "sideways"}"#,
            #"{"request": {"kind": "after", "cursor": \#(big)}, "page": {"sessionId": "s", "epoch": "e", "size": \#(big), "offset": \#(big), "next": \#(big), "items": []}}"#,
            #"{"request": {"kind": "before", "cursor": 0}, "page": {"sessionId": "s", "epoch": "e", "size": 0, "offset": 0, "next": 0, "items": [{"id": "\#(big).\#(big)", "kind": "tool"}, {"id": "0.0", "kind": "result"}, {"id": "x", "kind": "user"}]}}"#,
            #"{"request": {"kind": "sideways"}, "page": {}}"#, #"{"timeline": {}, "open": ["nothing"], "all": true}"#,
            #"{"op": {"kind": "record", "id": "nobody", "status": -5}}"#, #"{"op": {"kind": "sendAnyway", "id": "nobody"}}"#,
            #"{"op": {"kind": "enqueue", "id": "m", "to": "", "text": "", "createdAtMs": -1e300, "images": []}}"#,
            #"{"op": {"kind": "edit"}}"#, #"{"outbox": [], "op": {"kind": "show"}}"#,
        ]
        for method in ["spoken", "sayProblem", "arrange", "timelineApply", "timelineRows", "outbox", "_trap", ""] {
            for input in inputs {
                let out = try #require(try JSONSerialization.jsonObject(with: Facade.call(method, Data(input.utf8))) as? [String: Any])
                #expect(out["ok"] != nil || out["error"] != nil, "\(method) \(input)")
            }
        }
    }

    /// A control plane's address that isn't one is refused before the core builds a URL from it.
    @Test func anAddressThatIsNotOneIsRefused() async throws {
        for base in ["", "not an address", "ftp://example.invalid", "https://", "/v1"] {
            let out = await Facade.start("sessions", Data(#"{"base": "\#(base)"}"#.utf8)) { _ in (200, Data("{}".utf8)) }
            let error = try #require((try JSONSerialization.jsonObject(with: out) as? [String: Any])?["error"] as? [String: Any])
            #expect(error["kind"] as? String == "badInput", "\(base)")
        }
        // And what a control plane answers is the core's to read: nonsense is `unreadable`, never a crash.
        let out = await Facade.start("sessions", Data(#"{"base": "https://fleet.invalid/"}"#.utf8)) { _ in (200, Data("[1, 2".utf8)) }
        let error = try #require((try JSONSerialization.jsonObject(with: out) as? [String: Any])?["error"] as? [String: Any])
        #expect(error["kind"] as? String == "unreadable")
    }

    /// A sender sends what's put in its outbox through the host, and has the outbox saved around every try.
    @Test func aSenderSendsInOrderAndSavesThroughTheHost() async throws {
        let host = Host()
        func start(_ method: String, _ input: String) async throws -> [String: Any] {
            let out = await Facade.start(method, Data(input.utf8)) { try await host.answer($0) }
            return try #require(try JSONSerialization.jsonObject(with: out) as? [String: Any])
        }
        func enqueue(_ id: String) -> String {
            #"{"sender": "test-fleet", "op": {"kind": "enqueue", "id": "\#(id)", "to": "planning@server", "text": "\#(id)", "createdAtMs": 1}}"#
        }
        let none = try #require(try await start("senderDrain", #"{"sender": "test-fleet"}"#)["error"] as? [String: Any])
        #expect(none["kind"] as? String == "badInput")
        #expect(try await start("senderOpen", #"{"sender": "test-fleet", "base": "https://fleet.invalid/"}"#)["ok"] != nil)
        _ = try await start("senderChange", enqueue("m1"))
        _ = try await start("senderChange", enqueue("m2"))
        // A change that can't be read touches nothing.
        #expect(try await start("senderChange", #"{"sender": "test-fleet", "op": {"kind": "edit"}}"#)["error"] != nil)
        // No answer to the first try: it stays, to go again under the same ID, and the second waits behind it.
        await host.script([nil, (200, "{}"), (200, "{}")])
        var drained = try #require(try await start("senderDrain", #"{"sender": "test-fleet"}"#)["ok"] as? [String: Any])
        #expect(drained["later"] as? Bool == true)
        drained = try #require(try await start("senderDrain", #"{"sender": "test-fleet"}"#)["ok"] as? [String: Any])
        #expect(drained["later"] as? Bool == false)
        #expect(((drained["now"] as? [String: Any])?["messages"] as? [Any])?.isEmpty == true)
        #expect(await host.said == ["m1", "m1", "m2"])
        let saves = await host.saves
        #expect(saves["outbox"] ?? 0 >= 8 && saves["tries"] == 3)
        #expect(await host.owners == ["test-fleet"])
        #expect(try await start("senderClose", #"{"sender": "test-fleet"}"#)["ok"] as? Bool == true)
    }

    @Test func startsThatMakeNoSenseAreErrorsNotCrashes() async throws {
        for method in ["sessions", "timeline", "senderOpen", "senderChange", "senderDrain", "senderClose", ""] {
            for input in ["", "[]", "{}", #"{"sender": 5}"#, #"{"sender": "", "base": "x"}"#, #"{"sender": "nobody", "op": {"kind": "sideways"}}"#] {
                let out = await Facade.start(method, Data(input.utf8)) { _ in (200, Data()) }
                let answer = try #require(try JSONSerialization.jsonObject(with: out) as? [String: Any])
                #expect(answer["ok"] != nil || answer["error"] != nil, "\(method) \(input)")
            }
        }
    }
}

/// A host that answers from a script and counts what it's asked to keep.
private actor Host {
    private var answers: [(Int, String)?] = []
    var said: [String] = []
    var saves: [String: Int] = [:]
    var owners: Set<String> = []

    func script(_ answers: [(Int, String)?]) { self.answers = answers }

    func answer(_ request: HostRequest) throws -> (status: Int, body: Data) {
        struct NoAnswer: Error {}
        struct Said: Decodable { var messageId: String }
        switch request.kind {
        case "save":
            saves[request.name ?? "", default: 0] += 1
            owners.insert(request.owner ?? "")
            return (200, Data())
        case "http":
            said.append((try? JSONDecoder().decode(Said.self, from: request.body ?? Data()))?.messageId ?? "?")
            guard !answers.isEmpty, let answer = answers.removeFirst() else { throw NoAnswer() }
            return (answer.0, Data(answer.1.utf8))
        default: return (404, Data())
        }
    }
}
