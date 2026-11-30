import FleetlayerCore
import Foundation

// The core for an app that isn't written in Swift: each entry point is a name, JSON in and JSON out, so nothing of
// the core's generics, actors or typed errors has to cross to Kotlin. Every answer is `{"ok": …}` or
// `{"error": {"kind": …, "message": …}}`.
//
// Nothing an app passes in may crash it: input that can't be read is an error answer, never a force-unwrap or a
// precondition. A crash inside Swift is a native crash of the whole app (see README.md).
//
// `call` is for the rules that need nothing but their input (arranging the list, a timeline page, the outbox).
// `start` is for what asks the control plane: the core's own `Client` runs, and the HTTP itself is done by whoever
// loaded the facade (Kotlin, with its own HTTP library, certificates and proxy settings). It also has the senders,
// which keep the outbox saved through the host.

/// Something the core asks of the host, which answers with a status and bytes:
/// - `http`: an HTTP request to carry (`method`, `url`, `contentType`, the body). The host adds the `Authorization`
///   header: the token never comes here.
/// - `save`: bytes to keep under `owner` and `name`, written before it answers (200 when they are).
/// - `read`: the bytes kept under `owner` and `name` (200 with them; anything else when there are none).
public struct HostRequest: Sendable, Encodable {
    public var kind: String
    public var method: String?
    public var url: String?
    public var contentType: String?
    public var owner: String?
    public var name: String?
    public var body: Data?

    public init(
        kind: String = "http", method: String? = nil, url: String? = nil, contentType: String? = nil, owner: String? = nil,
        name: String? = nil, body: Data? = nil
    ) {
        (self.kind, self.method, self.url, self.contentType) = (kind, method, url, contentType)
        (self.owner, self.name, self.body) = (owner, name, body)
    }

    private enum CodingKeys: String, CodingKey { case kind, method, url, contentType, owner, name }
}

/// The host's side: the answer's status and body, or a throw when none came. A sender keeps it for as long as it's
/// open, past the end of the call that opened it.
public typealias HostSend = @Sendable (HostRequest) async throws -> (status: Int, body: Data)

public enum Facade {
    public static func call(_ method: String, _ input: Data) -> Data {
        do {
            switch method {
            case "spoken": return ok(spoken(try read(Text.self, input).text))
            case "sayProblem": return ok(sayProblem(try read(Text.self, input).text))
            case "arrange":
                let asked = try read(Arrange.self, input)
                guard let fleet = asked.fleet else { throw Failure(kind: "badInput", message: "no fleet") }
                return ok(arranged(fleet, asked))
            case "timelineApply":
                let asked = try read(Applied.self, input)
                guard let page = asked.page, let request = asked.request?.value else {
                    throw Failure(kind: "badInput", message: "no page or request")
                }
                return ok(apply(page, for: request, to: asked))
            case "timelineRows":
                let asked = try read(Applied.self, input)
                return ok(shown(asked.timeline ?? Timeline(), change: nil, asked))
            case "outbox": return ok(try outbox(try read(OutboxAsk.self, input)))
            #if FLEETLAYER_CRASH_TEST
                // For seeing what a crash inside Swift looks like to the app that loaded it: only in a build made
                // with CRASHTEST=1, never one that ships.
                case "_trap": fatalError("a deliberate trap, asked for by a test")
            #endif
            default: throw Failure(kind: "unknownMethod", message: method)
            }
        } catch let failure as Failure {
            return failed(failure)
        } catch {
            return failed(Failure(kind: "badInput", message: "\(error)"))
        }
    }

    public static func start(_ method: String, _ input: Data, send: @escaping HostSend) async -> Data {
        do {
            switch method {
            case "sessions":
                let asked = try read(Arrange.self, input)
                let fleet = try await client(asked.base, send).fleet()
                return ok(arranged(fleet, asked))
            case "timeline":
                let asked = try read(Applied.self, input)
                guard let to = asked.to, let request = asked.request?.value else {
                    throw Failure(kind: "badInput", message: "no session or request")
                }
                let page = try await client(asked.base, send).timeline(to, request, tail: asked.tail)
                return ok(apply(page, for: request, to: asked))
            case "senderOpen":
                let asked = try read(SenderAsk.self, input)
                let sender = try await Senders.shared.open(try asked.named(), base: asked.base, outbox: asked.outbox, send)
                return ok(now(await sender.outbox))
            case "senderChange":
                let asked = try read(SenderAsk.self, input)
                guard let op = asked.op else { throw Failure(kind: "badInput", message: "no change") }
                // Tried on an empty outbox first: a change that can't be read is refused before anything is touched.
                var scratch = Outbox()
                try apply(op, to: &scratch)
                let sender = try await Senders.shared.named(try asked.named())
                await sender.change { try? apply(op, to: &$0) }
                return ok(now(await sender.outbox))
            case "senderDrain":
                let sender = try await Senders.shared.named(try read(SenderAsk.self, input).named())
                let later = await sender.drain()
                return ok(Drained(later: later, now: now(await sender.outbox)))
            case "senderClose":
                await Senders.shared.close(try read(SenderAsk.self, input).named())
                return ok(true)
            default: throw Failure(kind: "unknownMethod", message: method)
            }
        } catch let error as APIError {
            return failed(Failure(error))
        } catch let failure as Failure {
            return failed(failure)
        } catch {
            return failed(Failure(kind: "badInput", message: "\(error)"))
        }
    }
}

// MARK: - Answers

private struct Failure: Error, Encodable {
    var kind: String
    var message: String?
    /// Whether asking again later, unchanged, may work.
    var temporary: Bool?
}

extension Failure {
    init(_ error: APIError) {
        temporary = error.isTemporary
        switch error {
        case .unreachable: kind = "unreachable"
        case .signedOut: kind = "signedOut"
        case .refused(let why): (kind, message) = ("refused", why)
        case .notFound: kind = "notFound"
        case .conflict(let why): (kind, message) = ("conflict", why)
        case .tooManyRequests: kind = "tooManyRequests"
        case .nodeOffline: kind = "nodeOffline"
        case .server(let status): (kind, message) = ("server", String(status))
        case .unreadable: kind = "unreadable"
        }
    }
}

private struct Ok<Value: Encodable>: Encodable { var ok: Value }
private struct Failed: Encodable { var error: Failure }

private func encoded(_ value: some Encodable) -> Data {
    let encoder = JSONEncoder()
    encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
    return (try? encoder.encode(value)) ?? Data(#"{"error":{"kind":"unwritable"}}"#.utf8)
}

private func ok(_ value: some Encodable) -> Data { encoded(Ok(ok: value)) }
private func failed(_ failure: Failure) -> Data { encoded(Failed(error: failure)) }

private func read<T: Decodable>(_ type: T.Type, _ input: Data) throws -> T {
    try JSONDecoder().decode(type, from: input)
}

private func date(_ ms: Double?) -> Date { ms.map { Date(timeIntervalSince1970: $0 / 1000) } ?? Date() }

// MARK: - What's said

private struct Text: Decodable { var text: String }

private struct Said: Encodable {
    /// The message as it will be typed.
    var normal: String
    /// `empty`, `tooLong`, `unsayableCharacter`, `commandLine`, or nil when it can be said.
    var problem: String?
    var line: Int?
}

private func sayProblem(_ text: String) -> Said {
    var out = Said(normal: FleetlayerCore.Sayable.normal(text))
    switch FleetlayerCore.Sayable.problem(text) {
    case nil: break
    case .empty: out.problem = "empty"
    case .tooLong: out.problem = "tooLong"
    case .unsayableCharacter: out.problem = "unsayableCharacter"
    case .commandLine(let line): (out.problem, out.line) = ("commandLine", line)
    }
    return out
}

// MARK: - The Sessions list

private struct Arrange: Decodable {
    /// The control plane's address, for `start`.
    var base: String?
    /// `GET /v1/fleet`'s answer as it came, for `call`.
    var fleet: Fleet?
    var grouping: Grouping?
    var order: SessionOrder?
    var search: String?
    /// Now, in milliseconds since 1970 (the clock stays the host's).
    var nowMs: Double?
    /// How long a finished session shows as just finished, in seconds (60 when left out; 0: never).
    var justFinished: Double?
}

private struct Sections: Encodable {
    struct Row: Encodable {
        var id: String
        var name: String
        var address: String
        var node: String
        var cwd: String?
        var status: String
        /// The mark beside it: `needsYou`, `working`, `justFinished`, `unread`, `read`, `mutedIdle`, `stopped`.
        var mark: String
        var summary: String?
        var hasPrompt: Bool
        var queued: Int
    }
    struct Section: Encodable {
        var id: String
        var title: String?
        var group: String?
        var icon: SessionIcon?
        var sessions: [Row]
    }
    var sections: [Section]
}

private func arranged(_ fleet: Fleet, _ asked: Arrange) -> Sections {
    let now = date(asked.nowMs)
    let users = Dictionary(fleet.nodes.map { ($0.name, $0.user) }, uniquingKeysWith: { a, _ in a })
    var sections = arrange(
        fleet.sessions, nodes: fleet.nodes, grouping: asked.grouping ?? .machine, order: asked.order ?? .manager,
        view: fleet.view)
    sections = searched(sections, for: asked.search ?? "")
    return Sections(
        sections: sections.map { section in
            Sections.Section(
                id: section.id, title: section.title, group: section.group, icon: section.icon,
                sessions: section.sessions.map { s in
                    Sections.Row(
                        id: s.id, name: s.name, address: s.address, node: s.node,
                        cwd: s.cwd.map { homeAsTilde($0, user: users[s.node] ?? nil) }, status: s.status.rawValue,
                        mark: statusMark(s, now: now, justFinished: asked.justFinished ?? 60).rawValue, summary: s.summary,
                        hasPrompt: s.hasPrompt, queued: s.queued?.count ?? 0)
                })
        })
}

// MARK: - A conversation

private struct Applied: Decodable {
    struct Request: Decodable {
        /// `newest`, `after` or `before` (those two with a `cursor`).
        var kind: String
        var cursor: UInt64?

        var value: Timeline.Request? {
            switch (kind, cursor) {
            case ("newest", _): .newest
            case ("after", let cursor?): .after(cursor)
            case ("before", let cursor?): .before(cursor)
            default: nil
            }
        }
    }
    var base: String?
    var to: String?
    var tail: UInt64?
    /// What the host holds, as the last answer gave it (nothing yet: left out).
    var timeline: Timeline?
    /// `GET /v1/sessions/timeline`'s answer as it came, for `call`.
    var page: TimelinePage?
    var request: Request?
    /// The folds that are open (their row IDs), or every one.
    var open: [String]?
    var all: Bool?
}

private struct Conversation: Encodable {
    struct Change: Encodable {
        /// `unchanged`, `appended`, `prepended`, `reset` or `stale`.
        var kind: String
        var count: Int?
    }
    struct Row: Encodable {
        var id: String
        /// `item`, `fold` or `tool`.
        var type: String
        var item: TimelineItem?
        /// A person's message as shown (without the note of where it was said).
        var spoken: String?
        /// An assistant item that is its turn's last word so far.
        var final: Bool?
        var summary: String?
        var toolCalls: Int?
        var expanded: Bool?
        var result: TimelineItem?
        var failed: Bool?
        var seconds: Int?
    }
    /// To hand back with the next page, and to keep on the phone.
    var timeline: Timeline
    var change: Change?
    var hasOlder: Bool
    var rows: [Row]
}

private func apply(_ page: TimelinePage, for request: Timeline.Request, to asked: Applied) -> Conversation {
    var timeline = asked.timeline ?? Timeline()
    let change: Conversation.Change =
        switch timeline.apply(page, for: request) {
        case .unchanged: .init(kind: "unchanged")
        case .appended(let count): .init(kind: "appended", count: count)
        case .prepended(let count): .init(kind: "prepended", count: count)
        case .reset: .init(kind: "reset")
        case .stale: .init(kind: "stale")
        }
    return shown(timeline, change: change, asked)
}

private func shown(_ timeline: Timeline, change: Conversation.Change?, _ asked: Applied) -> Conversation {
    let rows = conversationRows(timeline.items, open: Set(asked.open ?? []), all: asked.all ?? false).map { row in
        var out = Conversation.Row(id: row.id, type: "item")
        switch row {
        case .item(let item, let final):
            out.item = item
            if item.kind == .user { out.spoken = spoken(item.text ?? "") }
            if item.kind == .assistant { out.final = final }
        case .fold(let fold):
            (out.type, out.summary, out.toolCalls, out.expanded, out.seconds) =
                ("fold", fold.summary, fold.toolCalls, fold.expanded, fold.seconds)
        case .tool(let tool):
            (out.type, out.item, out.result, out.failed, out.seconds) =
                ("tool", tool.call, tool.result, tool.failed, tool.seconds)
        }
        return out
    }
    return Conversation(timeline: timeline, change: change, hasOlder: timeline.hasOlder, rows: rows)
}

// MARK: - The outbox

private struct OutboxAsk: Decodable {
    struct Op: Decodable, Sendable {
        /// `enqueue` (id, to, text, createdAtMs, images), `sending` (id), `record` (id, status, body: what
        /// `POST /v1/sessions/say` answered; a status below zero when no answer came), `recover`, `sendAnyway`
        /// (id, newID), `skipAhead` (id), `edit` (id, text), `discard` (id), or `show`.
        var kind: String
        var id: String?
        var to: String?
        var text: String?
        var createdAtMs: Double?
        var images: [String]?
        var status: Int?
        var body: String?
        var newID: String?
    }
    /// What the host holds, as the last answer gave it (nothing yet: left out).
    var outbox: Outbox?
    var op: Op
}

private struct OutboxNow: Encodable {
    struct Message: Encodable {
        var id: String
        var to: String
        var text: String
        /// `queued`, `sending`, `held` or `failed`.
        var state: String
        /// Why it's held (`movedOn`, `leftGone`, `outcomeUnknown`), failed, or still waiting.
        var why: String?
        var stoppedAhead: Int
        var mustWithdraw: Bool
    }
    /// To hand back with the next change, and to save on the phone.
    var outbox: Outbox
    /// The sessions with a message ready to go, and the message each would send next.
    var next: [Message]
    var messages: [Message]
}

private func outbox(_ asked: OutboxAsk) throws -> OutboxNow {
    var outbox = asked.outbox ?? Outbox()
    try apply(asked.op, to: &outbox)
    return now(outbox)
}

private func apply(_ op: OutboxAsk.Op, to outbox: inout Outbox) throws {
    func id() throws -> String {
        guard let id = op.id else { throw Failure(kind: "badInput", message: "\(op.kind) needs an id") }
        return id
    }
    switch op.kind {
    case "enqueue":
        guard let to = op.to, let text = op.text else { throw Failure(kind: "badInput", message: "enqueue needs to and text") }
        outbox.enqueue(
            OutboxMessage(
                id: try id(), to: to, text: text, createdAt: date(op.createdAtMs), ifStatusChangedAt: nil, images: op.images))
    case "sending": outbox.sending(try id())
    case "record":
        let status = op.status ?? -1
        outbox.record(try id(), status < 0 ? .noAnswer : SendOutcome(status: status, body: Data((op.body ?? "").utf8)))
    case "recover": outbox.recover()
    case "sendAnyway": outbox.sendAnyway(try id(), newID: op.newID ?? OutboxMessage.newID())
    case "skipAhead": outbox.skipAhead(try id())
    case "edit": outbox.edit(try id(), text: op.text ?? "")
    case "discard": outbox.discard(try id())
    case "show": break
    default: throw Failure(kind: "badInput", message: "no outbox change called \(op.kind)")
    }
}

private func now(_ outbox: Outbox) -> OutboxNow {
    func message(_ m: OutboxMessage) -> OutboxNow.Message {
        let (state, why): (String, String?) =
            switch m.state {
            case .queued: ("queued", m.waiting)
            case .sending: ("sending", nil)
            case .held(let held): ("held", held.rawValue)
            case .failed(let why): ("failed", why)
            }
        return .init(
            id: m.id, to: m.to, text: m.text, state: state, why: why, stoppedAhead: outbox.stoppedAhead(of: m.id),
            mustWithdraw: outbox.mustWithdraw(m.id))
    }
    return OutboxNow(
        outbox: outbox, next: outbox.ready.compactMap { outbox.next(for: $0) }.map(message),
        messages: outbox.messages.map(message))
}

// MARK: - Senders

// A sender is the one part that lives on between calls: the core's own `Sender`, which sends each session's messages
// in order, one at a time, and has the outbox saved before a message goes out and after its answer. The host opens
// one per fleet, hands every change to it (`senderChange`, with the outbox's changes), and calls `senderDrain` when
// there may be something to send. It never holds the outbox itself: what `save` gives it is only for the next start.

private struct SenderAsk: Decodable {
    /// The host's name for it (one per fleet); `save` and `read` come back with it as `owner`.
    var sender: String?
    var base: String?
    /// What was saved last time (nothing yet: left out).
    var outbox: Outbox?
    var op: OutboxAsk.Op?

    func named() throws -> String {
        guard let sender, !sender.isEmpty else { throw Failure(kind: "badInput", message: "no sender") }
        return sender
    }
}

private struct Drained: Encodable {
    /// Something is left to try again after a wait (a busy session, a node offline, no answer).
    var later: Bool
    var now: OutboxNow
}

private actor Senders {
    static let shared = Senders()
    private var held: [String: Sender<HostTransport>] = [:]

    /// The sender of this name, made when there isn't one. One that's open keeps its own outbox: it's newer than
    /// anything the host could hand over.
    func open(_ name: String, base: String?, outbox: Outbox?, _ send: @escaping HostSend) async throws -> Sender<HostTransport> {
        if let sender = held[name] { return sender }
        @Sendable func keep(_ what: String, _ value: some Encodable & Sendable) async {
            guard let bytes = try? JSONEncoder().encode(value) else { return }
            _ = try? await send(HostRequest(kind: "save", owner: name, name: what, body: bytes))
        }
        let sender = Sender(try client(base, send), outbox: outbox ?? Outbox()) { await keep("outbox", $0) }
        held[name] = sender
        await sender.pictures { picture in
            guard let answer = try? await send(HostRequest(kind: "read", owner: name, name: picture)), answer.status == 200
            else { return nil }
            return answer.body
        }
        await sender.report { await keep("tries", $0) }
        return sender
    }

    func named(_ name: String) throws -> Sender<HostTransport> {
        guard let sender = held[name] else { throw Failure(kind: "badInput", message: "no sender called \(name) is open") }
        return sender
    }

    func close(_ name: String) { held[name] = nil }
}

// MARK: - The control plane, through the host's HTTP

private struct HostTransport: Transport {
    var base: URL
    var carry: HostSend

    func send(_ request: APIRequest) async throws -> (status: Int, body: Data) {
        // The core's own URL rules (its paths, its query encoding); the token is the host's to add.
        try await carry(
            HostRequest(
                kind: "http", method: request.method, url: request.url(base: base).absoluteString,
                contentType: request.body == nil ? nil : "application/json", body: request.body))
    }
}

private func client(_ base: String?, _ send: @escaping HostSend) throws -> Client<HostTransport> {
    // Checked here, so the core's own URL building (which takes a good address for granted) can't trap on what an
    // app passed in.
    guard let base, let url = URL(string: base), let scheme = url.scheme?.lowercased(), scheme == "https" || scheme == "http",
        url.host?.isEmpty == false, URLComponents(url: url, resolvingAgainstBaseURL: false) != nil
    else { throw Failure(kind: "badInput", message: "no base address") }
    return Client(HostTransport(base: url, carry: send))
}
