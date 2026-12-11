import UIKit
import XCTest

/// A conversation's message box and text on the made-up fleet: pasting into it, and a long draft. `scripts/chat-tests
/// <simulator>` runs these; with `TEST_RUNNER_SHOTS` set to a folder, each check leaves its screenshots there.
@MainActor
final class ChatTests: XCTestCase {
    override func setUp() async throws {
        continueAfterFailure = false
    }

    private func launch(_ session: String = "onboarding-1@server", _ more: [String] = []) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["-demo", "-plain", "-demoExtras", "-place.sessions", session] + more
        app.launch()
        XCTAssertTrue(element(app, containing: "Message").waitForExistence(timeout: 15), "the conversation's message box")
        return app
    }

    /// The message box: the lowest text view on screen (the sessions list's search field stays under the conversation).
    private func composer(_ app: XCUIApplication) -> XCUIElement {
        let views = app.textViews.allElementsBoundByIndex.filter { $0.exists && $0.frame.height > 0 }
        return views.max { $0.frame.minY < $1.frame.minY } ?? app.textViews.firstMatch
    }

    private func element(_ app: XCUIApplication, containing text: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", text)).firstMatch
    }

    private func shot(_ name: String) {
        guard let folder = ProcessInfo.processInfo.environment["SHOTS"] else { return }
        try? XCUIScreen.main.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: folder).appendingPathComponent("\(name).png"))
    }

    /// The middle of the message box, on screen: once tapped, the system's own text view stands in for it.
    private func spot(_ app: XCUIApplication) -> XCUICoordinate {
        composer(app).coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
    }

    /// Opens the edit menu in the message box being typed in, and chooses Paste.
    private func paste(_ app: XCUIApplication, at spot: XCUICoordinate) {
        spot.tap()
        sleep(1)
        var item = app.menuItems["Paste"].firstMatch
        if !item.waitForExistence(timeout: 3) {
            spot.press(forDuration: 1.0)
            item = app.menuItems["Paste"].firstMatch
        }
        XCTAssertTrue(item.waitForExistence(timeout: 5), "Paste in the edit menu")
        item.tap()
    }

    /// What the message box holds, as the text views on screen say.
    private func typed(_ app: XCUIApplication) -> String {
        app.textViews.allElementsBoundByIndex.compactMap { $0.value as? String }.joined(separator: " | ")
    }

    /// 1. Text copied elsewhere pastes into the empty message box.
    func test1PastesIntoTheEmptyMessageBox() {
        UIPasteboard.general.string = "setup simple enough for someone non-technical"
        let app = launch()
        let at = spot(app)
        at.tap()
        sleep(1)
        paste(app, at: at)
        sleep(1)
        shot("1-pasted")
        XCTAssertTrue(typed(app).contains("setup simple enough"), "the pasted text, not \"\(typed(app))\"")
    }

    /// 2. A paste in the middle of a draft goes where the caret is, and the rest stays.
    func test2PastesIntoADraft() {
        UIPasteboard.general.string = "PASTED"
        let app = launch()
        let at = spot(app)
        at.tap()
        sleep(1)
        app.typeText("before after")
        // The caret back between the two words: left arrow over " after".
        for _ in 0..<6 { app.typeKey(.leftArrow, modifierFlags: []) }
        // Pasted with the keyboard's command, where the caret is: a tap for the edit menu would move the caret.
        app.typeKey("v", modifierFlags: .command)
        sleep(1)
        shot("2-pasted-mid-draft")
        XCTAssertTrue(typed(app).contains("beforePASTED after") || typed(app).contains("before PASTED after"), "the paste where the caret was, in \"\(typed(app))\"")
    }

    /// What the app put on the pasteboard, read as another app does: iOS asks, and the test allows it.
    private func pasteboard() -> String {
        final class Seen: @unchecked Sendable { var text: String? }
        let seen = Seen()
        DispatchQueue.global().async {
            let items = UIPasteboard.general.items.map { $0.map { "\($0.key)=\(String(describing: $0.value).prefix(120))" } }
            let scalars = (UIPasteboard.general.string ?? "").unicodeScalars.map { String($0.value, radix: 16) }.joined(separator: " ")
            DispatchQueue.main.async { seen.text = "items=\(items) scalars=\(scalars)" }
        }
        let allow = XCUIApplication(bundleIdentifier: "com.apple.springboard").buttons["Allow Paste"]
        if allow.waitForExistence(timeout: 5) { allow.tap() }
        let until = Date().addingTimeInterval(10)
        while seen.text == nil && Date() < until { RunLoop.current.run(until: Date().addingTimeInterval(0.2)) }
        return seen.text ?? "unread"
    }

    /// 3. A word copied from a message pastes into the message box.
    func test3CopiesFromAMessageAndPastes() {
        UIPasteboard.general.string = ""
        let app = launch()
        let word = element(app, containing: "One thing to settle first")
        XCTAssertTrue(word.waitForExistence(timeout: 10))
        word.press(forDuration: 1.2)
        choose(app, "Copy")
        sleep(1)
        print("PASTEBOARD \(pasteboard())")
        let at = spot(app)
        at.tap()
        sleep(1)
        paste(app, at: at)
        sleep(1)
        shot("3-copied-and-pasted")
        XCTAssertFalse(typed(app).replacingOccurrences(of: " | ", with: "").trimmingCharacters(in: .whitespaces).isEmpty, "the copied text, pasted")
    }

    /// 4. A long copy, paragraphs and typographic characters included, pastes whole.
    func test4PastesLongText() {
        let text = (1...12).map { "Paragraph \($0): setup simple enough for someone non\u{2011}technical \u{2014} it\u{2019}s \u{201C}quoted\u{201D}, 50\u{00A0}km, \u{1F642}." }
            .joined(separator: "\n\n")
        UIPasteboard.general.string = text
        let app = launch()
        let at = spot(app)
        at.tap()
        sleep(1)
        paste(app, at: at)
        sleep(1)
        shot("4-long")
        XCTAssertTrue(typed(app).contains("Paragraph 12"), "the whole paste, not \"\(typed(app).prefix(200))\"")
    }

    /// 5. Rich text (what Safari and Notes copy) pastes as its words.
    func test5PastesRichText() {
        let html = "<p><b>setup</b> simple enough for <i>someone</i> non-technical</p>"
        UIPasteboard.general.items = [[
            "public.html": html,
            "public.utf8-plain-text": "setup simple enough for someone non-technical",
        ]]
        let app = launch()
        let at = spot(app)
        at.tap()
        sleep(1)
        paste(app, at: at)
        sleep(1)
        shot("5-rich")
        XCTAssertTrue(typed(app).contains("simple enough"), "the rich paste's words, not \"\(typed(app))\"")
    }

    /// A choice in a menu (iOS's edit menu after a long press on a message: Copy).
    private func choose(_ app: XCUIApplication, _ title: String) {
        let item = app.descendants(matching: .any).matching(NSPredicate(format: "label == %@", title)).firstMatch
        XCTAssertTrue(item.waitForExistence(timeout: 5), "\(title) in the message's menu")
        item.tap()
    }

    /// 6. A long press starts a selection in the message itself, as in any iOS app, with iOS's edit menu; its Copy
    /// copies just the selection (sc-10515: no menu of the app's own, no sheet).
    func test6LongPressSelectsInPlace() {
        UIPasteboard.general.string = ""
        let app = launch()
        let message = element(app, containing: "I've drafted it in")
        XCTAssertTrue(message.waitForExistence(timeout: 10))
        let whole = message.label
        // On the first word, which a long press selects whole (a press past a line's end selects only its last character).
        message.coordinate(withNormalizedOffset: CGVector(dx: 0.04, dy: 0.08)).press(forDuration: 1.2)
        sleep(1)
        shot("6-selected")
        let own = app.descendants(matching: .any).matching(NSPredicate(format: "label == %@", "Select Text")).firstMatch
        XCTAssertFalse(own.exists, "no menu of the app's own")
        choose(app, "Copy")
        sleep(1)
        let at = spot(app)
        at.tap()
        sleep(1)
        paste(app, at: at)
        sleep(1)
        shot("6-pasted")
        let pasted = typed(app).replacingOccurrences(of: " | ", with: "").trimmingCharacters(in: .whitespaces)
        XCTAssertFalse(pasted.isEmpty, "the selected words, pasted")
        XCTAssertTrue(pasted.count < whole.count, "a part of the message, not all of it: \"\(pasted)\"")
        XCTAssertTrue(pasted.hasPrefix("I") && pasted.count >= 3, "the word under the finger, not \"\(pasted)\"")
    }

    // 7 to 10: the made-up fleet does something to the open session 8 seconds after launch (`-demoBlip`), for 8 seconds
    // where it comes back. The conversation stays on screen throughout, and so does what's typed.

    private let draft = "Half a thought I mean to keep"

    /// Opens the conversation with something happening to it, and types a draft before it does.
    private func blip(_ kind: String) -> XCUIApplication {
        let app = launch("onboarding-1@server", ["-demoBlip", kind])
        spot(app).tap()
        sleep(1)
        app.typeText(draft)
        return app
    }

    private func stillThere(_ app: XCUIApplication, _ when: String) {
        XCTAssertTrue(element(app, containing: "One thing to settle first").exists, "the conversation, \(when)")
        XCTAssertTrue(typed(app).contains(draft), "the draft, \(when), not \"\(typed(app))\"")
    }

    /// 7. Missing from the plane's list for a while: reconnecting, never gone.
    func test7AMissingSessionIsReconnecting() {
        let app = blip("missing")
        let badge = element(app, containing: "Reconnecting")
        XCTAssertTrue(badge.waitForExistence(timeout: 15), "the Reconnecting badge")
        shot("7-reconnecting")
        stillThere(app, "while it's missing")
        XCTAssertFalse(element(app, containing: "has ended").exists)
        XCTAssertTrue(badge.waitForNonExistence(timeout: 20), "the badge goes once it's back")
        stillThere(app, "once it's back")
    }

    /// 8. The plane unreachable for a while: reconnecting, and the conversation as last heard.
    func test8AnUnreachablePlaneIsReconnecting() {
        let app = blip("plane")
        let badge = element(app, containing: "Reconnecting")
        XCTAssertTrue(badge.waitForExistence(timeout: 15), "the Reconnecting badge")
        shot("8-plane")
        stillThere(app, "while the plane is away")
        XCTAssertTrue(badge.waitForNonExistence(timeout: 40), "the badge goes once the plane answers")
        stillThere(app, "once the plane answers")
    }

    /// 9. Really ended: said above the message box, the draft kept, with Resume and Copy.
    func test9AnEndedSessionKeepsTheDraft() {
        let app = blip("ended")
        XCTAssertTrue(element(app, containing: "This session has ended").waitForExistence(timeout: 15), "the ended bar")
        shot("9-ended")
        stillThere(app, "after it ended")
        XCTAssertTrue(app.descendants(matching: .any)["Resume"].exists, "Resume")
        let copy = app.descendants(matching: .any)["Copy"]
        XCTAssertTrue(copy.exists, "Copy")
        copy.tap()
        XCTAssertTrue(app.descendants(matching: .any)["Copied"].waitForExistence(timeout: 3), "Copied")
    }

    /// 10. A new session in its place in its tab (resumed, moved): the chat follows it, draft and all.
    func test10AMovedSessionIsFollowed() {
        let app = blip("moved")
        sleep(12)
        shot("10-moved")
        XCTAssertFalse(element(app, containing: "has ended").exists, "followed, not ended")
        XCTAssertFalse(element(app, containing: "Reconnecting").exists)
        stillThere(app, "after it moved")
    }

    /// Which of the draft's lines holds `mark`, counted from 1 (0: none).
    private func line(of mark: String, in app: XCUIApplication) -> Int {
        let text = composer(app).value as? String ?? ""
        return (text.components(separatedBy: "\n").firstIndex { $0.contains(mark) } ?? -1) + 1
    }

    /// 11. A draft longer than the box: it stops growing at six lines and scrolls, the caret's line stays in sight when
    /// it moves to the top, and the box scrolls both ways under a finger while it's being edited (sc-10160).
    func test11ALongDraftScrolls() {
        let app = launch()
        spot(app).tap()
        sleep(1)
        let lines = (1...12).map { "Line \($0) of a long draft" }
        app.typeText(lines.joined(separator: "\n"))
        sleep(1)
        let box = composer(app)
        let tall = box.frame.height
        shot("11-typed")
        XCTAssertTrue((box.value as? String ?? "").contains("Line 12"), "the whole draft, not \"\(typed(app).prefix(200))\"")
        app.typeText("\nLine 13 of a long draft")
        sleep(1)
        XCTAssertEqual(composer(app).frame.height, tall, accuracy: 1, "six lines at most: it scrolls rather than grows")

        // The caret to the very top: what's typed goes there, and the box shows it.
        app.typeKey(.upArrow, modifierFlags: .command)
        app.typeText("TOP")
        sleep(1)
        shot("11-caret-top")
        XCTAssertEqual(line(of: "TOP", in: app), 1, "typed at the top, in \"\((composer(app).value as? String ?? "").prefix(120))\"")

        // Scrolled to the end by a finger, a tap near the box's bottom edits one of the last lines…
        for _ in 0..<2 { composer(app).swipeUp(velocity: .slow) }
        sleep(1)
        composer(app).coordinate(withNormalizedOffset: CGVector(dx: 0.9, dy: 0.85)).tap()
        sleep(1)
        app.typeText("END")
        sleep(1)
        shot("11-scrolled-down")
        XCTAssertGreaterThanOrEqual(line(of: "END", in: app), 10, "the box scrolled down under the finger")

        // …and scrolled back to the start, a tap near its top edits one of the first.
        for _ in 0..<2 { composer(app).swipeDown(velocity: .slow) }
        sleep(1)
        composer(app).coordinate(withNormalizedOffset: CGVector(dx: 0.9, dy: 0.15)).tap()
        sleep(1)
        app.typeText("BACK")
        sleep(1)
        shot("11-scrolled-up")
        XCTAssertLessThanOrEqual(line(of: "BACK", in: app), 3, "the box scrolled back up under the finger")
    }

    /// 12. A question the agent asked without stopping: its own card in the chat, a badge on its row, answered with Send
    /// while the session keeps working (sc-10287).
    func test12AnswersAQuestionThatDoesntBlock() {
        let list = XCUIApplication()
        list.launchArguments = ["-demo", "-plain", "-demoExtras"]
        list.launch()
        XCTAssertTrue(element(list, containing: "Has a question for you").waitForExistence(timeout: 15), "the badge on docs' row")
        shot("12-list")
        list.terminate()

        let app = launch("docs-1@server")
        XCTAssertTrue(element(app, containing: "Before I publish the install guide").waitForExistence(timeout: 10), "the question's card")
        XCTAssertTrue(element(app, containing: "Recommended").exists, "the recommended option marked")
        shot("12-card")
        element(app, containing: "Everything on a Mac").tap()
        let words = element(app, containing: "Your answer")
        XCTAssertTrue(words.waitForExistence(timeout: 5), "the field for words")
        words.tap()
        app.typeText("Pricing")
        sleep(1)
        shot("12-filled")
        let send = app.descendants(matching: .any).matching(NSPredicate(format: "label == 'Send'")).firstMatch
        XCTAssertTrue(send.waitForExistence(timeout: 5), "Send")
        send.tap()
        XCTAssertTrue(element(app, containing: "The quick start leads with the Mac").waitForExistence(timeout: 15), "the agent has the answer")
        XCTAssertTrue(element(app, containing: "Before I publish the install guide").waitForNonExistence(timeout: 15), "the card goes once it's answered")
        shot("12-answered")
    }

    /// 13. Every question waiting across the fleet is one row away on Sessions, and answered from there (sc-10287).
    func test13AnswersFromTheFleetsQuestions() {
        let app = XCUIApplication()
        app.launchArguments = ["-demo", "-plain", "-demoExtras"]
        app.launch()
        let row = app.descendants(matching: .any).matching(NSPredicate(format: "label BEGINSWITH 'Questions'")).firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 15), "the Questions row while one waits")
        shot("13-list")
        row.tap()
        XCTAssertTrue(element(app, containing: "Before I publish the install guide").waitForExistence(timeout: 10), "the question's card")
        XCTAssertTrue(element(app, containing: "docs").exists, "its session's name")
        shot("13-questions")
        element(app, containing: "A VPS").tap()
        let words = element(app, containing: "Your answer")
        XCTAssertTrue(words.waitForExistence(timeout: 5), "the field for words")
        words.tap()
        // A freshly erased simulator's keyboard opens on its slide-to-type tip, over the card.
        let tip = app.buttons["Continue"]
        if tip.waitForExistence(timeout: 2) { tip.tap() }
        // Return starts a new line in the box; it doesn't send.
        app.typeText("Nothing\nyet")
        let typed = app.descendants(matching: .any).matching(NSPredicate(format: "value CONTAINS %@", "Nothing\nyet")).firstMatch
        XCTAssertTrue(typed.waitForExistence(timeout: 5), "two lines in the box")
        shot("13-two-lines")
        // A tap outside puts the keyboard away.
        element(app, containing: "Before I publish the install guide").tap()
        let send = app.descendants(matching: .any).matching(NSPredicate(format: "label == 'Send'")).firstMatch
        XCTAssertTrue(send.waitForExistence(timeout: 5), "Send")
        send.tap()
        XCTAssertTrue(element(app, containing: "All caught up").waitForExistence(timeout: 15), "the card goes once it's answered")
        shot("13-answered")
        let back = app.descendants(matching: .any)["Back"].firstMatch
        XCTAssertTrue(back.waitForExistence(timeout: 5), "the bar's Back")
        back.tap()
        XCTAssertTrue(row.waitForNonExistence(timeout: 10), "no Questions row once none waits")
    }

    /// 14. New Session says which machines a team reads (sc-10260): the studio is the design team's.
    func test14NewSessionSaysWhichMachinesAreShared() {
        let app = XCUIApplication()
        app.launchArguments = ["-demo", "-plain", "-demoPage", "new"]
        app.launch()
        let machine = app.descendants(matching: .any).matching(NSPredicate(format: "label == 'Machine'")).firstMatch
        XCTAssertTrue(machine.waitForExistence(timeout: 15), "the Machine row")
        XCTAssertFalse(element(app, containing: "Shared with").exists, "nothing said on Sam's own server")
        shot("14-own")
        // The menu opens from the row's value, at its trailing end.
        let row = machine.frame
        app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: app.frame.maxX - 50, dy: row.midY)).tap()
        sleep(1)
        shot("14-menu")
        let studio = element(app, containing: "studio (full, shared)")
        XCTAssertTrue(studio.waitForExistence(timeout: 5), "the studio's entry says it's shared")
        studio.tap()
        XCTAssertTrue(element(app, containing: "Shared with design").waitForExistence(timeout: 5), "the footer says who reads it")
        shot("14-shared")
    }

    /// 15. A secret sent to the session's machine from its menu (sc-10401): name, secret and variable, then Send, and the
    /// sheet closes. The made-up fleet's sender stands in for the sign-in service, Face ID and the node.
    func test15SendsASecretToTheMachine() {
        let app = launch()
        let more = app.descendants(matching: .any)["More"].firstMatch
        XCTAssertTrue(more.waitForExistence(timeout: 5), "the session's menu")
        more.tap()
        let item = element(app, containing: "Send a secret")
        XCTAssertTrue(item.waitForExistence(timeout: 5), "Send a secret in the menu")
        item.tap()
        XCTAssertTrue(element(app, containing: "To server").waitForExistence(timeout: 5), "the sheet names the machine")
        let send = app.descendants(matching: .any).matching(NSPredicate(format: "label == 'Send'")).firstMatch
        XCTAssertFalse(send.isEnabled, "nothing to send yet")
        app.descendants(matching: .any).matching(NSPredicate(format: "label == 'Name'")).firstMatch.tap()
        let tip = app.buttons["Continue"]
        if tip.waitForExistence(timeout: 2) { tip.tap() }
        app.typeText("github")
        app.descendants(matching: .any).matching(NSPredicate(format: "label == 'Secret'")).firstMatch.tap()
        app.typeText("ghp_made_up")
        app.descendants(matching: .any).matching(NSPredicate(format: "label == 'GITHUB_TOKEN'")).firstMatch.tap()
        app.typeText("github_token")
        XCTAssertFalse(element(app, containing: "ghp_made_up").exists, "the secret isn't shown")
        XCTAssertTrue(app.descendants(matching: .any).matching(NSPredicate(format: "value == 'GITHUB_TOKEN'")).firstMatch.exists, "the variable in capitals")
        shot("15-typed")
        send.tap()
        shot("15-sending")
        // Once the machine has it the sheet closes by itself: the chat shows it arrived (sc-10610).
        XCTAssertTrue(element(app, containing: "To server").waitForNonExistence(timeout: 10), "the sheet closes once it's sent")
        shot("15-sent")
    }

    /// 16. The first tap into the message box puts the cursor there, so what's typed next goes in, and so does a tap after
    /// the keyboard was hidden (sc-10513: the keyboard came up with no cursor, and typing did nothing).
    func test16TheFirstTapTypes() {
        for round in 0..<4 {
            let app = launch()
            spot(app).tap()
            XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 5), "round \(round): the keyboard")
            shot("16-round\(round)-tapped")
            app.typeText("first\(round)")
            XCTAssertTrue(typed(app).contains("first\(round)"), "round \(round): typed after the first tap, not \"\(typed(app))\"")
            // A tap on a blank spot of the conversation hides the keyboard; the next tap types again.
            app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.3)).tap()
            sleep(1)
            spot(app).tap()
            XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 5), "round \(round): the keyboard again")
            app.typeText(" again")
            XCTAssertTrue(typed(app).contains("first\(round) again"), "round \(round): typed after the second tap, not \"\(typed(app))\"")
            app.terminate()
        }
    }

    /// 17. A question at the bottom of the chat folds to one line, the chat goes on, and it opens again (sc-10514).
    func test17FoldsAQuestionToAnswerLater() {
        let app = launch("docs-1@server")
        XCTAssertTrue(element(app, containing: "Before I publish the install guide").waitForExistence(timeout: 10), "the question's card")
        let fold = app.descendants(matching: .any).matching(NSPredicate(format: "label == 'Fold the question'")).firstMatch
        XCTAssertTrue(fold.waitForExistence(timeout: 5), "the fold button")
        fold.tap()
        XCTAssertTrue(element(app, containing: "Everything on a Mac").waitForNonExistence(timeout: 5), "its options folded away")
        XCTAssertTrue(element(app, containing: "Before I publish the install guide").exists, "its one line stays")
        spot(app).tap()
        app.typeText("Meanwhile")
        sleep(1)
        shot("17-folded")
        XCTAssertTrue(typed(app).contains("Meanwhile"), "the message box types while it's folded")
        let show = app.descendants(matching: .any).matching(NSPredicate(format: "label == 'Show the question'")).firstMatch
        XCTAssertTrue(show.exists, "the button that opens it")
        show.tap()
        XCTAssertTrue(element(app, containing: "Everything on a Mac").waitForExistence(timeout: 5), "its options back")
        shot("17-open")
    }

    /// 18. A paste that would take the message past 10,000 characters goes as a .txt file, never cut short (sc-10555).
    func test18ALongPasteGoesAsAFile() {
        let line = String(repeating: "made-up log line ", count: 5) + "\n"
        UIPasteboard.general.string = String(String(repeating: line, count: 300).prefix(23410))
        let app = launch()
        let at = spot(app)
        at.tap()
        sleep(1)
        paste(app, at: at)
        XCTAssertTrue(element(app, containing: "Your paste of 23,410 characters is attached as pasted-text-").waitForExistence(timeout: 10), "said above the box")
        XCTAssertTrue(element(app, containing: ".txt").exists, "the file on the message")
        shot("18-pasted")
        XCTAssertFalse(typed(app).contains("made-up log line"), "nothing of it in the box: \"\(typed(app).prefix(120))\"")
        app.typeText("see the log")
        XCTAssertTrue(element(app, containing: "Your paste of").waitForNonExistence(timeout: 5), "gone at the next edit")
    }

    /// 19. Near the limit the count shows; past it, the message can go as a file (sc-10555).
    func test19TheCountAndSendAsAFile() {
        UIPasteboard.general.string = String(repeating: "x", count: 9995)
        let app = launch()
        let at = spot(app)
        at.tap()
        sleep(1)
        paste(app, at: at)
        XCTAssertTrue(element(app, containing: "9,995 / 10,000 characters").waitForExistence(timeout: 10), "the count")
        shot("19-count")
        // A short paste past the limit stays in the box. (XCUITest's typing doesn't reach a box this long.)
        UIPasteboard.general.string = " and then"
        paste(app, at: spot(app))
        sleep(2)
        shot("19-typed")
        XCTAssertTrue(element(app, containing: "Over the 10,000-character limit: shorten it, or send it as a file.").waitForExistence(timeout: 5), "past it")
        shot("19-over")
        let button = app.descendants(matching: .any).matching(NSPredicate(format: "label == 'Send as a file'")).firstMatch
        XCTAssertTrue(button.exists, "Send as a file")
        button.tap()
        XCTAssertTrue(element(app, containing: "message-").waitForExistence(timeout: 10), "the message as a file")
        XCTAssertTrue(element(app, containing: "Over the").waitForNonExistence(timeout: 5), "the box empty again")
        shot("19-file")
    }

    /// 20. A machine that refuses it: the sheet says it wasn't sent and why, as an error, and keeps the form to try
    /// again (sc-10610). The made-up fleet refuses a name starting "refused".
    func test20ARefusedSecretSaysWhy() {
        let app = launch()
        let more = app.descendants(matching: .any)["More"].firstMatch
        XCTAssertTrue(more.waitForExistence(timeout: 5), "the session's menu")
        more.tap()
        element(app, containing: "Send a secret").tap()
        app.descendants(matching: .any).matching(NSPredicate(format: "label == 'Name'")).firstMatch.tap()
        let tip = app.buttons["Continue"]
        if tip.waitForExistence(timeout: 2) { tip.tap() }
        app.typeText("refused-token")
        app.descendants(matching: .any).matching(NSPredicate(format: "label == 'Secret'")).firstMatch.tap()
        app.typeText("made_up")
        app.descendants(matching: .any).matching(NSPredicate(format: "label == 'Send'")).firstMatch.tap()
        XCTAssertTrue(element(app, containing: "Not sent: server's keys at the sign-in service aren't signed by its key.").waitForExistence(timeout: 10), "the refusal")
        shot("20-refused")
        XCTAssertTrue(app.descendants(matching: .any).matching(NSPredicate(format: "label == 'Send'")).firstMatch.isEnabled, "the form, to try again")
    }
    /// 21. The session's menu moves it to another model (sc-10673): the model it's on, the ones on offer with the
    /// current one ticked, the change, and a refusal in the fleet's words. The made-up fleet refuses Haiku.
    func test21MovesTheSessionToAnotherModel() {
        let app = launch()
        let more = app.descendants(matching: .any)["More"].firstMatch
        XCTAssertTrue(more.waitForExistence(timeout: 5), "the session's menu")
        more.tap()
        let item = element(app, containing: "Model: Opus 5.5")
        XCTAssertTrue(item.waitForExistence(timeout: 5), "the menu says the model it's on")
        shot("21-menu")
        item.tap()
        let fable = element(app, containing: "Fable 5.2")
        XCTAssertTrue(fable.waitForExistence(timeout: 5), "the models on offer")
        shot("21-models")
        fable.tap()
        XCTAssertTrue(element(app, containing: "Now on Fable 5.2").waitForExistence(timeout: 10), "it says the model it's on now")
        shot("21-changed")
        more.tap()
        let now = element(app, containing: "Model: Fable 5.2")
        XCTAssertTrue(now.waitForExistence(timeout: 5), "the menu follows the change")
        now.tap()
        let haiku = element(app, containing: "Haiku 5.5")
        XCTAssertTrue(haiku.waitForExistence(timeout: 5))
        haiku.tap()
        XCTAssertTrue(element(app, containing: "waiting on a prompt").waitForExistence(timeout: 10), "a refusal says why")
        shot("21-refused")
    }

    func test22RunsASlashCommand() {
        let app = launch()
        let more = app.descendants(matching: .any)["More"].firstMatch
        XCTAssertTrue(more.waitForExistence(timeout: 5), "the session's menu")
        more.tap()
        let commands = element(app, containing: "Commands")
        XCTAssertTrue(commands.waitForExistence(timeout: 5), "the menu offers its commands")
        commands.tap()
        let compact = element(app, containing: "/compact")
        XCTAssertTrue(compact.waitForExistence(timeout: 5), "the commands it takes")
        shot("22-commands")
        compact.tap()
        XCTAssertTrue(element(app, containing: "Sent /compact").waitForExistence(timeout: 10), "it says the command went")
        shot("22-sent")
        more.tap()
        element(app, containing: "Commands").tap()
        let clear = element(app, containing: "/clear")
        XCTAssertTrue(clear.waitForExistence(timeout: 5))
        clear.tap()
        // /clear throws the conversation away, so it asks first.
        XCTAssertTrue(element(app, containing: "Clear onboarding's conversation?").waitForExistence(timeout: 5), "it asks before clearing")
        shot("22-confirm")
        app.buttons["Clear"].firstMatch.tap()
        XCTAssertTrue(element(app, containing: "waiting on a prompt").waitForExistence(timeout: 10), "a refusal says why")
        shot("22-refused")
    }

    /// 23. A question with one pick answers on a tap (sc-12398): its choices are buttons, Send answer waits for typed
    /// words, and the tapped choice sends it, in Needs you and in the chat alike.
    func test23AnswersAChoiceOnATap() {
        let app = XCUIApplication()
        app.launchArguments = ["-demo", "-plain", "-demoExtras", "-demoForm", "one", "-demoPage", "todo:form:server:docs-1:f-1"]
        app.launch()
        let publish = element(app, containing: "Publish it")
        XCTAssertTrue(publish.waitForExistence(timeout: 15), "the choice, a button")
        XCTAssertFalse(element(app, containing: "Send answer").exists, "no Send answer before there are words")
        let words = element(app, containing: "Or write your own")
        words.tap()
        let tip = app.buttons["Continue"]
        if tip.waitForExistence(timeout: 2) { tip.tap() }
        app.typeText("Soon")
        XCTAssertTrue(element(app, containing: "Send answer").waitForExistence(timeout: 5), "Send answer for typed words")
        shot("23-words")
        // A tap outside puts the keyboard away; then the choice answers, whatever was typed.
        element(app, containing: "Publish the install guide now?").tap()
        publish.tap()
        XCTAssertTrue(element(app, containing: "Publish the install guide now?").waitForNonExistence(timeout: 15), "it leaves once it's taken")
        shot("23-answered")
        app.terminate()

        let chat = launch("docs-1@server", ["-demoForm", "one"])
        let wait = element(chat, containing: "Wait for the screenshots")
        XCTAssertTrue(wait.waitForExistence(timeout: 10), "the card's choice, a button")
        XCTAssertFalse(chat.descendants(matching: .any).matching(NSPredicate(format: "label == 'Send'")).firstMatch.exists, "no Send before there are words")
        shot("23-card")
        wait.tap()
        XCTAssertTrue(element(chat, containing: "Publish the install guide now?").waitForNonExistence(timeout: 15), "the card goes once it's answered")
    }
}
