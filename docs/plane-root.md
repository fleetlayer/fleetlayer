# Plane root and recovery kit

A plane's root says who administers it: a short list of device keys, and the recovery key that can replace them. You
make it on your own device, the Fleetlayer app or the `fleetlayer` command line, and every change to it is signed
there too. The control plane stores the versions and serves them, but it can't add an admin or change the recovery
key, so this holds even on a plane someone else runs for you.

The [plane identity](plane-identity.md) is the plane's own key, held by its signer, and proves which plane you're
talking to. The root is a different thing: it says which people's devices have the last word on that plane. Whoever
runs the machines a plane lives on can reach its signer, so the root doesn't depend on it.

## What a root holds

- **Admins:** up to 16 device keys. The phone app's key lives in its secure hardware (the Secure Enclave, the Android
  Keystore) and never leaves it (P-256). The Mac app has none yet.
  The command line's key is a file encrypted with a passphrase you choose (Ed25519).
- **The recovery key's hash.** The recovery key itself is given to you once, as a recovery kit, and kept nowhere on the
  plane.
- **Versions.** Version 1 lists your first device and is signed by it. Each later version names the one before it by
  hash and is signed by an admin of the version before. A version signed by the recovery key replaces every admin and
  must also replace the recovery key: a kit that has been used stops working.
- **An ID**, such as `fr_kxcq…`: a hash of version 1. A device pins it the first time it sees the root, and from then
  on takes only a chain that starts from it, with no fewer versions than it has seen.

No names: the root holds public keys and hashes only, and is served to anyone at
`https://<control plane>/.well-known/fleetlayer-plane-root`.

## Make the root

The plane needs its [identity](plane-identity.md) first: the root names the plane's ID. Then whoever operates the
control plane makes a setup code with its admin token (`admin_token_file` in control.yaml; after `fleetlayer up` it's
`~/.local/state/fleetlayer/control/admin-token`). The code works once and lasts 30 minutes:

```sh
fleetlayer plane root setup-code --url https://fleet.example.com \
  --admin-token-file ~/.local/state/fleetlayer/control/admin-token
```

You run `init` yourself, on your own device, in a terminal. Never ask an agent to run it: the device key and the
recovery kit are what an agent mustn't hold.

```sh
fleetlayer plane root init --url https://fleet.example.com --kit-out ~/recovery-kit.txt
```

It shows the plane's ID and asks you to check it's the one your plane's page or operator gave you (`--plane fp_…`
checks it for you). Then it asks for the setup code (typed, so it stays out of your shell's history and the process
list) and a passphrase of at least 10 characters to encrypt this device's key with, writes the recovery kit, and sends
version 1. If the plane refuses it, nothing is kept. If its answer is lost, the kit and the key are kept and `init`
says how to check whether the root was made.
For a script setting up a test fleet, `FLEETLAYER_SETUP_CODE` and `FLEETLAYER_DEVICE_PASSPHRASE` answer the two
questions.

**A plane that waits for its owner** (a [hosted cell](cells.md), whose card answers `{"state": "waiting"}`): `init`
sets it up first, as the phone app does ([Plane identity](plane-identity.md#a-plane-set-up-by-its-owners-app)). It asks
for the setup code from your account page, makes the recovery kit's seed, and sends only the public half of the plane
signer's recovery key, derived from that seed. Then it checks the card's ID and recovery key against what it sent, and
goes on as above with the same code and the same kit, so one kit recovers both. The seed is kept on this device
(`pending-kits/` in Fleetlayer's config folder, readable by you alone) until the root is made. So a run that stops
between the two steps (a lost answer, Ctrl-C) finishes with the same key when you run it again, which the plane
requires. If you give up between the two steps, delete that file yourself: it holds the kit's seed. "Someone else
may have set it up first" means just that: don't use that plane. If this plane was set up
from another device, make the root there: the kit is only on the device that set the plane up.

**Your account confirms the plane before the root is made.** The plane's page can't show the ID of a plane set up a
moment ago, and the card's check proves only that whatever answers at the address agrees with itself: an impostor there
takes any code and makes its own ID. So after the set-up, `init` asks the account service that gave the setup code
which plane the code belongs to, by the code's SHA-256 (the code stays on your device), and waits up to 3 minutes for
the plane's cell to report its ID there. Another ID stops it before anything is made or pinned: don't use that address.
No answer in time stops it too; run it again (the set-up is kept), or pass `--plane` with the ID the page shows by
then. The account service is Fleetlayer's hosted one (`https://api.fleetlayer.ai`) unless `--account-url` or
`FLEETLAYER_ACCOUNT_URL` names another. For a plane you set up this way, nothing in `init` needs a terminal: with
`FLEETLAYER_SETUP_CODE` and `FLEETLAYER_DEVICE_PASSPHRASE` set, it runs in a script. **A self-hosted plane that waits
for its owner** has no account service behind its setup code: `--self-hosted` skips the check, for a plane you run at an
address you typed yourself. Neither `--self-hosted` nor another account service is taken for an address under
`fleetlayer.cloud`, and `--self-hosted` isn't taken for a code from Fleetlayer's account page (they start `frs_h_`):
instructions that tell you to add them there aren't Fleetlayer's. Another account service prints a warning. A plane that was set up already still asks you to check its ID against its page, or takes
`--plane`.

**Note the root's ID** that `init` prints (`fr_…`). Your other devices and nodes should pin that ID, not whatever the
plane serves them the first time: `fleetlayer plane root show --url … --root fr_…` on each.

**The recovery kit** is a short text file: the plane, its address, the root's ID and a recovery code like
`FLR1-FIVCU-KRKFI-…`. Print it, or put it in your own password manager, then delete the file:

```sh
op document create ~/recovery-kit.txt --title "Fleetlayer recovery kit" --vault Private && shred -u ~/recovery-kit.txt
```

Don't put it anywhere an agent can read: not in a vault whose token agents hold, and not in your agents' secrets.
Nobody can recover the plane without the kit or one of its admin devices, not even whoever runs the plane.

**If `init` says the plane has a root already** and you didn't make it, someone made it before you: whoever runs the
plane, or someone who saw the setup code. Don't use that plane until you know which. (This catches an honest plane
whose code leaked. A dishonest operator could instead take your root and serve another one to others: pinning the
root's ID on every device, as above, is what catches that.)

`init` also makes this device a **sealing key**, kept in the same file, and publishes it to the plane, so
[envelopes](envelopes.md) can be sealed to this device. If publishing fails, `fleetlayer plane root seal-key --url …`
sends it again.

## Check it

```sh
fleetlayer plane root show --url https://fleet.example.com
```

It checks every version from version 1, checks the root names the plane whose card that address serves, compares the
chain with what this device pinned (`~/.config/fleetlayer/plane-roots.json`: the root's ID, the latest version seen
and its hash) and prints the admins, marking this device. It refuses a chain that starts from another root, one
shorter than this device has seen, or one where the version this device saw has been swapped for another (a fork),
since each means the control plane is showing you something other than what your devices signed. `--root fr_…` pins
the ID you noted instead of the one served.

Each pin also keeps the address it was made at. If that address later shows another plane's card, every command
refuses it: a control plane that's been taken over could put a new plane there, with a root of its own, and nothing
would check that root against your pin. The same plane shown at another address is checked against its pin as usual,
but doesn't move the pin's address. When the plane's operator really did replace the plane, or move it to a new
address, re-pin on purpose:

```sh
fleetlayer plane root show --url https://fleet.example.com --repin --root fr_…
```

`--root` is the new root's ID as you got it from whoever made the root, so the re-pin vouches for the root as well as
the plane. It asks you to type the plane's ID as its operator gave it (the screen doesn't show the one served), at the
terminal, so a pipe can't answer it. The old plane's pin is kept without the address, in case that plane turns up
somewhere else. `init --repin` does the same when you're making the new plane's root yourself.

The command line doesn't follow redirects, and takes only an `https://` address (plain `http://` only for this
machine) with a host, a port and a path: no user name, query or fragment.

### When a node joins

`fleetlayer up --join <link>` pins the plane's root on the way, before it writes node.yaml. It pins only on something
you bring, never on what the plane serves alone: a host that's been taken over could set up a fresh plane, with a root
of its own, at the same address, and a wrong pin is worse than none, since this machine then seals what it sends to
that root's devices.

- `--plane fk_…`, a hosted plane's ID as its owner gave it: if the address serves another plane, `up` stops. If it
  matches, the kit proof served with version 1 shows that version was made around the owner's own recovery kit, and
  the root is pinned without a question.
- `--root fr_…`, the root ID as its owner gave it, on any plane. A plane set up by hand (`fp_…`) needs this: its
  plane ID alone says nothing about its root.
- Neither: `up` asks you to type the root ID (or a hosted plane's ID) without showing the one served, as a re-pin
  does. Something else stops before anything is written; with no terminal to ask at, the node joins unpinned and `up`
  says how to pin it later.
- A plane this machine pinned already is checked against its pin, as `show` does, and if the address it was pinned
  at stops serving a root or answering, `up` stops.
- A plane with no root yet, or one that doesn't answer, is joined without a pin: run `show` with `--root` once its
  owner has made the root. So is a plain `ws://` link to another machine, where nothing can be checked.

A root that fails any of `show`'s checks stops `up`.

## Sign the access policy

Signing the whole policy, version by version, means the plane can't change it ([signed
policy](access-control.md#signed-policy)):

```sh
fleetlayer plane root sign-policy --url https://fleet.example.com --policy policy.yaml   # --tenant <id> on a control plane with several
```

It signs the file as the tenant's next version on top of the version this device signed last there. When another admin
signed since, or this device never has, it stops and names the plane's newest version: check it with whoever signed it
and run the command again with `--on <hash>`. From the first signed version on, `fleetlayer admin acl apply` is refused for
that tenant. For a plane that reads its policy from a file kept in git, add `--out policy.json` and commit that file
in place of the YAML. It prints the policy's rules for single sessions first: with [names
sealed](envelopes.md#rules-for-single-sessions), nodes check those against the signed policy, so pin the root on every
node (`fleetlayer plane root show --root fr_…`).

## Recover

Every admin device lost, or one of them stolen:

```sh
fleetlayer plane root recover --url https://fleet.example.com --kit ~/recovery-kit.txt --kit-out ~/new-kit.txt
```

Without `--kit` it asks you to type the code. This device becomes the plane's only admin, a new kit is written to
`--kit-out`, and the old kit stops working. A key this device had for the plane before is kept beside the new one,
renamed. Store the new kit as you did the first.

## In the Fleetlayer app

On the phone app (the iPhone app, and the Android app, which is built but not released yet), **Settings, then Recovery
kit**, for the fleet that's shown (the app says "control plane" and "fleet key" where these docs say plane and root):

- **A plane waiting for its owner** (a [hosted cell](cells.md), whose card answers `{"state": "waiting"}`): it takes
  the setup code from your account page and sets the plane up ([Plane identity](plane-identity.md#a-plane-set-up-by-its-owners-app)).
  The app makes the recovery kit's seed first and sends only the public half of the plane's recovery key, derived from
  it. It keeps the seed on this phone alone (the Keychain, or a file the Android Keystore seals; never in the share
  sheet's group) until the root is made, so an app closed between the two steps finishes with the same key: the plane
  refuses any other for good. It checks the card's ID and recovery key against what it sent, then goes on as below
  with the same code filled in (**Set up**). A plane someone else set up first is refused with "someone else may have set it up
  first": don't use it.
- **No root yet:** it shows the plane's ID from its card (checked to come from the card's keys) for you to compare
  with your plane's page, and takes the setup code. **Make the recovery kit** makes this phone's admin key in its secure hardware
  (the Secure Enclave, or the Android Keystore's StrongBox or TEE), which signs only with your face or fingerprint,
  signs version 1 with it and sends it. The recovery kit is shown once: **Save the kit…** opens the share sheet, to
  save it in your password manager or Files on this phone (AirDrop is left out), or print it from there:
  the app never keeps the recovery key, and asks before the kit is closed. It's held by the app, not the page, so
  leaving the page or turning the phone doesn't lose it. **Copy the code** puts the code on this phone's clipboard
  only (never Universal Clipboard to a Mac where agents run, so it won't paste on your Mac), marked sensitive on
  Android, and clears it after two minutes; the app says so when it's copied.
  Android also keeps the kit out of screenshots and the recent apps; an iPhone can't stop a screenshot, but covers
  the kit when the app leaves the screen, so the app switcher's picture doesn't show it.
- **A root:** its ID, version, how many admins it has and whether this phone is one, which comes from the key in its
  secure hardware, not from what it kept. A phone restored from a backup gets the settings but not the key, which
  never leaves the device it was made on: it shows "Key missing", and can't sign for the root. Each look checks the
  chain from version 1 against what this phone pinned (kept in the app's settings, so signing out of the fleet
  doesn't forget it) and refuses a swapped, rolled-back or forked chain, or a root the plane stopped serving. It also
  pins the plane ID the fleet's address showed first, and refuses a card with another ID there: a plane put in its
  place would otherwise come with a root no pin covers.
- **Read sealed summaries here** (on an admin phone): the phone makes its own sealing key, binds it with its admin key
  and your face or fingerprint, and sends the binding to the plane, so your machines seal each new summary
  ([envelopes](envelopes.md)) to this phone too. On the iPhone it needs iOS 26.
- **Recover:** type or paste the kit's code. This phone becomes the only admin, with a new key, and a new kit is shown.
  Any other phone that was an admin sees it's no longer one, and its key is removed.
- **Browsers** (on an admin phone): the browsers paired with the plane's view-only dashboard, each with whose it is and
  when it was last used, and Pair a browser ([Browser keys](browser-keys.md)). Scan the code the dashboard's pairing
  page shows, or paste it from its Copy code. The app checks the code names this plane and the dashboard address the
  plane publishes (`dashboard` in `/.well-known/fleetlayer`), and refuses any other: anyone can make a code that names
  any address. It shows the browser's name, its address and its key's fingerprint, to compare with the page, then asks
  who it signs in as (a new person, with a handle and a name, or one the plane has) and signs the pairing with this
  phone's admin key and your face or fingerprint. Tap a browser to unpair it. Seeing the list is signed too, so it asks
  for your face as well. A cancelled face check signs nothing and leaves the admin key as it was.

Once a signed version has left the phone, its kit is shown whatever the plane answers: a lost answer, a proxy's 503
or a refusal (a plane can refuse a version and still keep it) shows it marked as maybe not taken, with the reason.
The version and its new key are written down before it's sent, and the send isn't cancelled when the page goes.
Later looks settle it by what the plane serves: the new key becomes this phone's once the plane serves that version,
and is removed only once another version holds its number, never just because the version isn't served yet. The app doesn't yet pin a root
ID you give it (`--root`): do that from the command line.

## How it stays safe

- **The control plane can't sign.** It takes a version only when it extends the chain it has and is signed as the
  rules require; it can refuse a version or hold the chain back, but not make one.
- **An admin can't touch the recovery key,** so a stolen device can remove the other admins but never lock out the
  kit. Recover with it, and the stolen device is no longer an admin for every device that has seen the recovery.
  A device still pinned at an older version could be shown a fork the stolen key signed from there, by a control plane
  that's against you; run `show` on your devices after a recovery.
- **Version 1 needs the setup code,** made with the control plane's admin token, used once, and gone once a root
  exists. A plane made for someone else can instead have a standing code (`setup_code_hash_file` in control.yaml,
  shown once to whoever made it), which lasts until the expiry written after its hash, or with none written until the
  root exists, and is gone once the root exists. A [hosted cell](cells.md)'s provisioner gives each code 15 minutes. On an honest plane, a root someone else made first fails your `init`, and `init` never makes a root for a
  plane whose root your device has pinned, even if the plane now says it has none.
- **One kit for both recovery keys.** On a plane its owner's app set up, the plane's signer holds a recovery key
  derived from the root's kit (HKDF of the kit's seed, [Plane identity](plane-identity.md#a-plane-set-up-by-its-owners-app)).
  Version 1 there is taken only with a *kit proof* beside it: one statement naming the plane, version 1's hash and
  both recovery keys' public halves, signed by both keys. The control plane checks that the signer's key is the one on
  the plane's card and the root's is the one version 1 names, so nobody can make the root around a recovery key from
  another kit, and the plane never ends up with two recovery keys that recover different things. (The proof shows one
  holder has both keys, not how one was derived from the other: that would take the seed. The apps and the command
  line always derive both from one seed.) A plane whose signer was set up by hand, with its own recovery file, needs
  no proof.
- **Clients check the kit proof too,** so they needn't trust the control plane that it did. A signer that awaited its
  owner says so on the plane's card (`"recovery": "kit"`) and in the plane's ID, which is an `fk_` one hashed under
  its own domain: a card that drops the field, or a hand-set-up one that adds it, no longer matches its ID, so not
  even whoever holds the plane's keys can switch the check off. The control plane serves
  the proof version 1 came with beside the chain. `fleetlayer plane root show`, `init` and every other command that
  reads the root then take version 1 only with a proof that checks against the card's recovery hash, and refuse the
  root when it's missing or wrong: otherwise whoever hosts the plane could make the root around a recovery key of its
  own. The phone app does the same each time it reads the root, and after setting a plane up from its kit it refuses a
  card that isn't a kit card (an `fp_` card around the kit's own recovery key would let every other device skip the
  proof). A card without the field (an `fp_` plane) was set up by hand, with nothing to check. A node takes the root only from a
  pin its user made with `show`, which checked it. A card that later drops the field doesn't move a root a device has
  already pinned, since the pin holds version 1's chain. Signers set up before this change don't mark their card; nor do older
  clients read a card that carries the field (cards refuse fields they don't know), so update the command line and
  peers before reading a hosted plane.
- **What a device pins** (the root's ID, the latest version it has seen and that version's hash) catches a control
  plane that swaps the root, rolls it back or forks it from before what the device saw, and the address it was made at
  catches one that puts another plane in its place. Only a re-pin, typed at a terminal, moves that address. Showing different chains to
  different people at once, or to a device that has never seen the root, is what the [key transparency
  log](access-control.md#the-key-transparency-log) is for: the control plane logs every fleet key version under checkpoints that
  outside witnesses cosign. Clients that check a root against those checkpoints come next.
- **The apps read a root as the command line does.** An Ed25519 admin key of small order (a key whose signatures
  prove nothing), or written another way than the one RFC 8032 allows, is refused everywhere, as is one that isn't a
  point on the curve (iOS can't decode one, but such a key can't sign anyway). A version's numbers must be written
  as whole numbers (`3`, never `3.0` or `03`), as serde reads them. A key written twice in one object is read as its
  last value on both sides, and what's signed is built from the values read, so it can't mean two things.
- **What's signed** is a few lines of `name length:value` under the header `fleetlayer plane root v1`, the same format
  as an approver's decision, so the apps and the command line build identical bytes (a shared test vector checks
  them).

## The API

- `GET /.well-known/fleetlayer-plane-root`: every version and where they leave the root (`root`, `plane`, `version`,
  `admins`, `recovered`, `versions`), and on a plane its owner's app set up the kit proof version 1 came with
  (`kit_proof`, `{root_recovery, plane_recovery, root_sig, plane_sig}`). 404 before a root is made. A proxy that routes by path must send it to the
  control plane, as it does `/.well-known/fleetlayer-plane`.
- `POST /v1/plane/root/setup` (admin token): `{code, expiresAt}`. 409 once a root exists.
- `POST /v1/plane/root`: one signed version as JSON; answers where the root stands (`root`, `plane`, `version`,
  `admins`, `recovered`). Version 1 takes the setup code as its bearer token; later
  versions need none. On a plane set up by its owner's app, version 1 also takes its kit proof in the
  `fleetlayer-kit-proof` header: base64url (no padding) of `{root_recovery, plane_recovery, root_sig, plane_sig}`, the
  keys base64url and the Ed25519 signatures over the lines `plane`, `version` (version 1's hash, hex),
  `root_recovery` and `plane_recovery` under the header `fleetlayer plane root kit v1` (`fleetlayer_plane::kit`, whose
  test pins a vector). 400 for a version that doesn't extend the chain, 403 for a wrong, used or expired code or a
  missing or wrong kit proof, 409 while the plane's card isn't kept yet.

- `POST /v1/policy`: a tenant's next policy version, signed (`root`, `tenant`, `version`, `prev`, `at`,
  `rootVersion`, `signer`, `policy`, `sig`); needs no token, only an admin's signature. 403 for a signer who isn't an
  admin, 400 for a policy that doesn't compile or a tenant there isn't, 409 naming the newest version for one that
  doesn't follow it. `GET /v1/policy/head?tenant=<id>`: the newest version's `version`, `hash` and `at`, never the
  policy.

Every version taken, every setup code made and every policy version signed is written to the audit log.
