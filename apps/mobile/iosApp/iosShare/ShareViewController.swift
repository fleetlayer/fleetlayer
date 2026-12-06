import Intents
import Shared
import UIKit
import UniformTypeIdentifiers

/// The share extension's principal class: loads the pictures and files another app shared, then shows the shared
/// Compose screen (ShareViewController.kt) to send them to a session. The session the system suggested in the share
/// sheet's top row (an INSendMessageIntent the app donated) is picked to start with.
final class ShareViewController: UIViewController {
    /// As many pictures, and as many files, as a message takes, and as the activation rule lets through.
    private static let most = 4

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        let providers = (extensionContext?.inputItems as? [NSExtensionItem] ?? []).flatMap { $0.attachments ?? [] }
        let pictures = providers.filter { $0.hasItemConformingToTypeIdentifier(UTType.image.identifier) }.prefix(Self.most)
        let files = providers
            .filter { !$0.hasItemConformingToTypeIdentifier(UTType.image.identifier) && $0.hasItemConformingToTypeIdentifier(UTType.data.identifier) }
            .prefix(Self.most)
        let suggested = (extensionContext?.intent as? INSendMessageIntent)?.conversationIdentifier
        let shared = Array(pictures) + Array(files)
        let items = SharedItems()
        let limit = items.fileLimit
        // The screen first, so the sheet shows at once; the items arrive in it as they're read.
        show(items, suggested: suggested)
        Task {
            let loaded = await Self.load(shared, fileLimit: limit)
            for (name, data, size, image) in loaded { items.add(name: name, data: data, size: size, image: image) }
            items.finish()
        }
    }

    /// Each provider's picture or file, in order: its name when it has one, its data, its size, and whether it came as a
    /// picture (always drawn afresh, never sent as it is).
    private static func load(_ providers: [NSItemProvider], fileLimit: Int64) async -> [(String?, Data?, Int64, Bool)] {
        var out: [(String?, Data?, Int64, Bool)] = []
        for provider in providers {
            if provider.hasItemConformingToTypeIdentifier(UTType.image.identifier) {
                if let data = await picture(provider) { out.append((provider.suggestedName, data, Int64(data.count), true)) }
            } else if let (name, data, size) = await file(provider, limit: fileLimit) {
                out.append((name, data, size, false))
            }
        }
        return out
    }

    private func show(_ items: SharedItems, suggested: String?) {
        let screen = ShareViewControllerKt.ShareViewController(
            items: items,
            suggested: suggested
        ) { [weak self] sent in
            guard let context = self?.extensionContext else { return }
            if sent.boolValue {
                context.completeRequest(returningItems: nil)
            } else {
                context.cancelRequest(withError: NSError(domain: NSCocoaErrorDomain, code: NSUserCancelledError))
            }
        }
        addChild(screen)
        screen.view.frame = view.bounds
        screen.view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        view.addSubview(screen.view)
        screen.didMove(toParent: self)
    }

    /// A picture's data. A screenshot from the markup screen comes as an image rather than a file, so that's asked
    /// for when there's no data.
    private static func picture(_ provider: NSItemProvider) async -> Data? {
        let data: Data? = await withCheckedContinuation { done in
            provider.loadDataRepresentation(forTypeIdentifier: UTType.image.identifier) { data, _ in done.resume(returning: data) }
        }
        if let data { return data }
        guard provider.canLoadObject(ofClass: UIImage.self) else { return nil }
        return await withCheckedContinuation { done in
            provider.loadObject(ofClass: UIImage.self) { image, _ in done.resume(returning: (image as? UIImage)?.pngData()) }
        }
    }

    /// A file of any kind: its name, its data and its size. Its bytes are read only when it's no bigger than a file
    /// may be (the extension has little memory): a larger one comes without them, to be refused by name.
    private static func file(_ provider: NSItemProvider, limit: Int64) async -> (String?, Data?, Int64)? {
        let suggested = provider.suggestedName
        return await withCheckedContinuation { done in
            // The file is only there until this returns.
            _ = provider.loadFileRepresentation(forTypeIdentifier: UTType.data.identifier) { url, _ in
                guard let url, let size = (try? url.resourceValues(forKeys: [.fileSizeKey]))?.fileSize else {
                    return done.resume(returning: nil)
                }
                let data = Int64(size) <= limit ? try? Data(contentsOf: url) : nil
                done.resume(returning: (suggested ?? url.lastPathComponent, data, Int64(size)))
            }
        }
    }
}
