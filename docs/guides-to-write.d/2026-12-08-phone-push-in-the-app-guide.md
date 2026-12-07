## Push notifications in the phone apps

- **What it is:** the iPhone app's push (a notification service extension that opens each encrypted push with the
  fleets' keys from the App Group's Keychain, registering only once a fleet offers a relay) isn't in the phone app
  developer guide. `project.yml` sets `aps-environment: development`, and an App Store export needs production.
- **How it was solved:** built in 6c73e728 (sc-9545); the relay is docs/push-relay.md, settings docs/notifications.md.
- **Where it lives now:** apps/mobile (Push.kt, Push.ios.kt, the Notifications extension). Should become a "Push
  notifications" section in docs/guides/phone-app.md once 0.2.1, the first build with push, is on the App Store.
