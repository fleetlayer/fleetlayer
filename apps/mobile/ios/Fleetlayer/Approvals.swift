import ApproverKeys
import ApproverUI
import AuthenticationServices
import FleetlayerCore
import SwiftUI

/// This phone's approver key for one fleet, as the app remembers it. The keys themselves stay in the Secure Enclave.
struct Enrolment: Codable, Equatable {
    /// The key's ID at the control plane (`apk_…`).
    var key: String
    /// The request the person answers with their passkey to make the key count.
    var request: String
    /// Whether the control plane takes this key's signatures yet.
    var active: Bool
    var signFingerprint: String
    var readFingerprint: String
    /// When the keys were handed over: unconfirmed, they lapse 15 minutes later.
    var at: Date?
    /// The fleet the key approves for, saved when it enrolled (sc-8761): every decision is bound to it, and a request
    /// in another fleet is refused. Nil for a key enrolled before that, until the app saves it once.
    var fleet: ApproverFleet?
}

/// What agents are waiting on a person for, in the fleet being shown, and this phone's part in answering.
@Observable final class Approvals {
    private(set) var enrolment: Enrolment?
    private(set) var pending: [ListedApproval] = []
    /// The person's approving devices, read while Settings shows them.
    private(set) var devices: [ApproverKey] = []
    /// Why the phone has to be set up again, when the control plane stopped taking its key.
    private(set) var ended: String?
    /// True while the Approvals tab is on screen: the list is read every few seconds then, and rarely otherwise.
    var watching = false {
        didSet { if watching, !oldValue { Task { await refresh() } } }
    }

    private let client: Client<Network>
    private let keys: ApproverKeys
    private let scope: String
    private let fleet: URL
    private let handle: String
    private var following: Task<Void, Never>?

    init(_ account: Account, client: Client<Network>) {
        self.client = client
        keys = Approvals.keys(of: account)
        scope = account.scope
        fleet = account.address
        handle = account.handle
        #if DEBUG
            // The made-up fleet starts from nothing each time.
            if Demo.on {
                keys.remove()
                Files.remove("approver", scope: scope)
            }
        #endif
        enrolment = Files.load(Enrolment.self, "approver", scope: scope)
        if enrolment != nil { follow() }
    }

    /// Each fleet has keys of its own, so leaving one fleet takes nothing from another.
    static func keys(of account: Account) -> ApproverKeys {
        ApproverKeys(tag: "ai.fleetlayer.approver" + (account.id.isEmpty ? "" : ".\(account.id)"))
    }

    /// Everything the phone kept for a fleet that's being disconnected.
    static func forget(_ account: Account) {
        keys(of: account).remove()
        Files.remove("approver", scope: account.scope)
    }

    var approver: Approver<Network>? {
        enrolment.map { Approver(client, keys: keys, keyID: $0.key, fleet: $0.fleet) }
    }

    func stop() {
        following?.cancel()
    }

    private func follow() {
        following?.cancel()
        following = Task { [weak self] in
            while !Task.isCancelled {
                await self?.refresh()
                try? await Task.sleep(for: .seconds(self?.watching == true ? 4 : 30))
            }
        }
    }

    /// Reads the waiting requests. The first read the control plane takes says the key counts now.
    func refresh() async {
        guard let approver, var enrolled = enrolment else { return }
        do {
            let found = try await approver.pending()
            guard !Task.isCancelled else { return }
            if found != pending { pending = found }
            if !enrolled.active || enrolled.fleet == nil {
                enrolled.active = true
                // A key enrolled before decisions named their fleet: save it once, from this fleet's control plane;
                // from then on it's this record's, not the request's.
                if enrolled.fleet == nil { enrolled.fleet = try? await client.approverFleet() }
                enrolment = enrolled
                Files.save(enrolled, "approver", scope: scope)
            }
        } catch APIError.refused(let why) {
            // Not taken yet (the sign-in page is still to do), or not any more: a key that lapsed (15 minutes
            // unconfirmed) or was removed (the fingerprints didn't match, or it was taken away) is dropped.
            let late = !enrolled.active && Date().timeIntervalSince(enrolled.at ?? .distantPast) > 15 * 60
            guard !Task.isCancelled, enrolment == enrolled else { return }
            if why.contains("is removed") {
                drop("This phone's key was removed. Set up again.")
            } else if why.contains("is lapsed") || late {
                drop("That took too long. Set up again.")
            }
        } catch {
            // No connection: what's shown stays.
        }
    }

    /// Reads the person's approving devices: this phone's and the others'.
    func readDevices() async {
        guard let all = try? await client.approverKeys() else { return }
        let mine = all.filter { $0.handle == handle }
        if mine != devices { devices = mine }
    }

    /// This phone's key as the control plane lists it.
    var listed: ApproverKey? { devices.first { $0.id == enrolment?.key } }
    /// Whether another device of the person's already approves: a new one then needs its yes too.
    var hasAnother: Bool { devices.contains { $0.isActive && $0.id != enrolment?.key } }

    /// Takes another of the person's devices off their account.
    func remove(_ device: ApproverKey) async {
        guard device.id != enrolment?.key else { return await remove() }
        try? await client.removeApproverKey(device.id)
        await readDevices()
    }

    private func drop(_ why: String?) {
        following?.cancel()
        keys.remove()
        Files.remove("approver", scope: scope)
        enrolment = nil
        pending = []
        ended = why
    }

    /// Makes this phone's keys and hands their public halves to the control plane.
    func enrol() async throws {
        // New keys every time: a lapsed or refused pair is never offered again.
        keys.remove()
        ended = nil
        let made = try keys.make()
        let answer = try await client.enrolApprover(name: UIDevice.current.name, signKey: made.sign, readKey: made.read)
        let enrolled = Enrolment(
            key: answer.id, request: answer.request, active: false,
            signFingerprint: ApproverBytes.fingerprint(of: made.sign, sha256: sha256),
            readFingerprint: ApproverBytes.fingerprint(of: made.read, sha256: sha256), at: Date(), fleet: answer.fleet)
        enrolment = enrolled
        Files.save(enrolled, "approver", scope: scope)
        follow()
    }

    /// The sign-in service's page where the person's passkey makes the key count. It names the fleet (`tenant`) as
    /// well as the request: the page shows nothing without both.
    func passkeyPage() async -> URL? {
        guard let enrolment, Approval.isID(enrolment.request), let service = await SignIn.service(of: fleet.absoluteString),
            let base = SignIn.url(service), var page = URLComponents(url: base.appending(path: "stepup"), resolvingAgainstBaseURL: false)
        else { return nil }
        var paired = enrolment.fleet
        if paired == nil { paired = try? await client.approverFleet() }
        guard let tenant = paired?.id else { return nil }
        page.queryItems = [
            URLQueryItem(name: "tenant", value: tenant), URLQueryItem(name: "approval", value: enrolment.request),
            URLQueryItem(name: "return", value: "ai.fleetlayer.mobile:/stepup"),
        ]
        return page.url
    }

    /// Takes this phone's key off the person's account and off the phone.
    func remove() async {
        guard let enrolment else { return }
        following?.cancel()
        try? await client.removeApproverKey(enrolment.key)
        drop(nil)
    }
}

struct ApprovalsView: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        NavigationStack {
            let approvals = model.approvals
            List(approvals?.pending ?? []) { row in
                NavigationLink(value: row.id) {
                    VStack(alignment: .leading, spacing: Measure.lineGap(false)) {
                        Text(row.line).font(Measure.name(false)).lineLimit(3)
                        HStack(spacing: 6) {
                            Text(row.askedBy ?? row.from)
                            if row.strong == true {
                                Image(systemName: "lock.fill").imageScale(.small).accessibilityLabel("Needs you in person")
                            }
                        }
                        .font(Measure.detail(false)).foregroundStyle(.secondary)
                        if let at = row.createdAt {
                            AskedAt(at).font(Measure.detail(false)).foregroundStyle(.secondary)
                        }
                    }
                    .padding(.vertical, Measure.rowPadding(false))
                }
            }
            .overlay {
                if approvals?.pending.isEmpty != false {
                    if approvals?.enrolment?.active == false {
                        ContentUnavailableView("Waiting to be confirmed", systemImage: "person.badge.key")
                    } else {
                        ContentUnavailableView("Nothing waiting", systemImage: "checkmark.seal")
                    }
                }
            }
            .refreshable { await approvals?.refresh() }
            .topTitle("Approvals")
            .navigationDestination(for: String.self) { ApprovalView(id: $0) }
        }
        .onAppear { model.approvals?.watching = true }
        .onDisappear { model.approvals?.watching = false }
    }
}

/// One request: fetched by its ID, drawn from what came back, and decided by signing that same value.
struct ApprovalView: View {
    let id: String
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    /// The request as the control plane holds it: all that's drawn, and all a decision signs.
    @State private var shown: ApprovalAnswer?
    @State private var problem: String?
    @State private var busy = false

    var body: some View {
        ScrollView {
            if let shown {
                if let fleet = model.approvals?.enrolment?.fleet {
                    Label(fleet.name, systemImage: "building.2").font(.footnote).foregroundStyle(.secondary)
                        .padding(.horizontal, Measure.side).frame(maxWidth: .infinity, alignment: .leading)
                }
                ApprovalContent(shown).padding(Measure.side).frame(maxWidth: .infinity, alignment: .leading)
            } else if problem == nil {
                ProgressView().padding(.top, 60)
            }
        }
        .safeAreaInset(edge: .bottom) {
            VStack(spacing: 10) {
                if let problem { Text(problem).font(.footnote).foregroundStyle(.red).multilineTextAlignment(.center) }
                if let shown, !shown.decides {
                    // One they see but someone else decides: their agent's that goes to an admin, someone else's
                    // browser takeover.
                    Text("Someone else decides this request.")
                        .font(.footnote).foregroundStyle(.secondary).multilineTextAlignment(.center)
                } else {
                    HStack(spacing: 12) {
                        Button("Refuse", role: .cancel) { Task { await decide(false) } }
                            .buttonStyle(.bordered)
                        Button {
                            Task { await decide(true) }
                        } label: {
                            Label("Approve", systemImage: "faceid").frame(maxWidth: .infinity)
                        }
                        .buttonStyle(.borderedProminent)
                    }
                    .controlSize(.large)
                    .disabled(shown == nil || busy)
                }
            }
            .padding(.horizontal, Measure.side)
            .padding(.vertical, 10)
            .background(.bar)
        }
        .navigationBarTitleDisplayMode(.inline)
        .task { await follow() }
    }

    /// Reads the request now and every two seconds: when another device answers it, this screen closes.
    private func follow() async {
        while !Task.isCancelled {
            await read()
            try? await Task.sleep(for: .seconds(2))
        }
    }

    private func read() async {
        guard let approver = model.approvals?.approver else { return dismiss() }
        do {
            let answer = try await approver.fetch(id)
            guard !Task.isCancelled else { return }
            guard answer.request.id == id, answer.request.isPending else { return gone() }
            if answer != shown { shown = answer }
            if !busy { problem = nil }
        } catch APIError.notFound {
            gone()
        } catch {
            if shown == nil { problem = "Can't reach the fleet." }
        }
    }

    private func gone() {
        Task { await model.approvals?.refresh() }
        dismiss()
    }

    private func decide(_ approve: Bool) async {
        guard let shown, !busy, let approver = model.approvals?.approver else { return }
        busy = true
        defer { busy = false }
        do {
            _ = try await approver.decide(shown, approve: approve, reason: shown.reason())
            if shown.request.enrols != nil { Task { await model.approvals?.readDevices() } }
            gone()
        } catch ApproverKeyError.cancelled {
            return
        } catch let other as OtherFleet {
            problem = other.description
        } catch let none as NoFleet {
            problem = none.description
        } catch ApproverKeyError.missing {
            problem = "This phone's key is gone. Set it up again in Settings."
        } catch APIError.refused(let why) {
            problem = why
        } catch {
            problem = "That didn't go through. Try again."
        }
    }
}

/// Settings: letting this phone answer what agents wait on.
struct ApproverSettings: View {
    @Environment(AppModel.self) private var model
    @Environment(\.webAuthenticationSession) private var web
    @State private var busy = false
    @State private var problem: String?
    /// True once the sign-in page has been shown for this key: what's left then may be another device's yes.
    @State private var confirmed = false
    @State private var removing: ApproverKey?

    var body: some View {
        Form {
            if let enrolment = model.approvals?.enrolment {
                // What to do comes first, above the fingerprints it talks about.
                Section {
                    Group {
                        LabeledContent("Approves", value: enrolment.signFingerprint)
                        LabeledContent("Reads", value: enrolment.readFingerprint)
                    }
                    .monospaced()
                } header: {
                    Group {
                        if !enrolment.active {
                            if confirmed, model.approvals?.hasAnother == true {
                                Text("Now approve it on a device that already approves.")
                            } else {
                                Text("Check the sign-in page shows these two fingerprints, then tap They match and confirm with your passkey.")
                            }
                        } else if let from = model.approvals?.listed?.approvesFrom(now: DisplayClock.now) {
                            Text("Approves from \(from.formatted(date: .omitted, time: .shortened)). It can refuse now.")
                        }
                    }
                    .textCase(nil)
                }
                if !enrolment.active {
                    Section {
                        Button("Open the sign-in page") { Task { await confirm() } }
                    }
                }
                Section {
                    Button("Remove from this phone", role: .destructive) { Task { await model.approvals?.remove() } }
                }
                let others = (model.approvals?.devices ?? []).filter { $0.id != enrolment.key }
                if !others.isEmpty {
                    Section("Your other devices") {
                        ForEach(others) { device in
                            VStack(alignment: .leading, spacing: 2) {
                                Text(device.name)
                                Text(note(device)).font(.footnote).foregroundStyle(.secondary)
                            }
                            .swipeActions {
                                Button("Remove", role: .destructive) { removing = device }
                            }
                        }
                    }
                }
            } else {
                Section {
                    Button("Set up") { Task { await enrol() } }
                } footer: {
                    Text("When an agent needs your say-so, approve it here with Face ID.")
                }
            }
            if let problem = problem ?? model.approvals?.ended { Section { Text(problem).foregroundStyle(.red) } }
        }
        .disabled(busy)
        .navigationTitle("Approve from this phone")
        .navigationBarTitleDisplayMode(.inline)
        .confirmationDialog(
            "Remove \(removing?.name ?? "")?", isPresented: Binding(get: { removing != nil }, set: { if !$0 { removing = nil } }),
            titleVisibility: .visible
        ) {
            Button("Remove", role: .destructive) {
                if let device = removing { Task { await model.approvals?.remove(device) } }
            }
        } message: {
            Text("It stops approving for good.")
        }
        .task {
            // Kept fresh while the screen shows: a new device's wait, and the other devices, change from elsewhere.
            while !Task.isCancelled {
                await model.approvals?.readDevices()
                try? await Task.sleep(for: .seconds(5))
            }
        }
    }

    /// One line about another device: whether it approves yet, and when it last did.
    private func note(_ device: ApproverKey) -> String {
        if !device.isActive { return "Waiting to be confirmed" }
        if let from = device.approvesFrom(now: DisplayClock.now) { return "Approves from \(from.formatted(date: .omitted, time: .shortened))" }
        guard let used = device.lastUsedAt else { return "Not used yet" }
        return "Used \(inWords(Date(timeIntervalSince1970: Double(used) / 1000)))"
    }

    private func enrol() async {
        busy = true
        defer { busy = false }
        do {
            try await model.approvals?.enrol()
            problem = nil
            await model.approvals?.refresh()
            if model.approvals?.enrolment?.active == false { await confirm() }
        } catch APIError.notFound {
            problem = "This fleet doesn't take approvals from devices yet."
        } catch {
            problem = "That didn't go through. Try again."
        }
    }

    private func confirm() async {
        guard let page = await model.approvals?.passkeyPage() else {
            problem = "This fleet's sign-in page couldn't be found."
            return
        }
        // Closed by the person or by the page: either way the next read says whether the key counts.
        _ = try? await web.authenticate(using: page, callbackURLScheme: "ai.fleetlayer.mobile")
        confirmed = true
        await model.approvals?.refresh()
        await model.approvals?.readDevices()
    }
}
