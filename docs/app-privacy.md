# Privacy: the Fleetlayer phone app

The Fleetlayer app for iPhone and Android shows and steers the agent sessions on your own fleet. It talks to servers you run.
It sends us two things: a report when it crashes, which you can turn off, and, if you turn notifications on, what's
needed to deliver them to your phone. We can't read the notifications themselves.

## What we collect

Crash reports, unless you turn them off under Settings, "Send crash reports". When the app crashes, it sends DocSpring,
Inc., which publishes the app, a report through [Sentry](https://sentry.io): where in the app's code it crashed, the
app's version, the phone's model, its iOS or Android version, language setting and time zone, and how much memory
and storage it had. A report never
carries your fleet's address, session names, what your sessions say, the messages you send, your name or email, or
anything that identifies you or your phone, and Sentry is set not to keep the IP address a report came from. We use
the reports only to find and fix crashes, and Sentry keeps them for up to 90 days.

Notifications, if you turn them on. Apple and Google deliver notifications only from the app's publisher, so the app
registers with our push relay at push.fleetlayer.ai. The relay keeps the phone's push token from Apple or Google, which
app and platform it's for, a hash of the handle and key the phone made, and when it was last used. Your fleet
encrypts each notification to a key that never leaves your phone before it reaches the relay, so the relay, Apple and
Google see only that something arrived for that phone, never what it says or which fleet sent it.

Nothing else: the app has no analytics, no advertising, no tracking and no account with us.

## Where your data goes

- **Crash reports**, as above, to Sentry, unless you turn them off.
- **Notifications**, if you turn them on: the push token to our push relay, as above, and encrypted notifications from
  your fleet through the relay to Apple or Google, and on to your phone.
- **Your fleet.** The app connects to the control plane address you type in, and to that fleet's sign-in page. Session
  names, conversations, the messages and pictures you send, and usage readings travel between your phone and those
  servers over HTTPS. Whoever runs the fleet (usually you) holds that data. So does what the phone's keys sign, with
  their public halves and the phone's name when it joins your device chain; the keys themselves never leave the phone.
- **The relay.** If you connect through the relay, the relay service at `<name>.fleetlayer.link` sees your phone's IP
  address and your control plane's relay name, but not what passes through it: the connection is encrypted end to end.
  The fleetlayer.ai/connect page you open from a pairing link runs in your browser and sends nothing to us.
- **Icons.** If you ask the app to fetch a website's icon for a session, it requests that icon from the website you
  name.
- **The demo fleet.** "Look around a demo fleet" is made-up data inside the app. Nothing leaves the phone.

## What stays on the phone

- The device token your fleet gave the phone: in the iOS Keychain on an iPhone, and on Android in a file encrypted
  with a key in the phone's Android Keystore.
- Keys in the Secure Enclave on an iPhone, or in the Android Keystore's secure hardware on Android, which never leave
  it:
  - if you set up approving from the phone, its two approver keys, and a messages key that signs only the messages
    the phone encrypts end to end;
  - if the phone is on your device chain (the list of devices that act for you on your fleet), a chain key, which signs
    your approvals and adds or removes your other devices, and a login key, which signs the phone in to your fleet;
  - if the phone keeps your fleet's recovery kit, the fleet's admin key, unlocked with Face ID or your fingerprint each
    time it signs.
- What the phone checks those against: your fleet's ID and the record of your device chain (its devices' names and
  public keys), in the app's own files. The app's files also list the machines it has encrypted messages to, so it
  never sends one of them a message unencrypted. That list stays when you sign out.
- While you make a recovery kit: its recovery seed, kept like the device token until the kit has been shown to you,
  then deleted. The kit itself is shown once, and kept only where you save it.
- Recent conversations, your settings, and messages still to be sent, in the app's own files. Deleting the app removes
  them.
- Pictures and files you choose or take are sent only to the session you send them to, and kept in the app's files
  only until they're delivered. Files go as they are and are never opened on the phone. The camera is used only when
  you take a picture.
- For sharing from other apps (from version 0.2): the names of your sessions and a copy of the device token, in a
  folder and a Keychain group that only Fleetlayer and its share extension can read. Pictures and files you share go
  only to the session you pick; one that can't go yet waits in that folder until the app sends it. The sessions you open are offered in iOS's share sheet, from suggestions iOS keeps on the
  phone; signing out of a fleet deletes them.
- On Android, sharing works the same way: the names of your sessions stay in the app's own files, and the sessions
  you open are offered in Android's share sheet as shortcuts kept on the phone.
- Face ID, and your fingerprint or face on Android, are handled by the phone's system. The app learns only whether
  the check succeeded.

## The App Store, TestFlight and Google Play

Apple collects crash reports and usage figures from people who agree to share them, and shows them to us. If you send
feedback through TestFlight, we receive what you write, your screenshot and your email address. Apple's privacy
policy covers that. Google Play likewise shows us install counts and crash and performance figures from phones whose
owners share them with Google, under Google's privacy policy.

## Removing your data

Tap Sign out in Settings to remove the device token; remove the phone from your devices on your fleet's dashboard,
or sign out everywhere at your fleet's sign-in page, to revoke it. A phone unused for 90 days is signed out by itself. Signing out also asks the push relay to delete the phone's
registration, and the relay deletes any registration no notification has been sent to for six months. There is no
account with us to delete.

## Contact

hello@fleetlayer.ai

Last changed: 10 December 2026.
