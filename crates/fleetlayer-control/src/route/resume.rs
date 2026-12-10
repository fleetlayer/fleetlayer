//! Resuming a session as a person, with or without their words as its first prompt.

use super::*;

/// A signed-in person resumes a session by its ID (`POST /v1/sessions/resume`, a delegate token naming them, as a
/// page's chat sends): checked as their `start` on `<session ID>@<node>`, like any resume, audited as
/// them. Nothing is typed in, and nobody is told when it's done: the person's page watches its status.
pub async fn resume_as_person(
    app: &App,
    tenant: &str,
    person: &str,
    node: &str,
    session_id: &str,
) -> Result<l::SessionStarted, RpcError> {
    resume_as_person_with(app, tenant, person, node, session_id, None, "").await
}

/// [`resume_as_person`] with `prompt`, the person's own words, typed in as its first prompt and trusted as their
/// typing (a follow-up on something they answered, sc-11953): checked as a say is, with the line naming them (and
/// `via`) in front on a node they don't own, as [`start_as_person`]'s first prompt.
pub async fn resume_as_person_with(
    app: &App,
    tenant: &str,
    person: &str,
    node: &str,
    session_id: &str,
    prompt: Option<&str>,
    via: &str,
) -> Result<l::SessionStarted, RpcError> {
    let ok_id = |s: &str| {
        !s.is_empty() && s.len() <= 128 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
    if !ok_id(session_id) {
        return Err(RpcError::invalid_params("a session ID is letters, digits, - and _ (at most 128)"));
    }
    if node.is_empty() || node.len() > 128 || node.contains('@') || node.chars().any(char::is_control) {
        return Err(RpcError::invalid_params("say which node"));
    }
    let mut spec =
        l::StartSpec { resume: Some(session_id.to_string()), notify: Some(l::Notify::Off), ..Default::default() };
    let via = Some(via).filter(|v| !v.is_empty());
    persons_first_prompt(app, tenant, person, node, prompt, via, &mut spec).await?;
    let t = person_start(node, spec);
    start_checked(app, tenant, person, t, "resume", None).await
}

/// How long a node's word on an ended session's tab is kept: one resume asks for it twice (its tab, then its checks).
const VOUCHED_KEPT: std::time::Duration = std::time::Duration::from_secs(60);
/// How long the plane waits for that word before deciding as it would without it.
const VOUCHED_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Every name the session `id` on `node` goes by, for a resume of it ([`crate::authz::session_names`]), with its tab
/// first. When the plane has no tab for it (an ended session its node no longer lists), its node is asked for the tab it
/// last had (`link/session_tab`, sc-12076): the node reports its sessions' tabs anyway, so its word here is worth what
/// its sessions list is. Without an answer (an older node, names sealed, offline, none kept), just the ID, as before.
pub(super) async fn resumed_names(app: &App, tenant: &str, id: &str, node: &str) -> Vec<String> {
    let at_id = format!("{id}@{node}");
    let mut names = crate::authz::session_names(app, tenant, &at_id).await;
    if names.first().is_some_and(|n| *n != at_id) || names_sealed_on(app, tenant, node).await {
        return names;
    }
    if let Some(tab) = vouched_tab(app, tenant, id, node).await {
        let named = format!("{tab}@{node}");
        names.retain(|n| *n != named);
        names.insert(0, named);
    }
    names
}

/// The tab the session `id` on `node` goes by, as [`resumed_names`] finds it: none when nobody knows one.
pub(super) async fn own_tab(app: &App, tenant: &str, id: &str, node: &str) -> Option<String> {
    let names = resumed_names(app, tenant, id, node).await;
    let (tab, _) = names.first()?.rsplit_once('@')?;
    (tab != id && !tab.is_empty()).then(|| tab.to_string())
}

/// `node`'s answer to `link/session_tab` for `id`, kept for [`VOUCHED_KEPT`]; asked only of a node that agreed
/// `session-tab`. A tab that isn't a session's name (reserved, empty, the ID itself, too long) counts as none.
async fn vouched_tab(app: &App, tenant: &str, id: &str, node: &str) -> Option<String> {
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex};
    use tokio::time::Instant;
    type Kept = HashMap<(String, String, String), (Option<String>, Instant)>;
    static KEPT: LazyLock<Mutex<Kept>> = LazyLock::new(Default::default);
    let key = (tenant.to_string(), node.to_string(), id.to_string());
    {
        let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
        kept.retain(|_, (_, at)| at.elapsed() < VOUCHED_KEPT);
        if let Some((tab, _)) = kept.get(&key) {
            return tab.clone();
        }
    }
    let agreed = app
        .links
        .contracts
        .lock()
        .await
        .get(&(tenant.to_string(), node.to_string()))
        .is_some_and(|c| c.capabilities.iter().any(|c| c == "session-tab"));
    let peer = app.links.peer(tenant, node).await.filter(|_| agreed)?;
    let answer: Value =
        peer.request_within(l::method::SESSION_TAB, &json!({"sessionId": id}), VOUCHED_TIMEOUT).await.ok()?;
    let tab = answer["tab"]
        .as_str()
        .filter(|t| {
            !t.is_empty()
                && *t != id
                && t.len() <= 128
                && !t.contains('@')
                && !fleetlayer_protocol::ext::reserved_session_tab(t)
        })
        .map(str::to_string);
    KEPT.lock().unwrap_or_else(|e| e.into_inner()).insert(key, (tab.clone(), Instant::now()));
    tab
}
