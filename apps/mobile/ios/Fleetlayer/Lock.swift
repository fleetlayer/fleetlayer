import LocalAuthentication
import SwiftUI

/// Covers the app until the person unlocks it with Face ID, Touch ID or the phone's passcode, and again each time
/// it comes back from the background. A phone with no passcode has nothing to ask for, so it stays open.
struct Locked<Content: View>: View {
    @Environment(\.scenePhase) private var phase
    @State private var locked = true
    @State private var asking = false
    @ViewBuilder var content: Content

    var body: some View {
        ZStack {
            content
            if locked {
                Rectangle().fill(.background).ignoresSafeArea()
                Button {
                    Task { await unlock() }
                } label: {
                    Label("Unlock", systemImage: "faceid").font(.title3)
                }
                .disabled(asking)
            }
        }
        .task { await unlock() }
        .onChange(of: phase) { _, now in
            switch now {
            case .background: locked = true
            case .active: if locked { Task { await unlock() } }
            default: break
            }
        }
    }

    private func unlock() async {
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
