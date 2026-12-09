import UIKit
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
    /// Every fleet the phone is signed in to, and the one being shown.
    private(set) var accounts: [Account] = []
    private(set) var current: Account?
    var connection: Connection? { current.map { Connection(address: $0.address, handle: $0.handle) } }
    /// How many sessions wait on the person in each of the other fleets, by the fleet's ID.
    private(set) var waiting: [String: Int] = [:]
    @ObservationIgnored private var watching: [Task<Void, Never>] = []
    /// True while one fleet's state is put away and another's brought out: nothing is saved meanwhile.
    @ObservationIgnored private var quiet = false
    private(set) var fleet = Fleet()
    /// Sessions as the list shows them, worked out when the fleet or the view's settings change, not on every draw.
    private(set) var sections: [SessionSection] = []
    private(set) var loaded = false
    private(set) var link = Link.connecting
    private(set) var outbox = Outbox()
    var settings = ViewSettings() {
        didSet {
            guard settings != oldValue else { return }
            if settings.grouping != oldValue.grouping || settings.order != oldValue.order { rearrange() }
            // Written off the main thread: a tap never waits for the disk.
            let saved = settings
            Task.detached(priority: .utility) { Files.save(saved, "settings") }
        }
    }

    /// Messages sent from this phone that the sessions' timelines haven't all shown yet.
    private(set) var sent: [SentMessage] = [] {
        didSet {
            guard sent != oldValue, !quiet else { return }
            let (saved, scope) = (sent, Files.scope)
            Task.detached(priority: .utility) { Files.save(saved, "sent", scope: scope) }
        }
    }
    @ObservationIgnored private var conversations: [String: Conversation] = [:]
    @ObservationIgnored fileprivate var lastEntries: (EntriesFor, [ChatEntry])?
    @ObservationIgnored private var prefetching: Task<Void, Never>?

    private var client: Client<Network>?
    /// What agents wait on the person for in this fleet, and this phone's key for answering.
    private(set) var approvals: Approvals?
    /// How many Claude accounts the fleet reads, once asked: the Usage tab shows from the second (sc-11020).
    private(set) var claudeAccounts = 0
    var usageShown: Bool { claudeAccounts >= 2 }
    private var sender: Sender<Network>?
    /// A change to the person's view that the control plane hasn't confirmed yet: shown at once, whatever the fleet's
    /// next answer still says.
    /// Why the last change to icons or groups wasn't saved, to show once.
    var viewProblem: String?
    private var pendingView: FleetView? { didSet { if pendingView != oldValue { rearrange() } } }
    private var savingView: Task<Void, Never>?
    /// How the person likes their fleet shown: icons and their own groups, the same on all their devices.
    var view: FleetView { pendingView ?? fleet.view ?? FleetView() }

    /// A place in a session to show on opening it, from a search's hit: the list scrolls there once it's loaded.
    var reach: Reach?

    /// Each session's subagents, as last heard.
    private(set) var subagents: [String: [Subagent]] = [:]
    /// What's typed and not yet sent in each session, by `<tab or session ID>@<node>`: kept on the phone, so it's
    /// there after leaving the session or restarting the app.
    /// A message taken back to be changed, by its session's address: the message box takes it and clears this.
    var edits: [String: String] = [:]
    var drafts: [String: String] = [:] {
        didSet {
            guard drafts != oldValue, !quiet else { return }
            savingDrafts?.cancel()
            let (saved, scope) = (drafts, Files.scope)
            // Once typing pauses, and one save at a time so an older one can't land last.
            savingDrafts = Task {
                try? await Task.sleep(for: .milliseconds(400))
                guard !Task.isCancelled else { return }
                await Task.detached(priority: .utility) { Files.save(saved, "drafts", scope: scope) }.value
            }
        }
    }
    private var savingDrafts: Task<Void, Never>?
    private var following: Task<Void, Never>?
    private var sending: Task<Void, Never>?

    init() {
        settings = Files.load(ViewSettings.self, "settings") ?? ViewSettings()
        // The pictures of the app take each screen light and dark (`-demoTheme dark`).
        if Demo.on, let theme = UserDefaults.standard.string(forKey: "demoTheme").flatMap(Theme.init(rawValue:)) {
            settings.theme = theme
        }
        // Leaving the app mid-word: saved at once, not after the pause.
        NotificationCenter.default.addObserver(
            forName: UIApplication.willResignActiveNotification, object: nil, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self, self.current != nil else { return }
                self.savingDrafts?.cancel()
                Files.save(self.drafts, "drafts")
            }
        }
        if Demo.on && !Demo.fresh {
            accounts = [Account(id: "", address: Demo.address, handle: "sam")]
            if Demo.two { accounts.append(Account(id: "work", address: Demo.second, handle: "sam")) }
        } else if let saved = Files.load([Account].self, "accounts") {
            accounts = saved
        } else if let first = Files.load(Connection.self, "connection", scope: "") {
            // From before the app knew about several fleets: the one it had becomes the first.
            accounts = [Account(id: "", address: first.address, handle: first.handle)]
            Files.save(accounts, "accounts")
        }
        let last = UserDefaults.standard.string(forKey: Place.fleet)
        if let account = accounts.first(where: { $0.id == last }) ?? accounts.first, let token = token(of: account) {
            enter(account, token: token)
        }
    }

    private func token(of account: Account) -> String? { Demo.on ? "demo" : Keychain.token(for: account.tokenName) }

    /// Checks an address and a device token, and keeps them when the control plane knows the device.
    func connect(address: String, token: String) async -> String? {
        var text = address.trimmingCharacters(in: .whitespacesAndNewlines)
        if !text.contains("://") { text = "https://" + text }
        guard let url = URL(string: text), url.host() != nil else { return "That isn't an address." }
        let token = token.trimmingCharacters(in: .whitespacesAndNewlines)
        do {
            let me = try await Client(Network(address: url, token: token)).me()
            // Signing in again to a fleet that's here already replaces its token.
            let account =
                accounts.first { $0.address == url && $0.handle == me.person.handle }
                ?? Account(id: accounts.isEmpty ? "" : String(UUID().uuidString.lowercased().prefix(8)), address: url, handle: me.person.handle)
            Keychain.set(token, for: account.tokenName)
            if !accounts.contains(account) {
                accounts.append(account)
                Files.save(accounts, "accounts")
            }
            leave()
            enter(account, token: token)
            return nil
        } catch {
            switch error {
            case .signedOut: return "That token isn't one of this fleet's devices."
            case .unreachable: return "No answer from that address."
            default: return "That address didn't answer as a Fleetlayer control plane."
            }
        }
    }

    /// Shows another of the fleets the phone is signed in to.
    func show(_ account: Account) {
        guard account != current, let token = token(of: account) else { return }
        leave()
        enter(account, token: token)
    }

    /// Signs out of a fleet (the one being shown when none is named) and forgets what the phone kept of it. When it
    /// was the one shown, another fleet, if there is one, is shown in its place.
    func disconnect(_ which: Account? = nil) {
        guard let account = which ?? current else { return }
        guard account == current else {
            Keychain.set(nil, for: account.tokenName)
            let scope = account.scope
            for name in ["connection", "outbox", "sent", "say-tries", "drafts"] { Files.remove(name, scope: scope) }
            Files.removeAll(prefix: "t-", scope: scope)
            Outgoing.forget(scope: scope)
            Approvals.forget(account)
            accounts.removeAll { $0.id == account.id }
            Files.save(accounts, "accounts")
            // Its follower stops with the rest, and starts again for the fleets still here.
            watchOthers()
            return
        }
        leave()
        Keychain.set(nil, for: account.tokenName)
        let scope = account.scope
        for name in ["connection", "outbox", "sent", "say-tries", "drafts"] { Files.remove(name, scope: scope) }
        Files.removeAll(prefix: "t-", scope: scope)
        Outgoing.forget(scope: scope)
        Approvals.forget(account)
        ImageShelf.forget()
        Place.forget()
        accounts.removeAll { $0.id == account.id }
        Files.save(accounts, "accounts")
        if let next = accounts.first, let token = token(of: next) { enter(next, token: token) }
    }

    /// Puts the shown fleet's state away: what's typed is saved, its requests stop, and nothing of it stays on screen.
    private func leave() {
        following?.cancel()
        approvals?.stop()
        approvals = nil
        sending?.cancel()
        sending = nil
        prefetching?.cancel()
        prefetching = nil
        savingView?.cancel()
        savingDrafts?.cancel()
        for task in watching { task.cancel() }
        watching = []
        if current != nil { Files.save(drafts, "drafts") }
        quiet = true
        defer { quiet = false }
        // The conversation that was open belongs to the fleet being left.
        UserDefaults.standard.removeObject(forKey: Place.sessions)
        conversations = [:]
        lastEntries = nil
        subagents = [:]
        edits = [:]
        drafts = [:]
        sent = []
        pendingView = nil
        viewProblem = nil
        (current, client, sender, fleet, loaded, outbox, sections) = (nil, nil, nil, Fleet(), false, Outbox(), [])
        claudeAccounts = 0
    }

    /// Brings a fleet's state out and starts following it.
    private func enter(_ account: Account, token: String) {
        Files.scope = account.scope
        UserDefaults.standard.set(account.id, forKey: Place.fleet)
        quiet = true
        drafts = Files.load([String: String].self, "drafts") ?? [:]
        current = account
        quiet = false
        start(Connection(address: account.address, handle: account.handle), token: token)
        watchOthers()
    }

    /// Follows the other fleets just enough to say how many of their sessions wait on the person.
    private func watchOthers() {
        for task in watching { task.cancel() }
        waiting = waiting.filter { id, _ in accounts.contains { $0.id == id } && id != current?.id }
        watching = accounts.filter { $0.id != current?.id }.compactMap { account -> Task<Void, Never>? in
            guard let token = token(of: account) else { return nil }
            let client = Client(Network(address: account.address, token: token))
            return Task { [weak self] in
                var (held, backoff) = (Fleet(), Backoff())
                while !Task.isCancelled {
                    do throws(APIError) {
                        if let next = try await client.fleet(after: held) {
                            held = next
                            let count = next.sessions.count { statusMark($0, now: DisplayClock.now, justFinished: nil) == .needsYou }
                            guard !Task.isCancelled, let self else { return }
                            if self.waiting[account.id] != count { self.waiting[account.id] = count }
                        }
                        backoff.succeeded()
                    } catch {
                        if Task.isCancelled || error == .signedOut { return }
                        try? await Task.sleep(for: .seconds(backoff.next(jitter: .random(in: 0...1))))
                    }
                }
            }
        }
    }

    private func start(_ connection: Connection, token: String) {
        let client = Client(Network(address: connection.address, token: token))
        self.client = client
        approvals?.stop()
        approvals = current.map { Approvals($0, client: client) }
        // The sender outlives a change of fleet by a moment: it keeps writing under the fleet it was made for.
        let scope = Files.scope
        let saved = Files.load(Outbox.self, "outbox") ?? Outbox()
        let sender = Sender(client, outbox: saved) { Files.save($0, "outbox", scope: scope) }
        self.sender = sender
        // What each try at sending was answered, kept on the phone for finding a delivery problem.
        Task { await sender.report { Files.save($0, "say-tries", scope: scope) } }
        Task { await sender.pictures { Outgoing.read($0, scope: scope) } }
        outbox = saved
        sent = Files.load([SentMessage].self, "sent") ?? []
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
                    // An answer that came as the fleet shown was changed belongs to the one left.
                    guard !Task.isCancelled else { return }
                    take(next)
                    // The first answer: how many accounts there are, once, for the Usage tab.
                    if !loaded { Task { _ = await usage() } }
                    loaded = true
                    prefetch()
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

    /// The account that runs a session's node, whose home folder is shown as `~`.
    func user(of session: Session) -> String? { fleet.nodes.first { $0.name == session.node }?.user }

    /// The fleet as just heard. Nothing is set that hasn't changed: every view that reads it would be drawn again.
    private func take(_ next: Fleet) {
        guard Perf.time("fleet compare", { next != fleet }) else { return }
        Perf.time("fleet assign") { fleet = next }
        rearrange()
    }

    private func rearrange() {
        let next = Perf.time("arrange") {
            arrange(
                fleet.sessions.filter(\.running), nodes: fleet.nodes, grouping: settings.grouping, order: settings.order,
                view: view)
        }
        if next != sections { Perf.time("sections assign") { sections = next } }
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

    func timeline(_ session: Session, _ request: FleetlayerCore.Timeline.Request, agent: String? = nil) async throws(APIError) -> TimelinePage {
        guard let client else { throw .signedOut }
        // A small first page draws fast on any link; older pages come in bigger pieces as the reader scrolls up.
        let tail: UInt64? =
            switch request {
            case .newest: 96 * 1024
            case .before: 384 * 1024
            case .after: nil
            }
        return try await client.timeline(session.address, request, tail: tail, agentId: agent)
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

    /// Stops a working session's turn, as Esc does. What was waiting to be said goes the moment it's idle.
    func stop(_ session: Session) async -> String? {
        guard let client else { return nil }
        do {
            if try await client.interrupt(session.address) == .stopped { send() }
            return nil
        } catch {
            if case .conflict = error { return "It can't be stopped right now." }
            return error.isTemporary ? "Couldn't reach the session. Try again." : "Not allowed."
        }
    }

    /// Restarts a session (sc-10353), or has it restart when its turn ends: what happened, in words.
    func restart(_ session: Session) async -> String {
        guard let client else { return "Not signed in." }
        do {
            return try await client.restart(session.address)
        } catch {
            if case .refused(let why) = error { return "Not restarted: \(why)" }
            return error.isTemporary ? "Couldn't reach the session. Try again." : "Not restarted."
        }
    }

    /// Restarts a node's sessions one at a time (Restart sessions on its heading): what's happening, in words.
    func restartNode(_ node: String, needed: Bool) async -> String {
        guard let client else { return "Not signed in." }
        do {
            return try await client.restartNode(node, needed: needed)
        } catch {
            if case .refused(let why) = error { return "Not restarted: \(why)" }
            if case .conflict(let why) = error { return "Not restarted: \(why)" }
            return error.isTemporary ? "Couldn't reach the control plane. Try again." : "Not restarted."
        }
    }

    /// Stops a node's rolling restart this person started (Stop restarting on its heading): how far it got, in words.
    func stopNodeRestart(_ node: String) async -> String {
        guard let client else { return "Not signed in." }
        do {
            return try await client.stopNodeRestart(node)
        } catch {
            if case .refused(let why) = error { return "Not stopped: \(why)" }
            if case .conflict(let why) = error { return "Not stopped: \(why)" }
            return error.isTemporary ? "Couldn't reach the control plane. Try again." : "Not stopped."
        }
    }

    /// Has a working session read what's queued in it now.
    func sendNow(_ session: Session) async -> String? {
        guard let client else { return nil }
        // Pressed before the message has reached the session: wait for it to get there first.
        for _ in 0..<50 where !outbox.pending(for: session.address).isEmpty {
            try? await Task.sleep(for: .milliseconds(200))
        }
        do {
            try await client.sendNow(session.address)
            return nil
        } catch {
            if case .conflict = error { return "It can't take it right now." }
            return error.isTemporary ? "Couldn't reach the session. Try again." : "Not allowed."
        }
    }

    /// Asks which agents a session started; keeps the last answer when this one fails.
    func loadSubagents(_ session: Session) async {
        guard session.listsSubagents, let client, let list = try? await client.subagents(session.address) else { return }
        if subagents[session.id] != list { subagents[session.id] = list }
    }

    /// Changes the person's view: on screen at once, then saved; when another device changed it meanwhile, the
    /// change is made again on top of theirs.
    func changeView(_ change: @escaping @MainActor (inout FleetView) -> Void) {
        var new = view
        change(&new)
        guard new != view else { return }
        pendingView = new
        let previous = savingView
        savingView = Task {
            await previous?.value
            guard let client else { return }
            var sending = new
            for _ in 0..<3 {
                do throws(APIError) {
                    let kept = try await client.putView(sending, rev: fleet.viewRev ?? 0)
                    fleet.view = kept.view
                    fleet.viewRev = kept.rev
                    break
                } catch {
                    // Refused as it stands (a name the control plane won't keep): said, not dropped silently.
                    if case .refused(let why) = error { viewProblem = why }
                    guard case .conflict = error, let theirs = try? await client.view() else { break }
                    fleet.view = theirs.view
                    fleet.viewRev = theirs.rev
                    sending = theirs.view
                    change(&sending)
                }
            }
            // A later change is still on its way: it keeps showing until its own save ends.
            if pendingView == new { pendingView = nil }
        }
    }

    /// Burn rates and forecasts, or nil when the fleet has none to give (an older control plane) or can't be asked.
    func usageTrend() async -> UsageTrend? {
        guard let client else { return nil }
        return try? await client.usageTrend()
    }

    /// Searches every transcript the person may read. The text is asked for and shown, never kept.
    func search(_ text: String) async throws(APIError) -> TranscriptSearch {
        guard let client else { throw .signedOut }
        return try await client.search(text)
    }

    /// Each Claude account's usage, or nil when the fleet couldn't be asked.
    func usage() async -> [AccountUsage]? {
        guard let client else { return nil }
        let fresh = try? await client.usage()
        if let fresh { claudeAccounts = fresh.count }
        return fresh
    }

    // MARK: Icons

    /// A session's icon: its own (a saved picture, or the one kept with the fleet), else the first rule its name
    /// matches. None while icons are turned off.
    func icon(of session: Session) -> IconChoice? {
        guard settings.showIcons else { return nil }
        if let image = settings.imageIcons[session.address] { return IconChoice(image: image) }
        if let icon = view.icons[session.address] { return IconChoice(icon: icon) }
        return iconRule(for: session.name, in: settings.iconRules)?.icon
    }

    /// Gives these sessions an icon of their own, or takes it away. A picture stays on this phone; the rest is kept
    /// with the fleet.
    func setIcon(_ choice: IconChoice?, for addresses: [String]) {
        var changed = settings
        for address in addresses { changed.imageIcons[address] = choice?.image }
        settings = changed
        let kept = choice?.image == nil ? choice?.icon : nil
        changeView { view in
            for address in addresses { view.icons[address] = kept }
        }
    }

    /// These sessions drop their own icons, so the rules give them theirs.
    func followRules(_ addresses: [String]) { setIcon(nil, for: addresses) }

    /// Forgets a saved picture, and every icon and rule that used it.
    func removePicture(_ name: String) {
        var changed = settings
        changed.pictures.removeAll { $0 == name }
        changed.imageIcons = changed.imageIcons.filter { $0.value != name }
        changed.iconRules.removeAll { $0.icon.image == name }
        settings = changed
        Task.detached(priority: .utility) { IconPictures.remove(name) }
    }

    // MARK: Outbox

    /// Messages said to a session while it was working.
    private var saidWhileWorking = Set<String>()

    func say(_ text: String, to session: Session, images: [String] = [], files: [OutboxFile] = []) {
        let message = OutboxMessage(
            id: OutboxMessage.newID(), to: session.address, text: Sayable.normal(text), createdAt: .now,
            ifStatusChangedAt: nil, images: images.isEmpty ? nil : images, files: files.isEmpty ? nil : files)
        // Said while it was working, it will wait in the session's queue. Said while it was idle, it starts the
        // session's turn, and the session turning to working then says nothing about this message.
        if session.status == .working { saidWhileWorking.insert(message.id) }
        // On screen at once, where it will stay.
        let after = conversation(session).timeline.items.last?.id
        sent.append(
            SentMessage(
                id: message.id, to: message.to, text: message.text, after: after, at: message.createdAt, images: message.images,
                files: message.files))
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
            var backoff = SayBackoff()
            while !Task.isCancelled {
                let again = await sender.drain()
                let now = await sender.outbox
                // Stopped because another fleet is shown now: its outbox is the one on screen.
                guard !Task.isCancelled else { return }
                outbox = now
                if !again { break }
                try? await Task.sleep(for: .seconds(backoff.next()))
            }
            guard !Task.isCancelled else { return }
            sending = nil
            // Something queued while the last pass was finishing.
            if await !sender.outbox.ready.isEmpty, !Task.isCancelled { send() }
        }
    }
}

// MARK: Conversations

/// What the phone holds of one session's conversation. It outlives the screen that shows it, so going back to a
/// session shows what was there at once, and it's kept on disk, so the same is true after the app restarts.
@Observable
final class Conversation {
    /// When the control plane last answered for it, and how long that answer took.
    var heardAt: Date?
    var took: Duration?
    let id: String
    var timeline = FleetlayerCore.Timeline()
    /// Whether anything has been heard about it yet, from the disk or the fleet.
    var loaded = false
    var problem: String?
    var loadingOlder = false
    /// The runs of tool calls the person opened.
    var open: Set<String> = []

    init(id: String) { self.id = id }
}

/// One thing in a conversation's list.
/// Where a search's hit is: a session (by its ID in the fleet), the subagent it's in, and the line's offset.
struct Reach: Equatable {
    var session: String
    var agent: String?
    var offset: UInt64
}

struct ChatEntry: Identifiable, Equatable {
    enum Kind: Equatable {
        case row(TimelineRow)
        /// A message sent from here that the session's timeline doesn't show yet, with where it is in the outbox
        /// (nil: sent).
        case mine(SentMessage, OutboxMessage.State?)
        /// A message waiting in the working session until the agent takes it in; `last` carries Send now.
        case queued(String, last: Bool, images: [String] = [], files: [OutboxFile] = [])
        case prompt(BlockedPrompt)
        case working
        case older
    }
    let id: String
    let kind: Kind
}

extension AppModel {
    private func key(_ session: Session, _ agent: String?) -> String { agent.map { "\(session.id)#\($0)" } ?? session.id }

    private func file(_ session: Session, _ agent: String? = nil) -> String {
        let id = key(session, agent)
        // A file name from the session's ID: its letters and digits, and a checksum of the whole of it.
        var sum: UInt64 = 0xcbf2_9ce4_8422_2325
        for byte in id.utf8 { sum = (sum ^ UInt64(byte)) &* 0x100_0000_01b3 }
        let safe = String(id.unicodeScalars.filter { CharacterSet.alphanumerics.contains($0) }.prefix(40))
        return "t-\(safe)-\(String(sum, radix: 16))"
    }

    func conversation(_ session: Session, agent: String? = nil) -> Conversation {
        let id = key(session, agent)
        if let held = conversations[id] { return held }
        let conversation = Conversation(id: id)
        if let saved = Perf.time("load saved", { Files.load(FleetlayerCore.Timeline.self, file(session, agent)) }) {
            conversation.timeline = saved
            conversation.loaded = true
        }
        conversations[id] = conversation
        return conversation
    }

    /// Ask for what's new in a session's conversation (or its newest page, the first time) and keep it.
    func refresh(_ session: Session, agent: String? = nil) async throws(APIError) {
        let conversation = conversation(session, agent: agent)
        for _ in 0..<2 {
            let request: FleetlayerCore.Timeline.Request = conversation.timeline.next.map { .after($0) } ?? .newest
            let began = ContinuousClock.now
            let page = try await timeline(session, request, agent: agent)
            var timeline = conversation.timeline
            let change = Perf.time("timeline apply") { timeline.apply(page, for: request) }
            if Perf.time("timeline compare", { timeline != conversation.timeline }) { conversation.timeline = timeline }
            conversation.loaded = true
            conversation.problem = nil
            conversation.heardAt = .now
            conversation.took = ContinuousClock.now - began
            // The transcript was replaced: what was held is gone, so ask for its newest page.
            if change == .reset, request != .newest { continue }
            if change != .unchanged, change != .stale { keep(session, agent, conversation) }
            return
        }
    }

    /// Older history, a page at a time, as the reader nears the top.
    func older(_ session: Session, agent: String? = nil) async {
        let conversation = conversation(session, agent: agent)
        guard !conversation.loadingOlder, conversation.timeline.hasOlder, let oldest = conversation.timeline.oldest else { return }
        conversation.loadingOlder = true
        defer { conversation.loadingOlder = false }
        guard let page = try? await timeline(session, .before(oldest), agent: agent) else { return }
        var timeline = conversation.timeline
        Perf.time("older apply") { _ = timeline.apply(page, for: .before(oldest)) }
        conversation.timeline = timeline
    }

    private func keep(_ session: Session, _ agent: String?, _ conversation: Conversation) {
        let (name, newest, scope) = (file(session, agent), conversation.timeline.newest(250), Files.scope)
        Task.detached(priority: .utility) { Files.save(newest, name, scope: scope) }
    }

    /// The newest page of the sessions most likely to be opened, fetched before they are: the ones waiting on the
    /// person, then the most recently changed.
    func prefetch() {
        guard prefetching == nil else { return }
        let wanted = fleet.sessions.filter(\.running)
            .sorted { ($0.status == .blocked ? 1 : 0, $0.changedAt ?? .distantPast) > ($1.status == .blocked ? 1 : 0, $1.changedAt ?? .distantPast) }
            .prefix(12)
            .filter { !conversation($0).loaded }
        guard !wanted.isEmpty else { return }
        prefetching = Task {
            for session in wanted where !Task.isCancelled {
                try? await refresh(session)
            }
            prefetching = nil
        }
    }

    func image(_ session: Session, _ image: ShownImage, in item: ItemID, agent: String? = nil) async -> Data? {
        guard let client else { return nil }
        // Too many at once, or no connection for a moment: wait and try again before giving up.
        for wait in [0, 5, 20, 60] {
            if wait > 0 { try? await Task.sleep(for: .seconds(wait)) }
            if Task.isCancelled { return nil }
            do {
                return try await client.image(session.address, image, in: item, agentId: agent).data
            } catch APIError.tooManyRequests, APIError.unreachable {
                continue
            } catch {
                return nil
            }
        }
        return nil
    }

    func record(_ session: Session, of item: ItemID, agent: String? = nil) async -> String? {
        guard let client, let data = try? await client.record(session.address, of: item, agentId: agent) else { return nil }
        if let object = try? JSONSerialization.jsonObject(with: data),
            let pretty = try? JSONSerialization.data(withJSONObject: object, options: [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes])
        {
            return String(decoding: pretty, as: UTF8.self)
        }
        return String(decoding: data, as: UTF8.self)
    }

    /// Everything a session's conversation shows, top to bottom.
    /// What the last call of `entries` was made from, and what it made: a screen drawn again with nothing changed
    /// (a keystroke, another session's status) costs a comparison.
    fileprivate struct EntriesFor: Equatable {
        var session: Session
        var agent: String?
        var items: [TimelineItem]
        var hasOlder: Bool
        var open: Set<String>
        var all: Bool
        var mine: [SentMessage]
        var pending: [OutboxMessage]
    }
    func entries(_ session: Session, agent: String? = nil) -> [ChatEntry] {
        let conversation = conversation(session, agent: agent)
        let made = EntriesFor(
            session: session, agent: agent, items: conversation.timeline.items, hasOlder: conversation.timeline.hasOlder,
            open: conversation.open, all: settings.expandTools, mine: sent.filter { $0.to == session.address },
            pending: outbox.pending(for: session.address))
        if let (from, entries) = lastEntries, from == made { return entries }
        let entries = Perf.time("entries made") { makeEntries(session, agent: agent) }
        lastEntries = (made, entries)
        return entries
    }

    private func makeEntries(_ session: Session, agent: String?) -> [ChatEntry] {
        let conversation = conversation(session, agent: agent)
        let items = conversation.timeline.items
        if agent != nil {
            // A subagent's conversation is only read: nothing is said in it from here.
            var out: [ChatEntry] = []
            if conversation.timeline.hasOlder, !items.isEmpty { out.append(ChatEntry(id: "older", kind: .older)) }
            return out + conversationRows(items, open: conversation.open, all: settings.expandTools).map { ChatEntry(id: $0.id, kind: .row($0)) }
        }
        let mine = sent.filter { $0.to == session.address }
        let pairs = Perf.time("pair") { pair(mine, with: items) }
        var out: [ChatEntry] = []
        if conversation.timeline.hasOlder, !items.isEmpty { out.append(ChatEntry(id: "older", kind: .older)) }
        for row in conversationRows(items, open: conversation.open, all: settings.expandTools) {
            // The session's copy of a message sent from here keeps that message's place in the list.
            if case .item(let item, _) = row, let id = pairs[item.id] {
                out.append(ChatEntry(id: "sent-\(id)", kind: .row(row)))
            } else {
                out.append(ChatEntry(id: row.id, kind: .row(row)))
            }
        }
        let shown = Set(pairs.values)
        let waiting = Dictionary(outbox.pending(for: session.address).map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        // What's queued in the session, in its order; one sent from here keeps its own row.
        var lines = session.queued ?? []
        var ahead: [ChatEntry] = []
        var queuedMine = Set<String>()
        // One the timeline already shows has been taken in (Send now), though the fleet may list it as queued a moment
        // longer: it stays in its place in the conversation, never drawn twice.
        lines.removeAll { line in line.messageId.map { id in shown.contains(id) } ?? false }
        for (n, line) in lines.enumerated() {
            let text = spoken(line.text)
            // By its ID when the fleet gives one, else by its words.
            let own = mine.first { $0.id == line.messageId && !queuedMine.contains($0.id) }
                ?? mine.first { !shown.contains($0.id) && !queuedMine.contains($0.id) && waiting[$0.id] == nil && $0.text == text }
            if let own { queuedMine.insert(own.id) }
            ahead.append(ChatEntry(id: own.map { "sent-\($0.id)" } ?? "queued-\(n)-\(line.at ?? "")", kind: .queued(text, last: n == lines.count - 1, images: own?.images ?? [], files: own?.files ?? [])))
        }
        lines = []
        var early: [ChatEntry] = []
        for message in mine where !shown.contains(message.id) && !queuedMine.contains(message.id) {
            // Sent and not in the timeline yet; one that never turns up there stops being shown after a while.
            guard waiting[message.id] != nil || message.at.timeIntervalSinceNow > -600 else { continue }
            // Said to a working session: it will wait in the session's queue, so it's drawn as waiting from the
            // start, not as delivered and then as waiting once the fleet says so.
            let state = waiting[message.id]?.state
            let onItsWay = state == nil || state == .sending || state == .queued
            if session.status == .working, session.queuesWhileWorking, saidWhileWorking.contains(message.id), onItsWay, outbox.stoppedAhead(of: message.id) == 0,
                message.at.timeIntervalSinceNow > -8
            {
                early.append(ChatEntry(
                    id: "sent-\(message.id)", kind: .queued(message.text, last: false, images: message.images ?? [], files: message.files ?? [])))
                continue
            }
            out.append(ChatEntry(id: "sent-\(message.id)", kind: .mine(message, waiting[message.id]?.state)))
        }
        let known = Set(mine.map(\.id))
        for message in outbox.pending(for: session.address) where !known.contains(message.id) {
            let stand = SentMessage(
                id: message.id, to: message.to, text: message.text, after: nil, at: message.createdAt, images: message.images,
                files: message.files)
            out.append(ChatEntry(id: "sent-\(message.id)", kind: .mine(stand, message.state)))
        }
        if let prompt = session.prompt { out.append(ChatEntry(id: "prompt-\(prompt.id)", kind: .prompt(prompt))) }
        if session.status == .working { out.append(ChatEntry(id: "working", kind: .working)) }
        // Send now sits under the last waiting message only, and is there as soon as the message is.
        if !early.isEmpty {
            ahead = ahead.map { entry in
                if case .queued(let text, _, let images, let files) = entry.kind {
                    return ChatEntry(id: entry.id, kind: .queued(text, last: false, images: images, files: files))
                }
                return entry
            }
            if case .queued(let text, _, let images, let files) = early[early.count - 1].kind {
                early[early.count - 1] = ChatEntry(id: early[early.count - 1].id, kind: .queued(text, last: true, images: images, files: files))
            }
        }
        return out + ahead + early
    }

    /// Forget sent messages the timelines have had for a while, and ones that were discarded.
    func tidySent() {
        let pending = Set(outbox.messages.map(\.id))
        // One with pictures is kept as long as its session keeps them (30 days): the phone's copy is the only one
        // the conversation can show.
        let kept = sent.filter {
            pending.contains($0.id) || $0.at.timeIntervalSinceNow > ($0.images?.isEmpty == false ? -30 * 86400 : -3600)
        }
        if kept != sent { sent = kept }
        // Pictures no message holds any more go from the phone, and files once their message is delivered.
        let held = Set(kept.flatMap { $0.images ?? [] }).union(outbox.messages.flatMap { $0.images ?? [] })
            .union(outbox.messages.flatMap { $0.files?.map(\.stored) ?? [] })
        Task.detached(priority: .utility) { Outgoing.tidy(keeping: held) }
    }

    /// Deletes a message that hasn't been delivered. One whose text may sit in the session's input line has it
    /// taken back out first, so the next message can go.
    func discard(_ id: String) {
        guard let message = outbox.messages.first(where: { $0.id == id }), outbox.mustWithdraw(id), let client else {
            forget(id)
            return
        }
        Task {
            switch try? await client.withdraw(message.to, messageId: id) {
            // Delivered after all: it's in the conversation, not here.
            case .clear, .delivered, .unqueued: forget(id)
            case .tookOut(let with):
                forget(id)
                sayAgain(with, to: message.to)
            case .notYet(let why): change { $0.note(id, why ?? "It's being sent right now. Try again in a moment.") }
            case nil: change { $0.note(id, "Couldn't reach the fleet to take it back. Try again.") }
            }
        }
    }

    /// Takes back a message that waits (in the outbox, or in a working session's queue) and hands its text to the
    /// message box to be changed. Says why when it can't be taken back.
    func edit(_ id: String, in session: Session, shown: String) async -> String? {
        let pending = outbox.messages.first { $0.id == id }
        if let pending, !outbox.mustWithdraw(id) {
            forget(id)
            edits[session.address] = pending.text
            return nil
        }
        guard let client else { return "Not connected." }
        switch try? await client.withdraw(session.address, messageId: id) {
        case .unqueued(let text, let others):
            forget(id)
            edits[session.address] = text.isEmpty ? shown : text
            // The queue came out whole, and these weren't put back in it: they go again, as they were.
            for other in others { say(other, to: session) }
            return nil
        case .clear where pending != nil:
            forget(id)
            edits[session.address] = pending?.text ?? shown
            return nil
        case .tookOut(let with):
            forget(id)
            edits[session.address] = pending?.text ?? shown
            sayAgain(with, to: session.address)
            return nil
        // A fleet from before queued messages could be taken back: it's with the session, and stays there.
        case .clear, .delivered: return "The session already has it."
        case .notYet(let why): return why ?? "It can't be taken back right now."
        case nil: return "Couldn't reach the fleet."
        }
    }

    /// Messages that came out of a session's input line with another one are said again, as they were.
    private func sayAgain(_ ids: [String], to address: String) {
        guard let session = fleet.sessions.first(where: { $0.address == address }) else { return }
        for id in ids {
            guard let text = sent.first(where: { $0.id == id })?.text ?? outbox.messages.first(where: { $0.id == id })?.text else { continue }
            forget(id)
            say(text, to: session)
        }
    }

    private func forget(_ id: String) {
        sent.removeAll { $0.id == id }
        change { $0.discard(id) }
    }

    /// Sends a message ahead of the stopped ones it waits behind. Their text is taken back out of the session's
    /// input line first, where any was left: until then nothing else can be typed there.
    func skipAhead(_ id: String) {
        guard let me = outbox.messages.first(where: { $0.id == id }), let client else { return }
        let ahead = outbox.messages.prefix { $0.id != id }.filter { $0.to == me.to && outbox.mustWithdraw($0.id) }
        Task {
            for stopped in ahead {
                switch try? await client.withdraw(stopped.to, messageId: stopped.id) {
                case .clear: break
                case .delivered, .unqueued: forget(stopped.id)
                case .tookOut(let with):
                    forget(stopped.id)
                    sayAgain(with.filter { $0 != id }, to: stopped.to)
                case .notYet(let why):
                    change { $0.note(id, why ?? "The message ahead is still being sent. Try again in a moment.") }
                    return
                case nil:
                    change { $0.note(id, "Couldn't reach the fleet. Try again.") }
                    return
                }
            }
            change { $0.skipAhead(id) }
        }
    }
}
