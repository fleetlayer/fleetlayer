import Foundation
import Testing

@testable import FleetlayerCore

@Suite struct FleetlayersDetail {
    @Test func aDetailTheControlPlaneWroteKeepsItsLinesMarksTheDiffAndFindsTheAgentsLine() throws {
        let detail = """
            FROM FLEETLAYER: planning@server proposes new fleet instructions for `everyone`.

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
        let json = #"{"request": {"id": "ap_2", "from": "planning@server", "verb": "propose", "to": "instructions:everyone", "detail": \#(String(data: try JSONEncoder().encode(detail), encoding: .utf8)!), "holdMs": 0, "createdAt": 1, "status": "pending", "detailBy": "fleetlayer"}, "line": "planning@server proposes new fleet instructions"}"#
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
}
