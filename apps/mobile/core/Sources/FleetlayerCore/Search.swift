import Foundation

/// A search of what every session the person may read said (`POST /v1/search`): the hits, best first, and the nodes
/// that weren't searched.
public struct TranscriptSearch: Equatable, Sendable, Decodable {
    public var hits: [Hit]
    /// Nodes that couldn't be searched, and why: always said, never left out quietly.
    public var missing: [Missing]
    /// There's more than came back: a narrower text finds it.
    public var partial: Bool
    /// Nodes whose index is still catching up: their hits come newest first, not ranked.
    public var indexing: [String]

    public init(hits: [Hit], missing: [Missing] = [], partial: Bool = false, indexing: [String] = []) {
        self.hits = hits
        self.missing = missing
        self.partial = partial
        self.indexing = indexing
    }

    public struct Hit: Equatable, Sendable, Decodable, Identifiable {
        public var node: String
        public var sessionId: String
        /// The subagent whose transcript it's in; nil: the session's own.
        public var agentId: String?
        public var tab: String?
        /// Where in the transcript the line starts, in bytes: the offset its timeline items have.
        public var offset: UInt64
        /// Who said it: "user", "assistant", "peer", a tool's call; nil when the node doesn't say.
        public var kind: String?
        public var timestamp: Date?
        /// The words around the match, as written by the agents and people: text, never markup.
        public var excerpt: String
        public var score: Int?

        public var id: String { "\(sessionId)@\(node)#\(agentId ?? "")#\(offset)" }
        /// The session's ID in the fleet (`Session.id`).
        public var session: String { "\(sessionId)@\(node)" }

        public init(
            node: String, sessionId: String, agentId: String? = nil, tab: String? = nil, offset: UInt64,
            kind: String? = nil, timestamp: Date? = nil, excerpt: String, score: Int? = nil
        ) {
            self.node = node
            self.sessionId = sessionId
            self.agentId = agentId
            self.tab = tab
            self.offset = offset
            self.kind = kind
            self.timestamp = timestamp
            self.excerpt = excerpt
            self.score = score
        }

        private enum Keys: String, CodingKey { case node, sessionId, agentId, tab, offset, kind, timestamp, excerpt, score }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: Keys.self)
            node = try c.decode(String.self, forKey: .node)
            sessionId = try c.decode(String.self, forKey: .sessionId)
            agentId = try c.decodeIfPresent(String.self, forKey: .agentId)
            tab = try c.decodeIfPresent(String.self, forKey: .tab)
            offset = try c.decodeIfPresent(UInt64.self, forKey: .offset) ?? 0
            kind = try c.decodeIfPresent(String.self, forKey: .kind)
            timestamp = parseTime(try c.decodeIfPresent(String.self, forKey: .timestamp))
            excerpt = try c.decodeIfPresent(String.self, forKey: .excerpt) ?? ""
            score = try c.decodeIfPresent(Int.self, forKey: .score)
        }
    }

    public struct Missing: Equatable, Sendable, Decodable, Identifiable {
        public var node: String
        public var why: String
        public var id: String { node }

        public init(node: String, why: String) {
            self.node = node
            self.why = why
        }
    }

    private enum Keys: String, CodingKey { case hits, missing, partial, indexing }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        hits = try c.decodeIfPresent([Hit].self, forKey: .hits) ?? []
        missing = try c.decodeIfPresent([Missing].self, forKey: .missing) ?? []
        partial = try c.decodeIfPresent(Bool.self, forKey: .partial) ?? false
        indexing = try c.decodeIfPresent([String].self, forKey: .indexing) ?? []
    }

    /// Why the control plane would refuse this text, said before asking it; nil when it would take it. A text is 3 to
    /// 512 characters and at most 32 words.
    public static func problem(with text: String) -> String? {
        let q = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if q.count < 3 { return "At least 3 characters." }
        if q.count > 512 { return "At most 512 characters." }
        if q.split(whereSeparator: \.isWhitespace).count > 32 { return "At most 32 words." }
        return nil
    }

    /// The words and "quoted phrases" a text asks for, as the node reads them: each is in every hit.
    public static func terms(_ text: String) -> [String] {
        var out: [String] = []
        for (i, part) in text.split(separator: "\"", omittingEmptySubsequences: false).enumerated() {
            if i % 2 == 1 {
                let phrase = part.trimmingCharacters(in: .whitespacesAndNewlines)
                if !phrase.isEmpty { out.append(phrase) }
            } else {
                out += part.split(whereSeparator: \.isWhitespace).map(String.init)
            }
        }
        return out
    }

    /// Where each term is in `text` as a whole word, ignoring case, for showing the matches (the node matches whole
    /// words too): ranges that don't overlap, in order.
    public static func matches(of terms: [String], in text: String) -> [Range<String.Index>] {
        var found: [Range<String.Index>] = []
        for term in terms where !term.isEmpty {
            var from = text.startIndex
            while from < text.endIndex,
                let range = text.range(of: term, options: [.caseInsensitive, .diacriticInsensitive], range: from..<text.endIndex)
            {
                let before = range.lowerBound == text.startIndex ? nil : text[text.index(before: range.lowerBound)]
                let after = range.upperBound == text.endIndex ? nil : text[range.upperBound]
                if !(before?.isLetter ?? false || before?.isNumber ?? false), !(after?.isLetter ?? false || after?.isNumber ?? false) {
                    found.append(range)
                }
                from = range.upperBound
            }
        }
        found.sort { $0.lowerBound < $1.lowerBound }
        var merged: [Range<String.Index>] = []
        for range in found {
            if let last = merged.last, range.lowerBound <= last.upperBound {
                merged[merged.count - 1] = last.lowerBound..<max(last.upperBound, range.upperBound)
            } else {
                merged.append(range)
            }
        }
        return merged
    }
}

extension APIRequest {
    /// The text goes in the body, never the address, so no access log keeps it.
    public static func search(_ text: String, limit: Int? = nil, perSession: Int? = nil) -> APIRequest {
        struct Body: Encodable {
            var q: String
            var limit: Int?
            var perSession: Int?
        }
        let q = text.trimmingCharacters(in: .whitespacesAndNewlines)
        return APIRequest(method: "POST", path: "v1/search", body: json(Body(q: q, limit: limit, perSession: perSession)))
    }
}

extension Client {
    /// Searches every transcript the person may read. A control plane from before search answers `notFound`; one
    /// asked more than 10 times a minute, `tooManyRequests`.
    public func search(_ text: String, limit: Int? = nil, perSession: Int? = nil) async throws(APIError) -> TranscriptSearch {
        try await get(TranscriptSearch.self, .search(text, limit: limit, perSession: perSession))
    }
}

extension Array where Element == TimelineRow {
    /// The row a transcript line at `offset` is shown in: the last one starting at or before it (a folded run of
    /// commands shows every line in it). Nil when the rows held all start after it.
    public func row(at offset: UInt64) -> TimelineRow? {
        last { $0.start <= offset }
    }
}

extension TimelineRow {
    /// Where in the transcript its first line is.
    public var start: UInt64 {
        switch self {
        case .item(let i, _): i.id.offset
        case .fold(let f): f.first.offset
        case .tool(let t): t.call.id.offset
        }
    }
}
