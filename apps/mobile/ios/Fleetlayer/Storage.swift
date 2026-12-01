import FleetlayerCore
import Foundation
import Security

/// Where the phone connects, and as which device. The token lives in the Keychain, never in a file.
struct Connection: Codable, Equatable {
    var address: URL
    var handle: String
}

/// One fleet the phone is signed in to. Each keeps its own outbox, drafts and saved conversations, under its own
/// file names, so several can be signed in at once.
struct Account: Codable, Equatable, Identifiable {
    /// Empty for the first fleet ever connected: its files are the ones the app wrote before it knew about several.
    var id: String
    var address: URL
    var handle: String

    /// What this fleet's file names start with.
    var scope: String { id.isEmpty ? "" : "f\(id)-" }
    /// The name its device token is kept under in the Keychain.
    var tokenName: String { id.isEmpty ? address.absoluteString : "\(address.absoluteString)#\(id)" }
    var host: String { address.host() ?? address.absoluteString }
}

enum Keychain {
    private static let service = "ai.fleetlayer.mobile.device-token"

    static func token(for name: String) -> String? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service,
            kSecAttrAccount as String: name, kSecReturnData as String: true,
        ]
        var out: AnyObject?
        guard SecItemCopyMatching(query as CFDictionary, &out) == errSecSuccess, let data = out as? Data else { return nil }
        return String(data: data, encoding: .utf8)
    }

    static func set(_ token: String?, for name: String) {
        let base: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service,
            kSecAttrAccount as String: name,
        ]
        SecItemDelete(base as CFDictionary)
        guard let token else { return }
        var add = base
        add[kSecValueData as String] = Data(token.utf8)
        // Readable only on this phone, and only once it has been unlocked since starting.
        add[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        SecItemAdd(add as CFDictionary, nil)
    }
}

/// Small things kept as JSON files in the app's own folder: the connection, view settings, the outbox, the last
/// fleet seen (so the list shows at once, before the network answers).
enum Files {
    /// What the current fleet's file names start with. Set on the main thread when the fleet shown changes; work
    /// that outlives a change (a sender's saves) takes its scope when it starts.
    nonisolated(unsafe) static var scope = ""
    /// Files that belong to the phone, not to one fleet.
    nonisolated private static let shared: Set<String> = ["settings", "accounts"]

    private static var folder: URL {
        let url = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        try? FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        return url
    }

    /// Remove every file whose name starts with `prefix` (a fleet's cached conversations, on disconnect).
    nonisolated static func removeAll(prefix: String, scope: String = Files.scope) {
        let prefix = scope + prefix
        let folder = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        for url in (try? FileManager.default.contentsOfDirectory(at: folder, includingPropertiesForKeys: nil)) ?? []
        where url.lastPathComponent.hasPrefix(prefix) {
            try? FileManager.default.removeItem(at: url)
        }
    }

    nonisolated static func load<V: Decodable>(_ type: V.Type, _ name: String, scope: String = Files.scope) -> V? {
        guard let data = try? Data(contentsOf: path(name, scope)) else { return nil }
        return try? JSONDecoder().decode(type, from: data)
    }

    nonisolated static func save(_ value: some Encodable, _ name: String, scope: String = Files.scope) {
        guard let data = try? JSONEncoder().encode(value) else { return }
        try? data.write(to: path(name, scope), options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
    }

    nonisolated static func remove(_ name: String, scope: String = Files.scope) {
        try? FileManager.default.removeItem(at: path(name, scope))
    }

    nonisolated private static func path(_ name: String, _ scope: String) -> URL {
        let url = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        try? FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        return url.appendingPathComponent((shared.contains(name) ? "" : scope) + name + ".json")
    }
}

/// Requests to one control plane as one device, over URLSession.
struct Network: Transport {
    let address: URL
    let token: String

    private static let session: URLSession = {
        let config = URLSessionConfiguration.default
        // Longer than the longest wait the app asks the control plane for (50 seconds).
        config.timeoutIntervalForRequest = 75
        config.waitsForConnectivity = false
        // The made-up fleet answers for its own addresses and nothing else.
        config.protocolClasses = [DemoServer.self] + (config.protocolClasses ?? [])
        return URLSession(configuration: config)
    }()

    nonisolated func send(_ request: APIRequest) async throws -> (status: Int, body: Data) {
        let (data, response) = try await Network.session.data(for: request.urlRequest(base: address, token: token))
        return ((response as? HTTPURLResponse)?.statusCode ?? 0, data)
    }
}
