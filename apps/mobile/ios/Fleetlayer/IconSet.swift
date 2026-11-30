import CoreText
import SwiftUI

/// The icons a session or a group can have, by name: Phosphor's filled set, carried as one font. The names are the
/// set's own, so every client that carries the set draws the same icon for a name.
enum IconSet {
    struct Icon: Decodable, Identifiable, Sendable {
        /// The icon's name (`rocket`, `git-branch`).
        let n: String
        /// Where it is in the font.
        let c: UInt32
        /// Other words it's found by.
        let t: String

        var id: String { n }
        var glyph: String { Unicode.Scalar(c).map { String(Character($0)) } ?? "" }
    }

    /// The font's name once it's registered; nil when the app was built without it.
    static let font: String? = {
        guard let url = Bundle.main.url(forResource: "Phosphor-Fill", withExtension: "ttf") else { return nil }
        CTFontManagerRegisterFontsForURL(url as CFURL, .process, nil)
        guard let provider = CGDataProvider(url: url as CFURL), let font = CGFont(provider) else { return nil }
        return font.postScriptName as String?
    }()

    static let all: [Icon] = {
        guard let url = Bundle.main.url(forResource: "PhosphorFill", withExtension: "json"),
            let data = try? Data(contentsOf: url)
        else { return [] }
        return (try? JSONDecoder().decode([Icon].self, from: data)) ?? []
    }()

    private static let byName = Dictionary(all.map { ($0.n, $0) }, uniquingKeysWith: { a, _ in a })

    static func icon(_ name: String) -> Icon? { byName[name] }

    /// The ones offered before anything is searched for.
    static let common: [Icon] = [
        "terminal", "code", "robot", "rocket", "bug", "gear", "wrench", "hammer", "database", "cloud", "globe", "lock",
        "key", "shield-check", "lightning", "fire", "star", "heart", "flag", "bookmark-simple", "folder", "file-text",
        "book-open", "pencil-simple", "chat-circle", "envelope", "bell", "calendar", "clock", "chart-line", "chart-bar",
        "currency-dollar", "credit-card", "shopping-cart", "package", "truck", "house", "buildings", "user", "users",
        "brain", "lightbulb", "magnifying-glass", "eye", "camera", "image", "music-note", "play", "game-controller",
        "device-mobile", "desktop", "laptop", "cpu", "hard-drives", "git-branch", "test-tube", "flask", "leaf", "sun",
        "moon", "coffee", "paint-brush", "palette", "puzzle-piece", "target", "trophy",
    ].compactMap { byName[$0] }

    /// Icons whose name or other words hold every word typed, names that start with it first.
    static func search(_ typed: String, limit: Int = 120) -> [Icon] {
        let words = typed.lowercased().split(whereSeparator: { !$0.isLetter && !$0.isNumber }).map(String.init)
        guard !words.isEmpty else { return common }
        let found = all.filter { icon in words.allSatisfy { icon.n.contains($0) || icon.t.contains($0) } }
        let first = words[0]
        return Array(found.sorted { a, b in
            let (pa, pb) = (a.n.hasPrefix(first), b.n.hasPrefix(first))
            if pa != pb { return pa }
            let (na, nb) = (a.n.contains(first), b.n.contains(first))
            if na != nb { return na }
            return a.n < b.n
        }.prefix(limit))
    }
}
