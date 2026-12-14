import AppKit
import ApproverKeys
import ApproverUI
import FleetlayerCore
import LocalAuthentication
import LocalAuthenticationEmbeddedUI
import SwiftUI

/// One request on screen: fetched by its ID, shown as fetched, and signed from the value that's shown.
@MainActor @Observable final class ApprovalModel {
    let id: String
    let host: String
    private var approver: Approver<URLSessionTransport>
    /// The fleet this Mac approves for, as it saved it (shown above the request).
    var fleetName: String? { approver.fleet?.name }
    /// The request as the control plane holds it: the only thing the window draws and the only thing a decision signs.
    private(set) var shown: ApprovalAnswer?
    private(set) var problem: String?
    private(set) var busy = false

    init(id: String, approver: Approver<URLSessionTransport>, host: String) {
        (self.id, self.approver, self.host) = (id, approver, host)
    }

    /// A request already fetched, that's never read again or decided: the pictures of the app (`Snapshots.swift`).
    private var still = false

    #if DEBUG
        init(still answer: ApprovalAnswer, fleet: ApproverFleet) {
            let base = URL(string: "https://fleet.example.com")!
            id = answer.request.id
            host = base.host() ?? ""
            shown = answer
            still = true
            approver = Approver(Client(URLSessionTransport(base: base, token: nil)), keyID: "apk_demo", fleet: fleet)
        }
    #endif

    /// Reads the request now and every two seconds: the first answer anywhere wins, and this window goes when the
    /// request is no longer waiting.
    func follow() async {
        while !Task.isCancelled, !still {
            await read()
            try? await Task.sleep(for: .seconds(2))
        }
    }

    /// The Touch ID prompt inside the window, for the request that's shown. Nil when this Mac can't take a touch now
    /// (no sensor, the lid closed): the Approve button stands in.
    private(set) var touch: LAContext?
    /// The request the prompt in `touch` was started for.
    private var touching: ApprovalAnswer?

    private func read() async {
        do {
            // A key enrolled before decisions named their fleet: save it once (then it's the pairing's, not the
            // request's).
            if approver.fleet == nil, var paired = Paired.load(), paired.fleet == nil,
                let fleet = try? await approver.client.approverFleet()
            {
                paired.fleet = fleet
                if (try? paired.save()) != nil { approver.fleet = fleet }
            }
            let answer = try await approver.fetch(id)
            guard answer.request.id == id else { exit(5) }
            guard answer.request.isPending else { exit(3) }
            if answer != shown {
                shown = answer
                // A touch is for what's on screen: a prompt started for anything else is withdrawn.
                startTouch()
            }
            if !busy { problem = nil }
        } catch APIError.notFound {
            exit(shown == nil ? 5 : 3)
        } catch ApproverKeyError.missing {
            problem = "This Mac's key is gone. Open Fleetlayer Approve to set it up again."
        } catch {
            // Shown only while there's nothing else to show: a dropped connection mustn't hide the request.
            if shown == nil { problem = "Can't reach \(host)." }
        }
    }

    /// Starts waiting for a touch, once the request is fetched and drawn. The touch approves exactly that request.
    func startTouch() {
        touch?.invalidate()
        (touch, touching) = (nil, nil)
        guard let shown else { return }
        let context = LAContext()
        guard context.canEvaluatePolicy(.deviceOwnerAuthenticationWithBiometrics, error: nil) else { return }
        (touch, touching) = (context, shown)
        Task {
            // A beat for the window to draw the request before the sensor is live.
            try? await Task.sleep(for: .milliseconds(300))
            guard touch === context else { return }
            let touched = (try? await context.evaluatePolicy(.deviceOwnerAuthenticationWithBiometrics, localizedReason: "approve this. " + shown.reason(most: 200))) ?? false
            // Still the same prompt, for the request still on screen.
            guard touch === context, touching == self.shown else { return }
            if touched {
                await decide(approve: true, answered: AnsweredPrompt(context))
            } else {
                // Cancelled, or it gave up after failed tries: the button starts another.
                touch = nil
            }
        }
    }

    func decide(approve: Bool, answered: AnsweredPrompt? = nil) async {
        guard let shown, !busy else { return }
        busy = true
        defer { busy = false }
        do {
            // macOS writes "Fleetlayer Approve is trying to" before this.
            switch try await approver.decide(shown, approve: approve, reason: "approve this. " + shown.reason(most: 200), answered: answered) {
            case .done, .vouched: exit(0)
            case .answeredElsewhere: exit(3)
            }
        } catch ApproverKeyError.cancelled {
            return
        } catch let other as OtherFleet {
            problem = other.description
        } catch let none as NoFleet {
            problem = none.description
        } catch ApproverKeyError.missing {
            problem = "This Mac's key is gone. Open Fleetlayer Approve to set it up again."
        } catch APIError.refused(let why) {
            problem = why
        } catch {
            // An approval is only ever signed by the sign key, which the Secure Enclave releases to a fingerprint and
            // nothing else. With no sensor to touch there's no approving here: say so, and leave it for another device.
            let sensor = LAContext().canEvaluatePolicy(.deviceOwnerAuthenticationWithBiometrics, error: nil)
            problem = approve && !sensor ? "Approving needs Touch ID, which this Mac can't take right now. Approve on another device, or refuse." : "That didn't go through. Try again."
        }
        if approve { touch = nil }
    }
}

/// Touch ID's own mark, live: a touch while it shows answers the context it was made with. Small (32 pt): the regular
/// one is 64 pt, twice the height of the Refuse button beside it.
struct TouchMark: NSViewRepresentable {
    let context: LAContext

    func makeNSView(context: Context) -> LAAuthenticationView { LAAuthenticationView(context: self.context, controlSize: .small) }
    func updateNSView(_ view: LAAuthenticationView, context: Context) {}
}

struct ApprovalWindow: View {
    let model: ApprovalModel

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            if let shown = model.shown {
                if let fleet = model.fleetName {
                    Label(fleet, systemImage: "building.2").font(.callout).foregroundStyle(.secondary)
                }
                ScrollView { ApprovalContent(shown).frame(maxWidth: .infinity, alignment: .leading) }
                    .frame(maxHeight: 360)
                    .fixedSize(horizontal: false, vertical: true)
            } else if model.problem == nil {
                ProgressView().controlSize(.small).frame(maxWidth: .infinity, minHeight: 80)
            }
            if let problem = model.problem {
                Text(problem).foregroundStyle(.red).font(.callout).fixedSize(horizontal: false, vertical: true)
            }
            HStack(spacing: 12) {
                Button(Copy.Approval.deny, role: .cancel) { Task { await model.decide(approve: false) } }
                    .keyboardShortcut(.cancelAction)
                Spacer()
                if let touch = model.touch {
                    Text("Touch ID to approve").foregroundStyle(.secondary)
                    TouchMark(context: touch).id(ObjectIdentifier(touch)).fixedSize()
                } else {
                    Button {
                        model.startTouch()
                        if model.touch == nil { Task { await model.decide(approve: true) } }
                    } label: {
                        Label(Copy.Approval.approve, systemImage: "touchid")
                    }
                    .keyboardShortcut(.defaultAction)
                }
            }
            .disabled(model.shown == nil || model.busy)
        }
        .padding(20)
        .frame(width: 460)
        .task { await model.follow() }
    }
}

/// A key's two fingerprints, as the sign-in page shows them too.
private struct Fingerprints: View {
    let sign: String
    let read: String

    var body: some View {
        Grid(alignment: .leading, horizontalSpacing: 12, verticalSpacing: 4) {
            GridRow {
                Text("Approves").foregroundStyle(.secondary)
                Text(sign).monospaced().textSelection(.enabled)
            }
            GridRow {
                Text("Reads").foregroundStyle(.secondary)
                Text(read).monospaced().textSelection(.enabled)
            }
        }
        .font(.callout)
    }
}

/// Shown when the app is opened by hand: setting this Mac up, and how it's set up.
struct SetupWindow: View {
    @State private var model: SetupModel

    init(model: SetupModel = SetupModel()) {
        _model = State(initialValue: model)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if let mac = model.paired, mac.key != nil {
                let host = mac.base?.host() ?? ""
                if mac.active {
                    Label("Signed in to \(host)", systemImage: "checkmark.seal").font(.headline)
                } else {
                    Label("Confirm this Mac", systemImage: "person.badge.key").font(.headline)
                    Text("Check the sign-in page shows these two fingerprints, then click They match and confirm with your passkey.")
                        .fixedSize(horizontal: false, vertical: true)
                }
                Fingerprints(sign: mac.signFingerprint ?? "", read: mac.readFingerprint ?? "")
                HStack {
                    if mac.active {
                        Button("Remove from this Mac", role: .destructive) { Task { await model.remove() } }
                    } else {
                        Button("They don't match", role: .destructive) { Task { await model.mismatch() } }
                    }
                    Spacer()
                    if !mac.active { Button("Open the sign-in page") { Task { await model.openPage() } }.keyboardShortcut(.defaultAction) }
                }
                .padding(.top, 8)
                if mac.active {
                    Text("You can close this window. Approval requests will open a new window.")
                        .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                        .padding(.top, 8)
                }
            } else if let shown = model.signingIn {
                // The sign-in page is open, with the same two beside its passkey button.
                Label("Confirm this Mac", systemImage: "person.badge.key").font(.headline)
                Text("Check the sign-in page shows these two fingerprints, then click They match and use your passkey.")
                    .fixedSize(horizontal: false, vertical: true)
                Fingerprints(sign: shown.sign, read: shown.read)
                HStack {
                    Button("They don't match", role: .destructive) { Task { await model.mismatch() } }
                    Spacer()
                    ProgressView().controlSize(.small)
                }
            } else {
                Label("Set up approvals on this Mac", systemImage: "checkmark.shield").font(.headline)
                Text("When an agent asks for something your fleet asks you about, a window opens here and you approve it with Touch ID. Enter your fleet's address, then sign in with your passkey.")
                    .fixedSize(horizontal: false, vertical: true)
                if let mac = model.paired {
                    Text(mac.base?.host() ?? "").foregroundStyle(.secondary)
                } else {
                    TextField("Fleet address", text: $model.address).textFieldStyle(.roundedBorder).onSubmit { setUp() }
                }
                HStack {
                    if model.paired != nil { Button("Remove from this Mac", role: .destructive) { Task { await model.remove() } } }
                    Spacer()
                    if model.busy { ProgressView().controlSize(.small) }
                    Button("Set up") { setUp() }.keyboardShortcut(.defaultAction)
                        .disabled(model.paired == nil && model.address.trimmingCharacters(in: .whitespaces).isEmpty)
                }
            }
            if let problem = model.problem {
                Text(problem).foregroundStyle(.red).font(.callout).fixedSize(horizontal: false, vertical: true)
            }
        }
        // While the sign-in page is open, "They don't match" stays usable.
        .disabled(model.busy && model.signingIn == nil)
        .padding(20)
        .frame(width: 420, alignment: .leading)
        .task {
            #if DEBUG
                if let trying = SetupModel.trying, model.paired?.key == nil {
                    model.address = trying
                    setUp()
                }
            #endif
            await model.follow()
        }
    }

    private func setUp() {
        Task { await model.setUp() }
    }
}

/// The app's one window, in front of everything, with no Dock icon.
@MainActor final class Prompt: NSObject, NSApplicationDelegate, NSWindowDelegate {
    private let model: ApprovalModel?
    private var window: NSWindow?

    private init(_ model: ApprovalModel?) {
        self.model = model
    }

    static func run(_ model: ApprovalModel?) -> Never {
        let app = NSApplication.shared
        let prompt = Prompt(model)
        app.delegate = prompt
        app.setActivationPolicy(.accessory)
        app.run()
        exit(1)
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        let content = model.map { NSHostingController(rootView: AnyView(ApprovalWindow(model: $0))) } ?? NSHostingController(rootView: AnyView(SetupWindow()))
        // The window follows its content's size as setting up moves on.
        content.sizingOptions = [.preferredContentSize]
        let window = NSWindow(contentViewController: content)
        window.styleMask = [.titled, .closable]
        NSApp.mainMenu = Prompt.menu()
        window.title = "Fleetlayer Approve"
        window.level = .floating
        window.isReleasedWhenClosed = false
        window.delegate = self
        window.setContentSize(content.view.fittingSize)
        window.center()
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        self.window = window
    }

    /// An app with no Dock icon still needs an Edit menu for the address field to take a paste.
    private static func menu() -> NSMenu {
        let main = NSMenu()
        let app = NSMenuItem()
        app.submenu = NSMenu()
        app.submenu?.addItem(withTitle: "Quit Fleetlayer Approve", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        main.addItem(app)
        let edit = NSMenuItem()
        edit.submenu = NSMenu(title: "Edit")
        edit.submenu?.addItem(withTitle: "Cut", action: #selector(NSText.cut(_:)), keyEquivalent: "x")
        edit.submenu?.addItem(withTitle: "Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        edit.submenu?.addItem(withTitle: "Paste", action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        edit.submenu?.addItem(withTitle: "Select All", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
        main.addItem(edit)
        return main
    }

    /// Closed without an answer: the request keeps waiting for another device.
    func windowWillClose(_ notification: Notification) {
        exit(model == nil ? 0 : 1)
    }
}
