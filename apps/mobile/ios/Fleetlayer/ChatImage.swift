import CryptoKit
import FleetlayerCore
import ImageIO
import SwiftUI
import UIKit

/// Images the chat has read. Their bytes are kept on the phone (the cache folder, which iOS may empty), so an image
/// is fetched from the fleet once; small pictures made from them are kept while the app runs.
@MainActor
final class ImageShelf {
    static let shared = ImageShelf()
    private let kept = NSCache<NSString, UIImage>()

    private init() { kept.totalCostLimit = 64 << 20 }

    func image(_ key: String) -> UIImage? { kept.object(forKey: key as NSString) }

    func keep(_ image: UIImage, _ key: String) {
        kept.setObject(image, forKey: key as NSString, cost: Int(image.size.width * image.size.height * image.scale * image.scale * 4))
    }

    nonisolated static func file(_ key: String) -> URL {
        let folder = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0].appendingPathComponent("images")
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let name = SHA256.hash(data: Data(key.utf8)).map { String(format: "%02x", $0) }.joined()
        return folder.appendingPathComponent(name)
    }

    nonisolated static func forget() {
        try? FileManager.default.removeItem(at: file("").deletingLastPathComponent())
    }
}

/// Drawing an image's bytes safely: only a PNG, JPEG, GIF or WebP by its first bytes and by what the decoder itself
/// says it is, never more pixels than a phone can hold, and never the whole bitmap when a smaller one will do.
enum SafeImage {
    /// The most pixels an image may say it has: past this it isn't decoded at all.
    nonisolated static let pixelsMax = 40_000_000
    /// One image is decoded at a time: a large one's working memory is never doubled by its neighbour's.
    nonisolated private static let turn = DispatchQueue(label: "ai.fleetlayer.mobile.images", qos: .userInitiated)

    nonisolated static func drawn(_ data: Data, side: Int) async -> UIImage? {
        await withCheckedContinuation { done in
            turn.async { done.resume(returning: draw(data, side: side)) }
        }
    }

    nonisolated private static let kinds: [String: String] = [
        "png": "public.png", "jpeg": "public.jpeg", "gif": "com.compuserve.gif", "webp": "org.webmproject.webp",
    ]

    nonisolated private static func draw(_ data: Data, side: Int) -> UIImage? {
        guard let kind = imageType(of: data), let uti = kinds[kind] else { return nil }
        // The decoder is told the one kind to try, and must agree that's what it found.
        let options = [kCGImageSourceTypeIdentifierHint: uti, kCGImageSourceShouldCache: false] as CFDictionary
        guard let source = CGImageSourceCreateWithData(data as CFData, options),
            CGImageSourceGetType(source) as String? == uti,
            let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
            let width = properties[kCGImagePropertyPixelWidth] as? Int,
            let height = properties[kCGImagePropertyPixelHeight] as? Int,
            width > 0, height > 0, width <= 30_000, height <= 30_000, width * height <= pixelsMax
        else { return nil }
        let small = [
            kCGImageSourceCreateThumbnailFromImageAlways: true, kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: side, kCGImageSourceShouldCacheImmediately: true,
        ] as CFDictionary
        return CGImageSourceCreateThumbnailAtIndex(source, 0, small).map { UIImage(cgImage: $0) }
    }
}

/// An image an agent shows in its message. Its place is a fixed height, so the chat doesn't jump when it arrives.
struct ChatImage: View {
    @Environment(AppModel.self) private var model
    let session: Session
    let agent: String?
    let item: ItemID
    let shown: ShownImage

    @State private var image: UIImage?
    @State private var failed = false
    @State private var open = false
    @State private var bytes: Data?
    @State private var large: UIImage?

    /// The session by its ID as well as its tab: a new session in the same tab never shows an old one's image.
    private var key: String { "\(session.address)|\(session.sessionId)|\(agent ?? "")|\(item.offset)|\(shown.path)" }

    var body: some View {
        VStack(alignment: .leading, spacing: 5) {
            Group {
                if let image {
                    Button {
                        large = nil
                        open = true
                    } label: {
                        Image(uiImage: image).resizable().scaledToFit()
                            .clipShape(RoundedRectangle(cornerRadius: 12))
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(shown.caption.isEmpty ? "Image" : shown.caption)
                } else {
                    RoundedRectangle(cornerRadius: 12).fill(.fill.quaternary)
                        .overlay {
                            if failed {
                                Button { Task { await load() } } label: {
                                    Label("Can't show this image", systemImage: "arrow.clockwise").font(.footnote)
                                }
                                .foregroundStyle(.secondary)
                            } else {
                                ProgressView()
                            }
                        }
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
            .frame(height: 220)
            if !shown.caption.isEmpty {
                Text(shown.caption).font(.caption).foregroundStyle(.secondary)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .task(id: key) { await load() }
        .fullScreenCover(isPresented: $open) {
            if let image {
                // The chat's small picture at once, a sharper one for zooming when it's ready.
                ImageLook(image: large ?? image, caption: shown.caption)
                    .task {
                        guard large == nil, let bytes else { return }
                        large = await SafeImage.drawn(bytes, side: 4096)
                    }
            }
        }
    }

    private func load() async {
        if let kept = ImageShelf.shared.image(key) {
            image = kept
            return
        }
        failed = false
        let key = key
        let file = ImageShelf.file(key)
        var data = await Task.detached(priority: .userInitiated) { try? Data(contentsOf: file) }.value
        if data == nil {
            data = await model.image(session, shown, in: item, agent: agent)
            if let data { Task.detached(priority: .utility) { try? data.write(to: file, options: .atomic) } }
        }
        guard let data, let drawn = await SafeImage.drawn(data, side: 1600) else {
            failed = true
            return
        }
        bytes = data
        ImageShelf.shared.keep(drawn, key)
        image = drawn
    }
}

/// An image on the whole screen: pinch or double tap to zoom, drag down or tap Done to close.
private struct ImageLook: View {
    @Environment(\.dismiss) private var dismiss
    let image: UIImage
    let caption: String

    var body: some View {
        NavigationStack {
            ZoomView(image: image)
                .ignoresSafeArea()
                .background(.black)
                .toolbar {
                    ToolbarItem(placement: .topBarLeading) { Button("Done") { dismiss() } }
                    ToolbarItem(placement: .topBarTrailing) {
                        ShareLink(item: Image(uiImage: image), preview: SharePreview(caption.isEmpty ? "Image" : caption, image: Image(uiImage: image)))
                    }
                }
                .toolbarBackground(.hidden, for: .navigationBar)
        }
        .preferredColorScheme(.dark)
    }
}

private struct ZoomView: UIViewRepresentable {
    let image: UIImage

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeUIView(context: Context) -> UIScrollView {
        let scroll = UIScrollView()
        scroll.minimumZoomScale = 1
        scroll.maximumZoomScale = 6
        scroll.showsVerticalScrollIndicator = false
        scroll.showsHorizontalScrollIndicator = false
        scroll.contentInsetAdjustmentBehavior = .never
        scroll.backgroundColor = .black
        scroll.delegate = context.coordinator
        let view = UIImageView(image: image)
        view.contentMode = .scaleAspectFit
        view.frame = scroll.bounds
        view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        scroll.addSubview(view)
        context.coordinator.view = view
        let twice = UITapGestureRecognizer(target: context.coordinator, action: #selector(Coordinator.twice(_:)))
        twice.numberOfTapsRequired = 2
        scroll.addGestureRecognizer(twice)
        return scroll
    }

    func updateUIView(_ scroll: UIScrollView, context: Context) {}

    final class Coordinator: NSObject, UIScrollViewDelegate {
        weak var view: UIImageView?

        func viewForZooming(in scrollView: UIScrollView) -> UIView? { view }

        @objc func twice(_ tap: UITapGestureRecognizer) {
            guard let scroll = tap.view as? UIScrollView else { return }
            if scroll.zoomScale > 1 {
                scroll.setZoomScale(1, animated: true)
            } else {
                let point = tap.location(in: view)
                let size = CGSize(width: scroll.bounds.width / 3, height: scroll.bounds.height / 3)
                scroll.zoom(to: CGRect(x: point.x - size.width / 2, y: point.y - size.height / 2, width: size.width, height: size.height), animated: true)
            }
        }
    }
}
