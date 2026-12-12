# Answer your agents from your phone

The Fleetlayer app shows every agent on every computer in your fleet: what each is doing, the questions and approvals
waiting on you, and their conversations, where you can type a reply. It's free on the
[App Store](https://apps.apple.com/app/fleetlayer/id6841242922) and
[Google Play](https://play.google.com/store/apps/details?id=ai.fleetlayer.app).

## Connect your phone

On your computer:

1. Run `fleetlayer phone` (or `fleetlayer up` the first time). It ends with a QR code.
2. Scan it with your phone's camera. Without the app, the page that opens links to both stores.
3. In the app, enter the address the page shows.
4. On the same screen, turn on Device token and paste what `fleetlayer phone --token` prints on your computer.

Steps 3 and 4 work only for a computer on your tailnet. Through the relay (below), today's apps can't yet check that it's
really talking to your computer, so `fleetlayer phone --token` refuses there: connect that computer with Tailscale
until they can.

On your phone already, in an SSH app connected to your computer? `fleetlayer phone --json` prints the same code's
link instead of a QR code: open the `link` on your phone and it pairs as the scan does. The link holds the code, so
it's yours alone too. `--json` also suits scripts. When your phone can't reach the computer yet, `ready` is false and
`message` says what to do.

The token from `fleetlayer phone --token` signs in as the person it names (you, the fleet's first admin) and is shown
only once. Keep it to yourself and paste it only
into the app.

## How your phone reaches your computer

Your phone needs an `https` address for your computer that works from anywhere. `fleetlayer up` picks one:

- **With [Tailscale](https://tailscale.com) running**, it serves your fleet on your computer's tailnet name, such as
  `https://studio.tail1234.ts.net`. Your phone needs the Tailscale app, signed in to the same account: `fleetlayer up`
  says so when no phone is on your tailnet yet.
- **Where Tailscale isn't installed**, it gets your computer an address from Fleetlayer's relay, such as
  `https://k7m2qx4fpa.fleetlayer.link`. The relay passes each connection on without opening it: your computer holds
  the certificate, and the relay only sees which address a connection is for. The QR code also tells your phone
  which key is your computer's, so the relay can't pretend to be it ([how the relay works](../relay.md)), once the
  apps read it. With Tailscale you depend on nobody else.
  `fleetlayer up --no-relay` leaves it out, and removing the relay's block from `control.yaml` later stops it for
  good: `up` remembers either choice.

With Tailscale installed but stopped or signed out, `fleetlayer up` asks you to start it rather than using the relay,
so a fleet you meant for your tailnet never ends up on the internet.

Already serving your fleet at an address of your own ([HTTPS from the control plane](../tls.md))? `fleetlayer up`
leaves your settings alone.

## When something's wrong

- **"isn't ready yet: its certificate is still on its way"**: the relay's address needs a certificate, which takes a
  minute or two the first time. Run `fleetlayer phone` again in a minute.
- **"The relay couldn't give this computer an address"**: your computer couldn't reach fleetlayer.link. Check its
  internet connection and run `fleetlayer up` again. If it says the relay has given out all its new names for this
  week, it names the day one frees up: try again then, or connect this computer with Tailscale.
- **The app can't connect over Tailscale**: open the Tailscale app on your phone and check it's connected, to the same
  account as your computer.

## Remove a phone

On the computer that runs your fleet, list your devices with `fleetlayer admin device list <your name>` (your name in
the fleet is your user name on the computer where you first ran `fleetlayer up`), then sign one out at once with
`fleetlayer admin device remove <its ID>`.

## More than you

Each person in your fleet connects their own phone and sees only what's theirs to see. To add someone, see
[Your family on your fleet](family.md) or [A household and a company on one fleet](household-and-company.md).
