import Foundation

/// What the person wrote and the phone hasn't delivered yet.
///
/// Rules (the design's "offline queue"): messages to one session go in order; each has its own ID, which the
/// control plane remembers, so a retry is never typed twice; one the control plane can't deliver yet is tried again
/// under the same ID, with its reason shown; one whose outcome isn't known, or whose text was left in the session's
/// input line too long, stops for the person to decide and is never sent again or thrown away by itself.
public struct OutboxMessage: Codable, Equatable, Sendable, Identifiable {
    public enum Held: String, Codable, Sendable {
        /// The session took a turn after this was written. From before says stopped carrying that condition: one
        /// saved in this state is simply sent.
        case movedOn
        /// Its text was typed into the session's input line and not entered, and is no longer the control plane's to
        /// enter: it waited too long, or was sent or cleared there.
        case leftGone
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
    /// No longer sent or set: says carry no condition on the session's state. Kept so an outbox saved by an older
    /// version still loads.
    public var ifStatusChangedAt: String?
    public var state: State
    /// A try went out and no answer said what happened to it. Its words stay as they are until one does: the control
    /// plane may already hold this ID with them.
    public var unanswered = false
    /// Why the last try didn't go through, when trying again later is right ("someone is typing in it"): shown under
    /// a message that keeps waiting, so the person isn't left guessing.
    public var waiting: String?
    /// The last try left this message's own text in the session's input line (the next try only presses Enter).
    /// Deleting it then takes the text back out first.
    public var left: Bool?
    /// Its pictures: the names the app keeps them under on the phone. Their bytes are read when it's sent.
    public var images: [String]?
    /// Its files: the names they go under and are kept under on the phone. Their bytes are read when it's sent.
    public var files: [OutboxFile]?

    public init(
        id: String, to: String, text: String, createdAt: Date, ifStatusChangedAt: String?, state: State = .queued,
        images: [String]? = nil, files: [OutboxFile]? = nil
    ) {
        self.images = images
        self.files = files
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
    /// `left`: this message's own text is in the session's input line, kept for the next try.
    case tryLater(String?, left: Bool = false)
    /// Its text was left in the input line and is gone from there, or can't be entered any more (409 `left_gone`):
    /// the person decides.
    case leftGone(String)
    /// No answer from the control plane (no connection, a timeout, a proxy's error). It may have the message: the
    /// same ID is sent again, and its answer says which.
    case noAnswer
    /// Refused for good (not allowed, no such session, text that can't be said).
    case refused(String)

    /// From the control plane's answer to `POST /v1/sessions/say`.
    public init(status: Int, body: Data) {
        struct Body: Decodable {
            struct Typed: Decodable {
                var typed: String?
                var reason: String?
            }
            var error: String?
            var message: String?
            var data: Typed?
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
            case "left_gone": self = .leftGone(String(text.prefix(300)))
            // In the input line as a pasted block the node can't check: it will never enter it or take it back
            // itself, so trying again is no use until the person has looked at the terminal.
            case _ where parsed?.data?.reason == "left_unchecked": self = .leftGone(String(text.prefix(300)))
            // Not delivered yet (it's blocked on a prompt, someone is typing in it, the screen changed).
            default: self = .tryLater(text.isEmpty ? nil : String(text.prefix(200)), left: parsed?.data?.typed == "left")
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
        case .sent: messages.removeAll { $0.id == id }
        case .movedOn: update(id) { $0.state = .held(.movedOn) }
        case .outcomeUnknown: update(id) { $0.state = .held(.outcomeUnknown) }
        case .tryLater(let why, let left):
            update(id) { m in
                m.state = .queued
                m.unanswered = false
                m.waiting = why
                m.left = left
            }
        case .leftGone(let why):
            update(id) { m in
                m.state = .held(.leftGone)
                m.waiting = why
                m.left = false
            }
        case .noAnswer: update(id) { $0.state = .queued }
        case .refused(let why): update(id) { $0.state = .failed(why) }
        }
    }

    /// The app was closed while messages were on their way. Each goes again under the same ID, which is typed at
    /// most once: the control plane answers that it was sent, or that it can't tell.
    public mutating func recover() {
        for i in messages.indices where messages[i].state == .sending || messages[i].state == .held(.movedOn) {
            messages[i].state = .queued
        }
    }

    /// The person says to send a stopped message again. One whose outcome isn't known, or whose text was left and is
    /// gone, goes under a new ID (`newID`), since the old one is never typed again.
    public mutating func sendAnyway(_ id: String, newID: String) {
        update(id) { m in
            if m.state == .held(.outcomeUnknown) || m.state == .held(.leftGone) { m.id = newID }
            m.unanswered = false
            m.waiting = nil
            m.left = nil
            m.ifStatusChangedAt = nil
            m.state = .queued
        }
    }

    /// How many messages ahead of this one, for the same session, have stopped for the person to decide: it waits
    /// behind them.
    public func stoppedAhead(of id: String) -> Int {
        guard let me = messages.firstIndex(where: { $0.id == id }) else { return 0 }
        return messages[..<me].count { m in
            guard m.to == messages[me].to else { return false }
            switch m.state {
            case .held, .failed: return true
            case .queued, .sending: return false
            }
        }
    }

    /// The person sends this one ahead of the stopped messages it waits behind.
    public mutating func skipAhead(_ id: String) {
        guard let me = messages.firstIndex(where: { $0.id == id }),
            let first = messages.firstIndex(where: { $0.to == messages[me].to }), first < me
        else { return }
        messages.insert(messages.remove(at: me), at: first)
    }

    /// Whether deleting this message must first take its text back out of the session's input line.
    public func mustWithdraw(_ id: String) -> Bool {
        guard let m = messages.first(where: { $0.id == id }) else { return false }
        return m.left == true || m.state == .held(.outcomeUnknown)
    }

    /// Says why a message is still here (a delete that couldn't go through yet).
    public mutating func note(_ id: String, _ why: String) {
        update(id) { $0.waiting = why }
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

/// How long to wait before trying again what the control plane couldn't deliver yet: 2, 5, 10, 30, then every 60
/// seconds.
public struct SayBackoff: Equatable, Sendable {
    public private(set) var tries = 0

    public init() {}

    public mutating func next() -> TimeInterval {
        let waits: [TimeInterval] = [2, 5, 10, 30, 60]
        defer { tries += 1 }
        return waits[min(tries, waits.count - 1)]
    }
}

/// What came of taking a message's text back out of a session's input line.
public enum Withdrawn: Equatable, Sendable {
    /// Taken out, already gone, or never there: the message can be deleted.
    case clear
    /// It was delivered after all.
    case delivered
    /// It was waiting in the session's queue and has been taken out of it: its text, for the person to change. The
    /// queue only comes out whole, so `others` are the texts of messages that came out with it and weren't put back:
    /// they're said again.
    case unqueued(String, others: [String])
    /// Taken out of the session's input line, where it sat with other messages of the person's that had come out of
    /// the queue together: those came out with it (their IDs), and are said again.
    case tookOut(with: [String])
    /// Not yet: a try is still running, or a prompt or menu is in the way. The message stays, with the control
    /// plane's reason when it gave one, and the person asks again later.
    case notYet(String?)
}
