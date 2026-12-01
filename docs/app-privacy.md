# Privacy: the Fleetlayer phone app

The Fleetlayer app for iPhone shows and steers the agent sessions on your own fleet. It talks to servers you run, and
sends nothing to us.

## What we collect

Nothing. The app has no analytics, no advertising, no tracking and no account with us. DocSpring, Inc., which publishes
the app, runs no server the app talks to.

## Where your data goes

- **Your fleet.** The app connects to the control plane address you type in, and to that fleet's sign-in page. Session
  names, conversations, the messages and pictures you send, and usage readings travel between your phone and those
  servers over HTTPS. Whoever runs the fleet (usually you) holds that data.
- **Icons.** If you ask the app to fetch a website's icon for a session, it requests that icon from the website you
  name.
- **The demo fleet.** "Look around a demo fleet" is made-up data inside the app. Nothing leaves the phone.

## What stays on the phone

- The device token your fleet gave the phone, in the iOS Keychain.
- If you set up approving from the phone: two keys in the Secure Enclave, which never leave it.
- Recent conversations, your settings, and messages still to be sent, in the app's own files. Deleting the app removes
  them.
- Pictures you choose or take are sent only to the session you send them to. The camera is used only when you take
  a picture.
- Face ID is handled by iOS. The app learns only whether it succeeded.

## TestFlight and the App Store

Apple collects crash reports and usage figures from people who agree to share them, and shows them to us. If you send
feedback through TestFlight, we receive what you write, your screenshot and your email address. Apple's privacy
policy covers that.

## Removing your data

Tap Disconnect in Settings to remove the device token; remove the phone from your devices on your fleet's dashboard to
revoke it. There is no account with us to delete.

## Contact

hello@fleetlayer.ai

Last changed: 1 December 2026.
