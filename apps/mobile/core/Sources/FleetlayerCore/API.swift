import Foundation

// An Android app's HTTP is Kotlin's: FoundationNetworking (libcurl, and the TLS library it needs) stays out of it.
#if canImport(FoundationNetworking) && !os(Android)
    import FoundationNetworking
#endif

/// One HTTP request to the control plane, as plain data: the app's networking sends it, tests read it.
public struct APIRequest: Equatable, Sendable {
    public var method: String
    public var path: String
    public var query: [URLQueryItem]
    public var body: Data?
    /// Headers of its own, beside the device's token (an approver key's signature).
    public var headers: [String: String]

    public init(method: String = "GET", path: String, query: [URLQueryItem] = [], body: Data? = nil, headers: [String: String] = [:]) {
        self.method = method
        self.path = path
        self.query = query
        self.body = body
        self.headers = headers
    }

    /// Its address at a control plane at `base`.
    public func url(base: URL) -> URL {
        var parts = URLComponents(url: base.appendingPathComponent(path), resolvingAgainstBaseURL: false)!
        if !query.isEmpty {
            parts.queryItems = query
            // URLComponents leaves "+" as it is, and a server reads it as a space.
            parts.percentEncodedQuery = parts.percentEncodedQuery?.replacingOccurrences(of: "+", with: "%2B")
        }
        return parts.url!
    }

    #if !os(Android)
        /// The request for a control plane at `base`, as the device with this token (none: only its own headers).
        public func urlRequest(base: URL, token: String?) -> URLRequest {
            var request = URLRequest(url: url(base: base))
            request.httpMethod = method
            if let token { request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization") }
            for (name, value) in headers { request.setValue(value, forHTTPHeaderField: name) }
            if let body {
                request.httpBody = body
                request.setValue("application/json", forHTTPHeaderField: "Content-Type")
            }
            return request
        }
    #endif
}

extension APIRequest {
    static func json(_ value: some Encodable) -> Data {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        // Only plain structs of strings, numbers and booleans are encoded here: it can't fail.
        return (try? encoder.encode(value)) ?? Data("{}".utf8)
    }

    public static let me = APIRequest(path: "v1/me")
    public static let fleet = APIRequest(path: "v1/fleet")
    public static let devices = APIRequest(path: "v1/devices")
    /// The newest readings about Claude accounts' usage, and the ones that name the accounts.
    public static let usage = APIRequest(path: "v1/readings", query: [URLQueryItem(name: "kind", value: "claude.usage,claude.signin_age")])

    /// The fleet once it differs from the one `etag` named, waiting up to `wait` seconds (60 at most) for that.
    public static func fleet(unless etag: String, wait: Int) -> APIRequest {
        APIRequest(path: "v1/fleet", query: [URLQueryItem(name: "unless", value: etag), URLQueryItem(name: "wait", value: String(wait))])
    }

    public static func removeDevice(_ id: String) -> APIRequest {
        APIRequest(method: "DELETE", path: "v1/devices/\(id)")
    }

    /// A page of a session's timeline. `agentId` reads one of its subagents.
    /// `tail` is how far back to look, in bytes of the transcript (for the newest page and for an older one): a
    /// small one makes a small, fast answer; without it the server looks back 2 MiB.
    public static func timeline(
        _ to: String, _ request: Timeline.Request, tail: UInt64? = nil, agentId: String? = nil
    ) -> APIRequest {
        var query = [URLQueryItem(name: "to", value: to)]
        switch request {
        case .newest: break
        case .after(let offset): query.append(URLQueryItem(name: "after", value: String(offset)))
        case .before(let offset): query.append(URLQueryItem(name: "before", value: String(offset)))
        }
        if let tail, request.takesTail { query.append(URLQueryItem(name: "tail", value: String(tail))) }
        if let agentId { query.append(URLQueryItem(name: "agentId", value: agentId)) }
        return APIRequest(path: "v1/sessions/timeline", query: query)
    }

    /// The whole record an item came from (a tool call's input, a result's output, text an item cut).
    /// The agents a session started that have conversations of their own.
    public static func subagents(_ to: String) -> APIRequest {
        APIRequest(path: "v1/sessions/subagents", query: [URLQueryItem(name: "to", value: to)])
    }

    public static func record(_ to: String, of item: ItemID, agentId: String? = nil) -> APIRequest {
        var query = [URLQueryItem(name: "to", value: to), URLQueryItem(name: "at", value: String(item.offset))]
        if let agentId { query.append(URLQueryItem(name: "agentId", value: agentId)) }
        return APIRequest(path: "v1/sessions/record", query: query)
    }

    public static func image(
        _ to: String, _ image: ShownImage, in item: ItemID, agentId: String? = nil, offset: Int = 0
    ) -> APIRequest {
        var query = [
            URLQueryItem(name: "to", value: to), URLQueryItem(name: "at", value: String(item.offset)),
            URLQueryItem(name: "path", value: image.path),
        ]
        if let agentId { query.append(URLQueryItem(name: "agentId", value: agentId)) }
        if offset > 0 { query.append(URLQueryItem(name: "offset", value: String(offset))) }
        return APIRequest(path: "v1/sessions/image", query: query)
    }

    /// Sends a message from the outbox. Its ID means it's typed at most once however often this is sent.
    /// `images` and `files` are the message's pictures and files, read from the phone's storage for this try.
    public static func say(_ message: OutboxMessage, images: [SayImage] = [], files: [SayFile] = []) -> APIRequest {
        struct Body: Encodable {
            var to: String
            var text: String
            var from = "the phone"
            var messageId: String
            var images: [SayImage]?
            var files: [SayFile]?
        }
        // No condition on the session's state: a working session queues what's said to it.
        let body = Body(
            to: message.to, text: message.text, messageId: message.id, images: images.isEmpty ? nil : images,
            files: files.isEmpty ? nil : files
        )
        return APIRequest(method: "POST", path: "v1/sessions/say", body: json(body))
    }

    /// Stops a working session's turn, as Esc does in its terminal.
    public static func interrupt(_ to: String) -> APIRequest {
        struct Body: Encodable { var to: String }
        return APIRequest(method: "POST", path: "v1/sessions/interrupt", body: json(Body(to: to)))
    }

    /// Restarts a session: closed and resumed by its ID in the same tab and folder, once its turn ends (sc-10353).
    public static func restart(_ to: String) -> APIRequest {
        struct Body: Encodable { var to: String }
        return APIRequest(method: "POST", path: "v1/sessions/restart", body: json(Body(to: to)))
    }

    /// Restarts a node's Claude Code and Codex sessions one at a time, or only those that need it (sc-10469).
    public static func restartNode(_ node: String, needed: Bool) -> APIRequest {
        struct Body: Encodable {
            var node: String
            var needed: Bool
        }
        return APIRequest(method: "POST", path: "v1/nodes/restart", body: json(Body(node: node, needed: needed)))
    }

    /// Stops a node's rolling restart this person started: the session under way finishes, no other starts (sc-10491).
    public static func stopNodeRestart(_ node: String) -> APIRequest {
        APIRequest(method: "DELETE", path: "v1/nodes/restart", query: [URLQueryItem(name: "node", value: node)])
    }

    /// Has a working session read what's queued in it now; its running work goes to the background.
    /// Takes a message's own text back out of the session's input line, so the next one can go.
    public static func withdraw(_ to: String, messageId: String) -> APIRequest {
        struct Body: Encodable {
            var to: String
            var messageId: String
        }
        return APIRequest(method: "POST", path: "v1/sessions/withdraw", body: json(Body(to: to, messageId: messageId)))
    }

    public static func sendNow(_ to: String) -> APIRequest {
        struct Body: Encodable { var to: String }
        return APIRequest(method: "POST", path: "v1/sessions/send-now", body: json(Body(to: to)))
    }

    public static func answer(_ to: String, prompt: String, answers: [PromptAnswer]) -> APIRequest {
        struct Body: Encodable {
            var to: String
            var prompt: String
            var answers: [PromptAnswer]
        }
        return APIRequest(method: "POST", path: "v1/sessions/answer", body: json(Body(to: to, prompt: prompt, answers: answers)))
    }

    /// Marks a session read or unread (until it next changes status), or muted.
    public static let view = APIRequest(path: "v1/me/view")

    /// Replaces the person's view; `rev` is the one this change was made from.
    public static func putView(_ view: FleetView, rev: Int?) -> APIRequest {
        struct Body: Encodable {
            var view: FleetView
            var rev: Int?
        }
        return APIRequest(method: "PUT", path: "v1/me/view", body: json(Body(view: view, rev: rev)))
    }

    public static func mark(_ session: Session, read: Bool? = nil, muted: Bool? = nil) -> APIRequest {
        struct Body: Encodable {
            var node: String
            var sessionId: String
            var read: Bool?
            var muted: Bool?
        }
        let body = Body(node: session.node, sessionId: session.sessionId, read: read, muted: muted)
        return APIRequest(method: "POST", path: "v1/sessions/mark", body: json(body))
    }

    public static func resume(_ session: Session) -> APIRequest {
        struct Body: Encodable {
            var node: String
            var sessionId: String
        }
        return APIRequest(method: "POST", path: "v1/sessions/resume", body: json(Body(node: session.node, sessionId: session.sessionId)))
    }
}

/// Why a request didn't give what was asked for.
public enum APIError: Error, Equatable, Sendable {
    /// No answer: no connection, a timeout, the control plane unreachable. Nothing is known about what happened.
    case unreachable
    /// The device was removed or its token is no longer good: sign in again.
    case signedOut
    case refused(String)
    case notFound
    /// 409: the thing asked about has changed (a prompt that's gone, a session that's working).
    case conflict(String)
    case tooManyRequests
    /// The session's node is offline.
    case nodeOffline
    case server(Int)
    /// An answer this version of the app can't read.
    case unreadable

    public init?(status: Int, body: Data) {
        struct Body: Decodable {
            var message: String?
            var error: String?
        }
        let parsed = try? JSONDecoder().decode(Body.self, from: body)
        let text = parsed?.message ?? parsed?.error ?? String(decoding: body.prefix(400), as: UTF8.self)
        switch status {
        case 200..<300: return nil
        case 401: self = .signedOut
        case 404: self = .notFound
        case 409: self = .conflict(text)
        case 429: self = .tooManyRequests
        case 503: self = .nodeOffline
        case 500..<600: self = .server(status)
        default: self = .refused(text)
        }
    }

    /// Whether asking again later, unchanged, may work.
    public var isTemporary: Bool {
        switch self {
        case .unreachable, .tooManyRequests, .nodeOffline, .server: true
        default: false
        }
    }
}

/// What carries a request to the control plane and brings back its status and body. The app's is URLSession; a
/// test's is a closure. It throws only when no answer came.
public protocol Transport: Sendable {
    func send(_ request: APIRequest) async throws -> (status: Int, body: Data)
}

/// The control plane, as one of this person's devices.
public struct Client<T: Transport>: Sendable {
    public var transport: T

    public init(_ transport: T) {
        self.transport = transport
    }

    func raw(_ request: APIRequest) async throws(APIError) -> Data {
        let status: Int
        let body: Data
        do {
            (status, body) = try await transport.send(request)
        } catch {
            throw .unreachable
        }
        if let error = APIError(status: status, body: body) { throw error }
        return body
    }

    func get<V: Decodable>(_ type: V.Type, _ request: APIRequest) async throws(APIError) -> V {
        let body = try await raw(request)
        guard let value = try? JSONDecoder().decode(type, from: body) else { throw .unreadable }
        return value
    }

    public func view() async throws(APIError) -> ViewAnswer { try await get(ViewAnswer.self, .view) }

    /// Burn rates and forecasts over the last week. A control plane from before them answers `notFound`.
    public func usageTrend() async throws(APIError) -> UsageTrend {
        try await get(UsageTrend.self, APIRequest(path: "v1/usage/trend", query: [URLQueryItem(name: "since", value: "7d")]))
    }

    public func usage() async throws(APIError) -> [AccountUsage] {
        claudeUsage(from: try await get(ReadingsAnswer.self, .usage).readings)
    }

    /// Saves the person's view. `.conflict` when another device changed it since `rev`: read it and try again.
    public func putView(_ view: FleetView, rev: Int?) async throws(APIError) -> ViewAnswer {
        try await get(ViewAnswer.self, .putView(view, rev: rev))
    }

    public func me() async throws(APIError) -> Me { try await get(Me.self, .me) }
    public func fleet() async throws(APIError) -> Fleet { try await get(Fleet.self, .fleet) }

    /// Waits up to `wait` seconds for the fleet to differ from `held`; nil when it didn't. The transport's own
    /// timeout must be longer than the wait.
    public func fleet(after held: Fleet, wait: Int = 50) async throws(APIError) -> Fleet? {
        guard let etag = held.etag else { return try await fleet() }
        let answer = try await get(FleetAnswer.self, .fleet(unless: etag, wait: wait))
        if answer.unchanged == true { return nil }
        guard let nodes = answer.nodes, let sessions = answer.sessions else { throw .unreadable }
        var fleet = Fleet(nodes: nodes, sessions: sessions, view: answer.view, viewRev: answer.viewRev)
        fleet.etag = answer.etag
        return fleet
    }

    public func timeline(
        _ to: String, _ request: Timeline.Request, tail: UInt64? = nil, agentId: String? = nil
    ) async throws(APIError) -> TimelinePage {
        try await get(TimelinePage.self, .timeline(to, request, tail: tail, agentId: agentId))
    }

    /// The record an item came from, as its harness wrote it (JSON).
    /// A session's subagents, newest first. `.conflict` from a node too old to list them.
    public func subagents(_ to: String) async throws(APIError) -> [Subagent] {
        try await get(SubagentsAnswer.self, .subagents(to)).subagents
    }

    public func record(_ to: String, of item: ItemID, agentId: String? = nil) async throws(APIError) -> Data {
        try await raw(.record(to, of: item, agentId: agentId))
    }

    /// An image a message shows, read a piece at a time.
    public func image(
        _ to: String, _ image: ShownImage, in item: ItemID, agentId: String? = nil
    ) async throws(APIError) -> LoadedImage {
        var data = Data()
        var size: Int?
        while true {
            let piece = try await get(ImagePiece.self, .image(to, image, in: item, agentId: agentId, offset: data.count))
            // One image from start to end: the same length and type in every piece, each where the last one ended.
            guard let bytes = Data(base64Encoded: piece.data), piece.offset == data.count, piece.size <= imageMax,
                size == nil || size == piece.size, !bytes.isEmpty, data.count + bytes.count <= piece.size
            else { throw .unreadable }
            size = piece.size
            data.append(bytes)
            // Only what its first bytes say it is, and only a kind the app shows: checked as soon as they're here.
            let whole = data.count == piece.size
            if (data.count >= 12 || whole), data.count - bytes.count < 12 || whole {
                guard imageType(of: data) == piece.type else { throw .unreadable }
            }
            if whole { return LoadedImage(type: piece.type, data: data) }
        }
    }

    /// One try at sending an outbox message. Never throws: every way it can go is an outcome the outbox records.
    public func say(_ message: OutboxMessage, images: [SayImage] = [], files: [SayFile] = []) async -> SendOutcome {
        do {
            let (status, body) = try await transport.send(.say(message, images: images, files: files))
            return SendOutcome(status: status, body: body)
        } catch {
            return .noAnswer
        }
    }

    /// Stops a working session's turn. `.conflict` when it isn't working, waits on a prompt or someone is typing in it.
    public func interrupt(_ to: String) async throws(APIError) -> Interrupted {
        return try await get(Acted.self, .interrupt(to)).done == "stopped" ? .stopped : .interrupted
    }

    /// Restarts a session, or has it restart when its turn ends: what happened, in words.
    public func restart(_ to: String) async throws(APIError) -> String {
        let a = try await get(Restarted.self, .restart(to))
        switch a.done {
        case "restarted": return "Restarted"
        case "restarting": return "Restarts when this turn ends"
        case "skipped": return "Not restarted: \(a.note ?? "it was busy")"
        default: return "The restart failed" + (a.note.map { ": \($0)" } ?? "")
        }
    }

    /// Starts a node's rolling restart: what it's doing, in words.
    public func restartNode(_ node: String, needed: Bool) async throws(APIError) -> String {
        let n = try await get(RestartingNode.self, .restartNode(node, needed: needed)).sessions
        return "Restarting \(n == 1 ? "1 session" : "\(n) sessions") on \(node), one at a time"
    }

    /// Stops a node's rolling restart: how far it got, in words.
    public func stopNodeRestart(_ node: String) async throws(APIError) -> String {
        let s = try await get(StoppedRestart.self, .stopNodeRestart(node))
        return "Stopping: \(s.done) of \(s.of) restarted"
    }

    /// Has a working session read what's queued in it now. `.conflict` when it isn't working, nothing is queued, it
    /// waits on a prompt or someone is typing in it.
    /// Takes a message's text back out of its session's input line before the message is deleted. A control plane
    /// from before this existed (404) has nothing to take back.
    public func withdraw(_ to: String, messageId: String) async throws(APIError) -> Withdrawn {
        let answer: (status: Int, body: Data)
        do {
            answer = try await transport.send(.withdraw(to, messageId: messageId))
        } catch {
            throw .unreachable
        }
        switch answer.status {
        case 200..<300:
            if let done = try? JSONDecoder().decode(Unqueued.self, from: answer.body), done.done == "unqueued" {
                return .unqueued(done.text ?? "", others: (done.others ?? []).map(\.text))
            }
            if let done = try? JSONDecoder().decode(Unqueued.self, from: answer.body), done.done == "withdrawn", let with = done.with, !with.isEmpty {
                return .tookOut(with: with)
            }
            return .clear
        case 404: return .clear
        case 409:
            // Only `delivered` means it went in. Anything else (a try still running, a prompt in the way) keeps it.
            let refusal = try? JSONDecoder().decode(Refusal.self, from: answer.body)
            if refusal?.error == "delivered" { return .delivered }
            // Left in the input line where the node can't check it: nothing more to take back from here.
            if refusal?.data?.reason == "left_unchecked" { return .clear }
            // The queue came out and couldn't go back: the person's messages sit in the session's input line.
            if let inBox = refusal?.data?.inBox, !inBox.isEmpty {
                return .notYet(inBox.count == 1 ? "It's in the session's input line now. Edit it again to take it out." : "Your \(inBox.count) waiting messages are in the session's input line now. Edit one again to take them out.")
            }
            return .notYet(refusal?.message)
        default: throw APIError(status: answer.status, body: answer.body) ?? .unreadable
        }
    }

    public func sendNow(_ to: String) async throws(APIError) {
        _ = try await raw(.sendNow(to))
    }

    public func answer(_ to: String, prompt: String, answers: [PromptAnswer]) async throws(APIError) {
        _ = try await raw(.answer(to, prompt: prompt, answers: answers))
    }

    public func mark(_ session: Session, read: Bool? = nil, muted: Bool? = nil) async throws(APIError) -> SessionMark {
        return try await get(MarkAnswer.self, .mark(session, read: read, muted: muted)).mark
    }

    public func resume(_ session: Session) async throws(APIError) {
        _ = try await raw(.resume(session))
    }

    public func devices() async throws(APIError) -> [Device] {
        return try await get(DevicesAnswer.self, .devices).devices
    }

    public func removeDevice(_ id: String) async throws(APIError) {
        _ = try await raw(.removeDevice(id))
    }
}

private struct FleetAnswer: Decodable {
    var unchanged: Bool?
    var etag: String?
    var nodes: [Node]?
    var sessions: [Session]?
    var view: FleetView?
    var viewRev: Int?
}

/// `GET` and `PUT /v1/me/view`.
public struct ViewAnswer: Decodable, Equatable, Sendable {
    public var rev: Int
    public var view: FleetView
}
private struct MarkAnswer: Decodable { var mark: SessionMark }
private struct DevicesAnswer: Decodable { var devices: [Device] }

/// `GET /v1/me`: who this device acts as.
public struct Me: Decodable, Equatable, Sendable {
    public struct Person: Decodable, Equatable, Sendable {
        public var id: String
        public var handle: String
    }
    public struct ThisDevice: Decodable, Equatable, Sendable {
        public var id: String
        public var label: String?
    }
    public var person: Person
    public var tenant: String
    public var device: ThisDevice
}

/// One of the person's devices.
public struct Device: Decodable, Equatable, Sendable, Identifiable {
    public var id: String
    public var label: String?
    /// Milliseconds since 1970.
    public var createdAt: Int64?
    public var lastUsedAt: Int64?
    /// Whether it's the one asking.
    public var current: Bool?
}

/// What stopping a session did.
public enum Interrupted: Equatable, Sendable {
    /// It reads idle now: whatever is waiting to be said can go.
    case stopped
    /// Esc went in but it's still working, usually on a message that was queued in it.
    case interrupted
}

/// A refusal: its code as `{error}`, or a JSON-RPC error's `message`.
private struct Refusal: Decodable {
    struct Detail: Decodable {
        struct Held: Decodable { var messageId: String }
        var reason: String?
        var inBox: [Held]?
    }
    var error: String?
    var message: String?
    var data: Detail?
}

private struct Acted: Decodable { var done: String }
private struct Restarted: Decodable { var done: String; var note: String? }

private struct RestartingNode: Decodable { var sessions: Int }

private struct StoppedRestart: Decodable {
    var done: Int
    var of: Int
}

private struct Unqueued: Decodable {
    struct Other: Decodable { var text: String }
    var done: String?
    var text: String?
    var others: [Other]?
    var with: [String]?
}

private struct SubagentsAnswer: Decodable { var subagents: [Subagent] }

/// An agent a session started, with a conversation of its own.
public struct Subagent: Codable, Equatable, Sendable, Identifiable {
    public var agentId: String
    /// What it was asked to do, in a few words.
    public var description: String?
    public var kind: String?
    public var startedAt: String?
    public var updatedAt: String?
    public var finished: Bool?

    public var id: String { agentId }

    public init(
        agentId: String, description: String? = nil, kind: String? = nil, startedAt: String? = nil,
        updatedAt: String? = nil, finished: Bool? = nil
    ) {
        self.agentId = agentId
        self.description = description
        self.kind = kind
        self.startedAt = startedAt
        self.updatedAt = updatedAt
        self.finished = finished
    }

    /// Still at work: not finished, and its conversation grew in the last ten minutes (one that stopped growing was
    /// most likely stopped).
    public func running(now: Date) -> Bool {
        guard finished != true, let updated = parseTime(updatedAt) else { return false }
        return now.timeIntervalSince(updated) < 600
    }

    /// The name to show: what it was asked, else its kind, else the start of its ID.
    public var name: String { description ?? kind ?? String(agentId.prefix(8)) }
}

/// Running ones first, then the newest.
public func subagentOrder(_ list: [Subagent], now: Date) -> [Subagent] {
    list.enumerated().sorted { a, b in
        let (ra, rb) = (a.element.running(now: now), b.element.running(now: now))
        if ra != rb { return ra }
        let (sa, sb) = (a.element.startedAt ?? "", b.element.startedAt ?? "")
        return sa != sb ? sa > sb : a.offset < b.offset
    }.map(\.element)
}
