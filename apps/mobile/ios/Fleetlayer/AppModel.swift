import FleetlayerCore
import Foundation
import Observation

/// How the link to the control plane is, for the one quiet line the lists show when it isn't fine.
enum Link: Equatable {
    case fine
    case connecting
    case waiting
    case signedOut
}

/// Everything the screens show, and the work behind it: following the fleet, sending the outbox.
@Observable
final class AppModel {
    private(set) var connection: Connection?
    private(set) var fleet = Fleet()
    private(set) var loaded = false
    private(set) var link = Link.connecting
    private(set) var outbox = Outbox()
    var settings = ViewSettings() {
        didSet { if settings != oldValue { Files.save(settings, "settings") } }
    }

    private var client: Client<Network>?
    private var sender: Sender<Network>?
    private var following: Task<Void, Never>?
    private var sending: Task<Void, Never>?

    init() {
        settings = Files.load(ViewSettings.self, "settings") ?? ViewSettings()
        if let saved = Files.load(Connection.self, "connection"), let token = Keychain.token(for: saved.address) {
            start(saved, token: token)
        }
    }

    /// Checks an address and a device token, and keeps them when the control plane knows the device.
    func connect(address: String, token: String) async -> String? {
        var text = address.trimmingCharacters(in: .whitespacesAndNewlines)
        if !text.contains("://") { text = "https://" + text }
        guard let url = URL(string: text), url.host() != nil else { return "That isn't an address." }
        let token = token.trimmingCharacters(in: .whitespacesAndNewlines)
        do {
            let me = try await Client(Network(address: url, token: token)).me()
            let connection = Connection(address: url, handle: me.person.handle)
            Keychain.set(token, for: url)
            Files.save(connection, "connection")
            start(connection, token: token)
            return nil
        } catch {
            switch error {
            case .signedOut: return "That token isn't one of this fleet's devices."
            case .unreachable: return "No answer from that address."
            default: return "That address didn't answer as a Fleetlayer control plane."
            }
        }
    }

    func disconnect() {
        following?.cancel()
        sending?.cancel()
        if let connection { Keychain.set(nil, for: connection.address) }
        Files.remove("connection")
        Files.remove("outbox")
        (connection, client, sender, fleet, loaded, outbox) = (nil, nil, nil, Fleet(), false, Outbox())
    }

    private func start(_ connection: Connection, token: String) {
        let client = Client(Network(address: connection.address, token: token))
        self.connection = connection
        self.client = client
        let saved = Files.load(Outbox.self, "outbox") ?? Outbox()
        sender = Sender(client, outbox: saved) { Files.save($0, "outbox") }
        outbox = saved
        link = .connecting
        following?.cancel()
        following = Task { await follow(client) }
        send()
    }

    /// Holds one request open with the control plane; it answers when this person's fleet changes.
    private func follow(_ client: Client<Network>) async {
        var backoff = Backoff()
        while !Task.isCancelled {
            do {
                if let next = try await (loaded ? client.fleet(after: fleet) : client.fleet()) {
                    fleet = next
                    loaded = true
                }
                link = .fine
                backoff.succeeded()
                // Back online: anything waiting in the outbox goes now.
                send()
            } catch {
                if Task.isCancelled { return }
                if error == .signedOut {
                    link = .signedOut
                    return
                }
                link = .waiting
                try? await Task.sleep(for: .seconds(backoff.next(jitter: .random(in: 0...1))))
            }
        }
    }

    // MARK: Sessions

    func session(_ id: String) -> Session? { fleet.sessions.first { $0.id == id } }

    var sections: [SessionSection] {
        arrange(fleet.sessions.filter(\.running), nodes: fleet.nodes, grouping: settings.grouping, order: settings.order)
    }

    func mark(_ session: Session, read: Bool? = nil, muted: Bool? = nil) {
        guard let client else { return }
        // Shown at once; the fleet's next answer confirms it.
        if let i = fleet.sessions.firstIndex(where: { $0.id == session.id }) {
            if let read { fleet.sessions[i].mark.unread = !read }
            if let muted { fleet.sessions[i].mark.muted = muted }
        }
        Task { _ = try? await client.mark(session, read: read, muted: muted) }
    }

    func timeline(_ session: Session, _ request: FleetlayerCore.Timeline.Request) async throws(APIError) -> TimelinePage {
        guard let client else { throw .signedOut }
        return try await client.timeline(session.address, request)
    }

    func answer(_ session: Session, prompt: BlockedPrompt, _ answers: [PromptAnswer]) async -> String? {
        guard let client else { return nil }
        do {
            try await client.answer(session.address, prompt: prompt.id, answers: answers)
            return nil
        } catch {
            if case .conflict = error { return "That prompt is gone." }
            return error.isTemporary ? "Couldn't reach the session. Try again." : "Not allowed."
        }
    }

    // MARK: Outbox

    func say(_ text: String, to session: Session) {
        let message = OutboxMessage(
            id: OutboxMessage.newID(), to: session.address, text: Sayable.normal(text), createdAt: .now,
            ifStatusChangedAt: session.statusChangedAt)
        change { $0.enqueue(message) }
    }

    func change(_ change: @escaping @Sendable (inout Outbox) -> Void) {
        change(&outbox)
        guard let sender else { return }
        Task {
            await sender.change(change)
            send()
        }
    }

    /// Sends what can go, and tries again after a wait while something is left.
    private func send() {
        guard sending == nil, let sender else { return }
        sending = Task {
            var backoff = Backoff()
            while !Task.isCancelled {
                let again = await sender.drain()
                outbox = await sender.outbox
                if !again { break }
                try? await Task.sleep(for: .seconds(backoff.next(jitter: .random(in: 0...1))))
            }
            sending = nil
            // Something queued while the last pass was finishing.
            if await !sender.outbox.ready.isEmpty, !Task.isCancelled { send() }
        }
    }
}
