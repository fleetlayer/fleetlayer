- **The phone app pins the control plane's key from the QR code.** The code `fleetlayer up` prints can carry the
  SHA-256 of the control plane's TLS key (`pin=`). The app sends the pairing code, and every later request with that
  fleet's device token, only to a server presenting that key, checked by the platform while the connection is set up
  (OkHttp's certificate pinner on Android, a server-trust handler on iOS), and follows no redirects there, so whoever
  runs a relay in between can't sit in the middle with a certificate of their own. A different key refuses pairing
  with what to do; a code from a new key for a fleet that's pinned warns first, with Cancel as the button. Signing in
  again keeps the pin (sc-11359).
