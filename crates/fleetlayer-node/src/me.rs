//! `fleetlayer me`: what a session may use. The node tells the control plane which tools and commands it shares
//! (`link/tools`: names, descriptions, folder names and parameters, never paths or programs), when it links and whenever an opt-in changes; the control plane
//! answers `link/me` for one of this node's sessions from that and the access policy, without asking anyone.

use std::path::Path;

use fleetlayer_plugin::Peer;
use fleetlayer_protocol::link::{self as l, FolderInfo, ToolInfo};

use crate::Node;
use crate::tools::ToolConfig;

/// What this node shares, as `link/tools` carries it.
pub async fn infos(node: &Node) -> Vec<ToolInfo> {
    let mut out = vec![];
    for t in &node.tools {
        out.push(info(t, crate::tools::network_refusal(node, t).await));
    }
    out
}

/// One tool as `link/tools` carries it.
pub fn info(t: &ToolConfig, not_offered: Option<String>) -> ToolInfo {
    ToolInfo {
        name: t.name.clone(),
        description: t.description.clone(),
        allow: t.allow.clone(),
        not_offered,
        folders: folders(t),
        sensitive: t.sensitive(),
        browser: t.is_browser(),
        warning: t.warning.clone().filter(|_| t.sensitive()),
    }
}

/// The folders of a `fleetlayer-shared-folders` tool, from its arguments: names and grants, never their paths.
pub fn folders(t: &ToolConfig) -> Vec<FolderInfo> {
    if Path::new(&t.command).file_name().is_none_or(|n| n != "fleetlayer-shared-folders") {
        return vec![];
    }
    let mut out: Vec<FolderInfo> = vec![];
    let mut args = t.args.iter();
    let mut grants: Vec<(String, String)> = vec![];
    while let Some(a) = args.next() {
        let (flag, value) = match a.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(v.to_string())),
            _ => (a.as_str(), None),
        };
        let mut value = || value.clone().or_else(|| args.next().cloned());
        match flag {
            "--folder" => {
                if let Some(v) = value()
                    && let Some((name, _path)) = v.split_once('=')
                {
                    out.push(FolderInfo { name: name.to_string(), ..Default::default() });
                }
            }
            "--upload" | "--delete" | "--trusted" => {
                if let Some(v) = value() {
                    grants.push((flag.to_string(), v));
                }
            }
            _ => {}
        }
    }
    for (flag, name) in grants {
        if let Some(f) = out.iter_mut().find(|f| f.name == name) {
            match flag.as_str() {
                "--upload" => f.upload = true,
                "--delete" => f.delete = true,
                _ => f.trusted = true,
            }
        }
    }
    out
}

/// Tells the control plane what this node shares, if it's linked (else it's sent when it links).
pub async fn announce(node: &Node) {
    if let Some(peer) = node.link.peer().await {
        announce_to(node, &peer).await;
    }
}

pub async fn announce_to(node: &Node, peer: &Peer) {
    let commands = node.commands.iter().map(|c| c.info()).collect();
    peer.notify(
        l::method::TOOLS,
        &l::Tools {
            tools: infos(node).await,
            commands,
            harnesses: offered_harnesses(node),
            presets: node
                .presets
                .iter()
                .map(|p| l::PresetInfo {
                    name: p.name.clone(),
                    harness: p.harness.clone(),
                    model: p.model.clone(),
                    effort: p.effort.clone(),
                })
                .collect(),
            host_user: host_user(),
            role: node.role.map(|_| "interviewer".to_string()),
        },
    );
}

/// The harnesses a start here may name, each with the models it may choose: node.yaml's `models:` for it, else
/// Fleetlayer's own list (Claude Code's aliases, which always mean its newest model of each kind).
fn offered_harnesses(node: &Node) -> Vec<l::HarnessInfo> {
    let mut list = node.registry.harnesses();
    for h in &mut list {
        h.models = match node.harnesses.get(&h.name).and_then(|c| c.models.clone()) {
            Some(models) => models,
            None => default_models(&h.name).iter().map(|m| m.to_string()).collect(),
        };
    }
    list
}

/// Fleetlayer's own model list for a harness: names its CLI takes whatever its version.
pub fn default_models(harness: &str) -> &'static [&'static str] {
    match harness {
        "claude" => &["opus", "fable", "sonnet", "haiku"],
        _ => &[],
    }
}

/// A Mac's hardware UUID (`IOPlatformUUID`), which a Mac has in place of `/etc/machine-id`.
fn platform_uuid() -> Option<String> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out =
        std::process::Command::new("/usr/sbin/ioreg").args(["-rd1", "-c", "IOPlatformExpertDevice"]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().find(|l| l.contains("\"IOPlatformUUID\""))?;
    let uuid = line.rsplit('"').nth(1)?.to_string();
    (!uuid.is_empty()).then_some(uuid)
}

/// A hash of this machine (its machine ID or a Mac's hardware UUID, or else its host name) and this process's Unix
/// user.
pub fn host_user() -> Option<String> {
    use sha2::Digest;
    let machine = ["/etc/machine-id", "/var/lib/dbus/machine-id"]
        .iter()
        .find_map(|p| std::fs::read_to_string(p).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()))
        .or_else(platform_uuid)
        .or_else(|| nix::unistd::gethostname().ok().map(|h| h.to_string_lossy().into_owned()))?;
    let uid = nix::unistd::getuid().as_raw();
    let mut h = sha2::Sha256::new();
    h.update(b"fleetlayer-host-user/1\0");
    h.update(machine.as_bytes());
    h.update(b"\0");
    h.update(uid.to_string().as_bytes());
    Some(hex::encode(&h.finalize()[..12]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(command: &str, args: &[&str]) -> ToolConfig {
        serde_json::from_value(serde_json::json!({
            "name": "shared-folders", "command": command, "args": args,
        }))
        .unwrap()
    }

    #[test]
    fn folders_are_named_with_their_grants_and_never_their_paths() {
        let t = tool(
            "/usr/local/bin/fleetlayer-shared-folders",
            &[
                "--folder",
                "screenshots=~/Screenshots",
                "--folder=downloads=/Users/x/Downloads",
                "--upload",
                "downloads",
                "--delete=downloads",
                "--trusted",
                "screenshots",
                "--upload",
                "nonesuch",
            ],
        );
        let f = folders(&t);
        assert_eq!(
            f,
            vec![
                FolderInfo { name: "screenshots".into(), trusted: true, ..Default::default() },
                FolderInfo { name: "downloads".into(), upload: true, delete: true, trusted: false },
            ]
        );
        assert!(!serde_json::to_string(&f).unwrap().contains("Users"));
    }

    /// A shared browser and folders that take uploads or deletions are sensitive unless the config says
    /// `sensitive: false`; anything else only when it says `sensitive: true`. `link/tools` carries the flag and the
    /// config's own warning (sc-9039).
    #[test]
    fn browsers_and_writable_folders_are_sensitive_unless_turned_off() {
        let browser = |extra: serde_json::Value| -> ToolConfig {
            let mut v = serde_json::json!({"name": "browser", "command": "/opt/homebrew/bin/node",
                "args": ["/x/node_modules/@playwright/mcp/cli.js", "--extension"]});
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            serde_json::from_value(v).unwrap()
        };
        assert!(browser(serde_json::json!({})).sensitive());
        assert!(!browser(serde_json::json!({"sensitive": false})).sensitive());
        let npx: ToolConfig = serde_json::from_value(serde_json::json!({"name": "b", "command": "npx",
            "args": ["@playwright/mcp@0.0.86"]}))
        .unwrap();
        assert!(npx.sensitive());
        let sf = "/usr/local/bin/fleetlayer-shared-folders";
        assert!(!tool(sf, &["--folder", "screenshots=~/S"]).sensitive(), "read only");
        assert!(tool(sf, &["--folder", "downloads=~/D", "--upload", "downloads"]).sensitive());
        assert!(tool(sf, &["--folder", "downloads=~/D", "--delete=downloads"]).sensitive());
        assert!(!tool("executor-mcp", &[]).sensitive());
        let mut bank = tool("bank-mcp", &[]);
        bank.sensitive = Some(true);
        bank.warning = Some("Moves sam's money.".into());
        assert!(bank.sensitive());

        let info = |t: &ToolConfig| info(t, None);
        let wire = serde_json::to_value(info(&bank)).unwrap();
        assert_eq!((wire["sensitive"].clone(), wire["warning"].clone()), (true.into(), "Moves sam's money.".into()));
        let back: ToolInfo = serde_json::from_value(wire).unwrap();
        assert!(back.sensitive && back.warning.as_deref() == Some("Moves sam's money."));
        let plain = serde_json::to_value(info(&tool("executor-mcp", &[]))).unwrap();
        assert!(plain.get("sensitive").is_none() && plain.get("warning").is_none(), "{plain}");
    }

    #[test]
    fn other_tools_have_no_folders() {
        assert!(folders(&tool("node", &["--folder", "a=b"])).is_empty());
    }
}
