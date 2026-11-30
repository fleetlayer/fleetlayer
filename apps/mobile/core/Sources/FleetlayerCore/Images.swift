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

    /// The image a line shows, when it's nothing else. The same rule the node applies before it serves the file
    /// (`image_line` in the protocol crate): both are tested with the same lines.
    public init?(line: String) {
        let trimmed = line.trimmingCharacters(in: .whitespaces)
        guard trimmed.hasPrefix("!["), trimmed.hasSuffix(")"), let middle = trimmed.range(of: "](") else { return nil }
        let caption = String(trimmed[trimmed.index(trimmed.startIndex, offsetBy: 2)..<middle.lowerBound])
        let path = String(trimmed[middle.upperBound..<trimmed.index(before: trimmed.endIndex)])
        guard Self.plain(caption), Self.plain(path), !caption.contains("["), !caption.contains("]"),
            path.hasPrefix("/") || path.hasPrefix("~/"), !path.contains("("), !path.contains(")"),
            path.utf8.count <= 4096
        else { return nil }
        self.init(caption: caption, path: path)
    }

    /// No control characters and none that change how text looks without showing themselves.
    private static func plain(_ text: String) -> Bool {
        !text.unicodeScalars.contains { scalar in
            if scalar.properties.generalCategory == .control { return true }
            switch scalar.value {
            case 0x00AD, 0x061C, 0x115F, 0x1160, 0x180E, 0x200B...0x200F, 0x202A...0x202E, 0x2060...0x206F, 0x3164,
                0xFE00...0xFE0F, 0xFEFF, 0xFFA0, 0xE0000...0xE007F:
                return true
            default: return false
            }
        }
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
        // Splitting on the newline scalar: a CRLF is one Character, and its line ends in a return that isn't part of it.
        for raw in text.unicodeScalars.split(separator: "\n", omittingEmptySubsequences: false) {
            var line = Substring(raw)
            if line.unicodeScalars.last == "\r" { line = Substring(line.unicodeScalars.dropLast()) }
            if line.drop(while: { $0 == " " || $0 == "\t" }).hasPrefix("```") {
                fenced.toggle()
                lines.append(line)
            } else if !fenced, let image = ShownImage(line: String(line)) {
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

/// An image's type by its first bytes: the node's rule (`image_type`). Nothing else is decoded.
/// A picture sent with a message: its bytes as base64, and what kind its first bytes say it is.
public struct SayImage: Encodable, Equatable, Sendable {
    public var mediaType: String
    public var data: String

    /// Nil for anything that isn't a PNG or a JPEG, or is over the size one picture may be.
    public init?(_ bytes: Data) {
        guard let type = imageType(of: bytes), type == "png" || type == "jpeg", bytes.count <= SayImage.maxBytes else { return nil }
        mediaType = "image/\(type)"
        data = bytes.base64EncodedString()
    }

    /// The most pictures with one message, the most bytes in one, and in all of a message's.
    public static let most = 4
    public static let maxBytes = 5 << 20
    public static let maxTotal = 8 << 20
}

public func imageType(of data: Data) -> String? {
    let head = [UInt8](data.prefix(12))
    if head.starts(with: [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]) { return "png" }
    if head.starts(with: [0xFF, 0xD8, 0xFF]) { return "jpeg" }
    if head.starts(with: Array("GIF87a".utf8)) || head.starts(with: Array("GIF89a".utf8)) { return "gif" }
    if head.count == 12, head.starts(with: Array("RIFF".utf8)), Array(head[8...]) == Array("WEBP".utf8) { return "webp" }
    return nil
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
