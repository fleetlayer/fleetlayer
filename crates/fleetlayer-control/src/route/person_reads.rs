//! Reading and searching transcripts for a person: from her own device, with a delegate token, or through a plugin
//! the policy names in `act_for_people` (sc-10439).

use super::*;

/// How a person's read reaches the control plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PersonVia<'a> {
    /// Their own device's token.
    Device,
    /// A delegate or view token naming them (the dashboard before sc-10439): a node that seals refuses it.
    Delegate,
    /// A plugin reading for them through its own node (`plugin:dashboard@<node>`), which opens what's sealed to it.
    Plugin(&'a str),
}

/// The person a plugin reads for (`person`, their ID), as `person:<handle>`, when the policy names the plugin in
/// `act_for_people`; audited as "<plugin> for <person>".
pub async fn acting_for(app: &App, tenant: &str, plugin: &str, person: &str) -> Result<String, RpcError> {
    let who = may_act_for(app, tenant, plugin, person).await?;
    audit_act_for(app, tenant, plugin, person, &who).await;
    Ok(who)
}

/// [`acting_for`], audited once a day for each plugin and person: the dashboard checks it at every refresh before its
/// node opens a person's sealed summaries (`link/act_for`, sc-10505), and an entry every few seconds would bury the
/// log. A refusal is never kept: the next check asks the policy again.
pub async fn acting_for_daily(app: &App, tenant: &str, plugin: &str, person: &str) -> Result<String, RpcError> {
    use std::sync::{LazyLock, Mutex};
    use std::time::Instant;
    /// When each tenant, plugin and person was last audited.
    type Audited = std::collections::HashMap<(String, String, String), Instant>;
    static AUDITED: LazyLock<Mutex<Audited>> = LazyLock::new(Default::default);
    const DAY: Duration = Duration::from_secs(24 * 3600);
    let who = may_act_for(app, tenant, plugin, person).await?;
    let key = (tenant.to_string(), plugin.to_string(), person.to_string());
    let due = {
        let mut seen = AUDITED.lock().unwrap_or_else(|e| e.into_inner());
        seen.retain(|_, at| at.elapsed() < DAY);
        let due = !seen.contains_key(&key);
        if due {
            seen.insert(key, Instant::now());
        }
        due
    };
    if due {
        audit_act_for(app, tenant, plugin, person, &who).await;
    }
    Ok(who)
}

async fn may_act_for(app: &App, tenant: &str, plugin: &str, person: &str) -> Result<String, RpcError> {
    let named = app.authz.policy(&app.db, tenant).await.is_ok_and(|p| p.acts_for_people(plugin));
    if !plugin.starts_with("plugin:") || !named {
        // `reason` is what a plugin goes by (the dashboard reads with its delegate token instead), never the words.
        let mut e = RpcError::refused(format!(
            "{plugin} may not read for people: an admin names it in the policy's act_for_people (docs: the dashboard)"
        ));
        e.data = Some(serde_json::json!({"reason": "not_set_up"}));
        return Err(e);
    }
    let handle = crate::people::handle_of(&app.db, tenant, person)
        .await
        .map_err(RpcError::internal)?
        .ok_or_else(|| RpcError::refused(format!("{person} isn't a member here")))?;
    Ok(format!("person:{handle}"))
}

async fn audit_act_for(app: &App, tenant: &str, plugin: &str, person: &str, who: &str) {
    let e = crate::audit::Entry {
        decision: "allowed".into(),
        subject: plugin.into(),
        verb: "act_for".into(),
        target: who.into(),
        reason: format!("{plugin} for {person}"),
    };
    let _ = app.audit.record(&app.db, tenant, e).await;
}

/// A person's ID, for [`l::TranscriptServe::reader`]. None when they can't be found (the session's node then refuses
/// a read it holds to its owner).
async fn transcript_reader_of(app: &App, tenant: &str, person: &str) -> Option<l::TranscriptReader> {
    let person_id = crate::people::resolve_person(&app.db, tenant, person).await.ok()?;
    Some(l::TranscriptReader { person_id })
}

/// Part of a session's transcript for a person (`GET /v1/sessions/timeline` and `/record`, or a plugin reading for
/// them): checked as their `read` on it, under every name the session goes by, like the fleet they're shown; `via`
/// says how the read came. The control plane passes the bytes on and keeps none of them.
pub async fn read_transcript_for(
    app: &App,
    tenant: &str,
    person: &str,
    to: &str,
    range: l::TranscriptRange,
    via: PersonVia<'_>,
) -> Result<l::TranscriptChunk, RpcError> {
    use fleetlayer_protocol::rpc::code;
    let (session, node) =
        split_target(to).ok_or_else(|| RpcError::invalid_params(format!("{to} isn't <tab or session ID>@<node>")))?;
    // A node knows an unnamed session by its address too (`@<address>`), a name the policy never sees.
    if session.starts_with('@') || session.contains(':') || session == "-" {
        return Err(RpcError::invalid_params(format!("{to} isn't a session's tab or ID")));
    }
    let target = format!("{session}@{node}");
    // An image's pieces are counted by their bytes, by the route that serves them.
    if range.image.is_none() {
        crate::authz::read_rate(app, person)?;
    }
    let shared = crate::authz::check_why_shared(app, tenant, person, "read", &target, None).await?;
    let server =
        app.links.peer(tenant, node).await.ok_or_else(|| RpcError::not_here(format!("node {node} is offline")))?;
    let timeline = range.timeline == Some(true);
    // Who they are, for the session's node to check by ownership (sc-10323).
    let reader = transcript_reader_of(app, tenant, person).await;
    // Read through a share: exactly the shared session, by its ID. A plugin's read is the plugin's to its node.
    let serve = l::TranscriptServe {
        shared: shared.is_some(),
        session: shared.unwrap_or_else(|| session.into()),
        range,
        caller: match via {
            PersonVia::Plugin(p) => p.into(),
            _ => person.into(),
        },
        reader,
        delegate: via == PersonVia::Delegate,
    };
    let chunk: l::TranscriptChunk = server
        .request_within(l::method::TRANSCRIPT_SERVE, &serve, Duration::from_secs(40))
        .await
        .map_err(|e| match e.code {
            // The node's own words name other sessions (a wrong name gets the tabs that contain it).
            code::NO_SUCH => RpcError::new(code::NO_SUCH, format!("no session {target}")),
            _ => e,
        })?;
    // The session the node read may go by names the request didn't: no deny under any of them, and allowed under the
    // one it goes by now.
    let read = format!("{}@{node}", chunk.session_id);
    let names = crate::authz::session_names(app, tenant, &read).await;
    if !crate::authz::may_names(app, tenant, person, "read", &names, false).await {
        return Err(RpcError::refused(format!("{person} may not read {target}")));
    }
    // Never the transcript's own lines where a timeline was asked for.
    if timeline && chunk.format != l::TRANSCRIPT_TIMELINE {
        return Err(RpcError::internal(format!("node {node} sent its transcript in another format than a timeline")));
    }
    Ok(chunk)
}

/// Every transcript on another node searched for a caller on `from_node`. Only hits in sessions the caller may read
/// without asking come back, each checked under every name its session goes by (a subagent's under its session's, an
/// ended session's under the tabs it had); how many were left out isn't said. The node is asked for its most hits and
/// the caller's limit applies to what's left. The control plane passes them on and keeps none.
pub async fn search_transcripts(
    app: &App,
    tenant: &str,
    from_node: &str,
    s: l::TranscriptSearch,
) -> Result<l::TranscriptHits, RpcError> {
    let caller = format!("{}@{from_node}", s.caller);
    if let Some(why) = l::transcript_query_problem(&s.query.text) {
        return Err(RpcError::invalid_params(why));
    }
    crate::authz::search_rate(app, &caller)?;
    search_node_as(app, tenant, &s.node, s.query, &caller, PersonVia::Device).await
}

/// Node `node`'s transcripts searched for `who` (a session `<tab>@<node>` or a person `person:<handle>`): only hits in
/// sessions `who` may read without asking come back, each checked under every name its session goes by (a subagent's
/// under its session's, an ended session's under the tabs it had); how many were left out isn't said. The node is
/// asked for its most hits and the caller's limit applies to what's left. The control plane passes them on and keeps
/// none, and never logs the text.
pub async fn search_node_as(
    app: &App,
    tenant: &str,
    node: &str,
    query: l::TranscriptQuery,
    who: &str,
    via: PersonVia<'_>,
) -> Result<l::TranscriptHits, RpcError> {
    let server =
        app.links.peer(tenant, node).await.ok_or_else(|| RpcError::not_here(format!("node {node} is offline")))?;
    let limit = query.limit.unwrap_or(50).clamp(1, l::TRANSCRIPT_SEARCH_MAX) as usize;
    let query = l::TranscriptQuery { limit: Some(l::TRANSCRIPT_SEARCH_MAX), ..query };
    let reader = match who.starts_with("person:") {
        true => transcript_reader_of(app, tenant, who).await,
        false => None,
    };
    let caller = match via {
        PersonVia::Plugin(p) => p.to_string(),
        _ => who.to_string(),
    };
    let serve = l::TranscriptSearchServe { query, caller, reader, delegate: via == PersonVia::Delegate };
    let mut found: l::TranscriptHits =
        server.request_within(l::method::TRANSCRIPT_SEARCH_SERVE, &serve, Duration::from_secs(40)).await?;
    let mut decided: std::collections::HashMap<(String, Option<String>), bool> = Default::default();
    let mut kept = vec![];
    for h in std::mem::take(&mut found.hits) {
        let key = (h.session_id.clone(), h.tab.clone());
        let allowed = match decided.get(&key) {
            Some(a) => *a,
            None => {
                let mut names = crate::authz::session_names(app, tenant, &format!("{}@{node}", h.session_id)).await;
                if let Some(t) = h.tab.as_ref().map(|t| format!("{t}@{node}"))
                    && !names.contains(&t)
                {
                    names.push(t);
                }
                let ok = crate::authz::may_names(app, tenant, who, "read", &names, false).await;
                decided.insert(key, ok);
                ok
            }
        };
        if allowed {
            kept.push(h);
        }
    }
    // What the node said of its whole search (how many transcripts, whether it stopped early) would hint at hits left
    // out: both are said again of what's kept only.
    found.partial = kept.len() > limit;
    kept.truncate(limit);
    let transcripts: std::collections::HashSet<(&str, Option<&str>)> =
        kept.iter().map(|h| (h.session_id.as_str(), h.agent_id.as_deref())).collect();
    found.searched = transcripts.len() as u64;
    found.hits = kept;
    found.node = node.to_string();
    Ok(found)
}

/// How long the fleet's search waits for one node.
const FLEET_SEARCH_WAIT: Duration = Duration::from_secs(35);

/// Every node's transcripts searched for `who` at once (`POST /v1/search`): each node's hits filtered as
/// [`search_node_as`] does, merged best first, and the nodes that couldn't answer named in `missing` (offline, too
/// slow, failed), never silently left out. `{hits: [{node, sessionId, …, excerpt, score?}], missing: [{node, why}],
/// partial?, indexing?: [node]}`.
pub async fn search_fleet(app: &App, tenant: &str, query: l::TranscriptQuery, who: &str) -> Result<Value, RpcError> {
    search_fleet_via(app, tenant, query, who, PersonVia::Device).await
}

/// [`search_fleet`], saying how a person's search came ([`PersonVia`]).
pub async fn search_fleet_via(
    app: &App,
    tenant: &str,
    query: l::TranscriptQuery,
    who: &str,
    via: PersonVia<'_>,
) -> Result<Value, RpcError> {
    if let Some(why) = l::transcript_query_problem(&query.text) {
        return Err(RpcError::invalid_params(why));
    }
    crate::authz::search_rate(app, who)?;
    let limit = query.limit.unwrap_or(50).clamp(1, l::TRANSCRIPT_SEARCH_MAX) as usize;
    let nodes = db::nodes(&app.db, tenant).await.map_err(RpcError::internal)?;
    let online = app.links.online(tenant).await;
    let mut missing = vec![];
    let mut asks = vec![];
    for n in nodes {
        // Only the nodes this caller may read are asked, or named: another's isn't sent the text, and its state
        // (offline, busy, failing) isn't said.
        if !crate::authz::may_read(app, tenant, who, &format!("-@{}", n.name)).await {
            continue;
        }
        if !online.contains(&n.name) {
            missing.push(json!({"node": n.name, "why": "offline"}));
            continue;
        }
        let q = query.clone();
        asks.push(async move {
            let r = tokio::time::timeout(FLEET_SEARCH_WAIT, search_node_as(app, tenant, &n.name, q, who, via)).await;
            (n.name, r)
        });
    }
    let mut answers = vec![];
    for (node, r) in futures::future::join_all(asks).await {
        match r {
            Ok(Ok(h)) => answers.push(h),
            Ok(Err(e)) => missing.push(json!({"node": node, "why": e.message})),
            Err(_) => missing.push(json!({"node": node, "why": "didn't answer in time"})),
        }
    }
    let (hits, partial) = merge_hits(answers.clone(), limit);
    let indexing: Vec<&str> = answers.iter().filter(|a| a.indexing).map(|a| a.node.as_str()).collect();
    let mut out = json!({"hits": hits, "missing": missing});
    if partial {
        out["partial"] = json!(true);
    }
    if !indexing.is_empty() {
        out["indexing"] = json!(indexing);
    }
    Ok(out)
}

/// Nodes' answers as one list, best first: ranked hits (from a node's index) by score, then scanned ones (a node still
/// indexing) newest first, each with its `node`. At most `limit`; true when some were left out.
pub fn merge_hits(answers: Vec<l::TranscriptHits>, limit: usize) -> (Vec<Value>, bool) {
    let mut partial = answers.iter().any(|a| a.partial);
    let mut all: Vec<(String, l::TranscriptHit)> =
        answers.into_iter().flat_map(|a| a.hits.into_iter().map(move |h| (a.node.clone(), h))).collect();
    all.sort_by(|(_, a), (_, b)| match (a.score, b.score) {
        (Some(x), Some(y)) => y.cmp(&x),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => b.timestamp.cmp(&a.timestamp),
    });
    if all.len() > limit {
        all.truncate(limit);
        partial = true;
    }
    let hits = all
        .into_iter()
        .map(|(node, h)| {
            let mut v = serde_json::to_value(h).unwrap_or_default();
            v["node"] = json!(node);
            v
        })
        .collect();
    (hits, partial)
}
