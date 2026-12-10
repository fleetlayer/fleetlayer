# Versions and compatibility

Fleetlayer is made of pieces that talk to each other across processes and machines: a node and its control plane, a
node and its plugins, the phone app and the control plane, two connected fleets. Each piece updates on its own
schedule, so a newer one often talks to an older one. This page says how each side finds out what the other speaks,
what happens when they don't overlap, and which changes are allowed at each stage.

While Fleetlayer is in alpha, anything may change. But every break bumps a version, so two builds on either side of
a break refuse each other with a message that says which one to upgrade, instead of failing in some stranger way.

## Contracts

A contract is one protocol or format that crosses a process or a machine. Each has a name, a version (a whole number
that goes up by one at each break), the oldest version a build still accepts, a stability level and a list of
capabilities. They're all listed in one file, `crates/fleetlayer-protocol/contracts.toml`, which the code is built
from. To see what your build speaks:

```sh
fleetlayer contracts          # a table
fleetlayer contracts --json   # the same as GET /v1/contracts on a control plane
```

`GET /v1/contracts` asks no sign-in (like `/version`), so an app or a connected fleet can read what a control plane
speaks before it connects. It answers:

```json
{
  "build": {"version": "0.5.0", "commit": "abc1234def56"},
  "contracts": [
    {"name": "link", "summary": "A node's link to its control plane", "stability": "alpha",
     "versions": [1, 1], "released": {"1": "0.4.29"},
     "capabilities": [{"name": "sealed-names", "since": 1}]}
  ]
}
```

| Contract | What it covers |
|---|---|
| `link` | A node's link to its control plane ([Node link](link.md)) |
| `plugin` | A node and its plugins ([Plugin protocol](protocol.md)) |
| `local` | The node's local socket: the CLI, the gateway and plugins calling the node |
| `peer-link`, `peer-join`, `guest-join` | Connected fleets ([Connected fleets](connected-fleets.md)) |
| `browser-view` | A phone viewing a browser tab through its node |
| `app-api` | The control plane's HTTP API (`/v1`) for the phone, the dashboard and the CLI |
| `push-relay` | The push relay, and the sealed payload a phone opens |
| `sync` | The sync server and its clients |
| `events` | Events on channels, and what sessions are delivered ([Events](events.md)) |
| `cli-json` | What `fleetlayer … --json` prints |
| `envelope`, `card`, `audit-entry` | Signed and sealed data ([Sealed envelopes](envelopes.md)) |
| `node-config`, `node-state` | A node's settings file and its state directory |

Two formats version themselves and aren't listed: the control plane's database (its version is its newest migration,
and a build refuses a database a newer build has migrated) and MCP (the node speaks MCP's own dated versions).

Files have no handshake, so they say their version themselves:

- **The node's state** (`~/.local/state/fleetlayer`) has a `FORMAT` file holding the `node-state` version that last
  wrote it. A node refuses a folder a newer node wrote (after a rollback, say), and one in a format it no longer reads,
  saying which; one from an older node that it still reads, it marks as its own.
- **node.yaml** refuses keys it doesn't know, which catches typos. Since a key it doesn't know may instead come from a
  newer Fleetlayer, the error names the node's build and says to upgrade it if so.

## The handshake

Every connection that starts with a handshake settles on a version and a set of capabilities the same way:

1. The side that starts sends an offer: the oldest and newest versions it speaks, and the capabilities it supports.

   ```json
   "contract": {"name": "link", "versions": [2, 3], "capabilities": ["sealed-names"]}
   ```

2. The other side picks the highest version both speak, and answers with it and the capabilities both support at
   that version. It ignores capabilities it doesn't know.

   ```json
   "contract": {"name": "link", "version": 3, "capabilities": ["sealed-names"]}
   ```

3. The side that started checks that the answer falls within what it offered.

Code then asks whether a capability was agreed, and never compares version numbers: a feature added within a version
is a capability, and works between any two builds that both have it.

If the two ranges don't overlap, the side that notices refuses, with the JSON-RPC error `-32019` (or HTTP 426 on an
HTTP API). The error's `data` has `contract`, `ours` and `theirs` (each `[oldest, newest]`), `upgrade` (the side that
has to) and `release` (the first release that would do, when it's known). The side whose newest version is too old
is the one to upgrade, and the message says so:

> This control plane speaks link 3; the node speaks 1–2. Upgrade the node to Fleetlayer 0.5.0 or later.

A build from before versioned contracts sends no offer. The node link and the plugin contract take that as version 1
(a plugin's `protocol`), so builds from just before contracts keep working; anything newer refuses it as the older
side.

### Pins: never agreeing less

A side remembers what it agreed with each other side, and refuses a later handshake that agrees less, so nobody can
talk the two down to an older handshake, or out of a protection, without it showing:

- **A node** keeps, per control plane address, the highest `link` version it agreed and the protections agreed, in
  `~/.local/state/fleetlayer/link-pins.json`. A control plane that later agrees a lower version, or drops a protection, is
  refused: a warning in the log, and a problem on the node's heartbeat, so its health check fails and an agent hears.
  If you rolled a control plane back past either on purpose, take its entry out of the file. The pin is keyed by the
  control plane's address, so a control plane that moves starts unpinned.
- **Rollbacks still link.** A version or protection is enforced only once it has held for a day, so rolling a control
  control plane back from a bad build that first brought one (a failed health check) still links, and the pin follows it down.
  The day counts from when the version was first agreed, so rolling back again and again never keeps a pin from
  settling. And a node is held only to what its own build speaks, so a node rolled back to an older build keeps linking;
  its pin stays for when it's upgraded again.
- **A protection** is a capability marked `pinned = true` in `contracts.toml` (`sealed-names` today). An ordinary
  feature isn't pinned: a control plane rolled back to a build without one still links, and the feature is simply off.
- **`GET /v1/contracts` is for features, never protections.** It's public and unauthenticated, so anyone between an app
  and a control plane can change it. An app may use it to show or hide a button; anything that protects (sealing, signatures,
  what it refuses) must come from an authenticated handshake or a pin.

### Between control planes

The peer link has two more rules, because an attacker between two control planes could otherwise strip the offer and push
them back to an older handshake:

- **The offer and the answer are bound into the link's proof.** Both sides hash them, with the handshake's
  transcript, before signing it, so a link whose offer or answer was changed on the way fails its proof.
- **Once two control planes have agreed a version, neither goes back.** Each control plane keeps a pin per peer, as a node does for its
  control plane (the version, when it was first agreed, and the protections), and refuses a plain hello (one with no
  offer), or one that agrees a lower version or drops a protection, from that peer. The same rollback rules hold: the
  pin is enforced only once it has held for a day, so a peer rolled back from a bad build soon after an upgrade still
  links and the pin follows it down (a plain hello within the day leaves it as it was), and a control plane is held only to what
  its own build speaks. Each refusal is logged as a warning and sent as `peer.downgrade` on `access`. A peer
  rolled back on purpose after its pin settled links again once an admin runs `fleetlayer admin peer unpin <name>`
  on the control plane that refuses it (logged as `peer.unpin`); the next handshake pins again from then.

Before dialling, a control plane reads the other's `GET /v1/contracts`, and offers only when it lists `peer-link` (or when it
has agreed a version with that peer before), so a control plane from before contracts still links in the old way the first
time.

### On HTTP

An HTTP API has no handshake, so each request carries its offer in a header, and each answer says which version was
used:

```http
Fleetlayer-Contract: app-api=1-2
```

```http
HTTP/1.1 200 OK
Fleetlayer-Contract: app-api=2
```

A request without the header is taken as speaking version 1. One with no version in common gets `426 Upgrade
Required`, with `{"error": "version_mismatch", "message": …, "data": …}` (the same `data` as above); a header that
doesn't parse gets 400. `GET /v1/contracts` is answered whatever the header says, so a client can always find out what
a control plane speaks, and its capabilities, before it calls anything else. The control plane's `/v1/` API checks
`app-api` this way.

Request bodies on HTTP APIs ignore fields they don't know, as the wire does, so a newer client can send a field an older
server hasn't learned yet. The push relay takes a phone's registration this way, but refuses a push with a field it
doesn't know: anything beside the sealed payload could carry readable text past it, so a new field there is a new
version.

## Stages

Each contract has its own stability level, set in `contracts.toml`.

| Stage | Within a version | A break | Overlap kept | CI |
|---|---|---|---|---|
| **alpha** | anything | bump `version`, and set `oldest` to it | none: builds on either side refuse each other | reports breaks |
| **beta** | additions only: new optional fields, capabilities, enum values | bump, keeping the version before it | one release | fails on a break whose version wasn't bumped |
| **stable** | additions only | bump, announced a release ahead | the version before, or 6 months, whichever is longer | fails on any break |

Every contract is in alpha today. Moving one on is a one-word change to its `stability`.

- **An addition** is a new optional field that readers can ignore, a new capability, or a new enum value that readers
  take as unknown. Readers on the wire ignore fields they don't know. Signed data is the exception: a signature
  covers exactly the fields its signer saw, so a new field there is a new version.
- **A break** is anything else: a renamed or removed field, a field whose meaning or type changed, a new required
  field, a method removed.
- **A deprecation** marks a capability as on its way out (`deprecated` in `contracts.toml`, with the version that
  removes it). The handshake's answer lists it under `deprecations`, so the older side can warn before it stops
  working.
- **In release notes**, a release that bumps a contract says so under "Contract changes", with what to upgrade and in
  which order.

## Breaks caught in CI

The messages each contract's handshake exchanges have JSON Schemas, generated from the code (today the node link's
hello and welcome, and the plugin contract's metadata). Each contract has a snapshot of them in
`crates/fleetlayer-protocol/schemas/<contract>.json`, taken at a release. A test compares this build's schemas with
the snapshot and lists what changed:

- **a break:** a field removed, a field's type changed, a new required field, a field now required, an enum value
  removed, or a message that now refuses fields it doesn't know;
- **an addition:** a new optional field, a field now optional or allowed to be null, a new enum value, a new message.

During alpha the list is only reported: in the test's output, and on each CI run's summary page. In beta a break fails
CI unless the contract's `version` is higher than the snapshot's; in stable any break fails it.

```sh
scripts/check-contracts                    # the report, on the build server
scripts/check-contracts snapshot v0.5.0    # at a release: new snapshots, marked with the tag
```

Take new snapshots when you tag a release, and commit them with it: from then on, changes are counted from that
release.

## Old and new together

The Compat workflow runs on each push to main that touches the code: it downloads the last release's Linux tarball
(checked against its `SHA256SUMS` and its build attestation, by `scripts/compat-old`), and links this build's control plane with the release's node, then the release's
control plane with this build's node. Each pair should link, or be refused cleanly with a message naming the side to
upgrade; a node that neither links nor is told why is a bug. The run's summary page says how each pair went. During
alpha it's information only, and a pair refused by design (after a break) is expected.

Then it upgrades a whole fleet. A control plane with device chains and chain-signed approvals, its plane signer, an
admin's device with its node, a second device and a second node are set up on the last release: the fleet key, a
signed policy, a chain with both devices, the key log monitor's checks and an approved run. Then the plane, its signer
and the first node are restarted on this build, keeping their state, while the second device and node stay on the
release. Everything set up before must still be there, the monitor must go on cleanly from the state it kept, a new
policy version must sign, and one-time approvals must still work through the upgraded node and the old one. Unlike the
pairs, this one must pass: a failed upgrade turns the run red.

Run them yourself with a release unpacked somewhere (`scripts/compat-old` fetches and checks the last one, and prints
its folder), after `cargo build --workspace --bins`:

```sh
FLEETLAYER_COMPAT_OLD=$(scripts/compat-old) cargo test -p fleetlayer-cli --test compat --test upgrade -- --ignored --nocapture
```

## Changing a contract

- **An addition:** add the field (optional, with a default) or the capability (in `contracts.toml`, `since` the
  current version). Nothing else changes.
- **A break during alpha:** bump the contract's `version` and set `oldest` to the same number. Name the release that
  will first speak it in `released` once it's tagged. Say in the changelog what has to be upgraded together.
- **A break to the node link or the peer link lands control plane first.** Fleets that deploy every commit update their
  control plane and their nodes at different times, and connected fleets update independently. So for these two, the
  commit that bumps `version` leaves `oldest` where it was, the new control plane keeps accepting the previous version,
  and a later commit moves `oldest` up once nodes and peers have caught up. Tell the people who run those fleets
  before you push either commit.
