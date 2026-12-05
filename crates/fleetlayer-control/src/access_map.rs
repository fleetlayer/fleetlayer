//! `GET /v1/access`: the access map, who may use what across the fleet, for the dashboard's Architecture page. One row
//! per node (a node is one role: one machine, or one Unix user on it), decided as one of its live sessions; one column
//! per kind of reach (messaging, reading, answering and starting sessions on the other nodes) and per thing a node
//! shares (each tool, each command, each pages space).
//!
//! Every cell is decided with [`crate::authz::dry`], as `fleetlayer me` decides one session's list: no approval request,
//! no audit entry, nobody's first use. A cell sums up its targets: allowed for all, denied for all, asks the person, or
//! allowed for some of them.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::App;
use crate::authz::Dry;

#[derive(Debug, Default, Serialize, PartialEq, Eq)]
pub struct AccessMap {
    pub columns: Vec<Column>,
    pub rows: Vec<Row>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct Column {
    pub key: String,
    pub label: String,
    /// `sessions` (reach towards the other nodes' sessions), `tool`, `command` or `pages`.
    pub kind: &'static str,
    /// The node that shares it (none for the `sessions` columns).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub node: String,
    /// The subject its cells were decided as: one of its live sessions (`<tab>@<node>`), or `-@<node>` when it has none.
    pub decided_as: String,
    pub sessions: usize,
    /// Its messages arrive as outside data (the policy's `untrusted:`).
    pub untrusted: bool,
    pub cells: BTreeMap<String, Cell>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Cell {
    /// `allowed`, `ask` (the person approves each time, or once), `some` (allowed to some of the targets) or `denied`.
    pub state: &'static str,
    pub allowed: usize,
    pub ask: usize,
    pub total: usize,
}

/// One decision's part in a cell: allowed, asks, or denied. An approval the person refused within the hour still means
/// the rule asks; an approval in force still means it's allowed.
fn part(d: &Dry) -> (usize, usize) {
    match d {
        Dry::Allowed { .. } => (1, 0),
        Dry::Ask { .. } | Dry::Refused { .. } => (0, 1),
        Dry::Denied => (0, 0),
    }
}

fn cell(parts: &[(usize, usize)]) -> Cell {
    let total = parts.len();
    let allowed = parts.iter().map(|p| p.0).sum();
    let ask = parts.iter().map(|p| p.1).sum();
    let state = if allowed == total {
        "allowed"
    } else if allowed + ask == total {
        "ask"
    } else if allowed == 0 && ask == 0 {
        "denied"
    } else {
        "some"
    };
    Cell { state, allowed, ask, total }
}

pub async fn build(app: &App, tenant: &str) -> anyhow::Result<AccessMap> {
    let fleet = crate::api::fleet(app, tenant).await?;
    let nodes: Vec<String> =
        fleet["nodes"].as_array().into_iter().flatten().filter_map(|n| n["name"].as_str().map(String::from)).collect();
    // Each node's live sessions, by tab name, in the order the fleet lists them.
    let mut live: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for s in fleet["sessions"].as_array().into_iter().flatten() {
        if !s["ended"].is_null() {
            continue;
        }
        let (Some(node), Some(name)) = (s["node"].as_str(), s["meta"]["tab"].as_str().or(s["sessionId"].as_str()))
        else {
            continue;
        };
        live.entry(node).or_default().push(format!("{name}@{node}"));
    }
    // A node's address for the others to aim at: one of its sessions, or the node itself.
    let face = |n: &str| live.get(n).and_then(|v| v.first().cloned()).unwrap_or_else(|| format!("-@{n}"));

    let mut out = AccessMap::default();
    for (key, label) in [
        ("message", "Message sessions"),
        ("read", "Read sessions"),
        ("answer", "Answer prompts"),
        ("start", "Start sessions"),
    ] {
        out.columns.push(Column { key: key.into(), label: label.into(), kind: "sessions", node: None });
    }
    let tools = app.links.tools.lock().await.clone();
    let commands = app.links.commands.lock().await.clone();
    let pages = app.links.pages.lock().await.clone();
    let mut shared: Vec<(String, &'static str, String, Vec<String>)> = vec![];
    for n in &nodes {
        for t in tools.get(&(tenant.to_string(), n.clone())).into_iter().flatten() {
            let key = format!("tool:{}@{n}", t.name);
            out.columns.push(Column {
                key: key.clone(),
                label: format!("{} on {n}", t.name),
                kind: "tool",
                node: Some(n.clone()),
            });
            shared.push((key, "use_tool", n.clone(), t.allow.clone()));
        }
        for c in commands.get(&(tenant.to_string(), n.clone())).into_iter().flatten() {
            let key = format!("command:{}@{n}", c.name);
            out.columns.push(Column {
                key: key.clone(),
                label: format!("{} on {n}", c.name),
                kind: "command",
                node: Some(n.clone()),
            });
            shared.push((key, "run", n.clone(), c.who.clone()));
        }
    }
    let mut spaces: Vec<(&String, &String)> =
        pages.iter().filter(|((t, _), _)| t == tenant).map(|((_, space), host)| (space, host)).collect();
    spaces.sort();
    for (space, host) in spaces {
        let key = format!("page:{space}/*");
        out.columns.push(Column {
            key: key.clone(),
            label: format!("Pages: {space}"),
            kind: "pages",
            node: Some(host.clone()),
        });
        shared.push((key, "write", host.clone(), vec!["*".into()]));
    }

    for n in &nodes {
        let who = face(n);
        let mut cells = BTreeMap::new();
        let others: Vec<&String> = nodes.iter().filter(|o| *o != n).collect();
        for verb in ["message", "read", "answer"] {
            let mut parts = vec![];
            for o in others.iter().filter(|o| live.contains_key(o.as_str())) {
                parts.push(part(&crate::authz::dry(app, tenant, &who, verb, &face(o)).await));
            }
            if !parts.is_empty() {
                cells.insert(verb.to_string(), cell(&parts));
            }
        }
        let mut parts = vec![];
        for o in &others {
            parts.push(part(&crate::authz::dry(app, tenant, &who, "start", &format!("-@{o}")).await));
        }
        if !parts.is_empty() {
            cells.insert("start".to_string(), cell(&parts));
        }
        for (key, verb, _, allow) in &shared {
            // The sharing node's own list comes first: what it leaves out, no rule can let in.
            let d = if allow.iter().any(|p| crate::acl::glob(p, &who)) {
                crate::authz::dry(app, tenant, &who, verb, key).await
            } else {
                Dry::Denied
            };
            cells.insert(key.clone(), cell(&[part(&d)]));
        }
        out.rows.push(Row {
            node: n.clone(),
            decided_as: who.clone(),
            sessions: live.get(n.as_str()).map_or(0, Vec::len),
            untrusted: crate::authz::untrusted(app, tenant, &who).await,
            cells,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cell_sums_up_its_targets() {
        assert_eq!(cell(&[(1, 0), (1, 0)]).state, "allowed");
        assert_eq!(cell(&[(0, 1), (1, 0)]).state, "ask");
        assert_eq!(cell(&[(0, 0), (0, 0)]).state, "denied");
        let c = cell(&[(1, 0), (0, 0), (0, 1)]);
        assert_eq!((c.state, c.allowed, c.ask, c.total), ("some", 1, 1, 3));
    }

    async fn fleet() -> std::sync::Arc<App> {
        let app = std::sync::Arc::new(App {
            db: crate::db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: Default::default(),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        });
        for n in ["laptop", "server", "triage"] {
            crate::db::enrol(&app.db, "default", n).await.unwrap();
            crate::people::agent_admit(&app.db, "default", &format!("*@{n}"), "admin").await.unwrap();
        }
        let tool = |name: &str, allow: &[&str]| fleetlayer_protocol::link::ToolInfo {
            name: name.into(),
            allow: allow.iter().map(|a| a.to_string()).collect(),
            ..Default::default()
        };
        app.links
            .tools
            .lock()
            .await
            .insert(("default".into(), "laptop".into()), vec![tool("browser", &["*@server", "*@triage"])]);
        app
    }

    #[tokio::test]
    async fn every_node_gets_a_row_decided_without_asking_or_recording_anything() {
        let app = fleet().await;
        let policy = "version: 2\ndefault: allow\nask: []\nuntrusted: [\"*@triage\"]\ndeny:\n  - { who: \"*@triage\", can: [use_tool, start], why: \"reads strangers' mail\" }\n";
        crate::authz::store(&app.db, "default", policy).await.unwrap();
        let map = build(&app, "default").await.unwrap();
        let keys: Vec<&str> = map.columns.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, ["message", "read", "answer", "start", "tool:browser@laptop"]);
        let row = |n: &str| map.rows.iter().find(|r| r.node == n).unwrap();
        assert_eq!(row("server").cells["tool:browser@laptop"].state, "allowed");
        assert_eq!(row("server").cells["start"].state, "allowed");
        assert_eq!(row("triage").cells["tool:browser@laptop"].state, "denied");
        assert_eq!(row("triage").cells["start"].state, "denied");
        assert!(row("triage").untrusted && !row("server").untrusted);
        // The tool's own allow list leaves laptop's agents out, whatever the policy says.
        assert_eq!(row("laptop").cells["tool:browser@laptop"].state, "denied");
        assert_eq!(row("server").decided_as, "-@server", "no live session, so the node itself");
        let approvals: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM approvals").fetch_one(&app.db).await.unwrap();
        let audit: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_log").fetch_one(&app.db).await.unwrap();
        assert_eq!((approvals, audit), (0, 0));
    }

    #[tokio::test]
    async fn the_default_asks_before_a_tool_is_first_used() {
        let app = fleet().await;
        let map = build(&app, "default").await.unwrap();
        let server = map.rows.iter().find(|r| r.node == "server").unwrap();
        assert_eq!(server.cells["tool:browser@laptop"].state, "ask");
    }
}
