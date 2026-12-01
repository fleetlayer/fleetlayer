import Foundation
import Testing

@testable import FleetlayerCore

@Suite struct Searching {
    @Test func theTextGoesInTheBodyNeverTheAddress() throws {
        let request = APIRequest.search("  deploy \"the key\"  ")
        #expect(request.method == "POST" && request.path == "v1/search" && request.query.isEmpty)
        #expect(String(decoding: request.body ?? Data(), as: UTF8.self) == #"{"q":"deploy \"the key\""}"#)
        let url = request.urlRequest(base: URL(string: "https://fleet.example")!, token: "fld_abc").url?.absoluteString
        #expect(url == "https://fleet.example/v1/search")
        #expect(String(decoding: APIRequest.search("abc", limit: 20, perSession: 2).body ?? Data(), as: UTF8.self)
            == #"{"limit":20,"perSession":2,"q":"abc"}"#)
    }

    @Test func anAnswerSaysWhatWasntSearched() async throws {
        let json = #"""
        {"hits": [
          {"node": "studio", "sessionId": "d3m0-0001", "tab": "api", "offset": 18432, "kind": "assistant",
           "timestamp": "2026-11-30T14:02:11Z", "score": 2140, "excerpt": "…<b>ran</b> the migration…"},
          {"node": "laptop", "sessionId": "d3m0-0002", "agentId": "a1f", "offset": 4096, "excerpt": "write it up"}],
         "missing": [{"node": "build", "why": "offline"}], "partial": true, "indexing": ["laptop"]}
        """#
        let client = Client(Scripted { _ in (200, json) })
        let found = try await client.search("migration")
        #expect(found.hits.count == 2 && found.partial && found.indexing == ["laptop"])
        #expect(found.missing == [TranscriptSearch.Missing(node: "build", why: "offline")])
        let first = found.hits[0]
        #expect(first.session == "d3m0-0001@studio" && first.offset == 18432 && first.score == 2140)
        #expect(first.timestamp == parseTime("2026-11-30T14:02:11Z"))
        // Markup in an excerpt is text someone wrote, kept as it is.
        #expect(first.excerpt == "…<b>ran</b> the migration…")
        #expect(found.hits[1].agentId == "a1f" && found.hits[1].tab == nil && found.hits[1].kind == nil)
        // A control plane that leaves out the lists it has nothing in.
        let bare = try JSONDecoder().decode(TranscriptSearch.self, from: Data(#"{"hits": []}"#.utf8))
        #expect(bare.missing.isEmpty && !bare.partial && bare.indexing.isEmpty)
    }

    @Test func tooManySearchesAndAnOldControlPlane() async {
        await #expect(throws: APIError.tooManyRequests) {
            try await Client(Scripted { _ in (429, #"{"error": "10 searches a minute"}"#) }).search("abc")
        }
        await #expect(throws: APIError.notFound) { try await Client(Scripted { _ in (404, "") }).search("abc") }
    }

    @Test func aTextTheControlPlaneWouldRefuseIsSaidSoFirst() {
        #expect(TranscriptSearch.problem(with: " ab ") != nil)
        #expect(TranscriptSearch.problem(with: "abc") == nil)
        #expect(TranscriptSearch.problem(with: String(repeating: "a", count: 513)) != nil)
        #expect(TranscriptSearch.problem(with: Array(repeating: "w", count: 33).joined(separator: " ")) != nil)
        #expect(TranscriptSearch.problem(with: Array(repeating: "w", count: 32).joined(separator: " ")) == nil)
    }

    @Test func theWordsAndPhrasesAreFoundInAnExcerpt() {
        let terms = TranscriptSearch.terms(#"deploy "the key" now"#)
        #expect(terms == ["deploy", "the key", "now"])
        let text = "Deploy now: the KEY is in the deployment notes"
        let found = TranscriptSearch.matches(of: terms, in: text).map { String(text[$0]) }
        // Whole words only: "deployment" isn't "deploy".
        #expect(found == ["Deploy", "now", "the KEY"])
        // Overlapping matches are one.
        let both = TranscriptSearch.matches(of: ["the key", "key"], in: "the key").map { String("the key"[$0]) }
        #expect(both == ["the key"])
    }

    @Test func aHitIsShownInTheRowItsLineIsIn() {
        func item(_ offset: UInt64, _ kind: TimelineItem.Kind = .assistant) -> TimelineItem {
            TimelineItem(id: ItemID(offset: offset, index: 0), kind: kind, text: "x")
        }
        let rows: [TimelineRow] = [
            .item(item(100, .user), final: false),
            .fold(Fold(first: ItemID(offset: 200, index: 0), last: ItemID(offset: 400, index: 0), toolCalls: 3, shellCommands: 0, seconds: nil)),
            .item(item(500), final: true),
        ]
        #expect(rows.row(at: 100)?.id == "100.0")
        #expect(rows.row(at: 300)?.id == "fold-200.0")
        #expect(rows.row(at: 900)?.id == "500.0")
        #expect(rows.row(at: 50) == nil)
    }
}
