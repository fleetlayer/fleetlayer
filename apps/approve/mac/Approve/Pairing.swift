import ApproverKeys
import AuthenticationServices
import CryptoKit
import FleetlayerCore
import Foundation
import Security
import SwiftUI

/// This Mac as a device of its person's, and its approver key at the control plane.
///
/// All of it is one keychain item in the app's own access group, the addresses included: only this app, as signed,
/// reads or changes it. Another program running as the same person can't take the token, and can't point the app (and
/// with it the token) at a server of its own.
struct Paired: Codable, Equatable {
    /// The control plane's address.
    var server: String
    /// The fleet's sign-in service, where the key is confirmed.
    var signin: String
    /// This Mac's device token.
    var token: String
    /// The approver key's ID (`apk_…`), once the control plane has the public halves.
    var key: String?
    /// The request the person confirms on the sign-in page.
    var request: String?
    var enrolledAt: Date?
    /// Whether the control plane takes this key's signatures yet.
    var active = false
    var signFingerprint: String?
    var readFingerprint: String?
    /// The fleet the key approves for, saved when it enrolled (sc-8761): every decision is bound to it, and a request in
    /// another fleet is refused. Nil for a key enrolled before that, until the app saves it once.
    var fleet: ApproverFleet?

    var base: URL? { Pairing.url(server) }

    /// A key the control plane has that isn't confirmed yet.
    var isPending: Bool { key != nil && !active }

    private static let item: [CFString: Any] = [
        kSecClass: kSecClassGenericPassword, kSecAttrService: "ai.fleetlayer.approve", kSecAttrAccount: "pairing",
        kSecUseDataProtectionKeychain: true,
    ]

    static func load() -> Paired? {
        var found: CFTypeRef?
        let query = item.merging([kSecReturnData: true, kSecMatchLimit: kSecMatchLimitOne]) { $1 }
        guard SecItemCopyMatching(query as CFDictionary, &found) == errSecSuccess, let data = found as? Data,
            let paired = try? JSONDecoder().decode(Paired.self, from: data), paired.base != nil
        else { return nil }
        return paired
    }

    func save() throws {
        let data = try JSONEncoder().encode(self)
        SecItemDelete(Paired.item as CFDictionary)
        let add = Paired.item.merging([kSecValueData: data, kSecAttrAccessible: kSecAttrAccessibleWhenUnlockedThisDeviceOnly]) { $1 }
        let status = SecItemAdd(add as CFDictionary, nil)
        guard status == errSecSuccess else { throw Pairing.Problem(text: "This Mac's keychain refused it (\(status)).") }
    }

    static func remove() {
        SecItemDelete(item as CFDictionary)
    }
}

/// Making this Mac a device of the person's: the fleet says where its sign-in service is, and the person signs in
/// there (OpenID Connect's authorization code flow with PKCE, as the device client), which answers with a device token.
enum Pairing {
    static let client = "approve-mac"
    static let scheme = "ai.fleetlayer.approve"
    static let redirect = "ai.fleetlayer.approve:/signin"

    struct Problem: Error {
        let text: String
    }

    private struct Discovery: Decodable {
        let authorization_endpoint: URL
        let token_endpoint: URL
    }

    private struct Tokens: Decodable {
        let fleetlayer_device_token: String?
        let fleetlayer_approver: Enrolled?
    }

    /// The Mac's approver key, enrolled by the passkey on the sign-in page that showed its fingerprints.
    struct Enrolled: Decodable {
        let id: String
        let request: String
        let fleet: ApproverFleet?
        let active: Bool?
    }

    /// What signing in gave this Mac: its device token, and its approver key when the sign-in enrolled it too.
    struct Signed {
        let token: String
        let approver: Enrolled?
    }

    /// An address as typed: https, or http for this machine only.
    static func url(_ address: String) -> URL? {
        var text = address.trimmingCharacters(in: .whitespacesAndNewlines)
        if !text.contains("://") { text = "https://" + text }
        guard let url = URL(string: text), let scheme = url.scheme?.lowercased(), let host = url.host()?.lowercased(), !host.isEmpty
        else { return nil }
        let local = ["localhost", "127.0.0.1", "::1"].contains(host)
        return scheme == "https" || (scheme == "http" && local) ? url : nil
    }

    /// Where the fleet's sign-in service is, as its control plane says.
    static func service(of fleet: URL) async throws(Problem) -> URL {
        struct Plane: Decodable {
            let signin: String?
        }
        var request = URLRequest(url: fleet.appending(path: ".well-known/fleetlayer"))
        request.timeoutInterval = 15
        let answer: (Data, URLResponse)
        do {
            answer = try await patiently(request)
        } catch let error as URLError where error.code == .notConnectedToInternet {
            throw Problem(text: offline)
        } catch {
            throw Problem(text: "No fleet answered at that address.")
        }
        guard (answer.1 as? HTTPURLResponse)?.statusCode == 200,
            let signin = (try? JSONDecoder().decode(Plane.self, from: answer.0))?.signin, let service = url(signin)
        else { throw Problem(text: "No fleet answered at that address.") }
        return service
    }

    static let offline =
        "Can't reach your network. If this Mac is online, allow Fleetlayer Approve in System Settings › Privacy & Security › Local Network."

    /// A request that waits while macOS asks the person whether this app may reach devices on their local network,
    /// where a fleet at a home address is. Until they answer, and after they refuse, every connection there fails at
    /// once as "not connected to the internet"; once they allow it, the next try goes through.
    static func patiently(_ request: URLRequest) async throws -> (Data, URLResponse) {
        let end = ContinuousClock.now + .seconds(120)
        while true {
            do {
                return try await URLSession.shared.data(for: request)
            } catch let error as URLError where error.code == .notConnectedToInternet && ContinuousClock.now < end {
                try await Task.sleep(for: .seconds(1))
            }
        }
    }

    /// The device token (and, when `keys` came along, the approver key the same passkey enrolled), or nil when the
    /// person closed the sign-in window. With `keys`, the sign-in page shows their fingerprints beside "They match:
    /// add this device with your passkey": one passkey for the whole setup.
    static func signIn(at base: URL, keys: (sign: Data, read: Data)? = nil) async throws(Problem) -> Signed? {
        let found: Discovery
        do {
            let (data, _) = try await patiently(URLRequest(url: base.appending(path: ".well-known/openid-configuration")))
            found = try JSONDecoder().decode(Discovery.self, from: data)
        } catch {
            throw Problem(text: "The fleet's sign-in service didn't answer.")
        }
        // Both endpoints must be the service's own: the code and its verifier go nowhere else.
        guard found.authorization_endpoint.host() == base.host(), found.token_endpoint.host() == base.host(),
            found.token_endpoint.scheme == base.scheme, found.authorization_endpoint.scheme == base.scheme
        else { throw Problem(text: "That sign-in service points somewhere else.") }

        let verifier = random(48)
        let state = random(24)
        let challenge = encoded(Data(SHA256.hash(data: Data(verifier.utf8))))
        guard var ask = URLComponents(url: found.authorization_endpoint, resolvingAgainstBaseURL: false) else {
            throw Problem(text: "That sign-in service can't be used.")
        }
        ask.queryItems = [
            URLQueryItem(name: "response_type", value: "code"),
            URLQueryItem(name: "client_id", value: client),
            URLQueryItem(name: "redirect_uri", value: redirect),
            URLQueryItem(name: "scope", value: "openid"),
            URLQueryItem(name: "state", value: state),
            URLQueryItem(name: "nonce", value: random(24)),
            URLQueryItem(name: "code_challenge", value: challenge),
            URLQueryItem(name: "code_challenge_method", value: "S256"),
        ]
        if let keys {
            ask.queryItems? += [
                URLQueryItem(name: "fleetlayer_approver_sign", value: keys.sign.base64EncodedString()),
                URLQueryItem(name: "fleetlayer_approver_read", value: keys.read.base64EncodedString()),
            ]
        }
        // `+` in a query reads as a space at the other end, and base64 has them.
        ask.percentEncodedQuery = ask.percentEncodedQuery?.replacingOccurrences(of: "+", with: "%2B")
        guard let asking = ask.url else { throw Problem(text: "That sign-in service can't be used.") }

        let back: URL
        do {
            back = try await WebSignIn.run(asking, scheme: scheme)
        } catch {
            if (error as? ASWebAuthenticationSessionError)?.code == .canceledLogin { return nil }
            #if DEBUG
                FileHandle.standardError.write(Data("sign-in: \(error)\n".utf8))
            #endif
            throw Problem(text: "Sign-in didn't finish.")
        }
        let answer = URLComponents(url: back, resolvingAgainstBaseURL: false)?.queryItems ?? []
        let value = { (name: String) in answer.first { $0.name == name }?.value }
        if value("state") == state, value("error") == "access_denied", keys != nil {
            throw Problem(text: "The fingerprints didn't match, so this Mac wasn't added. Tell whoever looks after your fleet.")
        }
        guard value("state") == state, let code = value("code") else { throw Problem(text: "Sign-in was refused.") }

        var request = URLRequest(url: found.token_endpoint)
        request.httpMethod = "POST"
        request.setValue("application/x-www-form-urlencoded", forHTTPHeaderField: "Content-Type")
        var form = URLComponents()
        form.queryItems = [
            URLQueryItem(name: "grant_type", value: "authorization_code"),
            URLQueryItem(name: "client_id", value: client),
            URLQueryItem(name: "code", value: code),
            URLQueryItem(name: "redirect_uri", value: redirect),
            URLQueryItem(name: "code_verifier", value: verifier),
            URLQueryItem(name: "device_label", value: Host.current().localizedName ?? "Mac"),
        ]
        // A form's `+` means a space, so a real one is escaped.
        request.httpBody = Data((form.percentEncodedQuery ?? "").replacingOccurrences(of: "+", with: "%2B").utf8)
        do {
            let (data, response) = try await URLSession.shared.data(for: request)
            let tokens = try JSONDecoder().decode(Tokens.self, from: data)
            guard (response as? HTTPURLResponse)?.statusCode == 200, let token = tokens.fleetlayer_device_token
            else { throw Problem(text: "This fleet doesn't add devices by sign-in yet.") }
            return Signed(token: token, approver: tokens.fleetlayer_approver)
        } catch let problem as Problem {
            throw problem
        } catch {
            throw Problem(text: "The sign-in service didn't answer.")
        }
    }

    private static func random(_ bytes: Int) -> String {
        var generator = SystemRandomNumberGenerator()
        return encoded(Data((0..<bytes).map { _ in UInt8.random(in: .min ... .max, using: &generator) }))
    }

    private static func encoded(_ data: Data) -> String {
        data.base64EncodedString()
            .replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
    }
}

/// The system's sign-in window, over the app's own window.
@MainActor final class WebSignIn: NSObject, ASWebAuthenticationPresentationContextProviding {
    /// The one that's open, so "They don't match" in the app's own window can close it.
    private static var open: ASWebAuthenticationSession?

    /// Closes the open sign-in window: its sign-in ends as if the person had closed it.
    static func cancel() { open?.cancel() }

    static func run(_ url: URL, scheme: String) async throws -> URL {
        let anchor = WebSignIn()
        defer { open = nil }
        return try await withCheckedThrowingContinuation { waiting in
            // The answer comes on one of the system's own threads: a closure of this main-actor class would crash
            // there on Swift's isolation check, so this one belongs to no actor.
            let session = ASWebAuthenticationSession(url: url, callbackURLScheme: scheme) { @Sendable back, error in
                // Kept until the answer comes.
                _ = anchor
                if let back { waiting.resume(returning: back) } else { waiting.resume(throwing: error ?? CancellationError()) }
            }
            session.presentationContextProvider = anchor
            open = session
            if !session.start() { waiting.resume(throwing: CancellationError()) }
        }
    }

    func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
        NSApp.keyWindow ?? NSApp.windows.first ?? ASPresentationAnchor()
    }
}

/// Setting this Mac up, and what it shows once it is.
@MainActor @Observable final class SetupModel {
    /// A key that isn't confirmed within this long has lapsed at the control plane: setting up starts over.
    static let lapse: TimeInterval = 15 * 60

    private(set) var paired: Paired?
    var address = ""
    #if DEBUG
        nonisolated(unsafe) static var trying: String?
    #endif
    private(set) var busy = false
    private(set) var problem: String?
    /// While the sign-in page is open: the fingerprints of the keys it was sent, to compare with the ones it shows.
    private(set) var signingIn: (sign: String, read: String)?
    /// The person said the fingerprints don't match while the sign-in page was open.
    private var mismatched = false

    /// A Mac as set up already, never read or changed: the pictures of the app (`Snapshots.swift`).
    private var still = false

    init() {
        paired = Paired.load()
    }

    #if DEBUG
        init(still paired: Paired?) {
            self.paired = paired
            still = true
        }
    #endif

    static let notAdded = "This Mac wasn't added, because the fingerprints didn't match. If you didn't start this, tell whoever looks after your fleet."
    private let keys = ApproverKeys()

    private func client(_ paired: Paired) -> Client<URLSessionTransport>? {
        paired.base.map { Client(URLSessionTransport(base: $0, token: paired.token)) }
    }

    /// Signs in (unless this Mac is a device already), makes the keys, hands over their public halves and opens the
    /// sign-in page where the person confirms them.
    func setUp() async {
        guard !busy else { return }
        busy = true
        defer { busy = false }
        problem = nil
        do {
            var mac: Paired
            if let paired {
                mac = paired
            } else {
                guard let fleet = Pairing.url(address) else { throw Pairing.Problem(text: "That isn't an address.") }
                let service = try await Pairing.service(of: fleet)
                // The keys first, so the sign-in page shows their fingerprints and its one passkey enrols them too.
                keys.remove()
                let made = try keys.make()
                mismatched = false
                signingIn = (
                    ApproverBytes.fingerprint(of: made.sign, sha256: sha256), ApproverBytes.fingerprint(of: made.read, sha256: sha256)
                )
                defer { signingIn = nil }
                let signed = try await Pairing.signIn(at: service, keys: made)
                if mismatched {
                    // Even if the sign-in had already gone through, the Mac adds nothing it was told doesn't match.
                    if let signed, let key = signed.approver?.id, Approval.isID(key) {
                        let made = Paired(server: fleet.absoluteString, signin: service.absoluteString, token: signed.token)
                        if let client = client(made) { try? await client.removeApproverKey(key) }
                    }
                    keys.remove()
                    problem = Self.notAdded
                    return
                }
                guard let signed else { return }
                mac = Paired(server: fleet.absoluteString, signin: service.absoluteString, token: signed.token)
                if let enrolled = signed.approver, Approval.isID(enrolled.id), Approval.isID(enrolled.request) {
                    (mac.key, mac.request, mac.enrolledAt, mac.active) = (enrolled.id, enrolled.request, Date(), enrolled.active == true)
                    mac.fleet = enrolled.fleet
                    mac.signFingerprint = ApproverBytes.fingerprint(of: made.sign, sha256: sha256)
                    mac.readFingerprint = ApproverBytes.fingerprint(of: made.read, sha256: sha256)
                    try mac.save()
                    paired = mac
                    return
                }
                // A sign-in service that doesn't enrol at sign-in: the key is enrolled below, and confirmed on its page.
                try mac.save()
                paired = mac
            }
            guard let client = client(mac) else { return }
            // New keys every time: a lapsed or refused pair is never offered again.
            keys.remove()
            let made = try keys.make()
            let answer = try await client.enrolApprover(name: Host.current().localizedName ?? "Mac", signKey: made.sign, readKey: made.read)
            guard Approval.isID(answer.id), Approval.isID(answer.request) else { throw APIError.unreadable }
            (mac.key, mac.request, mac.enrolledAt, mac.active) = (answer.id, answer.request, Date(), false)
            mac.fleet = answer.fleet
            mac.signFingerprint = ApproverBytes.fingerprint(of: made.sign, sha256: sha256)
            mac.readFingerprint = ApproverBytes.fingerprint(of: made.read, sha256: sha256)
            try mac.save()
            paired = mac
            await openPage()
        } catch let found as Pairing.Problem {
            problem = found.text
        } catch APIError.notFound {
            problem = "This fleet doesn't take approvals from devices yet."
        } catch APIError.signedOut {
            // The device was removed from the person's account: sign in afresh.
            forget()
            problem = "This Mac was removed from your devices. Set it up again."
        } catch {
            problem = "That didn't go through. Try again."
        }
    }

    /// The sign-in page for the waiting key, in the person's own browser, where their passkey is. It names the fleet
    /// (`tenant`) as well as the request: the page shows nothing without both.
    func openPage() async {
        guard let paired, let request = paired.request, let base = Pairing.url(paired.signin),
            var page = URLComponents(url: base.appending(path: "stepup"), resolvingAgainstBaseURL: false)
        else { return }
        var fleet = paired.fleet
        if fleet == nil, let client = client(paired) { fleet = try? await client.approverFleet() }
        guard let tenant = fleet?.id else {
            problem = "Your fleet didn't say which fleet this is. Try again."
            return
        }
        page.queryItems = [URLQueryItem(name: "tenant", value: tenant), URLQueryItem(name: "approval", value: request)]
        if let url = page.url { NSWorkspace.shared.open(url) }
    }

    /// While the key waits: the first signed read the control plane takes says it counts now. A key that lapsed
    /// (15 minutes unconfirmed) or was removed (the fingerprints didn't match, or it was taken away) is dropped.
    func follow() async {
        while !Task.isCancelled, !still {
            if let mac = paired, let key = mac.key, let client = client(mac) {
                do {
                    _ = try await Approver(client, keys: keys, keyID: key, fleet: mac.fleet).pending()
                    if paired == mac, !mac.active || mac.fleet == nil {
                        var active = mac
                        active.active = true
                        // A key enrolled before decisions named their fleet: save it once, from the control plane
                        // this Mac paired with; from then on it's this record's, not the request's.
                        if active.fleet == nil { active.fleet = try? await client.approverFleet() }
                        if (try? active.save()) != nil { paired = active }
                    }
                } catch APIError.refused(let why) where paired == mac {
                    if let ended = Ended(why) ?? (mac.isPending && Date().timeIntervalSince(mac.enrolledAt ?? .distantPast) > SetupModel.lapse ? .lapsed : nil) {
                        await dropKey()
                        problem = ended.text
                    }
                } catch {}
            }
            try? await Task.sleep(for: .seconds(2))
        }
    }

    /// "They don't match", from this window: while the sign-in page is open, it's closed and nothing is added; once a
    /// key waits for its confirmation, the key is taken off the person's account and this Mac is no longer a device.
    func mismatch() async {
        if signingIn != nil {
            mismatched = true
            WebSignIn.cancel()
            return
        }
        await remove()
        problem = Self.notAdded
    }

    /// Takes the key off the person's account and off this Mac. The Mac stays a device of theirs.
    func dropKey() async {
        guard var mac = paired else { return }
        if let key = mac.key, let client = client(mac) { try? await client.removeApproverKey(key) }
        keys.remove()
        (mac.key, mac.request, mac.enrolledAt, mac.active, mac.signFingerprint, mac.readFingerprint) = (nil, nil, nil, false, nil, nil)
        try? mac.save()
        paired = mac
    }

    /// Everything: the key, and what made this Mac a device.
    func remove() async {
        busy = true
        defer { busy = false }
        await dropKey()
        forget()
        problem = nil
    }

    private func forget() {
        keys.remove()
        Paired.remove()
        paired = nil
    }
}

/// Why the control plane no longer takes a key, read from its refusal.
enum Ended {
    case lapsed, removed

    init?(_ refusal: String) {
        if refusal.contains("is lapsed") { self = .lapsed } else if refusal.contains("is removed") { self = .removed } else { return nil }
    }

    var text: String {
        switch self {
        case .lapsed: "That took too long. Set up again."
        case .removed: "This Mac's key was removed. Set up again."
        }
    }
}
