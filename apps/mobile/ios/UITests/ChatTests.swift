import XCTest

/// The conversation screen, driven in the simulator against the made-up fleet (`-demo`).
final class ChatTests: XCTestCase {
    private var app: XCUIApplication!

    override func setUp() {
        continueAfterFailure = false
        app = XCUIApplication()
        app.launchArguments = ["-demo"]
        app.launch()
        guard !name.contains("Working"), !name.contains("TakesPictures") else { return }
        open("planning")
        XCTAssertTrue(text("Answer 150.").waitForExistence(timeout: 10), "the conversation didn't open at its end")
    }

    private func open(_ name: String) {
        let session = app.staticTexts[name]
        XCTAssertTrue(session.waitForExistence(timeout: 15), "the sessions list never showed")
        session.tap()
    }

    func testSaidToAWorkingSessionItWaitsWithSendNowFromTheStart() {
        open("docs")
        XCTAssertTrue(text("Reading the current guide").waitForExistence(timeout: 10))
        field.tap()
        field.typeText("Add a section on proxies")
        app.buttons["Send"].tap()
        // Before the say has even been answered (the made-up fleet takes 3 seconds over it).
        XCTAssertTrue(text("Queued: Add a section on proxies").waitForExistence(timeout: 1), "not drawn as waiting at once")
        let now = app.buttons["Send now"]
        XCTAssertTrue(now.waitForExistence(timeout: 1), "Send now came later than the message")
        now.tap()
        XCTAssertTrue(text("Queued: Add a section on proxies").waitForNonExistence(timeout: 8), "it stayed waiting after Send now")
        XCTAssertTrue(text("Add a section on proxies").exists, "the message went missing")
        XCTAssertFalse(text("It can't take it").exists)
    }

    private func text(_ part: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", part)).firstMatch
    }

    private var field: XCUIElement { app.textViews.firstMatch }
    private var latest: XCUIElement { app.buttons["Latest message"] }

    private func onScreen(_ element: XCUIElement) -> Bool {
        element.exists && app.windows.firstMatch.frame.intersects(element.frame) && element.frame.height > 0
    }

    func testSendingEmptiesTheBoxAndShowsTheMessageAtOnce() {
        field.tap()
        field.typeText("Is the cache warm?")
        app.buttons["Send"].tap()
        XCTAssertEqual(field.value as? String ?? "", "", "the sent text stayed in the box")
        XCTAssertTrue(text("Is the cache warm?").waitForExistence(timeout: 1), "the sent message wasn't shown at once")
        // The session was idle: the message is never drawn as waiting, even once the session starts working on it.
        for _ in 0..<6 {
            XCTAssertFalse(text("Queued: Is the cache warm?").exists, "said to an idle session, it was drawn as waiting")
            XCTAssertFalse(app.buttons["Send now"].exists)
        }
        XCTAssertTrue(text("Done. You said: Is the cache warm?").waitForExistence(timeout: 6), "the answer never showed")
        XCTAssertEqual(field.value as? String ?? "", "", "the sent text came back into the box")
    }

    func testATapAnywhereInOrJustUnderTheMessageBoxStartsTyping() {
        let keyboard = app.keyboards.firstMatch
        // The box's lower edge, its left padding, and the strip just under it.
        for (dx, dy) in [(0.5, 0.97), (0.02, 0.4), (0.5, 1.12)] {
            field.coordinate(withNormalizedOffset: CGVector(dx: dx, dy: dy)).tap()
            XCTAssertTrue(keyboard.waitForExistence(timeout: 3), "a tap at \(dx), \(dy) of the box didn't start typing")
            // On a message's words, where there's nothing to press.
            text("Answer 150.").tap()
            XCTAssertTrue(keyboard.waitForNonExistence(timeout: 3))
            // Past the keyboard's own settling: a tap straight after it goes is a different question.
            sleep(1)
        }
    }

    func testALongLineWrapsInsideTheMessageBox() {
        field.tap()
        let one = field.frame
        field.typeText("These words go on for a good deal longer than one line of the message box can hold, so they wrap.")
        let grown = field.frame
        XCTAssertEqual(grown.width, one.width, accuracy: 1, "the box changed width as the words were typed")
        XCTAssertGreaterThan(grown.height, one.height + 10, "the box didn't grow a line: the words ran out of it")
        XCTAssertLessThan(grown.maxX, app.buttons["Send"].frame.minX, "the box runs under the Send button")
    }

    func testTheMessageBoxGrowsWithItsLinesAndThenScrollsInsideItself() {
        field.tap()
        let one = field.frame
        field.typeText("first\n\n")
        let three = field.frame
        XCTAssertGreaterThan(three.height, one.height + 30, "two returns didn't make room for the cursor's line")
        field.typeText("a\nb\nc\nd\ne\nf\ng\nh\nlast line")
        let full = field.frame
        // Six lines at most, and all of it above the keyboard with the Send button still beside it.
        XCTAssertLessThan(full.height, one.height * 7, "the box kept growing past six lines")
        XCTAssertLessThanOrEqual(full.maxY, app.keyboards.firstMatch.frame.minY, "the box reaches under the keyboard")
        XCTAssertEqual(full.maxY, three.maxY, accuracy: 1, "the box's lower edge moved as it grew")
        XCTAssertTrue(app.buttons["Send"].isHittable)
    }

    func testASubagentsConversationIsShownWhenItIsChosen() {
        app.navigationBars.buttons.firstMatch.tap()
        text("docs").tap()
        // A message first: the list has been sent back to the end once already when the subagent's opens.
        field.tap()
        field.typeText("Add a section on proxies")
        app.buttons["Send"].tap()
        let bar = app.buttons.containing(NSPredicate(format: "label CONTAINS %@", "subagent")).firstMatch
        XCTAssertTrue(bar.waitForExistence(timeout: 5), "no bar for the running subagent")
        bar.tap()
        app.buttons.containing(NSPredicate(format: "label CONTAINS %@", "Check the links")).firstMatch.tap()
        let last = app.staticTexts.containing(NSPredicate(format: "label CONTAINS %@", "Link 40 of the guide")).firstMatch
        XCTAssertTrue(last.waitForExistence(timeout: 6), "the subagent's newest message isn't there")
        sleep(1)
        XCTAssertTrue(last.isHittable, "the subagent's conversation is there but nothing of it is on screen")
    }

    func testTypingInTheSearchBoxNarrowsTheSessionsByName() {
        app.navigationBars.buttons.firstMatch.tap()
        let search = app.textFields["Search"]
        XCTAssertTrue(search.waitForExistence(timeout: 3), "no search box on Sessions")
        search.tap()
        XCTAssertFalse(text("Need you").exists, "the counts are still shown while searching")
        search.typeText("BILL")
        XCTAssertTrue(text("billing").waitForExistence(timeout: 2))
        XCTAssertFalse(app.staticTexts["planning"].exists, "a session that doesn't match is still listed")
        app.buttons["Clear text"].tap()
        XCTAssertTrue(app.staticTexts["planning"].waitForExistence(timeout: 2), "clearing the box didn't bring the list back")
        // Too short to search the transcripts with: nothing to show.
        search.typeText("zz")
        XCTAssertTrue(text("No Results").waitForExistence(timeout: 2))
        app.buttons["Cancel"].tap()
        XCTAssertTrue(text("Need you").waitForExistence(timeout: 2), "Cancel didn't bring the whole list back")
        XCTAssertFalse(app.keyboards.firstMatch.exists)
    }

    func testTheSearchBoxFindsWhatTheSessionsSaidAndOpensWhereItWasSaid() {
        app.navigationBars.buttons.firstMatch.tap()
        let search = app.textFields["Search"]
        XCTAssertTrue(search.waitForExistence(timeout: 3), "no search box on Sessions")
        search.tap()
        // Asked for, never as it's typed.
        search.typeText("doubled rows")
        XCTAssertTrue(app.buttons["Search transcripts"].waitForExistence(timeout: 2), "no way to search the transcripts")
        search.typeText("\n")
        XCTAssertTrue(text("Not searched: laptop (offline).").waitForExistence(timeout: 5), "a node that wasn't searched isn't named")
        let hits = app.buttons.matching(NSPredicate(format: "label CONTAINS[c] %@", "explains the doubled rows"))
        XCTAssertTrue(hits.firstMatch.waitForExistence(timeout: 2), "no hit for words an answer has")
        XCTAssertEqual(hits.count, 3, "more than three hits from one session")
        // The second newest: some way up the conversation.
        hits.element(boundBy: 1).tap()
        XCTAssertTrue(text("That explains the doubled rows you saw.").waitForExistence(timeout: 10), "the hit didn't open its session")
        XCTAssertTrue(app.buttons["Latest message"].waitForExistence(timeout: 3), "the conversation isn't left where the hit is")
    }

    func testCompactSizeFitsMoreSessionsOnTheScreen() {
        app.navigationBars.buttons.firstMatch.tap()
        func gap() -> CGFloat { app.staticTexts["docs"].frame.minY - app.staticTexts["billing"].frame.minY }
        XCTAssertTrue(app.staticTexts["billing"].waitForExistence(timeout: 3))
        let regular = gap()
        app.tabBars.buttons["Settings"].tap()
        app.buttons.containing(NSPredicate(format: "label CONTAINS %@", "Interface size")).firstMatch.tap()
        app.buttons["Compact"].tap()
        app.tabBars.buttons["Sessions"].tap()
        XCTAssertTrue(app.staticTexts["billing"].waitForExistence(timeout: 3))
        // Regular shows ten rows where compact shows about thirteen.
        XCTAssertLessThan(gap(), regular * 0.8, "compact rows are \(gap()) apart, regular \(regular)")
    }

    func testAWaitingMessageCanBeTakenBackAndChanged() {
        app.navigationBars.buttons.firstMatch.tap()
        text("docs").tap()
        field.tap()
        field.typeText("Add a section on proxies")
        app.buttons["Send"].tap()
        // Delivered and waiting in the session's queue.
        sleep(5)
        let waiting = text("Queued: Add a section on proxies")
        XCTAssertTrue(waiting.exists)
        waiting.press(forDuration: 1.0)
        app.buttons["Edit"].tap()
        XCTAssertTrue(waiting.waitForNonExistence(timeout: 5), "the message still waits after Edit")
        XCTAssertEqual(field.value as? String, "Add a section on proxies")
    }

    func testAnIconFromTheSetGoesOnEverySessionWhoseNameMatches() {
        app.navigationBars.buttons.firstMatch.tap()
        XCTAssertTrue(app.staticTexts["billing"].waitForExistence(timeout: 3))
        app.staticTexts["billing"].press(forDuration: 1.0)
        app.buttons["Icon"].tap()
        let search = app.textFields["Search icons"]
        XCTAssertTrue(search.waitForExistence(timeout: 15))
        search.tap()
        search.typeText("rocket")
        let rocket = app.buttons["rocket"]
        XCTAssertTrue(rocket.waitForExistence(timeout: 3), "searching the set for rocket found nothing")
        rocket.tap()
        app.swipeUp()
        app.switches["Apply to others"].switches.firstMatch.tap()
        let contains = app.textFields["Name contains"]
        contains.tap()
        contains.typeText("o")
        XCTAssertTrue(text("sessions").waitForExistence(timeout: 2))
        app.buttons["Save"].tap()
        // billing has it, and so has every other session with an o in its name; planning has none.
        func gap(_ name: String) -> CGFloat { app.staticTexts[name].frame.minX }
        XCTAssertTrue(app.staticTexts["planning"].waitForExistence(timeout: 3))
        sleep(1)
        XCTAssertGreaterThan(gap("billing"), gap("planning") + 30, "billing's row has no icon")
        XCTAssertGreaterThan(gap("docs"), gap("planning") + 30, "the icon didn't go on docs, whose name matches")
    }

    func testARuleGivesItsIconToSessionsByNameAndIconsCanBeTurnedOff() {
        app.navigationBars.buttons.firstMatch.tap()
        func gap(_ name: String) -> CGFloat { app.staticTexts[name].frame.minX }
        XCTAssertTrue(app.staticTexts["billing"].waitForExistence(timeout: 3))
        app.tabBars.buttons["Settings"].tap()
        app.buttons["Icons"].tap()
        app.buttons["New rule"].tap()
        let name = app.textFields["Text"]
        XCTAssertTrue(name.waitForExistence(timeout: 3))
        name.tap()
        name.typeText("BILL")
        app.buttons.containing(NSPredicate(format: "label BEGINSWITH %@", "Icon")).firstMatch.tap()
        let rocket = app.buttons["rocket"]
        XCTAssertTrue(rocket.waitForExistence(timeout: 3))
        rocket.tap()
        app.buttons["Save"].firstMatch.tap()
        XCTAssertTrue(text("1 session").waitForExistence(timeout: 3), "the rule doesn't say how many sessions it matches")
        app.buttons["Save"].firstMatch.tap()
        XCTAssertTrue(text("Starts with “BILL”").waitForExistence(timeout: 3))
        app.tabBars.buttons["Sessions"].tap()
        XCTAssertTrue(app.staticTexts["billing"].waitForExistence(timeout: 3))
        XCTAssertGreaterThan(gap("billing"), gap("planning") + 30, "the rule's icon isn't on billing")
        app.tabBars.buttons["Settings"].tap()
        app.switches["Show icons"].switches.firstMatch.tap()
        app.tabBars.buttons["Sessions"].tap()
        XCTAssertTrue(app.staticTexts["billing"].waitForExistence(timeout: 3))
        XCTAssertEqual(gap("billing"), gap("planning"), accuracy: 1, "an icon is still drawn with icons turned off")
    }

    func testPicturesAreNotOfferedForASessionOnAnOlderNode() {
        XCTAssertTrue(app.buttons["Add a picture"].waitForExistence(timeout: 3))
        app.navigationBars.buttons.firstMatch.tap()
        // On studio, whose node is 0.4.13.
        let row = text("search")
        for _ in 0..<4 where !(row.exists && row.isHittable) { app.swipeUp() }
        row.tap()
        XCTAssertTrue(field.waitForExistence(timeout: 3))
        XCTAssertFalse(app.buttons["Add a picture"].exists, "pictures are offered for a node that would refuse them")
    }

    func testSomeoneWithNoFleetCanLookAroundTheDemoFleet() {
        // As installed from the store: no launch argument, nothing signed in.
        app.terminate()
        app.launchArguments = ["-fresh"]
        app.launch()
        let demo = app.buttons["Look around a demo fleet"]
        XCTAssertTrue(demo.waitForExistence(timeout: 10), "the sign-in screen doesn't offer the demo fleet")
        demo.tap()
        XCTAssertTrue(app.staticTexts["planning"].waitForExistence(timeout: 15), "the demo fleet's sessions never showed")
        app.staticTexts["planning"].tap()
        XCTAssertTrue(text("Why do some rows show twice?").waitForExistence(timeout: 10), "its conversation didn't open")
    }

    /// Pictures of the app, light and dark, from the made-up fleet at its fixed moment (`-frozen`), for VisualCI and
    /// from there the website and the App Store listing (.github/workflows/ios-screenshots.yml). Runs only when told
    /// where to put them (`TEST_RUNNER_SHOTS=<folder>`). Each is `<screen>-<light|dark>.png`.
    func testTakesPicturesOfTheApp() throws {
        guard let folder = ProcessInfo.processInfo.environment["SHOTS"] else { throw XCTSkip("no folder for pictures") }
        try FileManager.default.createDirectory(atPath: folder, withIntermediateDirectories: true)
        for theme in ["light", "dark"] { try takePictures(into: folder, theme: theme) }
    }

    private func takePictures(into folder: String, theme: String) throws {
        func shot(_ name: String) throws {
            // A beat for scrolling and transitions to settle.
            Thread.sleep(forTimeInterval: 1.2)
            let file = URL(fileURLWithPath: folder).appendingPathComponent("\(name)-\(theme).png")
            try XCUIScreen.main.screenshot().pngRepresentation.write(to: file)
        }
        let base = ["-demo", "-plain", "-frozen", "-demoTheme", theme, "-AppleLanguages", "(en)", "-AppleLocale", "en_US"]
        app.launchEnvironment["TZ"] = "America/Los_Angeles"
        // The first run (sc-11014): the sign-in screen as just installed, then a fleet of one computer and no sessions.
        app.terminate()
        app.launchArguments = base + ["-fresh"]
        app.launch()
        XCTAssertTrue(app.buttons["Look around a demo fleet"].waitForExistence(timeout: 10))
        try shot("signin")
        app.terminate()
        app.launchArguments = base + ["-demoFleet", "one"]
        app.launch()
        XCTAssertTrue(text("Your sessions show up here").waitForExistence(timeout: 10))
        try shot("first-sessions")
        app.tabBars.buttons["Machines"].tap()
        XCTAssertTrue(text("laptop").waitForExistence(timeout: 5))
        try shot("first-machines")
        // The conversation as someone looking around sees it, without the numbers the tests find their place by, in
        // one language and time zone so the times read the same on every Mac.
        app.terminate()
        app.launchArguments = base
        app.launch()
        open("planning")
        XCTAssertTrue(text("Why do some rows show twice?").waitForExistence(timeout: 10))
        try shot("conversation")
        app.navigationBars.buttons.firstMatch.tap()
        XCTAssertTrue(text("Paused for usage until").waitForExistence(timeout: 5), "a session paused for usage doesn't say so")
        try shot("sessions")
        let search = app.textFields["Search"]
        search.tap()
        search.typeText("build\n")
        XCTAssertTrue(text("Not searched").waitForExistence(timeout: 5))
        try shot("search")
        app.buttons["Cancel"].tap()
        app.tabBars.buttons["Machines"].tap()
        try shot("machines")
        // The Usage tab comes once the fleet's accounts are read (two in the made-up fleet).
        XCTAssertTrue(app.tabBars.buttons["Usage"].waitForExistence(timeout: 5))
        app.tabBars.buttons["Usage"].tap()
        try shot("usage")
        app.tabBars.buttons["Settings"].tap()
        try shot("settings")
        app.staticTexts["Approve from this phone"].tap()
        app.buttons["Set up"].tap()
        XCTAssertTrue(app.buttons["Remove from this phone"].waitForExistence(timeout: 8))
        let tab = app.tabBars.buttons["Approvals"]
        XCTAssertTrue(tab.waitForExistence(timeout: 5))
        tab.tap()
        let row = text("release on studio wants to call")
        XCTAssertTrue(row.waitForExistence(timeout: 8))
        row.tap()
        XCTAssertTrue(text("For 10 minutes").waitForExistence(timeout: 5))
        try shot("approval")
        app.navigationBars.buttons.firstMatch.tap()
        let proposal = text("docs on server proposes")
        XCTAssertTrue(proposal.waitForExistence(timeout: 8))
        proposal.tap()
        XCTAssertTrue(app.descendants(matching: .any)["approval.reason"].waitForExistence(timeout: 5))
        try shot("proposal")
        // A lone step's "Can't do it yet" opened and a note typed (sc-11467): the box takes the keyboard as it opens.
        // Last, so a step here that fails costs no other picture.
        app.terminate()
        app.launchArguments = base + ["-demoExtras", "-demoForm", "step"]
        app.launch()
        open("docs")
        let cant = text("Can't do it yet")
        XCTAssertTrue(cant.waitForExistence(timeout: 15), "the step's \"Can't do it yet\" isn't shown")
        cant.tap()
        XCTAssertTrue(text("tell the agent why").waitForExistence(timeout: 5), "the step's note didn't open")
        app.typeText("The hosting console is down for maintenance until noon.")
        try shot("step-note")
    }

    func testThePhoneIsSetUpToApproveAndApprovesWhatAnAgentWaitsOn() {
        app.navigationBars.buttons.firstMatch.tap()
        XCTAssertFalse(app.tabBars.buttons["Approvals"].exists, "an Approvals tab before the phone can approve anything")
        app.tabBars.buttons["Settings"].tap()
        app.staticTexts["Approve from this phone"].tap()
        app.buttons["Set up"].tap()
        XCTAssertTrue(app.buttons["Remove from this phone"].waitForExistence(timeout: 8), "the phone's key wasn't set up")
        // The person's other approving devices are listed, and one can be taken away from here.
        let mac = text("Studio Mac")
        XCTAssertTrue(mac.waitForExistence(timeout: 8), "the other approving device isn't listed")
        mac.swipeLeft()
        app.buttons["Remove"].firstMatch.tap()
        let sure = app.sheets.buttons["Remove"].exists ? app.sheets.buttons["Remove"] : app.buttons["Remove"].firstMatch
        XCTAssertTrue(sure.waitForExistence(timeout: 4))
        sure.tap()
        XCTAssertTrue(mac.waitForNonExistence(timeout: 8), "the removed device is still listed")
        let tab = app.tabBars.buttons["Approvals"]
        XCTAssertTrue(tab.waitForExistence(timeout: 5), "no Approvals tab once the phone can approve")
        tab.tap()
        let row = text("release on studio wants to call")
        XCTAssertTrue(row.waitForExistence(timeout: 8), "the waiting request isn't listed")
        row.tap()
        // The whole request, as the fleet holds it: the target, how long it holds, and the agent's own words.
        XCTAssertTrue(text("For 10 minutes").waitForExistence(timeout: 5))
        XCTAssertTrue(text("Publishing this week's release.").exists && text("op://infra/registry/password").exists)
        app.buttons["Approve"].tap()
        // A proposed change to the fleet's instructions: the control plane wrote its detail, so it's Fleetlayer's,
        // and only the agent's one line is its own words.
        let proposal = text("docs on server proposes")
        XCTAssertTrue(proposal.waitForExistence(timeout: 8), "the proposal isn't listed")
        XCTAssertFalse(text("release on studio wants to call").exists, "the request stayed after it was approved")
        proposal.tap()
        XCTAssertTrue(text("FROM FLEETLAYER").waitForExistence(timeout: 5), "a detail Fleetlayer wrote isn't shown as Fleetlayer's")
        XCTAssertTrue(app.descendants(matching: .any)["approval.reason"].exists, "the agent's reason isn't set apart")
        XCTAssertFalse(text("IN ITS OWN WORDS").exists, "a heading over the agent's words: the orange bar marks them")
        XCTAssertTrue(text("Three sessions this week wrote dates").exists, "the agent's reason isn't shown on its own")
        XCTAssertTrue(text("+Write dates as 3 Dec 2026").exists, "the diff isn't shown line for line")
        app.buttons["Approve"].tap()
        XCTAssertTrue(text("Nothing waiting").waitForExistence(timeout: 8), "the proposal stayed after it was approved")
    }

    func testAPermissionPromptShowsItsCommandAndTakesAnAnswer() {
        app.navigationBars.buttons.firstMatch.tap()
        let row = text("deploy")
        for _ in 0..<4 where !row.isHittable { app.swipeUp() }
        row.tap()
        XCTAssertTrue(text("Bash command").waitForExistence(timeout: 4))
        XCTAssertTrue(text("Make the guide's example").exists, "what the command is for isn't shown")
        XCTAssertFalse(text("python3").exists, "the whole command shows before it's asked for")
        text("Bash command").tap()
        XCTAssertTrue(text("python3").waitForExistence(timeout: 2), "the command didn't open")
        app.buttons["Yes"].tap()
        XCTAssertTrue(text("Bash command").waitForNonExistence(timeout: 4), "the prompt stayed after its answer")
    }

    func testTwoFleetsKeepTheirOwnSessionsAndDrafts() {
        app.terminate()
        app.launchArguments += ["-two-fleets"]
        app.launch()
        open("planning")
        // Something typed in the first fleet's session.
        field.tap()
        field.typeText("for the first fleet")
        app.navigationBars.buttons.firstMatch.tap()
        // The other fleet says one of its sessions waits.
        let fleet = app.buttons["Fleet"]
        XCTAssertTrue(fleet.waitForExistence(timeout: 5), "no way to change fleet with two signed in")
        fleet.tap()
        let work = app.buttons["work.invalid · 1 waiting"]
        XCTAssertTrue(work.waitForExistence(timeout: 5), "the other fleet's waiting session isn't counted")
        work.tap()
        XCTAssertTrue(text("payroll").waitForExistence(timeout: 5), "the second fleet's sessions aren't shown")
        XCTAssertFalse(app.staticTexts["planning"].exists, "the first fleet's sessions are still shown")
        // And back: the first fleet's sessions, and what was typed there.
        fleet.tap()
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "demo.invalid")).firstMatch.tap()
        open("planning")
        XCTAssertTrue(field.waitForExistence(timeout: 5))
        XCTAssertEqual(field.value as? String, "for the first fleet", "the draft didn't come back with its fleet")
    }

    func testASessionThatCantBeTypedIntoSaysSoAndCanStillBeStopped() {
        app.navigationBars.buttons.firstMatch.tap()
        let row = app.staticTexts["review"]
        for _ in 0..<4 where !row.isHittable { app.swipeUp() }
        row.tap()
        XCTAssertTrue(text("from its terminal").waitForExistence(timeout: 4), "nothing says it takes no messages")
        XCTAssertFalse(app.textViews.firstMatch.exists, "a message box is offered for a session that takes none")
        XCTAssertFalse(app.buttons["Add a picture"].exists)
        XCTAssertTrue(app.buttons["Stop"].exists, "a working session that can be stopped has no Stop")
    }

    func testClaudeUsageShowsEachAccountsAllowances() {
        app.navigationBars.buttons.firstMatch.tap()
        XCTAssertTrue(app.tabBars.buttons["Usage"].waitForExistence(timeout: 5))
        app.tabBars.buttons["Usage"].tap()
        XCTAssertTrue(text("sam@example.com").waitForExistence(timeout: 4))
        XCTAssertTrue(text("sam.work@example.com").exists)
        XCTAssertTrue(text("63%").exists, "the week's figure isn't shown")
        XCTAssertTrue(text("92%").exists, "a model's figure isn't shown")
        // All the accounts together: what's left, when it runs dry, and the allowance that runs out first.
        XCTAssertTrue(text("31% left").exists, "what's left across the accounts isn't shown")
        XCTAssertTrue(text("Runs dry").exists && text("Back 3 days later").exists, "the forecast isn't shown")
        XCTAssertTrue(text("runs out").exists, "the allowance that runs out before its reset isn't marked")
    }

    func testATapInTheConversationPutsTheKeyboardAway() {
        field.tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 3))
        app.collectionViews.firstMatch.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.2)).tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForNonExistence(timeout: 3), "the keyboard stayed up")
    }

    func testTheButtonGoesAllTheWayToTheNewestMessage() {
        let list = app.collectionViews.firstMatch
        for _ in 0..<4 { list.swipeDown(velocity: .fast) }
        XCTAssertTrue(latest.waitForExistence(timeout: 3), "no button to go back to the newest message")
        XCTAssertFalse(onScreen(text("Answer 150.")))
        latest.tap()
        let end = text("Answer 150.")
        XCTAssertTrue(end.waitForExistence(timeout: 2))
        // The last message ends above the message box, with nothing of it hidden.
        XCTAssertLessThanOrEqual(end.frame.maxY, field.frame.minY, "the list stopped short of its end")
        XCTAssertTrue(latest.waitForNonExistence(timeout: 2), "the button stayed after reaching the end")
    }

    func testSendingWhileScrolledUpGoesBackToTheEnd() {
        let list = app.collectionViews.firstMatch
        for _ in 0..<3 { list.swipeDown(velocity: .fast) }
        XCTAssertTrue(latest.waitForExistence(timeout: 3))
        field.tap()
        field.typeText("Still there?")
        app.buttons["Send"].tap()
        let mine = text("Still there?")
        XCTAssertTrue(mine.waitForExistence(timeout: 2))
        XCTAssertLessThanOrEqual(mine.frame.maxY, field.frame.minY + 1, "the sent message isn't in view")
    }

    func testTheTabsAreHiddenInAConversationAndBackWithTheList() {
        let tab = app.tabBars.buttons["Machines"]
        XCTAssertFalse(tab.exists && tab.isHittable, "the tabs show inside a conversation")
        app.navigationBars.buttons.firstMatch.tap()
        XCTAssertTrue(tab.waitForExistence(timeout: 1) && tab.isHittable, "the tabs came back late")
    }

    func testAPictureGoesWithAMessage() {
        app.buttons["Add a picture"].tap()
        app.buttons["Photo Library"].tap()
        let photo = app.otherElements["photos_layout"].images.firstMatch
        XCTAssertTrue(photo.waitForExistence(timeout: 10), "the photo library never showed")
        // The system's picker, by where things are in it: the first photo of the grid, then the tick that finishes.
        let window = app.windows.firstMatch
        window.coordinate(withNormalizedOffset: CGVector(dx: 0.17, dy: 0.47)).tap()
        window.coordinate(withNormalizedOffset: CGVector(dx: 0.9, dy: 0.165)).tap()
        XCTAssertTrue(app.buttons["Remove picture"].waitForExistence(timeout: 10), "the picked picture isn't shown")
        // A picture alone can be sent.
        XCTAssertTrue(app.buttons["Send"].isEnabled)
        field.tap()
        field.typeText("What is this?")
        app.buttons["Send"].tap()
        XCTAssertTrue(app.buttons["Remove picture"].waitForNonExistence(timeout: 2), "the picture stayed in the box")
        // The session's copy has the words and the picture over them, once, without the line the node typed.
        XCTAssertTrue(text("Done. You said: What is this?").waitForExistence(timeout: 6), "the message didn't arrive")
        XCTAssertFalse(text("[Image #").exists, "the node's picture line is shown")
        XCTAssertEqual(app.staticTexts.matching(NSPredicate(format: "label == %@", "What is this?")).count, 1, "the message is shown twice")
        let picture = app.descendants(matching: .any).matching(NSPredicate(format: "label == %@", "Picture")).firstMatch
        XCTAssertTrue(picture.exists, "the picture left the conversation once the message was delivered")
        picture.tap()
        XCTAssertTrue(app.buttons["Done"].waitForExistence(timeout: 3), "a tap on the picture didn't open it")
    }

    func testScrollingUpLoadsOlderMessages() {
        let list = app.collectionViews.firstMatch
        // The first page holds the last 96 items (asks 127 to 150); anything before came from an older page.
        var found = false
        for _ in 0..<40 where !found {
            list.swipeDown(velocity: .fast)
            found = text("(110)").exists
        }
        XCTAssertTrue(found, "older messages never loaded")
    }
}
