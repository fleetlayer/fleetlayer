#!/bin/sh
# Install Fleetlayer's binaries for this user from the latest GitHub release:
#   curl -fsSL https://fleetlayer.ai/install | sh
# They go into ~/.local/lib/fleetlayer/, with symlinks in ~/.local/bin, and each release is kept as it was unpacked
# in ~/.local/lib/fleetlayer/versions/<version>/ (the newest two). The binaries keep the same paths from one release
# to the next, which is what lets macOS keep the permissions you gave them (docs/releasing.md). A node installed this
# way updates itself from later releases, the same way. Set FLEETLAYER_VERSION=v0.2.0 to pick a release.
set -eu
repo=fleetlayer/fleetlayer
case "$(uname -s)-$(uname -m)" in
  Linux-x86_64) target=x86_64-unknown-linux-gnu ;;
  Linux-aarch64 | Linux-arm64) target=aarch64-unknown-linux-gnu ;;
  Darwin-arm64) target=aarch64-apple-darwin ;;
  Darwin-x86_64) target=x86_64-apple-darwin ;;
  *) echo "fleetlayer: no release is built for $(uname -s) $(uname -m)" >&2; exit 1 ;;
esac
version=${FLEETLAYER_VERSION:-$(curl -fsSL "https://api.github.com/repos/$repo/releases/latest" | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -1)}
[ -n "$version" ] || { echo "fleetlayer: couldn't find the latest release" >&2; exit 1; }
name="fleetlayer-$version-$target"
base="https://github.com/$repo/releases/download/$version"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
echo "Downloading $name..."
curl -fsSL -o "$tmp/$name.tar.gz" "$base/$name.tar.gz"
curl -fsSL -o "$tmp/SHA256SUMS" "$base/SHA256SUMS"
expected=$(awk -v f="$name.tar.gz" '$2 == f { print $1 }' "$tmp/SHA256SUMS")
if command -v sha256sum >/dev/null 2>&1; then actual=$(sha256sum "$tmp/$name.tar.gz" | cut -d' ' -f1)
else actual=$(shasum -a 256 "$tmp/$name.tar.gz" | cut -d' ' -f1); fi
[ -n "$expected" ] && [ "$actual" = "$expected" ] || { echo "fleetlayer: checksum mismatch for $name.tar.gz" >&2; exit 1; }
# A main build (main-<12 hex>, docs/releasing.md "Following main") is signed by the main build workflow on main, and
# its build.json (in SHA256SUMS) tells a node which build it runs.
main=""
case $version in
  main-*)
    echo "$version" | grep -Eqx 'main-[0-9a-f]{12}' || { echo "fleetlayer: not a main build's tag: $version" >&2; exit 1; }
    main=yes
    # Main builds are newer than any tarball anyone checked by hand: never install one on its checksum alone.
    command -v cosign >/dev/null 2>&1 ||
      { echo "fleetlayer: installing a main build needs cosign on PATH, to check its signature (https://docs.sigstore.dev/cosign/system_config/installation/)" >&2; exit 1; }
    curl -fsSL -o "$tmp/build.json" "$base/build.json"
    expected=$(awk '$2 == "build.json" { print $1 }' "$tmp/SHA256SUMS")
    if command -v sha256sum >/dev/null 2>&1; then actual=$(sha256sum "$tmp/build.json" | cut -d' ' -f1)
    else actual=$(shasum -a 256 "$tmp/build.json" | cut -d' ' -f1); fi
    [ -n "$expected" ] && [ "$actual" = "$expected" ] || { echo "fleetlayer: build.json doesn't match SHA256SUMS" >&2; exit 1; }
    grep -q "\"tag\": *\"$version\"" "$tmp/build.json" || { echo "fleetlayer: build.json isn't $version's" >&2; exit 1; }
    ;;
esac
# With cosign installed, SHA256SUMS must carry the release workflow's signature for this tag (a main build's: the main
# build workflow's). Every release after v0.4.27 has one (SHA256SUMS.sigstore.json); an older release installs on its
# checksum alone, with a note.
if command -v cosign >/dev/null 2>&1; then
  if [ -n "$main" ]; then
    signed=yes identity="https://github.com/$repo/.github/workflows/main-build.yml@refs/heads/main"
    trigger=workflow_run ref=refs/heads/main
  else
    signed=$(echo "${version#v}" | awk -F'[.-]' '{ print ($1 * 1000000 + $2 * 1000 + $3 > 4027) ? "yes" : "" }')
    identity="https://github.com/$repo/.github/workflows/release.yml@refs/tags/$version"
    trigger=push ref=refs/tags/$version
  fi
  if [ -n "$signed" ]; then
    curl -fsSL -o "$tmp/SHA256SUMS.sigstore.json" "$base/SHA256SUMS.sigstore.json" ||
      { echo "fleetlayer: couldn't download $version's signature, SHA256SUMS.sigstore.json" >&2; exit 1; }
    cosign verify-blob --bundle "$tmp/SHA256SUMS.sigstore.json" "$tmp/SHA256SUMS" \
      --certificate-identity "$identity" --certificate-github-workflow-repository "$repo" \
      --certificate-github-workflow-trigger "$trigger" --certificate-github-workflow-ref "$ref" \
      --certificate-oidc-issuer https://token.actions.githubusercontent.com >/dev/null 2>"$tmp/cosign.err" ||
      { cat "$tmp/cosign.err" >&2; echo "fleetlayer: $version's SHA256SUMS doesn't carry $repo's workflow signature (cosign's answer above)" >&2; exit 1; }
    echo "Signature checked: built by $repo's ${identity##*/workflows/} for $version."
  else
    echo "fleetlayer: $version was released before signing began; checked against SHA256SUMS only." >&2
  fi
fi
tar -xzf "$tmp/$name.tar.gz" -C "$tmp"
lib="$HOME/.local/lib/fleetlayer"
binaries="fleetlayer fleetlayer-node fleetlayer-herdr fleetlayer-herdr-core fleetlayer-rex fleetlayer-orca fleetlayer-t3code fleetlayer-tmux fleetlayer-claude-code fleetlayer-harness fleetlayer-acp fleetlayer-inbox fleetlayer-summaries fleetlayer-file-sync fleetlayer-ai-auth fleetlayer-claude-accounts fleetlayer-pages fleetlayer-control fleetlayer-gateway fleetlayer-signin fleetlayer-shared-folders fleetlayer-scheduler fleetlayer-leases fleetlayer-machines fleetlayer-presence fleetlayer-questions fleetlayer-mail fleetlayer-plane-signer fleetlayer-capacity fleetlayer-spend fleetlayer-cookies fleetlayer-1password fleetlayer-egress fleetlayer-herdr-fleet fleetlayer-dashboard fleetlayer-matrix fleetlayer-slack fleetlayer-approve-mac fleetlayer-cells fleetlayer-sync-server"
mkdir -p "$lib/versions" "$HOME/.local/bin"
# A node's update left half done is replaced by this install: its journal and staged files go, or the node would
# finish that older update over this one when it next starts.
rm -f "${lib:?}/.activating" "${lib:?}/.activating.new" "${lib:?}"/.fleetlayer*.new
rm -rf "${lib:?}/.skills.new" "${lib:?}/.skills.old"
# A build the node put on trial isn't the live one after this install: the trial goes, or the node would roll back over it.
rm -f "${lib:?}/.trial"
[ -f "$tmp/$name/fleetlayer-node" ] || { echo "fleetlayer: $name.tar.gz has no fleetlayer-node" >&2; exit 1; }
rm -rf "${lib:?}/versions/$version"
mv "$tmp/$name" "$lib/versions/$version"
# Each binary is copied beside the live one and renamed over it: the path never changes and no file is half-written.
for b in $binaries; do
  # This script may be newer than the release it installs: a binary the release doesn't have yet is skipped.
  [ -f "$lib/versions/$version/$b" ] || continue
  cp -p "$lib/versions/$version/$b" "$lib/.$b.new"
  mv -f "$lib/.$b.new" "$lib/$b"
  ln -sfn "$lib/$b" "$HOME/.local/bin/$b"
done
rm -rf "${lib:?}/.skills.new" "${lib:?}/.skills.old"
if [ -d "$lib/versions/$version/skills" ]; then cp -R "$lib/versions/$version/skills" "$lib/.skills.new"; fi
if [ -e "$lib/skills" ]; then mv "$lib/skills" "$lib/.skills.old"; fi
if [ -d "$lib/.skills.new" ]; then mv "$lib/.skills.new" "$lib/skills"; fi
rm -rf "$lib/.skills.old"
printf '%s\n' "$version" > "$lib/.VERSION.new" && mv -f "$lib/.VERSION.new" "$lib/VERSION"
# The live main build's build.json, which the node's main channel compares against; none for a release.
if [ -n "$main" ]; then
  cp "$tmp/build.json" "$lib/versions/$version/build.json"
  cp "$tmp/build.json" "$lib/.build.json.new" && mv -f "$lib/.build.json.new" "$lib/build.json"
else
  rm -f "$lib/build.json"
fi
# Keep this release and the newest other one. (Release tags are plain names, so listing them with ls is safe.)
# shellcheck disable=SC2010
ls -1t "$lib/versions" | grep -vx "$version" | tail -n +2 | while IFS= read -r v; do rm -rf "${lib:?}/versions/$v"; done
echo "Installed Fleetlayer $version in $lib, linked from ~/.local/bin."
case ":$PATH:" in *":$HOME/.local/bin:"*) ;; *) echo "Add ~/.local/bin to your PATH, or open a new shell if your profile already adds it." ;; esac
echo "Next: run 'fleetlayer up' to start everything on this machine, or 'fleetlayer up --join <url> --token-file <file>'"
echo "to join a control plane elsewhere. https://fleetlayer.ai/docs/getting-started/ and the ten-minute walkthrough,"
echo "https://fleetlayer.ai/docs/walkthrough/, have the rest."
