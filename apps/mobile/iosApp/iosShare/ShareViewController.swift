import Intents
import Shared
import SwiftUI
import UIKit
import UniformTypeIdentifiers

/// The share extension's principal class: loads the pictures and files another app shared, then shows the share
/// sheet's SwiftUI screen (ShareSheetView.swift, driven by the shared Kotlin in ShareSheet.kt) to send them to a session. The session the system suggested in the share
/// sheet's top row (an INSendMessageIntent the app donated) is picked to start with.
final class ShareViewController: UIViewController {
    /// As many pictures, and as many files, as a message takes, and as the activation rule lets through.
    private static let most = 4

    /// How many sheets this process has shown, and which one this controller's is. iOS can suspend the process the
    /// moment a request is answered and resume it for the next share, so an end that was due for one sheet must never
    /// reach the next one.
    private static var shares = 0
    private var share = 0
    /// Its request is answered: once the sheet has gone, the process ends.
    private var finished = false

    override func viewDidLoad() {
        super.viewDidLoad()
        Self.shares += 1
        share = Self.shares
        view.backgroundColor = .systemBackground
        // The CryptoKit pieces the shared Kotlin seals with, as the app sets them up: without them the share sheet can't
        // seal, and every message to a machine that takes sealed ones waits for the app (sc-12541).
        if #available(iOS 26.0, *) {
            IosSealingBridge.shared.sealToNode = { x25519, pq, plain in try? AgeSeal.nested(x25519: x25519, pq: pq, plain: plain as Data) }
        }
        PlaneRootKeys.install()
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

    override func didReceiveMemoryWarning() {
        super.didReceiveMemoryWarning()
        // Kotlin's collector doesn't hear iOS's warnings by itself, and the share extension has 120 MB in all (sc-12579).
        ShareMemory.shared.relieve()
    }

    override func viewDidDisappear(_ animated: Bool) {
        super.viewDidDisappear(animated)
        if finished { Self.end(share) }
    }

    /// Ends the extension's process once its sheet is answered. iOS keeps a finished extension's process and reuses it
    /// for the next share, with the last sheet's Compose screen, drawing surfaces and Kotlin heap still in it: that one
    /// went over the share extension's memory limit and was killed as it opened, so every other share closed by itself
    /// (sc-12559). Everything a share leaves for the app is written before its request is answered.
    private static func end(_ share: Int) {
        // A sheet shown since, in this same process, is left alone.
        guard share == shares else { return }
        exit(0)
    }

    private func show(_ items: SharedItems, suggested: String?) {
        var sheet: ShareSheet?
        sheet = ShareViewControllerKt.shareSheet(
            items: items,
            suggested: suggested
        ) { [weak self] sent in
            sheet?.close()
            guard let self, let context = self.extensionContext else { return }
            self.finished = true
            let share = self.share
            if sent.boolValue {
                context.completeRequest(returningItems: nil)
            } else {
                context.cancelRequest(withError: NSError(domain: NSCocoaErrorDomain, code: NSUserCancelledError))
            }
            // iOS suspends the process as soon as the request is answered, before the sheet has gone or any timer
            // fires, and later resumes it for the next share. Asking for a little time keeps it running long enough for
            // the answer to reach the app that shared, and then it ends.
            ProcessInfo.processInfo.performExpiringActivity(withReason: "Ending the share sheet") { expired in
                guard !expired else { return }
                Thread.sleep(forTimeInterval: 0.5)
                DispatchQueue.main.sync { Self.end(share) }
            }
        }
        guard let sheet else { return }
        let screen = UIHostingController(rootView: ShareSheetView(model: ShareSheetModel(sheet)))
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
