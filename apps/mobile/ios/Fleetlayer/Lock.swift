import LocalAuthentication
import SwiftUI

/// Covers the app until the person unlocks it with Face ID, Touch ID or the phone's passcode, and again each time
/// it comes back from the background. A phone with no passcode has nothing to ask for, so it stays open, and so
/// does an app with nothing to protect yet (`enabled` is false until it's connected to a fleet).
struct Locked<Content: View>: View {
    @Environment(\.scenePhase) private var phase
    @State private var locked = true
    @State private var asking = false
    var enabled = true
    @ViewBuilder var content: Content

    var body: some View {
        ZStack {
            content
            if locked && enabled {
                Rectangle().fill(.background).ignoresSafeArea()
                Button {
                    Task { await unlock() }
                } label: {
                    Label("Unlock", systemImage: "faceid").padding(.horizontal, 12)
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.large)
                .disabled(asking)
            }
        }
        .task { await unlock() }
        .onChange(of: phase) { _, now in
            switch now {
            case .background: locked = enabled
            case .active: if locked { Task { await unlock() } }
            default: break
            }
        }
    }

    private func unlock() async {
        guard enabled else {
            locked = false
            return
        }
        guard locked, !asking else { return }
        asking = true
        defer { asking = false }
        let context = LAContext()
        guard context.canEvaluatePolicy(.deviceOwnerAuthentication, error: nil) else {
            locked = false
            return
        }
        if (try? await context.evaluatePolicy(.deviceOwnerAuthentication, localizedReason: "Unlock Fleetlayer")) == true {
            locked = false
        }
    }
}
