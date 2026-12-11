- **A phone can sign the messages it seals with a key that doesn't ask for Face ID each time** (sc-10486, the server
  half of the phones' stage). A phone's approver key asks for Face ID or a fingerprint at every signature, which would
  mean one prompt per chat message. Now a phone can keep a messages key: a hardware key of its own that signs only
  sealed messages, vouched for once by its approver key and posted to the sign-in service (`POST
  /workload/messages_keys`, told on the person's security channel as `messages_key_set`). A node checks a message
  marked `signedWith: messages` against that vouch itself, with the approver key the sign-in service pins, so the
  sign-in service can't make a key up. The key goes when its approver key does, and nothing that takes an approver
  key (secret puts, approvals, browser views, your own instruction file) ever takes it. Nodes agree it as the link
  capability `say-messages-key`; the Fleetlayer app seals with it in a coming release.
