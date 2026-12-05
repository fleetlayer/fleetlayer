import FleetlayerCore
import ImageIO
import PhotosUI
import SwiftUI
import UniformTypeIdentifiers

/// Pictures picked for a message: made small enough to send, and kept on the phone until the message is delivered.
nonisolated enum Outgoing {
    /// Whether a node of this version takes pictures with a message: from 0.4.15. An older one is refused by the
    /// control plane, so the message box doesn't offer them there. A version that can't be read counts as new.
    static func offered(by version: String?) -> Bool {
        guard let version else { return false }
        let parts = version.split(separator: "-")[0].split(separator: ".").map { Int($0) }
        guard parts.count == 3, let major = parts[0], let minor = parts[1], let patch = parts[2] else { return true }
        return (major, minor, patch) >= (0, 4, 15)
    }

    /// Each fleet's pictures in a folder of their own: tidying one never touches another's.
    private static func folder(_ scope: String = Files.scope) -> URL {
        let url = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent(scope + "outgoing", isDirectory: true)
        try? FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        return url
    }

    /// Keeps a picked picture, returning the name it's kept under; nil when it isn't a picture.
    static func keep(_ data: Data, most: Int = SayImage.maxTotal / SayImage.most) -> String? {
        guard let small = shrink(data, most: most) else { return nil }
        let name = UUID().uuidString.lowercased() + ".jpg"
        do {
            try small.write(to: folder().appendingPathComponent(name), options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
            return name
        } catch {
            return nil
        }
    }

    /// Keeps a picked file exactly as it is, never opened, under a name of the app's own (never the file's), with no
    /// extension anything would open it by; nil when it couldn't be kept.
    static func keepFile(_ data: Data) -> String? {
        let name = UUID().uuidString.lowercased() + ".file"
        do {
            try data.write(to: folder().appendingPathComponent(name), options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
            return name
        } catch {
            return nil
        }
    }

    /// Everything kept for a fleet goes, when it's disconnected.
    static func forget(scope: String) {
        try? FileManager.default.removeItem(at: folder(scope))
    }

    static func read(_ name: String, scope: String = Files.scope) -> Data? {
        // Only a name this file gave out: never a path.
        guard !name.contains("/"), !name.hasPrefix(".") else { return nil }
        return try? Data(contentsOf: folder(scope).appendingPathComponent(name))
    }

    static func remove(_ name: String) {
        guard !name.contains("/"), !name.hasPrefix(".") else { return }
        try? FileManager.default.removeItem(at: folder().appendingPathComponent(name))
    }

    /// Removes pictures no message holds any more, once they're a day old (one being attached now is newer).
    static func tidy(keeping: Set<String>) {
        let files = (try? FileManager.default.contentsOfDirectory(at: folder(), includingPropertiesForKeys: [.contentModificationDateKey])) ?? []
        for url in files where !keeping.contains(url.lastPathComponent) {
            let changed = (try? url.resourceValues(forKeys: [.contentModificationDateKey]))?.contentModificationDate ?? .distantPast
            if changed.timeIntervalSinceNow < -86400 { try? FileManager.default.removeItem(at: url) }
        }
    }

    /// The picture as a JPEG of at most 2,048 points a side and `most` bytes (by default a quarter of what one message
    /// may carry, so four always fit). Drawn afresh, so nothing of the original's metadata (where it was taken, the camera) goes with it.
    static func shrink(_ data: Data, most: Int = SayImage.maxTotal / SayImage.most) -> Data? {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil), CGImageSourceGetCount(source) > 0 else { return nil }
        for (side, quality) in [(2048, 0.85), (2048, 0.7), (1600, 0.7), (1280, 0.6), (1024, 0.5), (768, 0.5)] {
            let options: [CFString: Any] = [
                kCGImageSourceCreateThumbnailFromImageAlways: true, kCGImageSourceCreateThumbnailWithTransform: true,
                kCGImageSourceThumbnailMaxPixelSize: side, kCGImageSourceShouldCacheImmediately: true,
            ]
            guard let image = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) else { return nil }
            let out = NSMutableData()
            guard let to = CGImageDestinationCreateWithData(out, UTType.jpeg.identifier as CFString, 1, nil) else { return nil }
            CGImageDestinationAddImage(to, image, [kCGImageDestinationLossyCompressionQuality: quality] as CFDictionary)
            guard CGImageDestinationFinalize(to) else { return nil }
            if out.length <= most { return out as Data }
        }
        return nil
    }

    nonisolated(unsafe) private static let small = NSCache<NSString, UIImage>()

    /// A small copy for showing in the message box and the conversation.
    static func thumb(_ name: String) -> UIImage? {
        if let held = small.object(forKey: name as NSString) { return held }
        guard let data = read(name), let source = CGImageSourceCreateWithData(data as CFData, nil) else { return nil }
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true, kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: 480,
        ]
        guard let cg = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) else { return nil }
        let image = UIImage(cgImage: cg)
        small.setObject(image, forKey: name as NSString)
        return image
    }
}

/// One of a message's pictures, small.
struct OutgoingThumb: View {
    let name: String
    var side: CGFloat = 64
    /// A tap shows it on the whole screen.
    var opens = false
    @State private var image: UIImage?
    @State private var open = false
    @State private var large: UIImage?

    var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: 10).fill(.fill.tertiary)
            if let image { Image(uiImage: image).resizable().scaledToFill() }
        }
        .frame(width: side, height: side)
        .clipShape(RoundedRectangle(cornerRadius: 10))
        .accessibilityLabel("Picture")
        .onTapGesture { if opens, image != nil { open = true } }
        .accessibilityAddTraits(opens ? .isButton : [])
        .fullScreenCover(isPresented: $open) {
            if let image {
                ImageLook(image: large ?? image, caption: "")
                    .task {
                        let name = name
                        large = await Task.detached(priority: .userInitiated) { Outgoing.read(name).flatMap { UIImage(data: $0) } }.value
                    }
            }
        }
        .task(id: name) {
            let name = name
            image = await Task.detached(priority: .userInitiated) { Outgoing.thumb(name) }.value
        }
    }
}

/// A message's pictures in the conversation, before the session shows its own copy.
struct OutgoingRow: View {
    let names: [String]

    var body: some View {
        if !names.isEmpty {
            HStack(spacing: 6) { ForEach(names, id: \.self) { OutgoingThumb(name: $0, side: 96, opens: true) } }
        }
    }
}

/// A file going with a message, or that went with one: its symbol, its name on one line (cut in the middle, so its
/// extension shows), and its size under it when it's known. Never opened on the phone: only named.
struct FileChip: View {
    let name: String
    var size: Int?

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: "doc").font(.system(size: 18)).foregroundStyle(.secondary)
            VStack(alignment: .leading, spacing: 1) {
                Text(name).font(.footnote).lineLimit(1).truncationMode(.middle)
                if let size { Text(fileSize(size)).font(.caption).foregroundStyle(.secondary) }
            }
        }
        .padding(.leading, 10).padding(.trailing, 12).padding(.vertical, 6)
        .frame(minHeight: 44)
        .frame(maxWidth: 240, alignment: .leading)
        .background(.fill.tertiary, in: RoundedRectangle(cornerRadius: 10))
        .accessibilityElement(children: .combine)
    }
}

/// A message's files, one under another: as the phone sent them, or by the names its node gave them.
struct FileRows: View {
    var files: [OutboxFile] = []
    var names: [String] = []

    var body: some View {
        if !files.isEmpty || !names.isEmpty {
            VStack(alignment: .trailing, spacing: 5) {
                if files.isEmpty {
                    ForEach(Array(names.enumerated()), id: \.offset) { FileChip(name: $0.element) }
                } else {
                    ForEach(files, id: \.self) { FileChip(name: $0.name, size: $0.size) }
                }
            }
        }
    }
}

/// The camera, for one picture.
struct Camera: UIViewControllerRepresentable {
    static var there: Bool { UIImagePickerController.isSourceTypeAvailable(.camera) }
    let taken: (Data) -> Void
    @Environment(\.dismiss) private var dismiss

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    func makeUIViewController(context: Context) -> UIImagePickerController {
        let picker = UIImagePickerController()
        picker.sourceType = .camera
        picker.delegate = context.coordinator
        return picker
    }

    func updateUIViewController(_ picker: UIImagePickerController, context: Context) {}

    final class Coordinator: NSObject, UIImagePickerControllerDelegate, UINavigationControllerDelegate {
        let parent: Camera
        init(_ parent: Camera) { self.parent = parent }

        func imagePickerController(_ picker: UIImagePickerController, didFinishPickingMediaWithInfo info: [UIImagePickerController.InfoKey: Any]) {
            if let data = (info[.originalImage] as? UIImage)?.jpegData(compressionQuality: 0.9) { parent.taken(data) }
            parent.dismiss()
        }

        func imagePickerControllerDidCancel(_ picker: UIImagePickerController) { parent.dismiss() }
    }
}
