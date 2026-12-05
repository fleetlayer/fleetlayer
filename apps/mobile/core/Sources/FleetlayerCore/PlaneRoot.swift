import Foundation

// A plane's root document (docs/plane-root.md): its admins' device keys and its recovery key's hash, made and signed
// on a person's own device, never by the plane. The same format as `fleetlayer_plane::root` in Rust, checked against
// its test vector (`PlaneRootTests`). This file builds the bytes a version signs, its hash, the root's ID, key IDs
// and the recovery code; the keys themselves (the Secure Enclave's P-256 key, the recovery key's Ed25519) stay in the
// apps, and SHA-256 is the platform's, passed in.

public enum PlaneRootAlg: String, Codable, Sendable {
    /// Ed25519: a 32-byte key (a CLI device's).
    case EdDSA
    /// ECDSA P-256 with SHA-256: a 65-byte uncompressed point, ASN.1 DER signatures (the Secure Enclave's).
    case ES256
}

/// One admin: a device's public key.
public struct PlaneRootAdmin: Codable, Equatable, Sendable {
    public var kid: String
    public var alg: PlaneRootAlg
    /// base64url without padding.
    public var key: String

    public init(kid: String, alg: PlaneRootAlg, key: String) {
        (self.kid, self.alg, self.key) = (kid, alg, key)
    }

    /// An admin from a public key, with its ID worked out.
    public init(alg: PlaneRootAlg, publicKey: Data, sha256: (Data) -> Data) {
        self.init(kid: PlaneRoot.kid(publicKey, sha256: sha256), alg: alg, key: PlaneRoot.base64url(publicKey))
    }
}

/// Who signed a version.
public enum PlaneRootBy: Equatable, Sendable, Codable {
    /// An admin of the version before (for version 1, of the version itself), by key ID.
    case admin(kid: String)
    /// The recovery key the version before names, with its public half (base64url).
    case recovery(key: String)

    private enum Keys: String, CodingKey { case kind, kid, key }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "admin": self = .admin(kid: try c.decode(String.self, forKey: .kid))
        case "recovery": self = .recovery(key: try c.decode(String.self, forKey: .key))
        case let other: throw DecodingError.dataCorruptedError(forKey: .kind, in: c, debugDescription: "signed by \(other)")
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Keys.self)
        switch self {
        case .admin(let kid): try c.encode("admin", forKey: .kind); try c.encode(kid, forKey: .kid)
        case .recovery(let key): try c.encode("recovery", forKey: .kind); try c.encode(key, forKey: .key)
        }
    }
}

/// A version before it's signed.
public struct PlaneRootDraft: Equatable, Sendable {
    /// The plane's ID (`fp_…`), from its card.
    public var plane: String
    public var version: UInt64
    /// The version before's hash (hex), nil for version 1.
    public var prev: String?
    /// When it was made, in seconds.
    public var at: Int64
    /// The recovery key's SHA-256, hex.
    public var recovery: String
    public var admins: [PlaneRootAdmin]
    public var by: PlaneRootBy

    public init(plane: String, version: UInt64, prev: String?, at: Int64, recovery: String, admins: [PlaneRootAdmin], by: PlaneRootBy) {
        (self.plane, self.version, self.prev, self.at) = (plane, version, prev, at)
        (self.recovery, self.admins, self.by) = (recovery, admins, by)
    }

    /// The bytes that are signed: a header, then one `name length:value` line per field (length in UTF-8 bytes).
    public var bytes: Data {
        var lines: [(String, String)] = [
            ("plane", plane), ("version", String(version)), ("prev", prev ?? "-"), ("at", String(at)),
            ("recovery", recovery), ("admins", String(admins.count)),
        ]
        lines += admins.map { ("admin", "\($0.kid) \($0.alg.rawValue) \($0.key)") }
        switch by {
        case .admin(let kid): lines.append(("by", "admin \(kid)"))
        case .recovery(let key): lines.append(("by", "recovery \(key)"))
        }
        return Data((PlaneRoot.header + lines.map { "\($0) \($1.utf8.count):\($1)\n" }.joined()).utf8)
    }
}

/// A signed version, as the plane stores and serves it (the draft's fields and `sig` in one object).
public struct PlaneRootVersion: Codable, Equatable, Sendable {
    public var draft: PlaneRootDraft
    /// base64url: ASN.1 DER for ES256, 64 bytes for EdDSA.
    public var sig: String

    public init(draft: PlaneRootDraft, signature: Data) {
        (self.draft, self.sig) = (draft, PlaneRoot.base64url(signature))
    }

    private enum Keys: String, CodingKey { case plane, version, prev, at, recovery, admins, by, sig }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        draft = PlaneRootDraft(
            plane: try c.decode(String.self, forKey: .plane), version: try c.decode(UInt64.self, forKey: .version),
            prev: try c.decodeIfPresent(String.self, forKey: .prev), at: try c.decode(Int64.self, forKey: .at),
            recovery: try c.decode(String.self, forKey: .recovery), admins: try c.decode([PlaneRootAdmin].self, forKey: .admins),
            by: try c.decode(PlaneRootBy.self, forKey: .by))
        sig = try c.decode(String.self, forKey: .sig)
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Keys.self)
        try c.encode(draft.plane, forKey: .plane)
        try c.encode(draft.version, forKey: .version)
        try c.encodeIfPresent(draft.prev, forKey: .prev)
        try c.encode(draft.at, forKey: .at)
        try c.encode(draft.recovery, forKey: .recovery)
        try c.encode(draft.admins, forKey: .admins)
        try c.encode(draft.by, forKey: .by)
        try c.encode(sig, forKey: .sig)
    }
}

public enum PlaneRoot {
    public static let header = "fleetlayer plane root v1\n"
    public static let hashDomain = "fleetlayer-plane-root-hash/1"
    public static let idDomain = "fleetlayer-plane-root-id/1"
    public static let kitDomain = "fleetlayer-recovery-kit/1"
    public static let kitPrefix = "FLR1"

    /// The first version of a root: this device as its only admin, and the recovery key's hash.
    public static func first(plane: String, device: PlaneRootAdmin, recoveryPublicKey: Data, at: Int64, sha256: (Data) -> Data) -> PlaneRootDraft {
        PlaneRootDraft(
            plane: plane, version: 1, prev: nil, at: at, recovery: hex(sha256(recoveryPublicKey)), admins: [device],
            by: .admin(kid: device.kid))
    }

    /// A version's hash, hex: what the next version names as `prev`.
    public static func hash(_ bytes: Data, sha256: (Data) -> Data) -> String {
        hex(sha256(Data(hashDomain.utf8) + Data([0]) + bytes))
    }

    /// The root's ID from version 1's bytes: `fr_` and 26 base32 characters.
    public static func rootID(first bytes: Data, sha256: (Data) -> Data) -> String {
        "fr_" + base32(sha256(Data(idDomain.utf8) + Data([0]) + bytes)).prefix(26)
    }

    /// A key's ID: the first 16 base32 characters of its SHA-256.
    public static func kid(_ publicKey: Data, sha256: (Data) -> Data) -> String {
        String(base32(sha256(publicKey)).prefix(16))
    }

    /// A recovery key's seed as people write it down: `FLR1-`, then the seed and a two-byte check in base32, in fives.
    public static func recoveryCode(seed: Data, sha256: (Data) -> Data) -> String {
        let letters = Array(base32(seed + check(seed, sha256: sha256)).uppercased())
        let groups = stride(from: 0, to: letters.count, by: 5).map { String(letters[$0..<min($0 + 5, letters.count)]) }
        return ([kitPrefix] + groups).joined(separator: "-")
    }

    public enum CodeError: Error, Equatable { case prefix, letters, length, check }

    /// A recovery key's seed from its code: case, spaces and dashes don't matter; the check must hold.
    public static func parseRecoveryCode(_ code: String, sha256: (Data) -> Data) throws(CodeError) -> Data {
        let squashed = code.lowercased().filter { !$0.isWhitespace && $0 != "-" }
        guard squashed.hasPrefix(kitPrefix.lowercased()) else { throw .prefix }
        guard let bytes = unbase32(String(squashed.dropFirst(kitPrefix.count))) else { throw .letters }
        guard bytes.count == 34 else { throw .length }
        let seed = bytes.prefix(32)
        guard check(Data(seed), sha256: sha256) == bytes.suffix(2) else { throw .check }
        return Data(seed)
    }

    private static func check(_ seed: Data, sha256: (Data) -> Data) -> Data {
        Data(sha256(Data(kitDomain.utf8) + Data([0]) + seed).prefix(2))
    }

    static func hex(_ data: Data) -> String {
        let digits = Array("0123456789abcdef")
        return String(data.flatMap { [digits[Int($0 >> 4)], digits[Int($0 & 15)]] })
    }

    /// RFC 4648 base32, lower case, no padding.
    static func base32(_ data: Data) -> String {
        let alphabet = Array("abcdefghijklmnopqrstuvwxyz234567")
        var (out, buf, bits) = ("", UInt32(0), 0)
        for byte in data {
            buf = (buf << 8) | UInt32(byte)
            bits += 8
            while bits >= 5 {
                out.append(alphabet[Int((buf >> UInt32(bits - 5)) & 31)])
                bits -= 5
            }
            buf &= (1 << UInt32(bits)) - 1
        }
        if bits > 0 { out.append(alphabet[Int((buf << UInt32(5 - bits)) & 31)]) }
        return out
    }

    static func unbase32(_ s: String) -> Data? {
        var (out, buf, bits) = (Data(), UInt32(0), 0)
        for c in s.utf8 {
            let v: UInt8
            switch c {
            case 0x61...0x7A: v = c - 0x61
            case 0x32...0x37: v = c - 0x32 + 26
            default: return nil
            }
            buf = (buf << 5) | UInt32(v)
            bits += 5
            if bits >= 8 {
                out.append(UInt8(buf >> UInt32(bits - 8)))
                bits -= 8
                buf &= (1 << UInt32(bits)) - 1
            }
        }
        return buf == 0 ? out : nil
    }

    static func base64url(_ data: Data) -> String {
        data.base64EncodedString().replacingOccurrences(of: "+", with: "-").replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
    }
}
