import Foundation

/// Sends what's in the outbox: each session's messages in the order they were written, one at a time, saving the
/// outbox before a message goes out and after its answer, so closing the app at any point loses and repeats nothing.
public actor Sender<T: Transport> {
    public private(set) var outbox: Outbox
    private let client: Client<T>
    private let save: @Sendable (Outbox) async -> Void
    private var draining = false
    /// The last tries, newest last: which message, when it went out, how long its answer took and what it was. For
    /// finding out why a message didn't arrive or went out more than once; `tried` is told of each.
    public private(set) var tries: [SayTry] = []
    private var tried: (@Sendable ([SayTry]) async -> Void)?

    private var picture: (@Sendable (String) async -> Data?)?

    /// How a message's pictures and files are read from the phone's storage, by the names the outbox holds.
    public func pictures(_ read: @escaping @Sendable (String) async -> Data?) {
        picture = read
    }

    /// A message's pictures, or nil when one can't be read or isn't a picture that can be sent.
    private func read(_ names: [String]) async -> [SayImage]? {
        var out: [SayImage] = []
        for name in names {
            guard let bytes = await picture?(name), let image = SayImage(bytes) else { return nil }
            out.append(image)
        }
        return out
    }

    /// A message's files, or nil when one can't be read, is over the size a file may be, or has no name that can go.
    private func readFiles(_ files: [OutboxFile]) async -> [SayFile]? {
        var out: [SayFile] = []
        for file in files {
            guard let bytes = await picture?(file.stored), let sayFile = SayFile(name: file.name, bytes: bytes) else { return nil }
            out.append(sayFile)
        }
        return out
    }

    /// Has every try reported as it's answered (the app writes them to a file).
    public func report(_ tried: @escaping @Sendable ([SayTry]) async -> Void) {
        self.tried = tried
    }

    /// `outbox` is what was saved last time; `save` writes it to the phone's storage.
    public init(_ client: Client<T>, outbox: Outbox, save: @escaping @Sendable (Outbox) async -> Void) {
        self.client = client
        self.outbox = outbox
        // Messages that were on their way when the app closed go again under their own IDs.
        self.outbox.recover()
        self.save = save
    }

    public func enqueue(_ message: OutboxMessage) async {
        outbox.enqueue(message)
        await save(outbox)
    }

    /// A change the person makes to a waiting message (edit, discard, send anyway).
    public func change(_ change: @Sendable (inout Outbox) -> Void) async {
        change(&outbox)
        await save(outbox)
    }

    /// Sends everything that can go now. True when something is left to try again later (the session was busy, its
    /// node offline, or no answer came): the app calls this again after a wait.
    @discardableResult
    public func drain() async -> Bool {
        // One pass at a time: a second caller's messages are picked up by the pass already running.
        guard !draining else { return false }
        draining = true
        defer { draining = false }
        var later = Set<String>()
        while let to = outbox.ready.first(where: { !later.contains($0) }), let message = outbox.next(for: to) {
            outbox.sending(message.id)
            await save(outbox)
            let began = Date.now
            let outcome: SendOutcome
            // Never sent without them: the words alone would say something else.
            if let pictures = await read(message.images ?? []) {
                if let files = await readFiles(message.files ?? []) {
                    outcome = await client.say(message, images: pictures, files: files)
                } else {
                    outcome = .refused("A file of this message is no longer on the phone.")
                }
            } else {
                outcome = .refused("A picture of this message is no longer on the phone.")
            }
            tries.append(SayTry(id: message.id, to: to, at: began, took: Date.now.timeIntervalSince(began), outcome: "\(outcome)"))
            if tries.count > 60 { tries.removeFirst(tries.count - 60) }
            await tried?(tries)
            outbox.record(message.id, outcome)
            await save(outbox)
            switch outcome {
            case .tryLater, .noAnswer: later.insert(to)
            default: break
            }
        }
        return !later.isEmpty
    }
}

/// One try at sending a message, as the app saw it.
public struct SayTry: Codable, Equatable, Sendable {
    public var id: String
    public var to: String
    public var at: Date
    public var took: TimeInterval
    public var outcome: String
}
