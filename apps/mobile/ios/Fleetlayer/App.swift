import AuthenticationServices
import FleetlayerCore
import SwiftUI

@main
struct FleetlayerApp: App {
    @State private var model = AppModel()

    var body: some Scene {
        WindowGroup {
            Locked {
                if model.connection == nil {
                    ConnectView()
                } else {
                    SessionsView()
                }
            }
            .environment(model)
        }
    }
}

/// First run: the fleet's address, then signing in at its sign-in service, or a device token from
/// `fleetlayer-control device add` for a fleet that doesn't sign devices in yet.
struct ConnectView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.webAuthenticationSession) private var web
    @State private var address = ""
    @State private var signIn = ""
    @State private var asksForService = false
    @State private var token = ""
    @State private var problem: String?
    @State private var working = false

    var body: some View {
        NavigationStack {
            Form {
                Section("Fleet") {
                    field("fleet.example.com", $address)
                }
                Section {
                    if asksForService { field("signin.example.com", $signIn) }
                    Button {
                        act {
                            var service = signIn
                            if service.isEmpty {
                                guard let found = await SignIn.service(of: address) else {
                                    asksForService = true
                                    return "This fleet doesn't say where its sign-in service is."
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
                        if working { ProgressView() } else { Text("Sign in") }
                    }
                    .disabled(working || address.isEmpty)
                } header: {
                    if asksForService { Text("Sign-in service") }
                } footer: {
                    if let problem { Text(problem).foregroundStyle(.red) }
                }
                Section {
                    DisclosureGroup("Device token") {
                        SecureField("fld_…", text: $token)
                        Button("Connect") {
                            act { await model.connect(address: address, token: token) }
                        }
                        .disabled(working || address.isEmpty || token.isEmpty)
                    }
                }
            }
            .navigationTitle("Fleetlayer")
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

/// A session's status mark: a square for "needs you", a spinner, dot or pulse for working, a dot otherwise.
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
            case .spinner: Spinner(colour: colour).frame(width: size, height: size)
            case .dot: Circle().fill(colour).frame(width: size, height: size)
            case .pulse: Pulse(colour: colour).frame(width: size, height: size)
            }
        default:
            Circle().fill(colour).frame(width: size, height: size)
        }
    }
}

private struct Spinner: View {
    let colour: Color
    @Environment(\.accessibilityReduceMotion) private var still
    @State private var turning = false

    var body: some View {
        Circle()
            .trim(from: 0, to: 0.75)
            .stroke(colour, style: StrokeStyle(lineWidth: 2, lineCap: .round))
            .rotationEffect(.degrees(turning ? 360 : 0))
            .animation(still ? nil : .linear(duration: 0.9).repeatForever(autoreverses: false), value: turning)
            .onAppear { turning = true }
    }
}

private struct Pulse: View {
    let colour: Color
    @Environment(\.accessibilityReduceMotion) private var still
    @State private var out = false

    var body: some View {
        Circle().fill(colour)
            .background(Circle().fill(colour.opacity(0.3)).scaleEffect(out ? 2 : 1).opacity(out ? 0 : 1))
            .animation(still ? nil : .easeOut(duration: 1.4).repeatForever(autoreverses: false), value: out)
            .onAppear { out = true }
    }
}
