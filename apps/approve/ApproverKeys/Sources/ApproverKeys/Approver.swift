import FleetlayerCore
import Foundation
import LocalAuthentication

/// A Touch ID or Face ID prompt the person has just answered, to sign one approval with. It's used once, by one task.
public struct AnsweredPrompt: @unchecked Sendable {
    let context: LAContext

    public init(_ context: LAContext) {
        self.context = context
    }
}

/// The control plane as an enrolled approver device: every call signed by one of the device's keys.
///
/// The rule it keeps: a decision is signed from an `ApprovalAnswer` this fetched, which is also what the screen is
/// drawn from. Nothing else (an argument, an event, a list row) can be approved.
public struct Approver<T: Transport>: Sendable {
    public var client: Client<T>
    public var keys: ApproverKeys
    /// The key's ID from enrolment (`apk_…`).
    public var keyID: String
    /// The fleet the device saved when it enrolled the key (sc-8761): every decision is bound to it, and a request the
    /// control plane says is in another fleet is refused. Nil only for a key enrolled before that, until the app has
    /// saved it once (`Client.approverFleet`); nothing is approved without it.
    public var fleet: ApproverFleet?

    public init(_ client: Client<T>, keys: ApproverKeys = ApproverKeys(), keyID: String, fleet: ApproverFleet?) {
        (self.client, self.keys, self.keyID, self.fleet) = (client, keys, keyID, fleet)
    }

    private func read(_ request: String) throws -> ApproverSignature {
        let at = Int64(Date().timeIntervalSince1970 * 1000)
        let signature = try keys.sign(ApproverBytes.read(key: keyID, request: request, at: at), with: .read)
        return ApproverSignature(key: keyID, signature: signature, at: at)
    }

    /// The pending requests, newest first.
    public func pending() async throws -> [ListedApproval] {
        try await client.approvals(try read("*"))
    }

    /// One request, as the control plane holds it now.
    public func fetch(_ id: String) async throws -> ApprovalAnswer {
        guard Approval.isID(id) else { throw APIError.notFound }
        return try await client.approval(id, try read(id))
    }

    /// Approves (Touch ID or Face ID, showing `reason`) or refuses (no prompt) the request as it was fetched.
    /// `answered` is a context whose prompt the app showed itself and the person has just answered: the approval is
    /// signed with it and asks nothing more.
    public func decide(_ fetched: ApprovalAnswer, approve: Bool, reason: String, answered: AnsweredPrompt? = nil) async throws -> Decided {
        guard let fleet else { throw NoFleet() }
        let bytes = try ApproverBytes.decision(fetched, approve: approve, pairedWith: fleet, sha256: sha256)
        let keys = keys
        // Off the caller's thread: the prompt blocks until the person answers it.
        let signature = try await Task.detached {
            if approve, let answered { return try keys.sign(bytes, with: .sign, context: answered.context) }
            return try keys.sign(bytes, with: approve ? .sign : .read, reason: reason)
        }.value
        return try await client.decide(fetched.request.id, approve: approve, ApproverSignature(key: keyID, signature: signature))
    }
}

/// A key whose fleet the device hasn't saved yet: it signs nothing until it has.
public struct NoFleet: Error, CustomStringConvertible {
    public var description: String { "This device doesn't know which fleet it approves for yet. Open the app once while it can reach Fleetlayer." }
}

/// A transport over URLSession for a control plane at `base`, with the device's token when it has one.
public struct URLSessionTransport: Transport {
    public var base: URL
    public var token: String?
    public var session: URLSession

    public init(base: URL, token: String? = nil, session: URLSession = URLSession(configuration: .ephemeral)) {
        (self.base, self.token, self.session) = (base, token, session)
    }

    public func send(_ request: APIRequest) async throws -> (status: Int, body: Data) {
        let (data, response) = try await session.data(for: request.urlRequest(base: base, token: token))
        return ((response as? HTTPURLResponse)?.statusCode ?? 0, data)
    }
}
