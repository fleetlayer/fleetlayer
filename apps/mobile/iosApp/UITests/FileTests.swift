import XCTest

/// Sending files from the phone (sc-9814), across apps: shared from Files and Photos into the share extension, and
/// picked with the file picker in a conversation. All on the made-up fleet: the app runs with `-demoShare`, so the share
/// extension is offered it too. The files are put in the simulator first: `quarterly-report.pdf`, `launch-video.mov`
/// (over 5 MB) and `build-notes.txt` in Files' On My iPhone, and a photo in Photos (`xcrun simctl addmedia`).
/// `scripts/file-tests <simulator>` puts them there and runs these. With `TEST_RUNNER_SHOTS` set to a folder, each check
/// leaves its screenshots there.
@MainActor
final class FileTests: XCTestCase {
    private let files = XCUIApplication(bundleIdentifier: "com.apple.DocumentsApp")
    private let photos = XCUIApplication(bundleIdentifier: "com.apple.mobileslideshow")

    override func setUp() async throws {
        continueAfterFailure = false
    }

    private func app(_ session: String? = nil) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["-demo", "-plain", "-demoExtras", "-demoShare"] + (session.map { ["-place.sessions", $0] } ?? [])
        return app
    }

    private func shot(_ name: String) {
        guard let folder = ProcessInfo.processInfo.environment["SHOTS"] else { return }
        try? XCUIScreen.main.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: folder).appendingPathComponent("\(name).png"))
    }

    /// The app leaves the made-up fleet in the share sheet's handoff when it opens.
    private func handOff() {
        let app = app()
        app.launch()
        XCTAssertTrue(app.otherElements["Need you"].waitForExistence(timeout: 15))
        app.terminate()
    }

    /// Opens the share extension on a file in Files' On My iPhone, by its name without the extension.
    private func shareFromFiles(_ stem: String) {
        files.launch()
        files.tabBars.buttons["Browse"].tap()
        files.tabBars.buttons["Browse"].tap()
        files.staticTexts["On My iPhone"].firstMatch.tap()
        let cell = files.collectionViews.cells.containing(NSPredicate(format: "label CONTAINS %@", stem)).firstMatch
        XCTAssertTrue(cell.waitForExistence(timeout: 10))
        // Select mode, not a long press: the long press's live preview keeps the app from ever going idle.
        files.buttons["OverflowBarButtonItem"].tap()
        files.buttons["Select"].firstMatch.tap()
        cell.tap()
        let share = files.buttons["Share"].firstMatch
        XCTAssertTrue(share.waitForExistence(timeout: 5))
        share.tap()
        openExtension(in: files)
    }

    private func openExtension(in host: XCUIApplication) {
        let cell = host.cells.matching(identifier: "shareCell").matching(NSPredicate(format: "label BEGINSWITH 'Fleetlayer'")).firstMatch
        XCTAssertTrue(cell.waitForExistence(timeout: 10))
        cell.tap()
        XCTAssertTrue(host.buttons["Send"].waitForExistence(timeout: 15))
    }

    private func element(_ app: XCUIApplication, containing text: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", text)).firstMatch
    }

    /// 1. A PDF shared from Files arrives, and the sent message shows a chip with the file's name.
    func test1SharesAPdfFromFiles() {
        handOff()
        shareFromFiles("quarterly-report")
        XCTAssertTrue(element(files, containing: "quarterly-report.pdf").exists)
        files.buttons["onboarding, server"].tap()
        shot("1-share-pdf")
        files.buttons["Send"].tap()
        XCTAssertTrue(files.buttons["Send"].waitForNonExistence(timeout: 15), "the share sheet should close once the fleet has it")
        let app = app("onboarding-1@server")
        app.launch()
        XCTAssertTrue(element(app, containing: "quarterly-report.pdf").waitForExistence(timeout: 15), "a chip with the file's name")
        shot("1-pdf-in-conversation")
    }

    /// 2. A video over 5 MB is refused, with its name in the reason.
    func test2RefusesABigVideo() {
        handOff()
        shareFromFiles("launch-video")
        files.buttons["onboarding, server"].tap()
        files.buttons["Send"].tap()
        let refusal = element(files, containing: "launch-video.mov is too big")
        XCTAssertTrue(refusal.waitForExistence(timeout: 15))
        shot("2-big-video-refused")
        files.buttons["Cancel"].tap()
    }

    /// 3. A photo shared to a session that takes files but not pictures goes as a .jpg file.
    func test3SendsAPhotoAsAJpgFile() {
        handOff()
        photos.launch()
        if photos.buttons["Continue"].waitForExistence(timeout: 3) { photos.buttons["Continue"].tap() }
        // Photos opens where it was left: on the last check's photo, or the grid, where it's the newest photo, the last.
        if !photos.buttons["Share"].firstMatch.waitForExistence(timeout: 2) {
            let grid = photos.images.matching(identifier: "PXGGridLayout-Info")
            XCTAssertTrue(grid.firstMatch.waitForExistence(timeout: 10))
            grid.element(boundBy: grid.count - 1).coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
        }
        XCTAssertTrue(photos.buttons["Share"].firstMatch.waitForExistence(timeout: 5))
        photos.buttons["Share"].firstMatch.tap()
        openExtension(in: photos)
        photos.buttons["api, studio"].tap()
        shot("3-share-photo")
        photos.buttons["Send"].tap()
        XCTAssertTrue(photos.buttons["Send"].waitForNonExistence(timeout: 15), "the share sheet should close once the fleet has it")
        let app = app("api-1@studio")
        app.launch()
        XCTAssertTrue(element(app, containing: ".jpg").waitForExistence(timeout: 15), "the photo sent as a .jpg file")
        shot("3-photo-in-conversation")
    }

    /// 4. A file picked with + and the file picker sends as the shared PDF did.
    func test4PicksAFile() {
        let app = app("onboarding-1@server")
        app.launch()
        let message = app.textViews["Message"]
        XCTAssertTrue(message.waitForExistence(timeout: 10))
        // The + beside the message box (an icon: no label).
        let frame = message.frame
        app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: frame.minX - 20, dy: frame.midY)).tap()
        shot("4-attach-menu")
        let choose = element(app, containing: "File")
        XCTAssertTrue(choose.waitForExistence(timeout: 5))
        choose.tap()
        if app.buttons["Browse"].firstMatch.waitForExistence(timeout: 5) { app.buttons["Browse"].firstMatch.tap() }
        let mine = app.staticTexts["On My iPhone"].firstMatch
        if mine.waitForExistence(timeout: 5) { mine.tap() }
        let notes = app.cells.containing(NSPredicate(format: "label CONTAINS 'build-notes'")).firstMatch
        XCTAssertTrue(notes.waitForExistence(timeout: 10))
        notes.tap()
        if app.buttons["Open"].waitForExistence(timeout: 3) { app.buttons["Open"].tap() }
        XCTAssertTrue(element(app, containing: "build-notes.txt").waitForExistence(timeout: 10), "the picked file waits in the message box")
        shot("4-picked")
        // Kept with the draft: still there after leaving the conversation and coming back (sc-10161).
        let back = app.descendants(matching: .any)["Back"].firstMatch
        XCTAssertTrue(back.waitForExistence(timeout: 5), "the bar's Back")
        back.tap()
        XCTAssertTrue(message.waitForNonExistence(timeout: 10), "back in the list")
        let row = element(app, containing: "onboarding")
        XCTAssertTrue(row.waitForExistence(timeout: 10), "the session's row")
        row.tap()
        XCTAssertTrue(message.waitForExistence(timeout: 10))
        XCTAssertTrue(element(app, containing: "build-notes.txt").waitForExistence(timeout: 10), "the picked file kept with the draft")
        shot("4-kept")
        // Send, the arrow on the box's other side.
        let box = message.frame
        app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: box.maxX + 26, dy: box.midY)).tap()
        sleep(2)
        shot("4-sent")
        XCTAssertTrue(element(app, containing: "build-notes.txt").exists, "a chip with the file's name")
    }
}
