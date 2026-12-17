//! Sessions as the CLI's `sessions`, `fleet` and `find` list them, and the MCP tools of the same names (sc-8854): one
//! flat, documented record each, filtered the same way everywhere.
//!
//! A record: `{sessionId, node, tab, cwd, status, input, lastActiveAt, running}`, plus `project` and `model` when known,
//! `usageTier` for an optional session, `paused: {until, why}` while it's paused for usage (and `summary` from `find`).
//! `status` is the session's own (`idle`, `working`, `blocked`...), `limited` for one stopped at its usage limit
//! (sc-13011), `paused` for one its usage tier stopped until usage recovers (sc-13288), or `ended`. `--raw` keeps the node's or control
//! plane's own view.

use serde_json::{Value, json};

/// What to keep.
#[derive(Debug, Clone, Default)]
pub struct Filter {
    /// A tab name, `*` matching any run of characters.
    pub tab: Option<String>,
    pub node: Option<String>,
    /// `idle`, `working`, `blocked`, `limited`, `paused`, `ended`... (`ended` keeps ended sessions; any other only running ones).
    pub status: Option<String>,
    /// Only sessions active at or after this (milliseconds since 1970).
    pub since_ms: Option<i64>,
    /// Ended sessions too (implied by `status: ended`).
    pub all: bool,
}

/// A running session's status as lists show it: its own, except `limited` for one blocked on its harness's
/// usage-limit menu ([`crate::ext::is_usage_limit_prompt`]). That menu waits for usage, not for the person
/// (sc-13011), as the dashboard and the phone show it.
pub fn shown_status(meta: &Value) -> &str {
    match meta["status"].as_str() {
        Some("blocked") if crate::ext::is_usage_limit_prompt(&meta["prompt"]) => "limited",
        Some(s) => s,
        None => "unknown",
    }
}

/// One session of a node's list or the fleet view (`{sessionId, cwd, ended, meta: {tab, status, ...}}`, on `node`) as
/// a flat record.
pub fn flat(s: &Value, node: &str) -> Value {
    if s.get("meta").is_none() && s.get("running").is_some() {
        // Already flat (`find`).
        return s.clone();
    }
    let m = &s["meta"];
    let running = s["ended"].is_null() && m["running"].as_bool() != Some(false);
    let paused = s["pausedForUsage"].as_object().filter(|_| running);
    let status = match (running, paused) {
        (false, _) => "ended",
        (true, Some(_)) => "paused",
        (true, None) => shown_status(m),
    };
    let last = m["statusChangedAt"].as_str().or(s["ended"]["at"].as_str()).or(s["updatedAt"].as_str());
    let mut r = json!({
        "sessionId": s["sessionId"], "node": s["node"].as_str().unwrap_or(node), "tab": m["tab"], "cwd": s["cwd"],
        "status": status, "lastActiveAt": last, "running": running,
    });
    // Its input line: `empty`, `draft` (typed and not sent), `suggestion` (only the agent's grey suggestion) or
    // `unknown` (not read: another agent, a menu over it, or an ended session).
    r["input"] = json!(if running { m["input"].as_str().unwrap_or("unknown") } else { "unknown" });
    // Its project, only on a node that groups sessions (`projects:`).
    if let Some(p) = m["project"].as_str() {
        r["project"] = json!(p);
    }
    // The model it's on (`Opus 5.5`), as its harness reported it (`meta.model`), while it runs.
    if let Some(model) = m["model"]["name"].as_str().filter(|_| running) {
        r["model"] = json!(model);
    }
    // An optional session's usage tier, and while it's paused for usage, until when and why (sc-13288).
    if let Some(t) = s["usageTier"].as_u64() {
        r["usageTier"] = json!(t);
    }
    if let Some(p) = paused {
        r["paused"] = json!({"until": p.get("until"), "why": p.get("why")});
    }
    r
}

/// Whether a flat record passes `f`.
pub fn keep(r: &Value, f: &Filter) -> bool {
    let s = |k: &str| r[k].as_str().unwrap_or_default();
    let running = r["running"].as_bool().unwrap_or(false);
    let wants_ended = f.status.as_deref() == Some("ended");
    if !running && !(f.all || wants_ended) {
        return false;
    }
    if let Some(st) = &f.status
        && s("status") != st
    {
        return false;
    }
    if f.tab.as_deref().is_some_and(|t| !glob(t, s("tab"))) || f.node.as_deref().is_some_and(|n| n != s("node")) {
        return false;
    }
    if let Some(since) = f.since_ms {
        let at = s("lastActiveAt").parse::<jiff::Timestamp>().map(|t| t.as_millisecond()).unwrap_or(0);
        if at < since {
            return false;
        }
    }
    true
}

/// Every session of a node's list (`{node, sessions}`) or the fleet view (`{sessions}`), flat and filtered.
pub fn list(v: &Value, f: &Filter) -> Vec<Value> {
    let node = v["node"].as_str().unwrap_or_default();
    v["sessions"].as_array().into_iter().flatten().map(|s| flat(s, node)).filter(|r| keep(r, f)).collect()
}

/// A record through a `--format` template: `{field}` is the field's value (empty when it has none), `\t` and `\n`
/// a tab and a line break.
pub fn format(r: &Value, template: &str) -> String {
    let mut out = String::new();
    let mut rest = template.replace("\\t", "\t").replace("\\n", "\n");
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let Some(close) = rest[open..].find('}') else {
            out.push_str(&rest[open..]);
            return out;
        };
        let field = &rest[open + 1..open + close];
        out.push_str(&match &r[field] {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            v => v.to_string(),
        });
        rest = rest[open + close + 1..].to_string();
    }
    out.push_str(&rest);
    out
}

/// Whether `text` matches `pattern`, where `*` matches any run of characters.
pub fn glob(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) || text.len() < first.len() + last.len() || !text.ends_with(last) {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    for p in &parts[1..parts.len() - 1] {
        match rest.find(p) {
            Some(i) => rest = &rest[i + p.len()..],
            None => return false,
        }
    }
    true
}

/// `--since` as milliseconds since 1970: a duration back from now (`2h`, `3d`) or a date and time.
pub fn since(text: &str) -> Result<i64, String> {
    if let Ok(t) = text.parse::<jiff::Timestamp>() {
        return Ok(t.as_millisecond());
    }
    let t = text.trim();
    let (n, unit) = t.split_at(t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len()));
    let n: i64 = n.parse().map_err(|_| format!("--since {text}: a duration (30m, 2h, 3d) or a time"))?;
    let secs = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        "w" => 7 * 86_400,
        _ => return Err(format!("--since {text}: a duration (30m, 2h, 3d) or a time")),
    };
    Ok(jiff::Timestamp::now().as_millisecond() - n * secs * 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_says_what_its_input_line_holds() {
        let v = json!({"node": "agents", "sessions": [
            {"sessionId": "a", "meta": {"tab": "a", "status": "idle", "input": "draft"}},
            {"sessionId": "b", "meta": {"tab": "b", "status": "idle", "input": "suggestion"}},
            {"sessionId": "c", "meta": {"tab": "c", "status": "idle", "harness": "codex"}},
            {"sessionId": "d", "ended": {"at": "2026-11-30T10:00:00Z"}, "meta": {"tab": "d", "input": "draft"}},
        ]});
        let all = list(&v, &Filter { all: true, ..Default::default() });
        let inputs: Vec<&str> = all.iter().map(|r| r["input"].as_str().unwrap()).collect();
        assert_eq!(inputs, ["draft", "suggestion", "unknown", "unknown"]);
    }

    #[test]
    fn sessions_are_flat_filtered_and_formatted_the_same_everywhere() {
        let v = json!({"node": "agents", "sessions": [
            {"sessionId": "a", "cwd": "/x", "meta": {"tab": "fleetlayer features", "status": "working", "statusChangedAt": "2026-12-02T10:00:00Z"}},
            {"sessionId": "b", "cwd": "/y", "meta": {"tab": "ds infra", "status": "idle", "statusChangedAt": "2026-12-01T10:00:00Z",
                "model": {"name": "Opus 5.5", "id": "claude-opus-5-5", "value": "opus"}}},
            {"sessionId": "c", "ended": {"at": "2026-11-30T10:00:00Z"}, "meta": {"tab": "fleetlayer old", "model": {"name": "Fable 5.2"}}},
        ]});
        let all = list(&v, &Filter::default());
        assert_eq!(all.len(), 2, "running only by default");
        assert_eq!(
            all[0],
            json!({"sessionId": "a", "node": "agents", "tab": "fleetlayer features", "cwd": "/x",
            "status": "working", "input": "unknown", "lastActiveAt": "2026-12-02T10:00:00Z", "running": true})
        );
        let f = |tab: Option<&str>, status: Option<&str>| Filter {
            tab: tab.map(Into::into),
            status: status.map(Into::into),
            ..Default::default()
        };
        assert_eq!(list(&v, &f(Some("fleetlayer *"), None)).len(), 1);
        let ended = list(&v, &f(None, Some("ended")));
        assert_eq!((ended.len(), ended[0]["sessionId"].as_str()), (1, Some("c")));
        assert_eq!(list(&v, &Filter { all: true, ..Default::default() }).len(), 3);
        assert_eq!(list(&v, &f(None, Some("idle")))[0]["sessionId"], "b");
        // The model shows while it runs, and never for an ended one, whose model may have changed since.
        assert_eq!(list(&v, &f(None, Some("idle")))[0]["model"], "Opus 5.5");
        assert!(ended[0].get("model").is_none() && all[0].get("model").is_none());
        let recent = Filter {
            since_ms: Some("2026-12-02T00:00:00Z".parse::<jiff::Timestamp>().unwrap().as_millisecond()),
            ..Default::default()
        };
        assert_eq!(list(&v, &recent).len(), 1);
        assert_eq!(list(&v, &Filter { node: Some("laptop".into()), ..Default::default() }).len(), 0);
        assert_eq!(format(&all[0], "{tab}\\t{status} {missing}"), "fleetlayer features\tworking ");
        assert!(since("2h").unwrap() < jiff::Timestamp::now().as_millisecond());
        assert!(since("soon").is_err());
    }

    /// A session paused for usage lists as `paused`, with its tier and until when, not as its idle or done status
    /// (sc-13288); once it has ended it's `ended`, pause or not.
    #[test]
    fn a_session_paused_for_usage_lists_as_paused() {
        let s = json!({"sessionId": "a", "node": "agents", "usageTier": 1,
            "pausedForUsage": {"since": "2026-12-17T00:42:19Z", "until": "2026-12-18T00:00:00Z", "why": "Claude usage is low"},
            "meta": {"tab": "worker", "status": "done"}});
        let r = flat(&s, "agents");
        assert_eq!((r["status"].as_str(), r["usageTier"].as_u64()), (Some("paused"), Some(1)));
        assert_eq!(r["paused"], json!({"until": "2026-12-18T00:00:00Z", "why": "Claude usage is low"}));
        assert!(keep(&r, &Filter { status: Some("paused".into()), ..Default::default() }));
        let mut ended = s.clone();
        ended["ended"] = json!({"at": "2026-12-17T01:00:00Z"});
        let r = flat(&ended, "agents");
        assert_eq!((r["status"].as_str(), r.get("paused")), (Some("ended"), None));
        let mut carried_on = s;
        carried_on.as_object_mut().unwrap().remove("pausedForUsage");
        let r = flat(&carried_on, "agents");
        assert_eq!((r["status"].as_str(), r["usageTier"].as_u64()), (Some("done"), Some(1)));
    }

    /// A session on its harness's usage-limit menu lists as `limited`, not `blocked` (sc-13011); a permission prompt
    /// carrying the menu's ID, or any other question, still lists as `blocked`.
    #[test]
    fn a_session_at_its_usage_limit_lists_as_limited() {
        let menu = |source: &str, kind: &str| {
            json!({"sessionId": "s", "ended": null, "meta": {"tab": "pve", "status": "blocked", "running": true,
                "prompt": {"id": format!("{}abc", crate::ext::USAGE_LIMIT_PROMPT), "kind": kind, "source": source}}})
        };
        let r = flat(&menu("screen", "question"), "agents");
        assert_eq!(r["status"], "limited");
        assert!(keep(&r, &Filter { status: Some("limited".into()), ..Default::default() }));
        assert!(!keep(&r, &Filter { status: Some("blocked".into()), ..Default::default() }));
        assert_eq!(flat(&menu("hook", "permission"), "agents")["status"], "blocked");
        assert_eq!(flat(&menu("screen", "permission"), "agents")["status"], "blocked");
        let question = json!({"status": "blocked", "prompt": {"id": "q1", "kind": "question", "source": "screen"}});
        assert_eq!(shown_status(&question), "blocked");
        assert_eq!(shown_status(&json!({})), "unknown");
    }
}
