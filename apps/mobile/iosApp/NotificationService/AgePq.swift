// Self-contained on purpose, so another app can copy this one file (Apache-2.0): CryptoKit only.
import CryptoKit
import Foundation

/// age's hybrid post-quantum recipient type, `mlkem768x25519` (the C2SP age spec): an identity is 32 random bytes,
/// X-Wing's seed; a file opens with HPKE (X-Wing, HKDF-SHA256, ChaCha20-Poly1305), then age's header MAC and STREAM.
/// Only opening is here: the phone makes its key and opens pushes; the control plane seals.
@available(iOS 26.0, macOS 26.0, *)
struct AgePqIdentity {
    static let tag = "mlkem768x25519"
    private static let info = Data("age-encryption.org/mlkem768x25519".utf8)
    private let key: XWingMLKEM768X25519.PrivateKey

    init(seed: Data) throws {
        key = try XWingMLKEM768X25519.PrivateKey(seedRepresentation: seed, publicKey: nil)
    }

    static func generate() throws -> (seed: Data, identity: AgePqIdentity) {
        var seed = Data(count: 32)
        let ok = seed.withUnsafeMutableBytes { SecRandomCopyBytes(kSecRandomDefault, 32, $0.baseAddress!) }
        guard ok == errSecSuccess else { throw CocoaError(.featureUnsupported) }
        return (seed, try AgePqIdentity(seed: seed))
    }

    /// The recipient a sender seals to: `age1pq1…`.
    var recipient: String { Bech32.encode(hrp: "age1pq", data: key.publicKey.rawRepresentation) }

    /// The file's plaintext, or nil when it isn't an age file sealed to this identity, or was changed.
    func open(_ file: Data) -> Data? {
        let bytes = [UInt8](file)
        guard let header = AgeHeader.parse(bytes) else { return nil }
        var fileKey: Data?
        for stanza in header.stanzas where stanza.args.count == 2 && stanza.args[0] == Self.tag {
            if let k = unwrap(stanza) {
                fileKey = k
                break
            }
        }
        guard let fileKey else { return nil }
        let macKey = HKDF<SHA256>.deriveKey(
            inputKeyMaterial: SymmetricKey(data: fileKey), salt: Data(), info: Data("header".utf8), outputByteCount: 32)
        guard HMAC<SHA256>.isValidAuthenticationCode(header.mac, authenticating: Data(header.macInput), using: macKey)
        else { return nil }
        return AgeStream.open(fileKey: fileKey, bytes: bytes, start: header.payloadStart)
    }

    private func unwrap(_ s: AgeStanza) -> Data? {
        guard let enc = ageBase64(s.args[1]), enc.count == 1120, s.body.count == 32 else { return nil }
        let suite = HPKE.Ciphersuite(kem: .XWingMLKEM768X25519, kdf: .HKDF_SHA256, aead: .chaChaPoly)
        guard var r = try? HPKE.Recipient(privateKey: key, ciphersuite: suite, info: Self.info, encapsulatedKey: enc)
        else { return nil }
        return try? r.open(s.body)
    }
}

private struct AgeStanza {
    let args: [String]
    let body: Data
}

private struct AgeHeader {
    let stanzas: [AgeStanza]
    let macInput: ArraySlice<UInt8>
    let mac: Data
    let payloadStart: Int

    static func parse(_ b: [UInt8]) -> AgeHeader? {
        var pos = 0
        func line() -> String? {
            guard let end = b[pos...].firstIndex(of: 0x0a) else { return nil }
            defer { pos = end + 1 }
            return String(bytes: b[pos..<end], encoding: .ascii)
        }
        guard line() == "age-encryption.org/v1" else { return nil }
        var stanzas: [AgeStanza] = []
        while true {
            let start = pos
            guard let l = line() else { return nil }
            if l.hasPrefix("--- ") {
                guard let mac = ageBase64(String(l.dropFirst(4))) else { return nil }
                return AgeHeader(stanzas: stanzas, macInput: b[0..<(start + 3)], mac: mac, payloadStart: pos)
            }
            guard l.hasPrefix("-> ") else { return nil }
            let args = l.dropFirst(3).split(separator: " ", omittingEmptySubsequences: false).map(String.init)
            var body = Data()
            while true {
                guard let bl = line(), let chunk = ageBase64(bl) else { return nil }
                body.append(chunk)
                if bl.count < 64 { break }
            }
            stanzas.append(AgeStanza(args: args, body: body))
        }
    }
}

/// age's payload: a 16-byte nonce, then 64 KiB chunks under ChaCha20-Poly1305, the last one marked.
private enum AgeStream {
    static let chunk = 64 * 1024 + 16

    static func open(fileKey: Data, bytes: [UInt8], start: Int) -> Data? {
        guard bytes.count >= start + 32 else { return nil }
        let key = HKDF<SHA256>.deriveKey(
            inputKeyMaterial: SymmetricKey(data: fileKey), salt: Data(bytes[start..<(start + 16)]),
            info: Data("payload".utf8), outputByteCount: 32)
        var out = Data()
        var pos = start + 16
        var counter: UInt64 = 0
        while pos < bytes.count {
            let end = min(pos + chunk, bytes.count)
            var nonce = [UInt8](repeating: 0, count: 12)
            for i in 0..<8 { nonce[10 - i] = UInt8(truncatingIfNeeded: counter >> (8 * UInt64(i))) }
            nonce[11] = end == bytes.count ? 1 : 0
            let piece = bytes[pos..<end]
            guard piece.count >= 16,
                let n = try? ChaChaPoly.Nonce(data: nonce),
                let box = try? ChaChaPoly.SealedBox(nonce: n, ciphertext: piece.dropLast(16), tag: piece.suffix(16)),
                let plain = try? ChaChaPoly.open(box, using: key)
            else { return nil }
            out.append(plain)
            pos = end
            counter += 1
        }
        return out
    }
}

/// age's base64: the standard alphabet, no padding.
private func ageBase64(_ s: String) -> Data? {
    if s.contains("=") { return nil }
    let padded = s + String(repeating: "=", count: (4 - s.count % 4) % 4)
    return Data(base64Encoded: padded)
}

/// Bech32 (BIP 173), without its 90-character limit, as age uses it.
enum Bech32 {
    private static let chars = Array("qpzry9x8gf2tvdw0s3jn54khce6mua7l")
    private static let gen: [UInt32] = [0x3b6a_57b2, 0x2650_8e6d, 0x1ea1_19fa, 0x3d42_33dd, 0x2a14_62b3]

    private static func polymod(_ values: [UInt8]) -> UInt32 {
        var chk: UInt32 = 1
        for v in values {
            let b = chk >> 25
            chk = ((chk & 0x1ff_ffff) << 5) ^ UInt32(v)
            for i in 0..<5 where (b >> i) & 1 == 1 { chk ^= gen[i] }
        }
        return chk
    }

    private static func expand(_ hrp: String) -> [UInt8] {
        let u = Array(hrp.utf8)
        return u.map { $0 >> 5 } + [0] + u.map { $0 & 31 }
    }

    static func encode(hrp: String, data: Data) -> String {
        var values: [UInt8] = []
        var acc = 0
        var bits = 0
        for byte in data {
            acc = (acc << 8) | Int(byte)
            bits += 8
            while bits >= 5 {
                bits -= 5
                values.append(UInt8((acc >> bits) & 31))
            }
            acc &= (1 << bits) - 1
        }
        if bits > 0 { values.append(UInt8((acc << (5 - bits)) & 31)) }
        let mod = polymod(expand(hrp) + values + [0, 0, 0, 0, 0, 0]) ^ 1
        let checksum = (0..<6).map { UInt8((mod >> (5 * (5 - UInt32($0)))) & 31) }
        return hrp + "1" + String((values + checksum).map { chars[Int($0)] })
    }

    /// The data of an `AGE-SECRET-KEY-PQ-1…` or other bech32 string with `hrp` (case-insensitive).
    static func decode(_ s: String, hrp: String) -> Data? {
        let lower = s.lowercased()
        guard let sep = lower.lastIndex(of: "1"), String(lower[..<sep]) == hrp else { return nil }
        var values: [UInt8] = []
        for c in lower[lower.index(after: sep)...] {
            guard let i = chars.firstIndex(of: c) else { return nil }
            values.append(UInt8(i))
        }
        guard values.count >= 6, polymod(expand(hrp) + values) == 1 else { return nil }
        var out = Data()
        var acc = 0
        var bits = 0
        for v in values.dropLast(6) {
            acc = (acc << 5) | Int(v)
            bits += 5
            if bits >= 8 {
                bits -= 8
                out.append(UInt8((acc >> bits) & 0xff))
            }
            acc &= (1 << bits) - 1
        }
        return out
    }
}
