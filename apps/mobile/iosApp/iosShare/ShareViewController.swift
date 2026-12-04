import Intents
import Shared
import UIKit
import UniformTypeIdentifiers

/// The share extension's principal class: loads the pictures another app shared, then shows the shared Compose screen
/// (ShareViewController.kt) to send them to a session. The session the system suggested in the share sheet's top row
/// (an INSendMessageIntent the app donated) is picked to start with.
final class ShareViewController: UIViewController {
    /// As many pictures as a message takes, and as the activation rule lets through.
    private static let most = 4

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        let providers = (extensionContext?.inputItems as? [NSExtensionItem] ?? [])
            .flatMap { $0.attachments ?? [] }
            .filter { $0.hasItemConformingToTypeIdentifier(UTType.image.identifier) }
            .prefix(Self.most)
        let suggested = (extensionContext?.intent as? INSendMessageIntent)?.conversationIdentifier
        let shared = Array(providers)
        Task {
            let pictures = await Self.load(shared)
            show(pictures, suggested: suggested)
        }
    }

    private func show(_ pictures: [Data], suggested: String?) {
        let screen = ShareViewControllerKt.ShareViewController(
            pictures: pictures,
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

    /// Each provider's picture as data, in order. A screenshot from the markup screen comes as an image rather than a
    /// file, so that's asked for when there's no data.
    private static func load(_ providers: [NSItemProvider]) async -> [Data] {
        var pictures: [Data] = []
        for provider in providers {
            if let data = await picture(provider) { pictures.append(data) }
        }
        return pictures
    }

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
}
