import Foundation

/// The part of a session's timeline the phone holds, and how each answer from the control plane changes it.
///
/// The phone keeps `epoch`, `next` (what to pass as `after`) and `oldest` (what to pass as `before`). An answer that
/// brings nothing new changes nothing on screen. When the epoch changes the transcript was replaced: everything is
/// dropped and the newest page is asked for again.
public struct Timeline: Equatable, Sendable, Codable {
    public enum Request: Equatable, Sendable {
        /// The newest items (no `after`, no `before`).
        case newest
        case after(UInt64)
        case before(UInt64)

        /// Whether the server takes a `tail` with it (not with `after`, which gives everything since).
        var takesTail: Bool {
            if case .after = self { return false }
            return true
        }
    }

    public enum Change: Equatable, Sendable {
        case unchanged
        /// New items at the end.
        case appended(Int)
        /// Older items at the start.
        case prepended(Int)
        /// What was held is gone; the page was applied only if it was the newest one. Ask for `.newest` again otherwise.
        case reset
        /// The answer wasn't for where the timeline is now (an old request's): left out.
        case stale
    }

    public private(set) var epoch: String?
    /// Sorted by ID, each once.
    public private(set) var items: [TimelineItem] = []
    public private(set) var next: UInt64?
    public private(set) var oldest: UInt64?

    public init() {}

    /// Whether older history may exist before what's held.
    public var hasOlder: Bool { (oldest ?? 1) > 0 }

    public mutating func apply(_ page: TimelinePage, for request: Request) -> Change {
        if let held = epoch, let theirs = page.epoch, held != theirs {
            self = Timeline()
            guard request == .newest else {
                epoch = nil
                return .reset
            }
            adopt(page)
            return .reset
        }
        if epoch == nil { epoch = page.epoch }
        switch request {
        case .newest:
            guard let cursor = next else {
                adopt(page)
                return page.items.isEmpty ? .unchanged : .appended(page.items.count)
            }
            // The newest page starts after what's held: there's a gap, so what's held can't be joined to it.
            if page.offset > cursor {
                let epoch = self.epoch
                self = Timeline()
                self.epoch = epoch
                adopt(page)
                return .reset
            }
            let added = merge(page.items)
            next = max(cursor, page.next)
            return added == 0 ? .unchanged : .appended(added)
        case .after(let cursor):
            guard cursor == next else { return .stale }
            let added = merge(page.items)
            next = max(cursor, page.next)
            return added == 0 ? .unchanged : .appended(added)
        case .before(let cursor):
            guard cursor == oldest else { return .stale }
            let added = merge(page.items)
            oldest = min(cursor, page.offset)
            return added == 0 ? .unchanged : .prepended(added)
        }
    }

    private mutating func adopt(_ page: TimelinePage) {
        epoch = page.epoch ?? epoch
        items = []
        _ = merge(page.items)
        next = page.next
        oldest = page.offset
    }

    /// Add the items not held yet; how many were new.
    private mutating func merge(_ new: [TimelineItem]) -> Int {
        let held = Set(items.map(\.id))
        let fresh = new.filter { !held.contains($0.id) }
        guard !fresh.isEmpty else { return 0 }
        var seen = held
        items.append(contentsOf: fresh.filter { seen.insert($0.id).inserted })
        items.sort { $0.id < $1.id }
        return items.count - held.count
    }

    /// Keeps the newest `count` items or so once more than `limit` are held, cutting between records: a conversation
    /// followed for hours doesn't keep growing, and what was dropped loads again on scrolling up.
    public mutating func trim(over limit: Int, to count: Int) {
        guard items.count > limit, count > 0, count < items.count else { return }
        keep(from: items[items.count - count].id.offset)
    }

    /// Drop what came before the record at `offset`; history then continues from there.
    mutating func keep(from offset: UInt64) {
        items.removeAll { $0.id.offset < offset }
        oldest = offset
    }
}

/// How a conversation's tool calls are laid out as rows. There's one way to read a conversation (everything said,
/// tool calls folded); `calls` is what a fold opens into.
public enum RowDetail: Sendable {
    /// Everything said, with each run of tool calls folded into one line.
    case folded
    /// Every tool call as a row of its own, with its result.
    case calls
}

/// A run of tool calls (and reasoning) folded into one line.
public struct Fold: Equatable, Sendable {
    /// The first and last items folded away.
    public var first: ItemID
    public var last: ItemID
    public var toolCalls: Int
    /// How many of those ran a shell command.
    public var shellCommands = 0
    /// Whether its calls are shown under it.
    public var expanded = false
    /// From the first folded item to the last, when both say when.
    public var seconds: Int?

    /// What was folded away, as Claude Code words it: `Ran 1 shell command and 3 tool calls`.
    public var summary: String {
        func count(_ n: Int, _ one: String) -> String { "\(n) \(one)\(n == 1 ? "" : "s")" }
        let others = toolCalls - shellCommands
        var parts: [String] = []
        if shellCommands > 0 { parts.append(count(shellCommands, "shell command")) }
        if others > 0 || parts.isEmpty { parts.append(count(others, "tool call")) }
        return "Ran " + parts.joined(separator: " and ")
    }
}

/// Whether a tool, by its harness's name for it, runs a shell command (for nodes that give no kind).
func runsShell(_ name: String?) -> Bool {
    ["bash", "shell", "exec_command", "local_shell", "run_shell_command"].contains((name ?? "").lowercased())
}

/// A tool call with what came back, when it has.
public struct ToolRow: Equatable, Sendable {
    public var call: TimelineItem
    public var result: TimelineItem?

    public var failed: Bool { result?.error == true }
    public var seconds: Int? {
        guard let a = call.date, let b = result?.date else { return nil }
        return max(0, Int(b.timeIntervalSince(a).rounded()))
    }
}

public enum TimelineRow: Equatable, Sendable, Identifiable {
    /// `final`: an assistant item that is its turn's last word so far.
    case item(TimelineItem, final: Bool)
    case fold(Fold)
    case tool(ToolRow)

    public var id: String {
        switch self {
        case .item(let i, _): return i.id.description
        case .fold(let f): return "fold-\(f.first)"
        case .tool(let t): return t.call.id.description
        }
    }
}

/// The IDs of each turn's final answer: the last assistant item before the next thing a person or another session
/// says (or before the end, for the turn still running).
public func finalAnswers(_ items: [TimelineItem]) -> Set<ItemID> {
    var finals = Set<ItemID>()
    var last: ItemID?
    for item in items {
        switch item.kind {
        case .assistant: last = item.id
        case .user, .peer:
            if let id = last { finals.insert(id) }
            last = nil
        default: break
        }
    }
    if let id = last { finals.insert(id) }
    return finals
}

/// The rows to show for `items` (sorted by ID).
public func rows(_ items: [TimelineItem], _ detail: RowDetail) -> [TimelineRow] {
    let finals = finalAnswers(items)
    var out: [TimelineRow] = []
    switch detail {
    case .folded:
        var run: [TimelineItem] = []
        func close() {
            let calls = run.filter { $0.kind == .tool }.count
            if calls > 0, let first = run.first, let last = run.last {
                var seconds: Int?
                if let a = first.date, let b = last.date { seconds = max(0, Int(b.timeIntervalSince(a).rounded())) }
                let shells = run.filter { $0.kind == .tool && $0.tool?.isShell == true }.count
                out.append(
                    .fold(Fold(first: first.id, last: last.id, toolCalls: calls, shellCommands: shells, seconds: seconds)))
            }
            run = []
        }
        for item in items {
            switch item.kind {
            case .tool, .result, .thought: run.append(item)
            case .user, .peer, .notice, .other:
                close()
                out.append(.item(item, final: false))
            case .assistant:
                close()
                out.append(.item(item, final: finals.contains(item.id)))
            }
        }
        close()
    case .calls:
        // A result joins its call's row; one whose call isn't held (on an older page) stands alone.
        var results: [String: TimelineItem] = [:]
        var calls = Set<String>()
        for item in items {
            guard let id = item.tool?.id else { continue }
            if item.kind == .result, results[id] == nil { results[id] = item }
            if item.kind == .tool { calls.insert(id) }
        }
        for item in items {
            switch item.kind {
            case .tool:
                out.append(.tool(ToolRow(call: item, result: item.tool?.id.flatMap { results[$0] })))
            case .result:
                if let id = item.tool?.id, calls.contains(id), results[id] == item { continue }
                out.append(.item(item, final: false))
            case .assistant:
                out.append(.item(item, final: finals.contains(item.id)))
            default:
                out.append(.item(item, final: false))
            }
        }
    }
    return out
}
