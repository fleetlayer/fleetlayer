import FleetlayerCore
import PhotosUI
import SwiftUI
import UIKit

/// Pictures saved to use as icons (a logo from the photo library, a website's own icon). They stay on this phone.
enum IconPictures {
    nonisolated private static var folder: URL {
        let url = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0].appendingPathComponent("icon-pictures")
        try? FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        return url
    }

    nonisolated(unsafe) private static let held = NSCache<NSString, UIImage>()

    /// Keeps a picture, made small (192 points a side at most, its shape kept), and answers its file's name.
    nonisolated static func keep(_ data: Data) -> String? {
        guard let image = UIImage(data: data), image.size.width > 0, image.size.height > 0 else { return nil }
        let scale = min(1, 192 / max(image.size.width, image.size.height))
        let size = CGSize(width: max(1, image.size.width * scale), height: max(1, image.size.height * scale))
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        format.opaque = false
        let small = UIGraphicsImageRenderer(size: size, format: format).image { _ in image.draw(in: CGRect(origin: .zero, size: size)) }
        guard let png = small.pngData() else { return nil }
        let name = UUID().uuidString.lowercased() + ".png"
        do {
            try png.write(to: folder.appendingPathComponent(name), options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
            return name
        } catch {
            return nil
        }
    }

    nonisolated static func image(_ name: String) -> UIImage? {
        if let image = held.object(forKey: name as NSString) { return image }
        // A file's name only, never a path.
        guard !name.contains("/"), let image = UIImage(contentsOfFile: folder.appendingPathComponent(name).path) else { return nil }
        held.setObject(image, forKey: name as NSString)
        return image
    }

    nonisolated static func remove(_ name: String) {
        guard !name.contains("/") else { return }
        held.removeObject(forKey: name as NSString)
        try? FileManager.default.removeItem(at: folder.appendingPathComponent(name))
    }

    /// A website's own icon, the largest PNG it offers: from the links in its front page, else the usual places.
    nonisolated static func favicon(_ typed: String) async -> Data? {
        var host = typed.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        for scheme in ["https://", "http://"] where host.hasPrefix(scheme) { host.removeFirst(scheme.count) }
        host = String(host.split(separator: "/").first ?? "")
        guard host.contains("."), !host.contains(" "), let base = URL(string: "https://\(host)/") else { return nil }
        let session = URLSession(configuration: .ephemeral)
        defer { session.finishTasksAndInvalidate() }
        func get(_ url: URL) async -> Data? {
            var request = URLRequest(url: url)
            request.timeoutInterval = 8
            guard url.scheme == "https", let (data, answer) = try? await session.data(for: request),
                (answer as? HTTPURLResponse)?.statusCode == 200, data.count < 2_000_000, UIImage(data: data) != nil
            else { return nil }
            return data
        }
        var found: [(url: URL, rank: Int)] = []
        var page = URLRequest(url: base)
        page.timeoutInterval = 8
        if let (data, answer) = try? await session.data(for: page) {
            let start = data.prefix(300_000)
            let html = String(data: start, encoding: .utf8) ?? String(data: start, encoding: .isoLatin1) ?? ""
            let from = answer.url ?? base
            func value(_ name: String, in tag: String) -> String? {
                guard let match = tag.range(of: "\\b\(name)\\s*=\\s*(\"[^\"]*\"|'[^']*'|[^\\s>]+)", options: [.regularExpression, .caseInsensitive]) else { return nil }
                let whole = tag[match]
                guard let equals = whole.firstIndex(of: "=") else { return nil }
                return whole[whole.index(after: equals)...].trimmingCharacters(in: CharacterSet(charactersIn: "\"' \t\n"))
            }
            var rest = html[...]
            while let tag = rest.range(of: "<link\\b[^>]*>", options: [.regularExpression, .caseInsensitive]) {
                let text = String(rest[tag])
                rest = rest[tag.upperBound...]
                guard let rel = value("rel", in: text)?.lowercased(), rel.contains("icon"), let href = value("href", in: text),
                    let url = URL(string: href, relativeTo: from)?.absoluteURL
                else { continue }
                let side = value("sizes", in: text).flatMap { Int($0.lowercased().split(separator: "x").first ?? "") } ?? 0
                let png = url.path.lowercased().hasSuffix(".png") || value("type", in: text)?.lowercased() == "image/png"
                // PNGs before the rest, the home-screen icon before a tab's, larger before smaller.
                found.append((url, (png ? 10_000 : 0) + (rel.contains("apple") ? 180 : 0) + side))
            }
        }
        var tries = found.sorted { $0.rank > $1.rank }.map(\.url)
        tries += ["apple-touch-icon.png", "favicon.png", "favicon.ico"].compactMap { URL(string: $0, relativeTo: base)?.absoluteURL }
        for url in tries.prefix(8) {
            if let data = await get(url) { return data }
        }
        return nil
    }
}

/// An icon, whichever kind it is, in a rounded square.
struct IconView: View {
    let choice: IconChoice
    var size: CGFloat = 26

    var body: some View {
        if let name = choice.image, let image = IconPictures.image(name) {
            Image(uiImage: image).resizable().scaledToFit()
                .frame(width: size, height: size)
                .clipShape(RoundedRectangle(cornerRadius: size * 0.26))
                .accessibilityHidden(true)
        } else {
            IconSquare(icon: choice.icon ?? SessionIcon(text: ""), size: size)
        }
    }
}

/// Adds a picture to the saved ones: from the photo library, or a website's icon.
struct AddPicture: View {
    @Environment(AppModel.self) private var model
    /// Called with the new picture's name.
    var added: (String) -> Void = { _ in }
    @State private var picking = false
    @State private var picked: PhotosPickerItem?
    @State private var asking = false
    @State private var site = ""
    @State private var busy = false
    @State private var problem: String?

    var body: some View {
        Menu {
            Button("Photo Library", systemImage: "photo.on.rectangle") { picking = true }
            Button("From a website", systemImage: "globe") {
                site = ""
                asking = true
            }
        } label: {
            if busy { ProgressView() } else { Label("Add a picture", systemImage: "plus") }
        }
        .disabled(busy)
        .photosPicker(isPresented: $picking, selection: $picked, matching: .images)
        .onChange(of: picked) { _, item in
            guard let item else { return }
            picked = nil
            take { try? await item.loadTransferable(type: Data.self) }
        }
        .alert("Website", isPresented: $asking) {
            TextField("example.com", text: $site)
                .keyboardType(.URL)
                .autocorrectionDisabled()
                .textInputAutocapitalization(.never)
            Button("Cancel", role: .cancel) {}
            Button("Get icon") {
                let site = site
                take(or: "No icon found there.") { await IconPictures.favicon(site) }
            }
        }
        .alert("Not added", isPresented: Binding(get: { problem != nil }, set: { if !$0 { problem = nil } })) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(problem ?? "")
        }
    }

    private func take(or failed: String = "That picture couldn't be read.", _ load: @escaping @Sendable () async -> Data?) {
        busy = true
        Task {
            let name = await Task.detached { await load().flatMap { IconPictures.keep($0) } }.value
            busy = false
            guard let name else {
                problem = failed
                return
            }
            model.settings.pictures.append(name)
            added(name)
        }
    }
}
