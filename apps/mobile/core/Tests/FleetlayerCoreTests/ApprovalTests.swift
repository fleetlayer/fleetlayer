import Foundation
import Testing

@testable import FleetlayerCore

/// A stand-in for SHA-256 (the platform's in an app): the bytes' count and first byte, so a test can see what was hashed.
private func counted(_ data: Data) -> Data { Data([UInt8(data.count), data.first ?? 0] + [UInt8](repeating: 0xAB, count: 30)) }

@Suite struct Approving {
    private let request = Approval(
        id: "ap_1", from: "deploy@build", verb: "reveal", to: "secrets:prod", detail: "{\"why\":\"é\"}", holdMs: 0,
        createdAt: 1_795_000_000_000, status: "pending")

    @Test func aDecisionSignsEveryFieldItShowsWithItsLengthInBytes() {
        let bytes = ApproverBytes.decision(request, approve: true, sha256: counted)
        let hash = "0c7b" + String(repeating: "ab", count: 30)
        #expect(
            String(decoding: bytes, as: UTF8.self) == """
                fleetlayer approval decision v1
                id 4:ap_1
                decision 7:approve
                from 12:deploy@build
                verb 6:reveal
                to 12:secrets:prod
                detail-sha256 64:\(hash)
                hold-ms 1:0
                created-at 13:1795000000000

                """)
        // A refusal, no detail, and a value whose bytes outnumber its characters.
        var other = request
        (other.detail, other.to, other.holdMs) = (nil, "café", 600_000)
        let refused = String(decoding: ApproverBytes.decision(other, approve: false, sha256: counted), as: UTF8.self)
        #expect(refused.contains("decision 6:refuse\n") && refused.contains("to 5:café\n"))
        #expect(refused.contains("detail-sha256 1:-\n") && refused.contains("hold-ms 6:600000\n"))
        // A line break inside a value can't pass for another line: its length says where the value ends.
        other.verb = "x\nto 3:all"
        #expect(String(decoding: ApproverBytes.decision(other, approve: true, sha256: counted), as: UTF8.self).contains("verb 10:x\nto 3:all\n"))
    }

    /// The vector the control plane's own test asserts (`canonical_bytes_match_the_shared_test_vector`), byte for
    /// byte. The detail's SHA-256 is the vector's (the platform computes it in an app).
    @Test func theBytesMatchTheControlPlanesTestVector() {
        let detail = #"{"why":"déploy the infra"}"#
        let shared = Approval(
            id: "ap_test1", from: "infra é@mac", verb: "call", to: "tool:1password/reveal/abc@secrets#def", detail: detail,
            holdMs: 0, createdAt: 1_796_000_000_000, status: "pending")
        let digest = "e43d6f66cc5796f4581b5c9b7ee754f17fa715ff0bee2f5d1e9ca1bdfe9364f3"
        let bytes = ApproverBytes.decision(shared, approve: true) { hashed in
            #expect(hashed == Data(detail.utf8))
            return Data(stride(from: 0, to: 64, by: 2).map { at in
                UInt8(digest[digest.index(digest.startIndex, offsetBy: at)..<digest.index(digest.startIndex, offsetBy: at + 2)], radix: 16)!
            })
        }
        #expect(
            String(decoding: bytes, as: UTF8.self)
                == "fleetlayer approval decision v1\nid 8:ap_test1\ndecision 7:approve\nfrom 12:infra é@mac\nverb 4:call\nto 37:tool:1password/reveal/abc@secrets#def\ndetail-sha256 64:\(digest)\nhold-ms 1:0\ncreated-at 13:1796000000000\n")
    }

    /// v2 (sc-8761): the shared vector the control plane's test asserts too, bound to the fleet the device paired with.
    @Test func v2BytesMatchTheSharedVectorFromThePairingsFleet() throws {
        let detail = #"{"why":"déploy the infra"}"#
        let shared = Approval(
            id: "ap_test1", from: "infra é@mac", verb: "call", to: "tool:1password/reveal/abc@secrets#def", detail: detail,
            holdMs: 0, createdAt: 1_796_000_000_000, status: "pending")
        let digest = "e43d6f66cc5796f4581b5c9b7ee754f17fa715ff0bee2f5d1e9ca1bdfe9364f3"
        let sha: (Data) -> Data = { _ in
            Data(stride(from: 0, to: 64, by: 2).map { at in
                UInt8(digest[digest.index(digest.startIndex, offsetBy: at)..<digest.index(digest.startIndex, offsetBy: at + 2)], radix: 16)!
            })
        }
        let paired = ApproverFleet(id: "default", name: "Home", issuer: "https://signin.example.com/")
        // The control plane's word on the fleet only has to agree; the bytes come from the pairing (its issuer without
        // the trailing slash, its own name never signed).
        let said = ApproverFleet(id: "default", name: "Renamed", issuer: "https://signin.example.com")
        let fetched = ApprovalAnswer(request: shared, line: "", fleet: said)
        let bytes = try ApproverBytes.decision(fetched, approve: true, pairedWith: paired, sha256: sha)
        #expect(
            String(decoding: bytes, as: UTF8.self)
                == "fleetlayer approval decision v2\nid 8:ap_test1\ntenant 7:default\nissuer 26:https://signin.example.com\ndecision 7:approve\nfrom 12:infra é@mac\nverb 4:call\nto 37:tool:1password/reveal/abc@secrets#def\ndetail-sha256 64:\(digest)\nhold-ms 1:0\ncreated-at 13:1796000000000\n")
        // No sign-in service: "-".
        let bare = ApproverFleet(id: "default", name: "Home", issuer: nil)
        let none = try ApproverBytes.decision(ApprovalAnswer(request: shared, line: "", fleet: bare), approve: true, pairedWith: bare, sha256: sha)
        #expect(String(decoding: none, as: UTF8.self).contains("\nissuer 1:-\n"))
    }

    /// A request the control plane says is in another fleet (another tenant, another install's sign-in service), or
    /// that doesn't say, is refused: nothing to sign.
    @Test func aRequestFromAnotherFleetIsNeverSigned() {
        let paired = ApproverFleet(id: "default", name: "Home", issuer: "https://signin.example.com")
        for said in [
            ApproverFleet(id: "t_other", name: "Home", issuer: "https://signin.example.com"),
            ApproverFleet(id: "default", name: "Home", issuer: "https://signin.elsewhere.example"),
            ApproverFleet(id: "default", name: "Home", issuer: nil),
            nil,
        ] {
            let fetched = ApprovalAnswer(request: request, line: "", fleet: said)
            #expect(throws: OtherFleet.self) {
                try ApproverBytes.decision(fetched, approve: true, pairedWith: paired, sha256: counted)
            }
            #expect(throws: OtherFleet.self) {
                try ApproverBytes.decision(fetched, approve: false, pairedWith: paired, sha256: counted)
            }
        }
        let other = OtherFleet(paired: paired, said: ApproverFleet(id: "t_other", name: "Acme", issuer: nil))
        #expect(other.description.contains("Acme") && other.description.contains("Home"))
    }

    @Test func theFleetComesWithTheRequestAndTheEnrolment() throws {
        let answer = try JSONDecoder().decode(ApprovalAnswer.self, from: Data("""
            {"request": {"id": "ap_1", "from": "a@b", "verb": "call", "to": "tool:x@b", "holdMs": 0, "createdAt": 1,
             "status": "pending"}, "line": "x", "fleet": {"id": "default", "name": "Home", "issuer": null}}
            """.utf8))
        #expect(answer.fleet == ApproverFleet(id: "default", name: "Home", issuer: nil))
        let enrolled = try JSONDecoder().decode(EnrolledApprover.self, from: Data("""
            {"id": "apk_1", "request": "ap_2", "fleet": {"id": "default", "name": "Home", "issuer": "https://s.example"}}
            """.utf8))
        #expect(enrolled.fleet?.issuerLine == "https://s.example")
    }

    /// The new text in full is never coloured as a diff, even when its lines look like one (sc-8682 review).
    @Test func theNewTextInFullIsNeverMarkedAsADiff() {
        let detail = """
            THE CHANGE (built by Fleetlayer from the file as it is):
            @@ -1 +1 @@
            -old
            +new
            THE NEW TEXT IN FULL (20 bytes, sha256 x):
            @@ -9 +9 @@
            +looks added
            -looks removed
            """
        let lines = FleetlayerDetail(detail).lines
        #expect(lines.filter { $0.mark != nil }.map(\.text) == ["-old", "+new"])
        // A reason that starts like the full-text header doesn't turn off the real change's marks.
        let tricky = FleetlayerDetail(FleetlayerDetail.reasonLabel + "\nTHE NEW TEXT IN FULL (1 byte):\n\n" + detail)
        #expect(tricky.lines.filter { $0.mark != nil }.map(\.text) == ["-old", "+new"])
        #expect(tricky.reason == "THE NEW TEXT IN FULL (1 byte):")
    }

    @Test func aReadSignsItsKeyItsRequestAndTheTime() {
        #expect(
            String(decoding: ApproverBytes.read(key: "apk_9", request: "*", at: 1_795_000_000_123), as: UTF8.self)
                == "fleetlayer approver read v1\nkey apk_9\nrequest *\nat 1795000000123\n")
    }

    @Test func aSignatureGoesInTheHeadersAndADecisionNeverSaysForHowLong() throws {
        let signature = ApproverSignature(key: "apk_9", signature: Data([1, 2, 3]), at: 5)
        let read = try #require(APIRequest.approval("ap_1", signature))
        #expect(read.path == "v1/approvals/ap_1" && read.method == "GET")
        #expect(read.headers == ["Fleetlayer-Approver-Key": "apk_9", "Fleetlayer-Approver-Signature": "AQID", "Fleetlayer-Approver-Time": "5"])
        let decide = try #require(APIRequest.decide("ap_1", approve: true, ApproverSignature(key: "apk_9", signature: Data([1]))))
        #expect(decide.method == "POST" && String(decoding: decide.body ?? Data(), as: UTF8.self) == #"{"approve":true}"#)
        #expect(decide.headers["Fleetlayer-Approver-Time"] == nil)
        #if !os(Android)
            let sent = read.urlRequest(base: URL(string: "https://fleet.example")!, token: nil)
            #expect(sent.value(forHTTPHeaderField: "Authorization") == nil)
            #expect(sent.value(forHTTPHeaderField: "Fleetlayer-Approver-Key") == "apk_9")
        #endif
    }

    @Test func onlyAnIDGoesIntoAnAddress() {
        #expect(Approval.isID("ap_1") && Approval.isID("apk-9Z"))
        for bad in ["", "../devices", "ap_1/x", "ap_1?for=1", "ap 1", "ap_1\n", "é", String(repeating: "a", count: 129)] {
            #expect(!Approval.isID(bad) && APIRequest.approval(bad) == nil, "\(bad)")
            #expect(APIRequest.decide(bad, approve: true, ApproverSignature(key: "k", signature: Data())) == nil)
        }
    }

    @Test func aRequestIsReadAsTheControlPlaneSendsItAndSaysItsReason() throws {
        let json = #"""
            {"request": {"id": "ap_1", "from": "deploy@build", "verb": "reveal", "to": "secrets:prod", "holdMs": 600000,
              "detail": "{\"refs\":[\"op://a/b/c\",\"op://a/b/d\"],\"command\":\"make release\",\"cwd\":\"/home/sam/app\",\"why\":\"the weekly release\"}",
              "createdAt": 1795000000000, "status": "pending", "new": true},
             "line": "deploy@build may reveal secrets:prod\nsecond line"}
            """#
        let answer = try JSONDecoder().decode(ApprovalAnswer.self, from: Data(json.utf8))
        #expect(answer.request.isPending && answer.request.holds == "For 10 minutes")
        #expect(answer.decides, "a control plane that doesn't say: decided here, as before")
        let readOnly = try JSONDecoder().decode(ApprovalAnswer.self, from: Data(json.replacingOccurrences(of: #""line":"#, with: #""mayDecide": false, "line":"#).utf8))
        #expect(!readOnly.decides, "someone who isn't an admin: their own request, read-only")
        #expect(RevealDetail(answer.request.detail)?.refs.count == 2)
        #expect(answer.reason() == "deploy@build may reveal secrets:prod. 2 secrets to run make release: the weekly release")
        #expect(answer.reason(most: 20) == "deploy@build may re…" && answer.reason(most: 20).count == 20)
        #expect(answer.parts == nil, "an older control plane sends only the line")
        let parted = try JSONDecoder().decode(ApprovalAnswer.self, from: Data(json.replacingOccurrences(of: #""line":"#, with: #""parts": [{"t": "name", "s": "deploy"}, {"t": "text", "s": " on "}, {"t": "machine", "s": "build"}, {"t": "sparkle", "s": "!"}], "line":"#).utf8))
        #expect(parted.parts == [LinePart(.name, "deploy"), LinePart(.text, " on "), LinePart(.machine, "build"), LinePart(.text, "!")], "a kind it doesn't know is text")
        // No detail, and a detail that's only words: neither is read as a reveal, and neither breaks the line.
        var plain = answer
        plain.request.detail = "please\nnow"
        #expect(RevealDetail(plain.request.detail) == nil && !plain.reason().contains("\n"))
        plain.request.holdMs = 0
        #expect(plain.request.holds == "This once")
        // Who asks, in the control plane's words where it sends them (sc-11074), for the screen's Asked by. The prompt is
        // the line alone, which names who asks in the same words (copy deck).
        let named = try JSONDecoder().decode(ApprovalAnswer.self, from: Data(json.replacingOccurrences(of: #""line":"#, with: #""askedBy": "The machine build", "line":"#).utf8))
        #expect(named.askedBy == "The machine build" && named.reason() == answer.reason())
        // Asked by is said again only when the line doesn't already start with it.
        var opens = named
        opens.line = "The machine build wants to run deploy.sh"
        #expect(opens.askedByOpensLine && !named.askedByOpensLine && !answer.askedByOpensLine)
        #expect(answer.askedBy == nil, "a control plane that doesn't send it: the policy's name, as before")
        let row = try JSONDecoder().decode(ListedApproval.self, from: Data(#"{"id": "ap_3", "line": "x", "from": "-@b", "askedBy": "The machine b", "verb": "close", "to": "s@c"}"#.utf8))
        #expect(row.askedBy == "The machine b")
    }

    @Test func aKeysFingerprintIsThirtyTwoDigitsInFours() {
        #expect(ApproverBytes.fingerprint(of: Data([4, 9, 9]), sha256: counted) == "0304 abab abab abab abab abab abab abab")
    }

    @Test func aDecisionSomeoneElseMadeFirstIsNotAnError() async throws {
        let signature = ApproverSignature(key: "k", signature: Data())
        #expect(try await Client(Scripted { _ in (404, "{}") }).decide("ap_1", approve: true, signature) == .answeredElsewhere)
        #expect(try await Client(Scripted { _ in (200, "{}") }).decide("ap_1", approve: true, signature) == .done)
        await #expect(throws: APIError.self) { try await Client(Scripted { _ in (403, #"{"error":"bad signature"}"#) }).decide("ap_1", approve: true, signature) }
    }
}
