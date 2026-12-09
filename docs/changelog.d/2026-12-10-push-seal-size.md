- **What changed.** A full-length push notification is no longer sometimes refused by the push relay. age adds a
  stanza of random length to each sealed message, so a notification at the old 900-byte limit sealed to up to about
  3,670 characters, past the relay's 3,600, in a few pushes out of many. Notifications are now cut at 840 bytes, which
  fits even the longest seal, and the test checks that longest case rather than one random sample (sc-10945).
