//! Session settings on the Sessions page (Nathan, 8 Dec 2026, his round 1 choice A): a Sessions | Models switcher,
//! the Models tab (how many running sessions are on each model, each account's allowance for that model beside them,
//! sc-10676), and the Change settings panel, which changes the settings of the sessions you tick: a list with its own
//! scroll and a filter that keeps the ticks (`dashboard.js`), then each setting with Keep first. Today the one setting
//! is the model, the same person-only act as the session page's Model control (`web::act`), once per session; the
//! context window, permission mode and effort join it as the nodes learn to change them.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::capacity::resets_at;
use crate::model::{Session, Snapshot};
use crate::usage::{Account, Window};
use crate::views::{Ctx, esc, tile};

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
            o.push_str(&meter(&a.name, w, now));
        }
    }
    o
}

/// One account's meter for a model. Unlike Usage, a nearly spent allowance here is amber, never red: running low is
/// a reason to move sessions, not a failure (DESIGN.md keeps red for failures).
fn meter(name: &str, w: &Window, now: i64) -> String {
    let when = w.1.map(|t| resets_at(t, now)).unwrap_or_default();
    let m = crate::capacity::meter(name, w.0, &format!("{:.0}%", w.0), 75.0, f64::INFINITY, &when);
    m.replacen("</div>", &format!(r#"<span class="when">{}</span></div>"#, esc(&when)), 1)
}

/// The Sessions page's head: its title and summary, and the switcher between the list and the Models tab.
pub(crate) fn head(summary_html: &str, models: bool) -> String {
    let cur = |on: bool| if on { r#" aria-current="page""# } else { "" };
    format!(
        r#"<div class="page-head page-head-row"><div class="page-head-text"><h1>Sessions</h1><p class="summary">{summary_html}</p></div><nav class="segmented" aria-label="Show"><a href="/sessions"{}>Sessions</a><a href="/sessions?tab=models"{}>Models</a></nav></div>"#,
        cur(!models),
        cur(models)
    )
}

/// The sessions whose settings can be changed here: live, and their node says what they can be moved to.
fn changeable(s: &Snapshot) -> Vec<&Session> {
    let mut v: Vec<&Session> = s.live_sessions().filter(|x| !offered(x).is_empty()).collect();
    v.sort_by_key(|x| (x.name(), x.node.clone()));
    v
}

/// The Change settings button beside the search, or nothing when no session's settings can be changed here or the
/// viewer may not change them.
pub(crate) fn button(s: &Snapshot, can_change: bool, open: bool) -> String {
    if !can_change || changeable(s).is_empty() {
        return String::new();
    }
    let (href, on) = if open { ("/sessions", " is-on") } else { ("/sessions?settings=1", "") };
    format!(
        r#"<a class="btn btn-sm{on}" href="{href}" aria-expanded="{open}" aria-controls="settings">{}Change settings</a>"#,
        crate::icons::icon("adjustments-horizontal")
    )
}

/// A form field that picks one of a few fixed choices (DESIGN.md: up to about 6), as a segmented control of radios:
/// `(value, label)` each, `chosen` checked, `after` (markup) under it. The form's value is the same as a select's.
pub(crate) fn segmented_field(name: &str, label: &str, choices: &[(&str, &str)], chosen: &str, after: &str) -> String {
    let mut o = format!(
        r#"<fieldset class="field seg-field"><legend class="label">{}</legend><div class="segmented">"#,
        esc(label)
    );
    for (v, l) in choices {
        let _ = write!(
            o,
            r#"<label><input type="radio" name="{}" value="{}"{}><span>{}</span></label>"#,
            esc(name),
            esc(v),
            if *v == chosen { " checked" } else { "" },
            esc(l)
        );
    }
    o + "</div>" + after + "</fieldset>"
}

/// One setting as a segmented control, Keep first and chosen: `(value, label)` for the rest.
fn setting(name: &str, label: &str, choices: &[(&str, &str)]) -> String {
    let mut o = format!(
        r#"<fieldset class="settings-field"><legend class="label">{}</legend><div class="segmented segmented-pick">"#,
        esc(label)
    );
    let keep = std::iter::once(("", "Keep"));
    for (v, l) in keep.chain(choices.iter().copied()) {
        let _ = write!(
            o,
            r#"<label><input type="radio" name="{name}" value="{}" data-label="{}"{}><span>{}</span></label>"#,
            esc(v),
            esc(l),
            if v.is_empty() { " checked" } else { "" },
            esc(l)
        );
    }
    o + "</div></fieldset>"
}

/// The Change settings panel (`?settings=1`): every session whose settings can be changed, ticked when it's on
/// `model` (the Models tab's "Change these"), a filter over them, and each setting with Keep first. Kept
/// by the live view once anything in it is touched (`data-keep`), so a refresh never loses the ticks or the filter.
pub(crate) fn panel(s: &Snapshot, c: &Ctx, model: Option<&str>) -> String {
    let all = changeable(s);
    if all.is_empty() {
        return String::new();
    }
    let mut items = String::new();
    let mut ticked = 0;
    for x in &all {
        let on = model.is_some_and(|m| !m.is_empty() && value_of(x) == Some(m));
        ticked += usize::from(on);
        let model_name = x.model_name().unwrap_or_default();
        let _ = write!(
            items,
            r#"<label class="pick-item" data-text="{}"><input type="checkbox" name="s" value="{}/{}"{}><span class="pick-name"><span class="pick-title">{}</span> <span class="pick-node">on {}</span></span>{}</label>"#,
            esc(&format!("{} {} {}", x.name(), x.node, model_name).to_lowercase()),
            esc(&x.node),
            esc(&x.session_id),
            if on { " checked" } else { "" },
            esc(&x.name()),
            esc(&x.node),
            if model_name.is_empty() {
                String::new()
            } else {
                format!(r#"<span class="tag">{}</span>"#, esc(model_name))
            },
        );
    }
    // Every model the sessions here can be moved to, in the order their nodes give.
    let mut models: Vec<(&str, &str)> = vec![];
    for (v, n) in all.iter().flat_map(|x| offered(x)) {
        if !models.iter().any(|(have, _)| *have == v) {
            models.push((v, n));
        }
    }
    let total = all.len();
    format!(
        r#"<section class="settings" id="settings" data-keep="settings" aria-labelledby="settings-title"><form method="post" action="/_/sessions/settings" class="settings-form"><input type="hidden" name="csrf" value="{csrf}"><header class="settings-head"><h2 id="settings-title">Change settings</h2><a class="btn btn-sm btn-ghost" href="/sessions" aria-label="Close">{x}</a></header><div class="settings-body"><div class="settings-pick"><div class="settings-filter">{search}<input class="input" type="search" placeholder="Filter by name, machine or model" aria-label="Filter the sessions" data-pick-filter></div><p class="settings-bar"><span data-pick-count><b>{ticked}</b> of {total} selected</span><span class="settings-hidden" data-pick-hidden hidden></span><span class="settings-links"><button type="button" class="link" data-pick="shown">Select shown</button><button type="button" class="link" data-pick="only">Only selected</button><button type="button" class="link" data-pick="none">Clear</button></span></p><div class="pick-list" role="group" aria-label="Sessions">{items}</div></div><div class="settings-set">{model_field}</div></div><footer class="settings-foot"><p class="settings-say" data-pick-say>Tick sessions and pick a setting.</p><button type="submit" class="btn btn-primary" data-pick-apply disabled>Apply</button></footer></form></section>"#,
        csrf = esc(c.csrf),
        x = crate::icons::icon("x"),
        search = crate::icons::icon("search"),
        model_field = setting("model", "Model", &models),
    )
}

/// The Models tab: each model's sessions beside each account's allowance for it, and a way to change those sessions'
/// settings. Nothing to say when no running session reports its model.
pub(crate) fn models_page(s: &Snapshot, accounts: &[Account], c: &Ctx, can_change: bool) -> String {
    let groups = groups(s);
    let live = s.live_sessions().count();
    let mut o = head(&esc(&format!("{} running across the fleet.", crate::capacity::plural(live, "session"))), true);
    if groups.is_empty() {
        o.push_str(r#"<div class="list">"#);
        o.push_str(&crate::views::empty(
            "No running session has said its model yet",
            "Each Claude Code session says its model with its next reply.",
        ));
        return o + "</div>";
    }
    let unknown = s.live_sessions().filter(|x| x.model_name().is_none() && !offered(x).is_empty()).count();
    o.push_str(r#"<div class="list">"#);
    for g in &groups {
        let n = g.sessions.len();
        let meters = limits(g, accounts, c.now);
        let meters =
            if meters.is_empty() { String::new() } else { format!(r#"<div class="meters use-meters">{meters}</div>"#) };
        let change = if can_change && !g.value.is_empty() && g.sessions.iter().any(|x| !offered(x).is_empty()) {
            format!(
                r#"<div class="row-end"><a class="btn btn-sm" href="/sessions?settings=1&amp;model={}">Change settings</a></div>"#,
                esc(&g.value)
            )
        } else {
            String::new()
        };
        let _ = write!(
            o,
            r#"<div class="row" id="model-{}">{}<div class="row-body"><p class="row-title">{}</p><p class="row-sub">{} running</p>{meters}</div>{change}</div>"#,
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
            r#"<p class="hint">{} which model {} on yet. {} with {} next reply.</p>"#,
            if unknown == 1 { "1 session hasn't said".to_string() } else { format!("{unknown} sessions haven't said") },
            if unknown == 1 { "it's" } else { "they're" },
            if unknown == 1 { "It will" } else { "They will" },
            if unknown == 1 { "its" } else { "their" }
        );
    }
    o
}

/// The sessions the panel ticked (`node/id`) that can be moved to `to`: live, their node offers it; each once.
pub(crate) fn chosen<'a>(s: &'a Snapshot, ticked: &[(String, String)], to: &str) -> Vec<&'a Session> {
    let mut v: Vec<&Session> = s
        .live_sessions()
        .filter(|x| ticked.iter().any(|(node, id)| *node == x.node && *id == x.session_id))
        .filter(|x| offered(x).iter().any(|(v, _)| *v == to))
        .collect();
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

    fn ctx<'a>(stepup: &'a dyn Fn(&str) -> Option<String>) -> Ctx<'a> {
        Ctx { can_act: true, csrf: "tok", now: crate::views::now_ms(), stepup, here: "/sessions" }
    }

    #[test]
    fn the_models_tab_counts_sessions_per_model_beside_each_accounts_allowance_for_it() {
        let s = demo();
        let none = |_: &str| None;
        let c = ctx(&none);
        let accounts = crate::usage::accounts(&s, "claude.usage", c.now);
        let g = groups(&s);
        assert_eq!((g[0].value.as_str(), g[0].name.as_str()), ("opus", "Opus 5.5"));
        let n = g[0].sessions.len();
        assert!(n > 1);
        let o = models_page(&s, &accounts, &c, true);
        assert!(o.contains(&format!("{n} sessions running")), "{o}");
        assert!(o.contains(r#"<a href="/sessions?tab=models" aria-current="page">Models</a>"#), "{o}");
        // The accounts' Opus weeks, never their Fable ones, beside the sessions on Opus; Fable's beside Fable's.
        let (opus, fable) = o.split_once(r#"id="model-fable""#).expect("a group for the session on Fable");
        assert!(opus.contains("92%") && opus.contains("64%") && !opus.contains("71%"), "{o}");
        assert!(fable.contains("71%"), "{o}");
        // Running low is amber here, never red.
        assert!(o.contains("is-warn") && !o.contains("is-bad"), "{o}");
        assert!(o.contains(r#"href="/sessions?settings=1&amp;model=opus">Change settings</a>"#), "{o}");
        // Someone who can't change sessions sees the counts and the allowances, and no way to change them.
        let o = models_page(&s, &accounts, &c, false);
        assert!(o.contains("92%") && !o.contains("Change settings"), "{o}");
        // No session says its model: one line saying so.
        assert!(
            models_page(&Snapshot::default(), &accounts, &c, true)
                .contains("No running session has said its model yet")
        );
    }

    #[test]
    fn the_panel_lists_every_changeable_session_with_keep_first_and_ticks_a_models_sessions() {
        let s = demo();
        let none = |_: &str| None;
        let c = ctx(&none);
        let o = panel(&s, &c, None);
        let n = changeable(&s).len();
        assert!(n > 1);
        assert_eq!(o.matches(r#"class="pick-item""#).count(), n, "{o}");
        assert!(o.contains(&format!("<b>0</b> of {n} selected")), "{o}");
        // Apply stays off until a session is ticked and a setting differs from Keep.
        assert!(o.contains("data-pick-apply disabled>"), "{o}");
        assert!(o.contains(r#"data-keep="settings""#) && o.contains(r#"action="/_/sessions/settings""#), "{o}");
        assert!(o.contains(r#"<input type="radio" name="model" value="" data-label="Keep" checked>"#), "{o}");
        assert!(o.contains(r#"value="fable" data-label="Fable""#), "{o}");
        assert!(!o.contains("<select"), "no native select (DESIGN.md)");
        // From the Models tab: the sessions on Opus come ticked.
        let on_opus = groups(&s).remove(0).sessions.iter().filter(|x| !offered(x).is_empty()).count();
        let o = panel(&s, &c, Some("opus"));
        assert_eq!(o.matches(" checked><span class=\"pick-name\"").count(), on_opus, "{o}");
        assert_eq!(panel(&Snapshot::default(), &c, None), "");
        assert_eq!(button(&s, false, false), "", "someone who can't change sessions gets no button");
        assert!(button(&s, true, false).contains(r#"href="/sessions?settings=1""#));
        assert!(button(&s, true, true).contains(r#"href="/sessions""#), "open, it closes the panel");
    }

    #[test]
    fn a_change_takes_the_ticked_sessions_that_offer_the_new_model() {
        let s = demo();
        let one = groups(&s).remove(0).sessions[0];
        let ticked = vec![(one.node.clone(), one.session_id.clone())];
        assert_eq!(chosen(&s, &ticked, "fable").len(), 1);
        assert_eq!(chosen(&s, &[ticked[0].clone(), ticked[0].clone()], "fable").len(), 1, "each once");
        assert!(chosen(&s, &ticked, "gpt-6").is_empty(), "a model its node doesn't offer");
        assert!(chosen(&s, &[("nowhere".into(), "x".into())], "fable").is_empty());
        assert!(chosen(&s, &[], "fable").is_empty());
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
