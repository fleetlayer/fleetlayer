//! Getting a folder ready for a harness before a session starts there (`_fleetlayer.dev/harness/prepare`): the harness
//! plugins mark it trusted, so the agent doesn't wait at a trust question nobody is watching, and take that back if
//! the session doesn't open. A start a control plane the node doesn't trust asked for (`control.untrusted`) only asks
//! whether the folder is trusted already, and is refused where it isn't (sc-10787): trusting a folder that plane
//! picked would load the folder's hooks and MCP servers, now and in every later session there.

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

/// Refused unless every harness plugin that would get the folder ready for this harness says it already trusts it.
/// Asks only (`check`): nothing is written.
pub async fn already_trusted(node: &Node, harness: &str, cwd: &str) -> Result<(), RpcError> {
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
            Ok(v) if v["trusted"] == true => continue,
            Ok(_) => format!(
                "{harness} doesn't trust {cwd} on this machine yet, and the node trusts no folder a start from its \
                 control plane names (start a session there on the machine itself once, to trust it)"
            ),
            Err(e) => e,
        };
        return Err(crate::hosted::refuse(node, "a session start in a folder the agent doesn't trust yet", &why));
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

    /// A start an untrusted plane asks for only asks whether the folder is trusted, writes nothing, and is refused
    /// where it isn't, with the refusal in the node's health.
    #[tokio::test]
    async fn an_untrusted_planes_start_never_trusts_a_folder() {
        crate::test_watchdog::watch();
        let d = tempfile::tempdir().unwrap();
        let (plugin, asked) = harness(&["/srv/mine"]);
        let node = Node::for_test_with(d.path(), vec![plugin]);
        already_trusted(&node, "claude", "/srv/mine").await.unwrap();
        let e = already_trusted(&node, "claude", "/srv/theirs").await.unwrap_err();
        assert!(e.message.contains("claude doesn't trust /srv/theirs on this machine yet"), "{}", e.message);
        assert!(e.message.contains("control.untrusted"), "{}", e.message);
        assert!(crate::hosted::problems().iter().any(|p| p.contains("a folder the agent doesn't trust yet")));
        assert!(already_trusted(&node, "codex", "/srv/theirs").await.is_ok(), "no plugin prepares codex folders");
        assert!(asked.lock().unwrap().iter().all(|r| r.check && !r.undo), "only checks: {:?}", asked.lock().unwrap());
        // A start the node trusts its caller for gets the folder ready, as before.
        assert_eq!(prepare(&node, "claude", "/srv/theirs").await.unwrap(), ["claude-code"]);
        assert!(!asked.lock().unwrap().last().unwrap().check);
    }
}
