//! The approvals that hold for a while, on the Access page, each with Revoke (sc-10504): an approval given `for: 365d`
//! by mistake no longer lasts a year.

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
        let ends = a.expires_at.map(|e| format!("Approved until {}.", until_words(e))).unwrap_or_default();
        let _ = write!(
            o,
            r#"<div class="row">{}<div class="row-body"><p class="row-title">{}</p><p class="row-sub">{}</p></div><div class="row-end">{}</div></div>"#,
            tile("key", ""),
            esc(&a.line),
            esc(&ends),
            revoke_button(a, c),
        );
    }
    o.push_str("</div></section>");
    o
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

#[cfg(test)]
mod tests {
    use super::*;

    fn held(may_decide: bool) -> Snapshot {
        let a = Approval {
            id: "ap_1".into(),
            line: "deploy on edge wants to use build's gpu".into(),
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
        assert!(html.contains("Standing approvals") && html.contains("Approved until 1 Jan 2027."), "{html}");
        assert!(html.contains(r#"action="/_/approvals/ap_1/revoke""#) && html.contains(">Revoke<"), "{html}");
        assert!(!held_approvals(&held(false), &ctx(true)).contains("revoke"), "someone else decides it");
        assert!(!held_approvals(&held(true), &ctx(false)).contains("revoke"), "a view-only dashboard");
        assert!(held_approvals(&Snapshot::default(), &ctx(true)).is_empty(), "none: no section");
    }
}
