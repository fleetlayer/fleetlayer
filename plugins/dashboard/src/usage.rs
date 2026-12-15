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
    // The sessions on each model, and changing them, are on Sessions' Models tab (Nathan, 8 Dec 2026).
    if !crate::settings::groups(s).is_empty() {
        o.push_str(r#"<p class="hint">The sessions on each model, beside each account's allowance for it, are on <a href="/sessions?tab=models">Sessions, Models</a>.</p>"#);
    }
    o.push_str(&claude_section(s, &claude, c));
    o.push_str(&other_harnesses(s, c));
    o.push_str(&spend_section(s, c, tag));
    o
}

/// Whether Usage earns a place in the sidebar (sc-11020): once a second subscription account is seen, of Claude, Codex or
/// any harness whose node reads its usage. With one there's nothing to compare or spread work across yet.
pub fn in_use(s: &Snapshot) -> bool {
    let accounts: std::collections::BTreeSet<(&str, &str)> =
        s.readings.iter().filter(|r| r.kind.ends_with(".usage")).map(|r| (r.kind.as_str(), r.key.as_str())).collect();
    accounts.len() >= 2
}

/// Usage over time and when each limit will be reached (`trend.rs`), first on the page. Nothing until the control plane
/// has a history.
fn trend(s: &Snapshot, c: &Ctx) -> String {
    crate::trend::section(s.usage_trend.as_ref()) + &crate::overflow_cap::card(s.usage_trend.as_ref(), c)
}

/// Under an account's allowances: its week over time, when it will run out, and its tokens and their API cost an hour.
fn account_extra(s: &Snapshot, _c: &Ctx, key: &str) -> String {
    crate::trend::account_extra(s.usage_trend.as_ref(), "claude", key) + &sessions_on(s, key)
}

/// The running sessions on an account (`claude.sessions`, from each node's account rotator), by `tab@node`.
fn sessions_on(s: &Snapshot, key: &str) -> String {
    // One reading per node for each account: the control plane keeps the newest of each kind, key and node.
    let ids: std::collections::BTreeSet<&str> = s
        .readings
        .iter()
        .filter(|r| r.kind == "claude.sessions" && r.key == key)
        .flat_map(|r| r.data["sessions"].as_array().into_iter().flatten().filter_map(Value::as_str))
        .collect();
    let mut names: Vec<String> =
        s.live_sessions().filter(|x| ids.contains(x.session_id.as_str())).map(|x| x.address()).collect();
    if names.is_empty() {
        return String::new();
    }
    names.sort();
    let more = names.len().saturating_sub(6);
    names.truncate(6);
    let list = names.iter().map(|n| esc(n)).collect::<Vec<_>>().join(", ");
    let more = if more > 0 { format!(" and {more} more") } else { String::new() };
    format!(r#"<p class="row-sub use-sessions">On it now: {list}{more}</p>"#)
}

/// One allowance: its share used, and when it starts again (None once it has).
pub(crate) type Window = (f64, Option<i64>);

/// One account's figures, each from the newest reading that has it: sessions report the 5-hour and weekly windows as
/// they work, and only the hub's polls carry the per-model weeks, so the newest whole reading would lose them.
pub(crate) struct Account {
    key: String,
    pub(crate) name: String,
    tier: String,
    five: Option<Window>,
    week: Option<Window>,
    pub(crate) models: BTreeMap<String, Window>,
    /// When the newest figure here was read.
    at: i64,
}

fn window(w: &Value, now: i64) -> Option<Window> {
    let pct = window_pct(w, now)?;
    let reset = w["resetsAt"].as_str().and_then(iso_ms).filter(|t| *t > now);
    Some((pct, reset))
}

pub(crate) fn accounts(s: &Snapshot, kind: &str, now: i64) -> Vec<Account> {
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
pub(crate) fn allowance(label: &str, w: &Window, now: i64) -> String {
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
                "No account usage yet",
                "The AI auth hub and the sessions on each machine report every account's use here."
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

pub(crate) fn harness_word(h: &str) -> String {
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
/// budget and forecast, filtered by purpose (tag). Shown only to people who may read the node it comes from: the page's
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
                    r#"<div class="meters use-spend">{}</div>"#,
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
    fn usage_shows_in_the_sidebar_from_the_second_account() {
        let r = |kind: &str, key: &str, node: &str| Reading {
            kind: kind.into(),
            key: key.into(),
            node: node.into(),
            at: iso(now_ms()),
            data: serde_json::json!({}),
        };
        let mut s = Snapshot::default();
        assert!(!in_use(&s), "no account yet");
        s.readings =
            vec![r("claude.usage", "a", "laptop"), r("claude.usage", "a", "server"), r("node.status", "", "x")];
        assert!(!in_use(&s), "one account, read by two machines");
        s.readings.push(r("codex.usage", "b", "laptop"));
        assert!(in_use(&s), "a second account, of another harness");
        assert!(in_use(&crate::demo::Demo::new().snapshot()), "the demo's three");
    }

    #[test]
    fn the_demo_reads_as_a_usage_page() {
        let s = crate::demo::Demo::new().snapshot();
        let now = now_ms();
        let o = page(&s, &ctx(now), None);
        assert!(o.contains("<h1>Usage</h1>"), "{o}");
        assert!(o.contains("Claude: 0.4 of 3 accounts&#39; weekly use left. Next weekly reset in 19 h."), "{o}");
        // The trend first: the pool's forecast and charts, and each account's week in its row.
        assert!(o.find("Burn rate and forecast") < o.find("alex@example.com"), "{o}");
        assert!(o.contains("every Claude account runs out in") && o.contains("trend-spark"), "{o}");
        // Which sessions are on each account, from every node's rotator.
        assert!(o.contains("On it now: api-refactor@workers, design-review@laptop, docs-site@workers"), "{o}");
        assert!(o.contains("alex@example.com") && o.contains("Max 20x") && o.contains("5 hours"), "{o}");
        assert!(o.contains("resets in 2 days") && o.contains(r#"id="acct-account-1""#), "{o}");
        assert!(o.contains("Fable week"), "the hub's per-model weeks show: {o}");
        assert!(o.contains("Claude Code sessions running"), "{o}");
        assert!(o.contains("Codex"), "{o}");
        assert!(o.contains("Spend this month") && o.contains("Claude extra usage") && o.contains("182.40 USD"), "{o}");
        assert!(o.contains("on course for 259.00 EUR") && o.contains("budget 250.00 EUR"), "{o}");
        // The cards carry the numbers: no sentences or tables of totals under them.
        assert!(!o.contains("so far, on course for") && !o.contains("By purpose") && !o.contains("<table"), "{o}");
        let ci = page(&s, &ctx(now), Some("ci"));
        assert!(ci.contains("Hetzner build server") && !ci.contains("Claude extra usage"), "{ci}");
        assert!(ci.contains(r#"href="/usage?tag=ci" aria-current="page""#), "{ci}");
        assert!(!o.contains("An account taken out"), "an account the index no longer lists isn't counted");
        assert!(page(&s, &ctx(now), Some("nope")).contains("No account is tagged nope"));
        assert!(!o.contains("capacity.host") && !o.contains("Waiting for room"));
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
        assert!(o.contains("Fable week") && o.contains("resets in 5 h") && o.contains("1\u{a0}min\u{a0}ago"), "{o}");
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
