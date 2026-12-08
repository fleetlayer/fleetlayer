# Answer your agents from your phone

The Fleetlayer app shows every agent on every computer in your fleet: what each is doing, the questions and approvals
waiting on you, and their conversations, where you can type a reply. It's free on the
[App Store](https://apps.apple.com/app/fleetlayer/id6841242922). An Android app is built but not released yet.

## Connect your phone

On the computer where you ran `fleetlayer up`:

1. Run `fleetlayer up`, or `fleetlayer phone` if it's already running. Both end with a QR code.
2. Scan it with your phone's camera. Without the app, the link opens a page with the App Store button.
3. Today's App Store app takes the address and a token by hand, and the page says how: in the app, enter the address
   the page shows, turn on Device token on the same screen, and paste what `fleetlayer phone --token` prints on your
   computer.

The next update of the app signs in straight from the QR code, with no token to copy. A code works once, for 10
minutes, and pairs one phone; run `fleetlayer phone` again for another.

The token from `fleetlayer phone --token` signs in as you and is shown only once. Keep it to yourself and paste it only
into the app.

## How your phone reaches your computer

Your phone needs an `https` address for your computer that works from anywhere. `fleetlayer up` picks one:

- **With [Tailscale](https://tailscale.com) running**, it serves your fleet on your computer's tailnet name, such as
  `https://studio.tail1234.ts.net`. Your phone needs the Tailscale app, signed in to the same account: `fleetlayer up`
  says so when no phone is on your tailnet yet.
- **Without Tailscale**, it gets your computer an address from Fleetlayer's relay, such as
  `https://k7m2qx9fpa.fleetlayer.link`. The relay passes each connection on without reading it: your computer holds
  the certificate, and the relay only sees which address a connection is for ([how the relay works](../relay.md)).
  `fleetlayer up --no-relay` leaves it out.

Already serving your fleet at an address of your own ([HTTPS from the control plane](../tls.md))? `fleetlayer up`
leaves your settings alone.

## When something's wrong

- **"isn't ready yet: its certificate is still on its way"**: the relay's address needs a certificate, which takes a
  minute or two the first time. Run `fleetlayer phone` again in a minute.
- **"The relay couldn't give this computer an address"**: your computer couldn't reach fleetlayer.link. Check its
  internet connection and run `fleetlayer up` again.
- **The app can't connect over Tailscale**: open the Tailscale app on your phone and check it's connected, to the same
  account as your computer.

## Remove a phone

On the same computer, `fleetlayer-control device list <you>` lists your devices with their IDs, and
`fleetlayer-control device remove <id>` signs one out at once. `<you>` is your name in the fleet, your user name on the
computer where you first ran `fleetlayer up`.

## More than you

Each person in your fleet connects their own phone and sees only what's theirs to see. To add someone, see
[Your family on your fleet](family.md) or [A household and a company on one fleet](household-and-company.md).
