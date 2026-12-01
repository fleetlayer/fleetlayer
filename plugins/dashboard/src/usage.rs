//! The Usage page: what the fleet's agents use of their subscriptions and what it costs. Each Claude account's
//! 5-hour, weekly and per-model allowances with when they reset (`claude.usage`, named by `claude.signin_age`), the
//! same for other harnesses as their nodes read it (`codex.usage` and any other `<harness>.usage`), and the month's
//! spend (`spend.month`). Burn-rate charts and forecasts (`trend`) go at the top once readings keep a history.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde_json::Value;

use crate::capacity::{iso_ms, meter, newest, newest_per_node, num, plural, resets_at, window_pct};
use crate::model::{Reading, Snapshot};
use crate::views::{Ctx, ago, empty, errors, esc, page_head, sec_head, tile};

pub fn page(s: &Snapshot, c: &Ctx, tag: Option<&str>) -> String {
    let mut o = errors(s);
    let claude = accounts(s, "claude.usage", c.now);

    // The summary: the week's room on the Claude accounts, and when the next week starts.
    let mut summary = vec![];
    let weeks: Vec<f64> = claude.iter().filter_map(|a| a.week.as_ref().map(|w| w.0)).collect();
    if !weeks.is_empty() {
        let left: f64 = weeks.iter().map(|p| 100.0 - p.clamp(0.0, 100.0)).sum();
        summary.push(format!("Claude: {:.1} of {} accounts' weekly use left.", left / 100.0, weeks.len()));
    }
    if let Some(next) = claude.iter().filter_map(|a| a.week.as_ref().and_then(|w| w.1)).filter(|t| *t > c.now).min() {
        summary.push(format!("Next weekly reset {}.", resets_at(next, c.now).trim_start_matches("resets ")));
    }
    if summary.is_empty() {
        summary.push("What the agents use of each subscription, and what it costs.".into());
    }
    o.push_str(&page_head("Usage", &esc(&summary.join(" "))));

    o.push_str(&trend(s, c));
    o.push_str(&claude_section(s, &claude, c));
    o.push_str(&other_harnesses(s, c));
    o.push_str(&spend_section(s, c, tag));
    o
}

/// Usage over time and when each limit will be reached (sc-8481), first on the page. Nothing until readings keep a
/// history: the control plane holds only each reading's newest value.
fn trend(_s: &Snapshot, _c: &Ctx) -> String {
    String::new()
}

/// Under an account's allowances: its usage over time and when it will run out (sc-8481). Nothing until readings keep a
/// history.
fn account_extra(_s: &Snapshot, _c: &Ctx, _key: &str) -> String {
    String::new()
}

/// One allowance: its share used, and when it starts again (None once it has).
type Window = (f64, Option<i64>);

/// One account's figures, each from the newest reading that has it: sessions report the 5-hour and weekly windows as
/// they work, and only the hub's polls carry the per-model weeks, so the newest whole reading would lose them.
struct Account {
    key: String,
    name: String,
    tier: String,
    five: Option<Window>,
    week: Option<Window>,
    models: BTreeMap<String, Window>,
    /// When the newest figure here was read.
    at: i64,
}

fn window(w: &Value, now: i64) -> Option<Window> {
    let pct = window_pct(w, now)?;
    let reset = w["resetsAt"].as_str().and_then(iso_ms).filter(|t| *t > now);
    Some((pct, reset))
}

fn accounts(s: &Snapshot, kind: &str, now: i64) -> Vec<Account> {
    let mut readings: Vec<&Reading> = s.readings.iter().filter(|r| r.kind == kind).collect();
    readings.sort_by_key(|r| iso_ms(&r.at).unwrap_or(0));
    let names = newest(s, "claude.signin_age");
    let mut by_key: BTreeMap<&str, Account> = BTreeMap::new();
    for r in readings {
        let d = &r.data;
        let a = by_key.entry(&r.key).or_insert_with(|| {
            let si = names.iter().find(|x| x.key == r.key).map(|x| &x.data);
            let name = si
                .and_then(|d| d["email"].as_str())
                .or_else(|| d["email"].as_str())
                .or_else(|| d["label"].as_str())
                .map(str::to_string)
                .unwrap_or_else(|| format!("Account {}", r.key.chars().take(8).collect::<String>()));
            let tier =
                si.and_then(|d| d["tier"].as_str()).or_else(|| d["plan"].as_str()).map(tier_words).unwrap_or_default();
            Account { key: r.key.clone(), name, tier, five: None, week: None, models: BTreeMap::new(), at: 0 }
        });
        a.at = a.at.max(iso_ms(&r.at).unwrap_or(0));
        if let Some(w) = window(&d["fiveHour"], now) {
            a.five = Some(w);
        }
        if let Some(w) = window(&d["sevenDay"], now) {
            a.week = Some(w);
        }
        for (model, w) in d["models"].as_object().into_iter().flatten() {
            if let Some(w) = window(w, now) {
                a.models.insert(model.clone(), w);
            }
        }
    }
    let mut v: Vec<Account> = by_key.into_values().collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

/// A meter with its reset time beside it, in words.
fn allowance(label: &str, w: &Window, now: i64) -> String {
    let when = w.1.map(|t| resets_at(t, now)).unwrap_or_default();
    let m = meter(label, w.0, &format!("{:.0}%", w.0), 75.0, 90.0, &when);
    m.replacen("</div>", &format!(r#"<span class="when">{}</span></div>"#, esc(&when)), 1)
}

fn account_rows(s: &Snapshot, accounts: &[Account], c: &Ctx) -> String {
    let mut o = String::from(r#"<div class="list">"#);
    for a in accounts {
        let mut meters = String::new();
        if let Some(w) = &a.five {
            meters.push_str(&allowance("5 hours", w, c.now));
        }
        if let Some(w) = &a.week {
            meters.push_str(&allowance("Week", w, c.now));
        }
        for (model, w) in &a.models {
            meters.push_str(&allowance(&format!("{model} week"), w, c.now));
        }
        let worst = [&a.five, &a.week].into_iter().flatten().chain(a.models.values()).map(|w| w.0).fold(0.0, f64::max);
        let tone = if worst >= 90.0 {
            "bad"
        } else if worst >= 75.0 {
            "warn"
        } else {
            ""
        };
        let sub = if a.tier.is_empty() { String::new() } else { format!(r#"<p class="row-sub">{}</p>"#, esc(&a.tier)) };
        let _ = write!(
            o,
            r#"<div class="row" id="acct-{}">{}<div class="row-body"><p class="row-title">{}</p>{sub}<div class="meters use-meters">{meters}</div>{}</div><div class="row-end"><span class="row-meta">{}</span></div></div>"#,
            esc(&a.key),
            tile("gauge", tone),
            esc(&a.name),
            account_extra(s, c, &a.key),
            esc(&ago(a.at, c.now))
        );
    }
    o + "</div>"
}

/// The live sessions of a harness (`claude`, `codex`).
fn running(s: &Snapshot, harness: &str) -> usize {
    s.live_sessions().filter(|x| x.harness().split('-').next() == Some(harness)).count()
}

fn sessions_link(n: usize, harness: &str) -> Option<String> {
    (n > 0).then(|| format!("{} running", plural(n, &format!("{harness} session"))))
}

fn claude_section(s: &Snapshot, accounts: &[Account], c: &Ctx) -> String {
    let mut o = String::from(r#"<section aria-labelledby="use-claude">"#);
    let link = sessions_link(running(s, "claude"), "Claude Code");
    o.push_str(&sec_head("use-claude", "Claude", Some(accounts.len()), link.as_deref().map(|t| ("/sessions", t))));
    if accounts.is_empty() {
        let _ = write!(
            o,
            r#"<div class="list">{}</div>"#,
            empty(
                "gauge",
                "No account usage yet",
                "The Claude hub and the sessions on each machine report every account's use here."
            )
        );
    } else {
        o.push_str(&account_rows(s, accounts, c));
    }
    o + "</section>"
}

/// Every other harness: a section per `<harness>.usage` kind, and a line for a harness whose sessions run but whose
/// usage no node reads yet.
fn other_harnesses(s: &Snapshot, c: &Ctx) -> String {
    let mut kinds: Vec<&str> =
        s.readings.iter().map(|r| r.kind.as_str()).filter(|k| k.ends_with(".usage") && *k != "claude.usage").collect();
    kinds.sort_unstable();
    kinds.dedup();
    let mut o = String::new();
    for kind in &kinds {
        let harness = kind.trim_end_matches(".usage");
        let title = harness_word(harness);
        let id = format!("use-{}", harness.replace(|ch: char| !ch.is_ascii_alphanumeric(), "-"));
        let accounts = accounts(s, kind, c.now);
        let link = sessions_link(running(s, harness), &title);
        let _ = write!(o, r#"<section aria-labelledby="{id}">"#);
        o.push_str(&sec_head(&id, &title, Some(accounts.len()), link.as_deref().map(|t| ("/sessions", t))));
        o.push_str(&account_rows(s, &accounts, c));
        o.push_str("</section>");
    }
    if !kinds.contains(&"codex.usage") && running(s, "codex") > 0 {
        let _ = write!(
            o,
            r#"<p class="hint">Codex: {} running. Its accounts' usage shows here once a node reads it.</p>"#,
            plural(running(s, "codex"), "session")
        );
    }
    o
}

fn harness_word(h: &str) -> String {
    match h {
        "codex" => "Codex".into(),
        "claude" => "Claude".into(),
        "gemini" => "Gemini".into(),
        _ => {
            let mut ch = h.chars();
            ch.next().map(|f| f.to_uppercase().collect::<String>() + ch.as_str()).unwrap_or_default()
        }
    }
}

/// Spend this month: each provider account's `spend.month` reading (AI extra usage, machines and hosting), with its
/// budget and forecast, and totals per currency. Shown only to people who may read the node it comes from: the page's
/// readings are already the viewer's.
fn spend_section(s: &Snapshot, c: &Ctx, tag: Option<&str>) -> String {
    // Only this month's figures, and only accounts the newest index from their node still lists: readings are never
    // deleted, so an account taken out (or renamed) would otherwise count for ever.
    let indexes = newest_per_node(s, "spend.index");
    let listed = |r: &Reading| match indexes.get(r.node.as_str()) {
        Some(ix) => ix.data["accounts"].as_array().is_some_and(|a| a.iter().any(|k| k.as_str() == Some(&r.key))),
        None => true,
    };
    let this_month = |r: &Reading| r.data["periodEnd"].as_str().and_then(iso_ms).is_none_or(|end| end > c.now);
    let all: Vec<&Reading> = newest(s, "spend.month").into_iter().filter(|r| listed(r) && this_month(r)).collect();
    let tags_of = |r: &Reading| -> Vec<String> {
        r.data["tags"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_string)).collect()
    };
    let spend: Vec<&Reading> =
        all.iter().copied().filter(|r| tag.is_none_or(|t| tags_of(r).iter().any(|x| x == t))).collect();
    if all.is_empty() {
        return r#"<p class="hint">Spend on extra AI usage and on machines shows here once a provider plugin reads those bills (and only to people allowed to read them).</p>"#.into();
    }
    let mut o = String::from(r#"<section aria-labelledby="cap-spend">"#);
    o.push_str(&sec_head("cap-spend", "Spend this month", Some(spend.len()), None));
    if spend.is_empty() {
        let _ = write!(o, r#"<p class="hint">No account is tagged {}.</p>"#, esc(tag.unwrap_or("")));
    }
    // Filter by purpose: an account tagged with several counts in each.
    let mut every_tag: Vec<String> = all.iter().flat_map(|r| tags_of(r)).collect();
    every_tag.sort();
    every_tag.dedup();
    if !every_tag.is_empty() {
        o.push_str(r#"<nav class="filters" aria-label="Spend by purpose">"#);
        let _ = write!(o, r#"<a href="/usage"{}>All</a>"#, if tag.is_none() { r#" aria-current="page""# } else { "" });
        for t in &every_tag {
            let enc: String = form_urlencoded::byte_serialize(t.as_bytes()).collect();
            let _ = write!(
                o,
                r#"<a href="/usage?tag={enc}"{}>{}</a>"#,
                if tag == Some(t.as_str()) { r#" aria-current="page""# } else { "" },
                esc(t)
            );
        }
        o.push_str("</nav>");
    }
    // Totals per category and currency, spent and forecast.
    let mut totals: BTreeMap<(String, String), (f64, f64, Option<f64>)> = BTreeMap::new();
    o.push_str(r#"<div class="list">"#);
    let mut rows: Vec<&&Reading> = spend.iter().collect();
    rows.sort_by(|a, b| {
        let cat = |r: &Reading| r.data["category"].as_str().unwrap_or("other").to_string();
        (cat(a), num(&b.data["spent"]).unwrap_or(0.0).to_bits())
            .cmp(&(cat(b), num(&a.data["spent"]).unwrap_or(0.0).to_bits()))
    });
    for r in rows {
        let d = &r.data;
        let cur = d["currency"].as_str().unwrap_or("").to_string();
        let spent = num(&d["spent"]).unwrap_or(0.0);
        let forecast = num(&d["forecast"]);
        let budget = num(&d["budget"]);
        let cat = d["category"].as_str().unwrap_or("other").to_string();
        let t = totals.entry((cat.clone(), cur.clone())).or_insert((0.0, 0.0, None));
        t.0 += spent;
        t.1 += forecast.unwrap_or(spent);
        if let Some(b) = budget {
            t.2 = Some(t.2.unwrap_or(0.0) + b);
        }
        let label = d["label"].as_str().map(str::to_string).unwrap_or_else(|| r.key.clone());
        let mut sub = vec![category_word(&cat).to_string()];
        if let Some(f) = forecast {
            sub.push(format!("on course for {}", money(f, &cur)));
        }
        let meter = match budget.filter(|b| *b > 0.0) {
            Some(b) => {
                let pct = forecast.unwrap_or(spent) * 100.0 / b;
                sub.push(format!("budget {}", money(b, &cur)));
                format!(
                    r#"<div class="meters cap-usage">{}</div>"#,
                    meter(
                        "of budget",
                        pct,
                        &format!("{pct:.0}%"),
                        90.0,
                        100.0,
                        "the month's forecast against its budget"
                    )
                )
            }
            None => String::new(),
        };
        let tone = match budget {
            Some(b) if b > 0.0 && forecast.unwrap_or(spent) > b => "bad",
            Some(b) if b > 0.0 && forecast.unwrap_or(spent) > b * 0.9 => "warn",
            _ => "",
        };
        let read = iso_ms(&r.at).unwrap_or(0);
        let every_ms = d["every"].as_i64().unwrap_or(3600) * 1000;
        // Not read for twice its interval and an hour: the figure may be out of date.
        let at = if c.now - read > 2 * every_ms + 3_600_000 {
            format!("read {}, may be out of date", ago(read, c.now))
        } else {
            ago(read, c.now)
        };
        let _ = write!(
            o,
            r#"<div class="row">{}<div class="row-body"><p class="row-title">{} <span class="sub">{}</span></p><p class="row-sub">{}</p>{meter}</div><div class="row-end"><span class="row-meta">{}</span></div></div>"#,
            tile("rocket", tone),
            esc(&label),
            esc(&money(spent, &cur)),
            esc(&sub.join(" · ")),
            esc(&at)
        );
    }
    o.push_str("</div>");
    let lines: Vec<String> = totals
        .iter()
        .map(|((cat, cur), (spent, forecast, budget))| {
            let mut l = format!(
                "{}: {} so far, on course for {}",
                category_word(cat),
                money(*spent, cur),
                money(*forecast, cur)
            );
            if let Some(b) = budget {
                l.push_str(&format!(" against {}", money(*b, cur)));
            }
            l
        })
        .collect();
    let _ = write!(o, r#"<p class="hint">{}.</p>"#, esc(&lines.join("; ")));
    // Each purpose's month so far, against its budget (from the index).
    let budgets: Vec<Value> =
        indexes.values().flat_map(|ix| ix.data["budgets"].as_array().cloned().unwrap_or_default()).collect();
    let mut by_tag: BTreeMap<(String, String), (f64, f64)> = BTreeMap::new();
    for r in &spend {
        let cur = r.data["currency"].as_str().unwrap_or("").to_string();
        let spent = num(&r.data["spent"]).unwrap_or(0.0);
        let forecast = num(&r.data["forecast"]).unwrap_or(spent);
        for t in tags_of(r) {
            let e = by_tag.entry((t, cur.clone())).or_insert((0.0, 0.0));
            e.0 += spent;
            e.1 += forecast;
        }
    }
    if !by_tag.is_empty() {
        let mut parts = vec![];
        for ((t, cur), (spent, forecast)) in &by_tag {
            let of_tag: Vec<&Value> = budgets.iter().filter(|b| b["tag"].as_str() == Some(t.as_str())).collect();
            let b =
                of_tag.iter().find(|b| b["currency"].as_str() == Some(cur.as_str())).and_then(|b| num(&b["monthly"]));
            let over = b.is_some_and(|b| *forecast > b);
            let mut p = format!("{t}: {} so far, on course for {}", money(*spent, cur), money(*forecast, cur));
            if let Some(b) = b {
                p.push_str(&format!(" of a {} budget{}", money(b, cur), if over { ", over" } else { "" }));
            } else if let Some(other) = of_tag.first().and_then(|b| b["currency"].as_str()) {
                p.push_str(&format!(" (its budget is in {other}, this spend in {cur})"));
            }
            parts.push(p);
        }
        let _ = write!(
            o,
            r#"<p class="hint">By purpose (an account with several counts in each): {}.</p>"#,
            esc(&parts.join("; "))
        );
    }
    o + "</section>"
}

fn category_word(c: &str) -> &'static str {
    match c {
        "ai" => "AI usage",
        "machines" => "Machines and hosting",
        _ => "Other",
    }
}

/// `120.50 EUR`.
fn money(v: f64, cur: &str) -> String {
    if cur.is_empty() { format!("{v:.2}") } else { format!("{v:.2} {cur}") }
}

/// `default_claude_max_20x` → "Max 20x".
fn tier_words(t: &str) -> String {
    let t = t.trim_start_matches("default_claude_");
    let mut w: Vec<String> = t.split('_').map(str::to_string).collect();
    if let Some(first) = w.first_mut() {
        let mut ch = first.chars();
        if let Some(f) = ch.next() {
            *first = f.to_uppercase().collect::<String>() + ch.as_str();
        }
    }
    w.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::now_ms;

    fn ctx(now: i64) -> Ctx<'static> {
        Ctx { can_act: false, csrf: "tok", now, stepup: &|_: &str| None, here: "/usage" }
    }

    fn iso(ms: i64) -> String {
        jiff::Timestamp::from_millisecond(ms).unwrap().to_string()
    }

    #[test]
    fn the_demo_reads_as_a_usage_page() {
        let s = crate::demo::Demo::new().snapshot();
        let now = now_ms();
        let o = page(&s, &ctx(now), None);
        assert!(o.contains("<h1>Usage</h1>"), "{o}");
        assert!(o.contains("Claude: 1.3 of 3 accounts&#39; weekly use left. Next weekly reset in 19 h."), "{o}");
        assert!(o.contains("alex@example.com") && o.contains("Max 20x") && o.contains("5 hours"), "{o}");
        assert!(o.contains("resets in 2 days") && o.contains(r#"id="acct-account-1""#), "{o}");
        assert!(o.contains("Fable week"), "the hub's per-model weeks show: {o}");
        assert!(o.contains("Claude Code sessions running"), "{o}");
        assert!(o.contains("Codex"), "{o}");
        assert!(o.contains("Spend this month") && o.contains("Claude extra usage") && o.contains("182.40 USD"), "{o}");
        assert!(o.contains("on course for 259.00 EUR") && o.contains("budget 250.00 EUR"), "{o}");
        assert!(
            o.contains("Machines and hosting: 168.20 EUR so far, on course for 259.00 EUR against 250.00 EUR"),
            "{o}"
        );
        assert!(
            o.contains("By purpose")
                && o.contains("ci: 168.20 EUR so far, on course for 259.00 EUR of a 200.00 EUR budget, over"),
            "{o}"
        );
        let ci = page(&s, &ctx(now), Some("ci"));
        assert!(ci.contains("Hetzner build server") && !ci.contains("Claude extra usage"), "{ci}");
        assert!(ci.contains(r#"href="/usage?tag=ci" aria-current="page""#), "{ci}");
        assert!(!o.contains("An account taken out"), "an account the index no longer lists isn't counted");
        assert!(page(&s, &ctx(now), Some("nope")).contains("No account is tagged nope"));
        assert!(!o.contains("capacity.host") && !o.contains("Queues now"));
        assert!(!o.contains('\u{2014}'), "no em dashes");
        assert!(!o.contains("<script"));
    }

    #[test]
    fn each_figure_comes_from_the_newest_reading_that_has_it() {
        let now = now_ms();
        let mut s = Snapshot::default();
        // The hub's poll, with a model's week; then a session's newer reading without one.
        s.readings.push(Reading {
            kind: "claude.usage".into(),
            key: "acct".into(),
            node: "hub".into(),
            at: iso(now - 10 * 60_000),
            data: serde_json::json!({"sevenDay": {"pct": 40.0}, "models": {"Fable": {"pct": 80.0, "resetsAt": iso(now + 3_600_000 * 5)}}}),
        });
        s.readings.push(Reading {
            kind: "claude.usage".into(),
            key: "acct".into(),
            node: "laptop".into(),
            at: iso(now - 60_000),
            data: serde_json::json!({"fiveHour": {"pct": 12.0}, "sevenDay": {"pct": 45.0}}),
        });
        let a = accounts(&s, "claude.usage", now);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].week.map(|w| w.0), Some(45.0));
        assert_eq!(a[0].five.map(|w| w.0), Some(12.0));
        assert_eq!(a[0].models.get("Fable").map(|w| w.0), Some(80.0));
        let o = page(&s, &ctx(now), None);
        assert!(o.contains("Fable week") && o.contains("resets in 5 h") && o.contains("1 min ago"), "{o}");
    }

    #[test]
    fn a_reset_window_is_empty_and_other_harnesses_get_their_own_section() {
        let now = now_ms();
        let old = iso(now - 10 * 60_000);
        let mut s = Snapshot::default();
        s.readings.push(Reading {
            kind: "claude.usage".into(),
            key: "acct".into(),
            node: "mini".into(),
            at: old.clone(),
            data: serde_json::json!({"sevenDay": {"pct": 97.0, "resetsAt": old}}),
        });
        s.readings.push(Reading {
            kind: "codex.usage".into(),
            key: "work".into(),
            node: "mini".into(),
            at: iso(now - 60_000),
            data: serde_json::json!({"email": "dev@example.com", "plan": "pro", "fiveHour": {"pct": 30.0}, "sevenDay": {"pct": 50.0}}),
        });
        let o = page(&s, &ctx(now), None);
        assert!(o.contains("1.0 of 1 accounts"), "{o}");
        assert!(o.contains(r#"<h2 id="use-codex">Codex"#) && o.contains("dev@example.com") && o.contains("Pro"), "{o}");
        assert!(!o.contains("once a node reads it"), "{o}");
    }

    #[test]
    fn nothing_measured_says_where_it_comes_from() {
        let o = page(&Snapshot::default(), &ctx(now_ms()), None);
        assert!(o.contains("No account usage yet"), "{o}");
        assert!(o.contains("Spend on extra AI usage"), "{o}");
    }

    #[test]
    fn words() {
        assert_eq!(tier_words("default_claude_max_20x"), "Max 20x");
        assert_eq!(harness_word("codex"), "Codex");
        assert_eq!(harness_word("gemini"), "Gemini");
    }
}
