import Foundation
import Security

/// A push's sealed note, opened with this phone's keys (sc-9545): one per fleet, in the App Group's Keychain, kept by
/// the app's IosPush. Shared by the notification service, which shows notifications, and the app, which opens badge
/// updates in the background (sc-12464).
struct PushNote {
    let fleet: String
    /// `blocked`, `question`, `approval`, or `badge` for an update of the icon's number only.
    let kind: String
    let title: String
    let body: String
    /// What to open on a tap, as JSON (`{"node", "sessionId"}`, `{"approval": "..."}` or `{"todo": "..."}`).
    let open: String?
    /// The app icon's badge: everything waiting under Needs you, as the control plane counted it when it sent this.
    let count: Int?

    /// The note in a push's `s`, opened with whichever fleet's key opens it; nil when none does.
    @available(iOS 26.0, *)
    static func open(_ info: [AnyHashable: Any]) -> PushNote? {
        guard let sealed = info["s"] as? String, let file = Data(base64Encoded: sealed) else { return nil }
        for (fleet, seed) in keys() {
            guard let identity = try? AgePqIdentity(seed: seed), let plain = identity.open(file),
                let note = try? JSONSerialization.jsonObject(with: plain) as? [String: Any], note["v"] as? Int == 1
            else { continue }
            let kind = note["kind"] as? String ?? ""
            let title = note["title"] as? String
            // A notification has words to show; only a badge update goes without.
            if title == nil && kind != "badge" { continue }
            var open: String?
            if let o = note["open"], !(o is NSNull), let data = try? JSONSerialization.data(withJSONObject: o) {
                open = String(data: data, encoding: .utf8)
            }
            let count = (note["count"] as? Int).flatMap { $0 >= 0 ? $0 : nil }
            return PushNote(fleet: fleet, kind: kind, title: title ?? "", body: note["body"] as? String ?? "", open: open, count: count)
        }
        return nil
    }

    /// Each fleet's key: its name in the app (the Keychain item's account) and its seed.
    private static func keys() -> [(String, Data)] {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: "ai.fleetlayer.mobile.push",
            kSecMatchLimit as String: kSecMatchLimitAll,
            kSecReturnAttributes as String: true,
            kSecReturnData as String: true,
        ]
        if let group = Bundle.main.object(forInfoDictionaryKey: "FleetlayerAppGroup") as? String, !group.isEmpty {
            query[kSecAttrAccessGroup as String] = group
        }
        var out: CFTypeRef?
        guard SecItemCopyMatching(query as CFDictionary, &out) == errSecSuccess, let items = out as? [[String: Any]] else { return [] }
        return items.compactMap { item in
            guard let fleet = item[kSecAttrAccount as String] as? String, let data = item[kSecValueData as String] as? Data,
                let kept = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
                let seed = (kept["seed"] as? String).flatMap({ Data(base64Encoded: $0) }), seed.count == 32
            else { return nil }
            return (fleet, seed)
        }
    }
}
