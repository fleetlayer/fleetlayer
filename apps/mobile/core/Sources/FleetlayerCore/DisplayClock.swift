import Foundation

/// The moment the app shows times against: the real clock, unless the app fixes it. The pictures of the app are taken
/// from the made-up fleet at one fixed moment, so every run draws the same times and a changed picture means changed
/// code. Timeouts and waits keep the real clock.
public enum DisplayClock {
    nonisolated(unsafe) public static var fixed: Date?
    public static var now: Date { fixed ?? Date() }
}
