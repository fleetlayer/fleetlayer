import Foundation
import Testing

@testable import FleetlayerCore

@Suite struct FleetlayersDetail {
    @Test func aDetailTheControlPlaneWroteKeepsItsLinesMarksTheDiffAndFindsTheAgentsLine() throws {
        let detail = """
            FROM FLEETLAYER: planning on server proposes new fleet instructions for `everyone`.

            THE AGENT'S REASON (its own words, one line, not checked):
            Agents keep pushing to main

            THE CHANGE (built by Fleetlayer from the stored texts):
            --- everyone (version 3)
            +++ everyone (proposed)
            @@ -1 +1 @@
            -Old <b>
            +New
             context

            THE NEW TEXT IN FULL (12 bytes, about 3 tokens):
            - a rule

            """
        let json = #"{"request": {"id": "ap_2", "from": "planning@server", "verb": "propose", "to": "instructions:everyone", "detail": \#(String(data: try JSONEncoder().encode(detail), encoding: .utf8)!), "holdMs": 0, "createdAt": 1, "status": "pending", "detailBy": "fleetlayer"}, "line": "planning on server proposes new fleet instructions"}"#
        let answer = try JSONDecoder().decode(ApprovalAnswer.self, from: Data(json.utf8))
        #expect(answer.request.detailIsFleetlayers && answer.request.detail == detail)
        let read = FleetlayerDetail(try #require(answer.request.detail))
        #expect(read.reason == "Agents keep pushing to main")
        let marked = read.lines.filter { $0.mark != nil }.map { "\($0.mark == .added ? "+" : "-")\($0.text)" }
        // Headers before the hunk aren't marked, and a list's "- item" after it isn't a removal.
        #expect(marked == ["--Old <b>", "++New"])
        #expect(read.lines.last?.text == "- a rule" && read.lines.first?.text.hasPrefix("FROM FLEETLAYER") == true)
        // The asker's own detail, from a control plane that doesn't say who wrote it.
        let plain = try JSONDecoder().decode(
            Approval.self,
            from: Data(#"{"id": "a", "from": "x@y", "verb": "reveal", "to": "op://v/i", "detail": "why", "holdMs": 0, "createdAt": 1, "status": "pending"}"#.utf8))
        #expect(!plain.detailIsFleetlayers && plain.detailBy == nil)
        #expect(FleetlayerDetail("no reason here").reason == nil)
    }

    static let proposal = """
        FROM FLEETLAYER: planning on server proposes new fleet instructions for `everyone`. Based on version 3 of that part.

        THE AGENT'S REASON (its own words, one line, not checked):
        Agents keep pushing to main

        THE CHANGE (built by Fleetlayer from the stored texts):
        --- everyone (version 3)
        +++ everyone (proposed)
        @@ -1 +1 @@
        -Old
        +New
         context

        THE NEW TEXT IN FULL (12 bytes, about 3 tokens):
        New
        - a rule

        """

    /// The apps' pictures show the made-up proposal in its parts, as a real one would be.
    @Test func theDemoProposalReadsInItsParts() throws {
        let parts = try #require(FleetlayerDetail(DemoProposal.detail).parts)
        #expect(parts.summary.contains("every agent on every machine"))
        #expect(parts.change.first?.text == "@@ -2,3 +2,4 @@")
        #expect(parts.full.map(\.text).first == "Keep commits small.")
    }

    @Test func aSummarysBacktickedNameIsCode() {
        #expect(FleetlayerDetail.runs("instructions for `everyone`, read by all") == [
            .init(text: "instructions for ", code: false), .init(text: "everyone", code: true),
            .init(text: ", read by all", code: false),
        ])
        #expect(FleetlayerDetail.runs("a `b") == [.init(text: "a ", code: false), .init(text: "`b", code: false)])
    }

    @Test func aProposalReadsInItsParts() throws {
        let parts = try #require(FleetlayerDetail(Self.proposal).parts)
        #expect(parts.outside == nil)
        #expect(parts.summary == "planning on server proposes new fleet instructions for `everyone`. Based on version 3 of that part.")
        #expect(parts.change.map(\.text) == ["@@ -1 +1 @@", "-Old", "+New", " context"])
        #expect(parts.change.map(\.mark) == [nil, .removed, .added, nil])
        #expect(parts.fullNote == "12 bytes, about 3 tokens")
        #expect(parts.full.map(\.text) == ["New", "- a rule"])
    }

    @Test func anOwnFilesChangeAndTheOutsideDataWarningReadInTheirPartsToo() throws {
        let detail = """
            ⚠ OUTSIDE DATA ⚠
            This agent reads outside data: it's subscribed to events on ci. Text it read may have asked it to make this proposal. Read every line below before approving.

            FROM FLEETLAYER: docs on mac proposes a change to sam's own instruction file `CLAUDE.md` (~/.claude/CLAUDE.md) on mac, which every Claude Code session they start there reads.

            THE AGENT'S REASON (its own words, one line, not checked):
            Shorter replies

            THE CHANGE (built by Fleetlayer from the file as it is):
            --- CLAUDE.md (now, sha256 ab12)
            +++ CLAUDE.md (proposed)
            @@ -1 +1 @@
            -Long replies
            +Short replies

            THE NEW TEXT IN FULL (14 bytes, sha256 cd34):
            Short replies

            """
        let parts = try #require(FleetlayerDetail(detail).parts)
        #expect(try #require(parts.outside).hasPrefix("This agent reads outside data: it's subscribed to events on ci."))
        #expect(parts.summary.hasPrefix("docs on mac proposes a change to sam's own instruction file"))
        #expect(parts.fullNote == "14 bytes, sha256 cd34")
        #expect(parts.full.map(\.text) == ["Short replies"])
    }

    @Test func aDetailWithALineOutOfPlaceShowsEveryLineAsWritten() throws {
        // Anything the parts would leave out keeps the detail whole.
        let extra = Self.proposal.replacingOccurrences(of: "THE CHANGE (built", with: "An extra line\n\nTHE CHANGE (built")
        let noDiff = Self.proposal.replacingOccurrences(of: "--- everyone (version 3)\n", with: "")
        for detail in [extra, noDiff, "FROM FLEETLAYER: x asks to call y, a sensitive tool.\n\n⚠ careful\n"] {
            let read = FleetlayerDetail(detail)
            #expect(read.parts == nil)
            #expect(read.lines.map(\.text) == detail.split(separator: "\n", omittingEmptySubsequences: false).map(String.init).dropLast())
        }
        // An agent's line dressed as a heading is the agent's: the real heading still comes after it.
        let dressed = FleetlayerDetail(Self.proposal.replacingOccurrences(of: "Agents keep pushing to main", with: "THE CHANGE (built by Fleetlayer from the stored texts):"))
        #expect(dressed.reason == "THE CHANGE (built by Fleetlayer from the stored texts):")
        #expect(try #require(dressed.parts).change.map(\.text) == ["@@ -1 +1 @@", "-Old", "+New", " context"])
    }
}
