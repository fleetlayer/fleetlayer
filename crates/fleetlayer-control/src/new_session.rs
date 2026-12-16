//! A person starts a new session from their phone or another device (sc-9584): `GET /v1/sessions/start` says where
//! they may start one and with what (each node's harnesses, session managers, recent folders and room, and the node
//! to suggest: their own with the most room), and `POST /v1/sessions/start` starts it through the same checks as `fleetlayer session start`
//! (start limits, room, the policy's `start` on `<tab>@<node>`), audited as the person.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use fleetlayer_protocol::link as l;
use serde_json::{Value, json};

use crate::App;
use crate::authz::Dry;
use crate::db::DEFAULT_TENANT;

type ApiResult = Result<Json<Value>, (StatusCode, String)>;

/// Recent folders listed for a node: its sessions' working folders, newest first.
const FOLDERS: i64 = 12;

/// Who starts the session, where they typed it (for the line naming them) and through what (for the log): a device's person, or the person signed in to the
/// dashboard, named by its delegate token in Fleetlayer-Person (sc-9591). Either way the same checks follow, as them.
async fn starter(app: &App, headers: &HeaderMap) -> Result<(String, String, String), (StatusCode, String)> {
    if let Some(device) = crate::devices::of(app, headers).await? {
        return Ok((device.who(), "the Fleetlayer app".to_string(), format!("device {}", device.id)));
    }
    if let Some(who) = crate::api::delegated_person(app, headers).await? {
        // Named by its token (`dashboard`, or whichever service holds a delegate token), as other delegate actions are.
        let name = crate::db::token_info(&app.db, crate::api::bearer_of(headers))
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
            .map(|(_, _, n)| n)
            .ok_or((StatusCode::UNAUTHORIZED, "unknown token".to_string()))?;
        return Ok((who, name.clone(), format!("token {name}")));
    }
    Err((
        StatusCode::UNAUTHORIZED,
        "a person starts a session: a device's token, or a delegate token naming them in Fleetlayer-Person".to_string(),
    ))
}

/// `GET /v1/sessions/start` (a device token, or a delegate token acting for a person): `{suggested, unavailable: [{node, reason, owner}], nodes: [{node, harnesses, defaultTabs, defaultFolder, folderRoot, models, presets, managers, folders, full, room,
/// sessions, maxSessions, memAvailable, memTotal, ask}]}`: the harnesses installed there, each one's models where
/// they're known (`{harness: [model…]}`), and its presets (`[{name, harness, model?, effort?}]`). Only online nodes with a harness that the person isn't
/// refused `start` on; `ask` when the policy wants their approval first. `suggested` is the emptiest of their own with
/// room, else the emptiest with room that no team owns; null when there's none. `owner` says whose each node is.
/// `unavailable` lists the online nodes they may start on that have no agent installed, each with the reason to show.
pub async fn get(State(app): State<Arc<App>>, headers: HeaderMap) -> ApiResult {
    let (who, _, _) = starter(&app, &headers).await?;
    options(&app, DEFAULT_TENANT, &who).await.map(Json).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

/// Who owns each node, as access decisions see it (the policy's `owners:` patterns included): `person:<handle>`,
/// `team:<name>`, `tenant`, or empty.
async fn node_owners(
    app: &App,
    tenant: &str,
    table: &[crate::room::NodeRoom],
) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    for r in table {
        out.insert(r.node.clone(), crate::authz::owner_of(app, tenant, &format!("-@{}", r.node)).await);
    }
    out
}

/// The node to start on when the person doesn't choose (sc-10256): the emptiest of their own with room, else the
/// emptiest with room that no team owns. Never a team's machine, where the team reads the session: a private session
/// must not land there because it had more room. They can still choose one.
pub(crate) async fn first_choice(
    app: &App,
    tenant: &str,
    who: &str,
    table: &[crate::room::NodeRoom],
) -> Option<String> {
    let owners = node_owners(app, tenant, table).await;
    let ok = crate::room::with_room(app, tenant, who, table, "").await;
    let owner = |r: &&&crate::room::NodeRoom| owners.get(&r.node).map(String::as_str).unwrap_or("").to_string();
    let own = ok.iter().find(|r| owner(r) == who);
    own.or_else(|| ok.iter().find(|r| !owner(r).starts_with("team:"))).map(|r| r.node.clone())
}

pub async fn options(app: &App, tenant: &str, who: &str) -> anyhow::Result<Value> {
    let table = crate::room::table(app, tenant).await?;
    let owners = node_owners(app, tenant, &table).await;
    let harnesses = app.links.harnesses.lock().await.clone();
    let presets = app.links.presets.lock().await.clone();
    let statuses = crate::readings::latest(&app.db, tenant, &["node.status".to_string()]).await?;
    let suggested = first_choice(app, tenant, who, &table).await;
    let mut nodes = vec![];
    let mut unavailable = vec![];
    for r in &table {
        let ask = match crate::authz::dry(app, tenant, who, "start", &format!("-@{}", r.node)).await {
            // Refused just now: asking again would be refused too.
            Dry::Denied | Dry::Refused { .. } => continue,
            Dry::Allowed { .. } => false,
            _ => true,
        };
        let key = (tenant.to_string(), r.node.clone());
        // Only the harnesses installed there (a start may still name another, as `fleetlayer session start`).
        let offered: Vec<&l::HarnessInfo> =
            harnesses.get(&key).map(|h| h.iter().filter(|h| !h.not_installed).collect()).unwrap_or_default();
        let names: Vec<&str> = offered.iter().map(|h| h.name.as_str()).collect();
        let owner = match owners.get(&r.node).map(String::as_str) {
            Some(o) if o == who => Some("yours".to_string()),
            Some("") | None => None,
            Some(o) => Some(o.to_string()),
        };
        // A machine they may start on that has no agent to start (sc-12514): said why, never left out unexplained.
        if names.is_empty() {
            unavailable.push(json!({"node": r.node, "reason": no_agent(&r.node), "owner": owner}));
            continue;
        }
        let models: serde_json::Map<String, Value> =
            offered.iter().filter(|h| !h.models.is_empty()).map(|h| (h.name.clone(), json!(h.models))).collect();
        let node_presets: Vec<&l::PresetInfo> = presets
            .get(&key)
            .map(|p| p.iter().filter(|p| names.contains(&p.harness.as_str())).collect())
            .unwrap_or_default();
        let words = fleetlayer_protocol::room::room_words(&r.node, &r.limits, r.sessions, r.host.as_ref());
        let room = words.strip_prefix(&format!("{} (", r.node)).and_then(|w| w.strip_suffix(')')).unwrap_or(&words);
        // What a start with no name or folder gets, per harness (sc-12518): the app shows them as placeholders.
        let mut default_tabs = serde_json::Map::new();
        for h in &names {
            default_tabs.insert(h.to_string(), json!(next_tab(app, tenant, &r.node, h).await?));
        }
        let default_folder = names
            .first()
            .and_then(|h| default_tabs.get(*h))
            .and_then(Value::as_str)
            .map(fleetlayer_protocol::scratch::folder);
        nodes.push(json!({
            "node": r.node,
            "harnesses": names,
            "defaultTabs": default_tabs,
            "defaultFolder": default_folder,
            "folderRoot": fleetlayer_protocol::scratch::ROOT,
            "models": models,
            "presets": node_presets,
            "managers": managers(&statuses, &r.node),
            "folders": folders(app, tenant, who, &r.node).await?,
            "full": r.full(),
            "room": room,
            "sessions": r.sessions,
            "maxSessions": r.limits.max_sessions,
            "memAvailable": r.host.as_ref().and_then(|h| h["memAvailable"].as_u64()),
            "memTotal": r.host.as_ref().and_then(|h| h["memTotal"].as_u64()),
            "ask": ask,
            // Whose it is, so the app can say so: `yours`, `team:<name>` (the team reads it), `tenant`, or null.
            "owner": owner,
        }));
    }
    Ok(json!({"suggested": suggested, "nodes": nodes, "unavailable": unavailable}))
}

/// Why `node` can't start a session: no agent is installed there.
pub fn no_agent(node: &str) -> String {
    format!(
        "No agent is installed on {node}: install Claude Code (https://claude.ai/install.sh) or Codex there, then run `fleetlayer up --add claude-code` (or `--add codex`)."
    )
}

/// The session managers a node runs (its `node.status` reading's plugins with that role, enabled and running), in the
/// node's order: the first is the one it uses when none is named.
fn managers(statuses: &[Value], node: &str) -> Vec<String> {
    let Some(status) = statuses.iter().find(|r| r["key"].as_str() == Some(node)) else { return vec![] };
    status["data"]["plugins"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| {
            p["enabled"].as_bool() != Some(false)
                && p["state"].as_str() == Some("running")
                && p["roles"].as_array().is_some_and(|r| r.iter().any(|r| r == "session_manager"))
        })
        .filter_map(|p| p["name"].as_str().map(str::to_string))
        .collect()
}

/// The folders a node's sessions worked in, most recently seen first: only sessions `who` may read, so nobody learns
/// another person's projects from it.
async fn folders(app: &App, tenant: &str, who: &str, node: &str) -> anyhow::Result<Vec<String>> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT cwd, tab FROM session_names WHERE tenant = ? AND node = ? AND cwd IS NOT NULL AND cwd != ''
         GROUP BY cwd, tab ORDER BY MAX(seen_at) DESC LIMIT 200",
    )
    .bind(tenant)
    .bind(node)
    .fetch_all(&app.db)
    .await?;
    let mut out: Vec<String> = vec![];
    for (cwd, tab) in rows {
        if out.len() as i64 >= FOLDERS || out.contains(&cwd) {
            continue;
        }
        if matches!(crate::authz::dry(app, tenant, who, "read", &format!("{tab}@{node}")).await, Dry::Allowed { .. }) {
            out.push(cwd);
        }
    }
    Ok(out)
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostStart {
    /// None: the node `GET` suggests (their own emptiest with room, never a team's machine).
    node: Option<String>,
    /// None or blank: the harness and the next number on that node (`claude-1`).
    tab: Option<String>,
    /// None or blank: the session's own folder, `~/fleetlayer/<tab>`, which the node makes.
    cwd: Option<String>,
    harness: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    /// One of the node's presets, by name: its harness, model and effort.
    preset: Option<String>,
    manager: Option<String>,
    /// Typed in once it's open, as the person's own message. None or empty: it starts idle.
    prompt: Option<String>,
    /// Its usage tier, 1 (pauses first) to 9.
    tier: Option<u8>,
}

/// `POST /v1/sessions/start` (a device token, or a delegate token acting for a person) `{node?, tab?, cwd?, harness?, model?, effort?, preset?, manager?, prompt?, tier?}`: starts
/// a session as the person, through the same checks as `fleetlayer session start`. Answers what the node started
/// (`{node, tab, address, sessionId, …}`); a refusal says why (a full node names those with room).
pub async fn post(State(app): State<Arc<App>>, headers: HeaderMap, Json(r): Json<PostStart>) -> ApiResult {
    let (who, words, via) = starter(&app, &headers).await?;
    if r.tier.is_some_and(|t| !(1..=9).contains(&t)) {
        return Err((StatusCode::BAD_REQUEST, "a tier is 1 (pauses first) to 9".into()));
    }
    let node = match r.node.filter(|n| !n.is_empty()) {
        Some(n) => n,
        None => {
            let table = crate::room::table(&app, DEFAULT_TENANT)
                .await
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            first_choice(&app, DEFAULT_TENANT, &who, &table)
                .await
                .ok_or((StatusCode::CONFLICT, "none of your machines has room: choose one".to_string()))?
        }
    };
    let some = |s: Option<String>| s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let harness = some(r.harness);
    let preset = some(r.preset);
    // No name typed: the harness it will run and the next number there (sc-12518), so the policy, the approval and
    // the audit all see the name it gets.
    let tab = match some(r.tab) {
        Some(t) => t,
        None => {
            let runs = runs_harness(&app, &node, harness.as_deref(), preset.as_deref()).await;
            next_tab(&app, DEFAULT_TENANT, &node, &runs)
                .await
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        }
    };
    let cwd = some(r.cwd).unwrap_or_else(|| fleetlayer_protocol::scratch::folder(&tab));
    // Counted on its own (`new:`), apart from acting on a running session of that name.
    crate::authz::act_rate(&app, &who, &format!("new:{tab}@{node}")).map_err(crate::api::rpc_status)?;
    let spec = l::StartSpec {
        tab: Some(tab.clone()),
        cwd: Some(cwd),
        harness,
        model: some(r.model),
        effort: some(r.effort),
        preset,
        manager: some(r.manager),
        prompt: r.prompt.filter(|p| !p.trim().is_empty()),
        notify: Some(l::Notify::Off),
        ..Default::default()
    };
    tracing::info!(person = %who, via = %via, node = %node, tab = ?tab, "a person starts a session");
    let started = crate::route::start_as_person(&app, DEFAULT_TENANT, &who, &node, spec, &words, r.tier)
        .await
        .map_err(crate::api::rpc_status)?;
    let mut answer = serde_json::to_value(&started).unwrap_or_default();
    // An approval may have said which tier: one that couldn't be set is said, not only logged.
    if let Some(tier) = r.tier {
        let set = match started.session_id.as_deref() {
            Some(id) => crate::pausing::tier_new_session(&app, DEFAULT_TENANT, &node, id, tier, &who)
                .await
                .map_err(|e| e.to_string()),
            None => Err("the node didn't say which session it started".to_string()),
        };
        if let Err(e) = set {
            tracing::warn!(node = %node, "setting a new session's tier: {e}");
            answer["tierError"] = serde_json::json!(format!("it started without its tier {tier}: {e}"));
        }
    }
    Ok(Json(answer))
}

/// The harness a start runs when the person names none: its preset's, else the node's default, `claude` (as the
/// node decides).
pub(crate) async fn runs_harness(app: &App, node: &str, harness: Option<&str>, preset: Option<&str>) -> String {
    if let Some(h) = harness {
        return h.to_string();
    }
    if let Some(name) = preset {
        let presets = app.links.presets.lock().await;
        let key = (DEFAULT_TENANT.to_string(), node.to_string());
        if let Some(p) = presets.get(&key).and_then(|ps| ps.iter().find(|p| p.name == name)) {
            return p.harness.clone();
        }
    }
    "claude".to_string()
}

/// The name a session started with none gets on `node`: `<harness>-<n>`, past every name the node's sessions have had.
pub(crate) async fn next_tab(app: &App, tenant: &str, node: &str, harness: &str) -> anyhow::Result<String> {
    let tabs: Vec<(String,)> =
        sqlx::query_as("SELECT DISTINCT tab FROM session_names WHERE tenant = ? AND node = ? AND tab LIKE ?")
            .bind(tenant)
            .bind(node)
            .bind(format!("{harness}-%"))
            .fetch_all(&app.db)
            .await?;
    Ok(fleetlayer_protocol::scratch::next_tab(harness, tabs.iter().map(|(t,)| t.as_str())))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A node's session managers are its running, enabled plugins with that role, in its order; others aren't.
    #[test]
    fn a_nodes_managers_are_its_running_session_manager_plugins_in_order() {
        let status =
            |node: &str, plugins: Value| json!({"kind": "node.status", "key": node, "data": {"plugins": plugins}});
        let statuses = vec![
            status(
                "other",
                json!([{"name": "tmux", "enabled": true, "state": "running", "roles": ["session_manager"]}]),
            ),
            status(
                "home",
                json!([
                    {"name": "herdr", "enabled": true, "state": "running", "roles": ["session_manager"]},
                    {"name": "claude-code", "enabled": true, "state": "running", "roles": ["harness"]},
                    {"name": "rex", "enabled": true, "state": "broken", "roles": ["session_manager"]},
                    {"name": "tmux", "enabled": false, "state": "running", "roles": ["session_manager"]},
                    {"name": "zellij", "state": "running", "roles": ["session_manager", "harness"]},
                ]),
            ),
        ];
        assert_eq!(managers(&statuses, "home"), vec!["herdr", "zellij"]);
        assert!(managers(&statuses, "gone").is_empty());
    }

    /// A session started with no name is named past every name the node's sessions have had, ended ones too, so a
    /// message for an old `claude-2` never reaches the new one; other nodes and harnesses don't count (sc-12518).
    #[tokio::test]
    async fn an_unnamed_session_is_named_past_every_name_its_node_has_had() {
        let app = crate::peers::tests::app().await;
        assert_eq!(next_tab(&app, "t", "home", "claude").await.unwrap(), "claude-1");
        for (node, id, tab) in
            [("home", "a", "claude-1"), ("home", "b", "claude-2"), ("home", "c", "codex-5"), ("work", "d", "claude-9")]
        {
            sqlx::query("INSERT INTO session_names (tenant, node, session_id, tab, seen_at) VALUES ('t', ?, ?, ?, 0)")
                .bind(node)
                .bind(id)
                .bind(tab)
                .execute(&app.db)
                .await
                .unwrap();
        }
        assert_eq!(next_tab(&app, "t", "home", "claude").await.unwrap(), "claude-3");
        assert_eq!(next_tab(&app, "t", "home", "codex").await.unwrap(), "codex-6");
        assert_eq!(runs_harness(&app, "home", Some("codex"), None).await, "codex");
        assert_eq!(runs_harness(&app, "home", None, Some("unknown")).await, "claude");
    }
}
