//! An outside agent starts one of its person's sessions (the door's `session_start`): with no machine of its own, it
//! has no other way to wake an agent, and a message to a session that isn't running only waits for it
//! (`outside_waiting`). The session starts idle, as the agent (`<name>@<label>`), through the same checks as
//! `fleetlayer session start`; the agent's words then go to it as one of its messages, which waits until the session
//! runs and which the session answers into the agent's inbox. The agent isn't the session's parent.

use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;

use crate::App;
use crate::outside_agents::OutsideAgent;

/// What the plane records a start by an outside agent as (`via`).
pub const VIA: &str = "outside-agent";

/// What the agent asks for: each part optional but its words.
#[derive(Debug, Default)]
pub struct Ask {
    pub node: Option<String>,
    pub tab: Option<String>,
    pub cwd: Option<String>,
    pub harness: Option<String>,
}

/// Start a session as `agent`, idle. Where it names no machine, its person's own with the most room; no name, the
/// harness and the next number there; no folder, the session's scratch folder. Answers what the node started.
pub async fn start(app: &App, agent: &OutsideAgent, ask: Ask) -> Result<l::SessionStarted, RpcError> {
    let tenant = agent.tenant.as_str();
    let some = |s: Option<String>| s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let node = match some(ask.node) {
        Some(n) => n,
        None => {
            let table = crate::room::table(app, tenant).await.map_err(RpcError::internal)?;
            crate::new_session::first_choice(app, tenant, &agent.owner, &table)
                .await
                .ok_or_else(|| RpcError::refused("none of your person's machines has room now: try again later"))?
        }
    };
    if node.len() > 128 || node.contains('@') || node.chars().any(char::is_control) {
        return Err(RpcError::invalid_params("that isn't a machine's name"));
    }
    let harness = some(ask.harness);
    let tab = match some(ask.tab) {
        Some(t) => t,
        None => {
            let runs = crate::new_session::runs_harness(app, &node, harness.as_deref(), None).await;
            crate::new_session::next_tab(app, tenant, &node, &runs).await.map_err(RpcError::internal)?
        }
    };
    let shown = tab.len() <= 128 && !tab.chars().any(|c| c.is_control() || fleetlayer_protocol::plain::is_hidden(c));
    if !shown || tab.contains('@') || tab.contains(':') || tab.starts_with('-') {
        return Err(RpcError::invalid_params(
            "a session's name is at most 128 characters, not starting with -, with no @, : or hidden characters",
        ));
    }
    let cwd = some(ask.cwd).unwrap_or_else(|| fleetlayer_protocol::scratch::folder(&tab));
    if !cwd.starts_with('/') && !cwd.starts_with("~/") {
        return Err(RpcError::invalid_params("a folder is a full path, or one under ~/"));
    }
    let spec =
        l::StartSpec { tab: Some(tab), cwd: Some(cwd), harness, notify: Some(l::Notify::Off), ..Default::default() };
    let t = crate::route::person_start(&node, spec);
    crate::route::start_checked(app, tenant, &agent.address(), t, VIA, None).await
}
