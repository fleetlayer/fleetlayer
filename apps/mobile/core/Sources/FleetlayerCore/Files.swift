import Foundation

/// A file of any kind sent with a message: the name it goes under, and its bytes as base64, exactly as they are.
public struct SayFile: Encodable, Equatable, Sendable {
    public var name: String
    public var data: String

    /// Nil for one over the size a file may be, or with no name that can be kept.
    public init?(name: String, bytes: Data) {
        guard bytes.count <= SayFile.maxBytes, let safe = sayFileName(name) else { return nil }
        self.name = safe
        data = bytes.base64EncodedString()
    }

    /// The most files with one message, and the most bytes in one (all of a message's: the session's `totalBytes`).
    public static let most = 4
    public static let maxBytes = 5 << 20
}

/// A file going with a message: the name it goes under (made safe, as the agent gets it), the name the app keeps its
/// bytes under on the phone (empty for one only named under a message already delivered), and how many bytes it is.
public struct OutboxFile: Codable, Equatable, Sendable, Hashable {
    public var name: String
    public var stored: String
    public var size: Int

    public init(name: String, stored: String, size: Int) {
        self.name = name
        self.stored = stored
        self.size = size
    }
}

/// The protocol's hidden characters (`plain::is_hidden`) that count as letters: never in a name.
private func hiddenInName(_ s: Unicode.Scalar) -> Bool {
    [0x115F, 0x1160, 0x3164, 0xFFA0].contains(s.value) || (0x1BCA0...0x1BCA3).contains(s.value)
}

/// The name a file goes under, as the control plane makes it (`link::file_name`), so the phone shows the name the
/// agent gets: only the last part of a path; letters, digits, `. _ - ( ) + ,` and spaces (one at a time), every other
/// character `_`; no dot or space at either end; at most 100 bytes, an extension of up to 10 kept. Nil when nothing is
/// left.
public func sayFileName(_ name: String) -> String? {
    let last = name.split(omittingEmptySubsequences: false, whereSeparator: { $0 == "/" || $0 == "\\" }).last.map(String.init) ?? ""
    var out = String.UnicodeScalarView()
    for s in last.unicodeScalars {
        let p = s.properties
        if (p.isAlphabetic || p.numericType != nil) && !hiddenInName(s) && !p.isWhitespace && p.generalCategory != .format {
            out.append(s)
        } else if ".-_()+,".unicodeScalars.contains(s) {
            out.append(s)
        } else if s == " " {
            if out.last != " " { out.append(s) }
        } else {
            out.append("_")
        }
    }
    var trimmed = String(out)
    while let f = trimmed.unicodeScalars.first, f == "." || f == " " { trimmed.unicodeScalars.removeFirst() }
    while let l = trimmed.unicodeScalars.last, l == "." || l == " " { trimmed.unicodeScalars.removeLast() }
    if trimmed.isEmpty || trimmed.unicodeScalars.allSatisfy({ $0 == "_" }) { return nil }
    if trimmed.utf8.count <= 100 { return trimmed }
    var ext = ""
    if let dot = trimmed.unicodeScalars.lastIndex(of: "."), String(trimmed.unicodeScalars[dot...]).utf8.count <= 10 {
        ext = String(trimmed.unicodeScalars[dot...])
    }
    var stem = String.UnicodeScalarView(trimmed.unicodeScalars.dropLast(ext.unicodeScalars.count))
    // One character off the end at a time, never half of one.
    while String(stem).utf8.count > 100 - ext.utf8.count { stem.removeLast() }
    while let l = stem.last, l == "." || l == " " { stem.removeLast() }
    return String(stem) + ext
}

/// How a file's size reads under its name: `812 KB`, `2.4 MB`.
public func fileSize(_ bytes: Int) -> String {
    if bytes >= 1 << 20 {
        let tenths = (bytes * 10 + (1 << 19)) / (1 << 20)
        return "\(tenths / 10).\(tenths % 10) MB"
    }
    return "\(max(1, (bytes + 512) / 1024)) KB"
}

/// The files a person's message came with, by their names, from the `File: <path>` lines a node puts after the words
/// (before any line of pictures), in order. Only a line naming a file in a session's inbox counts: a path through
/// `fleetlayer/inbox/<session>/`, whose last part is `<message key>-f<n>-<name>`. Each name is made safe again as the
/// control plane makes it, so a line someone typed to look like one can't show hidden or reordering characters.
public func sentFiles(_ text: String) -> [String] { fileLines(text).names }

/// `text` without its file lines at the end, and the names they gave, in order.
func fileLines(_ text: String) -> (rest: String, names: [String]) {
    var lines = text.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
    var names: [String] = []
    while let last = lines.last, let name = inboxFileName(last.trimmingCharacters(in: .whitespaces)) {
        names.insert(name, at: 0)
        lines.removeLast()
    }
    return (lines.joined(separator: "\n"), names)
}

private let inboxName = try! NSRegularExpression(pattern: "^(?:[0-9a-f]{16}|[0-9]+-[0-9a-f]+)-f[1-9][0-9]*-(.+)$")

/// The file's name from a line `File: <path>`, when the path's last part is one a node keeps a file under.
private func inboxFileName(_ line: String) -> String? {
    guard line.hasPrefix("File: ") else { return nil }
    let path = String(line.dropFirst(6))
    guard path.hasPrefix("/") else { return nil }
    let parts = path.split(separator: "/", omittingEmptySubsequences: false).map(String.init)
    guard parts.count >= 4, parts[parts.count - 3] == "inbox", parts[parts.count - 4] == "fleetlayer" else { return nil }
    let last = parts[parts.count - 1]
    guard let match = inboxName.firstMatch(in: last, range: NSRange(last.startIndex..., in: last)),
          let range = Range(match.range(at: 1), in: last) else { return nil }
    let name = String(last[range])
    // Exactly as the control plane would name it, or not one it kept.
    return sayFileName(name) == name ? name : nil
}

/// What one message to a session may carry with its words: pictures (none when it takes none), how big each picture is
/// made at most, files (none when it takes none), how big each file may be, and how big they may all be together.
public struct AttachLimits: Equatable, Sendable {
    public var pictures: Int
    public var pictureBytes: Int
    public var files: Int
    public var fileBytes: Int
    public var total: Int

    public init(pictures: Int, pictureBytes: Int, files: Int, fileBytes: Int, total: Int) {
        self.pictures = pictures
        self.pictureBytes = pictureBytes
        self.files = files
        self.fileBytes = fileBytes
        self.total = total
    }

    /// As `session` takes them; `pictures` says whether it takes pictures (its node's version may decide).
    public init(_ session: Session, pictures: Bool) {
        self.init(
            pictures: pictures ? session.mostPictures : 0,
            pictureBytes: session.pictureBytes,
            files: session.mostFiles,
            fileBytes: session.fileBytes,
            total: session.takesFiles ? session.attachedBytes : (session.capabilities?.say?.pictures?.totalBytes ?? SayImage.maxTotal)
        )
    }
}

/// Whether a file's first bytes say it's a picture, to be drawn afresh as a JPEG (or refused when it can't be, never
/// sent as it is, with its metadata): a PNG, JPEG, GIF or WebP, a TIFF or a raw photo built on one, a JPEG XL, or a
/// HEIC, HEIF or AVIF (an ISO media file of a picture's brand). Only the first bytes are read.
public func pictureLike(_ data: Data) -> Bool {
    if imageType(of: data) != nil { return true }
    let head = [UInt8](data.prefix(12))
    func starts(_ bytes: [UInt8]) -> Bool { head.count >= bytes.count && Array(head[0..<bytes.count]) == bytes }
    // TIFF (and the raw photos built on it, DNG among them), and JPEG XL's container.
    if starts([0x49, 0x49, 0x2A, 0x00]) || starts([0x4D, 0x4D, 0x00, 0x2A]) { return true }
    if starts([0, 0, 0, 0x0C, 0x4A, 0x58, 0x4C, 0x20]) { return true }
    guard head.count == 12, Array(head[4..<8]) == Array("ftyp".utf8) else { return false }
    let brand = String(decoding: head[8..<12], as: UTF8.self)
    return ["heic", "heix", "hevc", "hevx", "heim", "heis", "mif1", "msf1", "avif", "avis"].contains(brand)
}

/// The name a picture goes under when it's sent as a file (to a session that takes files but not pictures): a JPEG's.
public func pictureFileName(_ name: String?) -> String {
    guard let name, !name.isEmpty else { return "picture.jpg" }
    let stem = name.contains(".") ? String(name[..<name.lastIndex(of: ".")!]) : name
    return (stem.trimmingCharacters(in: .whitespaces).isEmpty ? "picture" : stem) + ".jpg"
}
