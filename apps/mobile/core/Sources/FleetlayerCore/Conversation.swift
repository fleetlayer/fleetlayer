import Foundation

/// A message the person sent from this phone, kept on screen from the moment they sent it until the session's own
/// timeline shows it: the bubble never waits for the server and never jumps when the server's copy arrives.
public struct SentMessage: Codable, Equatable, Sendable, Identifiable {
    /// The outbox message's ID.
    public var id: String
    /// The session's address, as in the outbox.
    public var to: String
    public var text: String
    /// The newest item the timeline held when it was written: its own copy can only come after that.
    public var after: ItemID?
    public var at: Date

    /// Its pictures, as the outbox names them.
    public var images: [String]?
    /// Its files, as the outbox holds them (their bytes go from the phone once it's delivered).
    public var files: [OutboxFile]?

    public init(id: String, to: String, text: String, after: ItemID?, at: Date, images: [String]? = nil, files: [OutboxFile]? = nil) {
        self.images = images
        self.files = files
        self.id = id
        self.to = to
        self.text = text
        self.after = after
        self.at = at
    }
}

/// What a person's message says, without the note of where it was said that older control planes put in front
/// (`From the phone: …`).
public func spoken(_ text: String) -> String {
    var text = text
    for prefix in ["From the phone: ", "From the Work tab: ", "From the dashboard: ", "From a page: "]
    where text.hasPrefix(prefix) {
        text = String(text.dropFirst(prefix.count))
        break
    }
    // The line a node types after the words of a message that came with pictures (`Picture:[Image #12]`; older
    // nodes typed `Picture (kept for 30 days):[Image #12]`): the pictures themselves are shown, not this.
    let typed = "(^|\\n)Pictures?(:(\\s*\\[Image #\\d+\\])+| \\(kept for \\d+ days\\):(\\s*\\[Image #\\d+\\])*)\\s*$"
    if text.hasSuffix("]") || text.hasSuffix(":"), let line = text.range(of: typed, options: .regularExpression) {
        text = String(text[..<line.lowerBound])
    }
    // The lines it types for a message's files (`File: <path>`), before the pictures': shown as the files, not this.
    if text.contains("File: ") { text = fileLines(text).rest }
    return text
}

/// Whether two texts say the same words, whatever the white space between and around them. It stops at the first
/// difference and copies nothing: this runs for every message on screen each time a conversation changes.
public func sameWords(_ a: String, _ b: String) -> Bool {
    var (x, y) = (a.unicodeScalars.makeIterator(), b.unicodeScalars.makeIterator())
    /// The next scalar, with a run of white space as one space and none at the start or the end.
    func next(_ it: inout String.UnicodeScalarView.Iterator, _ started: inout Bool, _ held: inout Unicode.Scalar?) -> Unicode.Scalar? {
        if let h = held {
            held = nil
            return h
        }
        var gap = false
        while let s = it.next() {
            if s.properties.isWhitespace {
                gap = true
                continue
            }
            if gap, started {
                held = s
                return " "
            }
            started = true
            return s
        }
        return nil
    }
    var (startedX, startedY) = (false, false)
    var (heldX, heldY): (Unicode.Scalar?, Unicode.Scalar?) = (nil, nil)
    while true {
        let (p, q) = (next(&x, &startedX, &heldX), next(&y, &startedY, &heldY))
        if p != q { return false }
        if p == nil { return true }
    }
}

/// Which of the timeline's items are the session's copies of messages sent from this phone: the item's ID to the
/// sent message's. Each sent message takes the first person's message after where it was written that says the
/// same thing, and each item is taken once, so the same words sent twice pair with two items.
public func pair(_ sent: [SentMessage], with items: [TimelineItem]) -> [ItemID: String] {
    func same(_ a: String, _ b: String) -> Bool { sameWords(spoken(a), spoken(b)) }
    var pairs: [ItemID: String] = [:]
    guard !sent.isEmpty else { return pairs }
    let people = items.filter { $0.kind == .user }
    for message in sent.sorted(by: { $0.at < $1.at }) {
        if let item = people.first(where: {
            pairs[$0.id] == nil && ($0.id > (message.after ?? ItemID(offset: 0, index: -1))) && same($0.said, message.text)
        }) {
            pairs[item.id] = message.id
        }
    }
    return pairs
}

extension Timeline {
    /// The newest part of the timeline, for keeping on the phone: at least `count` items, cut where a record
    /// starts, with `oldest` moved so asking for what came before still joins up.
    public func newest(_ count: Int) -> Timeline {
        guard items.count > count, count > 0 else { return self }
        let cut = items[items.count - count].id.offset
        guard cut > (oldest ?? 0) else { return self }
        var kept = self
        kept.keep(from: cut)
        return kept
    }
}

/// A session's rows as the conversation shows them: everything said, with each run of tool calls folded into one
/// line. A fold that's open (in `open`, or every fold when `all`) is followed by its calls, one a line.
public func conversationRows(_ items: [TimelineItem], open: Set<String> = [], all: Bool = false) -> [TimelineRow] {
    var out: [TimelineRow] = []
    for row in rows(items, .folded) {
        guard case .fold(var fold) = row else {
            out.append(row)
            continue
        }
        fold.expanded = all || open.contains(row.id)
        out.append(.fold(fold))
        guard fold.expanded else { continue }
        let inside = items.filter { $0.id >= fold.first && $0.id <= fold.last && ($0.kind == .tool || $0.kind == .result) }
        out.append(contentsOf: rows(inside, .calls))
    }
    return out
}
