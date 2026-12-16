//! Needs you's `limits` item (sc-13059): sessions stopped at their usage limit that the overflow account's extra usage
//! could pay for, on a fleet that chooses which sessions may use it (`usage.overflow.sessions: chosen`). The card says
//! when usage is back, whose extra usage pays and what's left of its monthly limit, and lists the sessions to tick.
//! Each tick goes to the control plane at once (`/_/todo/limits/<harness>/tick`); nothing else to press.
//!
//! Up to five sessions are listed one by one. Past five, one line per machine, each ticking every session there, and
//! Show all opens each machine's sessions under its line.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde_json::Value;

use fleetlayer_protocol::copy::usage::choose as words;

use crate::views::{self, Ctx, enc, esc};

/// More than this many sessions are shown a machine to a line.
const ROWS: usize = 5;

/// The item's harness (`claude`).
pub fn harness(item: &Value) -> &str {
    item["limits"]["harness"].as_str().unwrap_or("claude")
}

/// Its key in the page's address.
pub fn key(item: &Value) -> String {
    format!("limits/{}", harness(item))
}

/// When usage is back, from `roomAt`.
fn room_at(item: &Value) -> Option<i64> {
    item["limits"]["roomAt"].as_str().and_then(|t| t.parse::<jiff::Timestamp>().ok()).map(|t| t.as_millisecond())
}

fn sessions(item: &Value) -> &[Value] {
    item["limits"]["sessions"].as_array().map(Vec::as_slice).unwrap_or_default()
}

/// "$1,000", "$423.60", or "96.20 EUR".
fn money(v: f64, cur: &str) -> String {
    let cents = (v * 100.0).round() as i64;
    let whole = (cents / 100).to_string();
    let mut grouped = String::new();
    for (i, ch) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    let n = if (cents as u64).is_multiple_of(100) { grouped } else { format!("{grouped}.{:02}", cents % 100) };
    match cur {
        "" | "USD" => format!("${n}"),
        c => format!("{n} {c}"),
    }
}

/// The status line's words, the time in the viewer's clock once the page's script has run.
fn headline(item: &Value, now: i64) -> String {
    let n = sessions(item).len();
    // The control plane sends only plain harness names, but this is HTML: escaped all the same.
    let name = esc(&crate::out_of_usage::title_of(harness(item)));
    // The count stays with its noun, as the status line's does: at 390 the headline broke inside "3 / sessions".
    let (count, is) = if n == 1 { ("1&nbsp;session".to_string(), "is") } else { (format!("{n}&nbsp;sessions"), "are") };
    match room_at(item).filter(|at| *at > now + 60_000) {
        Some(at) => format!(
            "{name} usage is back at {}, {}. {count} {is} waiting for it.",
            clock(at),
            crate::out_of_usage::in_words(at, now)
        ),
        None => format!("{count} {is} waiting for {name} usage."),
    }
}

fn clock(at: i64) -> String {
    let iso = jiff::Timestamp::from_millisecond(at).map(|t| t.to_string()).unwrap_or_default();
    // One unbreakable piece ("21:00 UTC" here, "Tue 9:00 PM" once the page's script has run).
    format!(
        r#"<time datetime="{}" data-clock>{}</time>"#,
        esc(&iso),
        esc(&crate::out_of_usage::clock(at)).replace(' ', "&nbsp;")
    )
}

/// The row's title: the headline, its time in the viewer's clock as the card's is (`time[data-clock]`). In plain UTC
/// words the row said "back at 21:00 UTC" beside a card saying "back at Tue 9:00 PM" (sc-13059). HTML, escaped.
pub fn title(item: &Value, now: i64) -> String {
    headline(item, now)
}

/// Who it's from, under the row's title: the account that would pay.
pub fn who(item: &Value) -> String {
    let account = item["limits"]["account"].as_str().unwrap_or("the overflow account");
    words::from(&esc(account))
}

/// Every word the filter box matches.
pub fn find(item: &Value) -> Vec<String> {
    let mut o = vec![item["title"].as_str().unwrap_or_default().to_string(), "extra usage".into()];
    o.extend(item["limits"]["account"].as_str().map(str::to_string));
    for s in sessions(item) {
        o.extend(s["tab"].as_str().map(str::to_string));
        o.extend(s["node"].as_str().map(str::to_string));
    }
    o
}

/// The card: what's spent and until when, who pays, what's left, and the sessions to tick.
pub fn card(item: &Value, can: Result<(), &str>, c: &Ctx) -> String {
    let l = &item["limits"];
    // The control plane sends only plain harness names, but this is HTML: escaped all the same.
    let name = esc(&crate::out_of_usage::title_of(harness(item)));
    let account = l["account"].as_str().unwrap_or("the overflow account");
    let cur = l["currency"].as_str().unwrap_or("USD");
    let spent = match room_at(item).filter(|at| *at > c.now + 60_000) {
        Some(at) => words::spent_until(&name, &clock(at), &esc(account)),
        None => words::spent(&name, &esc(account)),
    };
    let mut o = format!(
        r#"<section class="todo-limits" data-harness="{}"><h2>{}</h2><p>{spent}</p>"#,
        esc(harness(item)),
        headline(item, c.now),
    );
    let rate = l["perHour"].as_f64().filter(|r| *r > 0.0).map(|r| words::rate(&money(r, cur)) + " ");
    if let (Some(left), Some(limit)) = (l["left"].as_f64(), l["limit"].as_f64()) {
        let _ = write!(
            o,
            r#"<p class="todo-limits-spend">{}{}</p>"#,
            esc(&rate.unwrap_or_default()),
            esc(&words::left(&money(left, cur), &money(limit, cur)))
        );
    }
    let off = if can.is_ok() { "" } else { " disabled" };
    let action = format!("/_/todo/limits/{}/tick", enc(harness(item)));
    let _ = write!(
        o,
        r#"<form class="todo-limits-list" method="post" action="{}" data-keep="{}"><input type="hidden" name="csrf" value="{}"><fieldset class="choices"><legend class="sr-only">Sessions that keep working on extra usage</legend>"#,
        esc(&action),
        esc(&key(item)),
        esc(c.csrf)
    );
    let list = sessions(item);
    if list.len() <= ROWS {
        for s in list {
            o.push_str(&row(s, off, true));
        }
    } else {
        let mut by_machine: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
        for s in list {
            by_machine.entry(s["node"].as_str().unwrap_or_default()).or_default().push(s);
        }
        // Each machine's tick, its sessions under it. Show all opens every machine's list in place, so a session is
        // never shown without its machine (the craftsman, on a flat list of 17 names under the machines).
        for (node, here) in &by_machine {
            let all = here.iter().all(|s| s["chosen"] == true);
            let some = !all && here.iter().any(|s| s["chosen"] == true);
            let n = here.len();
            let _ = write!(
                o,
                r#"<label class="choice is-machine"><input type="checkbox" data-machine="{}"{}{}{off}><span><span class="choice-title">{}</span><span class="sub">{}&nbsp;{}</span></span></label><div class="todo-limits-under">"#,
                esc(node),
                if all { " checked" } else { "" },
                if some { r#" data-mixed="true""# } else { "" },
                esc(node),
                n,
                if n == 1 { "session" } else { "sessions" },
            );
            for s in here {
                o.push_str(&row(s, off, false));
            }
            o.push_str("</div>");
        }
        let _ = write!(
            o,
            r#"<details class="todo-limits-all"><summary><span class="when-closed">{}</span><span class="when-open">{}</span></summary></details>"#,
            words::show_all(&list.len().to_string()),
            words::SHOW_FEWER
        );
    }
    o.push_str(r#"</fieldset><p class="todo-limits-note" role="status" aria-live="polite"></p></form></section>"#);
    o
}

/// One session's tick: its tab, and its machine under it when the rows aren't under their machine's.
fn row(s: &Value, off: &str, with_machine: bool) -> String {
    let node = s["node"].as_str().unwrap_or_default();
    let id = s["sessionId"].as_str().unwrap_or_default();
    let tab = s["tab"].as_str().unwrap_or(id);
    format!(
        r#"<label class="choice"><input type="checkbox" data-node="{}" data-session="{}"{}{off}><span><span class="choice-title">{}</span>{}</span></label>"#,
        esc(node),
        esc(id),
        if s["chosen"] == true { " checked" } else { "" },
        esc(tab),
        if with_machine { format!(r#"<span class="sub">{}</span>"#, esc(node)) } else { String::new() },
    )
}

/// The tile beside the row: a gauge, as the status line has.
pub fn tile() -> String {
    views::tile("gauge", "warn")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) fn item(n: usize) -> Value {
        let sessions: Vec<Value> = (0..n)
            .map(|i| {
                json!({"node": if i % 3 == 0 { "laptop" } else { "workers" }, "sessionId": format!("s{i}"),
                    "tab": format!("tab {i}"), "chosen": i == 1})
            })
            .collect();
        json!({"id": "limits:claude", "kind": "limits", "title": "t", "askedAt": 0,
            "limits": {"harness": "claude", "roomAt": "2026-12-01T21:00:00Z", "account": "spare@example.com",
                "currency": "USD", "perHour": 4.2, "left": 423.6, "limit": 1000.0, "sessions": sessions}})
    }

    #[test]
    fn money_groups_thousands() {
        assert_eq!(money(1000.0, "USD"), "$1,000");
        assert_eq!(money(423.6, "USD"), "$423.60");
        assert_eq!(money(4.2, ""), "$4.20");
        assert_eq!(money(1234567.0, "EUR"), "1,234,567 EUR");
    }

    fn ctx_now() -> i64 {
        1_796_126_400_000 // 2026-12-01T12:00:00Z
    }

    #[test]
    fn the_card_says_who_pays_and_what_is_left() {
        let stepup = |_: &str| None;
        let c = Ctx { can_act: true, csrf: "k", now: ctx_now(), stepup: &stepup, here: "/needs-you" };
        let o = card(&item(3), Ok(()), &c);
        assert!(o.contains("in 9 hours. 3&nbsp;sessions are waiting for it."), "{o}");
        assert!(o.contains("data-clock>21:00&nbsp;UTC</time>"), "the time stays in one piece: {o}");
        assert!(o.contains("Every Claude account is spent until"), "{o}");
        assert!(
            o.contains("paid with spare@example.com&#x27;s extra usage")
                || o.contains("paid with spare@example.com's extra usage"),
            "{o}"
        );
        assert!(o.contains("Spending about $4.20 an hour now. $423.60 is left of the $1,000 monthly limit."), "{o}");
        assert_eq!(o.matches(r#"data-session=""#).count(), 3);
        assert!(!o.contains("Show all"));
        assert!(o.contains(r#"data-session="s1" checked"#), "chosen ones come ticked: {o}");
    }

    #[test]
    fn past_five_the_card_lists_machines_and_shows_all_on_request() {
        let stepup = |_: &str| None;
        let c = Ctx { can_act: true, csrf: "k", now: ctx_now(), stepup: &stepup, here: "/needs-you" };
        let o = card(&item(17), Ok(()), &c);
        assert_eq!(o.matches("data-machine=").count(), 2);
        assert!(
            o.contains(r#"<span class="when-closed">Show all 17</span><span class="when-open">Show fewer</span>"#),
            "{o}"
        );
        assert!(o.contains(r#"data-machine="workers" data-mixed="true""#), "{o}");
        // Every session is listed once, under its own machine.
        assert_eq!(o.matches(r#"data-session=""#).count(), 17);
        let laptop = &o[o.find(r#"data-machine="laptop""#).unwrap()..o.find(r#"data-machine="workers""#).unwrap()];
        assert_eq!(laptop.matches(r#"data-node="laptop""#).count(), 6, "{laptop}");
        assert!(!laptop.contains(r#"data-node="workers""#), "{laptop}");
    }

    #[test]
    fn a_harness_name_is_escaped() {
        let stepup = |_: &str| None;
        let c = Ctx { can_act: true, csrf: "k", now: ctx_now(), stepup: &stepup, here: "/needs-you" };
        let mut i = item(1);
        i["limits"]["harness"] = json!("<b>x");
        let o = card(&i, Ok(()), &c);
        assert!(!o.contains("<b>"), "{o}");
        assert!(o.contains("&lt;b&gt;x"), "{o}");
    }

    #[test]
    fn without_a_rate_the_spend_line_says_only_what_is_left() {
        let stepup = |_: &str| None;
        let c = Ctx { can_act: true, csrf: "k", now: ctx_now(), stepup: &stepup, here: "/needs-you" };
        let mut i = item(1);
        i["limits"]["perHour"] = Value::Null;
        let o = card(&i, Err("view only"), &c);
        assert!(o.contains(r#"<p class="todo-limits-spend">$423.60 is left"#), "{o}");
        assert!(o.contains(" disabled"), "a viewer who can't act sees the ticks greyed: {o}");
        // The row's time is the card's: in the viewer's clock once the page's script has run.
        let t = title(&i, ctx_now());
        assert!(t.starts_with(r#"Claude usage is back at <time datetime=""#), "{t}");
        assert!(
            t.contains(r#"" data-clock>21:00&nbsp;UTC</time>, in 9 hours. 1&nbsp;session is waiting for it."#),
            "{t}"
        );
    }
}
