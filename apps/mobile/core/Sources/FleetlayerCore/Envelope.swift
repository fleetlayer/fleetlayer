import Foundation

// Sealed envelopes (docs/envelopes.md): a payload the control plane routes and stores without reading it, signed by its
// sender and sealed to each reader's post-quantum sealing key. The same format as `fleetlayer_plane::envelope` in Rust,
// checked against its test vector (`EnvelopeTests`). This file has the JSON shapes, the bytes a sender signs, a
// sealing key's binding and the epoch, and the checks an opener makes on what it decrypted; age decryption
// (`mlkem768x25519`) and signature checks are the apps', with the platform's crypto.

/// What the plane sees.
public struct SealedEnvelope: Codable, Equatable, Sendable {
    public var v: Int
    public var suite: String
    public var kind: String
    /// The sender's signing key ID.
    public var from: String
    public var epoch: String
    /// The readers' sealing key IDs, sorted.
    public var to: [String]
    /// An armored age file.
    public var sealed: String
}

/// What's inside the age file, signed by its sender.
public struct EnvelopeInside: Codable, Equatable, Sendable {
    public var kind: String
    public var subject: String
    public var from: PlaneRootAdmin
    public var seq: UInt64
    public var at: Int64
    public var epoch: String
    public var to: [String]
    /// base64url.
    public var body: String
    /// base64url: 64 bytes for EdDSA, ASN.1 DER for ES256.
    public var sig: String
}

/// A sealing key bound to its owner's signing key.
public struct SealKeyBinding: Codable, Equatable, Sendable {
    /// The plane root it's made for (`fr_…`).
    public var root: String
    public var signer: PlaneRootAdmin
    /// An `age1pq1…` recipient.
    public var recipient: String
    public var at: Int64
    public var sig: String
}

public enum Envelopes {
    public static let header = "fleetlayer envelope v1\n"
    public static let bindingHeader = "fleetlayer seal key v1\n"
    public static let suite = "age-pq/1"
    public static let epochDomain = "fleetlayer-envelope-epoch/1"

    private static func lines(_ header: String, _ fields: [(String, String)]) -> Data {
        Data((header + fields.map { "\($0) \($1.utf8.count):\($1)\n" }.joined()).utf8)
    }

    private static func admin(_ a: PlaneRootAdmin) -> String { "\(a.kid) \(a.alg.rawValue) \(a.key)" }

    /// A reader set's epoch from its sealing key IDs.
    public static func epoch(_ kids: [String], sha256: (Data) -> Data) -> String {
        let sorted = Array(Set(kids)).sorted { Array($0.utf8).lexicographicallyPrecedes(Array($1.utf8)) }
        return PlaneRoot.hex(sha256(Data(epochDomain.utf8) + Data([0]) + Data(sorted.joined(separator: "\n").utf8)))
    }

    /// The bytes a sender signs.
    public static func signedBytes(
        kind: String, subject: String, from: PlaneRootAdmin, seq: UInt64, at: Int64, epoch: String, to: [String], body: Data,
        sha256: (Data) -> Data
    ) -> Data {
        var fields: [(String, String)] = [
            ("kind", kind), ("subject", subject), ("from", admin(from)), ("seq", String(seq)), ("at", String(at)),
            ("epoch", epoch), ("to", String(to.count)),
        ]
        fields += to.map { ("reader", $0) }
        fields.append(("body-sha256", PlaneRoot.hex(sha256(body))))
        return lines(header, fields)
    }

    /// The bytes a sealing key's binding signs.
    public static func bindingBytes(root: String, signer: PlaneRootAdmin, recipient: String, at: Int64) -> Data {
        lines(bindingHeader, [("root", root), ("signer", admin(signer)), ("recipient", recipient), ("at", String(at))])
    }

    public enum OpenError: Error, Equatable {
        case version, notAReader, untrusted, relabelled, wrongSubject, body, signature
    }

    /// The checks an opener makes once it has decrypted an envelope: it's sealed to this reader, the sender is the key
    /// the opener trusts for its ID, the outside matches the inside, it's the kind and subject being read, and the
    /// sender signed it (`verify(signer, signedBytes, signature)`, with the platform's crypto). Returns the body.
    /// It keeps no state: to refuse an older envelope served again, keep the highest `seq` opened for each sender,
    /// kind and subject.
    public static func check(
        _ env: SealedEnvelope, inside: EnvelopeInside, me: String, trusted: (String) -> PlaneRootAdmin?,
        expect: (kind: String, subject: String), sha256: (Data) -> Data, verify: (PlaneRootAdmin, Data, Data) -> Bool
    ) throws(OpenError) -> Data {
        guard env.v == 1, env.suite == suite else { throw .version }
        guard env.to.contains(me) else { throw .notAReader }
        guard let sender = trusted(env.from), sender == inside.from else { throw .untrusted }
        guard inside.kind == env.kind, inside.epoch == env.epoch, inside.to == env.to,
            inside.epoch == epoch(inside.to, sha256: sha256)
        else { throw .relabelled }
        guard inside.kind == expect.kind, inside.subject == expect.subject else { throw .wrongSubject }
        guard let body = unb64url(inside.body), let sig = unb64url(inside.sig) else { throw .body }
        let signed = signedBytes(
            kind: inside.kind, subject: inside.subject, from: inside.from, seq: inside.seq, at: inside.at, epoch: inside.epoch,
            to: inside.to, body: body, sha256: sha256)
        guard verify(inside.from, signed, sig) else { throw .signature }
        return body
    }

    static func unb64url(_ s: String) -> Data? {
        var t = s.replacingOccurrences(of: "-", with: "+").replacingOccurrences(of: "_", with: "/")
        while t.count % 4 != 0 { t += "=" }
        return Data(base64Encoded: t)
    }
}
