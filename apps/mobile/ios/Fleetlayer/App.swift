import UIKit
import AuthenticationServices
import FleetlayerCore
import SwiftUI

@main
struct FleetlayerApp: App {
    @State private var model: AppModel
    /// Where the person was, so the app opens there again.
    @AppStorage(Place.tab) private var tab = 1

    init() {
        #if DEBUG
            // `-fresh`: as just installed, for the UI test of the sign-in screen.
            if Demo.on || ProcessInfo.processInfo.arguments.contains("-fresh") { Demo.reset() }
            if Demo.frozen { DisplayClock.fixed = Demo.launched }
        #endif
        CrashReports.start()
        #if DEBUG
            CrashReports.crashIfAsked()
        #endif
        _model = State(initialValue: AppModel())
        Place.launch()
        Perf.watch()
    }

    var body: some Scene {
        WindowGroup {
            Locked(enabled: model.connection != nil && !Demo.on) {
                if model.connection == nil {
                    ConnectView()
                } else {
                    // A saved place on a tab that isn't shown (Usage before a second account) opens Sessions.
                    TabView(selection: Binding(get: { tab == 0 || (tab == 4 && !model.usageShown) ? 1 : tab }, set: { tab = $0 })) {
                        SessionsView().tabItem { Label("Sessions", systemImage: "bubble.left.and.text.bubble.right") }.tag(1)
                        MachinesView().tabItem { Label("Machines", systemImage: "desktopcomputer") }.tag(2)
                        // Only once there's a second account to compare (sc-11020).
                        if model.usageShown {
                            NavigationStack { UsageView() }.tabItem { Label("Usage", systemImage: "gauge.with.needle") }.tag(4)
                        }
                        // Only once this phone answers for the fleet: nobody needs an empty tab.
                        if let approvals = model.approvals, approvals.enrolment != nil {
                            ApprovalsView().tabItem { Label("Approvals", systemImage: "checkmark.seal") }
                                .badge(approvals.pending.count).tag(5)
                        }
                        SettingsView().tabItem { Label("Settings", systemImage: "gearshape") }.tag(3)
                    }
                }
            }
            .environment(model)
            .onReceive(NotificationCenter.default.publisher(for: UIApplication.didEnterBackgroundNotification)) { _ in
                UserDefaults.standard.set(true, forKey: Place.closed)
            }
            .onReceive(NotificationCenter.default.publisher(for: UIApplication.willEnterForegroundNotification)) { _ in
                UserDefaults.standard.set(false, forKey: Place.closed)
            }
            .preferredColorScheme(model.settings.theme == .system ? nil : model.settings.theme == .dark ? .dark : .light)
            .transaction { if model.settings.still { $0.animation = nil } }
            .onChange(of: model.settings.still, initial: true) { _, still in UIView.setAnimationsEnabled(!still) }
        }
    }
}

/// Where the person was when the app last closed: the tab, and the session that was open.
enum Place {
    static let tab = "place.tab"
    static let sessions = "place.sessions"
    /// The fleet that was being shown, by its ID.
    static let fleet = "place.fleet"

    /// False while the app is on screen. `settled` turns true once a launch has run for ten seconds.
    static let closed = "place.closed"
    static let settled = "place.settled"

    /// Call once at launch, before anything is drawn. A launch that ended within seconds without closing by itself
    /// (a crash on opening the session, or iOS ending it for memory as it drew) doesn't open that session again.
    /// One that had been running for a while and was ended from outside (a new version installed over it, the
    /// phone restarting) does.
    static func launch() {
        let defaults = UserDefaults.standard
        if defaults.object(forKey: closed) != nil, !defaults.bool(forKey: closed), !defaults.bool(forKey: settled) {
            defaults.removeObject(forKey: sessions)
        }
        defaults.set(false, forKey: closed)
        defaults.set(false, forKey: settled)
        DispatchQueue.main.asyncAfter(deadline: .now() + 10) { defaults.set(true, forKey: settled) }
    }

    static func forget() {
        for key in [tab, sessions, settled, fleet] { UserDefaults.standard.removeObject(forKey: key) }
    }

    /// A stack's path kept as the one session it shows.
    static func path(_ open: Binding<String>) -> Binding<[String]> {
        Binding(get: { open.wrappedValue.isEmpty ? [] : [open.wrappedValue] }, set: { open.wrappedValue = $0.last ?? "" })
    }
}

/// First run: the fleet's address, then signing in at its sign-in service, or a device token from
/// `fleetlayer admin device add` for a fleet that doesn't sign devices in yet.
struct ConnectView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    /// Shown over the app to sign in to one more fleet, not as the app's first screen.
    var adding = false
    @Environment(\.webAuthenticationSession) private var web
    @State private var address = ""
    @State private var signIn = ""
    @State private var asksForService = false
    @FocusState private var onService: Bool
    @State private var token = ""
    @State private var showsToken = false
    @State private var problem: String?
    @State private var working = false

    var body: some View {
        NavigationStack {
            Form {
                if !adding {
                    // What the app is for, in the reader's words, then the two ways in.
                    Section {
                        VStack(alignment: .leading, spacing: 6) {
                            Text("Answer your agents from anywhere").font(.title.bold())
                            Text("Sign in to your fleet, or look around a demo fleet first.").foregroundStyle(.secondary)
                        }
                        .listRowInsets(EdgeInsets(top: 0, leading: 0, bottom: 16, trailing: 0))
                        .listRowBackground(Color.clear)
                    }
                }
                Section("Fleet") {
                    field("fleet.example.com", $address)
                }
                if asksForService {
                    Section {
                        field("signin.example.com", $signIn).focused($onService)
                    } header: {
                        Text("Sign-in service")
                    } footer: {
                        Text("Where you sign in to this fleet.")
                    }
                }
                Section {
                    Button {
                        act {
                            var service = signIn
                            if service.isEmpty {
                                guard let found = await SignIn.service(of: address) else {
                                    asksForService = true
                                    onService = true
                                    return nil
                                }
                                service = found
                            }
                            do throws(SignIn.Problem) {
                                guard let token = try await SignIn.run(at: service, with: web) else { return nil }
                                return await model.connect(address: address, token: token)
                            } catch {
                                return error.text
                            }
                        }
                    } label: {
                        Group {
                            if working { ProgressView() } else { Text("Sign in").fontWeight(.semibold) }
                        }
                        .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.large)
                    .disabled(working || address.isEmpty || (asksForService && signIn.isEmpty))
                    .listRowInsets(EdgeInsets())
                    .listRowBackground(Color.clear)
                } footer: {
                    if let problem { Text(problem).foregroundStyle(.red).padding(.top, 6) }
                }
                if !model.accounts.contains(where: { $0.address == Demo.address }) {
                    Section {
                        Button("Look around a demo fleet") {
                            act { await model.connect(address: Demo.address.absoluteString, token: "demo") }
                        }
                        .frame(maxWidth: .infinity)
                        .disabled(working)
                    } footer: {
                        Text("Made-up sessions that stay on this phone.")
                    }
                }
                if showsToken {
                    Section("Device token") {
                        SecureField("fld_…", text: $token)
                        Button("Connect") {
                            act { await model.connect(address: address, token: token) }
                        }
                        .buttonStyle(.bordered)
                        .disabled(working || address.isEmpty || token.isEmpty)
                    }
                } else {
                    // For a fleet that doesn't sign devices in yet: a quiet link, under everything else.
                    Section {
                        Button("Use a device token") { showsToken = true }
                            .font(.footnote)
                            .frame(maxWidth: .infinity)
                            .listRowBackground(Color.clear)
                    }
                }
            }
            .navigationTitle(adding ? "Add a fleet" : "")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                if adding {
                    ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                }
            }
        }
    }

    private func field(_ prompt: String, _ text: Binding<String>) -> some View {
        TextField(prompt, text: text)
            .textContentType(.URL)
            .keyboardType(.URL)
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
    }

    private func act(_ work: @escaping () async -> String?) {
        working = true
        Task {
            problem = await work()
            working = false
        }
    }
}

extension Color {
    init(_ hex: HexColour) {
        let c = hex.rgb
        self.init(red: c.red, green: c.green, blue: c.blue)
    }
}

/// A session's status mark: a square for "needs you", a slow pulse or a dot for working, a ring for read, a dot
/// otherwise.
struct MarkView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.colorScheme) private var scheme
    let mark: StatusMark
    var size: CGFloat = 10

    var body: some View {
        let colour = Color(model.settings.colour(of: mark, dark: scheme == .dark))
        switch mark {
        case .needsYou, .stopped:
            RoundedRectangle(cornerRadius: 3).fill(colour).frame(width: size, height: size)
        case .working:
            switch model.settings.working {
            case .dot: Circle().fill(colour).frame(width: size, height: size)
            case .pulse: Pulse(colour: colour).frame(width: size, height: size)
            }
        case .read:
            // Nothing new here: a ring, so the filled dots are the ones that draw the eye.
            Circle().strokeBorder(colour, lineWidth: 1.5).frame(width: size, height: size)
        default:
            Circle().fill(colour).frame(width: size, height: size)
        }
    }
}

private struct Pulse: View {
    @Environment(AppModel.self) private var model
    let colour: Color
    @State private var out = false

    var body: some View {
        // The pictures of the app (`-frozen`) catch every dot at the same point.
        if model.settings.still || Demo.frozen { Circle().fill(colour) } else { breathing }
    }

    private var breathing: some View {
        Circle().fill(colour)
            // Subtle: the dot breathes, nothing spins or flashes.
            .opacity(out ? 0.72 : 1)
            .animation(.easeInOut(duration: 1.1).repeatForever(autoreverses: true), value: out)
            .onAppear { out = true }
    }
}
