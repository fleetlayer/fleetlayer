//! The Capacity page: how much room the fleet has. Each machine's CPU, memory, swap, disk and pressure with what runs
//! inside it (`capacity.host` readings from the capacity plugin), and the lease queues now. It shows only what's measured: a part that isn't set up is one line saying how to set it up.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde_json::Value;

use crate::model::{Node, Reading, Snapshot};
use crate::views::{Ctx, ago, dot, empty, errors, esc, page_head, sec_head, tile};

/// A machine's figures older than this are stale: its node stopped publishing them. A plugin that publishes less
/// often (`publishEvery`) gets twice its interval and half a minute.
const STALE_MS: i64 = 3 * 60_000;

pub(crate) fn is_stale(r: &Reading, now: i64) -> bool {
    let every = r.data["publishEvery"].as_i64().unwrap_or(0) * 1000;
    let limit = STALE_MS.max(2 * every + 30_000);
    iso_ms(&r.at).is_none_or(|t| now - t >= limit)
}
const GB: f64 = 1024.0 * 1024.0 * 1024.0;

/// A machine silent this long goes under "Offline", folded, below the rest: one that's been off for a day is rarely
/// the one to look at.
const OFFLINE_MS: i64 = 24 * 3_600_000;

/// Whether a machine's newest figures are over a day old.
pub(crate) fn long_offline(r: &Reading, now: i64) -> bool {
    iso_ms(&r.at).is_none_or(|t| now - t >= OFFLINE_MS)
}

pub(crate) fn iso_ms(s: &str) -> Option<i64> {
    s.parse::<jiff::Timestamp>().ok().map(|t| t.as_millisecond())
}

/// The newest reading of `kind` from each node, by node.
pub(crate) fn newest_per_node<'a>(s: &'a Snapshot, kind: &str) -> BTreeMap<&'a str, &'a Reading> {
    let mut m: BTreeMap<&str, &Reading> = BTreeMap::new();
    for r in s.readings.iter().filter(|r| r.kind == kind) {
        let at = iso_ms(&r.at).unwrap_or(0);
        if m.get(r.node.as_str()).is_none_or(|o| iso_ms(&o.at).unwrap_or(0) < at) {
            m.insert(&r.node, r);
        }
    }
    m
}

/// The newest reading of `kind` per key (several nodes can report the same account or machine).
pub(crate) fn newest<'a>(s: &'a Snapshot, kind: &str) -> Vec<&'a Reading> {
    let mut m: BTreeMap<&str, &Reading> = BTreeMap::new();
    for r in s.readings.iter().filter(|r| r.kind == kind) {
        let at = iso_ms(&r.at).unwrap_or(0);
        match m.get(r.key.as_str()) {
            Some(old) if iso_ms(&old.at).unwrap_or(0) >= at => {}
            _ => {
                m.insert(&r.key, r);
            }
        }
    }
    m.into_values().collect()
}

pub fn bytes(b: f64) -> String {
    if b >= 100.0 * GB {
        format!("{:.0} GB", b / GB)
    } else if b >= GB {
        format!("{:.1} GB", b / GB)
    } else {
        format!("{:.0} MB", b / (1024.0 * 1024.0))
    }
}

pub(crate) fn num(v: &Value) -> Option<f64> {
    v.as_f64()
}

/// A labelled bar: `warn` and `bad` from the share.
pub(crate) fn meter(label: &str, pct: f64, value: &str, warn: f64, bad: f64, title: &str) -> String {
    let tone = if pct >= bad {
        " is-bad"
    } else if pct >= warn {
        " is-warn"
    } else {
        ""
    };
    format!(
        r#"<div class="meter{tone}" title="{}"><span>{}</span><span class="bar"><i style="--pct:{:.0}%"></i></span><span class="pct">{}</span></div>"#,
        esc(title),
        esc(label),
        pct.clamp(0.0, 100.0),
        esc(value)
    )
}

fn state_dot(state: &str) -> String {
    match state {
        "ok" => dot("ok", "Room to spare"),
        "busy" => dot("busy", "Busy"),
        "strained" => dot("warn", "Strained"),
        "critical" => dot("bad", "Critical"),
        _ => dot("", "No recent figures"),
    }
}

fn state_word(state: &str) -> &'static str {
    match state {
        "ok" => "Room to spare",
        "busy" => "Busy",
        "strained" => "Strained",
        "critical" => "Critical",
        _ => "No recent figures",
    }
}

pub fn page(s: &Snapshot, c: &Ctx) -> String {
    let mut o = errors(s);
    let hosts = newest(s, "capacity.host");
    let fresh = |r: &Reading| !is_stale(r, c.now);

    // The summary: the machines that need a look.
    let offline = hosts.iter().filter(|r| long_offline(r, c.now)).count();
    let away =
        if offline > 0 { format!(" {} offline for over a day.", plural(offline, "machine")) } else { String::new() };
    let summary = if hosts.is_empty() {
        "Each machine's room and the lease queues.".to_string()
    } else {
        let measured = hosts.len() - offline;
        let tight: Vec<String> = hosts
            .iter()
            .filter(|r| fresh(r) && matches!(r.data["state"].as_str(), Some("strained" | "critical")))
            .map(|r| r.key.clone())
            .collect();
        if tight.is_empty() {
            format!("{} measured, none short of room.{away}", plural(measured, "machine"))
        } else {
            format!("{} measured; short of room: {}.{away}", plural(measured, "machine"), tight.join(", "))
        }
    };
    o.push_str(&page_head("Capacity", &esc(&summary)));
    o.push_str(&machines_section(s, &hosts, c));
    o.push_str(&queues_section(s, c));
    o
}

pub(crate) fn plural(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// A usage window's share, or 0 once it has reset.
pub(crate) fn window_pct(w: &Value, now: i64) -> Option<f64> {
    let pct = num(&w["pct"]).or_else(|| num(w))?;
    match w["resetsAt"].as_str().and_then(iso_ms) {
        Some(t) if t <= now => Some(0.0),
        _ => Some(pct),
    }
}

/// "resets in 3 h", or "reset" once it has.
pub(crate) fn resets_at(t: i64, now: i64) -> String {
    if t <= now {
        return "reset".into();
    }
    let mins = (t - now) / 60_000;
    if mins < 60 {
        format!("resets in {mins} min")
    } else if mins < 48 * 60 {
        format!("resets in {} h", mins / 60)
    } else {
        format!("resets in {} days", mins / (24 * 60))
    }
}

fn machines_section(s: &Snapshot, hosts: &[&Reading], c: &Ctx) -> String {
    let mut o = String::from(r#"<section aria-labelledby="cap-machines">"#);
    o.push_str(&sec_head("cap-machines", "Measured", Some(hosts.len()), None));
    let unmeasured: Vec<String> =
        s.machines().into_iter().map(|(m, _)| m).filter(|m| !hosts.iter().any(|h| &h.key == m)).collect();
    if hosts.is_empty() {
        let _ = write!(
            o,
            r#"<div class="list">{}</div>"#,
            empty(
                "No machine is measured yet",
                "Add the capacity plugin to one node on each machine: <code>fleetlayer-capacity</code> with the <code>reading.publish</code> grant."
            )
        );
        return o + "</section>";
    }
    let (gone, here): (Vec<&&Reading>, Vec<&&Reading>) = hosts.iter().partition(|r| long_offline(r, c.now));
    let mut here = here;
    here.sort_by_key(|r| (state_rank(r, c.now), r.key.clone()));
    if !here.is_empty() {
        o.push_str(r#"<div class="list">"#);
        for r in here {
            o.push_str(&machine(r, c.now));
        }
        o.push_str("</div>");
    }
    // Silent for over a day: folded below, the most recently heard first.
    if !gone.is_empty() {
        let mut gone = gone;
        gone.sort_by_key(|r| (std::cmp::Reverse(iso_ms(&r.at).unwrap_or(0)), r.key.clone()));
        let _ = write!(
            o,
            r#"<details class="cap-offline"><summary>Offline for over a day: {}</summary><div class="list">"#,
            gone.len()
        );
        for r in gone {
            o.push_str(&machine(r, c.now));
        }
        o.push_str("</div></details>");
    }
    if !unmeasured.is_empty() {
        let _ = write!(
            o,
            r#"<p class="hint">Not measured: {}. Add the capacity plugin to one node on each.</p>"#,
            esc(&unmeasured.join(", "))
        );
    }
    o + "</section>"
}

/// The machines that need a look first.
fn state_rank(r: &Reading, now: i64) -> u8 {
    if is_stale(r, now) {
        return 1;
    }
    match r.data["state"].as_str() {
        Some("critical") => 0,
        Some("strained") => 0,
        Some("busy") => 2,
        _ => 3,
    }
}

fn machine(r: &Reading, now: i64) -> String {
    let d = &r.data;
    let at = iso_ms(&r.at).unwrap_or(0);
    let stale = is_stale(r, now);
    let state = if stale { "stale" } else { d["state"].as_str().unwrap_or("") };
    let mem_total = num(&d["memTotal"]).unwrap_or(0.0);
    let mut meta = vec![];
    match d["os"].as_str() {
        Some("linux") => meta.push("Linux".to_string()),
        Some("macos") => meta.push("macOS".to_string()),
        _ => {}
    }
    if let Some(n) = num(&d["cpus"]) {
        let quota = num(&d["cpuQuota"]).map(|q| format!(" (limit {q})")).unwrap_or_default();
        meta.push(format!("{n:.0} CPUs{quota}"));
    }
    if mem_total > 0.0 {
        meta.push(format!("{} memory", bytes(mem_total)));
    }
    if d["power"]["onBattery"].as_bool() == Some(true) {
        let pct = num(&d["power"]["batteryPct"]).map(|p| format!(" {p:.0}%")).unwrap_or_default();
        meta.push(format!("on battery{pct}"));
    }
    let word = if stale { format!("No figures since {}", ago(at, now)) } else { state_word(state).to_string() };
    let mut o = format!(
        r#"<div class="mgroup cap-group{}"><div class="mhead">{}<h3>{}</h3><span class="mmeta">{}</span><span class="mstate">{}</span></div><div class="cap-body">"#,
        if stale { " is-off" } else { "" },
        state_dot(state),
        esc(&r.key),
        esc(&meta.join(" · ")),
        esc(&word)
    );

    // The four bars.
    o.push_str(r#"<div class="meters cap-meters">"#);
    match num(&d["cpuPct"]) {
        Some(cpu) => {
            let load = num(&d["load1"]).map(|l| format!("load {l:.2}")).unwrap_or_default();
            o.push_str(&meter("CPU", cpu, &format!("{cpu:.0}%"), 80.0, 95.0, &load));
        }
        None => o.push_str(&meter("CPU", 0.0, "?", 101.0, 101.0, "not measured yet")),
    }
    if mem_total > 0.0 {
        let avail = num(&d["memAvailable"]).unwrap_or(0.0);
        let used = mem_total - avail;
        let pct = used * 100.0 / mem_total;
        let title = format!("{} used of {}, {} available", bytes(used), bytes(mem_total), bytes(avail));
        o.push_str(&meter("Memory", pct, &format!("{pct:.0}%"), 88.0, 95.0, &title));
    }
    let swap_total = num(&d["swapTotal"]).unwrap_or(0.0);
    if swap_total > 0.0 {
        let used = num(&d["swapUsed"]).unwrap_or(0.0);
        let pct = used * 100.0 / swap_total;
        let title = format!("{} of {} swap used", bytes(used), bytes(swap_total));
        o.push_str(&meter("Swap", pct, &format!("{pct:.0}%"), 50.0, 80.0, &title));
    }
    if let Some(disk) = d["disks"].as_array().and_then(|a| a.first()) {
        let total = num(&disk["total"]).unwrap_or(0.0);
        let avail = num(&disk["avail"]).unwrap_or(0.0);
        if total > 0.0 {
            let pct = (total - avail) * 100.0 / total;
            let mount = disk["mount"].as_str().unwrap_or("disk");
            let title = format!("{mount}: {} free of {}", bytes(avail), bytes(total));
            o.push_str(&meter(&format!("Disk {mount}"), pct, &format!("{pct:.0}%"), 92.0, 97.0, &title));
        }
    }
    o.push_str("</div>");

    // Pressure, in words, and why it's in the state it's in.
    let mut lines = vec![];
    let p = &d["pressure"];
    let mut waits = vec![];
    for (k, label) in [("cpu", "CPU"), ("memory", "memory"), ("io", "disk")] {
        if let Some(v) = num(&p[k]["some10"]) {
            waits.push(format!("{label} {v:.0}%"));
        }
    }
    if !waits.is_empty() {
        lines.push(format!("Waiting in the last 10 s: {}", waits.join(", ")));
    }
    if let Some(mp) = d["macPressure"].as_str() {
        lines.push(format!("Memory pressure: {mp}"));
    }
    // What the last week says is coming.
    let f = &d["forecast"];
    let mut ahead = vec![];
    for x in f["disks"].as_array().into_iter().flatten().take(3) {
        if let (Some(m), Some(days)) = (x["mount"].as_str(), num(&x["daysToFull"])) {
            ahead.push(if days < 1.0 {
                format!("{m} fills within a day")
            } else if days < 1.5 {
                format!("{m} fills in about a day")
            } else {
                format!("{m} fills in about {days:.0} days")
            });
        }
    }
    if let Some(peak) = num(&f["weekPeakMemPct"]) {
        ahead.push(format!("memory peaked at {peak:.0}% this week"));
    }
    if !ahead.is_empty() {
        lines.push(format!("At the last week's rate: {}", ahead.join(", ")));
    }
    if let Some(disks) = d["disks"].as_array().filter(|a| a.len() > 1) {
        let rest: Vec<String> = disks
            .iter()
            .skip(1)
            .take(4)
            .filter_map(|x| {
                let total = num(&x["total"])?;
                let avail = num(&x["avail"])?;
                (total > 0.0)
                    .then(|| format!("{} {:.0}%", x["mount"].as_str().unwrap_or("?"), (total - avail) * 100.0 / total))
            })
            .collect();
        lines.push(format!("Other disks: {}", rest.join(", ")));
    }
    if !lines.is_empty() {
        let _ = write!(o, r#"<p class="sub">{}</p>"#, esc(&lines.join(" · ")));
    }
    if !stale && let Some(reasons) = d["reasons"].as_array().filter(|a| !a.is_empty()) {
        let cls = if state == "critical" { "is-bad" } else { "cap-why" };
        let words: Vec<&str> = reasons.iter().filter_map(Value::as_str).collect();
        let _ = write!(o, r#"<p class="sub {cls}">{}</p>"#, esc(&sentence(&words.join("; "))));
    }

    // What runs inside it.
    if let Some(bs) = d["boundaries"].as_array().filter(|a| !a.is_empty()) {
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for b in bs {
            *counts.entry(b["kind"].as_str().unwrap_or("other")).or_default() += 1;
        }
        let words: Vec<String> = counts.iter().map(|(k, n)| kind_count(k, *n)).collect();
        let tight = bs.iter().filter(|b| matches!(b["state"].as_str(), Some("strained" | "critical"))).count();
        let _ = write!(
            o,
            r#"<details class="cap-inside"{}><summary>Inside: {}{}</summary><div class="table-wrap"><table><thead><tr><th>Name</th><th>Kind</th><th>CPU</th><th>Memory</th><th>Limit</th><th>State</th></tr></thead><tbody>"#,
            if tight > 0 { " open" } else { "" },
            esc(&words.join(", ")),
            if tight > 0 { format!(", {tight} short of room") } else { String::new() }
        );
        let mut sorted: Vec<&Value> = bs.iter().collect();
        sorted.sort_by(|a, b| num(&b["memBytes"]).unwrap_or(0.0).total_cmp(&num(&a["memBytes"]).unwrap_or(0.0)));
        for b in sorted {
            let st = b["state"].as_str().unwrap_or("");
            let why: Vec<&str> =
                b["reasons"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
            let _ = write!(
                o,
                r#"<tr><td>{}</td><td>{}</td><td class="nowrap">{}</td><td class="nowrap">{}</td><td class="nowrap">{}</td><td>{} <span class="sub">{}</span></td></tr>"#,
                esc(b["name"].as_str().unwrap_or("")),
                esc(kind_word(b["kind"].as_str().unwrap_or(""))),
                num(&b["cpuPct"]).map(|c| format!("{c:.1}%")).unwrap_or_default(),
                num(&b["memBytes"]).map(bytes).unwrap_or_default(),
                num(&b["memMaxBytes"]).map(bytes).unwrap_or_else(|| "none".into()),
                state_dot(if st.is_empty() { "ok" } else { st }),
                esc(&why.join("; "))
            );
        }
        o.push_str("</tbody></table></div></details>");
    }
    o.push_str("</div></div>");
    o
}

fn sentence(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str() + ".",
        None => String::new(),
    }
}

fn kind_word(k: &str) -> &'static str {
    match k {
        "vm" => "VM",
        "lxc" => "LXC container",
        "container" => "Docker container",
        "pods" => "Kubernetes",
        "user" => "Unix user",
        "slice" => "System",
        _ => "Other",
    }
}

fn kind_count(k: &str, n: usize) -> String {
    let (one, many) = match k {
        "vm" => ("VM", "VMs"),
        "lxc" => ("LXC container", "LXC containers"),
        "container" => ("Docker container", "Docker containers"),
        "pods" => ("Kubernetes pod group", "Kubernetes pod groups"),
        "user" => ("Unix user", "Unix users"),
        "slice" => ("system slice", "system slices"),
        _ => ("other", "others"),
    };
    format!("{n} {}", if n == 1 { one } else { many })
}

fn queues_section(s: &Snapshot, c: &Ctx) -> String {
    let kinds = newest(s, "lease.kind");
    // Kinds with slots are queues; approval-only kinds (a mail filter) aren't.
    let queues: Vec<&&Reading> = kinds.iter().filter(|r| r.data["slots"].as_u64().is_some()).collect();
    if kinds.is_empty() {
        return String::new();
    }
    // Every lease, approval-only kinds too, is on the Leases page, which opens from here (it's no tab of its own).
    let mut o = String::from(r#"<section aria-labelledby="cap-queues">"#);
    let count = (!queues.is_empty()).then_some(queues.len());
    o.push_str(&sec_head("cap-queues", "Waiting for room", count, Some(("/leases", "All leases"))));
    if queues.is_empty() {
        o.push_str("</section>");
        return o;
    }
    o.push_str(r#"<div class="list">"#);
    for r in queues {
        let d = &r.data;
        let slots = d["slots"].as_u64().unwrap_or(0);
        let held = d["held"].as_u64().unwrap_or(0);
        let waiting = d["waiting"].as_u64().unwrap_or(0);
        let mut sub = format!("{held} of {} held", plural(slots as usize, "slot"));
        if waiting > 0 {
            let since = d["oldestWaitingSince"].as_str().and_then(iso_ms).map(|t| wait_words(c.now - t));
            let _ = write!(
                sub,
                ", {waiting} waiting{}",
                since.map(|w| format!(", the longest for {w}")).unwrap_or_default()
            );
        }
        let holders: Vec<String> = d["holders"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|h| h["holder"].as_str().map(str::to_string))
            .collect();
        // A kind that admits by headroom: whether its machine has room now.
        let mut tone = if waiting > 0 { "warn" } else { "" };
        if let Some(machine) = d["machine"].as_str() {
            match d["room"].as_str() {
                Some(why) => {
                    let _ = write!(sub, "; starts nobody: {why}");
                    // Worth a mark only when someone waits for it.
                    if waiting > 0 {
                        tone = "warn";
                    }
                }
                None => {
                    let _ = write!(sub, "; room on {machine}");
                }
            }
        }
        // Marked down by its owner (a paused rented box): it starts nobody until it's up.
        if let Some(down) = d["down"].as_object() {
            let reason = down.get("reason").and_then(Value::as_str).unwrap_or("");
            let _ = write!(sub, "; down, starts nobody: {reason}");
        }
        // Its place in pools: tier 0 is taken first, higher tiers only as overflow.
        for p in d["pools"].as_array().into_iter().flatten() {
            let tier = p["tier"].as_u64().unwrap_or(0);
            let pool = p["pool"].as_str().unwrap_or("?");
            let _ = if tier == 0 {
                write!(sub, "; first choice in pool {pool}")
            } else {
                write!(sub, "; overflow (tier {tier}) in pool {pool}")
            };
        }
        let history = waits_line(d);
        let _ = write!(
            o,
            r#"<div class="row row-tight">{}<div class="row-body"><p class="row-title">{}</p><p class="row-sub">{}</p>{}</div><div class="row-end"><span class="row-meta">{}</span></div></div>"#,
            tile("clock", tone),
            esc(&r.key),
            esc(&sub),
            history.map(|h| format!(r#"<p class="row-sub">{}</p>"#, esc(&h))).unwrap_or_default(),
            esc(&holders.join(", "))
        );
    }
    o.push_str("</div></section>");
    o
}

/// The last day of a queue: how many waited and how long, the agent-hours lost, and what more room would cost.
fn waits_line(d: &Value) -> Option<String> {
    let day = &d["waits"]["day"];
    let count = day["count"].as_u64().unwrap_or(0);
    let lost = num(&day["agentHoursLost"]).unwrap_or(0.0);
    if count == 0 && lost < 0.05 {
        return None;
    }
    let mut parts = vec![];
    if count > 0 {
        parts.push(format!(
            "{count} wait{} in the last day, typically {}, the longest {}",
            if count == 1 { "" } else { "s" },
            wait_words(day["p50Secs"].as_i64().unwrap_or(0) * 1000),
            wait_words(day["longestSecs"].as_i64().unwrap_or(0) * 1000)
        ));
    }
    if lost >= 0.05 {
        parts.push(format!("{lost:.1} agent-hours lost waiting"));
    }
    if let Some(x) = d["extraCapacity"].as_object() {
        let per = x.get("perHour").and_then(Value::as_f64).unwrap_or(0.0);
        let cur = x.get("currency").and_then(Value::as_str).unwrap_or("");
        let what = x.get("what").and_then(Value::as_str).unwrap_or("more room");
        parts.push(format!("{what} would cost about {per:.2} {cur} an hour"));
    }
    Some(sentence(&parts.join("; ")))
}

fn wait_words(ms: i64) -> String {
    let m = ms.max(0) / 60_000;
    if m < 1 {
        "under a minute".into()
    } else if m < 120 {
        format!("{m} min")
    } else {
        format!("{} h", m / 60)
    }
}

/// The machine's swap in use, from its fresh `capacity.host` reading (keyed by the machine's name, or published by one
/// of its nodes).
pub(crate) fn machine_swap(s: &Snapshot, machine: &str, nodes: &[&Node], now: i64) -> Option<String> {
    let r = newest(s, "capacity.host")
        .into_iter()
        .filter(|r| !is_stale(r, now))
        .find(|r| r.key == machine || nodes.iter().any(|n| n.name == r.node))?;
    let used = r.data["swapUsed"].as_u64()?;
    Some(if used == 0 { "no swap used".into() } else { format!("{} in swap", bytes(used as f64)) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::now_ms;

    fn ctx(now: i64) -> Ctx<'static> {
        Ctx { can_act: false, csrf: "tok", now, stepup: &|_: &str| None, here: "/capacity" }
    }

    #[test]
    fn the_demo_reads_as_a_capacity_page() {
        let s = crate::demo::Demo::new().snapshot();
        let o = page(&s, &ctx(now_ms()));
        assert!(o.contains("<h1>Capacity</h1>"), "{o}");
        assert!(o.contains("short of room: ") && o.contains("build-server"), "{o}");
        assert!(o.contains("Inside: ") && o.contains("LXC container"));
        assert!(o.contains("Waiting for room"));
        assert!(o.contains("23 waits in the last day, typically 4 min") && o.contains("2.3 agent-hours lost"), "{o}");
        assert!(o.contains("a second build server would cost about 0.45 EUR an hour"));
        // A pool: the own machine first, the rented box only as overflow, paused (down) while it's idle.
        assert!(o.contains("first choice in pool build"), "{o}");
        assert!(o.contains("down, starts nobody: paused: idle for 30 minutes; overflow (tier 1) in pool build"), "{o}");
        assert!(o.contains("At the last week&#39;s rate: / fills in about 6 days"), "{o}");
        assert!(o.contains("Not measured: "));
        // A day silent: folded below, the most recent first; a few hours: in place, as offline.
        assert!(o.contains("2 machines offline for over a day."), "{o}");
        let fold =
            o.find(r#"<details class="cap-offline"><summary>Offline for over a day: 2</summary>"#).expect("folded");
        let (above, below) = o.split_at(fold);
        assert!(above.contains("<h3>desk-mac</h3>") && above.contains("No figures since 3\u{a0}h\u{a0}ago"), "{above}");
        assert!(below.find("<h3>rented-2</h3>").unwrap() < below.find("<h3>pi</h3>").unwrap(), "{below}");
        assert!(!below.contains("<h3>desk-mac</h3>"));
        // Only machines and queues: accounts and spend are on the Usage page.
        assert!(!o.contains("AI subscriptions") && !o.contains("Spend this month") && !o.contains("7 days"), "{o}");
        assert!(!o.contains('\u{2014}'), "no em dashes");
        assert!(!o.contains("<script"));
    }

    #[test]
    fn an_old_reading_is_stale() {
        let mut s = Snapshot::default();
        let now = now_ms();
        let old = jiff::Timestamp::from_millisecond(now - 10 * 60_000).unwrap().to_string();
        s.readings.push(Reading {
            kind: "capacity.host".into(),
            key: "mini".into(),
            node: "mini".into(),
            at: old,
            data: serde_json::json!({"state": "critical", "reasons": ["memory 99% used"], "memTotal": 1000, "memAvailable": 10}),
        });
        let o = page(&s, &ctx(now));
        assert!(o.contains("No figures since 10\u{a0}min\u{a0}ago"), "{o}");
        assert!(!o.contains("Memory 99% used"));
    }

    #[test]
    fn the_newest_reading_per_key_wins() {
        let mut s = Snapshot::default();
        for (node, at, pct) in [("a", "2026-11-29T01:00:00Z", 10.0), ("b", "2026-11-29T02:00:00+00:00", 20.0)] {
            s.readings.push(Reading {
                kind: "claude.usage".into(),
                key: "acct".into(),
                node: node.into(),
                at: at.into(),
                data: serde_json::json!({"sevenDay": {"pct": pct}}),
            });
        }
        let n = newest(&s, "claude.usage");
        assert_eq!(n.len(), 1);
        assert_eq!(n[0].node, "b");
    }

    #[test]
    fn words() {
        assert_eq!(bytes(8.0 * GB), "8.0 GB");
        assert_eq!(bytes(512.0 * 1024.0 * 1024.0), "512 MB");
        assert_eq!(wait_words(3 * 60_000), "3 min");
    }
}
