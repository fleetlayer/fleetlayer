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
    private let approver: Approver<URLSessionTransport>
    /// The request as the control plane holds it: the only thing the window draws and the only thing a decision signs.
    private(set) var shown: ApprovalAnswer?
    private(set) var problem: String?
    private(set) var busy = false

    init(id: String, approver: Approver<URLSessionTransport>, host: String) {
        (self.id, self.approver, self.host) = (id, approver, host)
    }

    /// Reads the request now and every two seconds: the first answer anywhere wins, and this window goes when the
    /// request is no longer waiting.
    func follow() async {
        while !Task.isCancelled {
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
            problem = "This Mac's approver key is gone. Enrol it again."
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
            case .done: exit(0)
            case .answeredElsewhere: exit(3)
            }
        } catch ApproverKeyError.cancelled {
            return
        } catch ApproverKeyError.missing {
            problem = "This Mac's approver key is gone. Enrol it again."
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

/// Touch ID's own mark, live: a touch while it shows answers the context it was made with.
struct TouchMark: NSViewRepresentable {
    let context: LAContext

    func makeNSView(context: Context) -> LAAuthenticationView { LAAuthenticationView(context: self.context, controlSize: .regular) }
    func updateNSView(_ view: LAAuthenticationView, context: Context) {}
}

struct ApprovalWindow: View {
    let model: ApprovalModel

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            if let shown = model.shown {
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
                Button("Refuse", role: .cancel) { Task { await model.decide(approve: false) } }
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
                        Label("Approve", systemImage: "touchid")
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

/// Shown when the app is opened by hand.
struct StatusWindow: View {
    @State private var fingerprints: [String] = []
    private let config = Config.load()

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let config, let host = config.base?.host {
                Label("Approves for \(host)", systemImage: "checkmark.seal").font(.headline)
                ForEach(fingerprints, id: \.self) { Text($0).font(.callout.monospaced()).textSelection(.enabled) }
            } else {
                Label("Not set up on this Mac", systemImage: "seal").font(.headline)
                Text("fleetlayer approver enroll").font(.callout.monospaced()).textSelection(.enabled)
            }
        }
        .padding(20)
        .frame(width: 360, alignment: .leading)
        .task {
            let keys = ApproverKeys()
            fingerprints = ApproverKeys.Which.allCases.compactMap { which in
                (try? keys.publicKey(which)).flatMap { $0 }.map { "\(which.rawValue)  \(ApproverBytes.fingerprint(of: $0, sha256: sha256))" }
            }
        }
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
        let content = model.map { NSHostingView(rootView: AnyView(ApprovalWindow(model: $0))) } ?? NSHostingView(rootView: AnyView(StatusWindow()))
        let window = NSWindow(contentRect: .zero, styleMask: [.titled, .closable], backing: .buffered, defer: false)
        window.title = "Fleetlayer Approve"
        window.contentView = content
        window.level = .floating
        window.isReleasedWhenClosed = false
        window.delegate = self
        window.setContentSize(content.fittingSize)
        window.center()
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        self.window = window
    }

    /// Closed without an answer: the request keeps waiting for another device.
    func windowWillClose(_ notification: Notification) {
        exit(model == nil ? 0 : 1)
    }
}
