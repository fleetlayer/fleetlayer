- **The Fleetlayer app seals what you send a session** (sc-10486). Each message is signed with the phone's messages key
  and sealed to the session's machine, so the fleet's server carries it unread. The first time, one Face ID or
  fingerprint lets the approver key vouch for the messages key. After that there's no prompt. A machine that doesn't
  take sealed messages yet gets them in the clear, and the composer says so while you write. Once the phone has sealed
  to a machine, it never sends that machine a message in the clear again, even after you sign out of the fleet and
  back in (sc-12424).
