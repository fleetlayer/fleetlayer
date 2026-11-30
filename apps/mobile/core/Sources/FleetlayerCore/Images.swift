import Foundation

/// A piece of an assistant's message: its text, or an image it shows on a line of its own.
public enum MessagePart: Hashable, Sendable {
    case text(String)
    case image(ShownImage)
}

/// An image a message shows: `![caption](path)` alone on a line, the path absolute or under `~/`.
public struct ShownImage: Hashable, Sendable {
    public var caption: String
    public var path: String

    public init(caption: String, path: String) {
        self.caption = caption
        self.path = path
    }

    /// The image a line shows, when it's nothing else. The same rule the node applies before it serves the file.
    public init?(line: String) {
        let trimmed = line.trimmingCharacters(in: .whitespaces)
        guard trimmed.hasPrefix("!["), trimmed.hasSuffix(")"), let middle = trimmed.range(of: "](") else { return nil }
        let caption = String(trimmed[trimmed.index(trimmed.startIndex, offsetBy: 2)..<middle.lowerBound])
        let path = String(trimmed[middle.upperBound..<trimmed.index(before: trimmed.endIndex)])
        let plain = { (s: String) in !s.unicodeScalars.contains { $0.properties.generalCategory == .control } }
        guard plain(caption), plain(path), !caption.contains("["), !caption.contains("]"),
            path.hasPrefix("/") || path.hasPrefix("~/"), !path.contains("("), !path.contains(")"),
            path.utf8.count <= 4096
        else { return nil }
        self.init(caption: caption, path: path)
    }

    /// A message's text and images in order. Lines inside a code fence stay text.
    public static func parts(of text: String) -> [MessagePart] {
        guard text.contains("![") else { return [.text(text)] }
        var parts: [MessagePart] = []
        var lines: [Substring] = []
        var fenced = false
        func flush() {
            let joined = lines.joined(separator: "\n").trimmingCharacters(in: .newlines)
            if !joined.isEmpty { parts.append(.text(joined)) }
            lines = []
        }
        for line in text.split(separator: "\n", omittingEmptySubsequences: false) {
            if line.trimmingCharacters(in: .whitespaces).hasPrefix("```") { fenced.toggle() }
            if !fenced, let image = ShownImage(line: String(line)) {
                flush()
                parts.append(.image(image))
            } else {
                lines.append(line)
            }
        }
        flush()
        return parts
    }
}

/// An image as the fleet sent it.
public struct LoadedImage: Sendable, Equatable {
    public var type: String
    public var data: Data
}

struct ImagePiece: Decodable {
    var type: String
    var size: Int
    var offset: Int
    var next: Int
    var data: String
}

/// The longest image the app reads: what the node serves at most.
public let imageMax = 20 << 20
