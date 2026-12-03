import AuthenticationServices
import CryptoKit
import SwiftUI
import UIKit

/// Signing this phone in at the fleet's sign-in service: OpenID Connect's authorization code flow with PKCE, as
/// the device client `mobile`. The person uses their passkey in the system's sign-in sheet and says yes to adding
/// the device; the token response then carries a device token for the control plane.
enum SignIn {
    static let client = "mobile"
    static let scheme = "ai.fleetlayer.mobile"
    static let redirect = "ai.fleetlayer.mobile:/signin"

    struct Problem: Error {
        let text: String
    }

    private struct Discovery: Decodable {
        let authorization_endpoint: URL
        let token_endpoint: URL
    }

    private struct Tokens: Decodable {
        let fleetlayer_device_token: String?
    }

    /// The device token, or nil when the person closed the sheet.
    static func run(at address: String, with session: WebAuthenticationSession) async throws(Problem) -> String? {
        guard let base = url(address) else { throw Problem(text: "That isn't an address.") }
        let found: Discovery
        do {
            let (data, _) = try await patiently(URLRequest(url: base.appending(path: ".well-known/openid-configuration")))
            found = try JSONDecoder().decode(Discovery.self, from: data)
        } catch {
            throw Problem(text: "No sign-in service answered at that address.")
        }
        // Both endpoints must be the service's own: the code and its verifier go nowhere else.
        guard found.authorization_endpoint.host() == base.host(), found.token_endpoint.host() == base.host(),
            found.token_endpoint.scheme == base.scheme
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
        guard let asking = ask.url else { throw Problem(text: "That sign-in service can't be used.") }

        let back: URL
        do {
            back = try await session.authenticate(using: asking, callbackURLScheme: scheme)
        } catch {
            if (error as? ASWebAuthenticationSessionError)?.code == .canceledLogin { return nil }
            throw Problem(text: "Sign-in didn't finish.")
        }
        let answer = URLComponents(url: back, resolvingAgainstBaseURL: false)?.queryItems ?? []
        let value = { (name: String) in answer.first { $0.name == name }?.value }
        guard value("state") == state, let code = value("code") else {
            throw Problem(text: "Sign-in was refused.")
        }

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
            URLQueryItem(name: "device_label", value: UIDevice.current.name),
        ]
        // A form's `+` means a space, so a real one is escaped.
        request.httpBody = Data((form.percentEncodedQuery ?? "").replacingOccurrences(of: "+", with: "%2B").utf8)
        do {
            let (data, response) = try await URLSession.shared.data(for: request)
            guard (response as? HTTPURLResponse)?.statusCode == 200,
                let token = try JSONDecoder().decode(Tokens.self, from: data).fleetlayer_device_token
            else { throw Problem(text: "This fleet doesn't add devices by sign-in yet.") }
            return token
        } catch let problem as Problem {
            throw problem
        } catch {
            throw Problem(text: "The sign-in service didn't answer.")
        }
    }

    /// Where the fleet's sign-in service is, as its control plane says (`/.well-known/fleetlayer`), or nil when it
    /// doesn't say.
    static func service(of fleet: String) async -> String? {
        struct Plane: Decodable {
            let signin: String?
        }
        guard let base = url(fleet) else { return nil }
        var request = URLRequest(url: base.appending(path: ".well-known/fleetlayer"))
        request.timeoutInterval = 15
        guard let (data, response) = try? await patiently(request),
            (response as? HTTPURLResponse)?.statusCode == 200
        else { return nil }
        return (try? JSONDecoder().decode(Plane.self, from: data))?.signin
    }

    /// A request that waits while iOS asks the person whether the app may reach devices on their local network,
    /// where a fleet at a home address is. Until they answer, every connection there fails at once as "not connected
    /// to the internet"; once they allow it, the next try goes through.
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

    static func url(_ address: String) -> URL? {
        var text = address.trimmingCharacters(in: .whitespacesAndNewlines)
        if !text.contains("://") { text = "https://" + text }
        guard let url = URL(string: text), url.host() != nil, url.scheme == "https" || url.host() == "localhost" else {
            return nil
        }
        return url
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
