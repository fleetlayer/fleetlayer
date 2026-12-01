import CryptoKit
import Foundation
import LocalAuthentication
import Security

/// SHA-256, for the bytes FleetlayerCore builds.
public func sha256(_ data: Data) -> Data { Data(SHA256.hash(data: data)) }

public enum ApproverKeyError: Error, Equatable {
    /// This device has no such key: it isn't enrolled, or its fingerprints or face were changed (the sign key is
    /// tied to the ones enrolled when it was made).
    case missing
    /// The person cancelled the Touch ID or Face ID prompt.
    case cancelled
    case failed(String)
}

/// A device's two approver keys: P-256, made in the Secure Enclave, never exportable.
/// - `sign` is behind Touch ID or Face ID (the fingerprints or face enrolled when it was made) and signs approvals.
/// - `read` has no prompt, and signs reads and refusals.
public struct ApproverKeys: Sendable {
    public enum Which: String, Sendable, CaseIterable {
        case sign, read
    }

    /// The start of the keys' tags in the keychain; the app's own access group holds them.
    public var tag: String

    public init(tag: String = "ai.fleetlayer.approver") {
        self.tag = tag
    }

    /// Both public keys (X9.63, 65 bytes), making whichever is missing.
    public func make() throws -> (sign: Data, read: Data) {
        (try publicKey(.sign) ?? create(.sign), try publicKey(.read) ?? create(.read))
    }

    /// A key's public half, or nil when this device doesn't have it. Never prompts.
    public func publicKey(_ which: Which) throws -> Data? {
        let context = LAContext()
        // Finding the sign key must not show a prompt: only signing with it does.
        context.interactionNotAllowed = true
        guard let key = try find(which, context) else { return nil }
        return try external(key)
    }

    /// Signs `bytes` (ECDSA over their SHA-256, ASN.1 DER). With the sign key this waits for Touch ID or Face ID,
    /// showing `reason`: call it off the main thread.
    public func sign(_ bytes: Data, with which: Which, reason: String = "") throws -> Data {
        let context = LAContext()
        context.localizedReason = reason
        // Every approval takes a fresh touch: an unlock a moment ago doesn't count.
        context.touchIDAuthenticationAllowableReuseDuration = 0
        return try sign(bytes, with: which, context: context)
    }

    /// Signs with a context the app already has: one whose Touch ID it showed inside its own window and that the
    /// person has just answered, so the signature asks nothing more.
    public func sign(_ bytes: Data, with which: Which, context: LAContext) throws -> Data {
        guard let key = try find(which, context) else { throw ApproverKeyError.missing }
        var error: Unmanaged<CFError>?
        guard let signature = SecKeyCreateSignature(key, .ecdsaSignatureMessageX962SHA256, bytes as CFData, &error) else {
            let failure = error?.takeRetainedValue()
            let code = failure.map { CFErrorGetCode($0) } ?? 0
            if code == LAError.userCancel.rawValue || code == LAError.appCancel.rawValue || code == LAError.systemCancel.rawValue {
                throw ApproverKeyError.cancelled
            }
            throw ApproverKeyError.failed(failure.map { CFErrorCopyDescription($0) as String } ?? "no signature")
        }
        return signature as Data
    }

    /// Removes both keys from this device.
    public func remove() {
        for which in Which.allCases { SecItemDelete(query(which) as CFDictionary) }
    }

    private func query(_ which: Which) -> [CFString: Any] {
        [
            kSecClass: kSecClassKey, kSecAttrKeyType: kSecAttrKeyTypeECSECPrimeRandom,
            kSecAttrApplicationTag: Data("\(tag).\(which.rawValue)".utf8), kSecUseDataProtectionKeychain: true,
        ]
    }

    private func find(_ which: Which, _ context: LAContext) throws -> SecKey? {
        var query = query(which)
        query[kSecReturnRef] = true
        query[kSecUseAuthenticationContext] = context
        var found: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &found)
        switch status {
        case errSecSuccess: return (found as! SecKey)  // swiftlint:disable:this force_cast
        case errSecItemNotFound: return nil
        default: throw ApproverKeyError.failed(message(status))
        }
    }

    private func create(_ which: Which) throws -> Data {
        var flags: SecAccessControlCreateFlags = [.privateKeyUsage]
        var secureEnclave = true
        #if targetEnvironment(simulator)
            // A simulator has no Secure Enclave and no enrolled face: a plain keychain key stands in, so the screens
            // can be worked on. Never compiled into a build for a device.
            secureEnclave = false
            flags = []
        #else
            if which == .sign { flags.insert(.biometryCurrentSet) }
        #endif
        // The sign key only while the device is unlocked; the read key from the first unlock on.
        let accessible = which == .sign ? kSecAttrAccessibleWhenUnlockedThisDeviceOnly : kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        var error: Unmanaged<CFError>?
        guard let access = SecAccessControlCreateWithFlags(nil, accessible, flags, &error) else {
            throw ApproverKeyError.failed("no access control")
        }
        var attributes: [CFString: Any] = [
            kSecAttrKeyType: kSecAttrKeyTypeECSECPrimeRandom, kSecAttrKeySizeInBits: 256, kSecUseDataProtectionKeychain: true,
            kSecPrivateKeyAttrs: [
                kSecAttrIsPermanent: true, kSecAttrApplicationTag: Data("\(tag).\(which.rawValue)".utf8),
                kSecAttrAccessControl: access,
            ] as [CFString: Any],
        ]
        if secureEnclave { attributes[kSecAttrTokenID] = kSecAttrTokenIDSecureEnclave }
        guard let key = SecKeyCreateRandomKey(attributes as CFDictionary, &error) else {
            throw ApproverKeyError.failed(error.map { CFErrorCopyDescription($0.takeRetainedValue()) as String } ?? "no key")
        }
        return try external(key)
    }

    private func external(_ key: SecKey) throws -> Data {
        var error: Unmanaged<CFError>?
        guard let half = SecKeyCopyPublicKey(key), let bytes = SecKeyCopyExternalRepresentation(half, &error) else {
            throw ApproverKeyError.failed("no public key")
        }
        return bytes as Data
    }

    private func message(_ status: OSStatus) -> String {
        (SecCopyErrorMessageString(status, nil) as String?) ?? "keychain error \(status)"
    }
}
