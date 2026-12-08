- **Phone enrolment, hardened after its audit.** A phone that enrols with its login key now has its own transcript in
  fleetlayer-plane's vectors, which the app replays message for message. Signing happens inside the attempt's latch:
  if the other side cancels while the phone asks for Face ID, nothing signed is given out, and a signer that fails
  ends the attempt. Messages that name a field twice are refused, as fleetlayer-plane refuses them. Secret buffers
  (the SAS keys, HKDF and HMAC working copies, the iOS key copy) are wiped once used.
