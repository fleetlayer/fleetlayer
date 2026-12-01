import Foundation

/// Where to call and as which key: what `configure` stores. Neither is a secret (the keys stay in the Secure Enclave).
struct Config: Codable, Equatable {
    var server: String
    var key: String

    static var file: URL {
        let support = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        return support.appendingPathComponent("Fleetlayer Approve/config.json")
    }

    static func load() -> Config? {
        guard let data = try? Data(contentsOf: file), let config = try? JSONDecoder().decode(Config.self, from: data),
            config.base != nil
        else { return nil }
        return config
    }

    func save() throws {
        try FileManager.default.createDirectory(at: Config.file.deletingLastPathComponent(), withIntermediateDirectories: true)
        try JSONEncoder().encode(self).write(to: Config.file, options: .atomic)
    }

    /// The control plane's address: https, or http for this machine only. Nil for anything else.
    var base: URL? {
        guard let url = URL(string: server), let scheme = url.scheme?.lowercased(), let host = url.host?.lowercased(), !host.isEmpty
        else { return nil }
        let local = ["localhost", "127.0.0.1", "::1"].contains(host)
        return scheme == "https" || (scheme == "http" && local) ? url : nil
    }
}
