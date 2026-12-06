import Foundation

/// A node's rolling restart from Restart sessions (sc-10469), as the fleet shows it on the node (`restarting`) while
/// it runs and a while after: how many of how many are back, and session IDs (the one restarting now, those passed
/// over, the one it stopped at), only of sessions this person may read.
public struct NodeRestart: Codable, Equatable, Sendable {
    public var of: Int
    public var done: Int
    public var current: String?
    public var skipped: [String]?
    public var failed: String?
    public var ended: Bool?

    public init(of: Int, done: Int, current: String? = nil, skipped: [String]? = nil, failed: String? = nil, ended: Bool? = nil) {
        (self.of, self.done, self.current, self.skipped, self.failed, self.ended) = (of, done, current, skipped, failed, ended)
    }

    /// In words, for the node's heading: a session by `name` (its tab, from its ID) when this person has it in their
    /// list.
    public func words(name: (String) -> String?) -> String {
        let over = ended == true
        var w = over ? "Restarted \(done) of \(of)" : "Restarting \(done) of \(of)"
        if !over, let current, let n = name(current) { w += ": \(n)" }
        if let skipped, !skipped.isEmpty { w += ", \(skipped.count) passed over" }
        if let failed { w += ", stopped at \(name(failed) ?? "a session")" }
        return w
    }
}
