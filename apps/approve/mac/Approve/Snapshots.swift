#if DEBUG
    import AppKit
    import FleetlayerCore
    import SwiftUI

    /// Pictures of the app's windows for VisualCI (`fleetlayer-approve --snapshots <dir>`, development builds only,
    /// run by .github/workflows/approve.yml): made-up requests and a made-up Mac, at one fixed moment, in light and
    /// dark, drawn by the same views a real request opens. Nothing is fetched or signed, and no Touch ID is asked: with
    /// no prompt waiting, a window shows its Approve button, as on a Mac whose lid is closed.
    ///
    /// Writes `<dir>/<screen>-<light|dark>.png` at twice the window's size, title bar included.
    @MainActor final class Snapshots: NSObject, NSApplicationDelegate {
        /// 2 December 2026, 14:41 UTC: every "asked" line reads the same on every run.
        static let moment = Date(timeIntervalSince1970: 1_796_222_460)
        static let fleet = ApproverFleet(id: "t1", name: "Sam's fleet", issuer: "https://signin.example.com")

        private let folder: URL

        private init(folder: URL) {
            self.folder = folder
        }

        static func run(to folder: URL) -> Never {
            DisplayClock.fixed = moment
            let app = NSApplication.shared
            let taker = Snapshots(folder: folder)
            app.delegate = taker
            app.setActivationPolicy(.accessory)
            // Gives up rather than hold a CI job to its limit.
            DispatchQueue.main.asyncAfter(deadline: .now() + 120) { stop("--snapshots: still running after two minutes", 1) }
            app.run()
            exit(1)
        }

        func applicationDidFinishLaunching(_ notification: Notification) {
            Task {
                do {
                    try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
                    for (name, view) in Self.screens() {
                        for (theme, appearance) in [("light", NSAppearance.Name.aqua), ("dark", .darkAqua)] {
                            try await take(view(), named: "\(name)-\(theme)", appearance: appearance)
                        }
                    }
                    exit(0)
                } catch {
                    stop("--snapshots: \(error)", 1)
                }
            }
        }

        /// The screens, each a fresh view (a window owns its view).
        static func screens() -> [(String, () -> AnyView)] {
            let asked = Int64((moment.timeIntervalSince1970 - 120) * 1000)
            // As the control plane sends it: who asks in words (plain::asker), the line and its parts.
            func approval(_ request: Approval, _ line: String, _ parts: [LinePart]? = nil, askedBy: String? = nil) -> () -> AnyView {
                {
                    AnyView(ApprovalWindow(model: ApprovalModel(
                        still: ApprovalAnswer(request: request, line: line, askedBy: askedBy, parts: parts, fleet: fleet), fleet: fleet
                    )))
                }
            }
            let reveal = Approval(
                id: "ap_1", from: "release@studio", verb: "call", to: "tool:1password/reveal/deploy@secrets",
                detail: #"{"refs":["op://infra/registry/password"],"command":"make release","cwd":"/home/sam/app","why":"Publishing this week's release."}"#,
                holdMs: 600_000, createdAt: asked, status: "pending")
            let proposal = Approval(
                id: "ap_2", from: "docs@server", verb: "update", to: "instructions:everyone", detail: proposalText, holdMs: 0,
                createdAt: asked, status: "pending", detailBy: "fleetlayer")
            let enrol = Approval(
                id: "ap_3", from: "person:sam", verb: "enroll", to: "approver:sam/apk_9",
                detail: "A new approver key named \"Sam's iPad\", from tablet, for person:sam. Its fingerprints: sign 3f2a 91c0 7be4 d815 0a6c 44f9 e2b7 1d03, read 8c41 0e7d f3a9 26b5 c90e 71d8 4a2f b6e0.",
                holdMs: 0, createdAt: asked, status: "pending")
            func setup(_ paired: Paired?) -> () -> AnyView {
                { AnyView(SetupWindow(model: SetupModel(still: paired))) }
            }
            var mac = Paired(server: "https://fleet.example.com", signin: "https://signin.example.com", token: "demo")
            (mac.key, mac.request, mac.signFingerprint, mac.readFingerprint, mac.fleet) = (
                "apk_7", "ap_7", "5d1e 0b8f a273 c64e 19d0 e8a5 7f32 b40c", "e07a 4c19 b2d8 63f5 0e91 a6c7 d24b 8f30", fleet
            )
            var active = mac
            active.active = true
            return [
                // Worded as the control plane words them (fleetlayer_protocol::plain), with their parts.
                ("approval", approval(
                    reveal, "release on studio wants to call “reveal/deploy”, a tool of the 1password plugin on secrets",
                    [.init(.name, "release"), .init(.text, " on "), .init(.machine, "studio"), .init(.text, " wants to call "),
                     .init(.code, "“reveal/deploy”"), .init(.text, ", a tool of the "), .init(.name, "1password"),
                     .init(.text, " plugin on "), .init(.machine, "secrets")],
                    askedBy: "release on studio")),
                ("proposal", approval(
                    proposal, "docs on server proposes new fleet instructions for everyone",
                    [.init(.name, "docs"), .init(.text, " on "), .init(.machine, "server"),
                     .init(.text, " proposes new fleet instructions for everyone")],
                    askedBy: "docs on server")),
                ("enrol", approval(enrol, "Sam's iPad asks to approve requests as sam")),
                ("setup", setup(nil)),
                ("confirm", setup(mac)),
                ("ready", setup(active)),
            ]
        }

        private func take(_ view: AnyView, named name: String, appearance: NSAppearance.Name) async throws {
            let content = NSHostingController(rootView: view)
            content.sizingOptions = [.preferredContentSize]
            let window = NSWindow(contentViewController: content)
            window.styleMask = [.titled, .closable]
            window.title = "Fleetlayer Approve"
            window.appearance = NSAppearance(named: appearance)
            window.isReleasedWhenClosed = false
            window.setContentSize(content.view.fittingSize)
            window.center()
            window.makeKeyAndOrderFront(nil)
            NSApp.activate(ignoringOtherApps: true)
            // Laid out and drawn, focus settled.
            try await Task.sleep(for: .milliseconds(800))
            window.makeFirstResponder(nil)
            window.setContentSize(content.view.fittingSize)
            try await Task.sleep(for: .milliseconds(300))
            // The whole window, title bar included: the frame view the content sits in.
            let frame = window.contentView?.superview ?? content.view
            let rect = frame.bounds
            let scale: CGFloat = 2
            guard
                let rep = NSBitmapImageRep(
                    bitmapDataPlanes: nil, pixelsWide: Int(rect.width * scale), pixelsHigh: Int(rect.height * scale),
                    bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
                    bytesPerRow: 0, bitsPerPixel: 0)
            else { throw Failed(text: "no bitmap for \(name)") }
            rep.size = rect.size
            frame.cacheDisplay(in: rect, to: rep)
            guard let png = rep.representation(using: .png, properties: [:]) else { throw Failed(text: "no PNG for \(name)") }
            try png.write(to: folder.appending(path: "\(name).png"))
            print(name)
            window.orderOut(nil)
            window.close()
        }

        struct Failed: Error {
            let text: String
        }

        /// A proposed change to the fleet's instructions, as the control plane writes its detail (the phone's demo has
        /// the same one).
        static let proposalText = """
            FROM FLEETLAYER: docs@server proposes new fleet instructions for `everyone`, read by every agent on every node in every session. Based on version 4 of that part.

            THE AGENT'S REASON (its own words, one line, not checked):
            Three sessions this week wrote dates as 12/03, which reads differently in different countries.

            THE CHANGE (built by Fleetlayer from the stored texts):
            --- everyone (version 4)
            +++ everyone (proposed)
            @@ -2,3 +2,4 @@
             Run the tests before you push.
            -Write dates however you like.
            +Write dates as 3 Dec 2026, never 12/03.
            +Times carry their zone.
             Ask before deleting anything.

            THE NEW TEXT IN FULL (139 bytes, about 35 tokens):
            Keep commits small.
            Run the tests before you push.
            Write dates as 3 Dec 2026, never 12/03.
            Times carry their zone.
            Ask before deleting anything.

            """
    }
#endif
