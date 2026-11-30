import FleetlayerCore
import SwiftUI
import UIKit

/// Images the chat has read, kept while the app runs: a row drawn again doesn't read its image again.
@MainActor
final class ImageShelf {
    static let shared = ImageShelf()
    private let kept = NSCache<NSString, UIImage>()

    private init() { kept.totalCostLimit = 96 << 20 }

    func image(_ key: String) -> UIImage? { kept.object(forKey: key as NSString) }

    func keep(_ image: UIImage, _ key: String) {
        kept.setObject(image, forKey: key as NSString, cost: Int(image.size.width * image.size.height * image.scale * image.scale * 4))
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

    private var key: String { "\(session.address)|\(agent ?? "")|\(item.offset)|\(shown.path)" }

    var body: some View {
        VStack(alignment: .leading, spacing: 5) {
            Group {
                if let image {
                    Button { open = true } label: {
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
            if let image { ImageLook(image: image, caption: shown.caption) }
        }
    }

    private func load() async {
        if let kept = ImageShelf.shared.image(key) {
            image = kept
            return
        }
        failed = false
        guard let data = await model.image(session, shown, in: item, agent: agent),
            let decoded = await Task.detached(priority: .userInitiated, operation: { UIImage(data: data)?.preparingForDisplay() }).value
        else {
            failed = true
            return
        }
        ImageShelf.shared.keep(decoded, key)
        image = decoded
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
