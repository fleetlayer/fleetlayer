//! The Managers page, below Sessions in the sidebar: each session manager in use (herdr, Rex, tmux, any plugin with the
//! session-manager role), the nodes that run it with its version and health there, and how many sessions it holds; then
//! the sessions no manager holds (a plain terminal). Built from the viewer's own snapshot, so it shows only the nodes
//! and sessions they may read.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use crate::model::{PluginState, Snapshot};
use crate::views::{Ctx, dot, empty, errors, esc, page_head, sec_head};

fn enc(s: &str) -> String {
    form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The Sessions page, filtered to one manager (`none`: no manager) and, optionally, one node.
pub fn sessions_link(manager: &str, node: Option<&str>) -> String {
    let mut href = format!("/sessions?manager={}", enc(manager));
    if let Some(n) = node {
        let _ = write!(href, "&node={}", enc(n));
    }
    href
}

/// What `manager` holds, per node: the plugin as the node reports it (None when it doesn't: an older node, an offline
/// one, or one the viewer sees only through a shared session) and the live sessions on it.
/// A manager's name as its makers write it (Rex), the plugin's own name otherwise (herdr, tmux).
fn display(name: &str) -> &str {
    match name {
        "rex" => "Rex",
        n => n,
    }
}

struct Row<'a> {
    plugin: Option<&'a PluginState>,
    sessions: usize,
}

fn health_words(p: &PluginState) -> (&'static str, String) {
    match p.health() {
        "ok" => ("ok", "Running".into()),
        "off" => ("", "Turned off".into()),
        h => (h, p.problem.clone().or_else(|| p.reason.clone()).unwrap_or_else(|| p.state.clone())),
    }
}

pub fn page(s: &Snapshot, _c: &Ctx) -> String {
    let mut o = errors(s);
    // Each manager by name: from the nodes' plugin lists (role session_manager), and from the sessions themselves.
    let mut managers: BTreeMap<String, BTreeMap<String, Row>> = BTreeMap::new();
    for n in &s.nodes {
        for p in n.status.iter().flat_map(|st| st.plugins.iter()) {
            if p.roles.iter().any(|r| r == "session_manager") {
                managers
                    .entry(p.name.clone())
                    .or_default()
                    .insert(n.name.clone(), Row { plugin: Some(p), sessions: 0 });
            }
        }
    }
    let mut plain: BTreeMap<String, usize> = BTreeMap::new();
    let live: Vec<_> = s.live_sessions().collect();
    for x in &live {
        match x.manager.as_deref().filter(|m| !m.is_empty()) {
            Some(m) => {
                managers
                    .entry(m.to_string())
                    .or_default()
                    .entry(x.node.clone())
                    .or_insert(Row { plugin: None, sessions: 0 })
                    .sessions += 1
            }
            None => *plain.entry(x.node.clone()).or_default() += 1,
        }
    }
    let visible: BTreeSet<&str> = s.nodes.iter().map(|n| n.name.as_str()).collect();
    let offline: BTreeSet<&str> = s.nodes.iter().filter(|n| !n.online).map(|n| n.name.as_str()).collect();

    let held: usize = live.len() - plain.values().sum::<usize>();
    o.push_str(&page_head(
        "Managers",
        &esc(&format!(
            "{} in use, holding {}. A session manager keeps each agent's terminal: herdr, Rex, tmux.",
            plural(managers.len(), "session manager", "session managers"),
            plural(held, "session", "sessions"),
        )),
    ));

    // Busiest first, then by name.
    let mut order: Vec<(&String, &BTreeMap<String, Row>)> = managers.iter().collect();
    order.sort_by_key(|(name, rows)| (std::cmp::Reverse(rows.values().map(|r| r.sessions).sum::<usize>()), *name));
    for (name, rows) in order {
        let total: usize = rows.values().map(|r| r.sessions).sum();
        let id = format!("m-{}", name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect::<String>());
        let link = if total > 0 {
            format!(r#"<a href="{}">Its sessions</a>"#, esc(&sessions_link(name, None)))
        } else {
            String::new()
        };
        let _ = write!(
            o,
            r#"<section aria-labelledby="{id}"><div class="sec-head"><h2 id="{id}">{} <span class="count">{} · {}</span></h2>{link}</div><div class="list">"#,
            esc(display(name)),
            plural(rows.len(), "node", "nodes"),
            plural(total, "session", "sessions"),
        );
        for (node, r) in rows {
            let (d, sub) = match r.plugin {
                Some(p) => {
                    let (tone, words) = health_words(p);
                    let mut sub = vec![];
                    if let Some(v) = &p.version {
                        sub.push(format!("v{v}"));
                    }
                    if offline.contains(node.as_str()) {
                        sub.push("node offline".into());
                        (dot("bad", "Offline"), sub)
                    } else {
                        sub.push(words.clone());
                        (dot(tone, &words), sub)
                    }
                }
                None if !visible.contains(node.as_str()) => {
                    (dot("", "Shared with you"), vec!["Shared with you".into()])
                }
                None if offline.contains(node.as_str()) => (dot("bad", "Offline"), vec!["node offline".into()]),
                None => (dot("", "Not reported"), vec!["Not reported by this node".into()]),
            };
            let count = if r.sessions == 0 {
                r#"<span class="row-meta">No sessions</span>"#.to_string()
            } else {
                format!(
                    r#"<a class="row-meta" href="{}">{}</a>"#,
                    esc(&sessions_link(name, Some(node))),
                    plural(r.sessions, "session", "sessions")
                )
            };
            let _ = write!(
                o,
                r#"<div class="row row-tight">{d}<div class="row-body"><p class="row-title"><span class="addr">{}</span></p><p class="row-sub">{}</p></div><div class="row-end">{count}</div></div>"#,
                esc(node),
                esc(&sub.join(" · ")),
            );
        }
        o.push_str("</div></section>");
    }

    if !plain.is_empty() {
        let total: usize = plain.values().sum();
        let _ = write!(
            o,
            r#"<section aria-labelledby="m-none">{}<div class="list">"#,
            sec_head("m-none", "No manager", Some(total), Some((&sessions_link("none", None), "Their sessions")))
        );
        for (node, n) in &plain {
            let _ = write!(
                o,
                r#"<div class="row row-tight">{}<div class="row-body"><p class="row-title"><span class="addr">{}</span></p><p class="row-sub">In a plain terminal</p></div><div class="row-end"><a class="row-meta" href="{}">{}</a></div></div>"#,
                dot("", "No manager"),
                esc(node),
                esc(&sessions_link("none", Some(node))),
                plural(*n, "session", "sessions")
            );
        }
        o.push_str("</div></section>");
    }

    if managers.is_empty() && plain.is_empty() {
        let _ = write!(
            o,
            r#"<div class="list">{}</div>"#,
            empty(
                "terminal-2",
                "No session managers yet",
                "Turn on a session manager plugin (herdr, Rex or tmux) in a node's <code>node.yaml</code>."
            )
        );
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page_of(s: &Snapshot) -> String {
        let stepup = |_: &str| None;
        page(s, &Ctx { can_act: false, csrf: "", now: 0, stepup: &stepup, here: "/managers" })
    }

    #[test]
    fn the_demo_lists_herdr_and_rex_with_their_nodes_and_the_plain_terminals() {
        let s = crate::demo::Demo::new().snapshot_at(1_800_000_000_000);
        let p = page_of(&s);
        let herdr = p.find(r#"id="m-herdr""#).expect("herdr");
        let rex = p.find(r#"id="m-rex""#).expect("rex");
        assert!(herdr < rex, "busiest first");
        assert!(p.contains(r#"id="m-tmux""#) && p.contains(r#"href="/sessions?manager=tmux&amp;node=edge""#), "{p}");
        assert!(p.contains(r#"href="/sessions?manager=rex&amp;node=studio""#), "{p}");
        assert!(p.contains(r#"href="/sessions?manager=none""#), "the plain terminals: {p}");
        assert!(p.contains("v0.3.8"), "a node's own version: {p}");
        // dana-mac is seen only through its shared session.
        assert!(p.contains("Shared with you"), "{p}");
    }

    #[test]
    fn a_manager_with_no_sessions_still_shows_its_nodes() {
        let fleet = serde_json::json!({"nodes": [{"name": "box", "online": true}], "sessions": []});
        let readings = serde_json::json!({"readings": [{"kind": "node.status", "key": "box", "node": "box", "at": "t",
            "data": {"healthy": true, "plugins": [{"name": "tmux", "enabled": true, "state": "running",
                "version": "0.4.1", "roles": ["session_manager"]}]}}]});
        let ok = |v: serde_json::Value| Ok(v);
        let s = Snapshot::from_parts(
            ok(fleet),
            ok(serde_json::json!({"events": []})),
            ok(serde_json::json!({"approvals": []})),
            ok(serde_json::json!({"roles": [], "windows": []})),
            ok(readings),
            ok(serde_json::json!({"tools": []})),
        );
        let p = page_of(&s);
        assert!(p.contains(r#"id="m-tmux""#) && p.contains("No sessions") && p.contains("v0.4.1 · Running"), "{p}");
        assert!(!p.contains("m-none"), "{p}");
    }
}
