import Foundation

/// Sends what's in the outbox: each session's messages in the order they were written, one at a time, saving the
/// outbox before a message goes out and after its answer, so closing the app at any point loses and repeats nothing.
public actor Sender<T: Transport> {
    public private(set) var outbox: Outbox
    private let client: Client<T>
    private let save: @Sendable (Outbox) async -> Void
    private var draining = false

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
            let outcome = await client.say(message)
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
