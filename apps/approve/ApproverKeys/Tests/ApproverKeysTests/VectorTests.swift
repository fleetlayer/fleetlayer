import FleetlayerCore
import Foundation
import Testing

@testable import ApproverKeys

private func hex(_ data: Data) -> String { data.map { String(format: "%02x", $0) }.joined() }

/// The control plane's test vector (`canonical_bytes_match_the_shared_test_vector`), with the platform's SHA-256.
@Suite struct TheSharedVector {
    @Test func aDecisionsBytesHashAsTheControlPlanesDo() {
        let request = Approval(
            id: "ap_test1", from: "infra é@mac", verb: "call", to: "tool:1password/reveal/abc@secrets#def",
            detail: #"{"why":"déploy the infra"}"#, holdMs: 0, createdAt: 1_796_000_000_000, status: "pending")
        let bytes = ApproverBytes.decision(request, approve: true, sha256: sha256)
        #expect(hex(sha256(bytes)) == "2711969a90fe120216d61cde1b5cdbf22fdd21917e586be7ba21e5e5683ce7f8")
    }

    /// v2 (sc-8761): the same request in tenant `default` of an install whose sign-in service is
    /// https://signin.example.com, signed from the pairing's fleet.
    @Test func aV2DecisionsBytesHashAsTheControlPlanesDo() throws {
        let request = Approval(
            id: "ap_test1", from: "infra é@mac", verb: "call", to: "tool:1password/reveal/abc@secrets#def",
            detail: #"{"why":"déploy the infra"}"#, holdMs: 0, createdAt: 1_796_000_000_000, status: "pending")
        let fleet = ApproverFleet(id: "default", name: "Home", issuer: "https://signin.example.com")
        let bytes = try ApproverBytes.decision(ApprovalAnswer(request: request, line: "", fleet: fleet), approve: true, pairedWith: fleet, sha256: sha256)
        #expect(hex(sha256(bytes)) == "db7f50feaf9ac49cfae745dca5fa63e92ea8bbd19ca42caaa7843a8c13018f25")
    }

    @Test func aReadsBytesHashAsTheControlPlanesDo() {
        let bytes = ApproverBytes.read(key: "apk_k1", request: "ap_test1", at: 1_796_000_000_123)
        #expect(hex(sha256(bytes)) == "d8df2416541c80f35095904e40ac8981e8b12e1a6173ce23ffd26694008b0736")
    }
}
