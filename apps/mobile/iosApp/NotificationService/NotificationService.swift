import Foundation
import Security
import UserNotifications

/// Opens each push before it's shown (sc-9545). The relay and Apple carry only `s`, the notification sealed to one of
/// this phone's keys (one per fleet, in the App Group's Keychain, kept by the app's IosPush); this finds the key that
/// opens it and shows what it says. Anything that doesn't open is shown as the relay's own words for the app.
final class NotificationService: UNNotificationServiceExtension {
    private var deliver: ((UNNotificationContent) -> Void)?
    private var fallback: UNMutableNotificationContent?

    override func didReceive(_ request: UNNotificationRequest, withContentHandler handler: @escaping (UNNotificationContent) -> Void) {
        deliver = handler
        let content = (request.content.mutableCopy() as? UNMutableNotificationContent) ?? UNMutableNotificationContent()
        fallback = content
        if #available(iOS 26.0, *), let opened = Self.open(request.content.userInfo) {
            content.title = opened.title
            content.body = opened.body
            content.threadIdentifier = opened.fleet
            // Everything waiting for the person, as the control plane counted it when it sent this.
            if let count = opened.count { content.badge = NSNumber(value: count) }
            var info = content.userInfo
            info.removeValue(forKey: "s")
            info["fleet"] = opened.fleet
            if let open = opened.open { info["open"] = open }
            content.userInfo = info
        }
        handler(content)
        deliver = nil
    }

    override func serviceExtensionTimeWillExpire() {
        if let deliver, let fallback { deliver(fallback) }
        deliver = nil
    }

    private struct Opened {
        let fleet: String
        let title: String
        let body: String
        /// What to open on a tap, as JSON (`{"node", "sessionId"}`, `{"approval": "..."}` or `{"todo": "..."}`).
        let open: String?
        /// The app icon's badge: everything waiting under Needs you.
        let count: Int?
    }

    @available(iOS 26.0, *)
    private static func open(_ info: [AnyHashable: Any]) -> Opened? {
        guard let sealed = info["s"] as? String, let file = Data(base64Encoded: sealed) else { return nil }
        for (fleet, seed) in keys() {
            guard let identity = try? AgePqIdentity(seed: seed), let plain = identity.open(file),
                let note = try? JSONSerialization.jsonObject(with: plain) as? [String: Any],
                note["v"] as? Int == 1, let title = note["title"] as? String
            else { continue }
            var open: String?
            if let o = note["open"], !(o is NSNull), let data = try? JSONSerialization.data(withJSONObject: o) {
                open = String(data: data, encoding: .utf8)
            }
            let count = (note["count"] as? Int).flatMap { $0 >= 0 ? $0 : nil }
            return Opened(fleet: fleet, title: title, body: note["body"] as? String ?? "", open: open, count: count)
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
