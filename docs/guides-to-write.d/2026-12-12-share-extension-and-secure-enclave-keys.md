## An iPhone share extension can't sign with the app's Secure Enclave keys

**What it is:** an iOS app makes a key in the Secure Enclave and signs with it. Later its share extension needs the
same key: to sign or seal a message the person shares from another app. But the extension runs as a process of its
own with its own Keychain access. A key made with no access group lands in the app's own group, so the extension finds
nothing. It reports no error: `SecItemCopyMatching` answers "not found". In Fleetlayer's app, messages shared to a
machine that takes only sealed messages were refused, while the same message sent from the app went through.

**How it was solved:** the key is made in the App Group, which both the app and the extension have in their
entitlements: `kSecAttrAccessGroup` set to the App Group's ID when making the key, and in every query that finds or
deletes it. Every extension in the App Group can then sign with that key, so keep only a key of narrow use there
(Fleetlayer's signs only messages), and keep keys that approve in the app's own group. A query with no group searches every group the process can reach, so without the group in the query the
app could still find an old key that the extension can't. A Secure Enclave key can't be exported or moved, so an
existing key can't be carried across. The app makes a new key in the shared group and vouches for it again (one Face
ID), then deletes the old one. The extension never makes or vouches for a key: it can't show Face ID reliably. A
message the extension can't seal never goes in the clear to a machine that takes sealed messages: it waits for the
app, which can ask the person.

**Where it lives now:** `SecureEnclaveKeys(group)` in the mobile app's iOS code, `MessagesKey(previous = …)` for the
move, and `SealingAs` without a vouch for the share sheet (sc-12541). It belongs in a guide to building an iPhone app
on Fleetlayer's sealed messages, beside the App Group setup for share extensions.
