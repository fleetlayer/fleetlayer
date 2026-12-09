//! The Leases page (sc-10266): every lease the leases plugin keeps, a tab per kind. Held, waiting and asking leases with
//! who holds them and why, a claim kind's payload as columns (a mail filter's account and query), whether the service
//! that acts on a claim reports it in place, and the leases that ended in the last day. It reads the plugin's
//! `lease.kind` readings, so a person sees the leases of the authorities whose node they may read.

use std::fmt::Write as _;

use serde_json::Value;

use crate::capacity::{iso_ms, newest};
use crate::model::{Reading, Snapshot};
use crate::views::{Ctx, addr, ago, empty, esc, page_head, sec_head, until};

fn enc(s: &str) -> String {
    form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// A claim's payload fields shown as columns, at most: the rest are in the lease's own `fleetlayer lease show`.
const PAYLOAD_COLUMNS: usize = 4;

/// What each lease claims, as the leases plugin answered the viewer (`crate::web::lease_end::claims`).
pub type Claims = crate::web::lease_end::Claims;

pub fn page(s: &Snapshot, c: &Ctx, kind: Option<&str>, claims: Option<&Claims>) -> String {
    let mut o =
        page_head("Leases", "What agents hold, wait for and let go of: build slots, mail filters and other claims.");
    let kinds = newest(s, "lease.kind");
    if kinds.is_empty() {
        o.push_str(&empty(
            "No leases",
            "The leases plugin isn't set up on a machine you can see, or it hasn't reported yet. Its guide is in the \
             docs: plugins/leases.",
        ));
        return o;
    }
    let live = |r: &Reading| r.data["leases"].as_array().map_or(0, Vec::len);
    // The tab asked for, else the first kind with a live lease, else the first.
    let current = kind
        .and_then(|k| kinds.iter().find(|r| r.key == k))
        .or_else(|| kinds.iter().find(|r| live(r) > 0))
        .unwrap_or(&kinds[0]);
    o.push_str(r#"<nav class="filters" aria-label="Kinds of lease">"#);
    for r in &kinds {
        let n = live(r);
        let _ = write!(
            o,
            r#"<a href="/leases?kind={}"{}>{}{}</a>"#,
            esc(&enc(&r.key)),
            if r.key == current.key { r#" aria-current="page""# } else { "" },
            esc(&r.key),
            if n > 0 { format!(r#" <span class="count">{n}</span>"#) } else { String::new() }
        );
    }
    o.push_str("</nav>");
    o.push_str(&kind_section(s, c, current, claims));
    o
}

/// A lease as this viewer may see it: what it claims (payload, reason, how it ended) from the leases plugin's answer to
/// them when there is one, and taken out when that answer hides it.
fn as_seen(r: &Reading, l: &Value, claims: Option<&Claims>) -> Value {
    let mut l = l.clone();
    let Some(seen) = l["id"].as_u64().and_then(|id| claims?.get(&(r.node.clone(), id))) else { return l };
    for k in ["payload", "reason", "detail"] {
        match seen.get(k) {
            Some(v) if seen["hidden"] != true => l[k] = v.clone(),
            _ => {
                if let Some(o) = l.as_object_mut() {
                    o.remove(k);
                }
            }
        }
    }
    if seen["hidden"] == true {
        l["hidden"] = Value::Bool(true);
        // Whose session it is, as the plugin told this viewer (another person's session, on its machine).
        if let Some(h) = seen.get("holder") {
            l["holder"] = h.clone();
        }
    }
    l
}

/// Where a lease's End button goes: its plugin's node and its kind's tab.
struct At<'a> {
    node: &'a str,
    kind: &'a str,
}

fn kind_section(s: &Snapshot, c: &Ctx, r: &Reading, claims: Option<&Claims>) -> String {
    let d = &r.data;
    let rows: Vec<Value> = d["leases"].as_array().into_iter().flatten().map(|l| as_seen(r, l, claims)).collect();
    let ended: Vec<Value> = d["ended"].as_array().into_iter().flatten().map(|l| as_seen(r, l, claims)).collect();
    let rows: Vec<&Value> = rows.iter().collect();
    let ended: Vec<&Value> = ended.iter().collect();
    let at = At { node: &r.node, kind: &r.key };
    let mut o = String::from(r#"<section aria-labelledby="lease-now">"#);
    o.push_str(&sec_head("lease-now", "Now", Some(rows.len()), None));
    let mut about = vec![];
    if let Some(desc) = d["description"].as_str() {
        about.push(desc.to_string());
    }
    if let Some(slots) = d["slots"].as_u64() {
        let held = d["held"].as_u64().unwrap_or(0);
        let waiting = d["waiting"].as_u64().unwrap_or(0);
        let mut line = format!("{held} of {slots} slot{} in use", if slots == 1 { "" } else { "s" });
        if waiting > 0 {
            let _ = write!(line, ", {waiting} waiting");
        }
        about.push(line);
    }
    if d["approval"].as_bool() == Some(true) {
        about.push("Each one starts once a person approves it".to_string());
    }
    if !about.is_empty() {
        let _ = write!(o, r#"<p class="lease-note">{}</p>"#, esc(&note(&about)));
    }
    let columns = payload_columns(rows.iter().chain(ended.iter()).copied());
    // A kind whose claims a service applies (its `applier`, sc-10264) gets a column saying whether each one is in
    // place: applied, not yet, or not applied (the lease ended with the service's reason).
    let applied = d["applier"].as_bool() == Some(true)
        || rows.iter().any(|l| l["appliedAt"].is_string())
        || ended.iter().any(|l| l["why"] == "not_applied");
    if rows.is_empty() {
        o.push_str(&empty("Nobody holds or waits", "Leases of this kind show here while they're held or waiting."));
    } else {
        o.push_str(&table(s, c, &at, &rows, &columns, applied, false));
    }
    o.push_str("</section>");
    if !ended.is_empty() {
        o.push_str(r#"<section aria-labelledby="lease-ended">"#);
        o.push_str(&sec_head("lease-ended", "Ended in the last day", Some(ended.len()), None));
        o.push_str(&table(s, c, &at, &ended, &columns, applied, true));
        o.push_str("</section>");
    }
    o
}

/// The payload fields of a claim kind's leases, in the order they first appear.
fn payload_columns<'a>(leases: impl Iterator<Item = &'a Value>) -> Vec<String> {
    let mut cols: Vec<String> = vec![];
    for l in leases {
        for k in l["payload"].as_object().into_iter().flat_map(|m| m.keys()) {
            if !cols.contains(k) && cols.len() < PAYLOAD_COLUMNS {
                cols.push(k.clone());
            }
        }
    }
    cols
}

fn table(s: &Snapshot, c: &Ctx, to: &At, leases: &[&Value], columns: &[String], applied: bool, ended: bool) -> String {
    let mut o = String::from(
        r#"<div class="list"><div class="table-wrap"><table class="lease-table"><thead><tr><th>Lease</th>"#,
    );
    for k in columns {
        let _ = write!(o, "<th>{}</th>", esc(&words(k)));
    }
    if applied {
        o.push_str("<th>In place</th>");
    }
    o.push_str("<th>Holder</th><th>Reason</th>");
    o.push_str(if ended { "<th>Ended</th><th>How</th>" } else { "<th>Since</th><th>Ends</th>" });
    // Release (or Cancel, while it waits) for someone who may act here; the leases plugin decides whether they may
    // end that one (its holder's owner, or an admin).
    let can_end = !ended && c.can_act;
    if can_end {
        o.push_str(r#"<th><span class="visually-hidden">End</span></th>"#);
    }
    o.push_str("</tr></thead><tbody>");
    for l in leases {
        let id = l["id"].as_u64().unwrap_or(0);
        let phase = l["phase"].as_str().unwrap_or("");
        let _ = write!(o, r#"<tr><td><span class="mono">#{id}</span> {}</td>"#, phase_pill(phase, ended));
        for k in columns {
            let _ = write!(o, "<td>{}</td>", value(&l["payload"][k.as_str()]));
        }
        if applied {
            let _ = write!(o, "<td>{}</td>", applied_words(l, ended));
        }
        let holder = l["holder"].as_str().unwrap_or("");
        let _ = write!(
            o,
            "<td>{}</td><td class=\"lease-wrap\">{}</td>",
            holder_link(s, holder),
            esc(l["reason"].as_str().unwrap_or(""))
        );
        let at = |k: &str| l[k].as_str().and_then(iso_ms);
        if ended {
            let how = l["whyWords"].as_str().or(l["why"].as_str()).unwrap_or("");
            let detail = l["detail"].as_str().map(|d| format!(": {d}")).unwrap_or_default();
            let by = l["by"].as_str().map(|b| format!(" by {}", addr(b))).unwrap_or_default();
            let _ = write!(
                o,
                "<td class=\"nowrap\">{}</td><td class=\"lease-wrap\">{}{}{}</td>",
                at("endedAt").map(|t| ago(t, c.now)).unwrap_or_default(),
                esc(how),
                esc(&detail),
                by
            );
        } else {
            let since = at("startedAt").or_else(|| at("requestedAt")).map(|t| ago(t, c.now)).unwrap_or_default();
            let ends = match (phase, at("expiresAt")) {
                (_, Some(t)) => until(t, c.now),
                ("held", None) if l["sessionLong"] == true => "while its session works".to_string(),
                ("asking", _) if l["approval"].is_string() => {
                    r#"<a href="/needs-you">waits for approval</a>"#.to_string()
                }
                _ => String::new(),
            };
            // "in 3 h 35 min" on one line (craftsman, 9 Dec).
            let _ = write!(o, r#"<td class="nowrap">{}</td><td class="nowrap">{}</td>"#, esc(&since), ends);
        }
        if can_end {
            o.push_str("<td>");
            // Not offered on a lease this viewer can't read whole: someone who can't read its holder's session can't
            // close it either.
            if l["hidden"] != true {
                let _ = write!(
                    o,
                    r#"<form class="row-actions" method="post" action="/_/leases/{}/{id}/end"><input type="hidden" name="csrf" value="{}"><input type="hidden" name="kind" value="{}"><button class="btn btn-sm">{}</button></form>"#,
                    esc(&enc(to.node)),
                    esc(c.csrf),
                    esc(to.kind),
                    if phase == "held" { "Release" } else { "Cancel" }
                );
            }
            o.push_str("</td>");
        }
        o.push_str("</tr>");
    }
    o.push_str("</tbody></table></div></div>");
    o
}

fn phase_pill(phase: &str, ended: bool) -> String {
    let (word, tone) = match (phase, ended) {
        (_, true) => ("ended", "pill-quiet"),
        ("held", _) => ("held", "pill-ok"),
        ("waiting", _) => ("waiting", "pill-warn"),
        ("asking", _) => ("asking", "pill-warn"),
        (other, _) => (other, "pill-quiet"),
    };
    format!(r#"<span class="pill {tone}">{}</span>"#, esc(word))
}

/// Whether the service that acts on a claim has it in place: yes, not yet (held and not reported), or not applied (it
/// ended with the service's reason, in the How column).
fn applied_words(l: &Value, ended: bool) -> String {
    if l["appliedAt"].is_string() {
        r#"<span class="pill pill-ok">yes</span>"#.to_string()
    } else if l["why"] == "not_applied" {
        r#"<span class="pill pill-bad">not applied</span>"#.to_string()
    } else if !ended && l["phase"] == "held" {
        r#"<span class="pill pill-warn">not yet</span>"#.to_string()
    } else {
        "—".to_string()
    }
}

/// A payload value: text as it is, in code type when it reads like a query; anything else as JSON.
fn value(v: &Value) -> String {
    match v {
        Value::Null => "—".to_string(),
        Value::String(t) if t.contains(':') || t.contains(' ') => format!("<code>{}</code>", esc(t)),
        Value::String(t) => esc(t),
        other => format!("<code>{}</code>", esc(&other.to_string())),
    }
}

/// The holder, linked to its session's page when it's a live session this viewer can see.
fn holder_link(s: &Snapshot, holder: &str) -> String {
    match s.live_sessions().find(|x| x.address() == holder) {
        Some(x) => {
            // Its name, then "on" with its machine as one piece, so a narrow cell breaks only before "on".
            format!(
                r#"<a href="/sessions/{}/{}">{}</a>"#,
                esc(&enc(&x.node)),
                esc(&enc(&x.session_id)),
                crate::names::session_title(x)
            )
        }
        // A session that isn't running any more reads the same way, without the link.
        None => crate::names::asker_title(holder),
    }
}

/// A payload key as a column heading: `filterId` → "Filter id", `account` → "Account".
fn words(key: &str) -> String {
    let mut out = String::new();
    for (i, ch) in key.chars().enumerate() {
        if i == 0 {
            out.extend(ch.to_uppercase());
        } else if ch.is_uppercase() {
            out.push(' ');
            out.extend(ch.to_lowercase());
        } else if ch == '_' || ch == '-' {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out
}

/// The sentences about a kind, each ended once: a kind's own description may already end in a full stop.
fn note(parts: &[String]) -> String {
    let mut s =
        parts.iter().map(|p| p.trim().trim_end_matches('.')).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(". ");
    s.push('.');
    s
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_description_ending_in_a_full_stop_gets_one() {
        let parts = ["Keeps CI emails out.".to_string(), "2 of 3 slots in use".to_string()];
        assert_eq!(super::note(&parts), "Keeps CI emails out. 2 of 3 slots in use.");
    }

    use super::*;

    fn no_stepup(_: &str) -> Option<String> {
        None
    }

    fn ctx() -> Ctx<'static> {
        Ctx { can_act: true, csrf: "", now: crate::views::now_ms(), stepup: &no_stepup, here: "/leases" }
    }

    /// A tab per kind, a mail filter's account and query as columns, whether each filter is in place, the one waiting
    /// for approval, and the last day's ended ones with how they ended.
    #[test]
    fn each_kind_has_a_tab_and_a_claim_says_whether_it_is_in_place() {
        let s = crate::demo::Demo::new().snapshot();
        let body = page(&s, &ctx(), Some("mail-filter"), None);
        for want in [
            r#"<a href="/leases?kind=mail-filter" aria-current="page">mail-filter"#,
            r#"<a href="/leases?kind=build-server">build-server"#,
            "<th>Account</th><th>Query</th><th>In place</th>",
            "<code>from:ci@example.com subject:api</code>",
            r#"<span class="pill pill-warn">not yet</span>"#,
            r#"<a href="/needs-you">waits for approval</a>"#,
            "Ended in the last day",
            r#"<span class="pill pill-bad">not applied</span>"#,
            "no account named personal",
        ] {
            assert!(body.contains(want), "{want}\n{body}");
        }
        // With no tab asked for, the first kind with a live lease; a slot kind says how many slots are in use and has
        // no service applying it.
        let body = page(&s, &ctx(), None, None);
        assert!(body.contains("2 of 2 slots in use, 3 waiting"), "{body}");
        assert!(!body.contains("In place"), "{body}");
        // An unknown tab falls back the same way.
        assert!(page(&s, &ctx(), Some("nope"), None).contains("2 of 2 slots in use"));
    }

    /// Release for a held lease and Cancel for a waiting or asking one, to someone who may act here; what the leases
    /// plugin hid from this viewer is taken out of the row, and such a lease has no button (sc-10266).
    #[test]
    fn a_lease_ends_from_its_row_and_what_the_viewer_may_not_read_is_hidden() {
        let s = crate::demo::Demo::new().snapshot();
        let body = page(&s, &ctx(), Some("mail-filter"), None);
        assert!(body.contains(r#"action="/_/leases/edge/518/end""#) && body.contains(">Cancel</button>"), "{body}");
        assert!(body.contains(">Release</button>"), "{body}");
        assert!(body.contains(r#"<input type="hidden" name="kind" value="mail-filter">"#), "{body}");
        let looking = Ctx { can_act: false, ..ctx() };
        assert!(!page(&s, &looking, Some("mail-filter"), None).contains("/end\""), "no buttons without acting");
        // The plugin told this viewer 518 isn't theirs to read: its reason and payload go, and so does its button.
        let mut claims = Claims::new();
        let someone = "another person's session@workers";
        claims.insert(("edge".into(), 518), serde_json::json!({"id": 518, "hidden": true, "holder": someone}));
        let body = page(&s, &ctx(), Some("mail-filter"), Some(&claims));
        assert!(!body.contains("gateway deploy emails") && !body.contains("infra@workers"), "{body}");
        assert!(!body.contains(r#"action="/_/leases/edge/518/end""#), "{body}");
        assert!(body.contains(">Release</button>"), "the others keep theirs: {body}");
        // A lease the plugin shows whole takes its words from that answer.
        claims.insert(("edge".into(), 518), serde_json::json!({"id": 518, "reason": "as the plugin says it"}));
        assert!(page(&s, &ctx(), Some("mail-filter"), Some(&claims)).contains("as the plugin says it"));
    }

    #[test]
    fn column_headings_read_as_words() {
        assert_eq!(words("account"), "Account");
        assert_eq!(words("filterId"), "Filter id");
        assert_eq!(words("from_address"), "From address");
    }
}
