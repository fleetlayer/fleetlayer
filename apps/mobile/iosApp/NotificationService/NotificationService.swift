import Foundation
import UserNotifications

/// Opens each push before it's shown (sc-9545). The relay and Apple carry only `s`, the notification sealed to one of
/// this phone's keys ([PushNote]); this shows what it says. Anything that doesn't open is shown as the relay's own words
/// for the app.
final class NotificationService: UNNotificationServiceExtension {
    private var deliver: ((UNNotificationContent) -> Void)?
    private var fallback: UNMutableNotificationContent?

    override func didReceive(_ request: UNNotificationRequest, withContentHandler handler: @escaping (UNNotificationContent) -> Void) {
        deliver = handler
        let content = (request.content.mutableCopy() as? UNMutableNotificationContent) ?? UNMutableNotificationContent()
        fallback = content
        if #available(iOS 26.0, *), let opened = PushNote.open(request.content.userInfo) {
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
}
