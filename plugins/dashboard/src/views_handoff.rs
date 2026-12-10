//! A handoff's row in a session's Details: who it was handed from or to, by name "on" its machine (views.rs).

use std::fmt::Write as _;

use super::{ago_iso, enc, esc, tile};
use crate::names::addr;

/// One handoff, seen from the session `session_id`.
pub(super) fn row(h: &serde_json::Value, session_id: &str, now: i64) -> String {
    let mut o = String::new();
    let into = h["toSessionId"].as_str() == Some(session_id);
    let other = if into { h["from"].as_str() } else { h["to"].as_str() }.unwrap_or_default();
    let other_id = if into { h["fromSessionId"].as_str() } else { h["toSessionId"].as_str() };
    let other_name = if into { h["fromName"].as_str() } else { h["toName"].as_str() };
    let other_html = match (other.is_empty(), other_id, other.rsplit_once('@')) {
        (true, _, _) => "a session you can't see".to_string(),
        // The session by its name, "on" its machine; its ID only in Details' own rows (Nathan, 10 Dec 2026).
        (false, Some(id), Some((_, node))) => format!(
            r#"<a href="/sessions/{}/{}"><span class="nm">{}</span> <span class="on">on <span class="mach">{}</span></span></a>"#,
            esc(&enc(node)),
            esc(&enc(id)),
            esc(other_name.unwrap_or(other.rsplit_once('@').map_or(other, |(t, _)| t))),
            esc(node)
        ),
        _ => addr(other),
    };
    let by = h["by"]
        .as_str()
        .filter(|b| !b.is_empty())
        .map(|b| crate::model::from_shell(b).map_or_else(|| format!(" · by {}", addr(b)), |t| esc(&format!(" · {t}"))));
    let by = by.unwrap_or_default();
    let _ = write!(
        o,
        r#"<div class="row">{}<div class="row-body"><p class="row-title">{} {other_html}</p><p class="row-sub">{}{by}</p></div></div>"#,
        tile("arrow-right", if into { "accent" } else { "" }),
        if into { "Handed over from" } else { "Handed over to" },
        esc(&ago_iso(h["createdAt"].as_str(), now)),
    );
    o
}
