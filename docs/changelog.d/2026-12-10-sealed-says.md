- **People's messages can be sealed to the session's machine** (security, sc-10486, stage 1 of 3). A say can now come
  sealed to the session's node (`sealed` on `POST /v1/sessions/say`), signed by the person's phone: the control plane
  checks who's saying it, where, how big and how often, audits only its size, and passes it on unread. The node opens
  it, checks it's for this session and this message, recent, taken once and signed by a device the sign-in service
  pins for that person, and writes the line naming the speaker itself, never on the plane's word about who owns the
  machine. `says: {sealed: true}` in node.yaml refuses messages in the clear. The apps seal in later stages; leave it
  off until then. [People's messages](envelopes.md#peoples-messages).
