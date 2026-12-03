import Shared
import SwiftUI

/// iOS's host for the shared app: the screens are all Compose Multiplatform, from ../shared.
@main
struct FleetlayerApp: App {
    var body: some Scene {
        WindowGroup {
            SharedApp().ignoresSafeArea()
        }
    }
}

private struct SharedApp: UIViewControllerRepresentable {
    func makeUIViewController(context: Context) -> UIViewController {
        MainViewControllerKt.MainViewController()
    }

    func updateUIViewController(_ controller: UIViewController, context: Context) {}
}
