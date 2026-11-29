import Foundation

/// How the person likes their sessions shown. Saved on the phone; every field has a default, so settings saved by an
/// older version still load.
public struct ViewSettings: Codable, Equatable, Sendable {
    public var grouping: Grouping = .machine
    public var order: SessionOrder = .manager
    /// How much of a transcript to show in a session opened for the first time.
    public var mode: TranscriptMode = .conversation
    /// The mode chosen in a session, by its ID (`<session ID>@<node>`).
    public var modes: [String: TranscriptMode] = [:]
    /// How long a session that just finished stands out, in seconds; nil: it goes straight to unread.
    public var justFinished: Double? = 60
    /// How a working session's mark is drawn.
    public var working: WorkingStyle = .spinner
    /// The colours the person changed; the rest are the defaults.
    public var colours = MarkColours()

    private enum CodingKeys: String, CodingKey { case grouping, order, mode, modes, justFinished, working, colours }

    public init() {}

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        // A value this version doesn't know (a grouping a newer one added) falls back to the default.
        func read<V: Decodable>(_ key: CodingKeys, _ fallback: V) -> V { (try? c.decode(V.self, forKey: key)) ?? fallback }
        grouping = read(.grouping, .machine)
        order = read(.order, .manager)
        mode = read(.mode, .conversation)
        modes = read(.modes, [:])
        justFinished = c.contains(.justFinished) ? try? c.decode(Double.self, forKey: .justFinished) : 60
        working = read(.working, .spinner)
        colours = read(.colours, MarkColours())
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(grouping, forKey: .grouping)
        try c.encode(order, forKey: .order)
        try c.encode(self.mode, forKey: .mode)
        try c.encode(modes, forKey: .modes)
        try c.encode(working, forKey: .working)
        try c.encode(colours, forKey: .colours)
        // Written even when nil: a missing key means the default, a minute.
        if let justFinished {
            try c.encode(justFinished, forKey: .justFinished)
        } else {
            try c.encodeNil(forKey: .justFinished)
        }
    }

    public func mode(for session: Session) -> TranscriptMode { modes[session.id] ?? mode }
}

/// How a working session's mark is drawn.
public enum WorkingStyle: String, Codable, Sendable, CaseIterable {
    case dot, spinner, pulse
}

/// A colour as `#rrggbb`, lower case.
public struct HexColour: Codable, Hashable, Sendable, CustomStringConvertible {
    public let description: String

    /// From `#rrggbb`, `rrggbb`, `#rgb` or `rgb`, in either case; nil for anything else.
    public init?(_ text: String) {
        var hex = text.trimmingCharacters(in: .whitespaces).lowercased()
        if hex.hasPrefix("#") { hex.removeFirst() }
        if hex.count == 3 { hex = hex.map { "\($0)\($0)" }.joined() }
        guard hex.count == 6, hex.allSatisfy({ $0.isHexDigit && $0.isASCII }) else { return nil }
        description = "#" + hex
    }

    public init(from decoder: Decoder) throws {
        let text = try decoder.singleValueContainer().decode(String.self)
        guard let colour = HexColour(text) else {
            throw DecodingError.dataCorrupted(.init(codingPath: decoder.codingPath, debugDescription: "not a colour: \(text)"))
        }
        self = colour
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.singleValueContainer()
        try c.encode(description)
    }

    /// Red, green and blue, each from 0 to 1.
    public var rgb: (red: Double, green: Double, blue: Double) {
        let n = UInt32(description.dropFirst(), radix: 16) ?? 0
        return (Double((n >> 16) & 0xff) / 255, Double((n >> 8) & 0xff) / 255, Double(n & 0xff) / 255)
    }
}

/// The colours of the status marks. Each is nil until the person changes it, so the defaults can differ between the
/// light and the dark appearance. The working mark keeps a colour for each way it's drawn: changing from the spinner
/// to the dot and back brings the spinner's colour back.
public struct MarkColours: Codable, Equatable, Sendable {
    public var needsYou: HexColour?
    public var workingDot: HexColour?
    public var workingSpinner: HexColour?
    public var workingPulse: HexColour?
    public var justFinished: HexColour?
    public var unread: HexColour?
    public var read: HexColour?
    public var mutedIdle: HexColour?

    public init() {}

    /// One colour that doesn't read ends that colour's choice, not the others'.
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        func read(_ key: CodingKeys) -> HexColour? { (try? c.decodeIfPresent(HexColour.self, forKey: key)) ?? nil }
        needsYou = read(.needsYou)
        workingDot = read(.workingDot)
        workingSpinner = read(.workingSpinner)
        workingPulse = read(.workingPulse)
        justFinished = read(.justFinished)
        unread = read(.unread)
        self.read = read(.read)
        mutedIdle = read(.mutedIdle)
    }

    /// The person's colour for the working mark drawn this way, when they chose one.
    public subscript(working style: WorkingStyle) -> HexColour? {
        get {
            switch style {
            case .dot: workingDot
            case .spinner: workingSpinner
            case .pulse: workingPulse
            }
        }
        set {
            switch style {
            case .dot: workingDot = newValue
            case .spinner: workingSpinner = newValue
            case .pulse: workingPulse = newValue
            }
        }
    }

    /// The default for a mark. The spinner is white on a dark screen (near black on a light one, where white can't be
    /// seen); the dot and the pulse are yellow.
    public static func standard(_ mark: StatusMark, working style: WorkingStyle, dark: Bool) -> HexColour {
        let hex: String
        switch mark {
        case .needsYou: hex = dark ? "#f0545c" : "#d20f39"
        case .working: hex = style == .spinner ? (dark ? "#ffffff" : "#1c1c1e") : (dark ? "#f9e2af" : "#df8e1d")
        case .justFinished: hex = dark ? "#a78bfa" : "#7c4dff"
        case .unread: hex = dark ? "#89b4fa" : "#1e66f5"
        case .read: hex = dark ? "#a6e3a1" : "#40a02b"
        case .mutedIdle, .stopped: hex = dark ? "#6c7086" : "#9ca0b0"
        }
        return HexColour(hex)!
    }

    /// The colours a picker offers in its grid, before a custom one.
    public static let palette: [HexColour] = [
        "#ffffff", "#9ca0b0", "#f0545c", "#fab387", "#f9e2af", "#a6e3a1",
        "#94e2d5", "#89b4fa", "#a78bfa", "#f5c2e7", "#6c7086", "#1c1c1e",
    ].compactMap(HexColour.init)
}

extension ViewSettings {
    /// The colour a mark is drawn in: the person's, or the default for this appearance.
    public func colour(of mark: StatusMark, dark: Bool) -> HexColour {
        let chosen: HexColour? =
            switch mark {
            case .needsYou: colours.needsYou
            case .working: colours[working: working]
            case .justFinished: colours.justFinished
            case .unread: colours.unread
            case .read: colours.read
            case .mutedIdle, .stopped: colours.mutedIdle
            }
        return chosen ?? MarkColours.standard(mark, working: working, dark: dark)
    }
}

/// How long to wait before trying again: 1 second, doubling to 30, each wait shortened by up to a quarter so a fleet's
/// phones don't all come back at once.
public struct Backoff: Equatable, Sendable {
    public private(set) var failures = 0

    public init() {}

    /// The wait after one more failure. `jitter` is a number from 0 to 1 (random in the app, fixed in a test).
    public mutating func next(jitter: Double) -> TimeInterval {
        let full = min(30, pow(2, Double(min(failures, 5))))
        failures += 1
        return full * (1 - 0.25 * min(1, max(0, jitter)))
    }

    public mutating func succeeded() {
        failures = 0
    }
}

extension OutboxMessage {
    /// A new message's ID: the phone makes one for each message, and the control plane types each at most once.
    public static func newID() -> String { UUID().uuidString.lowercased() }
}
