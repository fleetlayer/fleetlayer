//! The Usage page's Models section (sc-10676): how many running sessions are on each model, each account's
//! allowance for that model beside them, and a form that moves the sessions you tick (or all of them) to another
//! model. The move is the same person-only act as the session page's Model control (`web::act`), once per session.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use super::{Account, allowance};
use crate::model::{Session, Snapshot};
use crate::views::{Ctx, esc, sec_head, tile};

/// How many sessions a row names before "and N more": the rest are still moved by "All".
const NAMED: usize = 12;

/// The sessions on one model.
pub(crate) struct Group<'a> {
    /// The value its harness takes (`opus`), or empty when the sessions' model has no such value.
    pub value: String,
    /// As its harness shows it (`Opus 5.5`).
    pub name: String,
    pub sessions: Vec<&'a Session>,
}

/// A session's model as the value its harness takes, when it reports one.
fn value_of(x: &Session) -> Option<&str> {
    x.meta.model.as_ref()?["value"].as_str().filter(|v| !v.is_empty())
}

/// The models a session can be moved to, as its node says (`capabilities.model.models`): `(value, name)`.
pub(crate) fn offered(x: &Session) -> Vec<(&str, &str)> {
    x.meta
        .capabilities
        .as_ref()
        .and_then(|c| c["model"]["models"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|m| Some((m["value"].as_str()?, m["name"].as_str()?)))
        .collect()
}

/// The live sessions that report a model, grouped by it, the most sessions first. A model with no value its harness
/// takes is grouped by its name.
pub(crate) fn groups(s: &Snapshot) -> Vec<Group<'_>> {
    let mut by: BTreeMap<String, Group<'_>> = BTreeMap::new();
    for x in s.live_sessions() {
        let Some(name) = x.model_name() else { continue };
        let value = value_of(x).unwrap_or_default();
        let key = if value.is_empty() { name.to_lowercase() } else { value.to_string() };
        let g = by.entry(key).or_insert_with(|| Group { value: value.into(), name: name.into(), sessions: vec![] });
        g.sessions.push(x);
    }
    let mut v: Vec<Group<'_>> = by.into_values().collect();
    for g in &mut v {
        g.sessions.sort_by_key(|x| x.address());
    }
    v.sort_by(|a, b| b.sessions.len().cmp(&a.sessions.len()).then(a.name.cmp(&b.name)));
    v
}

/// Each account's allowance for a model: the readings name a model by its family (`Fable`), a session by the value
/// its harness takes (`fable`).
fn limits(g: &Group<'_>, accounts: &[Account], now: i64) -> String {
    let mut o = String::new();
    for a in accounts {
        let w = a.models.iter().find(|(k, _)| !g.value.is_empty() && k.eq_ignore_ascii_case(&g.value)).map(|(_, w)| w);
        if let Some(w) = w {
            o.push_str(&allowance(&a.name, w, now));
        }
    }
    o
}

/// The form that moves a model's sessions: a tick box per session that can be moved, one for all of them, and the
/// model to move them to.
fn move_form(g: &Group<'_>, c: &Ctx) -> String {
    let movable: Vec<&&Session> = g.sessions.iter().filter(|x| !offered(x).is_empty()).collect();
    // Every model those sessions offer, but the one they're on.
    let mut to: Vec<(&str, &str)> = vec![];
    for (v, n) in movable.iter().flat_map(|x| offered(x)) {
        if v != g.value && !to.iter().any(|(have, _)| *have == v) {
            to.push((v, n));
        }
    }
    if movable.is_empty() || to.is_empty() {
        return String::new();
    }
    let mut boxes = String::new();
    for x in movable.iter().take(NAMED) {
        let _ = write!(
            boxes,
            r#"<label class="choice"><input type="checkbox" name="s" value="{}/{}"><span><span class="choice-title">{}</span></span></label>"#,
            esc(&x.node),
            esc(&x.session_id),
            esc(&x.address())
        );
    }
    let more = movable.len().saturating_sub(NAMED);
    let more = if more > 0 {
        format!(r#"<p class="hint">And {more} more: tick All to move those too.</p>"#)
    } else {
        String::new()
    };
    let all = if movable.len() > 1 {
        format!(
            r#"<label class="choice"><input type="checkbox" name="all" value="{}"><span><span class="choice-title">All {} on {}</span></span></label>"#,
            esc(&g.value),
            movable.len(),
            esc(&g.name)
        )
    } else {
        String::new()
    };
    let options: String =
        to.iter().map(|(v, n)| format!(r#"<option value="{}">{}</option>"#, esc(v), esc(n))).collect();
    format!(
        r#"<details class="fold model-move" data-keep="model-move/{}"><summary>Move sessions to another model</summary><form method="post" action="/_/models/move"><input type="hidden" name="csrf" value="{}"><input type="hidden" name="from" value="{}"><fieldset class="choices"><legend class="label">Which sessions</legend>{all}{boxes}</fieldset>{more}<label class="field"><span class="label">Move them to</span><select class="input" name="model">{options}</select></label><button type="submit" class="btn btn-sm">Move</button><p class="hint">Each change is for that session only: new sessions keep their default. A session that's working finishes its reply on the model it started on.</p></form></details>"#,
        esc(&g.value),
        esc(c.csrf),
        esc(&g.value),
    )
}

/// The section, or nothing when no running session reports its model.
pub(super) fn section(s: &Snapshot, accounts: &[Account], c: &Ctx, can_move: bool) -> String {
    let groups = groups(s);
    if groups.is_empty() {
        return String::new();
    }
    let unknown = s.live_sessions().filter(|x| x.model_name().is_none() && !offered(x).is_empty()).count();
    let mut o = String::from(r#"<section aria-labelledby="use-models" id="models">"#);
    o.push_str(&sec_head("use-models", "Models", Some(groups.len()), None));
    o.push_str(r#"<div class="list">"#);
    for g in &groups {
        let n = g.sessions.len();
        let meters = limits(g, accounts, c.now);
        let meters =
            if meters.is_empty() { String::new() } else { format!(r#"<div class="meters use-meters">{meters}</div>"#) };
        let form = if can_move { move_form(g, c) } else { String::new() };
        let _ = write!(
            o,
            r#"<div class="row" id="model-{}">{}<div class="row-body"><p class="row-title">{}</p><p class="row-sub">{} running</p>{meters}{form}</div></div>"#,
            esc(&g.value),
            tile("bolt", ""),
            esc(&g.name),
            crate::capacity::plural(n, "session"),
        );
    }
    o.push_str("</div>");
    if unknown > 0 {
        let _ = write!(
            o,
            r#"<p class="hint">{} yet to say which model {} on: a session resumed by hand says so with its next reply.</p>"#,
            crate::capacity::plural(unknown, "session"),
            if unknown == 1 { "it's" } else { "they're" }
        );
    }
    o + "</section>"
}

/// The sessions a move form asked for: the ticked ones (`node/id`), and with All, every session on `from` that can be
/// moved. Only live sessions whose node offers `to`; each once.
pub(crate) fn chosen<'a>(
    s: &'a Snapshot,
    ticked: &[(String, String)],
    all_of: Option<&str>,
    to: &str,
) -> Vec<&'a Session> {
    let mut v: Vec<&Session> = vec![];
    for x in s.live_sessions() {
        let ticked = ticked.iter().any(|(node, id)| *node == x.node && *id == x.session_id);
        let in_all = all_of.is_some_and(|from| x.model_name().is_some() && value_of(x).unwrap_or_default() == from);
        if (ticked || in_all) && offered(x).iter().any(|(v, _)| *v == to) {
            v.push(x);
        }
    }
    v.sort_by_key(|x| x.address());
    v.dedup_by_key(|x| (x.node.clone(), x.session_id.clone()));
    v
}

/// What a move did, in one message with its kind: every session moved is good news, some a warning, none an error.
/// `failed` names each session that didn't move, with why.
pub(crate) fn outcome(to: &str, moved: usize, already: usize, failed: &[(String, String)]) -> (&'static str, String) {
    let plural = crate::capacity::plural;
    let mut parts = vec![];
    if moved > 0 {
        parts.push(format!("Moved {} to {to}.", plural(moved, "session")));
    }
    if already > 0 {
        parts.push(format!("{} already on it.", plural(already, "session")));
    }
    if !failed.is_empty() {
        let mut why: Vec<String> =
            failed.iter().take(3).map(|(who, why)| format!("{who} ({})", why.trim_end_matches('.'))).collect();
        if failed.len() > 3 {
            why.push(format!("{} more", failed.len() - 3));
        }
        parts.push(format!("Not moved: {}.", why.join("; ")));
    }
    let kind = match (moved + already, failed.len()) {
        (_, 0) => "msg",
        (0, _) => "err",
        _ => "warn",
    };
    (kind, parts.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo() -> Snapshot {
        crate::demo::Demo::new().snapshot()
    }

    #[test]
    fn sessions_are_counted_per_model_beside_each_accounts_allowance_for_it() {
        let s = demo();
        let c =
            Ctx { can_act: false, csrf: "tok", now: crate::views::now_ms(), stepup: &|_: &str| None, here: "/usage" };
        let accounts = super::super::accounts(&s, "claude.usage", c.now);
        let g = groups(&s);
        assert_eq!((g[0].value.as_str(), g[0].name.as_str()), ("opus", "Opus 5.5"));
        let n = g[0].sessions.len();
        assert!(n > 1);
        let o = section(&s, &accounts, &c, true);
        assert!(o.contains(&format!("{n} sessions running")), "{o}");
        // The accounts' Opus weeks, never their Fable ones, beside the sessions on Opus.
        assert!(o.contains("92%") && o.contains("64%") && !o.contains("71%"), "{o}");
        assert!(o.contains(&format!("All {n} on Opus 5.5")) && o.contains(r#"name="s" value=""#), "{o}");
        // Someone who can't write to sessions sees the counts and the allowances, and no form.
        let o = section(&s, &accounts, &c, false);
        assert!(o.contains("92%") && !o.contains("<form"), "{o}");
        // No session says its model: no section.
        assert_eq!(section(&Snapshot::default(), &accounts, &c, true), "");
    }

    #[test]
    fn a_move_takes_the_ticked_sessions_or_all_on_a_model_that_offer_the_new_one() {
        let s = demo();
        let on_opus = groups(&s).remove(0).sessions.len();
        assert_eq!(chosen(&s, &[], Some("opus"), "fable").len(), on_opus);
        let one = groups(&s).remove(0).sessions[0];
        let ticked = vec![(one.node.clone(), one.session_id.clone())];
        assert_eq!(chosen(&s, &ticked, None, "fable").len(), 1);
        assert_eq!(chosen(&s, &ticked, Some("opus"), "fable").len(), on_opus, "ticked and in All: once");
        assert!(chosen(&s, &ticked, None, "gpt-6").is_empty(), "a model its node doesn't offer");
        assert!(chosen(&s, &[("nowhere".into(), "x".into())], None, "fable").is_empty());
        assert!(chosen(&s, &[], Some("fable"), "opus").is_empty(), "nothing is on Fable");
    }

    #[test]
    fn a_moves_message_names_its_kind_from_what_happened() {
        assert_eq!(outcome("Fable 5.2", 3, 0, &[]), ("msg", "Moved 3 sessions to Fable 5.2.".into()));
        assert_eq!(
            outcome("Fable 5.2", 1, 1, &[]),
            ("msg", "Moved 1 session to Fable 5.2. 1 session already on it.".into())
        );
        let failed = vec![("api@workers".to_string(), "it's waiting on a prompt.".to_string())];
        let (kind, words) = outcome("Fable 5.2", 2, 0, &failed);
        assert_eq!(kind, "warn", "partly worked: a warning");
        assert_eq!(words, "Moved 2 sessions to Fable 5.2. Not moved: api@workers (it's waiting on a prompt).");
        assert_eq!(outcome("Fable 5.2", 0, 0, &failed).0, "err");
        let many: Vec<(String, String)> = (0..5).map(|n| (format!("s{n}@a"), "busy".to_string())).collect();
        assert!(outcome("Fable", 0, 0, &many).1.ends_with("s2@a (busy); 2 more."));
    }
}
