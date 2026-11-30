import Foundation

/// What the person wrote and the phone hasn't delivered yet.
///
/// Rules (the design's "offline queue"): messages to one session go in order; each has its own ID, which the
/// control plane remembers, so a retry is never typed twice; a message written before the session took another turn
/// is held for the person to decide; one whose outcome isn't known is never sent again by itself.
public struct OutboxMessage: Codable, Equatable, Sendable, Identifiable {
    public enum Held: String, Codable, Sendable {
        /// The session took a turn after this was written.
        case movedOn
        /// It was sent and no answer came back: it may have been typed.
        case outcomeUnknown
    }

    public enum State: Codable, Equatable, Sendable {
        case queued
        case sending
        case held(Held)
        case failed(String)
    }

    /// The message ID sent to the control plane.
    public var id: String
    /// `<tab or ID>@<node>`.
    public var to: String
    public var text: String
    public var createdAt: Date
    /// The session's `statusChangedAt` when the person wrote this: sent as `ifStatusChangedAt`, unless they chose to
    /// send it anyway.
    public var ifStatusChangedAt: String?
    public var state: State
    /// A try went out and no answer said what happened to it. Its words stay as they are until one does: the control
    /// plane may already hold this ID with them.
    public var unanswered = false
    /// Why the last try didn't go through, when trying again later is right ("someone is typing in it"): shown under
    /// a message that keeps waiting, so the person isn't left guessing.
    public var waiting: String?

    public init(id: String, to: String, text: String, createdAt: Date, ifStatusChangedAt: String?, state: State = .queued) {
        self.id = id
        self.to = to
        self.text = text
        self.createdAt = createdAt
        self.ifStatusChangedAt = ifStatusChangedAt
        self.state = state
    }
}

/// How one try at sending went.
public enum SendOutcome: Equatable, Sendable {
    case sent
    /// The session moved on since it was written (409 `moved_on`).
    case movedOn
    /// The control plane says an earlier try's outcome isn't known (409 `outcome_unknown`): the person decides.
    case outcomeUnknown
    /// Nothing was typed and trying again later is right: the session is working, the node is offline, too many
    /// requests. The ID is free again. With the control plane's reason, when it gave one.
    case tryLater(String?)
    /// No answer from the control plane (no connection, a timeout, a proxy's error). It may have the message: the
    /// same ID is sent again, and its answer says which.
    case noAnswer
    /// Refused for good (not allowed, no such session, text that can't be said).
    case refused(String)

    /// From the control plane's answer to `POST /v1/sessions/say`.
    public init(status: Int, body: Data) {
        struct Body: Decodable {
            var error: String?
            var message: String?
        }
        let parsed = try? JSONDecoder().decode(Body.self, from: body)
        let text = parsed?.message ?? String(decoding: body, as: UTF8.self)
        switch status {
        case 200..<300: self = .sent
        case 409:
            switch parsed?.error {
            case "moved_on": self = .movedOn
            case "outcome_unknown": self = .outcomeUnknown
            // Busy (it's working, or blocked on a prompt): nothing was typed.
            default: self = .tryLater(text.isEmpty ? nil : String(text.prefix(200)))
            }
        case 503: self = .tryLater("its machine is offline")
        case 429: self = .tryLater(nil)
        case 500..<600: self = .noAnswer
        default: self = .refused(text)
        }
    }
}

public struct Outbox: Codable, Equatable, Sendable {
    /// Oldest first.
    public private(set) var messages: [OutboxMessage] = []

    public init() {}

    public mutating func enqueue(_ message: OutboxMessage) {
        messages.append(message)
    }

    public func pending(for to: String) -> [OutboxMessage] {
        messages.filter { $0.to == to }
    }

    /// The next message to send to `to`: its oldest, when that one is queued. A message that's being sent, held or
    /// failed keeps the ones behind it waiting, so nothing arrives out of order.
    public func next(for to: String) -> OutboxMessage? {
        guard let first = messages.first(where: { $0.to == to }), first.state == .queued else { return nil }
        return first
    }

    /// Every session with a message ready to go.
    public var ready: [String] {
        var seen = Set<String>()
        return messages.compactMap { m in seen.insert(m.to).inserted && m.state == .queued ? m.to : nil }
    }

    public mutating func sending(_ id: String) {
        update(id) { m in
            m.state = .sending
            m.unanswered = true
        }
    }

    public mutating func record(_ id: String, _ outcome: SendOutcome) {
        switch outcome {
        case .sent:
            // Its arrival is what moves the session on next: the ones written behind it aren't held for that.
            if let to = messages.first(where: { $0.id == id })?.to {
                for i in messages.indices where messages[i].to == to { messages[i].ifStatusChangedAt = nil }
            }
            messages.removeAll { $0.id == id }
        case .movedOn: update(id) { $0.state = .held(.movedOn) }
        case .outcomeUnknown: update(id) { $0.state = .held(.outcomeUnknown) }
        case .tryLater(let why):
            update(id) { m in
                m.state = .queued
                m.unanswered = false
                m.waiting = why
            }
        case .noAnswer: update(id) { $0.state = .queued }
        case .refused(let why): update(id) { $0.state = .failed(why) }
        }
    }

    /// The app was closed while messages were on their way. Each goes again under the same ID, which is typed at
    /// most once: the control plane answers that it was sent, or that it can't tell.
    public mutating func recover() {
        for i in messages.indices where messages[i].state == .sending {
            messages[i].state = .queued
        }
    }

    /// The person says to send a held or failed message after all. One held because the session moved on goes without
    /// that condition; one whose outcome isn't known goes under a new ID (`newID`), since the old one is never typed
    /// again.
    public mutating func sendAnyway(_ id: String, newID: String) {
        update(id) { m in
            if m.state == .held(.outcomeUnknown) { m.id = newID }
            m.unanswered = false
            m.ifStatusChangedAt = nil
            m.state = .queued
        }
    }

    /// The person says to send everything waiting for `to` although the session moved on: each goes without that
    /// condition, in order. Ones that failed or whose outcome isn't known stay for their own answer.
    public mutating func sendAllAnyway(to: String) {
        for i in messages.indices where messages[i].to == to {
            switch messages[i].state {
            case .held(.movedOn), .queued:
                messages[i].ifStatusChangedAt = nil
                messages[i].state = .queued
            default: break
            }
        }
    }

    public mutating func discard(_ id: String) {
        messages.removeAll { $0.id == id }
    }

    /// Change a message's words while it waits. Not once a try has gone out unanswered: the same ID with other
    /// words would be answered as the first ones.
    public mutating func edit(_ id: String, text: String) {
        update(id) { m in
            if !m.unanswered { m.text = text }
        }
    }

    private mutating func update(_ id: String, _ change: (inout OutboxMessage) -> Void) {
        guard let i = messages.firstIndex(where: { $0.id == id }) else { return }
        change(&messages[i])
    }
}
