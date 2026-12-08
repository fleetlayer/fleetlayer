- **A phone can pair with a one-time code** (sc-11018). `fleetlayer-control device pair` prints a code that works once,
  for 10 minutes. The phone app trades it at `POST /v1/devices/pair` for a device token, so a fleet's owner reaches it
  from their phone without a sign-in service, an invite or a passkey. On a fleet nobody has joined yet, it makes the
  owner its first admin. `fleetlayer up` will show the code as a QR code.
