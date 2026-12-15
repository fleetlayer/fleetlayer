//! The overflow account's daily cap on the Usage page (sc-12809, `docs/usage.md`): what it spent in the last 24 hours
//! against the cap, and, for the fleet's admins, changing it. The control plane holds the cap
//! (`/v1/usage/overflow-cap`), shows it only to admins and checks every change: raising it or turning it off needs the
//! person's passkey from the last ten minutes, so this asks for it first, as changes to people do.

use std::sync::Arc;

use axum::extract::{Form, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::model::Source;
use crate::views::{Ctx, esc};
use crate::web::App;

/// Where the Usage page keeps it: `usage_trend["overflowCap"]`, as the control plane answered the viewer.
pub const KEY: &str = "overflowCap";

/// The cap as the control plane shows it to this viewer: None when they aren't an admin, or the control plane has no
/// cap yet (an older version).
pub async fn fetch(c: &crate::control::Control, person: Option<&str>) -> Option<Value> {
    c.get_for("/v1/usage/overflow-cap", person).await.ok().filter(|v| v["admin"] == true)
}

/// "$250", "$96.20", or "96.20 EUR".
fn money(v: f64, cur: &str) -> String {
    let n = if v.fract() == 0.0 { format!("{v:.0}") } else { format!("{v:.2}") };
    match cur {
        "" | "USD" => format!("${n}"),
        c => format!("{n} {c}"),
    }
}

/// The account's line in the cap's answer, for the harness whose overflow account the trend shows.
fn account<'a>(cap: &'a Value, harness: &str) -> Option<&'a Value> {
    cap["accounts"].as_array()?.iter().find(|a| a["harness"] == harness)
}

/// Whether the cap has closed the overflow account (`capped`, or `unread`: its spending can't be read), as the trend
/// tells everyone, or as the cap's own answer tells an admin.
pub fn closed(t: &Value, harness: &str) -> bool {
    t["fleets"][harness]["overflow"]["capped"] == true
        || account(&t[KEY], harness).is_some_and(|a| a["state"] == "capped" || a["state"] == "unread")
}

/// Whether this viewer may change the cap: the control plane showed them it.
pub fn shown(t: &Value) -> bool {
    t[KEY].is_object()
}

/// The overflow account's card: its cap row and, for admins, changing the cap. Empty without an overflow account or
/// for anyone the control plane doesn't show the cap.
pub fn card(t: Option<&Value>, c: &Ctx) -> String {
    let Some(cap) = t.map(|t| &t[KEY]).filter(|v| v.is_object()) else { return String::new() };
    let Some(a) = account(cap, "claude") else { return String::new() };
    let Some(email) = a["email"].as_str() else { return String::new() };
    let cur = a["currency"].as_str().unwrap_or("");
    let spent = a["spentDay"].as_f64().unwrap_or(0.0);
    let amount = cap["cap"].as_f64();
    let state = a["state"].as_str().unwrap_or("");
    let shut = state == "capped" || state == "unread";
    let (meter, figure) = match amount {
        Some(cap) => {
            let pct = (spent / cap * 100.0).clamp(0.0, 100.0);
            let tone = if shut {
                " is-bad"
            } else if pct >= 80.0 {
                " is-warn"
            } else {
                ""
            };
            (
                format!(r#"<span class="bar cap-bar{tone}"><i style="--pct:{pct:.0}%"></i></span>"#),
                format!("{} of {} cap", money(spent, cur), money(cap, cur)),
            )
        }
        None => (String::new(), format!("{} · no cap", money(spent, cur))),
    };
    let edit = if c.can_act { edit_form(amount, cur, c, "Change cap", amount) } else { String::new() };
    let notice = match (state, amount) {
        ("capped", Some(cap)) => {
            let more = a["approval"]
                .as_str()
                .map(|_| {
                    format!(
                        r#" <a href="/needs-you">Or allow {} more in Needs you</a>."#,
                        money(cap, cur)
                    )
                })
                .unwrap_or_default();
            let raise = if c.can_act {
                edit_form(Some(cap), cur, c, "Raise the cap", Some(cap * 2.0))
            } else {
                String::new()
            };
            format!(
                r#"<div class="notice is-warn" role="note"><div><p class="notice-text"><strong>Closed:</strong> spent {} in the last 24 hours, over your {} cap. It opens again by itself once the last 24 hours' spending drops under the cap.{more}</p>{raise}</div></div>"#,
                money(spent, cur),
                money(cap, cur)
            )
        }
        ("unread", _) => r#"<div class="notice is-warn" role="note"><div><p class="notice-text"><strong>Closed:</strong> this account's spending hasn't been read for over 30 minutes. It opens again with the next reading.</p></div></div>"#.to_string(),
        _ => String::new(),
    };
    format!(
        r#"<section aria-labelledby="use-overflow" class="overflow-card"><div class="overflow-head"><h2 id="use-overflow">{}</h2><span class="tag">overflow</span></div><p class="sub">Extra usage. Used once every subscription is spent.</p><div class="cap-row"><span class="cap-label">Last 24 hours</span>{meter}<span class="cap-figure">{}</span>{edit}</div>{notice}</section>"#,
        esc(email),
        esc(&figure)
    )
}

/// The fold that changes the cap: an amount, Save, and turning it off (which asks first).
fn edit_form(now: Option<f64>, cur: &str, c: &Ctx, label: &str, prefill: Option<f64>) -> String {
    let label = if now.is_none() { "Set a cap" } else { label };
    let value =
        prefill.map(|v| if v.fract() == 0.0 { format!("{v:.0}") } else { format!("{v:.2}") }).unwrap_or_default();
    let unit = if cur.is_empty() || cur == "USD" { "$".to_string() } else { esc(cur) };
    let off = if now.is_some() {
        format!(
            r#"<details class="cap-off"><summary>Turn the cap off</summary><div class="cap-confirm" role="alertdialog" aria-label="Turn the cap off?"><p><strong>Turn the cap off?</strong> Sessions on the overflow account can then spend extra usage without a limit.</p><form method="post" action="/_/usage/cap"><input type="hidden" name="csrf" value="{csrf}"><input type="hidden" name="off" value="1"><button class="btn btn-sm btn-danger">Turn off</button></form></div></details>"#,
            csrf = esc(c.csrf)
        )
    } else {
        String::new()
    };
    // Raising, the amount is already the suggestion: Save at once. Changing, only once the amount differs.
    let (id, dirty) = if label == "Raise the cap" { ("cap-raise", "") } else { ("cap-edit", " data-save-on-change") };
    format!(
        r#"<details class="cap-edit" id="{id}" data-keep><summary class="btn btn-sm">{label}</summary><form class="cap-form" method="post" action="/_/usage/cap"{dirty}><input type="hidden" name="csrf" value="{csrf}"><label class="cap-amount"><span>{unit}</span><input name="amount" inputmode="decimal" required pattern="[0-9]+([.][0-9]{{1,2}})?" value="{value}" aria-label="Cap per 24 hours"></label><span class="cap-unit">per 24 hours</span><button class="btn btn-sm btn-primary">Save</button></form>{off}</details>"#,
        csrf = esc(c.csrf),
    )
}

#[derive(Deserialize)]
pub struct CapForm {
    csrf: String,
    #[serde(default)]
    amount: Option<String>,
    #[serde(default)]
    off: Option<String>,
}

const BACK: Option<&str> = Some("/usage");

/// `POST /_/usage/cap`: change the cap, by the control plane as this person.
pub async fn change(State(app): State<Arc<App>>, headers: HeaderMap, Form(f): Form<CapForm>) -> Response {
    let v = match crate::web::actor(&app, &headers, &f.csrf).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let amount = if f.off.is_some() {
        None
    } else {
        let words = f.amount.as_deref().unwrap_or("").trim().trim_start_matches('$').replace(',', "");
        match words.parse::<f64>() {
            Ok(a) if a > 0.0 && a.is_finite() && (a * 100.0 - (a * 100.0).round()).abs() < 1e-6 => Some(a),
            _ => return crate::web::back_bad(&headers, BACK, "Enter an amount above 0, or turn the cap off."),
        }
    };
    let Source::Control(c) = &app.source else {
        return crate::web::back(&headers, BACK, &done_words(amount));
    };
    let person = app.acting_as(&v);
    let before = fetch(c, person).await.and_then(|v| v["cap"].as_f64());
    let raise = match (before, amount) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(b), Some(a)) => a > b,
    };
    // More of their money: their passkey again first, unless they used it in the last few minutes. They come back to
    // the page and press again. (The control plane checks it too.)
    if raise && !v.fresh(crate::admin::FRESH_SECS) && app.auth.oidc.is_some() {
        let next = format!(
            "/usage?msg={}",
            form_urlencoded::byte_serialize("Signed in again with your passkey. Now change the cap.".as_bytes())
                .collect::<String>()
        );
        let enc: String = form_urlencoded::byte_serialize(next.as_bytes()).collect();
        return Redirect::to(&format!("/_/login/start?fresh=1&next={enc}")).into_response();
    }
    match c.post_in_session("/v1/usage/overflow-cap", &json!({"amount": amount}), person, app.acting_sid(&v)).await {
        Ok(_) => {
            tracing::info!(who = %v.label(), ?amount, "changed the overflow account's cap from the dashboard");
            app.forget_trends().await;
            crate::web::back(&headers, BACK, &done_words(amount))
        }
        Err(e) => crate::web::back_bad(&headers, BACK, &crate::web::failed_words(&e)),
    }
}

fn done_words(amount: Option<f64>) -> String {
    match amount {
        Some(a) => format!("Cap set to {} per 24 hours.", money(a, "")),
        None => "Cap turned off.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(can_act: bool) -> Ctx<'static> {
        static NONE: fn(&str) -> Option<String> = |_| None;
        Ctx { can_act, csrf: "tok", now: 0, stepup: &NONE, here: "/usage" }
    }

    fn trend(state: Option<&str>, cap: Option<f64>, spent: f64) -> Value {
        json!({KEY: {"cap": cap, "from": "set", "admin": true, "accounts": [{"harness": "claude",
            "email": "spare@example.com", "spentDay": spent, "currency": "USD", "inUse": true, "state": state,
            "approval": state.map(|_| "ap_1")}]}})
    }

    #[test]
    fn the_card_shows_the_last_24_hours_against_the_cap() {
        let t = trend(None, Some(250.0), 96.2);
        let html = card(Some(&t), &ctx(true));
        assert!(html.contains("spare@example.com") && html.contains("$96.20 of $250 cap"), "{html}");
        assert!(html.contains("Change cap") && html.contains("Turn the cap off?"), "{html}");
        assert!(!html.contains("is-warn") && !html.contains("Closed"), "{html}");
        // From 80%, amber; nobody who may act sees no form.
        let html = card(Some(&trend(None, Some(250.0), 210.0)), &ctx(false));
        assert!(html.contains("cap-bar is-warn") && !html.contains("<form"), "{html}");
        // No cap.
        let html = card(Some(&trend(None, None, 96.2)), &ctx(true));
        assert!(html.contains("$96.20 · no cap") && html.contains("Set a cap") && !html.contains("Turn the cap off"));
        // Not an admin, or nothing from the control plane: no card.
        assert_eq!(card(Some(&json!({})), &ctx(true)), "");
        assert_eq!(card(None, &ctx(true)), "");
    }

    #[test]
    fn closed_it_says_why_and_offers_twice_the_cap() {
        let t = trend(Some("capped"), Some(250.0), 262.1);
        let html = card(Some(&t), &ctx(true));
        assert!(html.contains("spent $262.10 in the last 24 hours, over your $250 cap"), "{html}");
        assert!(html.contains("Or allow $250 more in Needs you") && html.contains(r#"value="500""#), "{html}");
        assert!(html.contains("cap-bar is-bad"), "{html}");
        assert!(closed(&t, "claude") && !closed(&t, "codex"));
        // A member sees no cap, but the trend still says the account is closed.
        assert!(closed(&json!({"fleets": {"claude": {"overflow": {"capped": true}}}}), "claude"));
        let html = card(Some(&trend(Some("unread"), Some(250.0), 10.0)), &ctx(true));
        assert!(html.contains("hasn't been read for over 30 minutes"), "{html}");
    }

    #[test]
    fn money_reads_plainly() {
        assert_eq!(money(250.0, "USD"), "$250");
        assert_eq!(money(96.2, ""), "$96.20");
        assert_eq!(money(12.5, "EUR"), "12.50 EUR");
        assert_eq!(done_words(Some(500.0)), "Cap set to $500 per 24 hours.");
    }
}
