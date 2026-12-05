import CryptoKit
import Foundation
import Security
import Shared

/// A plane root's cryptography (sc-9574), which the shared Kotlin can't reach: CryptoKit's Ed25519 for the recovery
/// key and its P-256 for checking admins' signatures. Set once when the app starts; the rules are the shared core's
/// (PlaneRoot.kt), this only does the arithmetic.
enum PlaneRootKeys {
    static func install() {
        let bridge = IosPlaneRootBridge.shared
        bridge.ed25519Public = { seed in
            guard let key = try? Curve25519.Signing.PrivateKey(rawRepresentation: seed) else { return nil }
            return key.publicKey.rawRepresentation
        }
        bridge.ed25519Sign = { seed, message in
            guard let key = try? Curve25519.Signing.PrivateKey(rawRepresentation: seed),
                  let signature = try? key.signature(for: message)
            else { return nil }
            return signature
        }
        bridge.ed25519Verify = { publicKey, message, signature in
            guard let key = try? Curve25519.Signing.PublicKey(rawRepresentation: publicKey) else {
                return KotlinBoolean(value: false)
            }
            return KotlinBoolean(value: key.isValidSignature(signature, for: message))
        }
        bridge.p256Verify = { publicKey, message, signature in
            guard let key = try? P256.Signing.PublicKey(x963Representation: publicKey),
                  let signature = try? P256.Signing.ECDSASignature(derRepresentation: signature)
            else { return KotlinBoolean(value: false) }
            return KotlinBoolean(value: key.isValidSignature(signature, for: message))
        }
        // CryptoKit refuses a point that isn't on the curve.
        bridge.p256OnCurve = { publicKey in
            KotlinBoolean(value: (try? P256.Signing.PublicKey(x963Representation: publicKey)) != nil)
        }
        bridge.random32 = {
            var bytes = Data(count: 32)
            let status = bytes.withUnsafeMutableBytes { SecRandomCopyBytes(kSecRandomDefault, 32, $0.baseAddress!) }
            return status == errSecSuccess ? bytes : nil
        }
    }
}
