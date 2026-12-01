//! Burn rates and forecasts from the usage history (`reading_history`): how fast each account's allowances are being
//! used, when they run out at that rate against their resets, and when a harness's whole pool of accounts runs dry.
//! `GET /v1/usage/trend` serves it; the dashboard and the phone only draw it. `usage.forecast` and `usage.ok` events
//! warn when the pool will run dry before it's topped up again.
//!
//! Figures are whole percentages of each window, read by several nodes (the hub's polls every five minutes, each
//! session's own reports). One series per account: the hub's poll when one is fresh, else the newest reading.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicI64, Ordering};

use fleetlayer_protocol::ext::Event;
use serde_json::{Value, json};

use crate::App;
use crate::readings::Past;

const MIN: i64 = 60 * 1000;
const HOUR: i64 = 60 * MIN;
const DAY: i64 = 24 * HOUR;
const WEEK: i64 = 7 * DAY;
/// Readings are merged into buckets this long.
const BUCKET: i64 = 5 * MIN;
/// A poll this recent is preferred to a session's reading.
const POLL_FRESH: i64 = 15 * MIN;
/// The rate now is the slope over this long, and needs at least `NOW_SPAN` of it.
const NOW_WINDOW: i64 = 2 * HOUR;
const NOW_SPAN: i64 = 30 * MIN;
/// The running average is the slope over this long, and needs at least `AVG_SPAN` of it.
const AVG_WINDOW: i64 = DAY;
const AVG_SPAN: i64 = HOUR;
/// A figure this much lower than the one before starts a new stretch (a reset, a bigger plan): whole percentages from
/// different sources differ by one now and then.
const DROP: f64 = 1.5;
/// How far ahead the pool's forecast looks, and its step.
const HORIZON: i64 = 8 * DAY;
const STEP: i64 = 10 * MIN;
/// Points per chart series, at most.
const POINTS: i64 = 288;
/// A pool that runs dry for less than this isn't worth a warning.
const WARN_GAP: i64 = HOUR;

/// One account's allowance windows at one time: name (`fiveHour`, `sevenDay`, `model:<name>`) to its figure and reset.
type Windows = BTreeMap<String, (f64, Option<i64>)>;

#[derive(Debug, Clone)]
struct Point {
    at: i64,
    windows: Windows,
}

fn ms(s: &str) -> Option<i64> {
    s.parse::<jiff::Timestamp>().ok().map(|t| t.as_millisecond())
}

fn iso(at: i64) -> String {
    jiff::Timestamp::from_millisecond(at).map(|t| t.to_string()).unwrap_or_default()
}

fn windows_of(data: &Value) -> Windows {
    let mut w = Windows::new();
    let one = |v: &Value| v["pct"].as_f64().filter(|p| p.is_finite()).map(|p| (p, v["resetsAt"].as_str().and_then(ms)));
    for name in ["fiveHour", "sevenDay"] {
        if let Some(x) = one(&data[name]) {
            w.insert(name.into(), x);
        }
    }
    for (name, v) in data["models"].as_object().into_iter().flatten() {
        if let Some(x) = one(v) {
            w.insert(format!("model:{name}"), x);
        }
    }
    w
}

/// One series from every source's readings of an account (oldest first): in each five-minute bucket, the newest poll
/// from the last 15 minutes, else the newest reading.
fn merge(rows: &[&Past]) -> Vec<Point> {
    let mut out: Vec<Point> = vec![];
    let mut i = 0;
    while i < rows.len() {
        let bucket = rows[i].at.div_euclid(BUCKET);
        let mut j = i;
        while j < rows.len() && rows[j].at.div_euclid(BUCKET) == bucket {
            j += 1;
        }
        let end = (bucket + 1) * BUCKET;
        let poll = rows[..j]
            .iter()
            .rev()
            .take_while(|r| r.at >= end - POLL_FRESH)
            .find(|r| r.data["source"].as_str() == Some("poll"));
        let pick = poll.copied().unwrap_or(rows[j - 1]);
        let windows = windows_of(&pick.data);
        if !windows.is_empty() && out.last().is_none_or(|p| p.at < pick.at) {
            out.push(Point { at: pick.at, windows });
        }
        i = j;
    }
    out
}

/// Whether `b` starts a new stretch after `a`: a reset moved (by more than half an hour: sources round it
/// differently), the figure dropped, or the plan changed between them.
fn breaks(a: (i64, f64, Option<i64>), b: (i64, f64, Option<i64>), plans: &[i64]) -> bool {
    let moved = match (a.2, b.2) {
        (Some(x), Some(y)) => (x - y).abs() > 30 * MIN,
        _ => false,
    };
    moved || b.1 < a.1 - DROP || plans.iter().any(|p| *p > a.0 && *p <= b.0)
}

/// The slope, in points of the window an hour, of the stretch's figures from `t - window` to `t`: None without enough
/// of it to tell. Never below zero (a figure doesn't go back within a stretch).
fn slope(stretch: &[(i64, f64)], t: i64, window: i64, span: i64) -> Option<f64> {
    let pts: Vec<(f64, f64)> =
        stretch.iter().filter(|(at, _)| *at <= t && *at >= t - window).map(|(at, p)| ((*at - t) as f64, *p)).collect();
    let (first, last) = (pts.first()?, pts.last()?);
    if last.0 - first.0 < span as f64 {
        return None;
    }
    let n = pts.len() as f64;
    let (mx, my) = (pts.iter().map(|p| p.0).sum::<f64>() / n, pts.iter().map(|p| p.1).sum::<f64>() / n);
    let (mut num, mut den) = (0.0, 0.0);
    for (x, y) in &pts {
        num += (x - mx) * (y - my);
        den += (x - mx) * (x - mx);
    }
    if den == 0.0 {
        return None;
    }
    Some((num / den * HOUR as f64).max(0.0))
}

/// One window of an account, over time.
struct Track {
    /// Each point: when, the figure, its reset, and which stretch it's in.
    points: Vec<(i64, f64, Option<i64>, usize)>,
    /// How long the window is: the next reset comes this long after the last.
    period: i64,
}

impl Track {
    fn new(series: &[Point], name: &str, plans: &[i64]) -> Track {
        let period = if name == "fiveHour" { 5 * HOUR } else { WEEK };
        let mut points: Vec<(i64, f64, Option<i64>, usize)> = vec![];
        for p in series {
            let Some((pct, resets)) = p.windows.get(name) else { continue };
            let stretch = match points.last() {
                Some(&(at, lp, lr, s)) => s + usize::from(breaks((at, lp, lr), (p.at, *pct, *resets), plans)),
                None => 0,
            };
            points.push((p.at, *pct, *resets, stretch));
        }
        Track { points, period }
    }

    /// The point in effect at `t`: the last one at or before it.
    fn at(&self, t: i64) -> Option<(i64, f64, Option<i64>, usize)> {
        self.points.iter().rev().find(|p| p.0 <= t).copied()
    }

    /// The rate over `window` up to `t`, within the stretch in effect then.
    fn rate(&self, t: i64, window: i64, span: i64) -> Option<f64> {
        let (_, _, _, s) = self.at(t)?;
        let stretch: Vec<(i64, f64)> = self.points.iter().filter(|p| p.3 == s).map(|p| (p.0, p.1)).collect();
        slope(&stretch, t, window, span)
    }

    /// The figure at `t`, and its next reset: 0 once the reset in the last reading has passed, with the one after.
    fn now(&self, t: i64) -> Option<(f64, Option<i64>)> {
        let (_, pct, resets, _) = self.at(t)?;
        match resets {
            Some(r) if r <= t => {
                let n = (t - r) / self.period + 1;
                Some((0.0, Some(r + n * self.period)))
            }
            _ => Some((pct, resets)),
        }
    }
}

/// One window's figures now, as the answer gives them.
fn window_now(track: &Track, now: i64) -> Option<Value> {
    let (pct, resets) = track.now(now)?;
    let reset_passed = track.at(now).and_then(|p| p.2).is_some_and(|r| r <= now);
    let (rate, avg) = if reset_passed {
        (None, None)
    } else {
        (track.rate(now, NOW_WINDOW, NOW_SPAN), track.rate(now, AVG_WINDOW, AVG_SPAN))
    };
    let runs_out = rate.or(avg).filter(|r| *r > 0.01).map(|r| now + ((100.0 - pct).max(0.0) / r * HOUR as f64) as i64);
    Some(json!({
        "pct": pct,
        "resetsAt": resets.map(iso),
        "ratePerHour": rate.map(round2),
        "avgPerHour": avg.map(round2),
        "runsOutAt": runs_out.map(iso),
        "beforeReset": runs_out.map(|o| resets.is_none_or(|r| o < r)),
        "_runsOut": runs_out,
    }))
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// One account in the answer, and what the pool needs of it: its week's figure, reset and rates now.
struct Account {
    harness: String,
    json: Value,
    week: Option<Track>,
}

/// The pool's forecast: stepping forward from `now`, its accounts' weeks drain at `rate` points an hour, soonest reset
/// first (what isn't used by then is lost), and each reset gives its account 100 again. Answers when every account is
/// empty and when the first comes back, or None when it lasts the horizon.
fn dry(accounts: &[(f64, Option<i64>)], rate: f64, now: i64) -> Option<(i64, i64)> {
    if rate <= 0.01 || accounts.is_empty() {
        return None;
    }
    let mut left: Vec<(f64, Option<i64>)> = accounts.iter().map(|(pct, r)| ((100.0 - pct).max(0.0), *r)).collect();
    let mut t = now;
    while t < now + HORIZON {
        let next = t + STEP;
        for a in left.iter_mut() {
            if let Some(r) = a.1
                && r <= next
            {
                a.0 = 100.0;
                a.1 = Some(r + WEEK);
            }
        }
        let mut need = rate * STEP as f64 / HOUR as f64;
        left.sort_by_key(|a| a.1.unwrap_or(i64::MAX));
        for a in left.iter_mut() {
            let take = need.min(a.0);
            a.0 -= take;
            need -= take;
        }
        if need > 1e-9 {
            let back = left.iter().filter_map(|a| a.1).min()?;
            return Some((next, back));
        }
        t = next;
    }
    None
}

/// The answer of `GET /v1/usage/trend`, from the usage history (`*.usage`), the plans' history (`*.signin_age`) and
/// the newest `*.signin_age` readings (names and numbers), all already limited to what the viewer may read.
pub fn trend(usage: &[Past], plans: &[Past], names: &[Value], now: i64, since: i64) -> Value {
    // Each account's readings, oldest first, and its plan changes.
    let mut by_account: BTreeMap<(String, String), Vec<&Past>> = BTreeMap::new();
    for r in usage {
        let harness = r.kind.trim_end_matches(".usage").to_string();
        by_account.entry((harness, r.key.clone())).or_default().push(r);
    }
    let mut changes: BTreeMap<(String, String), Vec<(i64, String)>> = BTreeMap::new();
    // Plans from the account readings, and from usage readings that carry one (other harnesses' `tier`).
    let mut with_plan: Vec<&Past> = plans.iter().chain(usage.iter()).filter(|r| r.data["tier"].is_string()).collect();
    with_plan.sort_by_key(|r| r.at);
    for r in with_plan {
        let harness = r.kind.trim_end_matches(".signin_age").trim_end_matches(".usage").to_string();
        let Some(tier) = r.data["tier"].as_str() else { continue };
        let c = changes.entry((harness, r.key.clone())).or_default();
        if c.last().is_none_or(|(_, t)| t != tier) {
            c.push((r.at, tier.to_string()));
        }
    }
    let step = ((now - since) / POINTS).max(BUCKET);
    let mut accounts: Vec<Account> = vec![];
    for ((harness, key), mut rows) in by_account {
        rows.sort_by_key(|r| r.at);
        let series = merge(&rows);
        let tiers = changes.get(&(harness.clone(), key.clone())).cloned().unwrap_or_default();
        // The first plan seen is where the history starts, not a change.
        let plan_at: Vec<i64> = tiers.iter().skip(1).map(|(at, _)| *at).collect();
        let window_names: Vec<&str> = series
            .iter()
            .flat_map(|p| p.windows.keys().map(String::as_str))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let tracks: BTreeMap<&str, Track> =
            window_names.iter().map(|n| (*n, Track::new(&series, n, &plan_at))).collect();
        let mut windows = serde_json::Map::new();
        let mut models = serde_json::Map::new();
        for (name, track) in &tracks {
            let Some(w) = window_now(track, now) else { continue };
            match name.strip_prefix("model:") {
                Some(m) => {
                    models.insert(m.into(), w);
                }
                None => {
                    windows.insert((*name).into(), w);
                }
            }
        }
        // The window that runs out first, before its reset.
        let binding = windows
            .iter()
            .map(|(n, w)| (n.clone(), w))
            .chain(models.iter().map(|(n, w)| (format!("model:{n}"), w)))
            .filter(|(_, w)| w["beforeReset"] == true)
            .min_by_key(|(_, w)| w["_runsOut"].as_i64().unwrap_or(i64::MAX))
            .map(|(n, _)| n);
        if !models.is_empty() {
            windows.insert("models".into(), Value::Object(models));
        }
        strip_private(&mut windows);
        let mut points = vec![];
        let mut t = since.max(series.first().map_or(now, |p| p.at)).div_euclid(step) * step + step;
        while t < now + step {
            let at = t.min(now);
            let mut p = json!({"at": iso(at)});
            let mut any = false;
            for name in ["sevenDay", "fiveHour"] {
                if let Some(tr) = tracks.get(name)
                    && let Some((last_at, ..)) = tr.at(at)
                    && at - last_at <= HOUR
                {
                    p[name] = json!(tr.now(at).map(|n| n.0));
                    any = true;
                }
            }
            if let Some(tr) = tracks.get("sevenDay")
                && any
            {
                p["rate"] = json!(tr.rate(at, NOW_WINDOW, NOW_SPAN).map(round2));
                p["avg"] = json!(tr.rate(at, AVG_WINDOW, AVG_SPAN).map(round2));
            }
            if any {
                points.push(p);
            }
            t += step;
        }
        accounts.push(Account {
            harness: harness.clone(),
            json: json!({
                "kind": harness,
                "key": key,
                "windows": windows,
                "binding": binding,
                "plans": tiers.iter().map(|(at, tier)| json!({"at": iso(*at), "tier": tier})).collect::<Vec<_>>(),
                "series": points,
            }),
            week: tracks.into_iter().find(|(n, _)| *n == "sevenDay").map(|(_, t)| t),
        });
    }
    // Names and numbers, from the newest account readings, else the newest usage reading that names its account.
    for a in accounts.iter_mut() {
        let key = a.json["key"].as_str().unwrap_or_default().to_string();
        if let Some(d) = usage
            .iter()
            .filter(|r| r.key == key && r.kind == format!("{}.usage", a.harness) && r.data["email"].is_string())
            .max_by_key(|r| r.at)
        {
            for f in ["email", "tier"] {
                if !d.data[f].is_null() {
                    a.json[f] = d.data[f].clone();
                }
            }
        }
        if let Some(d) = names
            .iter()
            .filter(|r| r["kind"].as_str() == Some(&format!("{}.signin_age", a.harness)) && r["key"] == key)
            .max_by_key(|r| r["at"].as_str().and_then(ms).unwrap_or(0))
            .map(|r| &r["data"])
        {
            for f in ["email", "number", "tier"] {
                if !d[f].is_null() {
                    a.json[f] = d[f].clone();
                }
            }
        }
    }
    accounts
        .sort_by_key(|a| (a.harness.clone(), a.json["number"].as_i64().unwrap_or(i64::MAX), a.json["key"].to_string()));
    // Each harness's pool of accounts.
    let mut fleets = serde_json::Map::new();
    let harnesses: std::collections::BTreeSet<String> = accounts.iter().map(|a| a.harness.clone()).collect();
    for h in harnesses {
        let mine: Vec<&Account> = accounts.iter().filter(|a| a.harness == h && a.week.is_some()).collect();
        if mine.is_empty() {
            continue;
        }
        fleets.insert(h, pool(&mine, now, since, step));
    }
    json!({"now": iso(now), "since": iso(since), "accounts": accounts.into_iter().map(|a| a.json).collect::<Vec<_>>(),
        "fleets": fleets})
}

fn strip_private(w: &mut serde_json::Map<String, Value>) {
    for v in w.values_mut() {
        if let Some(o) = v.as_object_mut() {
            o.remove("_runsOut");
            if o.get("pct").is_none() {
                strip_private(o);
            }
        }
    }
}

/// A pool's figures now, its forecast and its series. `left` and `capacity` are in points of one account's week
/// (five accounts: 500), rates in points an hour.
fn pool(accounts: &[&Account], now: i64, since: i64, step: i64) -> Value {
    let weeks: Vec<&Track> = accounts.iter().filter_map(|a| a.week.as_ref()).collect();
    let nows: Vec<(f64, Option<i64>)> = weeks.iter().filter_map(|t| t.now(now)).collect();
    let capacity = 100.0 * nows.len() as f64;
    let left: f64 = nows.iter().map(|(p, _)| (100.0 - p).max(0.0)).sum();
    let sum = |t: i64, window: i64, span: i64| -> Option<f64> {
        let rates: Vec<f64> = weeks.iter().filter_map(|w| w.rate(t, window, span)).collect();
        (!rates.is_empty()).then(|| rates.iter().sum())
    };
    let rate = sum(now, NOW_WINDOW, NOW_SPAN);
    let avg = sum(now, AVG_WINDOW, AVG_SPAN);
    let forecast = |r: Option<f64>| {
        dry(&nows, r.unwrap_or(0.0), now).map(|(d, b)| {
            json!({"dryAt": iso(d), "backAt": iso(b),
            "gapHours": round2((b - d) as f64 / HOUR as f64)})
        })
    };
    let next_reset = nows.iter().filter_map(|n| n.1).filter(|r| *r > now).min();
    let mut points = vec![];
    let first = weeks.iter().filter_map(|w| w.points.first().map(|p| p.0)).min().unwrap_or(now);
    let mut t = since.max(first).div_euclid(step) * step + step;
    while t < now + step {
        let at = t.min(now);
        let figures: Vec<f64> = weeks
            .iter()
            .filter(|w| w.at(at).is_some_and(|p| at - p.0 <= 6 * HOUR))
            .filter_map(|w| w.now(at).map(|n| (100.0 - n.0).max(0.0)))
            .collect();
        if !figures.is_empty() {
            points.push(json!({"at": iso(at), "left": figures.iter().sum::<f64>(), "accounts": figures.len(),
                "rate": sum(at, NOW_WINDOW, NOW_SPAN).map(round2), "avg": sum(at, AVG_WINDOW, AVG_SPAN).map(round2)}));
        }
        t += step;
    }
    json!({
        "accounts": nows.len(),
        "capacity": capacity,
        "left": round2(left),
        "ratePerHour": rate.map(round2),
        "avgPerHour": avg.map(round2),
        "nextResetAt": next_reset.map(iso),
        "atRate": forecast(rate),
        "atAvg": forecast(avg),
        "series": points,
    })
}

/// When the usage warning was last checked, so readings arriving together check it once.
static LAST_CHECK: AtomicI64 = AtomicI64::new(0);

/// After usage readings arrive: at most every five minutes, whether a pool runs dry before it's topped up at the last
/// day's average rate. `usage.forecast` goes out on the `usage` channel when that starts (and the gap is an hour or
/// more), `usage.ok` when it stops: once each per episode, kept across restarts in `usage_alerts`.
pub async fn check(app: &App, tenant: &str) {
    let now = crate::db::now_ms();
    let last = LAST_CHECK.load(Ordering::Relaxed);
    if now - last < BUCKET || LAST_CHECK.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_err() {
        return;
    }
    if let Err(e) = check_now(app, tenant, now).await {
        tracing::warn!("checking the usage forecast: {e}");
    }
}

pub async fn check_now(app: &App, tenant: &str, now: i64) -> anyhow::Result<()> {
    let since = now - AVG_WINDOW - HOUR;
    let usage = crate::readings::history(&app.db, tenant, ".usage", since).await?;
    let plans = crate::readings::history(&app.db, tenant, ".signin_age", 0).await?;
    let t = trend(&usage, &plans, &[], now, since);
    for (harness, pool) in t["fleets"].as_object().into_iter().flatten() {
        let gap = pool["atAvg"]["gapHours"].as_f64().unwrap_or(0.0);
        let dry = !pool["atAvg"].is_null() && gap * HOUR as f64 >= WARN_GAP as f64;
        let key = format!("{tenant}/{harness}");
        let since: Option<i64> = sqlx::query_scalar("SELECT since FROM usage_alerts WHERE tenant = ?")
            .bind(&key)
            .fetch_optional(&app.db)
            .await?;
        match (dry, since) {
            (true, None) => {
                sqlx::query("INSERT OR IGNORE INTO usage_alerts (tenant, since) VALUES (?, ?)")
                    .bind(&key)
                    .bind(now)
                    .execute(&app.db)
                    .await?;
                let f = &pool["atAvg"];
                let summary = format!(
                    "At the last day's rate, every {harness} account runs out {} ({}); the first one is back {}, {} \
                     hours later.",
                    when(f["dryAt"].as_str(), now),
                    f["dryAt"].as_str().unwrap_or_default(),
                    f["backAt"].as_str().unwrap_or_default(),
                    gap.round()
                );
                publish(app, tenant, "usage.forecast", harness, now, summary, pool).await;
            }
            (false, Some(started)) => {
                sqlx::query("DELETE FROM usage_alerts WHERE tenant = ?").bind(&key).execute(&app.db).await?;
                let summary = format!("{harness} usage now lasts until its accounts reset, at the last day's rate.");
                publish(app, tenant, "usage.ok", harness, started, summary, pool).await;
            }
            _ => {}
        }
    }
    Ok(())
}

/// "in 2 days 3 hours", from now.
fn when(at: Option<&str>, now: i64) -> String {
    let Some(at) = at.and_then(ms) else { return "soon".into() };
    let h = ((at - now) as f64 / HOUR as f64).round() as i64;
    match (h / 24, h % 24) {
        (0, h) => format!("in {h} hours"),
        (1, 0) => "in 1 day".into(),
        (d, 0) => format!("in {d} days"),
        (d, h) => format!("in {d} day{} {h} hours", if d == 1 { "" } else { "s" }),
    }
}

async fn publish(app: &App, tenant: &str, kind: &str, harness: &str, episode: i64, summary: String, pool: &Value) {
    let mut body = pool.clone();
    if let Some(o) = body.as_object_mut() {
        o.remove("series");
    }
    body["harness"] = json!(harness);
    let e = Event {
        channel: CHANNEL.into(),
        kind: kind.into(),
        subject: Some(harness.into()),
        at: jiff::Timestamp::now(),
        dedupe_key: Some(format!("{kind}:{harness}:{episode}")),
        summary,
        body,
    };
    let _ = crate::route::publish(app, tenant, e, "fleetlayer usage forecast").await;
}

/// The channel of `usage.forecast` and `usage.ok`. Only the control plane publishes on it.
pub const CHANNEL: &str = "usage";

#[cfg(test)]
mod tests;
