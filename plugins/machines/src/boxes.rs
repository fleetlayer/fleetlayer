//! What runs on a box: the cloud-init it boots with, and the scripts the provisioner runs over SSH at each step.
//!
//! cloud-init holds no Fleetlayer credential. It makes two users: `fl-admin` (the provisioner's SSH key, passwordless
//! sudo, the only user SSH lets in) and the agent user (the node and its sessions run as it, no sudo, no SSH). It
//! installs the SSH host key the provisioner made, so the first connection is checked (no trust on first use), turns
//! root and password logins off, and hardens what a snapshot will hold: no swap, the journal in memory, discard on.
//! Fleetlayer itself, the node's key, its node.yaml and its join token arrive later, each over its own SSH command.

use serde_json::Value;

/// cloud-init for a new box. A box reached through a tunnel (`reach: tunnel`) lets SSH make the one remote forward
/// the tunnel needs, to its own loopback; any other box allows no forwarding at all.
pub fn cloud_init(user: &str, admin_key: &str, host_private: &str, host_public: &str, tunnel: bool) -> String {
    let forwarding = if tunnel {
        format!("AllowTcpForwarding remote\n      PermitListen 127.0.0.1:{}", crate::tunnel::BOX_PORT)
    } else {
        "AllowTcpForwarding no".to_string()
    };
    let host_private: String = host_private.trim_end().lines().map(|l| format!("    {l}\n")).collect();
    format!(
        r#"#cloud-config
users:
  - name: {admin}
    shell: /bin/bash
    lock_passwd: true
    sudo: "ALL=(ALL) NOPASSWD:ALL"
    ssh_authorized_keys:
      - {admin_key}
  - name: {user}
    shell: /bin/bash
    lock_passwd: true
disable_root: true
ssh_pwauth: false
ssh_deletekeys: true
ssh_keys:
  ed25519_private: |
{host_private}  ed25519_public: {host_public}
write_files:
  - path: /etc/ssh/sshd_config.d/10-fleetlayer.conf
    content: |
      PermitRootLogin no
      PasswordAuthentication no
      KbdInteractiveAuthentication no
      AllowUsers {admin}
      AllowAgentForwarding no
      {forwarding}
  - path: /etc/cloud/cloud.cfg.d/99-fleetlayer.cfg
    content: |
      # A server made from this box's snapshot keeps its host key: the provisioner has it pinned.
      ssh_deletekeys: false
      ssh_genkeytypes: []
  - path: /etc/systemd/journald.conf.d/10-fleetlayer.conf
    content: |
      [Journal]
      Storage=volatile
runcmd:
  - [loginctl, enable-linger, {user}]
  - [swapoff, -a]
  - [sed, -i, '/\sswap\s/d', /etc/fstab]
  - [systemctl, enable, --now, fstrim.timer]
  - [systemctl, restart, ssh]
"#,
        admin = crate::transport::ADMIN,
    )
}

/// Wait for cloud-init to finish (a box) or nothing (a local folder).
pub const WAIT_BOOT: &str = r#"
if command -v cloud-init >/dev/null 2>&1 && [ -n "$FL_ROOT" ]; then
  $FL_ROOT cloud-init status --wait >/dev/null || { $FL_ROOT cloud-init status --long >&2; exit 1; }
fi
echo booted
"#;

/// Make the box's own SSH host key beside the one from the user data, and print its public half: the key that sat in
/// the provider's copy of the user data stops mattering once [`SWAP_HOST_KEY`] puts this one in its place. Run again,
/// it prints the same key, so a retry after a dropped connection pins the same thing. Also keeps cloud-init from
/// making new host keys on a server made from this box's snapshot.
pub const NEW_HOST_KEY: &str = r#"
if [ -n "$FL_ROOT" ]; then
  $FL_ROOT mkdir -p /etc/cloud/cloud.cfg.d
  printf 'ssh_deletekeys: false\nssh_genkeytypes: []\n' | $FL_ROOT tee /etc/cloud/cloud.cfg.d/99-fleetlayer.cfg >/dev/null
  if ! $FL_ROOT test -f /etc/ssh/fleetlayer_new_host_key; then
    $FL_ROOT ssh-keygen -q -t ed25519 -N '' -f /etc/ssh/fleetlayer_new_host_key
  fi
  $FL_ROOT cat /etc/ssh/fleetlayer_new_host_key.pub
else
  echo "local"
fi
"#;

/// Put the key [`NEW_HOST_KEY`] made in place of every host key, and reload sshd. The provisioner pins both keys
/// before this runs, so it may be run again after a dropped connection.
pub const SWAP_HOST_KEY: &str = r#"
if [ -n "$FL_ROOT" ] && $FL_ROOT test -f /etc/ssh/fleetlayer_new_host_key; then
  $FL_ROOT find /etc/ssh -maxdepth 1 -name 'ssh_host_*' -delete
  $FL_ROOT mv /etc/ssh/fleetlayer_new_host_key /etc/ssh/ssh_host_ed25519_key
  $FL_ROOT mv /etc/ssh/fleetlayer_new_host_key.pub /etc/ssh/ssh_host_ed25519_key.pub
  ($FL_ROOT systemctl reload ssh || $FL_ROOT systemctl reload sshd) >/dev/null 2>&1 &
fi
echo swapped
"#;

/// Install Fleetlayer from a release tarball on standard input, as the agent user, the way install.sh lays it out
/// (`~/.local/lib/fleetlayer/versions/<version>/`, each binary copied beside the live one and renamed over it,
/// symlinks in `~/.local/bin`).
pub const INSTALL: &str = r#"
tmp=$($FL_AS mktemp -d)
$FL_AS tar -xzf - -C "$tmp"
$FL_AS bash -c '
set -eu
tmp=$1
src=$(find "$tmp" -maxdepth 2 -name fleetlayer-node -type f -printf "%h\n" | head -1)
[ -n "$src" ] || { echo "the tarball has no fleetlayer-node" >&2; exit 1; }
version=$(basename "$src")
lib="$HOME/.local/lib/fleetlayer"
mkdir -p "$lib/versions" "$HOME/.local/bin"
rm -rf "$lib/versions/$version"
mv "$src" "$lib/versions/$version"
for f in "$lib/versions/$version"/fleetlayer*; do
  b=$(basename "$f")
  [ -f "$f" ] || continue
  cp -p "$f" "$lib/.$b.new" && mv -f "$lib/.$b.new" "$lib/$b"
  ln -sfn "$lib/$b" "$HOME/.local/bin/$b"
done
if [ -d "$lib/versions/$version/skills" ]; then rm -rf "$lib/skills"; cp -R "$lib/versions/$version/skills" "$lib/skills"; fi
printf "%s\n" "$version" > "$lib/VERSION"
rm -rf "$tmp"
echo "$version"
' _ "$tmp" > "$tmp.version" || { rm -f "$tmp.version"; exit 1; }
version=$(tail -1 "$tmp.version"); rm -f "$tmp.version"
# A copy the agents' user can't replace, for the pause's scan (from the release just unpacked, before any agent runs).
if [ -n "$FL_ROOT" ]; then
  $FL_ROOT install -D -o root -g root -m 755 "$FL_HOME/.local/lib/fleetlayer/versions/$version/fleetlayer" /usr/local/lib/fleetlayer/fleetlayer
fi
echo "$version"
"#;

/// Write standard input to a file of the agent user's (mode 0600, renamed into place). `$1` is its path under the
/// user's home.
pub fn write_file(rel: &str) -> String {
    let rel = rel.trim_start_matches("~/").replace('\'', "");
    format!(
        r#"
$FL_AS bash -c 'set -eu; umask 077; f="$HOME/{rel}"; mkdir -p "$(dirname "$f")"; cat > "$f.tmp"; mv "$f.tmp" "$f"'
"#
    )
}

/// Start the node: its user service on a box (lingering, so it runs with nobody logged in), or a process in the
/// folder locally.
pub const START_NODE: &str = r#"
if [ -n "$FL_ROOT" ]; then
  uid=$(id -u "$FL_USER")
  $FL_AS env XDG_RUNTIME_DIR=/run/user/$uid "$FL_HOME/.local/bin/fleetlayer-node" install >/dev/null
else
  nohup "$FL_HOME/.local/bin/fleetlayer-node" run >"$FL_HOME/node.log" 2>&1 &
  echo $! > "$FL_HOME/node.pid"
fi
echo started
"#;

/// Stop the node.
pub const STOP_NODE: &str = r#"
if [ -n "$FL_ROOT" ]; then
  uid=$(id -u "$FL_USER")
  $FL_AS env XDG_RUNTIME_DIR=/run/user/$uid systemctl --user stop fleetlayer-node.service fleetlayer-keeper.service 2>/dev/null || true
elif [ -f "$FL_HOME/node.pid" ]; then
  kill "$(cat "$FL_HOME/node.pid")" 2>/dev/null || true
  rm -f "$FL_HOME/node.pid"
fi
echo stopped
"#;

/// Look for delivered secrets left in files (the node's own registry, by reference, never values): exit 1 and name
/// them when any are found. Runs while the node is still up.
pub const SCAN: &str = r#"
dirs="$FL_HOME"
for d in /tmp /var/tmp; do [ -d "$d" ] && dirs="$dirs $d"; done
bin=/usr/local/lib/fleetlayer/fleetlayer
[ -x "$bin" ] || bin="$FL_HOME/.local/bin/fleetlayer"
$FL_AS "$bin" secrets scrub --check $dirs
"#;

/// The keys the node makes itself on the box, each kept sealed by the provisioner across a pause as `(what, file)`:
/// its post-quantum key, and its sign key, which the plane pins too (sc-10329: left on the box, it stayed in the
/// snapshot, and a box that came back without it was refused).
pub const NODE_MADE_KEYS: [(&str, &str); 2] = [("pq", "node-pq-key"), ("sign", "node-sign-key")];

/// Print one of the node's own keys (base64; an empty line when it has none), leaving it in place: the provisioner
/// seals it before [`wipe_keys`] removes it, so a retry finds it still there.
pub fn read_key(file: &str) -> String {
    format!(
        r#"
$FL_AS bash -c 'f="$HOME/.config/fleetlayer/{file}"; if [ -f "$f" ]; then base64 -w0 "$f"; fi; echo'
"#
    )
}

/// Remove one of the node's own keys the disk may still hold (a snapshot whose wipe was skipped), so the node makes a
/// new one.
pub fn forget_key(file: &str) -> String {
    format!(
        r#"
set -e
$FL_ROOT rm -f -- "$FL_HOME/.config/fleetlayer/{file}"
echo forgotten
"#
    )
}

/// Wipe the node's keys and token from the box before its snapshot, and trim the disk so deleted blocks aren't in it.
/// As root, so nothing the agents' user does to its files (a read-only folder, a full disk of its own) can stop it;
/// `rm`, since `shred` means nothing on a copy-on-write or trimmed disk and the trim takes the blocks anyway.
/// The provisioner keeps the classical key sealed since the machine was made, and the post-quantum one from
/// [`read_key`].
pub fn wipe_keys(token_rel: &str) -> String {
    let token_rel = token_rel.trim_start_matches("~/").replace('\'', "");
    format!(
        r#"
set -e
d="$FL_HOME/.config/fleetlayer"
$FL_ROOT rm -f -- "$d/node-key" "$d/node-pq-key" "$d/node-sign-key" "$FL_HOME/{token_rel}"
set +e
if [ -n "$FL_ROOT" ]; then $FL_ROOT fstrim -a >/dev/null 2>&1 || true; sync; fi
echo wiped
"#
    )
}

/// The node.yaml a box gets: the profile's template with `{name}` filled in, and the node's name set. Answers the
/// text, the control plane's link URL and the token file (relative to the user's home), which the template must set.
pub fn node_yaml(template: &str, name: &str, link: Option<&str>) -> Result<(String, String, String), String> {
    let text = template.replace("{name}", name);
    let mut v: Value = yaml_serde::from_str(&text).map_err(|e| format!("the node template: {e}"))?;
    let url = v["control"]["url"].as_str().ok_or("the node template sets no control.url")?.to_string();
    let token = v["control"]["token_file"].as_str().ok_or("the node template sets no control.token_file")?.to_string();
    if !token.starts_with("~/") {
        return Err(format!("control.token_file {token:?} must be under the box user's home (~/...)"));
    }
    if v["name"].as_str().is_some_and(|n| n != name) {
        return Err(format!(
            "the node template names the node {:?}: use name: \"{{name}}\" or leave it out",
            v["name"]
        ));
    }
    v["name"] = Value::String(name.to_string());
    if let Some(link) = link {
        v["control"]["url"] = Value::String(link.to_string());
    }
    let out = yaml_serde::to_string(&v).map_err(|e| e.to_string())?;
    Ok((out, url, token))
}

/// Make an ed25519 SSH key pair with ssh-keygen: (private, public). In a fresh private directory of its own.
pub async fn ssh_keypair(comment: &str) -> anyhow::Result<(String, String)> {
    let dir = tempfile::Builder::new().prefix("fl-machines-").tempdir()?;
    let key = dir.path().join("k");
    let out = tokio::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", comment, "-f"])
        .arg(&key)
        .output()
        .await?;
    anyhow::ensure!(out.status.success(), "ssh-keygen failed: {}", String::from_utf8_lossy(&out.stderr));
    Ok((std::fs::read_to_string(&key)?, std::fs::read_to_string(key.with_extension("pub"))?.trim().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_init_holds_no_fleetlayer_credential_and_locks_ssh_down() {
        let c = cloud_init(
            "agent",
            "ssh-ed25519 AAAAadmin prov",
            "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----\n",
            "ssh-ed25519 AAAAhost",
            false,
        );
        let v: Value = yaml_serde::from_str(&c).unwrap();
        assert_eq!(v["users"][0]["name"], "fl-admin");
        assert_eq!(v["users"][1]["name"], "agent");
        assert!(v["users"][1].get("sudo").is_none(), "the agents' user has no sudo");
        assert!(v["ssh_keys"]["ed25519_private"].as_str().unwrap().contains("abc\n"));
        assert!(c.contains("AllowUsers fl-admin") && c.contains("PermitRootLogin no"));
        assert!(c.contains("AllowTcpForwarding no"));
        assert!(c.contains("ssh_deletekeys: false"), "a resumed server keeps its host key");
        assert!(!c.contains("flj_") && !c.contains("AGE-SECRET-KEY"));
        assert!(c.starts_with("#cloud-config\n"));
        let t = cloud_init("agent", "ssh-ed25519 AAAAadmin prov", "k\n", "ssh-ed25519 AAAAhost", true);
        assert!(t.contains("AllowTcpForwarding remote\n      PermitListen 127.0.0.1:47100\n"), "{t}");
        let v: Value = yaml_serde::from_str(&t).unwrap();
        assert!(v["write_files"][0]["content"].as_str().unwrap().contains("PermitListen 127.0.0.1:47100"));
    }

    #[test]
    fn the_node_template_is_filled_and_checked() {
        let t =
            "control:\n  url: wss://c.example/v1/link\n  token_file: ~/.config/fleetlayer/node-token\nplugins: []\n";
        let (y, url, tok) = node_yaml(t, "build-1", None).unwrap();
        assert!(y.contains("name: build-1"), "{y}");
        assert_eq!((url.as_str(), tok.as_str()), ("wss://c.example/v1/link", "~/.config/fleetlayer/node-token"));
        assert!(node_yaml("plugins: []\n", "b", None).is_err());
        assert!(node_yaml(&t.replace("~/.config", "/etc"), "b", None).unwrap_err().contains("home"));
        assert!(node_yaml(&format!("name: other\n{t}"), "b", None).unwrap_err().contains("{name}"));
        assert!(node_yaml(&format!("name: \"{{name}}\"\n{t}"), "b", None).is_ok());
        let (y, url, _) = node_yaml(t, "b", Some("ws://127.0.0.1:47100/v1/link")).unwrap();
        assert!(y.contains("ws://127.0.0.1:47100/v1/link") && url == "wss://c.example/v1/link", "{y}");
    }

    #[test]
    fn paths_in_scripts_cant_break_out_of_their_quotes() {
        assert!(!write_file("~/a'b").contains("a'b"));
        assert!(!wipe_keys("~/x'y").contains("x'y"));
    }
}
