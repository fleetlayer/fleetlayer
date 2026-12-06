//! A signed-in person's call to one of this node's plugins, passed on by the control plane (`link/plugin_call_serve`):
//! a person releasing a lease from the dashboard. Only the methods the plugin's `people` role lists reach it; the
//! plugin decides what the person may do. The person is the plane's word (it came over this node's link), never
//! anything a caller here sends.

use std::time::Duration;

use fleetlayer_protocol::ext::{self, PersonCall};
use fleetlayer_protocol::link::PluginCallServe;
use fleetlayer_protocol::rpc::RpcError;
use serde_json::Value;

use crate::Node;

/// How long a plugin has to answer a person's call.
const ANSWER_WITHIN: Duration = Duration::from_secs(20);

pub async fn serve(node: &Node, req: PluginCallServe) -> Result<Value, RpcError> {
    if !req.person.starts_with("person:") || req.person.len() <= "person:".len() {
        return Err(RpcError::invalid_params("a person's call names them as person:<handle>"));
    }
    let plugin = node
        .plugin(&req.plugin)
        .ok_or_else(|| RpcError::not_here(format!("{} has no plugin called {}", node.name, req.plugin)))?;
    let methods = plugin.roles().await.people.map(|p| p.methods).unwrap_or_default();
    if !methods.contains(&req.method) {
        return Err(RpcError::refused(format!("plugin {} takes no call {} from people", req.plugin, req.method)));
    }
    let peer = plugin.peer().await.ok_or_else(|| RpcError::refused(format!("plugin {} isn't running", req.plugin)))?;
    let call = PersonCall { person: req.person.clone(), method: req.method.clone(), args: req.args };
    let answer = peer.request_within::<_, Value>(ext::method::PERSON_CALL, &call, ANSWER_WITHIN).await;
    tracing::info!(plugin = %req.plugin, method = %req.method, person = %req.person, ok = answer.is_ok(), "a person's call to a plugin");
    answer
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use async_trait::async_trait;
    use fleetlayer_plugin::{Handler, Peer};
    use fleetlayer_protocol::ext::{PeopleRole, Roles};
    use serde_json::{Value, json};

    use super::*;
    use crate::plugins::PluginHandle;

    /// A plugin answering with the person and method it was asked.
    struct Echo;

    #[async_trait]
    impl Handler for Echo {
        async fn request(&self, _peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
            assert_eq!(method, ext::method::PERSON_CALL);
            Ok(json!({"person": p["person"], "method": p["method"], "args": p["args"]}))
        }
    }

    fn running(name: &str, people: Option<&[&str]>) -> Arc<PluginHandle> {
        let (a_tx, a_rx) = tokio::sync::mpsc::channel(16);
        let (b_tx, b_rx) = tokio::sync::mpsc::channel(16);
        let (to_plugin, _) = fleetlayer_plugin::connect_frames(a_rx, b_tx, Arc::new(Echo));
        let (_plugin_side, _) = fleetlayer_plugin::connect_frames(b_rx, a_tx, Arc::new(Echo));
        let people = people.map(|m| PeopleRole { methods: m.iter().map(|s| s.to_string()).collect() });
        PluginHandle::running_for_test(name, Roles { people, ..Roles::default() }, to_plugin)
    }

    /// Only a method the plugin lists for people reaches it, with the person the plane named.
    #[tokio::test]
    async fn a_persons_call_reaches_only_a_method_the_plugin_lists() {
        crate::test_watchdog::watch();
        let d = tempfile::tempdir().unwrap();
        let node =
            Node::for_test_with(d.path(), vec![running("leases", Some(&["release", "show"])), running("other", None)]);
        let call = |plugin: &str, method: &str, person: &str| PluginCallServe {
            plugin: plugin.into(),
            method: method.into(),
            args: json!({"id": 7}),
            person: person.into(),
        };
        let done = serve(&node, call("leases", "release", "person:nathan")).await.unwrap();
        assert_eq!(done, json!({"person": "person:nathan", "method": "release", "args": {"id": 7}}));
        let e = serve(&node, call("leases", "acquire", "person:nathan")).await.unwrap_err();
        assert!(e.message.contains("takes no call acquire from people"), "{}", e.message);
        let e = serve(&node, call("other", "release", "person:nathan")).await.unwrap_err();
        assert!(e.message.contains("takes no call release"), "a plugin without the role: {}", e.message);
        let e = serve(&node, call("nope", "release", "person:nathan")).await.unwrap_err();
        assert!(e.message.contains("no plugin called nope"), "{}", e.message);
        for bad in ["nathan", "person:", "a@laptop"] {
            let e = serve(&node, call("leases", "release", bad)).await.unwrap_err();
            assert!(e.message.contains("person:<handle>"), "{bad}: {}", e.message);
        }
    }
}
