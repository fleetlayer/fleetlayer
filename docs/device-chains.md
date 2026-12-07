# Device chains

A device chain says which devices and machines belong to one person on a plane. Each change to it is a link signed on
a device the person already holds. The plane stores the chain and serves it, but it can't add a device to it, so this
holds even on a plane someone else runs for you. Chains are rooted in the [plane root](plane-root.md): an admin of the
root vouches for a chain's first link, and from then on the person's own devices sign the rest.

**What's built so far:** the format and its checks (`fleetlayer_plane::chain`), and the same checks in the phone app
(`DeviceChain`), which passes the same vectors.
The control plane doesn't store chains yet. Signing in with a chain key, adding a device with a typed code, and using
chains to decide whose keys messages are sealed to come next. This page will say when each one ships.

## What a chain holds

- **Devices,** each with a signing key, a kind and a label:
  - `phone` and `mac`: the Fleetlayer apps. Their key is P-256 (ES256), made in the Secure Enclave or StrongBox. Each
    may also name a second P-256 key that only signs in, so signing in doesn't need Face ID.
  - `cli`: the `fleetlayer` command line. Its key is Ed25519, in a file encrypted with a passphrase, as for the plane
    root.
  - `browser`: a WebCrypto P-256 key. It can read and view, but it never signs links or approvals.
- **Nodes:** a machine's node sign key (Ed25519) and its two sealing keys (age's X25519 and post-quantum recipients).
  A machine Fleetlayer rents for you is marked `rented`. Nodes never sign links: agents run beside their keys.
- **An ID**, such as `fc_kxcq…`: a hash of the chain's first link.

There's one chain per person, and one more for the plane itself. The plane's chain holds the machines a team or the
whole organisation owns, and only the plane root's admins sign it.

## Who signs a link

- **The first link** of a person's chain is signed by an admin of the plane root. It adds a phone, Mac or command
  line. The admin vouches that the chain is that person's. An admin starting their own chain adds their own root key.
- **Later links** are signed by one of the person's own phone, Mac or command-line devices that's still on the chain,
  or by a root admin. A root admin can restart a chain whose devices are all lost.
- **Devices and nodes an admin added after the first link are marked,** and so is every device or node such a device
  adds, so the mark can't be washed out by having the marked device add another and then remove itself. The apps show
  a warning on the person's own devices and a note to everyone else, and warn before sealing anything to a marked
  node. Each device and node also records which key added it. The first device isn't marked: an admin vouches for
  every chain's first device. Nothing on the plane's own chain is marked, since only admins sign it. For now a mark
  stays for good, even after the person confirms the device themselves.
- **No key joins without agreeing to.** A link that brings in a key (a device, a node, a rotated key, a login key)
  carries that key's own signature over the same bytes. Nobody can put someone else's key on their chain.
- **Revoking** a device removes it and its login key. A revoked key can't sign anything after that link, and never
  comes back to the chain, not even as a login key. A device rotates only its own key, and the old one is gone for
  good.
- **A link an admin signs names the root version** they were an admin in, and must be dated before the next version
  of the root, if there is one. Along a chain those versions never go down. So an admin removed from the root can't
  sign a link dated after their removal. They could still sign one dated before it: on a chain whose last link is
  older, or as the first link of a new chain, for any person or a second one for the plane. That new chain's first
  device isn't marked. The key transparency log, which records every link in order and so every chain's first link, is
  what catches both. Until it ships, a verifier that hasn't pinned a person's chain trusts that the plane serves the
  one chain it holds for them, and the risk is the same as for a forked root
  ([Plane root](plane-root.md#how-it-stays-safe)). The date rule is also only as good as the root versions a
  verifier is shown: a plane that withholds the version removing an admin can still have that admin's later links
  accepted by verifiers that never saw it. That's the root's own rollback risk, which its pin limits.

## Checking a chain

A verifier replays the chain from its first link against the plane root's versions. It checks every link's place
(chain, sequence number, the link before it by hash, owner, plane and root), signer, signature and proof. It also
keeps a pin: the chain's ID, the latest link it has seen and that link's hash. Like the root's pin, it catches a plane
that swaps the chain, rolls it back or forks it from before what the verifier saw.

A verifier asking for one person's chain checks that the chain it gets is that person's, so a plane can't answer with
someone else's. It also pins the [plane root](plane-root.md)'s ID: a chain is only as trustworthy as the root it's
checked against. One chain per person is something no single answer can show. The control plane keeps to it, and the
key transparency log, which records every chain, is what will let anyone check it.

Limits: 32 devices, 256 nodes and 4,096 links per chain, and 64 bytes for a label or a node's name. Labels may use
any language, but no control or format characters (Unicode's Cc and Cf), no line or paragraph separators, nothing
else that shows as a blank, and no spaces at either end. The refused characters are a fixed list of ranges
(`chain::HIDDEN`, frozen at Unicode 15.1), not each platform's idea of Cf, so the apps and the command line agree on
every label whatever Unicode version their own tables have.

## Why this format and not COSE

The research behind this work suggested COSE (RFC 9052) for signed statements. Fleetlayer signs everything else (the
plane root, envelopes, browser keys, signed rules, approval decisions) as lines of `name length:value`. The apps and
the command line build identical bytes from those lines, checked by shared test vectors. Chains and, later, signed
approvals use the same format: one encoding to review, and no CBOR library in the apps. The signatures are standard
ES256 and EdDSA either way.

## The format

What's signed is a header line, then one `name length:value` line per field, where `length` is the value's length in
bytes, and each line ends with `\n`:

```
fleetlayer device chain v1
plane 29:fp_abcdefghijklmnopqrstuvwxyz
root 29:fr_abcdefghijklmnopqrstuvwxyz
owner 12:person p_lee
chain 29:fc_abcdefghijklmnopqrstuvwxyz
seq 1:2
prev 64:<the link before's hash>
at 10:1765000000
op 6:revoke
kid 16:aaaabbbbccccdddd
by 23:device eeeeffffgggghhhh
```

- `owner` is `person <ID>` or `plane`. `chain` and `prev` are `-` in the first link.
- Node keys are written the one way age writes them (lower case), and checked to be.
- `op` is `add`, `revoke`, `node`, `drop-node` or `rotate`, followed by its own fields:
  - `add`: `device` (`<kid> <alg> <key>`), `kind`, `label` and `login` (`<kid> ES256 <key>`, or `-`).
  - `revoke` and `drop-node`: `kid`.
  - `node`: `name`, `sign` (`<kid> EdDSA <key>`), `x25519`, `pq` and `rented` (`0` or `1`).
  - `rotate`: `old`, then the same lines as `add`.
- `by` is `device <kid>` or `admin <kid> <root version>`.
- Keys are base64url without padding: a 65-byte uncompressed point for ES256, 32 bytes for EdDSA. A key's ID is the
  first 16 base32 characters of its SHA-256.
- A link's hash is SHA-256 of `fleetlayer-device-chain-hash/1`, a zero byte, then the signed bytes, in hex. The
  chain's ID is `fc_` and 26 base32 characters of SHA-256 of `fleetlayer-device-chain-id/1`, a zero byte, then the
  first link's signed bytes.

As JSON, a link is `{link: {plane, root, owner, chain, seq, prev, at, op: {kind, …}, by}, sig, proof, login_proof}`.
`sig` is the signer's signature, `proof` the new key's and `login_proof` a new login key's: ASN.1 DER for ES256, 64
bytes for EdDSA, base64url. `proof` is left out when a root admin adds its own key, and both proofs when the link
brings in no key. An unknown field is refused anywhere in it.

Signing in uses its own header, so a sign-in signature can't be taken for a link:

```
fleetlayer device login v1
plane <len>:<the plane's ID>
root <len>:<the plane root's ID>
chain <len>:<the chain's ID>
kid <len>:<the key's ID>
challenge <len>:<the challenge the plane gave: 32 bytes, base64url>
label <len>:<what the device calls itself>
```

The vectors the command line and the apps both check are in
`crates/fleetlayer-plane/tests/fixtures/device-chain-vectors.json`.
