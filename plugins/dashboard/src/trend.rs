//! The Usage page's trend (`GET /v1/usage/trend`, `docs/usage.md`): for each harness's pool of accounts, what's left
//! and how fast it's going, when it runs dry, tokens and their API cost, with charts over the last week; and for each
//! account row, a sparkline of its week and when it runs out. Charts are inline SVG in the page's own colours: one
//! measure per chart, the rate solid and its running average dashed, with a legend and a table to read the figures.

use serde_json::Value;

use crate::views::esc;

const HOUR: i64 = 3_600_000;
/// The chart's drawing box; it stretches to the page's width.
const W: f64 = 600.0;
const H: f64 = 120.0;

fn ms(s: &str) -> Option<i64> {
    s.parse::<jiff::Timestamp>().ok().map(|t| t.as_millisecond())
}

/// "in 40 min", "in 14 h", "in 2 days 4 h".
fn in_words(at: i64, now: i64) -> String {
    let m = ((at - now).max(0) + 30_000) / 60_000;
    match m {
        0..=59 => format!("in {m} min"),
        60..=2879 => format!("in {} h", (m + 30) / 60),
        _ => {
            let h = (m + 30) / 60;
            match h % 24 {
                0 => format!("in {} days", h / 24),
                r => format!("in {} days {r} h", h / 24),
            }
        }
    }
}

/// "14 h", "2 days 4 h": a length of time.
fn span(hours: f64) -> String {
    let h = hours.round() as i64;
    match (h / 24, h % 24) {
        (0, h) => format!("{h} h"),
        (1, 0) => "1 day".into(),
        (d, 0) => format!("{d} days"),
        (d, h) => format!("{d} day{} {h} h", if d == 1 { "" } else { "s" }),
    }
}

fn dollars(x: f64) -> String {
    if x >= 1000.0 {
        let whole = format!("{x:.0}");
        let (head, tail) = whole.split_at(whole.len() - 3);
        format!("${head},{tail}")
    } else if x >= 100.0 {
        format!("${x:.0}")
    } else {
        format!("${x:.2}")
    }
}

/// "2.1M", "640k", "900".
fn count(x: f64) -> String {
    if x >= 1e6 {
        format!("{:.1}M", x / 1e6)
    } else if x >= 1e3 {
        format!("{:.0}k", x / 1e3)
    } else {
        format!("{x:.0}")
    }
}

fn title_of(harness: &str) -> String {
    match harness {
        "claude" => "Claude".into(),
        "codex" => "Codex".into(),
        "pi" => "pi".into(),
        h => esc(h),
    }
}

/// The points of one field of a series: (when, value), skipping points without it.
fn field(series: &Value, name: &str) -> Vec<(i64, f64)> {
    series
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p["at"].as_str().and_then(ms)?, p[name].as_f64()?)))
        .collect()
}

/// An SVG path through the points, broken where readings are missing for more than three steps.
fn path(points: &[(i64, f64)], x: &dyn Fn(i64) -> f64, y: &dyn Fn(f64) -> f64, gap: i64) -> String {
    let mut d = String::new();
    let mut last: Option<i64> = None;
    for (at, v) in points {
        let cmd = if last.is_some_and(|l| at - l <= gap) { 'L' } else { 'M' };
        d.push_str(&format!("{cmd}{:.1} {:.1} ", x(*at), y(*v)));
        last = Some(*at);
    }
    d
}

/// The series' usual spacing: the median of its intervals. Not the smallest: the last point is always at `now`, often
/// only seconds after the one before, and a step that small broke the whole line into dots.
fn usual_step(points: &[(i64, f64)]) -> i64 {
    let mut steps: Vec<i64> = points.windows(2).map(|w| w[1].0 - w[0].0).collect();
    steps.sort_unstable();
    steps.get(steps.len() / 2).copied().unwrap_or(HOUR).max(60_000)
}

/// One chart: `main` solid, `avg` dashed (with a legend when there is one), its own y scale from 0, the time axis from
/// `since` to `now`, and a hover title on every point. `fmt` writes a value for the axis and the titles.
fn chart(
    label: &str,
    main: (&str, &[(i64, f64)]),
    avg: Option<(&str, &[(i64, f64)])>,
    since: i64,
    now: i64,
    fmt: &dyn Fn(f64) -> String,
) -> String {
    if main.1.len() < 2 {
        return String::new();
    }
    let top = main.1.iter().chain(avg.map(|a| a.1).unwrap_or(&[])).map(|p| p.1).fold(0.0_f64, f64::max);
    let top = if top <= 0.0 { 1.0 } else { top * 1.1 };
    let x = |at: i64| (at - since).max(0) as f64 / (now - since).max(1) as f64 * W;
    let y = |v: f64| H - v / top * H;
    let step = usual_step(main.1);
    let gap = step * 3;
    let mut hover = String::new();
    let width = (step as f64 / (now - since).max(1) as f64 * W).max(1.0);
    for (at, v) in main.1 {
        let when =
            jiff::Timestamp::from_millisecond(*at).map(|t| t.strftime("%a %H:%M UTC").to_string()).unwrap_or_default();
        let extra = avg
            .and_then(|a| a.1.iter().find(|p| p.0 == *at))
            .map(|p| format!(", {} {}", esc(avg.map_or("", |a| a.0)), fmt(p.1)))
            .unwrap_or_default();
        hover.push_str(&format!(
            r#"<rect x="{:.1}" y="0" width="{width:.1}" height="{H}"><title>{when}: {} {}{extra}</title></rect>"#,
            x(*at) - width / 2.0,
            esc(main.0),
            fmt(*v)
        ));
    }
    let legend = avg.map_or(String::new(), |a| {
        format!(
            r#"<p class="trend-legend"><span class="trend-key"><i class="k-main"></i>{}</span><span class="trend-key"><i class="k-avg"></i>{}</span></p>"#,
            esc(main.0),
            esc(a.0)
        )
    });
    let avg_path = avg.map_or(String::new(), |a| format!(r#"<path class="t-avg" d="{}"/>"#, path(a.1, &x, &y, gap)));
    let days = (now - since) / (24 * HOUR);
    format!(
        r#"<figure class="trend-chart"><figcaption>{label}</figcaption>{legend}<div class="trend-plot"><span class="trend-top">{}</span><svg viewBox="0 0 {W} {H}" preserveAspectRatio="none" role="img" aria-label="{label}"><line class="t-base" x1="0" y1="{H}" x2="{W}" y2="{H}"/><path class="t-main" d="{}"/>{avg_path}<g class="t-hover">{hover}</g></svg><span class="trend-axis"><span>{}</span><span>now</span></span></div></figure>"#,
        fmt(top / 1.1),
        path(main.1, &x, &y, gap),
        if days >= 1 {
            format!("{days} day{} ago", if days == 1 { "" } else { "s" })
        } else {
            format!("{} h ago", (now - since) / HOUR)
        },
        label = esc(label),
    )
}

/// The figures of one pool in a row of tiles, and its forecast in a sentence.
fn pool_figures(harness: &str, f: &Value, now: i64, capped: Option<bool>) -> String {
    let mut tiles = vec![];
    let cap = f["capacity"].as_f64().unwrap_or(0.0);
    if cap > 0.0 {
        let left = f["left"].as_f64().unwrap_or(0.0);
        let accounts = f["accounts"].as_u64().unwrap_or(0);
        tiles.push((
            format!("{:.0}%", left / cap * 100.0),
            format!("of the week left across {accounts} account{}", if accounts == 1 { "" } else { "s" }),
        ));
        if let Some(a) = f["avgPerHour"].as_f64() {
            tiles.push((format!("{:.0}%", a / cap * 100.0 * 24.0), "of the week used a day, over the last day".into()));
        }
    }
    if let Some(t) = f["avgTokensPerHour"].as_f64() {
        tiles.push((count(t), "tokens an hour, over the last day".into()));
    }
    if let Some(c) = f["avgCostPerHour"].as_f64() {
        tiles.push((dollars(c), "an hour at API prices".into()));
    }
    if let Some(c) = f["apiCostToNextReset"].as_f64() {
        tiles.push((dollars(c), "at API prices until the next reset".into()));
    }
    let tiles: String = tiles
        .iter()
        .map(|(v, l)| format!(r#"<div class="trend-tile"><b>{}</b><span>{}</span></div>"#, esc(v), esc(l)))
        .collect();
    let forecast = forecast_line(harness, f, now);
    let overflow = overflow_line(f, capped);
    format!(r#"<div class="trend-tiles">{tiles}</div>{forecast}{overflow}"#)
}

/// The overflow account: who it is, and whether sessions are using it now (every subscription account spent), or
/// can't because its daily cap closed it (`capped`: Some, with whether this viewer may raise the cap).
fn overflow_line(f: &Value, capped: Option<bool>) -> String {
    let o = &f["overflow"];
    let Some(who) = o["email"].as_str().or(o["account"].as_str()) else { return String::new() };
    let who = esc(who);
    if let Some(may_raise) = capped
        && o["inUse"] == true
    {
        let raise = if may_raise { r##" <a href="#use-overflow">Raise the cap</a>"## } else { "" };
        return format!(
            r#"<p class="trend-forecast is-warn">Every subscription is spent, and {who} has reached its daily cap.{raise}</p>"#
        );
    }
    // It can only spend with extra usage on and credit left: say so, or it's a backstop that isn't there.
    if o["ready"] == false {
        let why = match o["disabledReason"].as_str() {
            Some("out_of_credits") => "it's out of credits",
            _ if o["enabled"] == false => "extra usage is off for it",
            _ => "it has reached its monthly limit",
        };
        return format!(
            r#"<p class="trend-forecast is-warn">Overflow account {who} can't take over: {why}. Turn extra usage on for it on claude.ai.</p>"#
        );
    }
    let money = |v: &Value| v.as_f64().map(dollars);
    let spend = match (money(&o["spent"]), money(&o["limit"])) {
        (Some(s), Some(l)) => format!(" {s} of {l} this month."),
        (Some(s), None) => format!(" {s} this month."),
        _ => String::new(),
    };
    if o["inUse"] == true {
        let rate = money(&o["perHour"]).map(|r| format!(" {r} an hour now.")).unwrap_or_default();
        let to = money(&o["toNextReset"]).map(|t| format!(" About {t} until the next reset.")).unwrap_or_default();
        format!(
            r#"<p class="trend-forecast is-warn">Every subscription is spent: sessions are using {who}, the overflow account, which spends extra usage.{spend}{rate}{to}</p>"#
        )
    } else {
        // The overflow card says what the account is and its daily cap; this is only the month, named as such, so it
        // isn't read as a second cap (the craftsman, 15 Dec).
        match (money(&o["spent"]), money(&o["limit"])) {
            (Some(s), Some(l)) => format!(
                r#"<p class="trend-forecast">Extra usage on the overflow account this month: {s} of its {l} monthly limit.</p>"#
            ),
            (Some(s), None) => {
                format!(r#"<p class="trend-forecast">Extra usage on the overflow account this month: {s}.</p>"#)
            }
            _ => String::new(),
        }
    }
}

/// "At the last 3 days' pace, every Claude account runs out in 14 h and the first is back in 2 days: 34 h without,
/// $410 at API prices." Or that it lasts. The control plane chooses the pace (`basis`); this only words it.
fn forecast_line(harness: &str, f: &Value, now: i64) -> String {
    if f["capacity"].as_f64().unwrap_or(0.0) <= 0.0 {
        return String::new();
    }
    let basis = f["basis"].as_str().unwrap_or("this pace");
    let x = &f["outlook"];
    if !x.is_object() {
        if f["pacePerHour"].is_number() {
            return format!(
                r#"<p class="trend-forecast is-ok">At {}, {} usage lasts until accounts reset.</p>"#,
                esc(basis),
                title_of(harness)
            );
        }
        return String::new();
    }
    let (Some(dry), Some(back)) = (x["dryAt"].as_str().and_then(ms), x["backAt"].as_str().and_then(ms)) else {
        return String::new();
    };
    let cost = x["apiCost"].as_f64().map(|c| format!(", about {} at API prices", dollars(c))).unwrap_or_default();
    format!(
        r#"<p class="trend-forecast is-warn">At {}, every {} account runs out {}, and the first one is back {}: {} without{cost}.</p>"#,
        esc(basis),
        title_of(harness),
        in_words(dry, now),
        in_words(back, now),
        span(x["gapHours"].as_f64().unwrap_or(0.0)),
    )
}

/// The Usage page's trend section: each pool's figures, forecast and charts. Empty when there's no history yet.
pub fn section(t: Option<&Value>) -> String {
    let Some(t) = t else { return String::new() };
    let (Some(now), Some(since)) = (t["now"].as_str().and_then(ms), t["since"].as_str().and_then(ms)) else {
        return String::new();
    };
    let Some(fleets) = t["fleets"].as_object().filter(|f| !f.is_empty()) else { return String::new() };
    let mut order: Vec<&String> = fleets.keys().collect();
    order.sort_by_key(|h| (h.as_str() != "claude", h.as_str() != "codex", h.as_str().to_string()));
    let mut body = String::new();
    for h in order {
        let f = &fleets[h.as_str()];
        let pct = |v: f64| format!("{v:.2}%");
        let cap = f["capacity"].as_f64().unwrap_or(0.0);
        let left: Vec<(i64, f64)> = if cap > 0.0 {
            field(&f["series"], "left").into_iter().map(|(a, v)| (a, v / cap * 100.0)).collect()
        } else {
            vec![]
        };
        // Rates as a share of the whole pool's week, like what's left.
        let share = |name: &str| -> Vec<(i64, f64)> {
            if cap > 0.0 {
                field(&f["series"], name).into_iter().map(|(a, v)| (a, v / cap * 100.0)).collect()
            } else {
                vec![]
            }
        };
        let rate = share("rate");
        let avg = share("avg");
        let tokens = field(&f["series"], "tokens");
        let tokens_avg = field(&f["series"], "tokensAvg");
        let charts = [
            chart("Week left across the accounts", ("Left", &left), None, since, now, &|v| format!("{v:.0}%")),
            chart("Burn rate, % of the week an hour", ("Now", &rate), Some(("Day's average", &avg)), since, now, &pct),
            chart("Tokens an hour", ("Now", &tokens), Some(("Day's average", &tokens_avg)), since, now, &count),
        ]
        .concat();
        body.push_str(&format!(
            r#"<div class="trend-pool"><h3>{}</h3>{}<div class="trend-charts">{charts}</div></div>"#,
            title_of(h),
            pool_figures(h, f, now, crate::overflow_cap::closed(t, h).then_some(crate::overflow_cap::shown(t)))
        ));
    }
    format!(
        r#"<section aria-labelledby="use-trend"><h2 id="use-trend">Burn rate and forecast</h2>{body}<p class="sub">Rates are slopes of each account's own figures; dollars are what the same tokens would cost at API list prices. How it's worked out: <a href="https://fleetlayer.ai/docs/usage/">Usage</a>.</p></section>"#
    )
}

/// What an account's row adds: a sparkline of its week and when it runs out, and its tokens and API cost an hour.
pub fn account_extra(t: Option<&Value>, kind: &str, key: &str) -> String {
    let Some(t) = t else { return String::new() };
    let Some(now) = t["now"].as_str().and_then(ms) else { return String::new() };
    let since = t["since"].as_str().and_then(ms).unwrap_or(now - 7 * 24 * HOUR);
    let Some(a) = t["accounts"].as_array().into_iter().flatten().find(|a| a["kind"] == kind && a["key"] == key) else {
        return String::new();
    };
    let mut parts = vec![];
    let week = field(&a["series"], "sevenDay");
    if week.len() >= 2 {
        let x = |at: i64| (at - since).max(0) as f64 / (now - since).max(1) as f64 * 120.0;
        let y = |v: f64| 24.0 - v.clamp(0.0, 100.0) / 100.0 * 24.0;
        parts.push(format!(
            r#"<svg class="trend-spark" viewBox="0 0 120 24" preserveAspectRatio="none" role="img" aria-label="Its week over the last {} days"><path d="{}"/></svg>"#,
            (now - since) / (24 * HOUR),
            path(&week, &x, &y, 3 * 3_600_000)
        ));
    }
    if let Some(b) = a["binding"].as_str() {
        let w = match b.strip_prefix("model:") {
            Some(m) => &a["windows"]["models"][m],
            None => &a["windows"][b],
        };
        if let Some(out) = w["runsOutAt"].as_str().and_then(ms) {
            let what = match b {
                "sevenDay" => "Its week".to_string(),
                "fiveHour" => "Its 5 hours".to_string(),
                m => format!("Its {} week", esc(m.trim_start_matches("model:"))),
            };
            parts.push(format!(r#"<span class="is-warn-text">{what} runs out {}</span>"#, in_words(out, now)));
        }
    } else if let Some(r) = a["windows"]["sevenDay"]["avgPerHour"].as_f64() {
        parts.push(format!(r#"<span class="sub">{:.1}% of its week an hour</span>"#, r));
    }
    if let Some(c) = a["tokens"]["avgCostPerHour"].as_f64() {
        let n = a["tokens"]["avgPerHour"].as_f64().unwrap_or(0.0);
        parts.push(format!(r#"<span class="sub">{} tokens, {} an hour at API prices</span>"#, count(n), dollars(c)));
    }
    if parts.is_empty() {
        return String::new();
    }
    format!(r#"<div class="trend-account">{}</div>"#, parts.join(""))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample() -> Value {
        let now = "2026-12-01T12:00:00Z";
        let at = |h: i64| jiff::Timestamp::from_millisecond(ms(now).unwrap() - h * HOUR).unwrap().to_string();
        let series: Vec<Value> = (0..48)
            .rev()
            .map(|h| {
                json!({"at": at(h), "left": 300.0 - (48 - h) as f64, "rate": 1.0, "avg": 0.9,
                "tokens": 2.0e6, "tokensAvg": 1.8e6, "cost": 11.0})
            })
            .collect();
        json!({
            "now": now, "since": at(48),
            "accounts": [{"kind": "claude", "key": "u1", "binding": "sevenDay",
                "windows": {"sevenDay": {"pct": 90, "runsOutAt": at(-14), "beforeReset": true}},
                "series": [{"at": at(2), "sevenDay": 88}, {"at": at(1), "sevenDay": 89}, {"at": at(0), "sevenDay": 90}],
                "tokens": {"avgPerHour": 1.8e6, "avgCostPerHour": 9.5}}],
            "fleets": {"claude": {"accounts": 5, "capacity": 500.0, "left": 252.0, "ratePerHour": 1.0, "avgPerHour": 0.9,
                "avgTokensPerHour": 2.0e6, "avgCostPerHour": 11.0, "apiCostToNextReset": 420.0,
                "pacePerHour": 0.95, "basis": "the last 3 days' pace",
                "outlook": {"dryAt": at(-14), "backAt": at(-48), "gapHours": 34.0, "apiCost": 410.0},
                "series": series}}
        })
    }

    #[test]
    fn the_section_shows_the_pool_its_forecast_and_charts() {
        let html = section(Some(&sample()));
        assert!(html.contains(r#"aria-labelledby="use-trend""#));
        assert!(html.contains("50%"), "252 of 500 left");
        assert!(html.contains("At the last 3 days&#39; pace, every Claude account runs out in 14 h, and the first one is back in 2 days: 1 day 10 h without, about $410 at API prices"), "{html}");
        let mut lasts = sample();
        lasts["fleets"]["claude"]["outlook"] = Value::Null;
        assert!(section(Some(&lasts)).contains("Claude usage lasts until accounts reset"));
        assert_eq!(html.matches("<svg").count(), 3);
        assert!(html.contains(r#"class="t-avg""#));
        assert!(html.contains("<title>"), "hover titles");
    }

    #[test]
    fn the_overflow_account_has_its_line() {
        let mut t = sample();
        t["fleets"]["claude"]["overflow"] = json!({"account": "u9", "email": "spare@example.com", "inUse": false});
        assert!(!section(Some(&t)).contains("overflow account"), "nothing spent: the card says the rest");
        t["fleets"]["claude"]["overflow"]["spent"] = json!(410.0);
        t["fleets"]["claude"]["overflow"]["limit"] = json!(1000.0);
        assert!(
            section(Some(&t))
                .contains("Extra usage on the overflow account this month: $410 of its $1,000 monthly limit.")
        );
        t["fleets"]["claude"]["overflow"]["spent"] = Value::Null;
        t["fleets"]["claude"]["overflow"]["limit"] = Value::Null;
        t["fleets"]["claude"]["overflow"]["inUse"] = json!(true);
        assert!(section(Some(&t)).contains("sessions are using spare@example.com, the overflow account"));
        t["fleets"]["claude"]["overflow"] = json!({"account": "u9", "email": "spare@example.com", "inUse": true, "ready": true,
            "spent": 41.0, "limit": 500.0, "perHour": 6.2, "toNextReset": 120.0});
        assert!(
            section(Some(&t))
                .contains("$41.00 of $500 this month. $6.20 an hour now. About $120 until the next reset.")
        );
        t["fleets"]["claude"]["overflow"] = json!({"account": "u9", "email": "spare@example.com", "ready": false,
            "enabled": false, "disabledReason": "out_of_credits"});
        assert!(section(Some(&t)).contains("can't take over: it's out of credits"));
        // Closed by its daily cap: everyone sees why, and only an admin, who's shown the cap, the way to raise it.
        t["fleets"]["claude"]["overflow"] =
            json!({"account": "u9", "email": "spare@example.com", "ready": true, "inUse": true, "capped": true});
        let member = section(Some(&t));
        assert!(member.contains("Every subscription is spent, and spare@example.com has reached its daily cap."));
        assert!(!member.contains("Raise the cap"), "{member}");
        t["overflowCap"] = json!({"cap": 250.0, "accounts": []});
        assert!(section(Some(&t)).contains("Raise the cap"));
    }

    #[test]
    fn a_last_point_just_after_the_one_before_keeps_the_line_whole() {
        // The control plane's series: a point every 35 minutes, then one at `now`, here 20 seconds after the last.
        let (since, step) = (ms("2026-11-24T12:00:00Z").unwrap(), 35 * 60_000);
        let mut points: Vec<(i64, f64)> = (1..=288).map(|i| (since + i * step, 50.0)).collect();
        let now = points.last().unwrap().0 + 20_000;
        points.push((now, 50.0));
        let html = chart("Left", ("Left", &points), None, since, now, &|v| format!("{v:.0}"));
        let d = html.split(r#"class="t-main" d=""#).nth(1).unwrap().split('"').next().unwrap();
        assert_eq!(d.matches('M').count(), 1, "one unbroken line: {d}");
        // A real gap (no readings for hours) still breaks it.
        points.retain(|p| p.0 < since + 100 * step || p.0 > since + 110 * step);
        let html = chart("Left", ("Left", &points), None, since, now, &|v| format!("{v:.0}"));
        let d = html.split(r#"class="t-main" d=""#).nth(1).unwrap().split('"').next().unwrap();
        assert_eq!(d.matches('M').count(), 2, "{d}");
    }

    #[test]
    fn nothing_shows_without_a_history() {
        assert_eq!(section(None), "");
        assert_eq!(
            section(Some(&json!({"now": "2026-12-01T12:00:00Z", "since": "2026-11-24T12:00:00Z", "fleets": {}}))),
            ""
        );
    }

    #[test]
    fn an_account_row_gets_its_sparkline_and_when_it_runs_out() {
        let t = sample();
        let html = account_extra(Some(&t), "claude", "u1");
        assert!(html.contains("trend-spark"));
        assert!(html.contains("Its week runs out in 14 h"));
        assert!(html.contains("$9.50 an hour"));
        assert_eq!(account_extra(Some(&t), "claude", "other"), "");
    }

    #[test]
    fn times_read_as_words() {
        assert_eq!(in_words(90 * 60_000, 0), "in 2 h");
        assert_eq!(in_words(52 * HOUR, 0), "in 2 days 4 h");
        assert_eq!(span(34.0), "1 day 10 h");
        assert_eq!(dollars(9.5), "$9.50");
        assert_eq!(count(2_100_000.0), "2.1M");
    }
}
