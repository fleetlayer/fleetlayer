# secretspec with Fleetlayer

[secretspec](https://github.com/cachix/secretspec) declares the secrets a project needs in a `secretspec.toml` and
fetches them from whatever store each machine uses. Fleetlayer is one of those stores: `fleetlayer://` gives a
project's commands the secrets your fleet delivers to that machine's role, and asks you for the ones you approve each
time. Nothing about the project changes from one machine to the next: a laptop can read the same secrets from its
keyring, and an agent's server from Fleetlayer.

It needs secretspec 0.21 or later, which runs providers outside its own binary.

## Set it up

On each machine whose agents use it, once:

```sh
fleetlayer secrets secretspec-install
```

That writes secretspec's provider claim (`~/.config/secretspec/providers.d/fleetlayer.secretspec.json`, or
`~/Library/Application Support/SecretSpec/providers.d/` on a Mac) naming this machine's `fleetlayer` binary.
secretspec then starts it as `fleetlayer provider` whenever a project uses `fleetlayer://`. The claim lets it see
`FLEETLAYER_SOCKET` and nothing else of the caller's environment, so it reaches the node the way `fleetlayer secrets
run` does. Run it again after moving Fleetlayer's binaries.

secretspec runs a provider only when nobody else could change it: the claim, the binary and every folder above them
must not be writable by a group or the world (a sticky shared folder like `/tmp` is fine). `secretspec-install`
writes the claim that way and names any folder above the binary that isn't; with a umask of `002`, a home-folder
install often is. `chmod go-w` on the folders it names fixes it.

## Point a project at it

```toml
[project]
name = "billing"

[providers]
fleet = "fleetlayer://op/Agents"     # the vault a secret without a ref lives in

[profiles.default]
# No ref: op://Agents/billing/default/STRIPE_KEY (vault / project / profile / key).
STRIPE_KEY = { description = "Stripe secret key", providers = ["fleet"] }

# A ref with a vault, item and field: op://Production/db/password.
DATABASE_URL = { description = "Postgres", providers = ["fleet"], ref = { vault = "Production", item = "db", field = "password" } }

# A whole reference as the item: used as it is.
DEPLOY_TOKEN = { description = "Deploy token", providers = ["fleet"], ref = { item = "op://Deploy/bot/token" } }
```

- `fleetlayer://` with no vault takes refs only; `fleetlayer://op/<vault>` also places secrets without one.
- Fleetlayer reads `vault`, `item`, `section` and `field`. `version` is refused rather than ignored, as secretspec
  requires.
- It's read-only: `secretspec set`, generated values and deletion go to another provider in the route.

## Running a command

```sh
secretspec run --reason "run the billing tests" -- cargo test
fleetlayer secrets check        # which declared secrets this role gets, and what's missing
```

- **A delivered secret** comes back at once.
- **One granted "ask each time"** starts the same approval `fleetlayer secrets run --why` does. You approve on your
  phone, your Mac or the dashboard, and see secretspec's `--reason` as the why, the references, and `secretspec` as
  the command. A request with no reason is refused: you'd have nothing to read. While you haven't answered,
  secretspec waits up to its request deadline (about five minutes at most). It then reports that an interaction is
  needed, with the approval's ID; run it again once you've approved.
- **A secret the role isn't granted** is refused (`permission denied`), never reported as missing, so a fallback
  provider doesn't quietly cover a grant you meant to give.

A value got by asking is handed to the node, which redacts it from everything it sends for a day: messages, summaries
and events, as for delivered secrets. That list is kept in memory only, so a node restart forgets it. secretspec runs
the command itself, so its output isn't scrubbed the way `fleetlayer secrets run` scrubs output. Use `fleetlayer secrets
run` when the output goes back to an agent.

`fleetlayer secrets check` reads the nearest `secretspec.toml` (`--file` for another, `--profile` or
`$SECRETSPEC_PROFILE` for the profile) and lists each secret whose provider route includes `fleetlayer://`:

- delivered;
- asks each time;
- or not granted, saying which nodes are, so you know whose grant to extend.

It exits 1 when anything isn't granted.

## How it fits

The provider speaks secretspec's Secret Provider Protocol, version 1, over its standard input and output. secretspec's
specification is Apache-2.0, and Fleetlayer implements it without taking its code. Every value comes from this node's
own grants: the provider never reaches a store directly, holds no credential, and keeps nothing after the session.
