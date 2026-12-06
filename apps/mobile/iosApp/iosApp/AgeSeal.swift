// Sealing an age file (the C2SP age spec) with CryptoKit only, beside AgePq.swift's opener. Apache-2.0.
import CryptoKit
import Foundation

/// age files sealed on this phone (sc-10401): a secret put to a node is sealed to both of its keys, the post-quantum one
/// inside and the X25519 one outside, as `pq::seal_nested` does on a node, so it opens only with both.
@available(iOS 26.0, macOS 26.0, *)
enum AgeSeal {
    enum Failure: Error { case badRecipient, random }

    /// `plain` sealed to the post-quantum recipient (`age1pq1…`), then that file sealed to the X25519 one (`age1…`),
    /// armored.
    static func nested(x25519: String, pq: String, plain: Data) throws -> String {
        let inner = try seal(plain, to: .pq(try pqKey(pq)))
        return armor(try seal(inner, to: .x25519(try x25519Key(x25519))))
    }

    enum Recipient {
        case x25519(Curve25519.KeyAgreement.PublicKey)
        case pq(XWingMLKEM768X25519.PublicKey)
    }

    static func x25519Key(_ s: String) throws -> Curve25519.KeyAgreement.PublicKey {
        guard s.lowercased().hasPrefix("age1"), !s.lowercased().hasPrefix("age1pq1"),
            let raw = Bech32.decode(s, hrp: "age"), raw.count == 32,
            let key = try? Curve25519.KeyAgreement.PublicKey(rawRepresentation: raw)
        else { throw Failure.badRecipient }
        return key
    }

    static func pqKey(_ s: String) throws -> XWingMLKEM768X25519.PublicKey {
        guard let raw = Bech32.decode(s, hrp: "age1pq"),
            let key = try? XWingMLKEM768X25519.PublicKey(rawRepresentation: raw)
        else { throw Failure.badRecipient }
        return key
    }

    /// One age file (binary) holding `plain`, sealed to `recipient`.
    static func seal(_ plain: Data, to recipient: Recipient) throws -> Data {
        let fileKey = try random(16)
        var header = Data("age-encryption.org/v1\n".utf8)
        header.append(try stanza(fileKey, recipient))
        header.append(Data("---".utf8))
        let macKey = HKDF<SHA256>.deriveKey(
            inputKeyMaterial: SymmetricKey(data: fileKey), salt: Data(), info: Data("header".utf8), outputByteCount: 32)
        let mac = Data(HMAC<SHA256>.authenticationCode(for: header, using: macKey))
        var out = header
        out.append(Data(" \(base64(mac))\n".utf8))
        out.append(try payload(fileKey, plain))
        return out
    }

    private static func stanza(_ fileKey: Data, _ recipient: Recipient) throws -> Data {
        switch recipient {
        case .x25519(let to):
            let ephemeral = Curve25519.KeyAgreement.PrivateKey()
            let share = ephemeral.publicKey.rawRepresentation
            let shared = try ephemeral.sharedSecretFromKeyAgreement(with: to)
            let wrap = shared.hkdfDerivedSymmetricKey(
                using: SHA256.self, salt: share + to.rawRepresentation,
                sharedInfo: Data("age-encryption.org/v1/X25519".utf8), outputByteCount: 32)
            let body = try ChaChaPoly.seal(fileKey, using: wrap, nonce: ChaChaPoly.Nonce(data: Data(count: 12)))
            return Data("-> X25519 \(base64(share))\n\(lines(body.ciphertext + body.tag))".utf8)
        case .pq(let to):
            let suite = HPKE.Ciphersuite(kem: .XWingMLKEM768X25519, kdf: .HKDF_SHA256, aead: .chaChaPoly)
            var sender = try HPKE.Sender(
                recipientKey: to, ciphersuite: suite, info: Data("age-encryption.org/mlkem768x25519".utf8))
            let body = try sender.seal(fileKey)
            return Data("-> mlkem768x25519 \(base64(sender.encapsulatedKey))\n\(lines(body))".utf8)
        }
    }

    /// age's payload: a 16-byte nonce, then 64 KiB chunks under ChaCha20-Poly1305, the last one marked (an empty
    /// plaintext is one empty last chunk).
    private static func payload(_ fileKey: Data, _ plain: Data) throws -> Data {
        let salt = try random(16)
        let key = HKDF<SHA256>.deriveKey(
            inputKeyMaterial: SymmetricKey(data: fileKey), salt: salt, info: Data("payload".utf8), outputByteCount: 32)
        var out = salt
        let size = 64 * 1024
        let bytes = [UInt8](plain)
        var pos = 0
        var counter: UInt64 = 0
        repeat {
            let end = min(pos + size, bytes.count)
            let last = end == bytes.count
            var nonce = [UInt8](repeating: 0, count: 12)
            for i in 0..<8 { nonce[10 - i] = UInt8(truncatingIfNeeded: counter >> (8 * UInt64(i))) }
            nonce[11] = last ? 1 : 0
            let box = try ChaChaPoly.seal(Data(bytes[pos..<end]), using: key, nonce: ChaChaPoly.Nonce(data: nonce))
            out.append(box.ciphertext)
            out.append(box.tag)
            pos = end
            counter += 1
            if last { break }
        } while true
        return out
    }

    /// ASCII armor: standard base64 with padding, 64 columns.
    static func armor(_ file: Data) -> String {
        let b64 = file.base64EncodedString()
        var rows: [String] = []
        var i = b64.startIndex
        while i < b64.endIndex {
            let j = b64.index(i, offsetBy: 64, limitedBy: b64.endIndex) ?? b64.endIndex
            rows.append(String(b64[i..<j]))
            i = j
        }
        return "-----BEGIN AGE ENCRYPTED FILE-----\n" + rows.joined(separator: "\n") + "\n-----END AGE ENCRYPTED FILE-----\n"
    }

    /// A stanza's body: base64 without padding in 64-column lines, the last one shorter (an empty line when it's even).
    private static func lines(_ body: Data) -> String {
        let b64 = base64(body)
        var out = ""
        var i = b64.startIndex
        while true {
            let j = b64.index(i, offsetBy: 64, limitedBy: b64.endIndex) ?? b64.endIndex
            out += b64[i..<j] + "\n"
            if b64.distance(from: i, to: j) < 64 { break }
            i = j
        }
        return out
    }

    private static func base64(_ d: Data) -> String {
        d.base64EncodedString().replacingOccurrences(of: "=", with: "")
    }

    private static func random(_ n: Int) throws -> Data {
        var d = Data(count: n)
        let ok = d.withUnsafeMutableBytes { SecRandomCopyBytes(kSecRandomDefault, n, $0.baseAddress!) }
        guard ok == errSecSuccess else { throw Failure.random }
        return d
    }
}
