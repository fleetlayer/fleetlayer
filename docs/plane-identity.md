# Control plane identity

A control plane has an identity of its own, for joining other control planes ([connected fleets](connected-fleets.md)) and for the phone to
check it's talking to the right one: a key, an ID that comes from it, and a signed card. The control plane never holds
the key. A small signer plugin does, on a node of its own Unix user, and signs the control plane's card when the control plane
asks. Who administers the control plane is a separate thing, made on people's own devices: the [fleet key](plane-root.md).

<a id="what-a-plane-has"></a>

## What a control plane has

- **An ID**, such as `fp_k3v9…`: 26 base32 characters after `fp_`. It's a hash of the control plane's first key and of its
  recovery key, so it never changes, whatever happens to the keys. A control plane its owner's app set up (a hosted cell's)
  has an `fk_` ID instead, hashed under another domain (`fleetlayer-plane-id-kit/1` for `fleetlayer-plane-id/1`): its
  recovery key came from the owner's recovery kit, and putting that in the ID means its card can't hide it
  ([Fleet key](plane-root.md)).
- **Keys** (Ed25519). The everyday key signs the card. A rotation adds a new key, signed by the current one, and the
  old key stays accepted for seven days (or none, when it may have been stolen).
- **A recovery key**, made at setup and given to you once to keep in your password manager. It does one thing: replace
  every key of the control plane if they're all lost or stolen. The signer doesn't keep it.
- **A self-revocation of the first key**, signed at setup, given to you with the recovery key. It ends the first key
  even if someone else holds it.
- **A history**: every rotation, replacement and revocation, each numbered one more than the last and dated no
  earlier than the one before it, so nobody can roll the keys back. Anyone can replay it from the first key to get the
  keys that are current now. Only a key with no end can rotate (never one in its overlap, retired or revoked, whatever
  date it puts on the rotation), a key the control plane had before never comes back, and the first key's revocation made at
  setup counts once.
- **A public card**, at `https://<control plane>/.well-known/fleetlayer-plane`: the ID, the first key, the recovery
  key's hash, the history and the keys it leaves, signed by a current key. It lasts 24 hours. It carries no name or
  address: those go only to connected fleets over an authenticated link.

## Set it up

The signer runs on a node of its own Unix user, so the control plane's agents can't read its key:

```sh
sudo useradd --create-home plane-signer
sudo -iu plane-signer fleetlayer-plane-signer init --recovery-out ~/recovery.json
```

`recovery.json` (readable only by that user) holds the recovery key and the self-revocation. Move both into your
password manager, then shred the file (`shred -u ~/recovery.json`): the signer won't show them again. Don't put them
anywhere an agent can read them: not in a vault whose token agents hold, and not in one copied into the agents'
secrets store. With 1Password's CLI, signed in as yourself, one pipe does it without printing either:

```sh
sudo cat ~plane-signer/recovery.json | jq '{title: "fleetlayer-plane-recovery-key", category: "SECURE_NOTE",
  fields: [{label: "recovery_key", type: "CONCEALED", value: (. | tojson)},
           {label: "revocation", type: "CONCEALED", value: (.self_revocation | tojson)}]}' \
  | op item create --vault Private > /dev/null
```

`init` refuses a `--recovery-out` that exists already or is a link, and a state
directory that's a link.

Then set up a node under that user (as in [Setting up a server](guides/server-setup.md)), with the signer as its only
plugin. Run nothing else as that user: no sessions, session managers, shared commands, tools or shared folders. A node
that holds a plugin granted `plane.sign` serves the control plane only the signer's requests (and a ping and its
token's rotation) and refuses everything else, because anything run as that user could read the control plane's key or
confirm a join for a control plane someone has taken over. For the same reason that node ignores the control plane's
`link/moved`: when the control plane moves, change `control.url` in the signer node's node.yaml by hand. A control
control plane someone has taken over can still rotate that node's token to one it knows (its one allowed change), which
locks out the real control plane until you enrol the node again: a nuisance, never access to the key.

```yaml
plugins:
  - name: plane-signer
    command: fleetlayer-plane-signer
    grants: [plane.sign]     # by name: a "*" grant doesn't give it
```

And name it in the control plane's settings (`control.yaml`), with the control plane's ID from `fleetlayer-plane-signer
show`:

```yaml
plane_signer: { node: plane, plugin: plane-signer, id: fp_… }
```

The control plane takes only a card for that ID, and only one whose history extends the history it accepted before
(kept in its database), so a card rolled back to older keys is refused, even after a restart.

Where the control plane is set up without a person at the signer's machine (a [hosted cell](cells.md)), two more settings
let the control plane and its signer find each other on their own:

```yaml
plane_signer: { node: signer, plugin: plane-signer, id: first }
join_at_start:
  - { node: signer, token_hash_file: /secrets/cell/signer-join-hash }
```

- **`id: first`** takes the ID from the first valid card the signer node sends, keeps it in the database, and from
  then on works as if that ID were written in the settings: a card for any other ID is refused. The pin is logged and
  recorded in the audit log (`plane.pin`). Until a card arrives, `/healthz` reports no control plane problem, so a control plane that
  is still waiting for setup isn't taken for a broken one.
- **`join_at_start`** adds each listed node at start if it doesn't exist yet, with no owner and a one-time join
  token whose SHA-256 (64 hex digits) is in the file, valid for 24 hours. The node trades the token, kept in its token
  file, for its own (as with `fleetlayer admin node join-token`). A node that has joined is left as it is; one that
  hasn't yet gets its unused token renewed for another day at each start. A token adds its node once: if the node is
  removed later, the same token doesn't bring it back. A missing file adds nothing (the control plane logs a warning
  and runs).

<a id="a-plane-set-up-by-its-owners-app"></a>

### A control plane set up by its owner's app

On a hosted cell nobody runs `fleetlayer-plane-signer init`. The signer starts with no keys, set to wait for its
owner (`config: { await_init: true }` on the plugin in its node.yaml), and the control plane takes a setup code from
a file (`setup_code_hash_file`), which the cell's provisioner writes when the owner is ready, lasting 15 minutes.
Until the owner arrives, `/.well-known/fleetlayer-plane` answers 503 with `{"state": "waiting"}`. The owner's phone
app, or `fleetlayer plane root init` on their computer ([Make the fleet key](plane-root.md#make-the-fleet-key)), then:

1. Derives the control plane's recovery key from the fleet key's recovery kit (HKDF-SHA256 of the kit's 32-byte seed with no
   salt, info `fleetlayer-plane-signer-recovery/1`, 32 bytes out as the Ed25519 seed), so the one kit recovers both.
   For the seed 00 01 02 … 1f it's `907a5da62dd02ff6cb3a256113a675ef9375801f7d21f0fc644cf1b6c9a6582d`. The phone app
   does this in **Settings, then Recovery kit** ([In the Fleetlayer app](plane-root.md#in-the-fleetlayer-app)).
2. Sends `POST /v1/plane/init` with `{"setup_code", "recovery_public"}` (the public half, base64url). The control
   control plane checks the code without using it up and passes the key to the signer, which makes the control plane's first key
   around it and keeps no recovery key at all. The answer is `{"plane_id"}`, which the app shows to compare with the
   account page. The same code and key again answer the same control plane (an app that died midway asks again); another key
   gets 409, a wrong code 401, and a signer that can't be reached or didn't answer in time 503 (try again).
3. Makes the control plane's [fleet key](plane-root.md) with the same code, which uses it up, and with the kit's seed as the fleet key's
   recovery key. Version 1 goes with a kit proof signed by both recovery keys, and the control plane refuses it
   without one, or with a key from another kit ([How it stays safe](plane-root.md#how-it-stays-safe)). Once the control plane has keys, its fleet key
   takes only the code that made them, even if the standing code is replaced later. The control plane records the code
   before it asks the signer, so this holds when the app's connection drops midway too; asking again with another code
   moves it only once the signer accepts that request's recovery key.

Whoever holds the setup code first sets the control plane up, so give it only to the owner. If someone else got there first
(the app's init answers 409, or the control plane ID it shows isn't the one the account page shows), the control plane isn't the
owner's: its signer volume is wiped and the cell set up again with a new code, by whoever runs the cell. There's no
way to take over a control plane someone else set up, by design.

There's no self-revocation in this flow: the recovery key replaces a stolen key anyway. A signer set up by hand
refuses `link/plane_init`.

A proxy that routes by path must send `/.well-known/fleetlayer-plane` (and, for [connected
fleets](connected-fleets.md), `/v1/peer`) to the control plane, not only `/.well-known/fleetlayer`: otherwise the card
gets whatever the proxy serves there, such as a sign-in redirect.

**Check:** `curl https://<control plane>/.well-known/fleetlayer-plane` answers with the card, and `/healthz` shows no
control plane problem. `sudo -iu plane-signer fleetlayer-plane-signer show` prints the ID and keys.

## Rotating the key

```sh
sudo -iu plane-signer fleetlayer-plane-signer rotate                 # the old key stays for seven days
sudo -iu plane-signer fleetlayer-plane-signer rotate --compromised   # it may have been stolen: it ends now
```

Rotation is only ever a command on the signer's machine: the control plane can't ask for it.

## How it stays safe

- **The control plane never holds the key.** It asks the signer for a freshly signed card every hour, checks it, and
  serves the newest. The signer builds the card from its own keys and history, so a control plane taken over can't
  make it say anything else. It keeps the newest in its database too, so after a restart or a move it serves that
  card (checked again, while it's current: cards last a day) until the signer gives a fresh one.
- **The signer signs only a few kinds of thing**, each rate limited, and writes every signature and refusal to its own
  log (`signer.log` in its state directory): cards (30 an hour) and the join proofs of [connected
  fleets](connected-fleets.md) (5 an hour). A join proof names the other control plane, which the signer adds to its own list
  of peers (`peers.json`), pending until a person confirms it with `fleetlayer-plane-signer confirm` as the signer's
  user. Guest proofs (a control plane joining by a [public door](connected-fleets.md#guests-a-public-door), no codes) have
  their own limits (60 answered an hour; 5 joins an hour, counted only once a guest's proof checks out) and add `guest`
  or `joined` entries that end after 48 hours on the signer's own clock. A guest join is answered only through a door
  open on the signer (`fleetlayer-plane-signer door open <door>`, `doors.json`): the control plane can close a door
  there, never open one. A guest becomes a `collaborator` only by `fleetlayer-plane-signer promote <plane>`, run as the
  signer's user, or by an approval from one of the person's approver devices that the signer checks itself (at most 5
  at once; never expiring; never counted as confirmed); the control plane may demote or forget one, never promote it.
- **A promotion from a device** ([how](connected-fleets.md#promoting-a-guest)) needs, checked on the signer: its own
  challenge, under ten minutes old and used once; the request's text exactly as the signer built it from its own
  records (the guest's control plane, name, door, age and read-back code); and a P-256 signature over it by a device key pinned
  in the signer's node.yaml by key ID and fingerprint. The sign-in service is asked only whether it still pins that
  key, for that tenant, with that fingerprint: any other answer refuses, so it can take a device away but never add
  one. A control plane taken over can file requests, delay them or withhold them, but can't promote without the
  person's device, change what the device shows, or replay an approval; one together with the sign-in service still
  can't, since neither can add a key to node.yaml. The person still has to check that the guest is the one they mean:
  the read-back code, which the guest's operator sees on their own fleet (its control plane works it out from the
  join's transcript, as its signer does), is for that. Guests under 30 minutes old
  aren't promoted this way, and at most three a day are. Link proofs are signed only for confirmed control planes and those entries (a guest or collaborator
  only accepted, a control plane joined as a guest only dialled; guests within their own limits, 4 an hour each and 100 in
  all, collaborators 12 an hour each and 40 in all), each counted only once the entry checks out, and the limits are
  kept on disk (`limits.json`).
- **It keeps the control plane's push handles sealed at rest.** The signer holds a random secret of its own
  (`storage.key` in its state directory, made at first use) and, once the control plane is set up (a signer waiting for its
  owner refuses), gives the control plane a key derived from it for one purpose only, the push handles of people's phones (`link/plane_storage_key`; each request is in `signer.log`). The
  control plane keeps that key in memory and stores each handle sealed (ChaCha20-Poly1305, bound to its device), so a
  copy of its database (a hosted cell's replica in its bucket, a backup) holds none in clear. The key travels sealed
  to a key the control plane makes for each request, so recording the link doesn't give it. The secret isn't
  replicated, and isn't rotated: a signer that loses its state directory makes a new one, the control plane finds that
  it opens none of the handles, keeps them, and `/healthz` says so until the old `storage.key` is restored or the
  phones turn push on again. A backup that copies the signer's state directory together with the database holds both
  halves, so keep them apart. A control plane without a signer keeps the handles in clear.
- **When the signer is unreachable**, the last card keeps being served until it expires. `/healthz` warns 12 hours
  before that and fails once it has, so whoever watches the control plane hears in time.
- **Moving.** The key moves with the signer's node (stop it, copy its state directory, start it elsewhere), and the
  ID stays the same. Moving the control plane needs nothing from the signer.
