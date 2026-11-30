import Foundation

/// How the person likes their sessions shown. Saved on the phone; every field has a default, so settings saved by an
/// older version still load.
public struct ViewSettings: Codable, Equatable, Sendable {
    public var grouping: Grouping = .machine
    public var order: SessionOrder = .manager
    /// How long a session that just finished stands out, in seconds; nil: it goes straight to unread.
    public var justFinished: Double? = 60
    /// How a working session's mark is drawn.
    public var working: WorkingStyle = .pulse
    /// The colours the person changed; the rest are the defaults.
    public var colours = MarkColours()

    /// How much room each session's row takes.
    public var size: RowSize = .regular
    /// Light, dark, or whatever the phone is set to.
    public var theme: Theme = .system

    /// Icons are drawn. Off, every icon stays as it was set and none is shown.
    public var showIcons = true
    /// Icons given by a session's name, the first that matches. Kept on this phone.
    public var iconRules: [IconRule] = []
    /// Sessions (by address) whose icon is one of the saved pictures. Kept on this phone, as the pictures are.
    public var imageIcons: [String: String] = [:]
    /// The saved pictures, by file name, in the order they were added.
    public var pictures: [String] = []

    /// Whether a run of tool calls starts open, one call a line.
    public var expandTools = false
    /// Nothing moves: no pulse, no sheen, no sliding rows or screens. Apart from the system's Reduce Motion, which only
    /// swaps large movement for a fade.
    public var still = false
    /// The groups folded shut, each as `<grouping>:<its heading>`.
    public var collapsed: Set<String> = []
    /// A line over a conversation saying what the app holds of it, for finding out why something looks wrong.
    public var debug = false

    private enum CodingKeys: String, CodingKey {
        case grouping, order, justFinished, working, colours, expandTools, still, collapsed, debug, size, theme
        case showIcons, iconRules, imageIcons, pictures
    }

    public init() {}

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        // A value this version doesn't know (a grouping a newer one added) falls back to the default.
        func read<V: Decodable>(_ key: CodingKeys, _ fallback: V) -> V { (try? c.decode(V.self, forKey: key)) ?? fallback }
        grouping = read(.grouping, .machine)
        order = read(.order, .manager)
        justFinished = c.contains(.justFinished) ? try? c.decode(Double.self, forKey: .justFinished) : 60
        working = read(.working, .pulse)
        colours = read(.colours, MarkColours())
        expandTools = read(.expandTools, false)
        still = read(.still, false)
        collapsed = read(.collapsed, [])
        debug = read(.debug, false)
        size = read(.size, .regular)
        theme = read(.theme, .system)
        showIcons = read(.showIcons, true)
        iconRules = read(.iconRules, [])
        imageIcons = read(.imageIcons, [:])
        pictures = read(.pictures, [])
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(grouping, forKey: .grouping)
        try c.encode(order, forKey: .order)
        try c.encode(working, forKey: .working)
        try c.encode(colours, forKey: .colours)
        try c.encode(expandTools, forKey: .expandTools)
        try c.encode(still, forKey: .still)
        try c.encode(collapsed.sorted(), forKey: .collapsed)
        try c.encode(debug, forKey: .debug)
        try c.encode(size, forKey: .size)
        try c.encode(theme, forKey: .theme)
        try c.encode(showIcons, forKey: .showIcons)
        try c.encode(iconRules, forKey: .iconRules)
        try c.encode(imageIcons, forKey: .imageIcons)
        try c.encode(pictures, forKey: .pictures)
        // Written even when nil: a missing key means the default, a minute.
        if let justFinished {
            try c.encode(justFinished, forKey: .justFinished)
        } else {
            try c.encodeNil(forKey: .justFinished)
        }
    }
}

/// What an icon is: one every client can draw (a letter, an emoji, an icon from the set), or one of the pictures
/// saved on this phone.
public struct IconChoice: Codable, Equatable, Sendable {
    public var icon: SessionIcon?
    public var image: String?

    public init(icon: SessionIcon? = nil, image: String? = nil) {
        self.icon = icon
        self.image = image
    }
}

/// An icon for every session whose name starts with, or holds, a text (whatever its case).
public struct IconRule: Codable, Equatable, Sendable, Identifiable {
    public enum Match: String, Codable, Sendable, CaseIterable {
        case startsWith, contains
    }

    public var id: String
    public var match: Match
    public var text: String
    public var icon: IconChoice

    public init(id: String, match: Match, text: String, icon: IconChoice) {
        self.id = id
        self.match = match
        self.text = text
        self.icon = icon
    }

    public func matches(_ name: String) -> Bool {
        guard !text.isEmpty else { return false }
        let options: String.CompareOptions = match == .startsWith ? [.caseInsensitive, .diacriticInsensitive, .anchored] : [.caseInsensitive, .diacriticInsensitive]
        return name.range(of: text, options: options) != nil
    }
}

/// The rule that gives a session of this name its icon: the first in the list that matches.
public func iconRule(for name: String, in rules: [IconRule]) -> IconRule? {
    rules.first { $0.matches(name) }
}

/// How much room each session's row takes: compact fits about a third more on a screen.
public enum RowSize: String, Codable, Sendable, CaseIterable {
    case regular, compact
}

public enum Theme: String, Codable, Sendable, CaseIterable {
    case system, light, dark
}

/// How a working session's mark is drawn. Never a spinner: that means loading or reconnecting, not an agent at work.
public enum WorkingStyle: String, Codable, Sendable, CaseIterable {
    case dot, pulse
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
/// light and the dark appearance. The working mark keeps a colour for each way it's drawn: changing from the pulse
/// to the dot and back brings the pulse's colour back.
public struct MarkColours: Codable, Equatable, Sendable {
    public var needsYou: HexColour?
    public var workingDot: HexColour?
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
            case .pulse: workingPulse
            }
        }
        set {
            switch style {
            case .dot: workingDot = newValue
            case .pulse: workingPulse = newValue
            }
        }
    }

    /// The default for a mark. A working session is yellow, as a dot or a pulse.
    public static func standard(_ mark: StatusMark, working _: WorkingStyle, dark: Bool) -> HexColour {
        let hex: String
        switch mark {
        case .needsYou: hex = dark ? "#ea4350" : "#d20f39"
        case .working: hex = dark ? "#f2cb62" : "#df8e1d"
        case .justFinished: hex = dark ? "#ee94d2" : "#ea76cb"
        case .unread: hex = dark ? "#56cfba" : "#179299"
        case .read: hex = dark ? "#74d470" : "#40a02b"
        case .mutedIdle, .stopped: hex = dark ? "#6c7086" : "#9ca0b0"
        }
        return HexColour(hex)!
    }

    /// The colours a picker offers in its grid, before a custom one.
    public static let palette: [HexColour] = [
        "#ffffff", "#9ca0b0", "#f0545c", "#fab387", "#f9e2af", "#a6e3a1",
        "#94e2d5", "#89b4fa", "#a78bfa", "#f5c2e7", "#6c7086", "#1c1c1e",
    ].compactMap(HexColour.init)

    /// The colours an icon's square is offered in: the light ones, then a strong and a dark shade of each.
    public static let iconPalette: [HexColour] = [
        "#ffffff", "#9ca0b0", "#f0545c", "#fab387", "#f9e2af", "#a6e3a1",
        "#94e2d5", "#89b4fa", "#a78bfa", "#f5c2e7", "#6c7086", "#1c1c1e",
        "#dc2626", "#ea580c", "#d97706", "#16a34a", "#0d9488", "#2563eb",
        "#7c3aed", "#db2777", "#475569", "#7f1d1d", "#7c2d12", "#713f12",
        "#14532d", "#134e4a", "#1e3a8a", "#4c1d95", "#831843", "#1e293b",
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
