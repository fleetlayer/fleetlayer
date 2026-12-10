//! Parts of the Access page: the approvals that hold for a while, each with Revoke (sc-10504), so an approval given
//! `for: 365d` by mistake no longer lasts a year; and the recent windows, a table on a wide screen and two-line rows on
//! a phone. And the signed-in person's own Notifications section.

use super::*;

/// "Standing approvals": nothing when none holds, since there's nothing to take back.
pub fn held_approvals(s: &Snapshot, c: &Ctx) -> String {
    if s.held.is_empty() {
        return String::new();
    }
    let mut o = String::from(r#"<section aria-labelledby="held-h">"#);
    o.push_str(&sec_head("held-h", "Standing approvals", Some(s.held.len()), None));
    o.push_str(r#"<div class="list">"#);
    for a in &s.held {
        // The grant, not the request: "docs-site on workers may use laptop's folders".
        let what = fleetlayer_protocol::plain::held_line(&a.from, &a.verb, &a.to);
        let ends = a.expires_at.map(|e| format!("Until {}", until_words(e))).unwrap_or_default();
        let _ = write!(
            o,
            r#"<div class="row">{}<div class="row-body"><p class="row-title">{}</p><p class="row-sub">{}</p></div><div class="row-end">{}</div></div>"#,
            tile("key", ""),
            esc(&what),
            esc(&ends),
            revoke_button(a, c),
        );
    }
    o.push_str("</div></section>");
    o
}

/// The latest windows: a table on a wide screen; on a phone, where four columns run off the edge, a row each.
pub fn recent_windows(s: &Snapshot, now: i64) -> String {
    if s.window_history.is_empty() {
        return String::new();
    }
    let mut table = String::from(
        r#"<div class="list win-table"><div class="table-wrap"><table><thead><tr><th>Role</th><th>Asked by</th><th>Opened</th><th>Ended</th></tr></thead><tbody>"#,
    );
    let mut rows = String::from(r#"<div class="list win-rows">"#);
    for w in s.window_history.iter().take(20) {
        let ended = match (w.closed_at, &w.closed_by) {
            (Some(t), Some(by)) => format!("{} by {}", ago(t, now), by),
            (Some(t), None) => ago(t, now),
            (None, _) if w.ends_at > now => format!("open, closes {}", until(w.ends_at, now)),
            (None, _) => ago(w.ends_at, now),
        };
        let problem = w
            .problem
            .as_deref()
            .map(|p| format!(r#" <span class="tag is-warn">{}</span>"#, esc(p)))
            .unwrap_or_default();
        let _ = write!(
            table,
            r#"<tr><td>{}</td><td>{}</td><td>{}</td><td>{}{problem}</td></tr>"#,
            addr(&w.role),
            addr(&w.requested_by),
            time_tag(w.opened_at, now),
            esc(&ended),
        );
        let _ = write!(
            rows,
            r#"<div class="row"><div class="row-body"><p class="row-title">{}</p><p class="row-sub">Asked by {}, opened {}. Ended: {}.{problem}</p></div></div>"#,
            addr(&w.role),
            addr(&w.requested_by),
            time_tag(w.opened_at, now),
            esc(&ended),
        );
    }
    table.push_str("</tbody></table></div></div>");
    rows.push_str("</div>");
    format!(
        r#"<section aria-labelledby="hist-h">{}{table}{rows}</section>"#,
        sec_head("hist-h", "Recent windows", None, None)
    )
}

fn revoke_button(a: &Approval, c: &Ctx) -> String {
    if !c.can_act || !a.may_decide {
        return String::new();
    }
    format!(
        r#"<form class="row-actions" method="post" action="/_/approvals/{id}/revoke"><input type="hidden" name="csrf" value="{csrf}"><input type="hidden" name="back" value="{here}"><button class="btn btn-sm">{label}</button></form>"#,
        id = esc(&enc(&a.id)),
        csrf = esc(c.csrf),
        here = esc(c.here),
        label = esc(fleetlayer_protocol::copy::approval::REVOKE),
    )
}

/// The kinds of notice a person chooses routes for, and what each is in words.
pub const NOTIFY_KINDS: &[(&str, &str)] =
    &[("shared", "Someone shares a page or session with you"), ("mentioned", "Someone mentions you on a page")];

/// The signed-in person's own notification settings: per kind, Slack and email. Saved as them
/// (`PUT /v1/me/notifications`), whoever they are: it changes nothing but how they're told.
pub fn notifications(n: &crate::model::Notifications, c: &Ctx) -> String {
    let mut o = String::from(r#"<section aria-labelledby="notify-h">"#);
    o.push_str(&sec_head("notify-h", "Notifications", None, None));
    let _ = write!(
        o,
        r#"<form class="notify-form" method="post" action="/_/notifications"><input type="hidden" name="csrf" value="{}">"#,
        esc(c.csrf)
    );
    for (kind, words) in NOTIFY_KINDS {
        let k = n.kinds.get(*kind).cloned().unwrap_or_default();
        let on = |route: &str| if k.chosen && k.routes.iter().any(|r| r == route) { " checked" } else { "" };
        let _ = write!(
            o,
            r#"<fieldset class="choices"><legend class="label">{}</legend><label class="choice"><input type="checkbox" name="{kind}_slack" value="1"{}><span><span class="choice-title">Slack</span><span class="sub">A direct message from the bot.</span></span></label><label class="choice"><input type="checkbox" name="{kind}_email" value="1"{}><span><span class="choice-title">Email</span><span class="sub">Who did it and the link, nothing from the page.</span></span></label>"#,
            esc(words),
            on("slack"),
            on("email"),
        );
        if k.chosen {
            let _ = write!(
                o,
                r#"<button class="btn btn-sm btn-ghost notify-reset" name="reset" value="{kind}">Back to the default</button>"#
            );
        } else {
            let _ = write!(
                o,
                r#"<input type="hidden" name="{kind}_default" value="1"><p class="hint">Not chosen yet: Slack, or email when Slack can't reach you.</p>"#
            );
        }
        o.push_str("</fieldset>");
    }
    // Not a notice: whether agents may email them a page at all (sc-12226). Off until they tick it.
    let pages = n.kinds.get("pages").is_some_and(|k| k.routes.iter().any(|r| r == "email"));
    let _ = write!(
        o,
        r#"<fieldset class="choices"><legend class="label">An agent emails you a page</legend><label class="choice"><input type="checkbox" name="pages_email" value="1"{}><span><span class="choice-title">Email</span><span class="sub">The page itself, pictures included, when an agent sends it.</span></span></label></fieldset>"#,
        if pages { " checked" } else { "" },
    );
    o.push_str(r#"<div><button class="btn btn-primary">Save</button></div></form></section>"#);
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(may_decide: bool) -> Snapshot {
        let a = Approval {
            id: "ap_1".into(),
            from: "deploy@edge".into(),
            verb: "use_tool".into(),
            to: "tool:gpu@build".into(),
            status: "approved".into(),
            expires_at: Some(1_798_804_800_000),
            may_decide,
            ..Default::default()
        };
        Snapshot { held: vec![a], ..Default::default() }
    }

    fn ctx(can_act: bool) -> Ctx<'static> {
        Ctx { can_act, csrf: "t", now: 0, stepup: &|_| None, here: "/access" }
    }

    #[test]
    fn each_standing_approval_has_revoke_for_whoever_decides_it() {
        let html = held_approvals(&held(true), &ctx(true));
        assert!(html.contains("Standing approvals") && html.contains("Until 1 Jan 2027"), "{html}");
        assert!(html.contains("deploy on edge may use build"), "the grant, not the request: {html}");
        assert!(html.contains(r#"action="/_/approvals/ap_1/revoke""#) && html.contains(">Revoke<"), "{html}");
        assert!(!held_approvals(&held(false), &ctx(true)).contains("revoke"), "someone else decides it");
        assert!(!held_approvals(&held(true), &ctx(false)).contains("revoke"), "a view-only dashboard");
        assert!(held_approvals(&Snapshot::default(), &ctx(true)).is_empty(), "none: no section");
    }
}
