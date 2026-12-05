//! The Sync page, under Fleet in the sidebar: each folder the file-sync plugin keeps the same on other nodes (its
//! `file-sync.set` reading, from the node that publishes it), with every target's state (the publishing node's
//! `sync.status` readings, key `<bundle>@<target>`); then the other sealed deliveries the nodes report the same way
//! (cookies, credentials), by bundle. Built from the viewer's own readings, so it shows only what they may read.

use std::collections::BTreeMap;
use std::fmt::Write;

use crate::model::{Reading, Snapshot};
use crate::views::{Ctx, ago, dot, empty, errors, esc, page_head, sec_head, tile};

/// A node's name, as the machine lists show it (`addr` would quote a bare name as agent-chosen text).
fn node(n: &str) -> String {
    format!(r#"<span class="addr">{}</span>"#, esc(n))
}

fn iso_ms(s: &str) -> Option<i64> {
    s.parse::<jiff::Timestamp>().ok().map(|t| t.as_millisecond())
}

fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// One target's state in words, and the dot that goes with it.
fn target_state(r: &Reading, now: i64) -> (String, String) {
    let d = &r.data;
    let since = d["since"].as_str().and_then(iso_ms).map(|t| ago(t, now)).unwrap_or_default();
    let version = d["version"].as_u64().map(|v| format!("version {v}")).unwrap_or_default();
    let (kind, words) = match d["state"].as_str().unwrap_or("") {
        "applied" => ("ok", format!("Up to date: {version}")),
        "offline" => ("", format!("Offline: {version} goes when it's back")),
        "waiting_for_approval" => ("warn", "Waiting for an approval under Approvals".to_string()),
        "refused" => ("bad", "Refused by the access policy".to_string()),
        "key_changed" => ("bad", "Its key changed: nothing is sent until someone checks it".to_string()),
        "failed" => ("bad", "Failing".to_string()),
        other => ("", other.to_string()),
    };
    let mut line = words;
    if let Some(e) = d["error"].as_str().filter(|_| kind == "bad") {
        let _ = write!(line, ": {e}");
    }
    if let Some(a) = d["action"].as_str() {
        let _ = write!(line, ". {a}");
    }
    if !since.is_empty() && kind != "ok" {
        let _ = write!(line, " (since {since})");
    }
    (dot(kind, if kind.is_empty() { "Off" } else { kind }), line)
}

fn target_rows(o: &mut String, targets: &[&Reading], now: i64) {
    for t in targets {
        let (d, line) = target_state(t, now);
        let _ = write!(
            o,
            r#"<div class="row row-tight">{d}<div class="row-body"><p class="row-title">{}</p><p class="row-sub">{}</p></div></div>"#,
            node(t.data["target"].as_str().unwrap_or("")),
            esc(&line),
        );
    }
}

pub fn page(s: &Snapshot, c: &Ctx) -> String {
    let now = c.now;
    let mut o = errors(s);
    o.push_str(&page_head(
        "Sync",
        "Folders kept the same on other machines, sealed so only those machines can read them.",
    ));

    // Each target's newest state, by bundle, as the node that sends it reports.
    let mut targets: BTreeMap<&str, Vec<&Reading>> = BTreeMap::new();
    for r in crate::capacity::newest(s, "sync.status") {
        if let Some(b) = r.data["bundle"].as_str() {
            targets.entry(b).or_default().push(r);
        }
    }
    for v in targets.values_mut() {
        v.sort_by(|a, b| a.data["target"].as_str().cmp(&b.data["target"].as_str()));
    }

    let sets = crate::capacity::newest(s, "file-sync.set");
    o.push_str(r#"<section aria-labelledby="folders-h">"#);
    o.push_str(&sec_head("folders-h", "Folders", Some(sets.len()), None));
    o.push_str(r#"<div class="list">"#);
    if sets.is_empty() {
        o.push_str(&empty(
            "folders",
            "No folders sync yet",
            "Keep skills, notes or instructions the same on every machine with the file-sync plugin: “Keep notes, skills and instructions the same on every machine” in the guides.",
        ));
    }
    for r in &sets {
        let d = &r.data;
        let set = d["set"].as_str().unwrap_or(&r.key);
        let bundle = format!("file-sync/{set}");
        let mine = targets.remove(bundle.as_str()).unwrap_or_default();
        let bad = mine.iter().any(|t| !matches!(t.data["state"].as_str(), Some("applied" | "offline")));
        let mut sub = vec![plural(d["files"].as_u64().unwrap_or(0), "file", "files")];
        match (d["version"].as_u64(), d["publishedAt"].as_str().and_then(iso_ms)) {
            (Some(v), Some(t)) => sub.push(format!("version {v}, sent {}", ago(t, now))),
            _ => sub.push("not sent yet".into()),
        }
        let skipped = d["skipped"].as_array().map(|a| a.len()).unwrap_or(0);
        if skipped > 0 {
            sub.push(format!("{} left out (not text, or a link outside it)", plural(skipped as u64, "file", "files")));
        }
        let _ = write!(
            o,
            r#"<div class="row">{}<div class="row-body"><p class="row-title">{} <span class="row-meta">from {}</span></p><p class="row-sub">{}</p></div><div class="row-end"><span class="row-meta">{}</span></div></div>"#,
            tile("folders", if bad { "bad" } else { "" }),
            esc(set),
            node(&r.node),
            esc(&sub.join(" · ")),
            esc(&plural(mine.len() as u64, "target", "targets")),
        );
        target_rows(&mut o, &mine, now);
    }
    o.push_str("</div></section>");

    // Everything else nodes deliver sealed: cookies, credentials. Their names, never their contents.
    if !targets.is_empty() {
        o.push_str(r#"<section aria-labelledby="other-h">"#);
        o.push_str(&sec_head("other-h", "Other deliveries", Some(targets.len()), None));
        o.push_str(r#"<div class="list">"#);
        for (bundle, mine) in &targets {
            let from = mine.first().map(|t| t.node.as_str()).unwrap_or("");
            let _ = write!(
                o,
                r#"<div class="row">{}<div class="row-body"><p class="row-title">{} <span class="row-meta">from {}</span></p></div></div>"#,
                tile("share", ""),
                esc(bundle),
                node(from),
            );
            target_rows(&mut o, mine, now);
        }
        o.push_str("</div></section>");
    }
    o
}
