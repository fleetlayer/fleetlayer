import XCTest

/// Pairing a browser with the plane (sc-9994) on the made-up fleet, whose plane has a root this phone is the admin of
/// (`-demoRoot`): the code pasted, what it says checked against the plane, the person it signs in as, the list, and
/// unpairing. `scripts/pairing-tests <simulator>` runs these; with `TEST_RUNNER_SHOTS` set to a folder, each check
/// leaves its screenshots there.
@MainActor
final class PairingTests: XCTestCase {
    /// The control plane's test vector's browser key, on the made-up plane's dashboard.
    private let browserPublic = "BM4NSUEPcqvdXqYZl0hPk_t8PyYmSVJjjjFJh0avbrmwea-DkGxwP6SFy1G8Q0Kxw2GVG8pm9O8H2QNr8SRfhbk"
    private let fingerprint = "ae24 62ea faf6 cd6f 6e21 c9ae 5cb1 3ad5"

    override func setUp() async throws {
        continueAfterFailure = false
    }

    private func code(origin: String = "dash.demo.invalid") -> String {
        "fleetlayer-browser:1?plane=fp_6xivncmyupqlp7upwdevwlwkg4&key=\(browserPublic)&origin=https%3A%2F%2F\(origin)&label=Chrome+on+Mac"
    }

    private func launch() -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["-demo", "-plain", "-frozen", "-demoPage", "browsers"]
        app.launch()
        XCTAssertTrue(element(app, containing: "Chrome on MacBook").waitForExistence(timeout: 15), "the paired browsers")
        return app
    }

    private func element(_ app: XCUIApplication, containing text: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", text)).firstMatch
    }

    private func shot(_ name: String) {
        guard let folder = ProcessInfo.processInfo.environment["SHOTS"] else { return }
        try? XCUIScreen.main.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: folder).appendingPathComponent("\(name).png"))
    }

    /// Opens Pair a browser and pastes `text` as the code.
    private func paste(_ app: XCUIApplication, _ text: String) {
        element(app, containing: "Pair a browser").tap()
        let field = app.textViews.firstMatch
        XCTAssertTrue(field.waitForExistence(timeout: 5))
        field.tap()
        field.typeText(text)
        shot("pasted")
        app.buttons["Next"].tap()
    }

    /// 1. A code from the plane's own dashboard shows what its page shows, and pairs as a new person.
    func test1PairsABrowser() {
        let app = launch()
        shot("1-browsers")
        paste(app, code())
        XCTAssertTrue(element(app, containing: fingerprint).waitForExistence(timeout: 10), "the key's fingerprint, to compare with the page's")
        XCTAssertTrue(element(app, containing: "dash.demo.invalid").exists)
        let fields = app.textViews
        fields.element(boundBy: 0).tap()
        fields.element(boundBy: 0).typeText("lee")
        fields.element(boundBy: 1).tap()
        fields.element(boundBy: 1).typeText("Lee Park")
        shot("1-confirm")
        app.buttons["Pair"].tap()
        XCTAssertTrue(element(app, containing: fingerprint).waitForNonExistence(timeout: 10), "the sheet closes once the plane has it")
        XCTAssertTrue(element(app, containing: "lee · not used yet").waitForExistence(timeout: 10), "the new browser in the list")
        shot("1-paired")
    }

    /// 2. A code that names another address is refused before anything is signed.
    func test2RefusesAnotherAddress() {
        let app = launch()
        paste(app, code(origin: "dash.demo.invalid.example"))
        XCTAssertTrue(element(app, containing: "isn't this plane's dashboard").waitForExistence(timeout: 10))
        XCTAssertFalse(element(app, containing: fingerprint).exists)
        shot("2-refused")
    }

    /// 3. Unpairing a browser greys it out in the list.
    func test3UnpairsABrowser() {
        let app = launch()
        element(app, containing: "Chrome on MacBook").tap()
        XCTAssertTrue(app.buttons["Unpair"].waitForExistence(timeout: 5))
        shot("3-unpair")
        app.buttons["Unpair"].tap()
        XCTAssertTrue(element(app, containing: "sam · unpaired").waitForExistence(timeout: 10))
        shot("3-unpaired")
    }
}
