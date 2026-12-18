import Vision
import XCTest

/// The iPhone tab of fleetlayer.ai/screenshots: the shared app's screens from its made-up fleet at a fixed moment
/// (`-demo -frozen`), light and dark, the same screens as the Android app's pictures
/// (androidApp/src/test/.../ScreenshotsTest.kt), opened by the same launch arguments (sc-11874).
///
/// Runs only when `SHOTS` names a folder (`scripts/shots <simulator> <folder>`, or CI's iPhone screenshots job);
/// writes `<screen>-<light|dark>.png` there.
@MainActor
final class ShotsTests: XCTestCase {
    /// A screen's launch arguments, words on it that say it has loaded, and what's done on it before its picture.
    private struct Screen {
        let name: String
        let arguments: [String]
        let shows: String
        var picture: String? = nil
        var large = false
        var then: ((XCUIApplication) -> Void)? = nil
        /// Words only the screen a `then` leads to shows, checked as `shows` is: build 5164's tap on an answered
        /// question didn't open it, and the list reached review as a "change".
        var ends: String? = nil
        /// Words the picture itself must show, read off it (sc-12731): `shows` (or `ends`) unless set, for a screen whose
        /// words for the test sit below the fold.
        var reads: [String]? = nil
    }

    private static let screens: [Screen] = [
        // The first run (sc-11014): the sign-in screen as just installed, then one computer and no sessions.
        Screen(name: "signin", arguments: ["-fresh"], shows: "Use a device token"),
        Screen(name: "first-sessions", arguments: ["-demoFleet", "one"], shows: "Your sessions show up here"),
        Screen(name: "first-machines", arguments: ["-demoFleet", "one", "-place.tab", "2"], shows: "laptop"),
        // Its paused line is below the fold: the picture shows a loaded row and the Usage tab, which comes with the
        // fleet's readings (craftsman, build 5502's list caught mid-load).
        Screen(name: "sessions", arguments: [], shows: "Saving usage until", reads: ["Rewriting the install guide", "Usage"]),
        // Server's rows with icons: the mark and icon centred on the name and line (sc-12468).
        Screen(name: "sessions-icons", arguments: ["-demoIcons"], shows: "Writing the invoice export"),
        Screen(name: "conversation", arguments: ["-place.sessions", "planning-1@server"], shows: "Why do some rows show twice?"),
        // At work: the last run of tool steps opened into its panel, and the working line with its clock.
        Screen(
            name: "conversation-working", arguments: ["-demoWorking", "-place.sessions", "planning-1@server"],
            shows: "Why do some rows show twice?",
            // Waits for the runs before the tap, and then for the opened one: build 5932 pictured a blank conversation,
            // and another its run still closed and the page 156 points up (sc-12932). Only an opened run names its tool,
            // "Bash"; a closed one says "Ran 1 shell command".
            then: { app in
                let runs = app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", "Ran 1 shell command"))
                guard runs.firstMatch.waitForExistence(timeout: 10) else { return }
                let last = runs.element(boundBy: runs.count - 1)
                ShotsTests.settle(app, last)
                last.tap()
                ShotsTests.arrived(app, "Bash")
            },
            ends: "Bash"),
        // A long draft (sc-12056): the words take the box's width, the buttons a row under them, and the jump to the
        // latest message sits above the box, never over it.
        Screen(
            name: "composer-long",
            arguments: ["-demoWorking", "-demoDraft", "long", "-place.sessions", "planning-1@server"],
            shows: "Why do some rows show twice?",
            // Up the conversation, past the 300 points that bring Latest.
            // Drags again until Latest shows: a slow runner can take the first drag before the list has laid out (build
            // 3267 had none).
            then: { app in
                let window = app.windows.firstMatch
                let latest = app.descendants(matching: .any).matching(NSPredicate(format: "label == %@", "Latest")).firstMatch
                for _ in 0..<3 where !latest.exists {
                    window.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.2))
                        .press(forDuration: 0.05, thenDragTo: window.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.85)))
                    _ = latest.waitForExistence(timeout: 3)
                }
                ShotsTests.settle(app, latest)
            },
            ends: "Latest"),
        // A file sent with a message: named under it, never opened.
        Screen(
            name: "conversation-file", arguments: ["-demoExtras", "-place.sessions", "release-1@studio"], shows: "error-rates.csv",
            picture: "Build time by step"),
        Screen(name: "search", arguments: ["-demoSearch", "build"], shows: "Not searched"),
        // A machine's name, not the title, which shows while the fleet loads.
        Screen(name: "machines", arguments: ["-place.tab", "2"], shows: "studio"),
        // Waits for the readings, not the title: the title shows while they load (build 3267).
        Screen(name: "usage", arguments: ["-place.tab", "4"], shows: "left this week"),
        Screen(name: "settings", arguments: ["-place.tab", "3"], shows: "Settings"),
        // The share sheet, in SwiftUI in the share extension; Android's is Compose (sc-12579). A screenshot shared with words
        // typed, then words past the limit, then no fleet signed in. "studio" is a machine under a session, once listed.
        Screen(
            name: "sharein",
            arguments: ["-demoPage", "sharein", "-place.sessions", "planning@server", "-demoTyped", "The build fails at the migration step."],
            shows: "studio"),
        Screen(name: "sharein-file", arguments: ["-demoPage", "sharein", "-place.sessions", "planning@server", "-demoTyped", "file"], shows: "Standup.m4a"),
        Screen(name: "sharein-link", arguments: ["-demoPage", "sharein", "-place.sessions", "planning@server", "-demoTyped", "link"], shows: "Release checklist"),
        Screen(name: "sharein-over", arguments: ["-demoExtras", "-demoPage", "sharein", "-place.sessions", "api@studio", "-demoTyped", "over"], shows: "Send as a file"),
        Screen(name: "sharein-signedout", arguments: ["-fresh", "-demoPage", "sharein"], shows: "Sign in to your fleet in Fleetlayer first."),
        // A lone step with words in its box, which is always open: the caret in it, Send and Done beside it. The words come
        // with the launch (`-demoTyped`), so the box has the caret without the software keyboard, as Android's picture.
        Screen(
            name: "step-note",
            arguments: [
                "-demoExtras", "-demoForm", "step", "-place.sessions", "docs-1@server",
                "-demoTyped", "The hosting console is down for maintenance until noon.",
            ],
            shows: "The hosting console is down"),
        // The question before the system's own about notifications (sc-11101).
        Screen(name: "notifications", arguments: ["-demoPage", "notifications"], shows: "Should the release ship as 2.0.0?"),
        Screen(name: "newsession", arguments: ["-demoPage", "new"], shows: "Session manager"),
        // A fresh computer's first session (sc-12517): nothing to type, the name and folder the computer will make.
        Screen(name: "newsession-first", arguments: ["-demoFleet", "one", "-demoPage", "new"], shows: "Usage tier"),
        // A start on a computer where Claude Code has never run: its setup sentence as a warning, and Done (sc-12521).
        // Then a start still waiting for its answer: Start's spinner.
        Screen(name: "new-session-setup", arguments: ["-demoPage", "new.setup"], shows: "first-time setup"),
        Screen(name: "new-session-trust", arguments: ["-demoPage", "new.trust"], shows: "whether to trust"),
        // "Starting" is the spinner's label, never drawn: the picture is checked for the sheet's own words.
        Screen(name: "new-session-starting", arguments: ["-demoPage", "new.starting"], shows: "Starting", reads: ["New Session"]),
        Screen(name: "rename", arguments: ["-demoExtras", "-place.sessions", "onboarding-1@server", "-demoPage", "rename"], shows: "On server"),
        Screen(
            name: "prompt-form", arguments: ["-demoExtras", "-demoPrompt", "form", "-place.sessions", "onboarding-1@server"],
            shows: "Inline annotations"),
        Screen(
            name: "prompt-plan", arguments: ["-demoExtras", "-demoPrompt", "plan", "-place.sessions", "onboarding-1@server"],
            shows: "Tell Claude what to change"),
        Screen(
            name: "prompt-permission",
            arguments: ["-demoExtras", "-demoPrompt", "permission", "-place.sessions", "onboarding-1@server"],
            shows: "No, and tell Claude what to do differently"),
        Screen(name: "approval", arguments: ["-demoApprover", "-demoPage", "ap_1"], shows: "For 10 minutes"),
        Screen(name: "proposal", arguments: ["-demoApprover", "-demoPage", "ap_2"], shows: "Three sessions this week wrote dates"),
        // Both again at a large text size: the agent's words beside the orange bar, which alone marks them (sc-11403).
        Screen(name: "approval-large", arguments: ["-demoApprover", "-demoPage", "ap_1"], shows: "For 10 minutes", large: true),
        Screen(
            name: "proposal-large", arguments: ["-demoApprover", "-demoPage", "ap_2"], shows: "Three sessions this week wrote dates",
            large: true),
        // Needs you (sc-11406): away from the desk, what needs it folded into one row; at the desk, one list; a step and a
        // question opened.
        Screen(
            name: "needs-you", arguments: ["-demoApprover", "-demoExtras", "-demoPresence", "away", "-place.tab", "5"],
            shows: "for your desk"),
        Screen(
            name: "needs-you-desk", arguments: ["-demoApprover", "-demoExtras", "-demoPresence", "desk", "-place.tab", "5"],
            shows: "Paste the staging token"),
        Screen(name: "needs-you-step", arguments: ["-demoPage", "todo:form:server:deploy-1:t-2"], shows: "Write to the agent"),
        // A step whose session has ended: the line says Done resumes it, and the box has no send of its own.
        Screen(name: "needs-you-ended", arguments: ["-demoPage", "todo:form:server:support-1:t-4"], shows: "answering resumes it"),
        Screen(name: "needs-you-question", arguments: ["-demoExtras", "-demoPage", "todo:form:server:docs-1:f-1"], shows: "Send answer"),
        // One pick: its choices are buttons, sent on a tap, and no Send answer until there are words (sc-12398).
        Screen(name: "needs-you-choice", arguments: ["-demoExtras", "-demoForm", "one", "-demoPage", "todo:form:server:docs-1:f-1"], shows: "Wait for the screenshots"),
        Screen(name: "needs-you-yes-no", arguments: ["-demoForm", "yes-no", "-demoPage", "todo:form:server:deploy-1:f-1"], shows: "Run the migration on staging?"),
        // Nothing waiting (sc-12075): the nine squares all green, how many sessions are at work, and what was answered
        // lately; then Done's list, and one answered question opened with its follow-up box.
        Screen(name: "needs-you-caught-up", arguments: ["-demoCaughtUp", "-place.tab", "5"], shows: "Answered lately"),
        Screen(
            name: "needs-you-done", arguments: ["-demoCaughtUp", "-place.tab", "5"], shows: "Answered lately",
            then: { app in
                app.descendants(matching: .any).matching(NSPredicate(format: "label == %@", "Done")).firstMatch.tap()
                ShotsTests.arrived(app, "Look over the empty states")
            },
            ends: "Look over the empty states"),
        Screen(
            name: "needs-you-answered", arguments: ["-demoCaughtUp", "-place.tab", "5"], shows: "Answered lately",
            then: { app in
                ShotsTests.find(app, "Which setup should the quick start lead with?").tap()
                // The card's own words, settled, so the picture isn't taken half-way through the push (build 3257).
                ShotsTests.arrived(app, "Your answer")
            },
            ends: "Your answer"),
        // A question typed into and withdrawn under the person (sc-12201): it stays with their words.
        Screen(name: "needs-you-withdrawn", arguments: ["-demoWithdrawn", "-demoPage", "todo:form:studio:release-1:f-7"], shows: "withdrew this question"),
        Screen(name: "needs-you-withdrawn-list", arguments: ["-demoWithdrawn", "-place.tab", "5"], shows: "withdrew this question"),
        // Sessions at their usage limit to tick for the overflow account's extra usage (sc-13059).
        Screen(name: "needs-you-limits", arguments: ["-demoLimits", "3", "-demoPage", "todo:limits:claude"], shows: "monthly limit"),
        Screen(name: "needs-you-limits-many", arguments: ["-demoLimits", "17", "-demoPage", "todo:limits:claude"], shows: "Show all 17"),
        Screen(name: "needs-you-limits-list", arguments: ["-demoLimits", "17", "-place.tab", "5"], shows: "sessions are waiting for it"),
        // The fleet's paired browsers, and pairing one (sc-9994): the code pasted, as a phone with no camera does.
        Screen(name: "browsers", arguments: ["-demoPage", "browsers"], shows: "Chrome on MacBook"),
        Screen(name: "pair", arguments: ["-demoPage", "pair"], shows: "Paste it from Copy code on the dashboard."),
        // Outside agents (sc-12803): an admin's list, none yet, a key just made (shown once), and Kiwi's answers.
        Screen(name: "outside-agents", arguments: ["-demoPage", "outside"], shows: "answers waiting"),
        Screen(name: "outside-agents-empty", arguments: ["-demoPage", "outside.none"], shows: "Agents in other apps show up here"),
        Screen(name: "outside-agents-key", arguments: ["-demoPage", "outside.key"], shows: "Key for fig"),
        Screen(name: "outside-agent-answers", arguments: ["-demoPage", "outside.answers"], shows: "watch strap"),
        // The fleet's recovery kit (sc-11335): before it's made, the kit just made, and the screen once it is.
        Screen(name: "recovery-kit-new", arguments: ["-demoPage", "planeroot.new"], shows: "Make the recovery kit"),
        Screen(name: "recovery-kit-made", arguments: ["-demoPage", "planeroot.kit"], shows: "Save the kit"),
        Screen(name: "recovery-kit", arguments: ["-demoPage", "planeroot"], shows: "Vouch for the key log"),
        // The key log's key vouched for by this admin phone (sc-12411)
        Screen(name: "recovery-kit-vouched", arguments: ["-demoPage", "planeroot.vouched"], shows: "Your machines check signed records against this key."),
        // A QR code from `fleetlayer up` just scanned (sc-11018): the one question before the phone connects.
        Screen(name: "connect", arguments: ["-fresh", "-demoPage", "signin.pair"], shows: "Connect to laptop"),
        Screen(name: "connect-long", arguments: ["-fresh", "-demoPage", "signin.pair.long"], shows: "Connect to studio-workstation-2"),
        Screen(name: "connect-relay", arguments: ["-fresh", "-demoPage", "signin.pair.relay"], shows: "Connect to a computer through Fleetlayer’s relay?"),
        // Joining the person's chain with a code from a device that's already theirs (sc-10755): the code typed, whose
        // chain it is, and the three numbers to type there.
        Screen(name: "join", arguments: ["-fresh", "-demoPage", "signin.join"], shows: "K7QMP-4XR2D"),
        Screen(name: "join-asked", arguments: ["-fresh", "-demoPage", "signin.join.asked"], shows: "dana’s devices?"),
        Screen(name: "join-numbers", arguments: ["-fresh", "-demoPage", "signin.join.numbers"], shows: "Type these on your other device"),
    ]

    private static func find(_ app: XCUIApplication, _ text: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@ OR value CONTAINS %@", text, text)).firstMatch
    }

    /**
     * Whether a picture shows `text` where the app says it is (`frame`, in the window `screen`), read off it with
     * Vision's text recognition, spaces and case aside. Only that part of the picture is read: the whole of it took CI's
     * runner about 3.5 s a picture, and ran the job past its 45 minutes. Words from an earlier moment aren't there.
     */
    private static func pictured(_ png: Data, _ text: String, at frame: CGRect, on screen: CGRect) -> Bool {
        let request = VNRecognizeTextRequest()
        request.recognitionLevel = .accurate
        request.usesLanguageCorrection = false
        if !frame.isEmpty, screen.width > 0, screen.height > 0 {
            // Vision's region is a fraction of the picture, from its bottom left; a little room around the words.
            let room = frame.insetBy(dx: -24, dy: -12).intersection(screen)
            if !room.isNull, !room.isEmpty {
                request.regionOfInterest = CGRect(
                    x: (room.minX - screen.minX) / screen.width,
                    y: 1 - (room.maxY - screen.minY) / screen.height,
                    width: room.width / screen.width,
                    height: room.height / screen.height
                )
            }
        }
        guard (try? VNImageRequestHandler(data: png).perform([request])) != nil else { return true }
        // Vision reads a curly quote as straight as often as not: the app draws them curly (sc-13060), so both count.
        let squash = { (s: String) in
            String(s.lowercased().filter { !$0.isWhitespace }.map { "‘’".contains($0) ? "'" : "“”".contains($0) ? "\"" : $0 })
        }
        let seen = squash((request.results ?? []).compactMap { $0.topCandidates(1).first?.string }.joined(separator: " "))
        if seen.contains(squash(text)) { return true }
        // Missed in its part: the whole picture before refusing it. An element's frame can be its card's or a moment
        // old, and a short read of grey words misses (#543's first full run: needs-you-ended-dark). Only a miss pays
        // for the whole read.
        return request.regionOfInterest != CGRect(x: 0, y: 0, width: 1, height: 1) && pictured(png, text, at: .zero, on: .zero)
    }

    /** Whether `text` is on the screen now. */
    private static func showing(_ app: XCUIApplication, _ text: String) -> Bool {
        let element = find(app, text)
        return element.exists && app.windows.firstMatch.frame.intersects(element.frame)
    }

    /** After a tap: waits for words only the next screen has, then for them to stop moving. */
    private static func arrived(_ app: XCUIApplication, _ text: String) {
        let element = find(app, text)
        _ = element.waitForExistence(timeout: 10)
        settle(app, element)
    }

    /**
     * Waits until `element` is wholly on the screen and has stopped moving: a sheet still sliding in already has its
     * words, and its picture caught half-way (CI build 2970's New Session and recovery kit).
     */
    private static func settle(_ app: XCUIApplication, _ element: XCUIElement) {
        let screen = app.windows.firstMatch.frame
        var last = CGRect.null
        let end = Date().addingTimeInterval(10)
        while Date() < end {
            // A frame asked of an element that isn't there fails the whole run (#618's first, at a screen that hadn't
            // opened): that screen is the one to take again, and its check after the `then` says so.
            guard element.exists else { return }
            let now = element.frame
            if !now.isEmpty, screen.contains(now), now == last { return }
            last = now
            Thread.sleep(forTimeInterval: 0.4)
        }
    }

    /**
     * The screen once it has stopped changing: two pictures 0.3 s apart that are the same, or the last one after 8 s
     * (a spinner never stops). The app draws its own movement (a sheet rising is a translation the accessibility frames
     * don't show), so `settle` alone let CI's slow runner catch the New Session sheet half-way up (build 3910).
     */
    private static func still() -> Data {
        var last = XCUIScreen.main.screenshot().pngRepresentation
        let end = Date().addingTimeInterval(8)
        while Date() < end {
            Thread.sleep(forTimeInterval: 0.3)
            let now = XCUIScreen.main.screenshot().pngRepresentation
            if now == last { return now }
            last = now
        }
        return last
    }

    func testTakesPicturesOfTheApp() throws {
        guard let folder = ProcessInfo.processInfo.environment["SHOTS"] else { throw XCTSkip("no folder for pictures (SHOTS)") }
        try FileManager.default.createDirectory(atPath: folder, withIntermediateDirectories: true)
        // `SHOTS_ONLY` names screens to take (comma-separated), for a quick look at a few.
        let only = ProcessInfo.processInfo.environment["SHOTS_ONLY"].map { Set($0.split(separator: ",").map(String.init)) }
        var missed: [String] = []
        for screen in Self.screens where only?.contains(screen.name) ?? true {
            for theme in ["light", "dark"] {
                // A screen that came up and went again before its picture (CI's New Session sheet, build 3843, gone
                // back to the Sessions list) is taken again, up to twice; then it's missed, never kept as the wrong screen, and the
                // test fails naming what was missing.
                var problem: String? = "not tried"
                for _ in 0..<3 where problem != nil {
                    let app = XCUIApplication()
                    // One language and time zone, so the times read as the Android app's pictures do (9:41 in California).
                    app.launchEnvironment["TZ"] = "America/Los_Angeles"
                    app.launchArguments = ["-demo", "-plain", "-frozen", "-demoTheme", theme, "-AppleLanguages", "(en)", "-AppleLocale", "en_US"]
                        + (screen.large ? ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityM"] : [])
                        + screen.arguments
                    app.launch()
                    defer { app.terminate() }
                    guard Self.find(app, screen.shows).waitForExistence(timeout: 20) else {
                        problem = "no \"\(screen.shows)\""
                        continue
                    }
                    Self.settle(app, Self.find(app, screen.shows))
                    if let caption = screen.picture {
                        // The caption's text shows from the start, and the drawn picture takes the same label: wait
                        // for both, since "Loading image" may not have shown yet when it's looked for (build 6167).
                        let labelled = app.descendants(matching: .any).matching(NSPredicate(format: "label == %@", caption))
                        let until = Date().addingTimeInterval(20)
                        while labelled.count < 2 && Date() < until { Thread.sleep(forTimeInterval: 0.25) }
                        // A conversation's caption shows while its picture still loads (#549's build 5607): wait it out.
                        // Still loading after that is a try to take again, never a picture: main's conversation-file-light
                        // was the spinner until #618's build 6465 (craftsman, 15 Dec).
                        let loaded = Self.find(app, "Loading image").waitForNonExistence(timeout: 20)
                        if labelled.count < 2 || !loaded {
                            problem = "\"\(caption)\" was still loading"
                            continue
                        }
                    }
                    screen.then?(app)
                    // A beat for scrolling and transitions to settle.
                    Thread.sleep(forTimeInterval: 1.5)
                    // Still the screen it's meant to be: its words on the screen now, not only when it first came up.
                    // A `then` that moves on to another screen names that screen's words in `ends`.
                    let words = screen.then == nil ? screen.shows : screen.ends
                    if let words, !Self.showing(app, words) {
                        problem = "\"\(words)\" wasn't there for its picture"
                        continue
                    }
                    let picture = Self.still()
                    // And still that screen once the picture has settled, which can take 8 s: build 4966's approval
                    // went in that time, and an empty Needs you reached review as a "change" (craftsman, 12 Dec).
                    if let words, !Self.showing(app, words) {
                        problem = "\"\(words)\" went while the picture settled"
                        continue
                    }
                    // And the picture is of that screen: CI's slow runner has found a screen's words and then pictured an
                    // earlier moment (the Sessions list mid-load, Usage's spinner, no New Session sheet: build 5498, 5502).
                    if let lacking = (screen.reads ?? words.map { [$0] } ?? []).first(where: { !Self.pictured(picture, $0, at: Self.find(app, $0).frame, on: app.windows.firstMatch.frame) }) {
                        problem = "\"\(lacking)\" isn't in its picture"
                        continue
                    }
                    let file = URL(fileURLWithPath: folder).appendingPathComponent("\(screen.name)-\(theme).png")
                    try picture.write(to: file)
                    problem = nil
                }
                if let problem { missed.append("\(screen.name)-\(theme): \(problem)") }
            }
        }
        XCTAssert(missed.isEmpty, "screens that didn't open: \(missed.joined(separator: "; "))")
    }
}
