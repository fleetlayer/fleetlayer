import Foundation

/// How the Sessions list is grouped. The person chooses; the choice is kept on the phone.
public enum Grouping: String, Codable, Sendable, CaseIterable {
    case machine, node, none
    /// The person's own groups.
    case custom
}

/// How sessions are ordered inside a group.
public enum SessionOrder: String, Codable, Sendable, CaseIterable {
    /// As the session manager shows them (herdr's tab order).
    case manager
    /// The latest status change first.
    case recent
    case alphabetical
}

/// A group of sessions under one heading (no heading when the list isn't grouped).
public struct SessionSection: Equatable, Sendable, Identifiable {
    public var title: String?
    public var sessions: [Session]
    /// One of the person's own groups: its ID and icon.
    public var group: String?
    public var icon: SessionIcon?

    public var id: String { group.map { "group:\($0)" } ?? title ?? "" }

    public init(title: String?, sessions: [Session], group: String? = nil, icon: SessionIcon? = nil) {
        self.title = title
        self.sessions = sessions
        self.group = group
        self.icon = icon
    }
}

private func byName(_ a: String, _ b: String) -> ComparisonResult {
    a.compare(b, options: [.caseInsensitive, .numeric])
}

/// The sections with only the sessions whose name holds what was typed, whatever its case or accents; sections left
/// with none are dropped. Nothing typed (or only spaces): everything.
public func searched(_ sections: [SessionSection], for typed: String) -> [SessionSection] {
    let wanted = typed.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !wanted.isEmpty else { return sections }
    return sections.compactMap { section in
        var section = section
        section.sessions = section.sessions.filter {
            $0.name.range(of: wanted, options: [.caseInsensitive, .diacriticInsensitive]) != nil
        }
        return section.sessions.isEmpty ? nil : section
    }
}

/// The heading of the sessions shared with the person on nodes they can't see.
public let sharedWithYou = "Shared with you"

/// The sessions arranged for the list. Groups come in name order, so the list keeps its shape as statuses change.
/// Grouped by machine or node, the sessions on nodes the person can't see (shared with them: the node isn't listed, or
/// is listed as `shared`) come last, under "Shared with you".
public func arrange(
    _ sessions: [Session], nodes: [Node], grouping: Grouping, order: SessionOrder, view: FleetView? = nil
) -> [SessionSection] {
    let readable = nodes.filter { $0.shared != true }
    let machines = Dictionary(readable.map { ($0.name, $0.machine ?? $0.name) }, uniquingKeysWith: { a, _ in a })
    // Each session's time is read once, not at every comparison.
    let changed: [String: Date] =
        order == .recent
        ? Dictionary(sessions.map { ($0.id, $0.changedAt ?? .distantPast) }, uniquingKeysWith: { a, _ in a }) : [:]
    func before(_ a: Session, _ b: Session) -> Bool {
        switch order {
        case .manager:
            // A node's sessions stay together, in its manager's order; ones with no place come after, by name.
            if a.node != b.node { return byName(a.node, b.node) == .orderedAscending }
            let (x, y) = (a.order ?? Int.max, b.order ?? Int.max)
            if x != y { return x < y }
        case .recent:
            let (x, y) = (changed[a.id] ?? .distantPast, changed[b.id] ?? .distantPast)
            if x != y { return x > y }
        case .alphabetical:
            break
        }
        let names = byName(a.name, b.name)
        return names == .orderedSame ? a.id < b.id : names == .orderedAscending
    }
    let sorted = sessions.sorted(by: before)
    guard grouping != .none else { return sorted.isEmpty ? [] : [SessionSection(title: nil, sessions: sorted)] }
    if grouping == .custom {
        // The person's groups in their order, each shown even when empty (it's somewhere to move a session to); the
        // rest come last under one heading.
        let groups = view?.groups ?? []
        var placed = Set<String>()
        var out = groups.map { group in
            let wanted = Set(group.sessions)
            let mine = sorted.filter { wanted.contains($0.address) && placed.insert($0.id).inserted }
            return SessionSection(title: group.label, sessions: mine, group: group.id, icon: group.icon)
        }
        let rest = sorted.filter { !placed.contains($0.id) }
        if !rest.isEmpty { out.append(SessionSection(title: groups.isEmpty ? nil : "Ungrouped", sessions: rest)) }
        return out
    }
    let shared = sorted.filter { machines[$0.node] == nil }
    let groups = Dictionary(grouping: sorted.filter { machines[$0.node] != nil }) { s in
        grouping == .node ? s.node : machines[s.node] ?? s.node
    }
    var out = groups.keys.sorted { byName($0, $1) == .orderedAscending }.map {
        SessionSection(title: $0, sessions: groups[$0] ?? [])
    }
    if !shared.isEmpty { out.append(SessionSection(title: sharedWithYou, sessions: shared)) }
    return out
}

/// The mark beside a session. The colours and the working mark's shape are the person's to set; these are the meanings.
public enum StatusMark: String, Sendable, CaseIterable {
    /// Waiting on a person: a permission prompt or a question.
    case needsYou
    case working
    /// Finished within the last minute (when the person keeps that mark on).
    case justFinished
    case unread
    case read
    /// Muted and not working: no unread mark, no notification.
    case mutedIdle
    case stopped
}

/// A session's mark at `now`. `justFinished` is how long a finished session shows as just finished (nil: never).
public func statusMark(_ s: Session, now: Date, justFinished: TimeInterval? = 60) -> StatusMark {
    if !s.running { return .stopped }
    switch s.status {
    case .blocked: return .needsYou
    case .working: return .working
    case .idle, .done, .unknown: break
    }
    if s.mark.muted { return .mutedIdle }
    guard s.mark.unread else { return .read }
    if let window = justFinished, let at = s.changedAt, now.timeIntervalSince(at) < window, now >= at {
        return .justFinished
    }
    return .unread
}

/// Paths under the home folder of the account that runs the session, shown as `~`: `/Users/sam/code` and
/// `/home/sam/code` become `~/code` when the node's user is `sam`. Another account's home is left as it is.
public func homeAsTilde(_ text: String, user: String?) -> String {
    guard let user, !user.isEmpty, !user.contains("/") else { return text }
    var out = text
    for home in ["/Users/\(user)", "/home/\(user)"] {
        var from = out.startIndex
        while let found = out.range(of: home, range: from..<out.endIndex) {
            let before = found.lowerBound == out.startIndex ? nil : out[out.index(before: found.lowerBound)]
            let after = found.upperBound == out.endIndex ? nil : out[found.upperBound]
            // A whole path component: not `/Users/samantha`, and not the tail of `/mnt/Users/sam`.
            let starts = before.map { !($0.isLetter || $0.isNumber || "/._-~".contains($0)) } ?? true
            let ends = after.map { !($0.isLetter || $0.isNumber || "._-".contains($0)) } ?? true
            if starts && ends {
                out.replaceSubrange(found, with: "~")
                from = out.index(after: found.lowerBound)
            } else {
                from = found.upperBound
            }
        }
    }
    return out
}
