import Foundation

// Approving what an agent asks for (a secret revealed, an action allowed) from a device that holds an approver key:
// two keys that never leave the device, one that signs decisions to approve (behind Face ID or Touch ID) and one that
// signs reads and refusals. The one rule everything here keeps: a request is fetched from the control plane by its
// ID, shown from what came back, and signed from that same value. Text handed to the app by whoever opened it (an
// argument, a link, an event) is never shown or signed.

/// A request as the control plane holds it: what's shown, and what a decision signs.
public struct Approval: Decodable, Equatable, Sendable, Identifiable {
    public var id: String
    /// Who asks: a session's address (`tab@node`).
    public var from: String
    public var verb: String
    public var to: String
    /// The asker's own words, or JSON of its own making. Never trusted, only shown. When `detailBy` is
    /// `"fleetlayer"`, the control plane wrote it from what it stored (a proposed change to the fleet's
    /// instructions), but for one line: see `FleetlayerDetail`.
    public var detail: String?
    /// Who wrote `detail`: `"fleetlayer"` for the control plane; nil for the asker.
    public var detailBy: String?
    /// For a sensitive tool's request: what the agent wrote (its tool call or reason), kept apart from `detail`, which
    /// the control plane wrote. The asker's words, never trusted; not signed.
    public var agentDetail: String?
    /// How long an approval holds, in milliseconds; 0 for this once.
    public var holdMs: Int64
    public var createdAt: Int64
    /// `pending`, `approved` or `denied`.
    public var status: String

    public init(
        id: String, from: String, verb: String, to: String, detail: String?, holdMs: Int64, createdAt: Int64, status: String,
        detailBy: String? = nil, agentDetail: String? = nil
    ) {
        (self.id, self.from, self.verb, self.to) = (id, from, verb, to)
        (self.detail, self.holdMs, self.createdAt, self.status) = (detail, holdMs, createdAt, status)
        self.detailBy = detailBy
        self.agentDetail = agentDetail
    }

    /// The control plane wrote the detail, so it isn't the asker's words (though one line in it may be).
    public var detailIsFleetlayers: Bool { detailBy == "fleetlayer" }

    public var isPending: Bool { status == "pending" }

    /// The key a request asks to enrol, and whose: `(handle, key ID)` when it's an `enroll` on `approver:<handle>/<key>`.
    public var enrols: (handle: String, key: String)? {
        guard verb == "enroll", to.hasPrefix("approver:") else { return nil }
        let parts = to.dropFirst("approver:".count).split(separator: "/", maxSplits: 1)
        guard parts.count == 2, parts[1].hasPrefix("apk_") else { return nil }
        return (String(parts[0]), String(parts[1]))
    }

    /// Whether `id` can be an approval's ID: letters, digits, `_` and `-`. Anything else (a path, a query) is refused
    /// before it's put in an address.
    public static func isID(_ id: String) -> Bool {
        !id.isEmpty && id.utf8.count <= 128
            && id.utf8.allSatisfy { ($0 >= 0x30 && $0 <= 0x39) || ($0 >= 0x41 && $0 <= 0x5A) || ($0 >= 0x61 && $0 <= 0x7A) || $0 == 0x5F || $0 == 0x2D }
    }

    /// How long an approval would hold, in words.
    public var holds: String {
        guard holdMs > 0 else { return "This once" }
        let seconds = holdMs / 1000
        func some(_ n: Int64, _ unit: String) -> String { "For \(n) \(unit)\(n == 1 ? "" : "s")" }
        if seconds < 60 { return some(max(1, seconds), "second") }
        if seconds < 3600 { return some(seconds / 60, "minute") }
        if seconds < 86400 * 2 { return some(seconds / 3600, "hour") }
        return some(seconds / 86400, "day")
    }
}

/// The fleet an approver key decides for (sc-8761): the tenant's ID and name, and the issuer of its sign-in service
/// (nil without one). A device saves it when it enrols, with its key, and binds every decision to that saved copy:
/// a request the control plane says is from another fleet is refused, never signed.
public struct ApproverFleet: Codable, Equatable, Sendable {
    public var id: String
    public var name: String
    public var issuer: String?

    public init(id: String, name: String, issuer: String?) {
        (self.id, self.name, self.issuer) = (id, name, issuer)
    }

    /// The issuer as decision bytes carry it: without trailing `/`s, `-` for none.
    public var issuerLine: String {
        var i = (issuer ?? "").trimmingCharacters(in: .whitespaces)
        while i.hasSuffix("/") { i.removeLast() }
        return i.isEmpty ? "-" : i
    }

    /// The same fleet: the tenant and the sign-in service (the name is only shown).
    public func isSame(as other: ApproverFleet) -> Bool { id == other.id && issuerLine == other.issuerLine }
}

/// A piece of a sentence for people, as the control plane splits it (`fleetlayer_protocol::plain::Part`), so every
/// app shows it the same way: a name in the text's font, a computer in the secondary colour, code in mono, the rest as
/// text. Its words are already safe to show (an agent's name quoted where it must be, hidden characters written out).
public struct LinePart: Decodable, Equatable, Sendable {
    public enum Kind: String, Sendable { case text, name, machine, code }
    public var kind: Kind
    public var text: String

    public init(_ kind: Kind, _ text: String) {
        (self.kind, self.text) = (kind, text)
    }

    enum CodingKeys: String, CodingKey { case kind = "t", text = "s" }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        // A kind this app doesn't know yet shows as plain text.
        kind = Kind(rawValue: (try? c.decode(String.self, forKey: .kind)) ?? "") ?? .text
        text = try c.decode(String.self, forKey: .text)
    }
}

/// `GET /v1/approvals/<id>`: the request and the control plane's plain line about it (made from `from`, `verb` and
/// `to` alone).
public struct ApprovalAnswer: Decodable, Equatable, Sendable {
    public var request: Approval
    public var line: String
    /// Who asks, in words ("The machine laptop"), from `from` alone (sc-11074); nil from a control plane that doesn't
    /// say.
    public var askedBy: String?
    /// The same line in pieces, for showing names, computers and code apart; nil from an older control plane.
    public var parts: [LinePart]?
    /// The fleet the control plane says the request is in. Only compared with the device's own saved fleet, never
    /// signed from.
    public var fleet: ApproverFleet?
    /// Whether this person may decide it: the fleet's admins and whoever it goes to. Others see their own, read-only.
    public var mayDecide: Bool?

    /// Whether to offer Approve and Refuse (a control plane that doesn't say: yes, as before).
    public var decides: Bool { mayDecide ?? true }

    public init(
        request: Approval, line: String, askedBy: String? = nil, parts: [LinePart]? = nil, fleet: ApproverFleet? = nil,
        mayDecide: Bool? = nil
    ) {
        (self.request, self.line, self.askedBy, self.parts, self.fleet, self.mayDecide) =
            (request, line, askedBy, parts, fleet, mayDecide)
    }
}

/// One row of `GET /v1/approvals`. Enough for a list; a decision is always made on `GET /v1/approvals/<id>`.
public struct ListedApproval: Decodable, Equatable, Sendable, Identifiable {
    public var id: String
    public var line: String
    /// The same line in pieces (see `LinePart`); nil from an older control plane.
    public var parts: [LinePart]?
    public var from: String
    public var verb: String
    public var to: String
    /// Who asks, in words (see `ApprovalAnswer.askedBy`).
    public var askedBy: String?
    public var createdAt: Int64?
    public var expiresAt: Int64?
    public var once: Bool?
    /// Only the person's own passkey, Touch ID or Face ID answers it: a click in the dashboard doesn't.
    public var strong: Bool?
    /// `"fleetlayer"` when the control plane wrote the request's detail.
    public var detailBy: String?
    /// Whether this person may decide it (the admins and whoever it goes to); nil from a control plane that doesn't say.
    public var mayDecide: Bool?
}

/// A detail the control plane wrote (a proposed change to the fleet's instructions: a diff and the whole new text),
/// read for showing: line for line, the diff's added and removed lines marked, and the one line that's the agent's.
public struct FleetlayerDetail: Equatable, Sendable {
    /// The line after which one line is the agent's own, as the control plane writes it.
    public static let reasonLabel = "THE AGENT'S REASON (its own words, one line, not checked):"

    public enum Mark: Equatable, Sendable { case added, removed }

    public struct Line: Equatable, Sendable, Identifiable {
        public var id: Int
        public var text: String
        public var mark: Mark?
    }

    /// A proposed change read in its parts, so it shows as words, a diff and a text rather than the control plane's
    /// headings. Every line of the detail is in one of them except the headings, the diff's two file lines and the
    /// repeat of the agent's line (shown on its own as `reason`).
    public struct Parts: Equatable, Sendable {
        /// The outside-data warning's words, when the agent reads outside data.
        public var outside: String?
        /// Who proposes what, for whom: the control plane's first sentence, without "FROM FLEETLAYER: ".
        public var summary: String
        /// The diff's hunks, marked.
        public var change: [Line]
        /// What the control plane says of the new text (its size), as "139 bytes, about 35 tokens".
        public var fullNote: String
        /// The new text in full, line for line.
        public var full: [Line]
    }

    /// A piece of the control plane's words: a `backticked` name is code, shown without its backticks.
    public struct Run: Equatable, Sendable {
        public var text: String
        public var code: Bool
    }

    /// `text` in runs of words and code. An odd backtick out is kept as written.
    public static func runs(_ text: String) -> [Run] {
        let pieces = text.split(separator: "`", omittingEmptySubsequences: false).map(String.init)
        return pieces.enumerated().compactMap { n, piece in
            if n % 2 == 0 { return piece.isEmpty ? nil : Run(text: piece, code: false) }
            if n == pieces.count - 1 { return Run(text: "`" + piece, code: false) }
            return Run(text: piece, code: true)
        }
    }

    public var lines: [Line]
    /// The agent's one line, when the detail has one.
    public var reason: String?
    /// The detail in its parts, when every line of it is one the control plane writes; nil shows `lines` as written.
    public var parts: Parts?

    public init(_ detail: String) {
        var lines: [Line] = []
        var inHunk = false
        var inChange = false
        var fullText = false
        var reason: String?
        var reasonLine: Int?
        let all = detail.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        for (n, text) in all.enumerated() {
            // The agent's own line is shown as it is and decides nothing: no header or hunk in it counts.
            if n == reasonLine {
                lines.append(Line(id: n, text: text, mark: nil))
                continue
            }
            if text == Self.reasonLabel, reason == nil, n + 1 < all.count { (reason, reasonLine) = (all[n + 1], n + 1) }
            // A diff's lines are marked only inside a hunk (from an "@@" line to the next empty one) of the change
            // Fleetlayer built, so a list's "- item" elsewhere isn't shown as removed. The new text in full, after
            // the change, is plain text: from its header on, nothing is marked, whatever its lines start with.
            if text.hasPrefix("THE CHANGE (built by Fleetlayer") { inChange = true }
            if inChange, text.hasPrefix("THE NEW TEXT IN FULL") { fullText = true }
            if fullText || !inChange { inHunk = false } else if text.hasPrefix("@@") { inHunk = true } else if text.isEmpty { inHunk = false }
            let mark: Mark? = !inHunk ? nil : text.hasPrefix("+") ? .added : text.hasPrefix("-") ? .removed : nil
            lines.append(Line(id: n, text: text, mark: mark))
        }
        // The text ends with a line break: no empty line after it.
        if lines.last?.text.isEmpty == true { lines.removeLast() }
        self.lines = lines
        self.reason = reason
        self.parts = Self.parts(lines, reasonLine: reasonLine)
    }

    /// The parts, or nil when any line isn't where the control plane writes it: then every line shows as written, so
    /// nothing in a detail it didn't expect is ever left out.
    private static func parts(_ lines: [Line], reasonLine: Int?) -> Parts? {
        let from = "FROM FLEETLAYER: ", changeHeading = "THE CHANGE (built by Fleetlayer", fullHeading = "THE NEW TEXT IN FULL ("
        func heading(_ i: Int, _ prefix: String) -> Bool { i != reasonLine && lines[i].text.hasPrefix(prefix) }
        func skipBlank(_ i: inout Int) { while i < lines.count, lines[i].text.isEmpty { i += 1 } }
        var i = 0
        var outside: String?
        if let first = lines.first, first.text == "⚠ OUTSIDE DATA ⚠" {
            i = 1
            var words: [String] = []
            while i < lines.count, !lines[i].text.isEmpty { words.append(lines[i].text); i += 1 }
            if words.isEmpty { return nil }
            outside = words.joined(separator: " ")
            skipBlank(&i)
        }
        guard i < lines.count, heading(i, from) else { return nil }
        let summary = String(lines[i].text.dropFirst(from.count))
        i += 1
        skipBlank(&i)
        // The agent's line, under its label: shown on its own, so only its place is checked here.
        if i < lines.count, lines[i].text == reasonLabel, i != reasonLine {
            guard reasonLine == i + 1 else { return nil }
            i += 2
            skipBlank(&i)
        }
        guard i < lines.count, heading(i, changeHeading), lines[i].text.hasSuffix(":") else { return nil }
        i += 1
        guard let full = (i..<lines.count).first(where: { heading($0, fullHeading) }) else { return nil }
        // The diff: its two file lines, then hunks only.
        let diff = Array(lines[i..<full])
        guard diff.count >= 2, diff[0].text.hasPrefix("--- "), diff[1].text.hasPrefix("+++ ") else { return nil }
        var change = Array(diff.dropFirst(2))
        while change.last?.text.isEmpty == true { change.removeLast() }
        guard let first = change.first, first.text.hasPrefix("@@") else { return nil }
        let head = lines[full].text
        guard head.hasSuffix("):") else { return nil }
        let note = String(head.dropFirst(fullHeading.count).dropLast(2))
        return Parts(outside: outside, summary: summary, change: change, fullNote: note, full: Array(lines[(full + 1)...]))
    }
}

/// What a request to enrol an approver key says in its detail, which the control plane writes: the device's name,
/// where it enrolled from, and its two fingerprints.
public struct EnrolDetail: Equatable, Sendable {
    public var name: String
    public var node: String
    public var signFingerprint: String
    public var readFingerprint: String

    /// Nil when the detail doesn't read as one: the screen then shows the detail as it is.
    public init?(_ detail: String?) {
        guard let detail,
            let who = detail.firstMatch(of: #/named "((?:[^"\\]|\\.)*)", from (.+?), for person:[^ ]+\. /#),
            let prints = detail.firstMatch(of: #/fingerprints: sign ([0-9a-f]{4}(?: [0-9a-f]{4}){7}), read ([0-9a-f]{4}(?: [0-9a-f]{4}){7})\./#)
        else { return nil }
        name = String(who.1).replacingOccurrences(of: "\\\"", with: "\"").replacingOccurrences(of: "\\\\", with: "\\")
        node = String(who.2)
        (signFingerprint, readFingerprint) = (String(prints.1), String(prints.2))
    }
}

/// One of the tenant's approver keys, from `GET /v1/approver_keys`.
public struct ApproverKey: Decodable, Equatable, Sendable, Identifiable {
    public var id: String
    public var handle: String
    public var name: String
    public var node: String?
    /// `pending` or `active`.
    public var status: String
    public var signFingerprint: String?
    public var readFingerprint: String?
    public var createdAt: Int64?
    public var lastUsedAt: Int64?
    /// When the key starts approving (milliseconds since 1970); it may refuse sooner. Keys approve as soon as they're
    /// enrolled now: only a key enrolled while a person's first key still waited ten minutes has one ahead.
    public var usableAt: Int64?

    public var isActive: Bool { status == "active" }

    /// When it starts approving, while that's still ahead of `now`.
    public func approvesFrom(now: Date = DisplayClock.now) -> Date? {
        guard isActive, let usableAt else { return nil }
        let at = Date(timeIntervalSince1970: Double(usableAt) / 1000)
        return at > now ? at : nil
    }
}

/// What a request to reveal secrets says about itself in its detail.
public struct RevealDetail: Decodable, Equatable, Sendable {
    public var refs: [String]
    public var command: String?
    public var cwd: String?
    public var why: String?

    /// Nil when the detail isn't one of these.
    public init?(_ detail: String?) {
        guard let detail, let read = try? JSONDecoder().decode(Shape.self, from: Data(detail.utf8)), !read.refs.isEmpty else { return nil }
        (refs, command, cwd, why) = (read.refs, read.command, read.cwd, read.why)
    }

    private struct Shape: Decodable {
        var refs: [String]
        var command: String?
        var cwd: String?
        var why: String?
    }
}

extension ApprovalAnswer {
    /// The line beside the Face ID or Touch ID prompt, from the fetched request alone: who wants what (the control
    /// plane's line, which names the asker), and for a reveal how many secrets, for which command and why. Cut to
    /// `most` characters (iOS shows about two lines).
    /// Whether the line starts with who asks in the same words ("release on studio wants to …"), so a screen needn't
    /// say it again under it.
    public var askedByOpensLine: Bool {
        guard let by = askedBy, !by.isEmpty else { return false }
        return line.lowercased().hasPrefix(by.lowercased() + " ")
    }

    public func reason(most: Int = 140) -> String {
        var text = line.split(whereSeparator: \.isNewline).first.map(String.init) ?? line
        if let reveal = RevealDetail(request.detail) {
            let count = reveal.refs.count
            text += ". \(count) secret\(count == 1 ? "" : "s")"
            if let command = reveal.command, !command.isEmpty { text += " to run \(command)" }
            if let why = reveal.why, !why.isEmpty { text += ": \(why)" }
        }
        // One line, whatever the asker wrote.
        text = text.split(whereSeparator: \.isNewline).joined(separator: " ")
        return text.count > most ? String(text.prefix(max(1, most - 1))) + "…" : text
    }
}

/// The exact bytes an approver key signs.
public enum ApproverBytes {
    /// A read of one request (`request` its ID) or of the list (`*`), at `at` (milliseconds since 1970, the same as
    /// the `Fleetlayer-Approver-Time` header).
    public static func read(key: String, request: String, at: Int64) -> Data {
        Data("fleetlayer approver read v1\nkey \(key)\nrequest \(request)\nat \(at)\n".utf8)
    }

    /// A decision on a request, from the fetched request alone (v1, without the fleet). `sha256` is the platform's
    /// (the core has no cryptography of its own); the detail is hashed here so no caller can sign a hash of something
    /// else. The apps sign v2 ([`decision(_:approve:pairedWith:sha256:)`]); v1 stays for the shared test vector until
    /// the verifiers drop it.
    public static func decision(_ request: Approval, approve: Bool, sha256: (Data) -> Data) -> Data {
        lines(request, approve: approve, fleet: nil, sha256: sha256)
    }

    /// A decision bound to the fleet this device paired with (v2, sc-8761): `paired` is the device's own saved copy,
    /// never the request's. Refused (no bytes, nothing to sign) when the control plane says the request is in another
    /// fleet, or doesn't say.
    public static func decision(_ fetched: ApprovalAnswer, approve: Bool, pairedWith paired: ApproverFleet, sha256: (Data) -> Data) throws(OtherFleet) -> Data {
        guard let said = fetched.fleet, said.isSame(as: paired) else {
            throw OtherFleet(paired: paired, said: fetched.fleet)
        }
        return lines(fetched.request, approve: approve, fleet: paired, sha256: sha256)
    }

    private static func lines(_ request: Approval, approve: Bool, fleet: ApproverFleet?, sha256: (Data) -> Data) -> Data {
        let detail = request.detail.map { sha256(Data($0.utf8)).map { hex($0) }.joined() } ?? "-"
        var lines: [(String, String)] = [("id", request.id)]
        if let fleet { lines += [("tenant", fleet.id), ("issuer", fleet.issuerLine)] }
        lines += [
            ("decision", approve ? "approve" : "refuse"), ("from", request.from), ("verb", request.verb),
            ("to", request.to), ("detail-sha256", detail), ("hold-ms", String(request.holdMs)),
            ("created-at", String(request.createdAt)),
        ]
        let header = fleet == nil ? "fleetlayer approval decision v1\n" : "fleetlayer approval decision v2\n"
        return Data((header + lines.map { "\($0) \($1.utf8.count):\($1)\n" }.joined()).utf8)
    }

    /// A public key's fingerprint as the person compares it: the first 32 hex digits (128 bits) of its SHA-256, in fours.
    public static func fingerprint(of publicKey: Data, sha256: (Data) -> Data) -> String {
        let digits = sha256(publicKey).prefix(16).map { hex($0) }.joined()
        return stride(from: 0, to: digits.count, by: 4).map { at in
            String(digits[digits.index(digits.startIndex, offsetBy: at)..<digits.index(digits.startIndex, offsetBy: min(at + 4, digits.count))])
        }.joined(separator: " ")
    }

    private static func hex(_ byte: UInt8) -> String {
        let digits = Array("0123456789abcdef")
        return String([digits[Int(byte >> 4)], digits[Int(byte & 15)]])
    }
}

/// A signature by one of this device's approver keys, as the headers of a request.
public struct ApproverSignature: Equatable, Sendable {
    /// The key's ID from enrolment (`apk_…`).
    public var key: String
    /// ASN.1 DER, as the Secure Enclave makes it.
    public var signature: Data
    /// For a read: the time that was signed.
    public var at: Int64?

    public init(key: String, signature: Data, at: Int64? = nil) {
        (self.key, self.signature, self.at) = (key, signature, at)
    }

    var headers: [String: String] {
        var out = ["Fleetlayer-Approver-Key": key, "Fleetlayer-Approver-Signature": signature.base64EncodedString()]
        if let at { out["Fleetlayer-Approver-Time"] = String(at) }
        return out
    }
}

extension APIRequest {
    /// The pending requests. Signed by the read key over `ApproverBytes.read(key:request: "*", at:)`, or unsigned
    /// with the device's token.
    public static func approvals(_ signature: ApproverSignature? = nil) -> APIRequest {
        APIRequest(path: "v1/approvals", headers: signature?.headers ?? [:])
    }

    /// One request. Nil when `id` can't be an approval's ID.
    public static func approval(_ id: String, _ signature: ApproverSignature? = nil) -> APIRequest? {
        guard Approval.isID(id) else { return nil }
        return APIRequest(path: "v1/approvals/\(id)", headers: signature?.headers ?? [:])
    }

    /// A decision, signed over `ApproverBytes.decision`. Never says for how long: a signed decision holds for what
    /// the request asked.
    public static func decide(_ id: String, approve: Bool, _ signature: ApproverSignature) -> APIRequest? {
        struct Body: Encodable { var approve: Bool }
        guard Approval.isID(id) else { return nil }
        return APIRequest(method: "POST", path: "v1/approvals/\(id)", body: json(Body(approve: approve)), headers: signature.headers)
    }

    /// Enrols this device's two public keys (X9.63, 65 bytes each), as the device with its token.
    public static func enrolApprover(name: String, signKey: Data, readKey: Data) -> APIRequest {
        struct Body: Encodable {
            var name: String
            var signKey: String
            var readKey: String
        }
        let body = Body(name: name, signKey: signKey.base64EncodedString(), readKey: readKey.base64EncodedString())
        return APIRequest(method: "POST", path: "v1/approver_keys", body: json(body))
    }

    public static let approverKeys = APIRequest(path: "v1/approver_keys")

    public static func removeApproverKey(_ id: String) -> APIRequest? {
        guard Approval.isID(id) else { return nil }
        return APIRequest(method: "DELETE", path: "v1/approver_keys/\(id)")
    }
}

/// A request the control plane says is in another fleet than the one this device paired with (or doesn't say which):
/// nothing is signed.
public struct OtherFleet: Error, Equatable, Sendable, CustomStringConvertible {
    public var paired: ApproverFleet
    public var said: ApproverFleet?

    public var description: String {
        guard let said else {
            return "Fleetlayer didn't say which fleet this request is in, so it isn't signed. Update Fleetlayer on the server."
        }
        return "This request is in \(said.name), but this device approves for \(paired.name) only, so it isn't signed."
    }
}

/// `POST /v1/approver_keys`: the key waits until its person approves request `request` with their passkey.
public struct EnrolledApprover: Decodable, Equatable, Sendable {
    public var id: String
    public var request: String
    /// The fleet the key decides for: save it with the key (it's what every decision is bound to).
    public var fleet: ApproverFleet?
    public var signFingerprint: String?
    public var readFingerprint: String?
    public var message: String?
}

/// How a decision went.
public enum Decided: Equatable, Sendable {
    case done
    /// An enrolment this device said yes to, which still waits for the new device's own passkey step.
    case vouched
    /// No pending request of that ID: someone answered first, or it ran out. Nothing to show.
    case answeredElsewhere
}

private struct ApprovalsAnswer: Decodable { var approvals: [ListedApproval] }
private struct ApproverKeysAnswer: Decodable {
    var keys: [ApproverKey]
    var fleet: ApproverFleet?
}
private struct DecidedAnswer: Decodable {
    var vouched: Bool?
    var waiting: String?
}

extension Client {
    public func approvals(_ signature: ApproverSignature? = nil) async throws(APIError) -> [ListedApproval] {
        try await get(ApprovalsAnswer.self, .approvals(signature)).approvals
    }

    public func approval(_ id: String, _ signature: ApproverSignature? = nil) async throws(APIError) -> ApprovalAnswer {
        guard let request = APIRequest.approval(id, signature) else { throw .notFound }
        return try await get(ApprovalAnswer.self, request)
    }

    public func decide(_ id: String, approve: Bool, _ signature: ApproverSignature) async throws(APIError) -> Decided {
        guard let request = APIRequest.decide(id, approve: approve, signature) else { throw .notFound }
        do {
            let body = try await raw(request)
            let answer = try? JSONDecoder().decode(DecidedAnswer.self, from: body)
            return answer?.vouched == true && answer?.waiting != nil ? .vouched : .done
        } catch .notFound {
            return .answeredElsewhere
        }
    }

    /// Takes an approver key off the person's account. One that's already gone is as good.
    public func removeApproverKey(_ id: String) async throws(APIError) {
        guard let request = APIRequest.removeApproverKey(id) else { return }
        do { _ = try await raw(request) } catch .notFound {}
    }

    /// The tenant's approver keys, oldest first.
    public func approverKeys() async throws(APIError) -> [ApproverKey] {
        try await get(ApproverKeysAnswer.self, .approverKeys).keys
    }

    /// The fleet this control plane's approver keys decide for: what a device enrolled before sc-8761 saves once, as
    /// its pairing's fleet (a key enrolled since has it from its enrolment).
    public func approverFleet() async throws(APIError) -> ApproverFleet? {
        try await get(ApproverKeysAnswer.self, .approverKeys).fleet
    }

    public func enrolApprover(name: String, signKey: Data, readKey: Data) async throws(APIError) -> EnrolledApprover {
        try await get(EnrolledApprover.self, .enrolApprover(name: name, signKey: signKey, readKey: readKey))
    }
}
