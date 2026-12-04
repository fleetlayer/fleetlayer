import FleetlayerCore
import SwiftUI

/// When a request was made: how long ago first, then the date and time ("5 minutes ago · 3 Dec 2026 at 17:42"), kept
/// current while it's on screen. Every request shows it, so an old one is never mistaken for one just made. Counted from
/// `DisplayClock`'s fixed moment when an app's pictures fix one, so every run draws the same line.
public struct AskedAt: View {
    let ms: Int64

    /// `ms`: the request's `createdAt`, milliseconds since 1970.
    public init(_ ms: Int64) {
        self.ms = ms
    }

    public var body: some View {
        TimelineView(.periodic(from: .now, by: 30)) { context in
            Text(Self.line(ms, now: DisplayClock.fixed ?? context.date))
        }
    }

    public static func line(_ ms: Int64, now: Date) -> String {
        let at = Date(timeIntervalSince1970: TimeInterval(ms) / 1000)
        let ago =
            abs(now.timeIntervalSince(at)) < 60
            ? "Just now" : RelativeDateTimeFormatter().localizedString(for: at, relativeTo: now)
        return "\(ago) · \(at.formatted(date: .abbreviated, time: .shortened))"
    }
}
