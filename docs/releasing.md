# Releases and updates

Fleetlayer ships one release per set of features: a version tag (`v0.4.0`) with release notes, never every build. Each
release can need a backup or a look at its notes before you roll it out, so read them first; the
[changelog](changelog.md) sums each one up. A tag outside that rhythm is for an urgent security fix or a bug that
breaks someone's work, and its notes say which.

Each release on [GitHub](https://github.com/fleetlayer/fleetlayer/releases) has a tarball of every binary for each
platform (Linux and macOS, x86-64 and ARM), a `SHA256SUMS` file with its signature (`SHA256SUMS.sigstore.json`), and a
build attestation for each tarball. Its container images follow a few minutes later (below), listed with their digests
in `IMAGES`, signed too. A tag with a `-` (`v0.4.0-rc.1`) is a prerelease: the installer and the nodes' own updates
skip it.

A release also carries Fleetlayer for Chrome's two zips, and sends the store's zip to the Chrome Web Store for review
([Publishing to the Chrome Web Store](chrome.md#publishing-to-the-chrome-web-store)). A prerelease never goes there.

## Container images

Each release also publishes five images (releases before v0.4.30 have only the first three) for Linux (x86-64 and ARM), built from that release's own Linux tarballs:

| Image | What's in it |
| --- | --- |
| `ghcr.io/fleetlayer/fleetlayer-control:<tag>` | The control plane on distroless `nonroot` ([Deploying Fleetlayer](https://github.com/fleetlayer/fleetlayer/blob/main/deploy/README.md)) |
| `ghcr.io/fleetlayer/fleetlayer-node-bin:<tag>` | The node's Linux binaries at `/` and the release's skills in `/skills`, `FROM scratch`, to copy out |
| `ghcr.io/fleetlayer/fleetlayer-cells:<tag>` | The cell manager and Litestream on distroless `nonroot`, with no entrypoint: the manager, a cell's restore step and its Litestream sidecar each name their command ([Cells](cells.md)) |
| `ghcr.io/fleetlayer/fleetlayer-sync-server:<tag>` | The sync server on distroless `nonroot`, settings at `/config/sync-server.toml`, data in `/data`, port 8445 ([Run your own sync server](guides/sync-server.md)) |
| `ghcr.io/fleetlayer/fleetlayer-node:<tag>` | `fleetlayer-node`, the control plane signer and the dashboard on distroless `nonroot`, with no entrypoint: a hosted cell's control plane signer and view-only dashboard ([Cells](cells.md)) |

Each is signed with cosign (the signature carries the release's tag as `release=<tag>`) and has a build attestation,
and the release's `IMAGES` file lists them by digest (`ghcr.io/fleetlayer/fleetlayer-control:v0.4.28@sha256:…`). Deploy by digest, never by tag: a tag can be moved, a digest can't,
and a cluster that admits only signed images checks the signature on the digest. The Images workflow
(`.github/workflows/images.yml`) builds them after the release is published; it runs by hand for an earlier release
too (`gh workflow run images.yml -f tag=v0.4.27`).

## How nodes update themselves

A node installed by the installer checks for a new release every 6 hours, downloads the tarball for its platform,
checks it against the release's `SHA256SUMS`, puts the new binaries in place and restarts into them. A node installed
any other way (a package, Ansible, a build of your own) only logs that a release is out, since whatever installed it
should update it. Choose per machine in `node.yaml`:

```yaml
update:
  mode: auto        # auto: install it. notify: only log that it's out. off: don't check.
  every_hours: 6
```

Set `mode: notify` on a machine where you want to choose the moment. An update that fails two checks in a row (a
missing file in the release, a checksum that doesn't match, a full disk) shows as a problem in the node's heartbeat and
status until one succeeds or no newer release is out. Upgrading by hand, going back to the previous release, and where
the files live are in [Set up a node that keeps running](guides/node-services.md#5-updates).

The check doesn't use GitHub's API, whose unauthenticated limit (60 requests an hour per address) a few machines behind
one NAT can use up. It reads the latest release from where `github.com/fleetlayer/fleetlayer/releases/latest`
redirects, main builds from the releases feed, each release's files from their download links, and main's history from
a small clone it keeps (`~/.local/state/fleetlayer/main-history.git`, about 2 MB, no files) when git is installed, brought
up to date at each check and cloned again if it can't be. Each node checks at its own random moment in the interval. A check that fails (the network, GitHub) is tried again within
minutes, backing off, and once checks have failed for a whole interval it's a problem in the node's heartbeat, so a node
falling behind is heard about.

### Only signed releases

A node installs only a release whose `SHA256SUMS` carries the release workflow's Sigstore signature for its tag
([Check a release](#check-a-release)). It checks the signature itself, so there's nothing to install or set up. The
check is the one `cosign verify-blob` makes. The certificate must chain to Sigstore's root, and the signature must
be in Sigstore's public log. The certificate must also name `release.yml` at the release's tag, run in Fleetlayer's
repository by a tag push. A main build's signature must name `main-build.yml` on main.

The node checks the signature before it downloads the tarball, so a refused update changes nothing: the node keeps
running the version it has and tries again at its next check. It says so in its log, and as a problem in its heartbeat
and its status on the fleet (the dashboard shows it), so a missing or wrong signature raises the node's alert instead
of quietly leaving it behind. Releases before v0.4.28 have no signature, so a node won't update itself to them.

Sigstore's keys come from its [TUF repository](https://tuf-repo-cdn.sigstore.dev), cached in
`~/.local/state/fleetlayer/sigstore-tuf/`, so a key Sigstore rotates reaches the node without a new release. When the
repository can't be reached, the node uses the copy built into its binary.

To install releases without the check (your own fork's, say), turn it off. A node following main always checks:

```yaml
update:
  verify_signature: false
```

## Which build is running

Every binary knows the version and the commit it was built from: `fleetlayer-node --version` prints
`fleetlayer-node 0.4.25 (abc1234def56)`, and so does every other program of Fleetlayer's. The control plane's
`/healthz` and `/version` answer `{"version": "0.4.25", "commit": "abc1234def56"}`, the dashboard's `/version` the
same (no sign-in needed), and `fleetlayer fleet --raw` gives each node's `version` and `commit`. Release builds and CI's
builds of main set the commit (`FLEETLAYER_COMMIT` at build time). A build from a `git archive` of a commit (what
`scripts/build-images` ships to the build host, and GitHub's source tarballs) carries it on its own, written into
`crates/fleetlayer-protocol/COMMIT` by git, and `deploy/Dockerfile` also takes it from a clone's `.git`. A build of your
own from a working copy says `unknown` unless you set it.

### Nodes too old for the control plane

The control plane knows the oldest node version it fully supports (`NODE_FLOOR` in
`crates/fleetlayer-control/src/node_floor.rs`, now 0.4.28) and each linked node's version. Its `/healthz` lists linked
nodes below that floor under `degraded`, naming each node and its version, so `ok` turns false and `?strict` answers
503 while one is linked: an uptime check catches a control plane upgraded ahead of its nodes into a combination where
features break. Nodes older than the control plane itself, but at or above the floor, go under `warnings` (a rollout
in progress). The node lists (`GET /v1/fleet` and `GET /v1/nodes`, the dashboard's Machines) say why for each node below it
(`versionProblem`, "too old" beside its version).

A release that stops supporting older nodes raises `NODE_FLOOR` in the same change as the changelog's "Upgrading from
an older release" note that says so.

A control plane started on a database that a newer build has migrated (an image rolled back past a migration) refuses
to start, and says which migration the database has and what to do: run the newer build again, or restore the backup
taken before that upgrade. Roll a control plane back only together with its database.

## Following main

Nathan's fleet runs every commit on main that passes CI, and so can yours. After CI passes on a push to main,
`.github/workflows/main-build.yml` publishes that commit as a prerelease tagged `main-<12-hex commit>`, shaped like a
release:

| Asset | What |
| --- | --- |
| `fleetlayer-main-<sha12>-<target>.tar.gz` | Linux (x86-64, ARM) and macOS (Apple silicon, Intel), the binaries and skills a release has |
| `build.json` | `{tag, commit, version, height, migrations, builtAt}`: `height` is the number of commits on main (order builds by it, and never go to a lower one); `version` is describe-style (`0.4.30-12-gabc123def456`); `migrations` is the control plane's newest migration (an older control plane refuses a database migrated past it, so don't roll back over a higher one) |
| `SHA256SUMS`, `SHA256SUMS.sigstore.json` | every tarball's and build.json's checksum, signed by `main-build.yml@refs/heads/main` (trigger `workflow_run`, repository `fleetlayer/fleetlayer`; pin all three). Only the job that signs, which runs no code from the commit built, can mint the certificate |
| `IMAGES`, `IMAGES.sigstore.json` | the five ghcr images tagged `main-<sha12>`, by digest, signed by `images.yml@refs/heads/main`; ghcr's `:main` tag moves to the newest (pin the digests, never `:main`) |

The release is made as a draft and published only when all of it is up, so a published `main-` prerelease is always
complete; drafts are builds in progress. Builds run one at a time, and a newer commit waiting replaces an older one,
so on a busy day some commits get no build. A commit whose workflow files differ from main's by the time its CI
passes, or by the time its build is done (checked again just before the draft), gets none either (GitHub won't let
the workflow's own token tag it); the next commit does. The newest build is the published `main-` prerelease with the highest
`build.json` height (`GET /repos/fleetlayer/fleetlayer/releases`). `main-prune.yml` deletes builds older than 14 days,
always keeping the newest 50. `scripts/release/verify main-<sha12>` checks one the way it checks a release. A
consumer ordering builds by height should check it too: GitHub's compare from a build it trusts to the new one
(`ahead_by`) must equal the difference in height, so a made-up height can't rank above every real build.

Nodes follow it with `update: {channel: main}` ([node services](guides/node-services.md)), always checking the
signature: the highest build at least `min_age_minutes` old (30), never past their control plane's commit (the control plane
names it when a node links, and GitHub's compare says which builds come before it), skipping a build whose height
isn't GitHub's count of commits from the node's own build to it (or one GitHub can't compare at all), on trial for ten
minutes, and rolled back if they haven't linked by then, a plugin that ran before never runs on the new build, or they keep crashing (except over a change in the control plane's migrations on a machine that runs one: an older control plane can't open a database migrated past it, so that build stays, held). A control plane follows main by whatever deploys it, taking the same builds; a node whose control plane
hasn't named its build for a day, or is a day behind a build its control plane hasn't taken, says so in its heartbeat, since it
waits for the control plane, security fixes included. A node whose control plane it doesn't trust (`control.untrusted`) waits at most
three days, then takes the newest build without it, and a build that only failed to link to that control plane is held a day,
never for good. To install a
main build in the first place, `FLEETLAYER_VERSION=main-<sha12>` with the installer: it needs cosign and checks the
main build workflow's signature, and it keeps the build's `build.json` so the node knows where on main it is.

The signing certificate and the tarballs' provenance name the commit main was at when the build started, which can be
later than the commit built (`workflow_run` runs on main's head): `build.json`'s `commit` is the one built, and the
tag names it.

Every push to main also builds the macOS (Apple silicon) tarball as a workflow artifact named
`fleetlayer-<commit>-aarch64-apple-darwin`, kept 14 days, for fleets that take every commit (`gh run download <run id>
--repo fleetlayer/fleetlayer -n fleetlayer-<commit>-aarch64-apple-darwin`). The control plane's image for any commit
comes from `scripts/build-images <commit>`. On a commit with a release tag (`v0.4.33`), it also pushes the control,
node and node-bin images under that tag, so a registry that keeps only recent commit images can keep every release.

## Check a release

The installer and the node check each tarball's SHA-256 against `SHA256SUMS`, which catches a damaged download. Both
come from the same release, though, so Fleetlayer's workflows also sign what they build, with
[Sigstore](https://www.sigstore.dev/) and no key of their own to steal: each signature's certificate names the
workflow that made it and the tag or branch it ran for, and is recorded in Sigstore's public transparency log.

| What | Signed by |
| --- | --- |
| `SHA256SUMS` (so every tarball in it) | `.github/workflows/release.yml` at the release's tag |
| Each tarball's build attestation | `.github/workflows/release.yml` at the release's tag |
| `IMAGES` and each image in it, with its build attestation | `.github/workflows/images.yml` at the release's tag, or on `main` for an image built later for an earlier release |
| A main build's `SHA256SUMS` (so its tarballs and `build.json`), and each tarball's attestation | `.github/workflows/main-build.yml` on `main` |
| A main build's `IMAGES` and each image in it | `.github/workflows/images.yml` on `main` |
| `ghcr.io/fleetlayer/fleetlayer-demo` | `.github/workflows/demo.yml` on `main` |

To check a whole release (every signature, checksum and attestation, then the image digests to pin), with
[`gh`](https://cli.github.com/) and [`cosign`](https://docs.sigstore.dev/cosign/system_config/installation/) installed:

```sh
scripts/release/verify v0.4.28
```

Or check one piece by hand:

```sh
# The checksums, then the tarball against them
cosign verify-blob SHA256SUMS --bundle SHA256SUMS.sigstore.json \
  --certificate-identity https://github.com/fleetlayer/fleetlayer/.github/workflows/release.yml@refs/tags/v0.4.28 \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  --certificate-github-workflow-repository fleetlayer/fleetlayer --certificate-github-workflow-trigger push \
  --certificate-github-workflow-ref refs/tags/v0.4.28
sha256sum --check --ignore-missing SHA256SUMS

# A tarball's build attestation: the workflow and commit that built it
gh attestation verify fleetlayer-v0.4.28-aarch64-apple-darwin.tar.gz --repo fleetlayer/fleetlayer

# An image
cosign verify ghcr.io/fleetlayer/fleetlayer-control@sha256:… -a release=v0.4.28 \
  --certificate-identity-regexp '^https://github\.com/fleetlayer/fleetlayer/\.github/workflows/images\.yml@refs/(tags/v0\.4\.28|heads/main)$' \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
gh attestation verify oci://ghcr.io/fleetlayer/fleetlayer-control@sha256:… --repo fleetlayer/fleetlayer
```

With `cosign` on the path, the installer checks the `SHA256SUMS` signature itself, and refuses any release after
v0.4.27 whose signature is missing or doesn't match; v0.4.27 and older were released before signing began, and
install on their checksum alone, with a note. The node's
own updates always check it, without cosign ([Only signed releases](#only-signed-releases)).

On a Mac, also check the signature of the installed binaries:

```sh
codesign -dv --verbose=2 ~/.local/bin/fleetlayer-node    # Authority=Developer ID Application..., flags=...(runtime)
codesign -dr - ~/.local/bin/fleetlayer-node              # identifier "dev.fleetlayer.node"
spctl --assess --type open --context context:primary-signature -v ~/.local/bin/fleetlayer-node
# source=Notarized Developer ID
```

## macOS: signed and notarised

Each macOS binary is signed with Fleetlayer's Developer ID, with the hardened runtime and an identifier that never
changes (`dev.fleetlayer.node` for `fleetlayer-node`, `dev.fleetlayer.cli` for `fleetlayer`, `dev.fleetlayer.<rest>`
for `fleetlayer-<rest>`), and notarised by Apple. That does two things for you:

- **Permissions you give survive upgrades.** macOS remembers a permission (Files and Folders, Local Network) for a
  command-line program by its path, and checks the program there against what it saw when you answered: for a signed
  program, the team and identifier, which stay the same in every release. So the installer and the node's own
  update keep every binary at one path, `~/.local/lib/fleetlayer/`, and replace the files there, so macOS doesn't ask
  again after an upgrade.
- **A tarball downloaded in a browser runs.** Without notarisation, macOS refuses it ("Apple could not verify...").

Two things to know:

- **The first run of a browser download needs the network.** A bare binary can't carry its notarisation ticket, so
  macOS looks it up online the first time it runs a downloaded one. The installer and the node's own update download
  in a way that doesn't need that check, so they work offline too.
- **No special rights.** The binaries ask for no entitlements: they don't load others' libraries, generate code or
  allow debugging. Starting other programs isn't restricted, so the node runs its plugins and tools as usual.

## Signing your own releases

A fork's release workflow builds without any of this: without the `CODESIGN_*` secrets, the macOS step warns and
leaves the binaries unsigned; with them and without the `APPLE_NOTARY_*` ones, it signs and warns that it didn't
notarise.

| Secret | What it is |
| --- | --- |
| `CODESIGN_CERTIFICATE` | A Developer ID Application certificate and its private key, exported as a `.p12` and base64-encoded |
| `CODESIGN_CERTIFICATE_PASSWORD` | The `.p12`'s password |
| `CODESIGN_IDENTITY` | The certificate's name: `Developer ID Application: <name> (<team ID>)` |
| `APPLE_NOTARY_KEY` | An App Store Connect API key (a Team Key with the Developer role), the `.p8` file's text |
| `APPLE_NOTARY_KEY_ID`, `APPLE_NOTARY_ISSUER_ID` | The two IDs App Store Connect shows beside the key |

Both come from a paid Apple Developer account. Only its Account Holder can create a Developer ID certificate
(developer.apple.com > Certificates; pick the G2 Sub-CA), and Apple lets you download the `.p8` once (App Store
Connect > Users and Access > Integrations). Keep both in a password manager and set the secrets straight from it, so
they never sit in a file or a shell history:

```sh
<read the .p12 from the password manager> | base64 | gh secret set CODESIGN_CERTIFICATE --repo <owner>/<repo>
```

If you make the `.p12` with OpenSSL 3, add `-legacy`: macOS's keychain can't import its default format. To try new
credentials before a tag, run `scripts/release/sign-macos.sh <folder> fleetlayer fleetlayer-node` on a Mac with the
same variables set, against a folder of built binaries. It uses a temporary keychain and removes it afterwards.

What to keep in mind:

- **Your releases are different programs to macOS.** Your Developer ID is a different team, so someone who moves
  between your builds and the official ones is asked for each permission again.
- **Never change an identifier.** It's half of what macOS stores with a permission, so renaming one means everyone is
  asked again. A new binary gets its identifier from the rule in `sign-macos.sh`.
- **Signatures outlive the certificate.** They're timestamped, so a release signed before the certificate expires
  stays valid. After it expires, the signing step fails until the secrets hold a new certificate, and a new certificate
  from the same team keeps everyone's permissions.
