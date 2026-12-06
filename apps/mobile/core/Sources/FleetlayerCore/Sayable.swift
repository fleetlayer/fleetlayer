import Foundation

/// Why a message can't be said in a session. The control plane checks the same rules; checking here lets the app
/// say so before the message is queued.
public enum SayProblem: Equatable, Sendable {
    case empty
    /// More than 10,000 characters (code points) or 400 lines.
    case tooLong
    /// A character that can't be typed: a control character, or one that reorders or hides text.
    case unsayableCharacter
    /// A line starts with `/` or `!` (a command or a shell line), at this line (from 1).
    case commandLine(Int)
}

public enum Sayable {
    /// The most characters a person sends in one message (sc-10555); the control plane takes 12,000.
    public static let maxChars = 10000
    public static let maxBytes = 48000
    public static let maxLines = 400

    /// The message as it will be typed (line ends made plain, a tab as four spaces, trailing spaces gone).
    public static func normal(_ text: String) -> String {
        let plain = text.replacingOccurrences(of: "\r\n", with: "\n")
            .replacingOccurrences(of: "\r", with: "\n")
            .replacingOccurrences(of: "\u{2028}", with: "\n")
            .replacingOccurrences(of: "\u{2029}", with: "\n")
            .replacingOccurrences(of: "\t", with: "    ")
        var lines = plain.split(separator: "\n", omittingEmptySubsequences: false).map { line in
            String(line.reversed().drop(while: \.isWhitespace).reversed())
        }
        while lines.first?.isEmpty == true { lines.removeFirst() }
        while lines.last?.isEmpty == true { lines.removeLast() }
        if let first = lines.first { lines[0] = String(first.drop(while: \.isWhitespace)) }
        return lines.joined(separator: "\n")
    }

    /// What's wrong with a message, or nil when it can be said.
    public static func problem(_ text: String) -> SayProblem? {
        let text = normal(text)
        if text.isEmpty { return .empty }
        let lines = text.split(separator: "\n", omittingEmptySubsequences: false)
        if text.unicodeScalars.count > maxChars || text.utf8.count > maxBytes || lines.count > maxLines { return .tooLong }
        for scalar in text.unicodeScalars where scalar != "\n" {
            let v = scalar.value
            if v < 0x20 || (0x7F...0x9F).contains(v) || (0x202A...0x202E).contains(v) || (0x2066...0x2069).contains(v)
                || (0xE0000...0xE007F).contains(v)
            {
                return .unsayableCharacter
            }
        }
        for (i, line) in lines.enumerated() {
            let shown = line.unicodeScalars.drop { $0.properties.isWhitespace || hidden($0.value) }
            if let first = shown.first, ["/", "!", "\u{FF0F}", "\u{FF01}"].contains(first) { return .commandLine(i + 1) }
        }
        return nil
    }

    /// Characters that don't show (zero-width, soft hyphen, variation selectors, marks): the control plane's list.
    private static func hidden(_ v: UInt32) -> Bool {
        v == 0x00AD || v == 0x061C || v == 0x115F || v == 0x1160 || v == 0x180E || (0x200B...0x200F).contains(v)
            || (0x202A...0x202E).contains(v) || (0x2060...0x206F).contains(v) || v == 0x3164
            || (0xFE00...0xFE0F).contains(v) || v == 0xFEFF || v == 0xFFA0 || (0xE0000...0xE007F).contains(v)
    }
}
