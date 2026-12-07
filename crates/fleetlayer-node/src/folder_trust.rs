//! Getting a folder ready for a harness before a session starts there (`_fleetlayer.dev/harness/prepare`): the harness
//! plugins mark it trusted, so the agent doesn't wait at a trust question nobody is watching, and take that back if
//! the session doesn't open. A start a control plane the node doesn't trust asked for (`control.untrusted`) only asks
//! whether the folder is trusted already, and is refused where it isn't (sc-10787): trusting a folder that plane
//! picked would load the folder's hooks and MCP servers, now and in every later session there. It fails closed: at
//! least one harness plugin must say it trusts the folder, and the folder and every folder above it must be ones only
//! this node's user (or root) can write to, so nobody else on the machine can plant a harness's project config there
//! ([`safe_folder`]).

use std::time::Duration;

use fleetlayer_protocol::ext::{self, HarnessPrepare};
use fleetlayer_protocol::rpc::RpcError;
use serde_json::Value;

use crate::Node;

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// Ask the harness plugins for this harness to get the folder ready. The answer names the plugins that added
/// something for it (`{"added": true}`), the only ones asked to take it back if the session doesn't open: a folder
/// already trusted (a session running there, the person's own trust) is never taken back.
pub async fn prepare(node: &Node, harness: &str, cwd: &str) -> Result<Vec<String>, RpcError> {
    let mut added = vec![];
    for p in &node.plugins {
        let Some(role) = p.roles().await.harness else { continue };
        if !role.prepare || !role.harnesses.iter().any(|h| h == harness) {
            continue;
        }
        let failed = |why: String| RpcError::refused(format!("getting {cwd} ready for {harness}: {why}"));
        let result = match p.peer().await {
            None => Err(RpcError::refused(format!("{} isn't running, so the folder can't be got ready", p.name()))),
            Some(peer) => {
                let req = HarnessPrepare { harness: harness.into(), cwd: cwd.into(), undo: false, check: false };
                peer.request_within::<_, Value>(ext::method::HARNESS_PREPARE, &req, secs(10))
                    .await
                    .map_err(|e| failed(e.message))
            }
        };
        match result {
            Ok(v) if v["added"] == true => added.push(p.name().to_string()),
            Ok(_) => {}
            Err(e) => {
                unprepare(node, &added, harness, cwd).await;
                return Err(e);
            }
        }
    }
    Ok(added)
}

/// Refused unless the folder is one only this node's user can write ([`safe_folder`]), at least one harness plugin
/// speaks for this harness, and every one of them says it already trusts the folder. Asks only (`check`): nothing is
/// written.
pub async fn already_trusted(node: &Node, harness: &str, cwd: &str) -> Result<(), RpcError> {
    const WHAT: &str = "a session start in a folder the agent doesn't trust yet";
    let uid = nix::unistd::getuid().as_raw();
    safe_folder(std::path::Path::new(cwd), &node.home, uid).map_err(|why| crate::hosted::refuse(node, WHAT, &why))?;
    let mut vouched = false;
    for p in &node.plugins {
        let Some(role) = p.roles().await.harness else { continue };
        if !role.prepare || !role.harnesses.iter().any(|h| h == harness) {
            continue;
        }
        let answer = match p.peer().await {
            None => Err(format!("{} isn't running to say whether it trusts the folder", p.name())),
            Some(peer) => {
                let req = HarnessPrepare { harness: harness.into(), cwd: cwd.into(), undo: false, check: true };
                peer.request_within::<_, Value>(ext::method::HARNESS_PREPARE, &req, secs(10))
                    .await
                    .map_err(|e| format!("{} couldn't say whether it trusts the folder: {}", p.name(), e.message))
            }
        };
        let why = match answer {
            Ok(v) if v["trusted"] == true => {
                vouched = true;
                continue;
            }
            Ok(_) => format!(
                "{harness} doesn't trust {cwd} on this machine yet, and the node trusts no folder a start from its \
                 control plane names (start a session there on the machine itself once, to trust it)"
            ),
            Err(e) => e,
        };
        return Err(crate::hosted::refuse(node, WHAT, &why));
    }
    if !vouched {
        let why = format!("no harness plugin here can say whether {harness} trusts {cwd}, so the node can't tell");
        return Err(crate::hosted::refuse(node, WHAT, &why));
    }
    Ok(())
}

/// Whether `dir` and every folder above it (up to the home folder, or to `/` outside it) are writable only by `uid`
/// or root: owned by one of them and writable by neither group nor others. Another user who could write one could
/// plant a harness's project config (`.claude/`, `opencode.json`) or swap the folder for one of theirs.
pub fn safe_folder(dir: &std::path::Path, home: &std::path::Path, uid: u32) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let dir = dir.canonicalize().map_err(|e| format!("{}: {e}", dir.display()))?;
    let home = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
    for d in dir.ancestors() {
        let m = std::fs::metadata(d).map_err(|e| format!("{}: {e}", d.display()))?;
        if m.uid() != uid && m.uid() != 0 {
            return Err(format!("{} belongs to another user, who could plant a project's agent settings there", d.display()));
        }
        if m.mode() & 0o022 != 0 {
            return Err(format!(
                "{} can be written by other users, who could plant a project's agent settings there",
                d.display()
            ));
        }
        if d == home {
            break;
        }
    }
    Ok(())
}

/// Take back what `prepare` added for the folder, in the plugins that said they added something.
pub async fn unprepare(node: &Node, plugins: &[String], harness: &str, cwd: &str) {
    for name in plugins {
        let Some(peer) = (match node.plugin(name) {
            Some(p) => p.peer().await,
            None => None,
        }) else {
            continue;
        };
        let req = HarnessPrepare { harness: harness.into(), cwd: cwd.into(), undo: true, check: false };
        if let Err(e) = peer.request_within::<_, Value>(ext::method::HARNESS_PREPARE, &req, secs(10)).await {
            tracing::warn!("{name} couldn't take back the trust of {cwd} after a failed start: {}", e.message);
        }
    }
}


#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use fleetlayer_plugin::{Handler, Peer};
    use fleetlayer_protocol::ext::{HarnessRole, Roles};
    use serde_json::json;

    use super::*;
    use crate::plugins::PluginHandle;

    /// A harness plugin that trusts the folders it's told, and keeps every prepare it's asked.
    struct Harness {
        trusted: Vec<String>,
        asked: Arc<Mutex<Vec<HarnessPrepare>>>,
    }

    #[async_trait]
    impl Handler for Harness {
        async fn request(&self, _peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
            assert_eq!(method, ext::method::HARNESS_PREPARE);
            let r: HarnessPrepare = serde_json::from_value(p).unwrap();
            self.asked.lock().unwrap().push(r.clone());
            Ok(match r.check {
                true => json!({"trusted": self.trusted.contains(&r.cwd)}),
                false => json!({"added": true}),
            })
        }
    }

    fn harness(trusted: &[&str]) -> (Arc<PluginHandle>, Arc<Mutex<Vec<HarnessPrepare>>>) {
        let asked = Arc::new(Mutex::new(vec![]));
        let h = Arc::new(Harness { trusted: trusted.iter().map(|s| s.to_string()).collect(), asked: asked.clone() });
        let (a_tx, a_rx) = tokio::sync::mpsc::channel(16);
        let (b_tx, b_rx) = tokio::sync::mpsc::channel(16);
        let (to_plugin, _) = fleetlayer_plugin::connect_frames(a_rx, b_tx, h.clone());
        let (_plugin_side, _) = fleetlayer_plugin::connect_frames(b_rx, a_tx, h);
        let role = HarnessRole { harnesses: vec!["claude".into()], prepare: true, ..Default::default() };
        (PluginHandle::running_for_test("claude-code", Roles { harness: Some(role), ..Roles::default() }, to_plugin), asked)
    }

    fn folder(base: &std::path::Path, name: &str, mode: u32) -> String {
        use std::os::unix::fs::PermissionsExt;
        let p = base.join(name);
        std::fs::create_dir_all(&p).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
        p.to_string_lossy().into_owned()
    }

    /// A start an untrusted plane asks for only asks whether the folder is trusted, writes nothing, and is refused
    /// where it isn't, with the refusal in the node's health. It fails closed: a harness no plugin speaks for, and a
    /// folder another user could write, are refused too.
    #[tokio::test]
    async fn an_untrusted_planes_start_never_trusts_a_folder() {
        crate::test_watchdog::watch();
        let d = tempfile::tempdir().unwrap();
        let (mine, theirs) = (folder(d.path(), "mine", 0o755), folder(d.path(), "theirs", 0o755));
        let open = folder(d.path(), "open", 0o777);
        let (plugin, asked) = harness(&[mine.as_str(), open.as_str()]);
        let node = Node::for_test_with(d.path(), vec![plugin]);
        already_trusted(&node, "claude", &mine).await.unwrap();
        let e = already_trusted(&node, "claude", &theirs).await.unwrap_err();
        assert!(e.message.contains(&format!("claude doesn't trust {theirs} on this machine yet")), "{}", e.message);
        assert!(e.message.contains("control.untrusted"), "{}", e.message);
        assert!(crate::hosted::problems().iter().any(|p| p.contains("a folder the agent doesn't trust yet")));
        let e = already_trusted(&node, "codex", &mine).await.unwrap_err();
        assert!(e.message.contains("no harness plugin here can say whether codex trusts"), "{}", e.message);
        let e = already_trusted(&node, "claude", &open).await.unwrap_err();
        assert!(e.message.contains("can be written by other users"), "trusted, but others can write it: {}", e.message);
        assert!(asked.lock().unwrap().iter().all(|r| r.check && !r.undo), "only checks: {:?}", asked.lock().unwrap());
        // A start the node trusts its caller for gets the folder ready, as before.
        assert_eq!(prepare(&node, "claude", &theirs).await.unwrap(), ["claude-code"]);
        assert!(!asked.lock().unwrap().last().unwrap().check);
    }

    #[test]
    fn a_folder_is_safe_only_when_only_its_user_or_root_can_write_it_and_every_folder_above() {
        let d = tempfile::tempdir().unwrap();
        let uid = nix::unistd::getuid().as_raw();
        let home = d.path();
        let app = folder(home, "app/src", 0o755);
        std::fs::set_permissions(home.join("app"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        assert!(safe_folder(std::path::Path::new(&app), home, uid).is_ok());
        // Run as root (the build servers' containers), every folder is root's, which counts as safe.
        if uid != 0 {
            let e = safe_folder(std::path::Path::new(&app), home, uid + 1).unwrap_err();
            assert!(e.contains("belongs to another user"), "{e}");
        }
        std::fs::set_permissions(home.join("app"), std::os::unix::fs::PermissionsExt::from_mode(0o775)).unwrap();
        let e = safe_folder(std::path::Path::new(&app), home, uid).unwrap_err();
        assert!(e.contains("app can be written by other users"), "a parent group-writable: {e}");
        // Outside the home folder every folder up to / counts: /tmp is everyone's.
        let e = safe_folder(std::path::Path::new("/tmp"), std::path::Path::new("/nonexistent-home"), uid).unwrap_err();
        assert!(e.contains("/tmp"), "{e}");
        assert!(safe_folder(std::path::Path::new("/no/such/folder"), home, uid).is_err());
    }
}
