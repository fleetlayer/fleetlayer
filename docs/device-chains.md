# Device chains

A device chain says which devices and machines belong to one person on a plane. Each change to it is a link signed on
a device the person already holds. The plane stores the chain and serves it, but it can't add a device to it, so this
holds even on a plane someone else runs for you. Chains are rooted in the [plane root](plane-root.md): an admin of the
root vouches for a chain's first link, and from then on the person's own devices sign the rest.

**What's built so far:** the format and its checks (`fleetlayer_plane::chain`), with the same checks in the phone app
(`DeviceChain`), which passes the same vectors; a control plane that stores chains and signs devices in with their
chain keys, turned on with `device_chains: true` in control.yaml ([below](#on-the-control-plane)); and `fleetlayer
plane chain` for a root admin's own chain ([from the command line](#from-the-command-line)). The short-code check that
adding a device will use (Matrix's `m.sas.v1`) is in `fleetlayer_plane::sas` and the phone app's `Sas`, both checked
against `sas-vectors.json`, but nothing uses it yet. Next come the apps' side,
adding a device with a typed code, and using chains to decide whose keys messages are sealed to. This page will say when each one ships.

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
  device isn't marked. The [key transparency log](access-control.md#the-key-transparency-log), which records every
  link in order (in the transaction that takes it) and so every chain's first link, is what catches both. Until
  clients check links against its witnessed checkpoints, a verifier that hasn't pinned a person's chain trusts that the plane serves the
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

## On the control plane

With `device_chains: true` in control.yaml, the control plane stores every chain and serves it. It's off by default
while the command line's and the apps' side are built.

- **`POST /v1/chains`** takes one signed link, `{"link": {…}, "newPerson": {"handle", "name"}}`. It needs no token:
  the signatures decide. The plane takes a link only when it follows the chain it holds and passes every rule above,
  so the most it can do is refuse a link or withhold a chain. It answers with where the chain now stands.
  - It keeps one chain per person and one for the plane.
  - An admin's link must name the root's latest version. The format accepts older ones, because a verifier can't
    know which version was latest when the link was signed. The plane can.
  - A first link for someone the plane doesn't know yet carries `newPerson`. If a root admin is putting their own
    key on their own chain, that person becomes an admin, otherwise a member. A person removed from the plane
    can't come back under their old ID.
- **`GET /v1/chains?person=<ID>`**, **`?owner=plane`** or **`/v1/chains/<id>`**, with any token, answer
  `{chain, owner, links}`. Check them yourself, as [above](#checking-a-chain).
- **Signing in with a chain key** works like [browser keys](browser-keys.md).
  1. `POST /v1/chains/challenge` `{chain, kid}` gives a single-use challenge for that key, good for a minute. The
     plane stores nothing when it makes one (the challenge carries its own expiry and a MAC), so nobody can push
     out someone else's challenges by asking for many.
  2. The device signs `fleetlayer device login v1` lines naming the plane, the root, the chain, the key, the
     challenge and its label.
  3. `POST /v1/chains/verify` `{chain, kid, challenge, label, sig}` answers with a device token for the chain's person.

  A phone or Mac can sign in with its login key, and a command line with its signing key. Browsers' and nodes' keys
  never sign in. The token works only while its key is on the chain, checked every time it's used, so revoking or
  rotating the key ends the token at once. The same link that removes the key also removes the devices it signed in
  and the approver keys they enrolled.

A root admin can start a chain for any member who has none, and so sign in as them: admins are trusted
([Plane root](plane-root.md)), and the person sees that chain's first device as soon as they look. A new root version
must be dated after every chain link an admin signed, so no stored chain stops checking.

## From the command line

A device that made the plane's root (`fleetlayer plane root init`) holds a root admin key, sealed with its passphrase.
`fleetlayer plane chain` uses that key:

- `fleetlayer plane chain start --url <plane> --handle <you>` starts your own chain, with this device as its first
  device (a command line). If the plane already has you, give `--person <your ID>` instead of `--handle`.
- `fleetlayer plane chain show --url <plane>` shows your chain, `--person <ID>` someone else's and `--plane` the
  plane's own. Each lists its devices and nodes and marks the ones an admin added.
- `fleetlayer plane chain revoke --url <plane> <key ID>` removes a device from your chain. Its sign-ins end at once,
  and the command checks the chain shows it gone. Revoking this device's own key needs `--self`.
- `fleetlayer plane chain invite-node` and `add-node` put a node on your chain ([below](#a-node-joins-your-chain)).
- `fleetlayer plane chain add-device` and, on the new device, `join` put another device on your chain
  ([below](#add-a-device)).
- `fleetlayer plane chain approve --url <plane> <request ID>` and `deny` decide a request with this device
  ([below](#approve-from-a-device-on-your-chain)).

Reading a chain needs a token, so the command signs in with this device's chain key each time and keeps the token
only while it runs. Every chain it reads is checked from its first link against the root pinned on this device, then
pinned itself in `device-chains.json` beside the root's pins. A plane that serves a chain rolled back, or someone
else's chain, is refused: your own chain and person are the ones this device recorded at `start`, never what the plane
says. The commands ask for the device's passphrase. `FLEETLAYER_DEVICE_PASSPHRASE` is for scripts and tests only, as
for `fleetlayer plane root`: every program the shell starts can read it.

## A node joins your chain

A node goes on a person's chain by invite, so the plane, which may be someone else's, can't slip another machine's keys
onto it. Everything the person's device and the node rely on travels outside the plane:

1. **The invite.** Make a join token for the node as usual (`fleetlayer admin node add --join-token`), then turn
   it into an invite to your own chain: `fleetlayer plane chain invite-node --url <plane> < token.txt` (or `--token-file`). It prints
   `flj_<secret>.<chain>.<root>.<expiry>.<key>` once: the join token, your chain and root, an expiry a day away, and a
   fresh 32-byte key only this device and the node will know. This device keeps the key in `device-chains.json` under
   the invite's ID. No passphrase is needed for this step.
2. **The node.** Put the invite in the node's token file in place of the join token. Before it joins, the node keeps
   everything after the join token in `chain-invite.json` beside its token (mode 0600) and sends the plane only the
   join token. While it holds the invite, it sends the plane its card (name, sign key, both age keys) with the
   invite's ID and an HMAC-SHA256 tag over the card under the invite's key (`link/chain_card`), every five minutes
   until the invite is used or expires, and its log names its sign key once. The plane keeps a card only when its keys
   are that node's own (the age keys it joined with, and the sign key its hello proved), under an ID no other node has
   sent, and one card per node.
3. **Your device.** `fleetlayer plane chain add-node --url <plane> [--invite <ID>]` waits up to two minutes for the
   card (`GET /v1/chains/cards/<ID>`, no token), checks the tag with the invite's key, and refuses a card it doesn't
   check: a plane that changed one key in it can't tag it again. It shows the node's name and sign key and asks before
   it signs (`--yes` skips the question, for scripts). Compare them with the node's log: the invite is a bearer
   credential, so anyone who read it before the node did could have joined with it and sent their own card. On a yes
   it signs the node link with this device's key and sends it with no proof to `POST /v1/chains/pending`
   `{invite, link}`.
4. **The proof.** The plane asks the node that sent that card under that invite to prove the link
   (`link/chain_node_proof`, only to a node that agreed `chain-invite`, only for a link at the chain's head, and at most
   five times per card, since each makes the node replay the chain). The node checks the link against its invite, never against what the plane says:
   the invite hasn't expired; the root versions, replayed from the invite's root (a node proves once, so it keeps no
   count of versions: a plane withholding one is the root's own rollback risk, bounded by the invite's day); the link names the invite's chain and
   root, follows that chain's head as the node replays it, adds exactly the node's own card, and is dated within five
   minutes of its clock; the chain is a person's; and the link, with its proof, passes every rule above, so a link
   signed by a revoked device gets nothing. Only then does it sign, with its node sign key and only over the device
   chain's own bytes. It drops the invite before the proof leaves, so it proves once: if the answer is lost, or another
   link reaches the chain's head first, make a new invite. A refusal goes in the node's audit journal and, under a plane its node.yaml marks untrusted, in its health
   for a day.
5. The plane takes the proved link as `POST /v1/chains` would, and `add-node` checks the chain now shows the node.

The node joins only the chain its invite names, and the device signs only a card the invited node tagged. What the
plane can still do is refuse or delay: withhold the card, or never ask for the proof. A node added this way isn't
marked, since the person's own device signed its link.

## Add a device

A device already on your chain (E) adds a new one (N) with a code you type on N. The plane relays their messages and
decides nothing: N's key goes on your chain only in a link E signs, after you've compared numbers between the two
screens, and N proves that link with its own key. The protocol is Matrix's SAS verification, `m.sas.v1`
(`fleetlayer_plane::enrol`), with the decimal numbers only.

1. **On E:** `fleetlayer plane chain add-device --url <plane>`. It prints the `join` command to run on N, with your
   root's ID, and a code like `ABCDE-FGHIJ` (ten base32 characters) to type when N asks. The code works once, for ten
   minutes.
2. **On N:** `fleetlayer plane chain join --url <plane> --root <fr_…> [--label <name>]`. N trusts only the root you
   give it. It checks its label and asks for a passphrase for its new key first, then for the code (`--code` gives it
   instead, but then it's in your shell's history), then whose chain it's joining (the plane names the person).
3. **E asks** "Add <label> (<kind>) to your chain?", from the start message N sent. E's answer commits to its key over
   that start, so a plane that changed the label, the kind or a key on the way is caught before any number shows.
4. **N shows three numbers; you type them on E.** E compares them with its own and never shows its own. If they
   match, E says "Numbers match. Type this on the new device:" and shows a six-digit confirmation, which you type on
   N. If they don't, E stops: someone may be in between, and N gets no confirmation. Each side gives one try.
5. **The keys.** N sends a MAC over its key only after the confirmation; E checks it and sends a MAC over its own; N
   checks that. E builds the link adding exactly N's device, N checks it (its own device, on the plane and root it
   pinned, on that person's chain, signed by the key E's MAC covered) and signs its proof, and E sends the link to
   `POST /v1/chains`. N signs in with its own key and checks the chain from its first link, finding the very link it
   proved. What the relay says doesn't decide that: N keeps its key unless the chain it reads lacks the link, and
   when it can't reach the plane it keeps the key and says so.

The confirmation is why a plane can't stand in for E: one that ran the SAS with N itself, as a device on someone
else's chain, has no screen to show you a confirmation on. Only E shows one, and only after the numbers match.

At the plane (`device_chains: true`):

- `POST /v1/chains/enrolments`, with E's device token, gives `{id, code, expires}`. A person has at most three codes
  open. After two mismatches in a quarter of an hour, add-device waits five minutes. The plane keeps a code only as an
  HMAC under a key it makes when it starts, so a restart voids the codes waiting.
- `POST /v1/chains/enrolments/join` `{code}` gives N `{id, token, person, handle}`, for the first device to send the
  code. A second device sending it ends the enrolment for everyone: "someone else used this code: start again".
- `POST` and `GET /v1/chains/enrolments/<id>/messages?after=<n>` carry the messages: twelve at most, 8 KiB each, from
  the two sides only. A `GET` waits up to 30 seconds for the other side, and says how the enrolment ended once it has.
  `DELETE /v1/chains/enrolments/<id>` ends it, and either command does so whenever it stops. A cancel's reason is at
  most 300 characters, and the commands show their own words for the reasons they know.
- An enrolment ends ten minutes after its code was made. Reading one that has lapsed ends it there, and a sweep every
  minute ends the rest (`/healthz` reports any it missed). When an enrolment ends, its messages are deleted.
- Each address gets 120 calls and ten tries at a code a minute, and each block (a /24, or an IPv6 /48) 600 calls and
  30 tries. There's no limit across all addresses, so nobody can use one up to block real joins: a code is 50 random
  bits, so guessing one live for ten minutes is hopeless at any rate.

## Approve from a device on your chain

A device on your chain decides your requests by signing them with its key. Today that's the command line (its
passphrase, typed each time); the Fleetlayer apps on a phone or Mac (Face ID, Touch ID or the passcode at each use)
follow, and until they ship they can't approve on a plane whose approvals come only from chains. The plane
counts the decision when the device is on your chain at that moment, you decide that request (it goes to you, or to the
fleet's admins and you're one, or it's from a tool you own), you're still a member, and the signature covers the
request as the plane stored it. Revoke the device and its decisions stop at once: one it signed but the plane hadn't
recorded yet doesn't count, and what it approved ends with the revoke. A browser never decides.

A request that takes more than a click (an 'ask each time' secret, a support window) takes a decision from any of
these devices. On a phone or Mac that shows you were there: the key asks for your face, your fingerprint or the
passcode. On the command line it shows only that whoever approved holds the device's key and typed its passphrase.
The audit entry and the request's record name the kind of device that decided ("chain cli device"), so you can tell
which it was.

From the command line:

```sh
fleetlayer plane chain approve --url https://fleet.example.com ap_8f2k1
```

It shows the request as the plane stored it (who asked, what, on what, for how long, and the detail, marked with who
wrote it) and asks you to type `yes`. It signs exactly those fields, so a plane that showed one thing and kept another
gets a signature that doesn't check. Every line of the detail is signed, so every line is shown; a detail longer than
200 lines is decided on another device. Approving always asks for the passphrase at the terminal, ignoring
`FLEETLAYER_DEVICE_PASSPHRASE`, so an agent running as you can't approve with it. A test or a scripted walk-through that
has to approve drives the command through a pseudo-terminal, as a person would type. `deny` refuses the same way, and
may use the variable, since refusing only narrows what an agent may do.

The signed bytes are one line per field, each its name, the value's length in bytes, a colon and the value
(`fleetlayer_plane::approval`; vectors in `crates/fleetlayer-plane/tests/fixtures/approval-vectors.json`):

```
fleetlayer chain approval decision v1
plane <len>:<the plane's ID, as this device pinned it>
root <len>:<the root's ID>
chain <len>:<this device's chain>
key <len>:<this device's key ID>
tenant <len>:<the tenant's ID>
id <len>:<the request's ID>
decision <len>:approve or refuse
from <len>:<who asked>
verb <len>:<verb>
to <len>:<target>
detail-sha256 <len>:<SHA-256 of the detail, lower-case hex, or - when there's none>
hold-ms <len>:<holdMs>
created-at <len>:<createdAt>
```

The device sends it on `POST /v1/approvals/<id>` `{approve}` with `Fleetlayer-Chain-Key` (its key ID) and
`Fleetlayer-Chain-Signature` (base64url: ES256 in ASN.1 DER, at most 72 bytes, or EdDSA's 64). The decision holds for
what the request asked. The plane keeps the signature with the request, and the audit entry names the chain, the
device, the link that added it, and the chain's head when it decided.

### Planes whose approvals come only from chains

With `chain_approvals: true` in control.yaml (it needs `device_chains: true`; hosted planes have both), a decision
signed on a chain device is the only way to approve anything:

- The admin token, approve and delegate tokens, a device's sign-in token, the dashboard's button, approver keys and
  `fleetlayer-control approvals approve` only refuse. Refusing stays open to all of them. `fleetlayer-control role
  activate` refuses too: a role's window opens only once its request is approved on a chain device.
- What tokens and approver keys approved before the setting went on ends when it goes on, and the approver keys are
  removed.
- Each request is decided on its own person's chain: a request that goes to Lee, or comes from a tool Lee owns, is
  decided on a device on Lee's chain, never with another member's device. A root admin can add a device to Lee's chain
  (it's marked as added by an admin, and Lee's own devices show it), and that device decides as Lee: admins are trusted
  ([Plane root](plane-root.md)).
- The access policy changes only by versions a root admin signs ([signed policy](access-control.md)): unsigned
  changes (`acl apply`, policy files) are refused, so nobody running the plane can drop an `ask:` rule to make an
  approval unnecessary. Until a root admin signs the first version, the built-in default decides. It's part of the
  release, so nobody running the plane can change it, and it allows ordinary actions (messaging, starting sessions,
  syncing): only each first use of a shared tool,
  each run of a shared command, and the tools that always ask (sensitive tools, 'ask each time' secrets, support
  windows) wait for an approval. Sign your own policy to ask about more. Once a version is signed, the plane never
  falls back: if the key log records a version the plane's database no longer holds, it refuses to decide.
- The plane takes no sign-in service: its tokens stop working, and `fleetlayer-control signin token add` refuses.
- Approve and delegate tokens handed to an agent or a script stop approving. To let an agent go ahead without asking,
  change the policy: allow it (`allow: - { who: "deploy@*", can: call, to: "tool:deploy@*" }`), or remove the `ask:`
  rule for that role. The refusal says so.
- Until someone who decides a request has a device on their chain, it waits. The agent is told nobody who decides it
  has a device yet.
- Recovery needs no approval: the [recovery kit](plane-root.md) replaces the root's admins, a new admin adds a new
  device to your chain, and that device approves. Revoke the lost devices then: until they're revoked, they still
  decide.
- Once on, the setting is kept in the plane's database. Take it out of control.yaml and the plane won't start; it can't
  be turned off.

On a plane someone else runs for you, this binds their staff and their tools: no tool of theirs can approve a request
or change your policy. It doesn't stop a provider who runs other code or edits the plane's database directly from
acting as if a request were approved, or from deciding with a policy you didn't sign: everything enforced only on the
plane holds against their tools, not against that. What would hold against it is nodes checking the signed policy and
each decision themselves, and that's still to come. What it gives you is a way to find out: every approval carries a signature from one of your devices, checked
against your chain at the head the audit entry records, so your devices can find any approval they didn't sign. The
plane checks these signatures; the nodes that act on an approval don't check them yet. Nodes do check the tenant's
signed policy against the root they pinned, keep its newest version and refuse older, forked or unsigned replacements,
but they enforce only its rules for single sessions themselves: every other decision, `ask:` rules included, is still
the plane's.

Until the Fleetlayer apps can sign these decisions, approving on such a plane is done from the command line.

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
