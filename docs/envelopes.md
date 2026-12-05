# Sealed envelopes

A sealed envelope carries something a control plane passes along and stores but mustn't read: a summary, a session's
name, a webhook body. Its sender signs it and seals it to each reader's own key, so only those readers can open it,
and each of them can tell who sent it and that nobody changed it on the way. A plane run for you by someone else sees
who sent an envelope and how many readers it has, never what's inside.

This page describes the format and the keys. The first payload to use it is session summaries, with
[`sealed_summaries`](plugins/summaries.md#sealed-summaries) in control.yaml (off until you turn it on).

## What the plane sees, and what's inside

- **Outside:** the kind of payload, the sender's signing key ID, the readers' key IDs, the reader set's hash (its
  *epoch*) and the sealed file. Enough to route it and to drop copies sealed to an old set of readers.
- **Inside:** the same fields, where it belongs (a session, a hook endpoint), a sequence number, the time and the
  payload, signed by the sender. The list of readers is inside the signature, so a reader can't pass it on to someone
  else as if the sender had sent it there, and a reader compares the outside with the inside, so the plane can't
  relabel it.
- **The sealed file** is an [age](https://age-encryption.org) file with one post-quantum recipient per reader
  (`mlkem768x25519`, ML-KEM-768 combined with X25519). Nothing new is sealed with X25519 alone. One envelope goes to
  at most 64 readers and carries at most 4 MiB.

## Whose keys

Signing keys can't decrypt anything, and a phone's Secure Enclave can't hold a post-quantum key, so every reader has a
separate **sealing key**:

- **A node** has one already (`node-pq.key`, beside its other keys), the one secrets are [sealed to](credentials.md).
- **The command line**, as one of a plane's admin devices, makes one beside its admin key when you run
  `fleetlayer plane root init` or `recover`, sealed in the same file with the same passphrase.
- **The phone and Mac apps** will make one on first use and keep it in the Keychain on that device only (not built
  yet; until then the apps show a sealed payload as sealed). It's a software key: whatever can read the app's Keychain
  items can open envelopes sealed to it.

Each admin device's sealing key is tied to it by a **binding**: the plane root's ID, the sealing key and the time,
signed by the device's admin key. The plane stores bindings and serves them, but it can't make one, and a sender seals
only to a key whose binding is signed by an admin listed in the [plane root](plane-root.md). A node's sealing key is
trusted when the sender has anchored it at the sign-in service, where a person confirmed the node's keys; never just
because the control plane lists the node. Until people other than admins have device
chains of their own, envelopes go only to admin devices and nodes.

A sealing key belongs to one device: the plane refuses a binding for a key another device has bound already.

`init` and `recover` publish the command line's binding. If that fails (the plane was unreachable), publish it again:

```sh
fleetlayer plane root seal-key --url https://fleet.example.com
```

It asks for the device's passphrase, checks this device is still one of the root's admins and sends the binding. A
key file made before sealing keys existed gets one the first time you run it.

## When readers change

The epoch changes whenever the set of readers does: a device removed from the root, a node gone, a sealing key
replaced. New envelopes go only to the new set. Stored payloads are to be sealed again by whoever wrote them (the node
that owns the session), since only it has the plaintext, with the plane then dropping copies sealed to the old set;
that comes with the first payloads.

Two checks are the reader's and the sender's, not the plane's, since the plane is what they guard against:

- **Replaced sealing keys.** The plane keeps only a device's newest binding, but a plane can't be trusted to: a sender
  remembers the newest binding it has seen for each device and refuses an older one.
- **Old envelopes served again.** Each envelope carries the sender's sequence number for its subject. A reader that
  shows the latest of something (a summary, a name) keeps the highest number it has opened and refuses a lower one.

There's no forward secrecy: a reader that has left can still open what was sealed to it while it was a reader, if it
kept a copy. Replacing a sealing key protects what comes after.

## The API

- `GET /v1/seal-keys`: `{bindings: [...]}`, the current binding of each admin device still in the root. Each is
  `{root, signer: {kid, alg, key}, recipient, at, sig}`; check it against the root yourself.
- `POST /v1/seal-keys`: one binding. Taken when it names this plane's root, its signer is one of the root's admins,
  the signature checks out and it isn't dated in the future (400 or 403 otherwise), and it's newer than the one stored
  for that signer and its sealing key isn't bound to another device (409 otherwise). It needs no token:
  only the signer's key can make one.

## The format

What's signed is a few lines of `name length:value` under `fleetlayer envelope v1` (a binding: `fleetlayer seal key
v1`), the same format as the plane root, so the command line, the nodes and the apps build identical bytes. A test
vector shared by the Rust library (`fleetlayer_plane::envelope`) and the apps' core (`Envelope.swift`) checks them.
