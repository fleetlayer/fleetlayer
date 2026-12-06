//! `fleetlayer session restart`: restart one session (close it and resume it by its ID in the same tab), or roll a
//! restart through many, one at a time or `--parallel` n at once (sc-10353, sc-10469). The node does each restart
//! (`crates/fleetlayer-node/src/restart.rs`).

use std::time::Duration;

use clap::Args;
use fleetlayer_plugin::Peer;
use serde_json::{Value, json};

#[derive(Args, Debug, Clone)]
pub struct RestartArgs {
    /// The session: a tab or session ID on this node. With none and no --all, --harness, --project or --tab, the
    /// session you're in.
    pub session: Option<String>,
    /// Restart every running session on this node, one at a time, waiting for each to come back before the next.
    #[arg(long)]
    pub all: bool,
    /// Roll through the sessions on these nodes of the fleet instead of this one: a name, a pattern (`*` matches any run
    /// of characters, so `agents-*` is every role node named so) or several, comma-separated.
    #[arg(long, conflicts_with = "fleet")]
    pub on: Option<String>,
    /// Roll through the sessions on every node of the fleet you may restart (each checked there as `close`).
    #[arg(long)]
    pub fleet: bool,
    /// Roll through this node's sessions of this harness (claude, codex).
    #[arg(long)]
    pub harness: Option<String>,
    /// Roll through this node's sessions in this project.
    #[arg(long)]
    pub project: Option<String>,
    /// Roll through this node's sessions whose tab matches (`*` matches any run of characters).
    #[arg(long)]
    pub tab: Option<String>,
    /// Roll through the sessions that say they need a restart to pick up a change (a newer Claude Code, Fleetlayer's
    /// MCP tools changed): `fleetlayer sessions` shows why.
    #[arg(long)]
    pub needed: bool,
    /// Only sessions whose agent started before this time (RFC 3339): to carry on a rolling restart that stopped, give
    /// the time it printed.
    #[arg(long)]
    pub started_before: Option<String>,
    /// List what would be restarted and what would be skipped, and restart nothing.
    #[arg(long)]
    pub dry_run: bool,
    /// Why, in one line: the restarted sessions that were working or had background work are told it.
    #[arg(long)]
    pub reason: Option<String>,
    /// Restart a working session at once, cutting its turn, instead of waiting for it to end.
    #[arg(long)]
    pub now: bool,
    /// One session: wait until it's back (or failed) and say how it went.
    #[arg(long)]
    pub wait: bool,
    /// Rolling: how many to restart at once (1 by default). The session running the command still goes last, alone.
    #[arg(long, default_value_t = 1)]
    pub parallel: usize,
    /// Rolling: how long to wait for a working session's turn to end before skipping it (10m by default).
    #[arg(long, default_value = "10m")]
    pub idle_wait: String,
    #[arg(long, env = "FLEETLAYER_WHY")]
    pub why: Option<String>,
}

impl RestartArgs {
    fn rolling(&self) -> bool {
        self.all
            || self.fleet
            || self.on.is_some()
            || self.harness.is_some()
            || self.project.is_some()
            || self.tab.is_some()
            || self.needed
    }
}

/// The longest one restart can take: its wait for a safe moment, the close, the resume and a margin.
fn within(idle: u64) -> Duration {
    Duration::from_secs(idle + 5 * 60)
}

pub async fn run(peer: &Peer, a: RestartArgs, caller: Value, json_out: bool) -> anyhow::Result<()> {
    if !a.rolling() {
        anyhow::ensure!(
            a.started_before.is_none() && !a.dry_run,
            "--started-before and --dry-run are for a rolling restart"
        );
        let idle = 30 * 60;
        let req = json!({"to": a.session, "reason": a.reason, "now": a.now, "wait": a.wait, "why": a.why,
            "caller": caller});
        let v: Value = peer.request_within("node/session_restart", &req, within(idle)).await?;
        if json_out {
            println!("{v}");
        } else if a.wait {
            println!("{}", said(&v));
            anyhow::ensure!(v["result"] != "failed", "the restart failed");
        } else if v["result"].is_string() && v["result"] != "restarting" {
            // On another node, over within its answer.
            println!("{}", said(&v));
        } else {
            let who = v["restarting"].as_str().or(v["session"].as_str()).unwrap_or("?");
            println!("Restarting {who} {}.", v["when"].as_str().unwrap_or("once it's idle"));
        }
        return Ok(());
    }
    anyhow::ensure!(
        a.session.is_none(),
        "name one session, or choose sessions with --all, --harness, --project, --tab or --needed"
    );
    let idle = fleetlayer_protocol::mcp::duration_secs(&a.idle_wait, "--idle-wait").map_err(|e| anyhow::anyhow!(e))?;
    let list: Value = peer.request_within("node/sessions", &json!({}), Duration::from_secs(30)).await?;
    let here = list["node"].as_str().unwrap_or("?").to_string();
    let me = caller["sessionId"].as_str().map(str::to_string);
    let began = jiff::Timestamp::now();
    let before = a.started_before.as_deref().map(str::parse::<jiff::Timestamp>).transpose()?;
    // (node, session), this node's from its own list and the rest from the fleet's.
    let mut pool: Vec<(String, Value)> = vec![];
    if a.on.as_deref().is_none_or(|o| on(o, &here)) {
        pool.extend(list["sessions"].as_array().into_iter().flatten().map(|s| (here.clone(), s.clone())));
    }
    if a.fleet || a.on.as_deref().is_some_and(|o| o.split(',').any(|p| p.trim() != here)) {
        let f: Value = peer.request_within("node/fleet", &json!({"summaries": false}), Duration::from_secs(30)).await?;
        for s in f["sessions"].as_array().into_iter().flatten() {
            let n = s["node"].as_str().unwrap_or_default();
            if n != here && a.on.as_deref().is_none_or(|o| on(o, n)) {
                pool.push((n.to_string(), s.clone()));
            }
        }
    }
    let (mut chosen, mut mine) = (vec![], None);
    for (n, s) in pool {
        if !chosen_by(&s, &a, before) {
            continue;
        }
        // The session running this goes last: its restart ends this command.
        if n == here && me.as_deref().is_some_and(|m| s["sessionId"].as_str() == Some(m)) {
            mine = Some((n, s));
        } else {
            chosen.push((n, s));
        }
    }
    let mine_id = mine.as_ref().map(|(_, s)| s["sessionId"].clone());
    chosen.extend(mine);
    let name = |(n, s): &(String, Value)| {
        format!("{}@{n}", s["meta"]["tab"].as_str().or(s["sessionId"].as_str()).unwrap_or("?"))
    };
    if a.dry_run {
        let rows: Vec<Value> = chosen
            .iter()
            .map(
                |c| json!({"session": name(c), "sessionId": c.1["sessionId"], "now": blocker(&c.1).unwrap_or("ready")}),
            )
            .collect();
        if json_out {
            println!("{}", json!({"wouldRestart": rows}));
        } else {
            for r in &rows {
                println!("{}\t{}", r["session"].as_str().unwrap_or("?"), r["now"].as_str().unwrap_or("?"));
            }
            println!("{} sessions; nothing restarted (--dry-run).", rows.len());
        }
        return Ok(());
    }
    let (mut outcomes, mut skipped) = (vec![], vec![]);
    // The session running this goes alone, after the rest: its restart ends this command.
    let last = mine_id.is_some().then(|| chosen.pop()).flatten();
    let (total, parallel) = (chosen.len() + usize::from(last.is_some()), a.parallel.max(1));
    let mut running = tokio::task::JoinSet::new();
    let (mut queue, mut stopped) = (chosen.into_iter().enumerate(), false);
    loop {
        while running.len() < parallel && !stopped {
            let Some((i, c)) = queue.next() else { break };
            if !json_out {
                eprintln!("[{}/{total}] {}", i + 1, name(&c));
            }
            match skip(&c, &here, a.now) {
                Some(why) => skipped.push(json!({"session": name(&c), "detail": why})),
                None => {
                    let (peer, a, caller, here, shown) =
                        (peer.clone(), a.clone(), caller.clone(), here.clone(), name(&c));
                    running.spawn(async move { one(&peer, &a, &caller, idle, &c, &here, &shown, true).await });
                }
            }
        }
        let Some(done) = running.join_next().await else { break };
        let v = done.unwrap_or_else(|e| json!({"result": "failed", "detail": format!("it stopped: {e}")}));
        match v["result"].as_str().unwrap_or_default() {
            "skipped" => skipped.push(v),
            // Nothing more starts after a failure; those under way finish.
            "failed" => {
                stopped = true;
                outcomes.push(v);
            }
            _ => outcomes.push(v),
        }
    }
    if stopped {
        report(&outcomes, &skipped, began, json_out);
        anyhow::bail!("stopped at the first failure: carry on with --started-before {began}");
    }
    if let Some(c) = last {
        if !json_out {
            eprintln!("[{total}/{total}] {}", name(&c));
        }
        // Its own restart ends this command: what happened to the rest is said first.
        report(&outcomes, &skipped, began, json_out);
        (outcomes, skipped) = (vec![], vec![]);
        match skip(&c, &here, a.now) {
            Some(why) => skipped.push(json!({"session": name(&c), "detail": why})),
            None => {
                let v = one(peer, &a, &caller, idle, &c, &here, &name(&c), false).await;
                anyhow::ensure!(v["result"] != "failed", "{}", said(&v));
                outcomes.push(v);
            }
        }
    }
    report(&outcomes, &skipped, began, json_out);
    Ok(())
}

/// Why a rolling restart passes `c` over without asking: a draft or a prompt now (never waited on), or elsewhere a
/// working session, unless `--now`.
fn skip(c: &(String, Value), here: &str, now: bool) -> Option<&'static str> {
    match blocker(&c.1) {
        Some(b @ ("someone's text is in its input line" | "a prompt is waiting for an answer")) => Some(b),
        Some(_) if c.0 != here && !now => Some("it's working (on another node, --now restarts it)"),
        _ => None,
    }
}

/// Restart one session of a rolling restart: on this node, waiting for it when `wait` (not for the caller's own); on
/// another, through the control plane, waiting until the fleet shows it back.
async fn one(
    peer: &Peer,
    a: &RestartArgs,
    caller: &Value,
    idle: u64,
    c: &(String, Value),
    here: &str,
    shown: &str,
    wait: bool,
) -> Value {
    if c.0 != here {
        return elsewhere(peer, a, caller, idle, c, shown).await;
    }
    let req = json!({"to": c.1["sessionId"], "reason": a.reason, "now": a.now, "wait": wait, "idleWithin": idle,
        "why": a.why, "caller": caller});
    match peer.request_within::<_, Value>("node/session_restart", &req, within(idle)).await {
        Ok(v) => v,
        Err(e) => json!({"session": shown, "result": "failed", "detail": e.to_string()}),
    }
}

/// How long a session on another node takes to come back once its turn is over: the close, the resume and a margin.
const BACK_AFTER_IDLE: Duration = Duration::from_secs(6 * 60);

/// Restart a session on another node, through the control plane, and wait until the fleet shows it back.
async fn elsewhere(
    peer: &Peer,
    a: &RestartArgs,
    caller: &Value,
    idle: u64,
    (n, s): &(String, Value),
    shown: &str,
) -> Value {
    let id = s["sessionId"].as_str().unwrap_or_default();
    let started = s["meta"]["startedAt"].clone();
    let req = json!({"to": format!("{id}@{n}"), "reason": a.reason, "now": a.now, "idleWithin": idle, "why": a.why,
        "caller": caller});
    match peer.request_within::<_, Value>("node/session_restart", &req, Duration::from_secs(60)).await {
        Err(e) => return json!({"session": shown, "result": "failed", "detail": e.to_string()}),
        // Over within its node's answer: how it went. Still under way: the fleet's view says when it's back.
        Ok(v) if v["result"] != "restarting" => {
            return json!({"session": shown, "result": v["result"], "detail": v["detail"]});
        }
        Ok(_) => {}
    }
    let (until, mut seen) = (std::time::Instant::now() + Duration::from_secs(idle) + BACK_AFTER_IDLE, false);
    while std::time::Instant::now() < until {
        tokio::time::sleep(Duration::from_secs(3)).await;
        let Ok(f) =
            peer.request_within::<_, Value>("node/fleet", &json!({"summaries": false}), Duration::from_secs(30)).await
        else {
            continue;
        };
        let now =
            f["sessions"].as_array().into_iter().flatten().find(|x| x["sessionId"] == id && x["node"] == n.as_str());
        let Some(now) = now else { continue };
        let m = &now["meta"];
        let restarting = m["restarting"] == true;
        let running = now["ended"].is_null() && m["running"] != false;
        seen |= restarting;
        match back(seen, restarting, running, m["startedAt"] != started) {
            Some(true) => return json!({"session": shown, "result": "restarted"}),
            Some(false) => {
                let detail = format!("closed, and it didn't resume: fleetlayer session resume {id} --on {n}");
                return json!({"session": shown, "result": "failed", "detail": detail});
            }
            None => {}
        }
    }
    // Never seen restarting: its node is still waiting for its turn to end, and gives up on its own.
    if !seen {
        return json!({"session": shown, "result": "skipped", "detail": "it didn't go idle in time"});
    }
    json!({"session": shown, "result": "failed", "detail": "the fleet didn't show it back in time"})
}

/// From the fleet's view of a session restarting elsewhere: back (`true`), closed and not back (`false`), or not yet.
fn back(seen_restarting: bool, restarting: bool, running: bool, new_process: bool) -> Option<bool> {
    match (restarting, running) {
        (false, true) if seen_restarting || new_process => Some(true),
        (false, false) if seen_restarting => Some(false),
        _ => None,
    }
}

/// Whether a session of the node's list is one the rolling restart chose.
fn chosen_by(s: &Value, a: &RestartArgs, before: Option<jiff::Timestamp>) -> bool {
    let m = &s["meta"];
    let running = s["ended"].is_null() && m["running"].as_bool() != Some(false);
    let harness = m["harness"].as_str().unwrap_or("claude").split('-').next().unwrap_or_default();
    if !running || m["tab"].as_str().is_none() || !matches!(harness, "claude" | "codex") {
        return false;
    }
    if a.harness.as_deref().is_some_and(|h| h != harness) || a.project.as_deref().is_some_and(|p| m["project"] != p) {
        return false;
    }
    if a.needed && m["restartNeeded"].as_array().is_none_or(|r| r.is_empty()) {
        return false;
    }
    if let Some(t) = &a.tab {
        let f = fleetlayer_protocol::session_list::Filter { tab: Some(t.clone()), ..Default::default() };
        if !fleetlayer_protocol::session_list::keep(&fleetlayer_protocol::session_list::flat(s, ""), &f) {
            return false;
        }
    }
    let started = m["startedAt"].as_str().and_then(|t| t.parse::<jiff::Timestamp>().ok());
    !matches!((before, started), (Some(b), Some(st)) if st >= b)
}

/// Whether `--on`'s names and patterns take in `node`.
fn on(names: &str, node: &str) -> bool {
    names.split(',').map(str::trim).any(|p| fleetlayer_protocol::session_list::glob(p, node))
}

/// What would hold a session's restart back now, as the node decides it (`restart::not_safe`).
fn blocker(s: &Value) -> Option<&'static str> {
    let m = &s["meta"];
    if m["input"] == "draft" || m["leftSays"].as_array().is_some_and(|l| !l.is_empty()) {
        return Some("someone's text is in its input line");
    }
    if !m["prompt"].is_null() || m["status"] == "blocked" {
        return Some("a prompt is waiting for an answer");
    }
    (m["status"] == "working").then_some("it's working: waits for its turn to end")
}

fn said(v: &Value) -> String {
    if let Some(r) = v["restarting"].as_str() {
        return format!("{r}: restarting now, last (the session running this command)");
    }
    let s = v["session"].as_str().unwrap_or("?");
    match (v["result"].as_str(), v["detail"].as_str()) {
        (Some("restarted"), _) if v["told"] == true => format!("{s}: restarted, and told to carry on"),
        (Some("restarted"), _) => format!("{s}: restarted"),
        (Some(r), Some(d)) => format!("{s}: {r}: {d}"),
        (r, _) => format!("{s}: {}", r.unwrap_or("?")),
    }
}

fn report(outcomes: &[Value], skipped: &[Value], began: jiff::Timestamp, json_out: bool) {
    if json_out {
        println!("{}", json!({"restarts": outcomes, "skipped": skipped, "began": began.to_string()}));
        return;
    }
    for v in outcomes {
        println!("{}", said(v));
    }
    if !skipped.is_empty() {
        println!("Skipped, to restart once they're free:");
        for v in skipped {
            println!("  {}: {}", v["session"].as_str().unwrap_or("?"), v["detail"].as_str().unwrap_or("?"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(tab: &str, status: &str, extra: Value) -> Value {
        let mut s = json!({"sessionId": format!("id-{tab}"), "ended": null,
            "meta": {"tab": tab, "status": status, "harness": "claude", "startedAt": "2026-12-06T10:00:00Z"}});
        if let (Some(m), Some(e)) = (s["meta"].as_object_mut(), extra.as_object()) {
            m.extend(e.clone());
        }
        s
    }

    fn args() -> RestartArgs {
        RestartArgs {
            session: None,
            all: true,
            on: None,
            fleet: false,
            harness: None,
            project: None,
            tab: None,
            needed: false,
            started_before: None,
            dry_run: false,
            reason: None,
            now: false,
            wait: false,
            idle_wait: "10m".into(),
            parallel: 1,
            why: None,
        }
    }

    #[test]
    fn a_rolling_restart_chooses_running_agents_by_harness_project_tab_and_start() {
        let a = args();
        assert!(chosen_by(&session("ci", "idle", json!({})), &a, None));
        assert!(!chosen_by(&session("ci", "idle", json!({"running": false})), &a, None), "not running");
        assert!(!chosen_by(&session("sh", "idle", json!({"harness": "pi"})), &a, None), "no restart for that harness");
        let b = RestartArgs { harness: Some("codex".into()), ..args() };
        assert!(!chosen_by(&session("ci", "idle", json!({})), &b, None));
        let p = RestartArgs { project: Some("web".into()), ..args() };
        assert!(chosen_by(&session("ci", "idle", json!({"project": "web"})), &p, None));
        assert!(!chosen_by(&session("ci", "idle", json!({"project": "api"})), &p, None));
        let t = RestartArgs { tab: Some("hosted *".into()), ..args() };
        assert!(chosen_by(&session("hosted ui", "idle", json!({})), &t, None));
        assert!(!chosen_by(&session("ci", "idle", json!({})), &t, None));
        let later: jiff::Timestamp = "2026-12-06T11:00:00Z".parse().unwrap();
        let earlier: jiff::Timestamp = "2026-12-06T09:00:00Z".parse().unwrap();
        assert!(chosen_by(&session("ci", "idle", json!({})), &a, Some(later)));
        assert!(!chosen_by(&session("ci", "idle", json!({})), &a, Some(earlier)), "restarted since: done already");
        let n = RestartArgs { needed: true, all: false, ..args() };
        assert!(n.rolling());
        assert!(chosen_by(
            &session("ci", "idle", json!({"restartNeeded": ["Claude Code 2.1.338 is installed"]})),
            &n,
            None
        ));
        assert!(!chosen_by(&session("ci", "idle", json!({"restartNeeded": []})), &n, None), "nothing to pick up");
        assert!(!chosen_by(&session("ci", "idle", json!({})), &n, None), "not known: left alone");
    }

    #[test]
    fn on_takes_names_patterns_and_lists() {
        assert!(on("server", "server") && !on("server", "server-2"));
        assert!(on("agents-*", "agents-triage") && !on("agents-*", "agents"));
        assert!(on("laptop, agents-*", "laptop") && on("laptop,agents-*", "agents-talira"));
    }

    #[test]
    fn a_session_restarting_elsewhere_is_back_once_it_runs_again() {
        assert_eq!(back(false, false, true, false), None, "not begun yet");
        assert_eq!(back(true, true, true, false), None, "restarting");
        assert_eq!(back(true, false, true, false), Some(true));
        assert_eq!(
            back(false, false, true, true),
            Some(true),
            "its new process shows, the restart missed between looks"
        );
        assert_eq!(back(true, false, false, false), Some(false), "closed and not resumed");
    }

    #[test]
    fn drafts_and_prompts_hold_a_restart_back_and_a_turn_is_waited_for() {
        assert_eq!(
            blocker(&session("a", "idle", json!({"input": "draft"}))),
            Some("someone's text is in its input line")
        );
        assert_eq!(blocker(&session("a", "blocked", json!({}))), Some("a prompt is waiting for an answer"));
        assert_eq!(blocker(&session("a", "working", json!({}))), Some("it's working: waits for its turn to end"));
        assert_eq!(blocker(&session("a", "idle", json!({"input": "empty"}))), None);
    }
}
