//! The plane's card, asked for by the control plane (federation stage 1): passed to the plugin it names, only one
//! granted `plane.sign` by name in node.yaml (a `"*"` grant doesn't count).

use std::time::Duration;

use fleetlayer_protocol::ext;
use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;
use serde_json::Value;

use crate::Node;

pub async fn card(node: &Node, req: l::PlaneCard) -> Result<Value, RpcError> {
    ask(node, &req.plugin, ext::method::PLANE_CARD, serde_json::json!({})).await
}

/// Make the plane's keys, in a signer waiting for its owner, around the recovery key's public half.
pub async fn init(node: &Node, req: l::PlaneInit) -> Result<Value, RpcError> {
    ask(node, &req.plugin, ext::method::PLANE_INIT, serde_json::json!({"recoveryPublic": req.recovery_public})).await
}

/// The control plane's key for one kind of data it keeps sealed at rest, from the same plugin under the same grant.
pub async fn storage_key(node: &Node, req: l::PlaneStorageKey) -> Result<Value, RpcError> {
    let p = serde_json::json!({"purpose": req.purpose, "to": req.to});
    ask(node, &req.plugin, ext::method::PLANE_STORAGE_KEY, p).await
}

/// One step of a join (federation stage 2), passed as is to the same plugin under the same grant.
pub async fn join(node: &Node, req: l::PlaneJoin) -> Result<Value, RpcError> {
    ask(node, &req.plugin, ext::method::PLANE_JOIN, req.step).await
}

/// A link proof, from the same plugin under the same grant; the signer refuses a plane nobody confirmed on it.
pub async fn link_proof(node: &Node, req: l::PlaneLinkProof) -> Result<Value, RpcError> {
    let p = serde_json::json!({"peer": req.peer, "role": req.role, "transcript": req.transcript});
    ask(node, &req.plugin, ext::method::PLANE_LINK_PROOF, p).await
}

/// The signer's own list of joined planes.
pub async fn peers(node: &Node, req: l::PlaneCard) -> Result<Value, RpcError> {
    ask(node, &req.plugin, ext::method::PLANE_PEERS, serde_json::json!({})).await
}

async fn ask(node: &Node, name: &str, method: &str, p: Value) -> Result<Value, RpcError> {
    let plugin = node.plugin(name).ok_or_else(|| RpcError::not_here(format!("plugin {name} isn't configured here")))?;
    if !plugin.config.grants.iter().any(|g| g == "plane.sign") {
        return Err(RpcError::refused(format!(
            "plane.sign isn't granted to plugin {name} in node.yaml (by name: \"*\" doesn't give it)"
        )));
    }
    let peer = plugin.peer().await.ok_or_else(|| RpcError::not_here(format!("plugin {name} isn't running")))?;
    peer.request_within(method, &p, Duration::from_secs(10)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PluginConfig;
    use crate::plugins::PluginHandle;

    #[tokio::test]
    async fn only_a_plugin_granted_plane_sign_by_name_is_asked() {
        crate::test_watchdog::watch();
        let d = tempfile::tempdir().unwrap();
        let plugin = |name: &str, grants: Vec<String>| {
            PluginHandle::new(PluginConfig {
                name: name.into(),
                command: "test".into(),
                args: vec![],
                config: Value::Null,
                grants,
                enabled: true,
            })
        };
        let node = Node::for_test_with(
            d.path(),
            vec![plugin("none", vec![]), plugin("star", vec!["*".into()]), plugin("named", vec!["plane.sign".into()])],
        );
        for p in ["none", "star"] {
            let e = card(&node, l::PlaneCard { plugin: p.into() }).await.unwrap_err();
            assert!(e.message.contains("plane.sign isn't granted"), "{p}: {}", e.message);
        }
        // Granted by name: asked (and here not running, so not found rather than refused).
        let e = card(&node, l::PlaneCard { plugin: "named".into() }).await.unwrap_err();
        assert!(e.message.contains("isn't running"), "{}", e.message);
        // A join proof goes through the same check.
        let jp =
            |p: &str| l::PlaneJoin { plugin: p.into(), step: serde_json::json!({"step": "begin", "peer": "fp_x"}) };
        assert!(join(&node, jp("star")).await.unwrap_err().message.contains("plane.sign isn't granted"));
        assert!(join(&node, jp("named")).await.unwrap_err().message.contains("isn't running"));
    }
}
