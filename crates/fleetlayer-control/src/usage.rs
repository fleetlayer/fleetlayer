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
/// The pool's outlook goes by its pace over this long. Replaying the home fleet's history (sc-12498, 55 moments
/// before a real run-out, December 2026), three days' pace named the run-out with a median error of 9 hours; the
/// last day's, 18, and the last two hours', 19.
const PACE_WINDOW: i64 = 3 * DAY;
/// What the outlook calls its pace, from how far back the figures it counts go: the whole window once there's that
/// much history, and the hours or days there are until then (sc-12594).
fn basis(covered: i64) -> String {
    let hours = ((covered as f64 / HOUR as f64).round() as i64).max(1);
    let days = ((covered as f64 / DAY as f64).round() as i64).clamp(1, PACE_WINDOW / DAY);
    match (hours, days) {
        (1, _) => "the last hour's pace".into(),
        (h, _) if h < 24 => format!("the last {h} hours' pace"),
        (_, 1) => "the last day's pace".into(),
        (_, d) => format!("the last {d} days' pace"),
    }
}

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
    /// The stretches that start at a plan change, whose figures are of a different allowance.
    rescaled: Vec<usize>,
    /// How long the window is: the next reset comes this long after the last.
    period: i64,
}

impl Track {
    fn new(series: &[Point], name: &str, plans: &[i64]) -> Track {
        let period = if name == "fiveHour" { 5 * HOUR } else { WEEK };
        let mut points: Vec<(i64, f64, Option<i64>, usize)> = vec![];
        let mut rescaled = vec![];
        for p in series {
            let Some((pct, resets)) = p.windows.get(name) else { continue };
            let stretch = match points.last() {
                Some(&(at, lp, lr, s)) => {
                    let new = breaks((at, lp, lr), (p.at, *pct, *resets), plans);
                    if new && plans.iter().any(|x| *x > at && *x <= p.at) {
                        rescaled.push(s + 1);
                    }
                    s + usize::from(new)
                }
                None => 0,
            };
            points.push((p.at, *pct, *resets, stretch));
        }
        Track { points, rescaled, period }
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

    /// The points used an hour from `t - window` to `t`, across resets: what was used before a reset in the window
    /// still counts. Each period between resets counts from its first figure (from 0 when it starts at a reset in the
    /// window) up to the highest it reached, so figures from several sources that flip between each other add
    /// nothing, and a figure that drops without a reset is ignored. A reading with an older reset than the period's is
    /// a stale source, and is left out, as is one whose reset is further off than a window can be. Figures from before a plan change measure another allowance, so the pace
    /// starts at the newest one. With the time of the first figure it counts from; None without `span` of figures to
    /// tell.
    fn pace(&self, t: i64, window: i64, span: i64) -> Option<(f64, i64)> {
        // A reset more than one window after its own reading can't be real (a clock or parsing slip): it would make
        // every right reading after it look stale.
        let real = |p: &&(i64, f64, Option<i64>, usize)| !p.2.is_some_and(|n| n > p.0 + self.period + 30 * MIN);
        let mut pts: Vec<_> = self.points.iter().filter(|p| p.0 <= t && p.0 >= t - window).filter(real).collect();
        if let Some(i) = pts.iter().rposition(|p| self.rescaled.contains(&p.3)) {
            let s = pts[i].3;
            pts.retain(|p| p.3 >= s);
        }
        let (first, last) = (pts.first()?, pts.last()?);
        if last.0 - first.0 < span {
            return None;
        }
        // Within half an hour, two resets are the same one: sources round it differently.
        let (mut reset, mut base, mut high, mut used) = (first.2, first.1, first.1, 0.0);
        for p in &pts[1..] {
            match (reset, p.2) {
                (Some(r), Some(n)) if n < r - 30 * MIN => continue,
                (Some(r), Some(n)) if n > r + 30 * MIN => {
                    used += (high - base).max(0.0);
                    (reset, base, high) = (Some(n), 0.0, p.1);
                }
                (None, Some(n)) => {
                    reset = Some(n);
                    high = high.max(p.1);
                }
                _ => high = high.max(p.1),
            }
        }
        used += (high - base).max(0.0);
        Some((used / (t - first.0) as f64 * HOUR as f64, first.0))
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

/// List prices in dollars per million tokens (input, output, cache write, cache read), by model ID prefix, longest
/// first: what the same tokens would cost on the API. Claude Code writes model IDs like `claude-opus-5-5` or
/// `claude-opus-5-5[1m]`.
const PRICES: &[(&str, [f64; 4])] = &[
    ("claude-fable-5-2", [8.0, 40.0, 10.0, 0.2]),
    ("claude-mythos-5-2", [8.0, 40.0, 10.0, 0.2]),
    ("claude-fable-5", [10.0, 50.0, 12.5, 1.0]),
    ("claude-mythos-5", [10.0, 50.0, 12.5, 1.0]),
    ("claude-opus-5-5", [4.0, 20.0, 5.0, 0.2]),
    ("claude-opus-5", [5.0, 25.0, 6.25, 0.5]),
    ("claude-opus-4", [5.0, 25.0, 6.25, 0.5]),
    ("claude-sonnet-5-5", [2.0, 10.0, 2.5, 0.1]),
    ("claude-sonnet-5", [2.0, 10.0, 2.5, 0.2]),
    ("claude-sonnet-4", [3.0, 15.0, 3.75, 0.3]),
    ("claude-haiku-5-5", [0.1, 0.5, 0.125, 0.01]),
    ("claude-haiku-4", [1.0, 5.0, 1.25, 0.1]),
];

fn price(model: &str) -> Option<[f64; 4]> {
    PRICES.iter().filter(|(p, _)| model.starts_with(p)).max_by_key(|(p, _)| p.len()).map(|(_, x)| *x)
}

/// A token reading's totals: all tokens, and their API-equivalent cost (`costUsd` when the harness gives one, else
/// list prices; models with neither left out of the cost).
fn tokens_and_cost(models: &Value) -> (f64, f64) {
    let (mut tokens, mut cost) = (0.0, 0.0);
    for (model, c) in models.as_object().into_iter().flatten() {
        let n = |k: &str| c[k].as_f64().unwrap_or(0.0);
        let parts = [n("input"), n("output"), n("cacheWrite"), n("cacheRead")];
        tokens += parts.iter().sum::<f64>();
        cost += match (c["costUsd"].as_f64(), price(model)) {
            (Some(usd), _) => usd,
            (None, Some(p)) => p.iter().zip(parts).map(|(p, n)| p * n / 1e6).sum(),
            (None, None) => 0.0,
        };
    }
    (tokens, cost)
}

/// An account's token use over time, from every node's running totals (`*.tokens`): each rise as (when, tokens,
/// dollars).
struct Spend {
    steps: Vec<(i64, f64, f64)>,
    first: i64,
    unpriced: std::collections::BTreeSet<String>,
}

impl Spend {
    fn new(rows: &[&Past]) -> Spend {
        let mut by_node: BTreeMap<&str, Vec<&Past>> = BTreeMap::new();
        let mut unpriced = std::collections::BTreeSet::new();
        for r in rows {
            by_node.entry(r.node.as_str()).or_default().push(r);
            for (m, c) in r.data["models"].as_object().into_iter().flatten() {
                if price(m).is_none() && c["costUsd"].is_null() {
                    unpriced.insert(m.clone());
                }
            }
        }
        let mut steps = vec![];
        for rows in by_node.values_mut() {
            rows.sort_by_key(|r| r.at);
            for w in rows.windows(2) {
                let (a, b) = (w[0], w[1]);
                let (ta, ca) = tokens_and_cost(&a.data["models"]);
                let (tb, cb) = tokens_and_cost(&b.data["models"]);
                let same = a.data["since"] == b.data["since"];
                if same && tb >= ta {
                    steps.push((b.at, tb - ta, (cb - ca).max(0.0)));
                } else if !same && b.data["since"].as_i64().is_some_and(|s| s >= a.at) {
                    // Counting started again after the last reading: all of it is new.
                    steps.push((b.at, tb, cb));
                }
            }
        }
        steps.sort_by_key(|s| s.0);
        Spend { steps, first: rows.iter().map(|r| r.at).min().unwrap_or(i64::MAX), unpriced }
    }

    /// Tokens and dollars an hour over `window` up to `t`, once the readings cover a quarter of it.
    fn rate(&self, t: i64, window: i64) -> Option<(f64, f64)> {
        let start = (t - window).max(self.first);
        if t - start < window / 4 {
            return None;
        }
        let (tokens, cost) =
            self.steps.iter().filter(|s| s.0 > start && s.0 <= t).fold((0.0, 0.0), |acc, s| (acc.0 + s.1, acc.1 + s.2));
        let hours = (t - start) as f64 / HOUR as f64;
        Some((tokens / hours, cost / hours))
    }

    fn json(&self, now: i64) -> Value {
        let r = self.rate(now, NOW_WINDOW);
        let a = self.rate(now, AVG_WINDOW);
        json!({
            "perHour": r.map(|r| r.0.round()),
            "avgPerHour": a.map(|a| a.0.round()),
            "costPerHour": r.map(|r| round2(r.1)),
            "avgCostPerHour": a.map(|a| round2(a.1)),
            "unpriced": self.unpriced,
        })
    }
}

/// One account in the answer, and what the pool needs of it: its week's figure, reset and rates now.
struct Account {
    harness: String,
    json: Value,
    week: Option<Track>,
    spend: Option<Spend>,
    /// The harness's overflow account: not part of its pool's capacity.
    overflow: bool,
    /// When its newest usage reading was taken (0 for an account with token totals only).
    read_at: i64,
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
pub fn trend(usage: &[Past], tokens: &[Past], plans: &[Past], names: &[Value], now: i64, since: i64) -> Value {
    let mut spent: BTreeMap<(String, String), Vec<&Past>> = BTreeMap::new();
    for r in tokens {
        spent.entry((r.kind.trim_end_matches(".tokens").to_string(), r.key.clone())).or_default().push(r);
    }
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
        let spend = spent.get(&(harness.clone(), key.clone())).map(|rows| Spend::new(rows));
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
                if let Some(s) = &spend
                    && let Some((tokens, cost)) = s.rate(at, NOW_WINDOW)
                {
                    p["tokens"] = json!(tokens.round());
                    p["cost"] = json!(round2(cost));
                    p["tokensAvg"] = json!(s.rate(at, AVG_WINDOW).map(|a| a.0.round()));
                }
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
                "tokens": spend.as_ref().map(|s| s.json(now)),
            }),
            week: tracks.into_iter().find(|(n, _)| *n == "sevenDay").map(|(_, t)| t),
            spend,
            overflow: false,
            read_at: rows.last().map_or(0, |r| r.at),
        });
    }
    // Accounts with token totals and no limits to read (an API key: pi's providers, Codex without a plan).
    for ((harness, key), rows) in &spent {
        if accounts.iter().any(|a| &a.harness == harness && a.json["key"] == *key) {
            continue;
        }
        let spend = Spend::new(rows);
        let mut points = vec![];
        let mut t = since.max(spend.first).div_euclid(step) * step + step;
        while t < now + step {
            let at = t.min(now);
            if let Some((tokens, cost)) = spend.rate(at, NOW_WINDOW) {
                points.push(json!({"at": iso(at), "tokens": tokens.round(), "cost": round2(cost),
                    "tokensAvg": spend.rate(at, AVG_WINDOW).map(|a| a.0.round())}));
            }
            t += step;
        }
        accounts.push(Account {
            harness: harness.clone(),
            json: json!({"kind": harness, "key": key, "windows": {}, "binding": null, "plans": [], "series": points,
                "tokens": spend.json(now)}),
            week: None,
            spend: Some(spend),
            overflow: false,
            read_at: 0,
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
    // Each harness's overflow account (`<harness>.overflow`, the hub's decision): marked, and left out of its pool's
    // capacity, since it spends money rather than a subscription's week.
    let overflow_row = |h: &str| -> Option<&Value> {
        names
            .iter()
            .filter(|r| r["kind"].as_str() == Some(&format!("{h}.overflow")))
            .max_by_key(|r| r["at"].as_str().and_then(ms).unwrap_or(0))
            .filter(|r| r["data"]["account"].is_string())
    };
    let overflow_of = |h: &str| overflow_row(h).map(|r| &r["data"]);
    for a in accounts.iter_mut() {
        if overflow_of(&a.harness).is_some_and(|o| o["account"] == a.json["key"]) {
            a.json["overflow"] = json!(true);
            a.overflow = true;
        }
    }
    // Each harness's pool of accounts.
    let mut fleets = serde_json::Map::new();
    let harnesses: std::collections::BTreeSet<String> = accounts.iter().map(|a| a.harness.clone()).collect();
    for h in harnesses {
        let mine: Vec<&Account> =
            accounts.iter().filter(|a| a.harness == h && (a.week.is_some() || a.spend.is_some())).collect();
        if mine.is_empty() {
            continue;
        }
        let mut p = pool(&mine, now, since, step);
        if let Some((at, a)) = room_at(&mine, now) {
            p["roomAt"] = json!(iso(at));
            p["roomAccount"] = a.json.get("email").filter(|e| e.is_string()).unwrap_or(&a.json["key"]).clone();
        }
        if let Some(row) = overflow_row(&h) {
            let o = &row["data"];
            let key = o["account"].as_str().unwrap_or_default();
            // Its extra usage as Claude reports it, from the polls of the node that holds its sign-in (the one that
            // said which account it is): another node's readings of the same key never mix in, since a drop between
            // two nodes' figures would read as a new month (sc-12809).
            let hub = row["node"].as_str().unwrap_or_default();
            let mut rows: Vec<&Past> = usage
                .iter()
                .filter(|r| {
                    r.key == key && r.node == hub && r.kind == format!("{h}.usage") && r.data["extraUsage"].is_object()
                })
                .collect();
            rows.sort_by_key(|r| r.at);
            let extra = rows.last().map(|r| r.data["extraUsage"].clone());
            let read_at = rows.last().map(|r| iso(r.at));
            let mut o = json!({"account": key, "email": o["email"], "inUse": o["released"] == true,
                "extraUsage": extra, "readAt": read_at});
            if let Some(x) = extra_spend(&rows, now) {
                let to_reset = p["nextResetAt"]
                    .as_str()
                    .and_then(ms)
                    .zip(x["avgPerHour"].as_f64().or(p["avgCostPerHour"].as_f64()))
                    .map(|(r, rate)| round2(rate * (r - now).max(0) as f64 / HOUR as f64));
                for (k, v) in x.as_object().into_iter().flatten() {
                    o[k] = v.clone();
                }
                o["toNextReset"] = json!(to_reset);
            }
            p["overflow"] = o;
        }
        // Any node may send `<h>.overflow`, so two that did in the last day can't both be the hub: which one's figures
        // count is then unknown, and the daily cap closes the account until only one has (hosted audit, sc-12809). A
        // second sender's reading counts whatever it says, a null account included.
        let hubs: std::collections::BTreeSet<&str> = names
            .iter()
            .filter(|r| r["kind"].as_str() == Some(&format!("{h}.overflow")))
            .filter(|r| r["at"].as_str().and_then(ms).is_some_and(|at| at > now - DAY))
            .filter_map(|r| r["node"].as_str())
            .collect();
        if hubs.len() > 1 {
            if !p["overflow"].is_object() {
                p["overflow"] = json!({"inUse": false});
            }
            p["overflow"]["hubs"] = json!(hubs);
        }
        fleets.insert(h, p);
    }
    json!({"now": iso(now), "since": iso(since), "accounts": accounts.into_iter().map(|a| a.json).collect::<Vec<_>>(),
        "fleets": fleets})
}

/// An overflow account's spend from its extra usage readings (oldest first): Claude reports amounts in the currency's
/// smallest unit (`decimal_places`), so `monthly_limit` 50000 with 2 places is 500.00. Answers `{ready, enabled,
/// spent, spentDay, limit, utilization, currency, disabledReason, perHour, avgPerHour}`, `ready` when it can actually
/// spend (enabled, under its limit); rates from the rises in credits used (a drop is a new month). `spentDay` is what
/// it spent in the last 24 hours, for the daily cap ([`crate::overflow_cap`]): after a drop, the new month's credits
/// count in full.
fn extra_spend(rows: &[&Past], now: i64) -> Option<Value> {
    let last = &rows.last()?.data["extraUsage"];
    let scale = 10f64.powi(last["decimal_places"].as_i64().unwrap_or(2) as i32);
    let enabled = last["is_enabled"] == true;
    let spent = last["used_credits"].as_f64().map(|c| round2(c / scale));
    let limit = last["monthly_limit"].as_f64().map(|c| round2(c / scale));
    let points: Vec<(i64, f64)> =
        rows.iter().filter_map(|r| Some((r.at, r.data["extraUsage"]["used_credits"].as_f64()? / scale))).collect();
    let rate = |window: i64| -> Option<f64> {
        let first = points.first()?.0;
        let start = (now - window).max(first);
        if now - start < window / 4 {
            return None;
        }
        let rises: f64 =
            points.windows(2).filter(|w| w[1].0 > start && w[1].0 <= now).map(|w| (w[1].1 - w[0].1).max(0.0)).sum();
        Some(round2(rises / ((now - start) as f64 / HOUR as f64)))
    };
    let spent_day: f64 = points
        .windows(2)
        .filter(|w| w[1].0 > now - DAY && w[1].0 <= now)
        .map(|w| if w[1].1 >= w[0].1 { w[1].1 - w[0].1 } else { w[1].1 })
        .sum();
    Some(json!({
        "ready": enabled && last["spend_limit_reached"] != true,
        "enabled": enabled,
        "spent": spent,
        "spentDay": round2(spent_day),
        "limit": limit,
        "utilization": last["utilization"],
        "currency": last["currency"],
        "disabledReason": last["disabled_reason"],
        "perHour": rate(NOW_WINDOW),
        "avgPerHour": rate(AVG_WINDOW),
    }))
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

/// The rotator moves a session only to an account under these (ai-auth `LEAVE_FIVE_HOUR`, `LEAVE_SEVEN_DAY`).
const ROOM_MARKS: [(&str, f64); 2] = [("fiveHour", 90.0), ("sevenDay", 98.0)];
/// The hub reads every account every five minutes: one it hasn't read in this long isn't one it holds now.
const ROOM_FRESH: i64 = 20 * MIN;

/// When the soonest of `accounts` has room the rotator would move a session to, and which (sc-12808): now for one
/// that has room, else once every window over its mark has reset. Sessions stopped at their usage limit carry on then,
/// the node trying each again every few minutes. The overflow account counts like any other: until its own limit it's
/// an ordinary account. None when no account the hub holds now says when.
fn room_at<'a>(accounts: &[&'a Account], now: i64) -> Option<(i64, &'a Account)> {
    let when = |a: &Account| -> Option<i64> {
        if now - a.read_at > ROOM_FRESH {
            return None;
        }
        let mut at = now;
        for (name, mark) in ROOM_MARKS {
            let w = &a.json["windows"][name];
            let reset = w["resetsAt"].as_str().and_then(ms);
            if reset.is_some_and(|r| r <= now) || w["pct"].as_f64().is_none_or(|p| p < mark) {
                continue;
            }
            at = at.max(reset?);
        }
        Some(at)
    };
    accounts
        .iter()
        .filter(|a| a.json["windows"].as_object().is_some_and(|w| !w.is_empty()))
        .filter_map(|a| Some((when(a)?, *a)))
        .min_by_key(|(at, _)| *at)
}

/// A pool's figures now, its forecast and its series. `left` and `capacity` are in points of one account's week
/// (five accounts: 500), rates in points an hour.
fn pool(accounts: &[&Account], now: i64, since: i64, step: i64) -> Value {
    let weeks: Vec<&Track> = accounts.iter().filter(|a| !a.overflow).filter_map(|a| a.week.as_ref()).collect();
    let nows: Vec<(f64, Option<i64>)> = weeks.iter().filter_map(|t| t.now(now)).collect();
    let capacity = 100.0 * nows.len() as f64;
    let left: f64 = nows.iter().map(|(p, _)| (100.0 - p).max(0.0)).sum();
    // The pool's paces count each account's use across its resets (`Track::pace`).
    let paces = |t: i64, window: i64, span: i64| -> Option<(f64, i64)> {
        let rates: Vec<(f64, i64)> = weeks.iter().filter_map(|w| w.pace(t, window, span)).collect();
        (!rates.is_empty()).then(|| (rates.iter().map(|r| r.0).sum(), rates.iter().map(|r| r.1).min().unwrap_or(t)))
    };
    let sum = |t: i64, window: i64, span: i64| paces(t, window, span).map(|p| p.0);
    let rate = sum(now, NOW_WINDOW, NOW_SPAN);
    let avg = sum(now, AVG_WINDOW, AVG_SPAN);
    let (pace, pace_from) = paces(now, PACE_WINDOW, AVG_SPAN).unzip();
    let spending = |t: i64, window: i64| -> Option<(f64, f64)> {
        let rates: Vec<(f64, f64)> = accounts.iter().filter_map(|a| a.spend.as_ref()?.rate(t, window)).collect();
        (!rates.is_empty()).then(|| rates.iter().fold((0.0, 0.0), |acc, r| (acc.0 + r.0, acc.1 + r.1)))
    };
    let (cost_now, cost_avg) = (spending(now, NOW_WINDOW), spending(now, AVG_WINDOW));
    let cost_pace = spending(now, PACE_WINDOW);
    // With the gap, what the same work would cost on the API while every account is empty.
    let forecast = |r: Option<f64>, cost: Option<(f64, f64)>| {
        dry(&nows, r.unwrap_or(0.0), now).map(|(d, b)| {
            let hours = (b - d) as f64 / HOUR as f64;
            json!({"dryAt": iso(d), "backAt": iso(b), "gapHours": round2(hours),
                "apiCost": cost.map(|c| round2(c.1 * hours))})
        })
    };
    let next_reset = nows.iter().filter_map(|n| n.1).filter(|r| *r > now).min();
    let mut points = vec![];
    let first = weeks
        .iter()
        .filter_map(|w| w.points.first().map(|p| p.0))
        .chain(accounts.iter().filter_map(|a| a.spend.as_ref().map(|s| s.first)))
        .min()
        .unwrap_or(now);
    let mut t = since.max(first).div_euclid(step) * step + step;
    while t < now + step {
        let at = t.min(now);
        let figures: Vec<f64> = weeks
            .iter()
            .filter(|w| w.at(at).is_some_and(|p| at - p.0 <= 6 * HOUR))
            .filter_map(|w| w.now(at).map(|n| (100.0 - n.0).max(0.0)))
            .collect();
        let spend = spending(at, NOW_WINDOW);
        if !figures.is_empty() || spend.is_some() {
            points.push(json!({"at": iso(at), "left": figures.iter().sum::<f64>(), "accounts": figures.len(),
                "rate": sum(at, NOW_WINDOW, NOW_SPAN).map(round2), "avg": sum(at, AVG_WINDOW, AVG_SPAN).map(round2),
                "tokens": spend.map(|s| s.0.round()), "cost": spend.map(|s| round2(s.1)),
                "tokensAvg": spending(at, AVG_WINDOW).map(|s| s.0.round())}));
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
        "pacePerHour": pace.map(round2),
        "basis": basis(now - pace_from.unwrap_or(now - PACE_WINDOW)),
        "outlook": forecast(pace, cost_pace),
        "tokensPerHour": cost_now.map(|c| c.0.round()),
        "avgTokensPerHour": cost_avg.map(|c| c.0.round()),
        "costPerHour": cost_now.map(|c| round2(c.1)),
        "avgCostPerHour": cost_avg.map(|c| round2(c.1)),
        "apiCostToNextReset": cost_avg.zip(next_reset).map(|(c, r)| round2(c.1 * (r - now) as f64 / HOUR as f64)),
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

/// The trend as the control plane itself sees it (every node's readings), over the last day: enough for rates now and
/// the day's average.
pub async fn current(app: &App, tenant: &str, now: i64) -> anyhow::Result<Value> {
    let since = now - AVG_WINDOW - HOUR;
    let usage = crate::readings::history(&app.db, tenant, ".usage", since).await?;
    let plans = crate::readings::history(&app.db, tenant, ".signin_age", 0).await?;
    let tokens = crate::readings::history(&app.db, tenant, ".tokens", since).await?;
    let names = crate::readings::latest(&app.db, tenant, &account_kinds(app, tenant).await?).await?;
    Ok(trend(&usage, &tokens, &plans, &names, now, since))
}

/// The kinds that name accounts and say which is the overflow account (`*.signin_age`, `*.overflow`).
pub async fn account_kinds(app: &App, tenant: &str) -> anyhow::Result<Vec<String>> {
    Ok(crate::readings::kinds(&app.db, tenant)
        .await?
        .into_iter()
        .filter(|k| k.ends_with(".signin_age") || k.ends_with(".overflow"))
        .collect())
}

pub async fn check_now(app: &App, tenant: &str, now: i64) -> anyhow::Result<()> {
    let t = current(app, tenant, now).await?;
    for (harness, pool) in t["fleets"].as_object().into_iter().flatten() {
        overflow_events(app, tenant, harness, pool, now).await?;
        // The sessions that could keep working on the overflow account's extra usage, where someone chooses them.
        crate::overflow_choice::events(app, tenant, harness, pool, now).await?;
        // Boxed: this runs deep inside a reading's delivery, where Cedar's checks need the stack.
        Box::pin(crate::overflow_cap::check(app, tenant, harness, &pool["overflow"], now)).await;
        let gap = pool["outlook"]["gapHours"].as_f64().unwrap_or(0.0);
        let dry = !pool["outlook"].is_null() && gap * HOUR as f64 >= WARN_GAP as f64;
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
                let f = &pool["outlook"];
                let summary = format!(
                    "At {}, every {harness} account runs out {} ({}); the first one is back {}, {} hours later.",
                    pool["basis"].as_str().unwrap_or("this pace"),
                    when(f["dryAt"].as_str(), now),
                    f["dryAt"].as_str().unwrap_or_default(),
                    f["backAt"].as_str().unwrap_or_default(),
                    gap.round()
                );
                publish(app, tenant, "usage.forecast", harness, now, summary, pool).await;
            }
            (false, Some(started)) => {
                sqlx::query("DELETE FROM usage_alerts WHERE tenant = ?").bind(&key).execute(&app.db).await?;
                let basis = pool["basis"].as_str().unwrap_or("this pace");
                let summary = format!("{harness} usage now lasts until its accounts reset, at {basis}.");
                publish(app, tenant, "usage.ok", harness, started, summary, pool).await;
            }
            _ => {}
        }
    }
    Ok(())
}

/// `usage.overflow` when a pool's overflow account comes into use (every subscription account spent), and
/// `usage.overflow_ended` when it's held back again: once each per episode, kept in `usage_alerts`.
async fn overflow_events(app: &App, tenant: &str, harness: &str, pool: &Value, now: i64) -> anyhow::Result<()> {
    // Its monthly limit nearly reached: once a month, at 80%.
    let used = pool["overflow"]["utilization"].as_f64().unwrap_or(0.0);
    let month = jiff::Timestamp::from_millisecond(now).map(|t| t.strftime("%Y-%m").to_string()).unwrap_or_default();
    let limit_key = format!("{tenant}/{harness}/overflow-limit/{month}");
    if used >= 80.0
        && sqlx::query("INSERT OR IGNORE INTO usage_alerts (tenant, since) VALUES (?, ?)")
            .bind(&limit_key)
            .bind(now)
            .execute(&app.db)
            .await?
            .rows_affected()
            == 1
    {
        let o = &pool["overflow"];
        let money = |v: &Value| {
            v.as_f64().map(|x| format!("{x:.2} {}", o["currency"].as_str().unwrap_or(""))).unwrap_or_default()
        };
        let summary = format!(
            "{} has used {used:.0}% of its extra usage this month ({} of {}): raise its limit on claude.ai, or more \
             optional work will have to pause.",
            o["email"].as_str().unwrap_or("The overflow account"),
            money(&o["spent"]),
            money(&o["limit"])
        );
        publish(app, tenant, "usage.overflow_limit", harness, now, summary, pool).await;
    }
    let in_use = pool["overflow"]["inUse"] == true;
    let key = format!("{tenant}/{harness}/overflow");
    let since: Option<i64> = sqlx::query_scalar("SELECT since FROM usage_alerts WHERE tenant = ?")
        .bind(&key)
        .fetch_optional(&app.db)
        .await?;
    let who = pool["overflow"]["email"].as_str().unwrap_or("the overflow account").to_string();
    match (in_use, since) {
        (true, None) => {
            sqlx::query("INSERT OR IGNORE INTO usage_alerts (tenant, since) VALUES (?, ?)")
                .bind(&key)
                .bind(now)
                .execute(&app.db)
                .await?;
            let rate = pool["avgCostPerHour"]
                .as_f64()
                .map(|c| format!(", about ${c:.2} an hour at the last day's rate"))
                .unwrap_or_default();
            let summary = format!(
                "Every {harness} subscription account is spent: sessions now use {who}, the overflow account, which \
                 spends extra usage{rate}."
            );
            publish(app, tenant, "usage.overflow", harness, now, summary, pool).await;
        }
        (false, Some(started)) => {
            sqlx::query("DELETE FROM usage_alerts WHERE tenant = ?").bind(&key).execute(&app.db).await?;
            let summary = format!("{who} is held back again: a {harness} subscription account has room.");
            publish(app, tenant, "usage.overflow_ended", harness, started, summary, pool).await;
        }
        _ => {}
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

pub(crate) async fn publish(
    app: &App,
    tenant: &str,
    kind: &str,
    harness: &str,
    episode: i64,
    summary: String,
    pool: &Value,
) {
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
