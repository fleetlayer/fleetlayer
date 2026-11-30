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
}
