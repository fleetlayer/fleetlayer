import Shared
import SwiftUI
import UserNotifications

/// iOS's host for the shared app: the screens are all Compose Multiplatform, from ../shared.
@main
struct FleetlayerApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var delegate
    @Environment(\.scenePhase) private var phase
    @State private var foreground = false

    /// `-demo -demoPage sharein`: the share extension's screen, which the pictures can't open in the extension itself.
    @MainActor private static let demoShare: ShareSheetModel? = {
        guard let sheet = ShareViewControllerKt.demoShareSheet(arguments: ProcessInfo.processInfo.arguments) else { return nil }
        return ShareSheetModel(sheet)
    }()

    /// The pictures' `-demoTheme light|dark`.
    private static var demoScheme: ColorScheme? {
        let arguments = ProcessInfo.processInfo.arguments
        guard let at = arguments.firstIndex(of: "-demoTheme"), at + 1 < arguments.count else { return nil }
        return ["light": .light, "dark": .dark][arguments[at + 1]]
    }

    var body: some Scene {
        WindowGroup {
            Group {
                // The screens are made once the app first comes to the front. A silent push (the badge's) can start the
                // app in the background, where iOS refuses GPU work: screens first drawn there kept every word blank and
                // every icon a square until the app was closed (sc-12592). Until then, the launch screen's colour.
                if let share = Self.demoShare {
                    // The share sheet's SwiftUI screen on its own, over the made-up fleet, for the pictures.
                    ShareSheetView(model: share).preferredColorScheme(Self.demoScheme)
                } else if foreground {
                    SharedApp().ignoresSafeArea()
                } else {
                    Color(uiColor: .systemBackground).ignoresSafeArea()
                }
            }
            .onChange(of: phase, initial: true) { _, now in
                if now == .active { foreground = true }
            }
            // A link that opens the app on a fleet (ConnectLink.kt): the address filled in, never a sign-in.
            .onOpenURL { url in Links.shared.arrived(link: url.absoluteString) }
        }
    }
}

private struct SharedApp: UIViewControllerRepresentable {
    func makeUIViewController(context: Context) -> UIViewController {
        MainViewControllerKt.MainViewController()
    }

    func updateUIViewController(_ controller: UIViewController, context: Context) {}
}

/// Push (sc-9545): what only Swift can do for the shared app's IosPush. Apple's token, the X-Wing key's recipient
/// (CryptoKit, iOS 26), and taps on the notifications the notification service opened.
final class AppDelegate: NSObject, UIApplicationDelegate, UNUserNotificationCenterDelegate {
    func application(_ application: UIApplication, didFinishLaunchingWithOptions options: [UIApplication.LaunchOptionsKey: Any]? = nil) -> Bool {
        let bridge = IosPushBridge.shared
        if #available(iOS 26.0, *) {
            bridge.recipient = { seed in (try? AgePqIdentity(seed: seed as Data))?.recipient }
            bridge.askApple = { UIApplication.shared.registerForRemoteNotifications() }
            let sealing = IosSealingBridge.shared
            sealing.recipient = { seed in SealingIdentity.of(seed as Data)?.recipient }
            sealing.open = { seed, file in SealingIdentity.of(seed as Data)?.open(file as Data) }
            sealing.sealToNode = { x25519, pq, plain in try? AgeSeal.nested(x25519: x25519, pq: pq, plain: plain as Data) }
        }
        UNUserNotificationCenter.current().delegate = self
        PlaneRootKeys.install()
        return true
    }

    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken token: Data) {
        IosPushBridge.shared.tokenArrived(token: token)
    }

    func application(_ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: Error) {
        IosPushBridge.shared.tokenFailed()
    }

    /// A badge update (sc-12464): the relay's silent push, sealed like a notification, with the person's Needs you count
    /// now, sent when it changed elsewhere (an answer on the dashboard, a question withdrawn).
    func application(
        _ application: UIApplication, didReceiveRemoteNotification info: [AnyHashable: Any],
        fetchCompletionHandler done: @escaping (UIBackgroundFetchResult) -> Void
    ) {
        guard #available(iOS 26.0, *), let note = PushNote.open(info), note.kind == "badge", let count = note.count else {
            done(.noData)
            return
        }
        UNUserNotificationCenter.current().setBadgeCount(count) { _ in done(.newData) }
    }

    /// Shown while the app is open too: the session asking may not be the one on screen.
    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, willPresent notification: UNNotification,
        withCompletionHandler done: @escaping (UNNotificationPresentationOptions) -> Void
    ) {
        done([.banner, .list, .sound])
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
        withCompletionHandler done: @escaping () -> Void
    ) {
        let info = response.notification.request.content.userInfo
        let fleet = info["fleet"] as? String
        let open = info["open"] as? String
        if let fleet {
            DispatchQueue.main.async { IosPushBridge.shared.opened(fleet: fleet, open: open) }
        }
        done()
    }
}

/// The sealing key's identity (sc-9683), made from its seed once: opening a list of sealed summaries makes it once, not
/// once a summary.
@available(iOS 26.0, *)
enum SealingIdentity {
    private static let lock = NSLock()
    nonisolated(unsafe) private static var made: (seed: Data, identity: AgePqIdentity)?

    static func of(_ seed: Data) -> AgePqIdentity? {
        lock.lock()
        defer { lock.unlock() }
        if let made, made.seed == seed { return made.identity }
        guard let identity = try? AgePqIdentity(seed: seed) else { return nil }
        made = (seed, identity)
        return identity
    }
}
