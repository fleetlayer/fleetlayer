//! Sessions' icons, by rule (sc-10142): one session, every session in a folder on a node, or every session of a
//! project on a node (project names are each node's own). `/v1/fleet` gives each session the icon of the most specific rule that matches (`icon`); a person's own
//! icon for a session (their view) still wins on their devices. Agents set them with `fleetlayer icon`: a new project
//! starts with a library icon, and once it has a logo, its rule moves to the logo and every session follows.
//!
//! Who may set one: a session for itself and for sessions on its own node, and for folders and projects on its own
//! node (a project only once one of its sessions there is under it); anything on another node needs `close` on the
//! sessions it covers. A caller lists only the rules it could see. Every change is audited; 200 rules per node at most.
//! A picture or site is fetched by the plane and served from it (`icon_images`): viewers' apps never load an
//! address an agent gave.

use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Map, Value, json};
use sqlx::Row as _;

use crate::App;
use crate::audit::Entry;
use crate::db::{Db, now_ms};

/// The most rules for one node's sessions: one agent filling a tenant-wide cap would stop everyone else.
const MAX_RULES: i64 = 200;

fn internal(e: impl std::fmt::Display) -> RpcError {
    RpcError::internal(e)
}

/// An icon as stored: one of `icon` (a library name), `text` (one or two characters), `site` (a host whose icon the
/// apps fetch) or `picture` (an https address), with `colour` (#rrggbb) if wanted.
pub fn clean(v: &Value) -> Result<Value, String> {
    let o = v.as_object().ok_or("an icon is {icon}, {text}, {site} or {picture}")?;
    let mut out = Map::new();
    let kinds: Vec<&str> = ["icon", "text", "site", "picture"].into_iter().filter(|k| o.contains_key(*k)).collect();
    let [kind] = kinds.as_slice() else { return Err("an icon is one of icon, text, site or picture".into()) };
    let s = o[*kind].as_str().unwrap_or_default().trim();
    let ok = match *kind {
        "icon" => {
            !s.is_empty()
                && s.len() <= 40
                && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        }
        "text" => (1..=2).contains(&s.chars().count()) && !s.chars().any(|c| c.is_control() || invisible(c)),
        "site" => host(s),
        _ => picture(s),
    };
    if !ok {
        return Err(match *kind {
            "icon" => "an icon's name is lowercase letters, digits and -, 40 at most",
            "text" => "an icon's text is one or two characters",
            "site" => "a site is a host name, such as example.com",
            _ => "a picture is an https address, 500 characters at most",
        }
        .into());
    }
    out.insert((*kind).into(), json!(if *kind == "site" { s.to_ascii_lowercase() } else { s.to_string() }));
    if let Some(c) = o.get("colour").or(o.get("color")) {
        let c = c.as_str().unwrap_or_default();
        if !(c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|h| h.is_ascii_hexdigit())) {
            return Err("a colour is #rrggbb".into());
        }
        out.insert("colour".into(), json!(c.to_ascii_lowercase()));
    }
    Ok(Value::Object(out))
}

/// A character that changes how text around it reads without showing (bidirectional overrides, zero-width marks).
fn invisible(c: char) -> bool {
    matches!(c, '\u{00AD}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}')
}

/// A host name, never an address: the apps fetch a site's icon, and a viewer's app must never be sent to an address on
/// their own network.
fn host(s: &str) -> bool {
    let labels: Vec<&str> = s.split('.').collect();
    s.len() <= 253
        && labels.len() >= 2
        && labels
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 63 && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        // A last label that starts with a digit (`0x1`, `017`) makes a URL parser read the whole host as an IPv4
        // address (the URL standard), so it must start with a letter.
        && labels.last().is_some_and(|t| t.starts_with(|c: char| c.is_ascii_alphabetic()))
}

/// An https address of a host (no credentials, no IP address), in plain URL characters.
pub(crate) fn picture(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("https://") else { return false };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let name =
        authority.rsplit_once(':').filter(|(_, p)| p.chars().all(|c| c.is_ascii_digit())).map_or(authority, |(h, _)| h);
    s.len() <= 500
        && !authority.contains('@')
        && host(&name.to_ascii_lowercase())
        && s.chars().all(|c| c.is_ascii_alphanumeric() || "-._~:/?#[]!$&()*+,;=%".contains(c))
        && url::Url::parse(s).is_ok_and(|u| domain_url(&u))
}

/// A parsed address that's https to a host name, as the parser itself reads it (never an IP address, however written).
pub(crate) fn domain_url(u: &url::Url) -> bool {
    u.scheme() == "https"
        && u.username().is_empty()
        && u.password().is_none()
        && matches!(u.host(), Some(url::Host::Domain(d)) if host(d))
}

/// Every rule: (scope, icon, set by).
pub async fn rules(db: &Db, tenant: &str) -> anyhow::Result<Vec<(String, Value, String)>> {
    let rows = sqlx::query("SELECT scope, icon, set_by FROM icon_rules WHERE tenant = ? ORDER BY scope")
        .bind(tenant)
        .fetch_all(db)
        .await?;
    Ok(rows
        .iter()
        .filter_map(|r| Some((r.get(0), serde_json::from_str(&r.get::<String, _>(1)).ok()?, r.get(2))))
        .collect())
}

/// Whether `cwd` is `folder` or inside it. A folder under `~` matches the same folder under any home
/// (`/home/<user>`, `/Users/<user>`, `/root`), since sessions report their folder in full.
fn inside(cwd: &str, folder: &str) -> bool {
    let under = |cwd: &str, folder: &str| {
        let folder = folder.trim_end_matches('/');
        cwd == folder || folder.is_empty() || cwd.strip_prefix(folder).is_some_and(|rest| rest.starts_with('/'))
    };
    if under(cwd, folder) {
        return true;
    }
    let Some(rest) = folder.strip_prefix('~') else { return false };
    let home = match cwd.strip_prefix("/home/").or(cwd.strip_prefix("/Users/")) {
        Some(after) => after.find('/').map_or(cwd.len(), |i| cwd.len() - after.len() + i),
        None if cwd == "/root" || cwd.starts_with("/root/") => 5,
        None => return false,
    };
    under(&cwd[home..], rest) || (rest.is_empty() && home == cwd.len())
}

/// The icon a session gets: its own rule, else the deepest folder rule on its node, else its project's.
pub fn icon_for(rules: &[(String, Value, String)], node: &str, s: &Value) -> Option<Value> {
    let id = s["sessionId"].as_str().unwrap_or_default();
    let own = format!("session:{id}@{node}");
    if let Some((_, icon, _)) = rules.iter().find(|(scope, _, _)| *scope == own) {
        return Some(icon.clone());
    }
    let cwd = s["cwd"].as_str().or(s["meta"]["cwd"].as_str()).unwrap_or_default();
    let folder = rules
        .iter()
        .filter_map(|(scope, icon, _)| {
            let (path, n) = scope.strip_prefix("folder:")?.rsplit_once('@')?;
            (n == node && !cwd.is_empty() && inside(cwd, path)).then_some((path.len(), icon))
        })
        .max_by_key(|(len, _)| *len);
    if let Some((_, icon)) = folder {
        return Some(icon.clone());
    }
    let project = s["meta"]["project"].as_str()?;
    rules
        .iter()
        .find(|(scope, _, _)| {
            let Some((p, n)) = scope.strip_prefix("project:").and_then(|p| p.rsplit_once('@')) else { return false };
            n == node && p.eq_ignore_ascii_case(project)
        })
        .map(|(_, icon, _)| icon.clone())
}

/// Give each session (carrying its `node`) the icon its rules give it.
pub async fn apply(db: &Db, tenant: &str, sessions: &mut [Value]) -> anyhow::Result<()> {
    let rules = rules(db, tenant).await?;
    if rules.is_empty() {
        return Ok(());
    }
    for s in sessions.iter_mut() {
        let node = s["node"].as_str().unwrap_or_default().to_string();
        // A picture is only ever the plane's copy: a rule from before the plane fetched them shows none.
        let fetched = |i: &Value| {
            i.get("site").is_none() && i["picture"].as_str().is_none_or(|p| p.starts_with(crate::icon_images::PREFIX))
        };
        if let Some(icon) = icon_for(&rules, &node, s).filter(fetched) {
            s["icon"] = icon;
        }
    }
    Ok(())
}

/// `link/icon` from `from_node`: set a rule, clear one, or list them.
pub async fn from_agent(app: &App, tenant: &str, from_node: &str, r: l::Icon) -> Result<Value, RpcError> {
    let plain = |c: &str| !c.is_empty() && !c.contains([':', '@']);
    if r.caller != "-" && !r.caller.strip_prefix("plugin:").map_or(plain(&r.caller), plain) {
        return Err(RpcError::invalid_params(format!("{} isn't a caller a node can name", r.caller)));
    }
    let caller = format!("{}@{from_node}", r.caller);
    // Only the rules for what the caller may see: its own node's, and another node's where it may read the session
    // (or, for a folder or project, `close` that node's sessions, as setting them needs).
    let list = || async {
        let mut out = Vec::new();
        let sources: std::collections::HashMap<String, String> = sqlx::query_as(
            "SELECT scope, source FROM icon_rules WHERE tenant = ? AND set_by = ? AND source IS NOT NULL",
        )
        .bind(tenant)
        .bind(&caller)
        .fetch_all(&app.db)
        .await
        .map_err(internal)?
        .into_iter()
        .collect();
        for (scope, icon, by) in rules(&app.db, tenant).await.map_err(internal)? {
            let node = scope.rsplit_once('@').map(|(_, n)| n).unwrap_or_default();
            let visible = node == from_node
                || match scope.strip_prefix("session:").and_then(|s| s.rsplit_once('@')) {
                    Some((id, node)) => {
                        crate::route::may_read_session(app, tenant, &caller, &format!("{id}@{node}"), Some(id), node)
                            .await
                    }
                    None => crate::authz::may_quietly(app, tenant, &caller, "close", &format!("*@{node}")).await,
                };
            if visible {
                let mut r = json!({"scope": scope, "icon": icon, "setBy": by});
                if by == caller {
                    r["source"] = json!(sources.get(&scope));
                }
                out.push(r);
            }
        }
        Ok::<_, RpcError>(json!({"rules": out}))
    };
    let Some(scope) = r.scope.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        if r.icon.is_some() || r.clear {
            return Err(RpcError::invalid_params("say what the icon is for: session:, folder: or project:"));
        }
        return list().await;
    };
    let icon = match (&r.icon, r.clear) {
        (Some(i), false) => Some(clean(i).map_err(RpcError::invalid_params)?),
        (None, true) => None,
        _ => return Err(RpcError::invalid_params("give an icon, or clear the rule: not both")),
    };
    let (stored, checked) = scope_of(app, tenant, from_node, &r, scope).await?;
    if let Some(target) = checked {
        crate::authz::check_why(app, tenant, &caller, "close", &target, r.justification.as_deref()).await?;
    }
    if icon.is_some() {
        let node = stored.rsplit_once('@').map(|(_, n)| n).unwrap_or_default();
        let n: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM icon_rules WHERE tenant = ? AND scope LIKE ? AND scope != ?")
                .bind(tenant)
                .bind(format!("%@{node}"))
                .bind(&stored)
                .fetch_one(&app.db)
                .await
                .map_err(internal)?;
        if n >= MAX_RULES {
            return Err(RpcError::refused(format!(
                "{node}'s sessions have {MAX_RULES} icon rules already: clear some"
            )));
        }
    }
    let reason = icon.as_ref().map_or("cleared".to_string(), Value::to_string);
    let (icon, source, image) = match icon {
        Some(i) => fetched(app, tenant, i).await?,
        None => (None, None, None),
    };
    let entry = Entry {
        decision: "changed".into(),
        subject: caller.clone(),
        verb: "icon".into(),
        target: stored.clone(),
        reason,
    };
    app.audit.record(&app.db, tenant, entry).await.map_err(internal)?;
    match icon {
        Some(icon) => {
            sqlx::query(
                "INSERT INTO icon_rules (tenant, scope, icon, set_by, updated_at, source, image) VALUES (?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT (tenant, scope) DO UPDATE SET icon = excluded.icon, set_by = excluded.set_by,
                 updated_at = excluded.updated_at, source = excluded.source, image = excluded.image",
            )
            .bind(tenant)
            .bind(&stored)
            .bind(icon.to_string())
            .bind(&caller)
            .bind(now_ms())
            .bind(source)
            .bind(image)
            .execute(&app.db)
            .await
            .map_err(internal)?;
        }
        None => {
            sqlx::query("DELETE FROM icon_rules WHERE tenant = ? AND scope = ?")
                .bind(tenant)
                .bind(&stored)
                .execute(&app.db)
                .await
                .map_err(internal)?;
        }
    }
    crate::icon_images::forget_unused(&app.db, tenant).await.map_err(internal)?;
    app.links.fleet_touched();
    list().await
}

/// A picture or site icon fetched by the plane: the rule names the copy (`picture: /v1/icons/<hash>`) and keeps the
/// source; a library icon or text as it is. A fetch that fails refuses the rule, with why.
async fn fetched(
    app: &App,
    tenant: &str,
    mut icon: Value,
) -> Result<(Option<Value>, Option<String>, Option<String>), RpcError> {
    let got = match (icon["picture"].as_str(), icon["site"].as_str()) {
        (Some(url), _) => Some((format!("picture:{url}"), crate::icon_images::picture(&app.db, tenant, url).await)),
        (_, Some(host)) => Some((format!("site:{host}"), crate::icon_images::site(&app.db, tenant, host).await)),
        _ => None,
    };
    let Some((source, hash)) = got else { return Ok((Some(icon), None, None)) };
    let hash = hash.map_err(RpcError::invalid_params)?;
    if let Some(o) = icon.as_object_mut() {
        o.remove("site");
        o.insert("picture".into(), json!(format!("{}{hash}", crate::icon_images::PREFIX)));
    }
    Ok((Some(icon), Some(source), Some(hash)))
}

/// The rule's scope as stored, and the target to check `close` on (None: the caller may without asking).
async fn scope_of(
    app: &App,
    tenant: &str,
    from_node: &str,
    r: &l::Icon,
    scope: &str,
) -> Result<(String, Option<String>), RpcError> {
    if let Some(to) = scope.strip_prefix("session:") {
        let (id, node, tab, _) = crate::notify::resolve(app, tenant, from_node, &r.caller, to, None).await?;
        let check = (node != from_node).then(|| format!("{}@{node}", tab.as_deref().unwrap_or(&id)));
        return Ok((format!("session:{id}@{node}"), check));
    }
    if let Some(f) = scope.strip_prefix("folder:") {
        let (path, node) = match f.rsplit_once('@') {
            Some((p, n)) if !n.is_empty() => (p, n.to_string()),
            _ => (f, from_node.to_string()),
        };
        let path = path.trim_end_matches('/');
        if !(path.starts_with('/') || path.starts_with('~')) || path.contains("..") {
            return Err(RpcError::invalid_params("a folder is a full path, such as ~/code/site or /srv/app"));
        }
        let check = (node != from_node).then(|| format!("*@{node}"));
        return Ok((format!("folder:{path}@{node}"), check));
    }
    if let Some(p) = scope.strip_prefix("project:") {
        // One node's sessions of the project: project names are each node's own words.
        let (p, node) = match p.rsplit_once('@') {
            Some((p, n)) if !n.is_empty() => (p.trim(), n.to_string()),
            _ => (p.trim(), from_node.to_string()),
        };
        if p.is_empty() || p.len() > 100 || p.contains('@') {
            return Err(RpcError::invalid_params("a project is its name, 100 characters at most"));
        }
        if node != from_node {
            return Ok((format!("project:{p}@{node}"), Some(format!("*@{node}"))));
        }
        let sessions = crate::db::node_sessions(&app.db, tenant, from_node).await.map_err(internal)?;
        let ours = sessions.iter().any(|s| s["meta"]["project"].as_str().is_some_and(|sp| sp.eq_ignore_ascii_case(p)));
        if !ours {
            return Err(RpcError::refused(format!("no session on {from_node} is under {p}")));
        }
        return Ok((format!("project:{p}@{node}"), None));
    }
    Err(RpcError::invalid_params("an icon is for session:<name>, folder:<path>[@<node>] or project:<name>[@<node>]"))
}

#[cfg(test)]
#[path = "icon_rules_tests.rs"]
mod tests;
