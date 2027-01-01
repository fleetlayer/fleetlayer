//! A made-up fleet for `fleetlayer-dashboard demo`: four machines, a dozen sessions, events, a request waiting for
//! approval and an open admin window, all with generic names and times relative to now, in the shapes the control
//! plane's API answers. For trying the dashboard out and for the screenshots on fleetlayer.ai. With `--fleet one` or
//! `--fleet none`, the same dashboard as a newcomer first sees it: one computer and no sessions, or no computer yet
//! (sc-11014).

use serde_json::{Value, json};

use crate::model::Snapshot;

/// How much of the made-up fleet the demo shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Fleet {
    /// Every machine and session: the fleet the screenshots show at its fullest.
    #[default]
    Full,
    /// One computer (laptop) with no sessions, nothing waiting and nothing heard yet: the first run.
    One,
    /// No computer yet: the very first screen.
    None,
    /// The first run's laptop and a build machine whose questions plugin stopped, nothing waiting: Needs you can't say
    /// "All caught up" (sc-12174).
    Unread,
    /// The whole fleet with nothing waiting on its person: no question, approval, open window or problem (sc-11015).
    Quiet,
    /// The whole fleet, with every subscription spent and the overflow account closed by its daily cap (sc-12809).
    Capped,
    /// The whole fleet with every subscription spent, on a fleet that chooses which sessions its overflow account
    /// carries on: three sessions to tick on Needs you (sc-13059).
    Choose,
    /// [`Fleet::Choose`] with seventeen sessions waiting, listed a machine to a line.
    ChooseMany,
}

impl Fleet {
    /// Every subscription spent: the whole fleet, its Claude sessions stopped at their usage limit.
    fn spent(self) -> bool {
        matches!(self, Fleet::Capped | Fleet::Choose | Fleet::ChooseMany)
    }

    pub fn parse(word: &str) -> Option<Fleet> {
        match word {
            "full" => Some(Fleet::Full),
            "one" => Some(Fleet::One),
            "none" => Some(Fleet::None),
            "unread" => Some(Fleet::Unread),
            "quiet" => Some(Fleet::Quiet),
            "capped" => Some(Fleet::Capped),
            "choose" => Some(Fleet::Choose),
            "choose-many" => Some(Fleet::ChooseMany),
            _ => None,
        }
    }
}

pub struct Demo {
    start: i64,
    fleet: Fleet,
}

fn now_ms() -> i64 {
    crate::views::now_ms()
}

/// What every made-up session can do from elsewhere, as a Claude Code session's node says: pictures and files with a
/// message, its prompts answered, and its tab renamed (herdr's).
fn capabilities() -> Value {
    json!({"say": {"multiline": true, "whileWorking": "queue",
            "pictures": {"max": 4, "maxBytes": 5242880, "totalBytes": 8388608, "types": ["image/png", "image/jpeg"]},
            "files": {"max": 4, "maxBytes": 5242880, "totalBytes": 8388608}},
        "prompts": {"answer": {"multiQuestion": true, "multiSelect": true, "multiSelectOther": true}},
        "commands": true,
        "commandList": [
            {"command": "/compact", "description": "Summarise the conversation so far to free up context"},
            {"command": "/clear", "description": "Start a new conversation in this session"}],
        "model": {"models": [{"value": "opus", "name": "Opus"}, {"value": "fable", "name": "Fable"},
            {"value": "sonnet", "name": "Sonnet"}, {"value": "haiku", "name": "Haiku"}]},
        "rename": true})
}

/// The Leases page's rows (sc-10266): the build server's two holders and three in line, a merge queue for main, and a
/// mail-filter claim kind with filters agents asked for while they watch CI, one that the mail service couldn't make.
fn lease_rows(readings: &mut Vec<Value>, now: i64) {
    let min = 60_000;
    let row = |id: u64, phase: &str, holder: &str, reason: &str, since: i64| {
        json!({"id": id, "phase": phase, "holder": holder, "reason": reason, "requestedAt": iso(now - since - 2 * min),
               "startedAt": (phase == "held").then(|| iso(now - since)),
               "expiresAt": (phase == "held").then(|| iso(now - since + 60 * min))})
    };
    if let Some(b) = readings.iter_mut().find(|r| r["kind"] == "lease.kind" && r["key"] == "build-server") {
        b["data"]["description"] = json!("The Hetzner build server: two builds at a time.");
        b["data"]["leases"] = json!([
            row(412, "held", "api-refactor@workers", "cargo test for the token refresh change", 14 * min),
            row(415, "held", "release-notes@workers", "build the docs site", 6 * min),
            row(417, "waiting", "billing@workers", "cargo clippy before pushing", 7 * min),
            row(418, "waiting", "docs-site@workers", "rebuild search index", 4 * min),
            row(419, "waiting", "infra@workers", "image build for the gateway", min),
        ]);
        b["data"]["ended"] = json!([{"id": 409, "phase": "held", "holder": "billing@workers", "reason": "cargo test",
            "startedAt": iso(now - 80 * min), "endedAt": iso(now - 52 * min), "why": "released", "whyWords": "released"}]);
    }
    // A merge queue for main: one session at a time rebases, runs the tests and pushes, so two pushes never race.
    readings.push(json!({"kind": "lease.kind", "key": "main-merge", "node": "edge", "at": iso(now - 20_000), "data": {
        "description": "One merge to main at a time: rebase onto main, run the tests, push.",
        "slots": 1, "held": 1, "waiting": 2, "asking": 0, "oldestWaitingSince": iso(now - 5 * min),
        "holders": [{"holder": "billing@workers"}],
        "waits": {"day": {"count": 14, "p50Secs": 300, "p95Secs": 840, "longestSecs": 1020, "agentHoursLost": 0.9}},
        "leases": [
            row(620, "held", "billing@workers", "merge the invoice export branch", 3 * min),
            row(622, "waiting", "api-refactor@workers", "merge the token refresh change once CI is green", 5 * min),
            row(623, "waiting", "docs-site@workers", "merge the search index rebuild", 2 * min),
        ],
        "ended": [{"id": 617, "phase": "held", "holder": "release-notes@workers", "reason": "merge the changelog for 0.9",
            "startedAt": iso(now - 31 * min), "endedAt": iso(now - 19 * min), "why": "released", "whyWords": "released"}],
    }}));
    let filter = |id: u64, holder: &str, query: &str, reason: &str, since: i64, applied: Option<i64>| {
        json!({"id": id, "phase": "held", "holder": holder, "reason": reason,
               "payload": {"account": "work", "query": query},
               "requestedAt": iso(now - since - 3 * min), "startedAt": iso(now - since),
               "expiresAt": iso(now - since + 4 * 60 * min), "appliedAt": applied.map(|a| iso(now - a))})
    };
    readings.push(json!({"kind": "lease.kind", "key": "mail-filter", "node": "edge", "at": iso(now - 20_000), "data": {
        "description": "A Gmail filter that keeps CI emails out of the inbox while an agent fixes the build.",
        "approval": true, "applier": true, "held": 3, "waiting": 0, "asking": 1, "holders": [],
        "leases": [
            filter(511, "api-refactor@workers", "from:ci@example.com subject:api", "fixing the API tests' CI runs", 25 * min, Some(24 * min)),
            filter(514, "billing@workers", "from:ci@example.com subject:billing", "watching the billing deploy", 12 * min, Some(11 * min)),
            filter(516, "docs-site@workers", "from:alerts@example.com", "link checker runs while the site rebuilds", min, None),
            {"id": 518, "phase": "asking", "holder": "infra@workers", "reason": "gateway deploy emails",
             "payload": {"account": "work", "query": "from:deploys@example.com"}, "requestedAt": iso(now - min), "approval": "req-31"},
        ],
        "ended": [{"id": 503, "phase": "held", "holder": "release-notes@workers", "reason": "release CI",
            "payload": {"account": "work", "query": "from:ci@example.com subject:release"},
            "startedAt": iso(now - 5 * 60 * min), "endedAt": iso(now - 3 * 60 * min), "why": "released", "whyWords": "released",
            "appliedAt": iso(now - 5 * 60 * min)},
            {"id": 506, "phase": "held", "holder": "billing@workers", "reason": "invoice emails while testing",
            "payload": {"account": "personal", "query": "from:invoices@example.com"},
            "startedAt": iso(now - 2 * 60 * min), "endedAt": iso(now - 2 * 60 * min + min), "why": "not_applied",
            "whyWords": "the mail service couldn't apply it", "detail": "no account named personal", "by": "-@mail"}],
    }}));
}

fn iso(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms).map(|t| t.to_string()).unwrap_or_default()
}

impl Demo {
    /// `GET /v1/outside-agents`: the made-up agents, or none on a first run's fleet.
    pub fn outside_agents(&self) -> Value {
        match self.fleet {
            Fleet::Full => outside_agents(),
            _ => json!({"admin": true, "agents": []}),
        }
    }

    #[cfg(test)]
    pub fn new() -> Demo {
        Demo::of(Fleet::Full)
    }

    pub fn of(fleet: Fleet) -> Demo {
        Demo { start: now_ms(), fleet }
    }

    pub fn snapshot(&self) -> Snapshot {
        self.snapshot_at(now_ms())
    }

    /// Where the made-up fleet lets its person start a session (New session): workers with room and the most of it,
    /// build with room, the laptop full.
    pub fn start_options(&self) -> Value {
        match self.fleet {
            Fleet::Full | Fleet::Quiet | Fleet::Capped | Fleet::Choose | Fleet::ChooseMany => {}
            Fleet::One | Fleet::Unread => {
                return json!({"suggested": "laptop", "nodes": [
                    {"node": "laptop", "harnesses": ["claude", "codex"], "managers": ["herdr"],
                     "defaultTabs": {"claude": "claude-1", "codex": "codex-1"},
                     "folders": ["/Users/alex/code/site"], "full": null, "room": null, "sessions": 0, "ask": false}]});
            }
            Fleet::None => return json!({"suggested": null, "nodes": []}),
        }
        json!({"suggested": "workers", "nodes": [
            {"node": "workers", "harnesses": ["claude", "codex"], "managers": ["herdr", "tmux"],
             "defaultTabs": {"claude": "claude-6", "codex": "codex-2"},
             "folders": ["/home/agent/code/api-refactor", "/home/agent/code/docs-site", "/home/agent/code/billing"],
             "full": null, "room": "5 of 12 sessions", "sessions": 5, "maxSessions": 12, "ask": false},
            {"node": "build", "harnesses": ["claude"], "managers": ["tmux"], "defaultTabs": {"claude": "claude-4"},
             "folders": ["/home/agent/code/ci"],
             "full": null, "room": "3 of 8 sessions", "sessions": 3, "maxSessions": 8, "ask": true},
            {"node": "laptop", "harnesses": ["claude", "codex"], "managers": ["herdr"],
             "defaultTabs": {"claude": "claude-5", "codex": "codex-1"},
             "folders": ["/Users/alex/code/site"], "full": "4 of its 4 sessions are open (capacity.max_sessions)",
             "room": "4 of 4 sessions", "sessions": 4, "maxSessions": 4, "ask": false},
        ]})
    }

    /// A start in the demo: answered as the node would, without anything starting (the made-up fleet doesn't change).
    pub fn start(&self, body: &Value) -> Result<Value, crate::control::Failed> {
        let node = body["node"].as_str().unwrap_or("workers");
        if node == "laptop" {
            return Err(crate::control::Failed::Refused(
                "laptop has no room: 4 of its 4 sessions are open (capacity.max_sessions); workers (5 of 12 sessions) has room"
                    .into(),
            ));
        }
        Ok(json!({"node": node, "tab": body["tab"], "address": "w9-1", "sessionId": "demo-new"}))
    }

    /// A search's answer in the demo: made-up hits for any text, and one node that couldn't be searched.
    pub fn search(&self, q: &str) -> serde_json::Value {
        serde_json::json!({
            "hits": [
                {"node": "workers", "sessionId": "d1f0", "tab": "api-refactor", "offset": 18432, "kind": "assistant",
                 "timestamp": "2026-11-30T14:02:11Z", "score": 2140,
                 "excerpt": format!("…ran the migration again after the fix; {q} now passes on staging…")},
                {"node": "workers", "sessionId": "a7c2", "tab": "docs-site", "offset": 4096, "kind": "user",
                 "timestamp": "2026-11-29T09:41:00Z", "score": 1210,
                 "excerpt": format!("…can you write up how {q} works for the guide…")},
            ],
            "missing": [{"node": "build", "why": "offline"}],
        })
    }

    /// A page of a session's conversation in the demo, in the timeline's shape: the same made-up exchange for any
    /// session, about its own tab, timed back from now. `before` (an earlier page) gives the first few items, `after`
    /// those from that record on (a live update), neither the newest page.
    pub fn timeline(&self, tab: &str, before: Option<u64>, after: Option<u64>) -> Value {
        // To the minute, so the chat's live updates see the same conversation each time.
        let now = now_ms() / 60_000 * 60_000;
        let min = 60_000;
        let at = |ago: i64| iso(now - ago * min);
        let all = vec![
            json!({"id": "120.0", "kind": "user", "at": at(52), "text": format!("Pick up {tab}: the plan is in the issue, start with the tests."), "speaker": {"name": "Alex"}}),
            json!({"id": "980.0", "kind": "thought", "at": at(51), "text": "The issue lists three parts. The tests come first, so read the failing ones before changing anything."}),
            json!({"id": "1460.0", "kind": "tool", "at": at(51), "tool": {"id": "t1", "name": "Bash", "summary": "cargo test -p billing", "kind": "shell"}}),
            json!({"id": "2210.0", "kind": "result", "at": at(50), "tool": {"id": "t1"}, "text": "test result: FAILED. 41 passed; 3 failed", "error": true}),
            json!({"id": "3050.0", "kind": "assistant", "at": at(49), "text": "Three tests fail, all in the invoice totals: they round each line before adding. I'll round once at the end, as the plan says, and run them again."}),
            json!({"id": "4120.0", "kind": "tool", "at": at(47), "tool": {"id": "t2", "name": "Edit", "summary": "src/invoice/totals.rs", "kind": "edit"}}),
            json!({"id": "4700.0", "kind": "result", "at": at(47), "tool": {"id": "t2"}, "text": "The file was updated."}),
            json!({"id": "5230.0", "kind": "peer", "at": at(30), "from": "pr-review@reviewer", "text": "The totals change looks right. Can you add a test for a zero-amount line too?"}),
            json!({"id": "6010.0", "kind": "tool", "at": at(29), "tool": {"id": "t3", "name": "Bash", "summary": "cargo test -p billing", "kind": "shell"}}),
            json!({"id": "6600.0", "kind": "result", "at": at(28), "tool": {"id": "t3"}, "text": "test result: ok. 45 passed; 0 failed"}),
            json!({"id": "7150.0", "kind": "notice", "at": at(20), "text": "The conversation was compacted."}),
            json!({"id": "7400.0", "kind": "user", "at": at(6), "text": "Nice. Open the pull request when the docs are updated.", "speaker": {"name": "Alex"}, "images": 1}),
            json!({"id": "8020.0", "kind": "assistant", "at": at(4), "text": format!("Added the zero-amount test and updated the docs. The pull request for {tab} is open, with all 45 tests passing.\n\nThe totals per invoice, before and after the fix:\n\n![Invoice totals before (grey) and after (blue) the rounding fix](/tmp/{tab}/totals.png)\n\n- `round_total` now runs once, on the sum\n- a zero-amount line adds nothing")}),
        ];
        let record = |i: &Value| {
            i["id"].as_str().and_then(|s| s.split('.').next()).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0)
        };
        let (items, offset): (Vec<Value>, u64) = match (before, after) {
            (Some(_), _) => (all[..4].to_vec(), 0),
            (None, Some(a)) => (all.iter().filter(|i| record(i) >= a).cloned().collect(), 4120),
            (None, None) => (all[4..].to_vec(), 4120),
        };
        json!({"sessionId": "demo", "epoch": "demo", "size": 9000, "offset": offset, "next": 9000, "items": items})
    }

    /// The picture an agent showed in the demo's conversation: a made-up chart.
    pub fn image(&self) -> (&'static str, &'static [u8]) {
        ("image/png", include_bytes!("../web/demo-chart.png"))
    }

    /// The handoffs in the demo: one session's work moved to the workers machine.
    /// Answers given a little while ago, which Needs you leaves out until their sessions catch up.
    pub fn answered(&self, now: i64) -> Vec<crate::questions::Answered> {
        if !(self.fleet == Fleet::Full || self.fleet.spent()) {
            return vec![];
        }
        vec![
            crate::questions::Answered { key: "reviewer/c310/q_pr9a/1".into(), at: now - 41 * 60_000 },
            crate::questions::Answered {
                // A step done, with a note (sc-10984).
                key: "edge/f4e2/q_wh2c/1".into(),
                at: now - 2 * 60 * 60_000,
            },
        ]
    }

    pub fn handoffs(&self) -> Vec<Value> {
        if !(self.fleet == Fleet::Full || self.fleet.spent()) {
            return vec![];
        }
        let now = now_ms();
        vec![json!({"id": "h0000000000000001", "from": "api-refactor@laptop",
            "to": "api-refactor@workers", "toSessionId": "d1f0", "by": "api-refactor@laptop",
            "createdAt": iso(now - 3 * 60 * 60_000)})]
    }

    /// The Share pane's answers in the demo, as `GET /v1/shares?target=` and `GET /v1/shares/people?to=` give them:
    /// the viewer may share their own sessions; api-refactor is shared with sam to read, for a few more days.
    pub fn shares(&self, target: &str) -> (Value, Value) {
        let now = now_ms();
        let shares = if target == "session:d1f0@workers" {
            json!([{"id": "sh_demo1", "to": target, "session": "api-refactor@workers",
                "with": {"id": "p_sam", "handle": "sam", "name": "Sam Okafor"}, "by": "person:alex",
                "at": iso(now - 26 * 60 * 60_000), "until": iso(now + 6 * 24 * 60 * 60_000), "level": "read", "agents": false}])
        } else {
            json!([])
        };
        let people = json!({"people": [{"handle": "jun", "name": "Jun Takeda"}, {"handle": "rosa", "name": "Rosa Lindqvist"},
            {"handle": "sam", "name": "Sam Okafor"}], "teams": ["design", "everyone", "platform"]});
        (json!({"shares": shares, "may_share": true}), people)
    }

    /// A share made in the demo: nothing is kept; a chat share with agents is refused, as the control plane refuses it.
    pub fn share(&self, body: &Value) -> Result<Value, crate::control::Failed> {
        if body["verb"] == "chat" && body["agents"] == true {
            return Err(crate::control::Failed::Refused(
                "chat shares are for people only: a chat share lets them say things in your session and approve its \
                 prompts, so it never reaches agents. Share with agents at the read level, or chat without agents"
                    .into(),
            ));
        }
        let to = body["to"].as_str().unwrap_or_default();
        let with = match to.strip_prefix("team:") {
            Some(t) => json!({"team": t}),
            None => json!({"handle": to}),
        };
        Ok(json!({"share": {"id": "sh_demo2", "to": body["target"], "with": with, "level": body["verb"],
            "agents": body["agents"], "until": body["until"]}}))
    }

    /// The fleet as it is at `now`: the same `now` gives the same fleet, byte for byte.
    pub fn snapshot_at(&self, now: i64) -> Snapshot {
        let full = self.full_at(now);
        match self.fleet {
            Fleet::Full | Fleet::Capped | Fleet::Choose | Fleet::ChooseMany => full,
            Fleet::Quiet => quiet(full),
            Fleet::One => first_run(full, &["laptop"]),
            Fleet::None => first_run(full, &[]),
            Fleet::Unread => {
                let mut s = first_run(full, &["laptop", "build"]);
                let at = jiff::Timestamp::from_millisecond(now - 40_000).map(|t| t.to_string()).unwrap_or_default();
                let data = json!({"plugins": [{"name": "questions", "state": "broken", "reason": "exit code 1"}]});
                s.readings.retain(|r| !(r.kind == "node.status" && r.node == "build"));
                s.readings.push(crate::model::Reading {
                    kind: "node.status".into(),
                    key: "build".into(),
                    node: "build".into(),
                    at,
                    data,
                });
                s
            }
        }
    }

    fn full_at(&self, now: i64) -> Snapshot {
        let min = 60_000;
        let hour = 60 * min;
        let day = 24 * hour;
        let gib: u64 = 1024 * 1024 * 1024;
        // A tick every 20 seconds, so the live view moves.
        let tick = (now - self.start) / 20_000;

        let node = |name: &str, machine: &str, user: &str, online: bool, seen: i64| {
            json!({"name": name, "machine": machine, "user": user, "version": "0.4.0", "createdAt": now - 40 * day,
                "lastSeenAt": now - seen, "online": online})
        };
        let nodes = json!([
            node("laptop", "laptop", "alex", true, 4_000),
            node("studio", "studio", "alex", true, 9_000),
            node("workers", "agent-box", "agent", true, 2_000),
            node("reviewer", "agent-box", "reviewer", true, 6_000),
            node("build", "build-server", "ci", true, 3_000),
            node("edge", "vps", "fleet", true, 5_000),
            node("old-mini", "old-mini", "alex", false, 3 * day),
            // Rented by the machines plugin on edge: one running, one paused to a snapshot while idle.
            node("rented-1", "rented-1", "agent", true, 7_000),
            node("rented-2", "rented-2", "agent", false, 50 * min),
            // A teammate's node: only its name, because a session on it is shared with the viewer.
            {"name": "dana-mac", "shared": true},
        ]);

        let session = |id: &str, node: &str, tab: &str, harness: &str, status: &str, ago: i64, sentence: &str| {
            // A session says which model it's on: most Claude Code ones on Opus, a few on others; one Codex session
            // says its model and the other doesn't.
            let (name, model_id, value) = match tab {
                "flaky-tests" => ("GPT-6 Astra", "gpt-6-astra", "gpt-6-astra"),
                "video-captions" => ("Fable 5.2", "claude-fable-5-2", "fable"),
                "design-review" => ("Sonnet 5.5", "claude-sonnet-5-5", "sonnet"),
                "release-notes" => ("Haiku 5.5", "claude-haiku-5-5", "haiku"),
                _ => ("Opus 5.5", "claude-opus-5-5", "opus"),
            };
            let model = (harness == "claude" || tab == "flaky-tests")
                .then(|| json!({"name": name, "id": model_id, "value": value}));
            json!({"sessionId": id, "manager": "herdr", "harnessPlugin": if harness == "codex" { "codex" } else { "claude-code" },
                "cwd": format!("/home/agent/code/{tab}"), "title": tab, "updatedAt": iso(now - ago),
                "meta": {"harness": harness, "tab": tab, "status": status, "statusChangedAt": iso(now - ago), "running": true,
                    "capabilities": capabilities(), "model": model},
                "ended": null, "node": node, "summary": {"sentence": sentence}})
        };
        let working_or = |i: i64, s: &'static str| if (tick + i) % 3 == 0 { s } else { "working" };
        let mut sessions = vec![
            session(
                "d1f0",
                "workers",
                "api-refactor",
                "claude",
                working_or(0, "idle"),
                3 * min,
                "Moving the billing API to the new client; 14 of 22 endpoints done, tests green so far.",
            ),
            session(
                "a7c2",
                "workers",
                "docs-site",
                "claude",
                "idle",
                25 * min,
                "Rewrote the quick-start guide and fixed the broken links the checker found; waiting for review.",
            ),
            session(
                "9be4",
                "workers",
                "release-notes",
                "claude",
                "done",
                2 * hour,
                "Drafted the 0.4 release notes from merged pull requests and opened them for review.",
            ),
            session(
                "44aa",
                "workers",
                "onboarding-flow",
                "claude",
                working_or(1, "idle"),
                6 * min,
                "Building the new sign-up flow: account step and team invite done, billing step next.",
            ),
            session(
                "c310",
                "reviewer",
                "pr-review",
                "claude",
                "working",
                min,
                "Reviewing the open pull requests: 2 approved, 1 sent back with a failing edge case.",
            ),
            session(
                "5e61",
                "build",
                "flaky-tests",
                "codex",
                working_or(2, "idle"),
                9 * min,
                "Found the race in the upload tests (a shared temp folder) and is fixing it.",
            ),
            session(
                "71bd",
                "build",
                "perf-bench",
                "codex",
                "working",
                4 * min,
                "Benchmarking the PDF renderer after the cache change: 18% faster on the large set so far.",
            ),
            session(
                "b2d9",
                "laptop",
                "design-review",
                "claude",
                "idle",
                40 * min,
                "Compared three layouts for the settings page and wrote up the trade-offs.",
            ),
            session(
                "e8f1",
                "laptop",
                "notes",
                "claude",
                "done",
                3 * hour,
                "Turned this week's planning notes into five issues and a short decision log.",
            ),
            session(
                "0c5a",
                "studio",
                "video-captions",
                "claude",
                "working",
                2 * min,
                "Writing captions for the launch video; 6 of 9 clips done.",
            ),
            session(
                "f4e2",
                "edge",
                "deploy",
                "claude",
                "idle",
                50 * min,
                "Rolled the gateway update out to the VPS and checked every service answers.",
            ),
        ];
        // While it works, a message of the person's waits in its queue (the message box's Send now).
        if sessions[0]["meta"]["status"] == "working" {
            sessions[0]["meta"]["queued"] = json!([{"text": "When the tests pass, open the pull request as a draft.", "at": iso(now - min), "from": "dashboard"}]);
            sessions[0]["meta"]["turn"] = json!({"cause": "person", "at": iso(now - 40_000), "detail": "typed"});
        } else {
            // Between turns it waits on CI with a watch it left running: its page says so beside Finished (sc-12024).
            sessions[0]["meta"]["background"] = json!([{"kind": "shell", "id": "b7q2", "description": "Wait for CI on the billing branch", "status": "running"}]);
        }
        // Rex holds the laptop's design review and the studio's captions, tmux the VPS's deploy; the laptop's notes are in a
        // plain terminal.
        for x in sessions.iter_mut() {
            match x["sessionId"].as_str() {
                Some("b2d9" | "0c5a") => x["manager"] = json!("rex"),
                Some("e8f1") => x["manager"] = Value::Null,
                Some("f4e2") => x["manager"] = json!("tmux"),
                _ => {}
            }
        }
        // Optional work: a second docs worker that pauses first when usage runs low, and one paused now.
        for x in sessions.iter_mut() {
            match x["sessionId"].as_str() {
                Some("a7c2") => x["usageTier"] = json!(2),
                Some("f4e2") => {
                    x["usageTier"] = json!(1);
                    x["pausedForUsage"] = json!({"since": iso(now - 25 * min), "until": iso(now + 20 * hour),
                        "why": "Claude usage is low: 13% of the week left across 3 accounts"});
                }
                _ => {}
            }
        }
        let mut blocked = session(
            "33c7",
            "workers",
            "billing-bugfix",
            "claude",
            "idle",
            7 * min,
            "Fixed the rounding bug in invoices; wants to run the migration on staging.",
        );
        blocked["meta"]["prompt"] = json!({"id": "p1", "kind": "permission", "at": iso(now - 7 * min), "source": "hook",
            "tool": {"name": "Bash", "kind": "shell", "command": "bin/migrate --env staging",
                "description": "Run the invoice migration on staging", "input": {"command": "bin/migrate --env staging"}},
            "options": [{"n": 1, "label": "Yes"},
                {"n": 2, "label": "Yes, and don't ask again for bin/migrate commands"},
                {"n": 3, "label": "No, and tell Claude what to do differently"}],
            "optionsFrom": "screen"});
        sessions.insert(2, blocked);
        // Every subscription spent (sc-12808): three Claude sessions sit on Claude Code's usage-limit menu until the
        // first account resets, which Overview and Sessions say instead of three Needs you items.
        if self.fleet.spent() {
            for (id, at) in [("d1f0", 42), ("9be4", 31), ("b2d9", 12)] {
                if let Some(x) = sessions.iter_mut().find(|x| x["sessionId"] == id) {
                    x["meta"]["status"] = json!("idle");
                    x["meta"]["prompt"] = json!({"id": format!("{}{id}0000000000", fleetlayer_protocol::ext::USAGE_LIMIT_PROMPT),
                        "kind": "question", "at": iso(now - at * min), "source": "screen", "optionsFrom": "screen",
                        "questions": [{"header": "Usage limit", "question": "What do you want to do?", "multiSelect": false,
                            "options": [{"n": 1, "label": "Stop and wait for limit to reset"},
                                {"n": 2, "label": "Wait here, then continue automatically at Dec 19, 3am"}]}],
                        "options": [{"n": 1, "label": "Stop and wait for limit to reset"},
                            {"n": 2, "label": "Wait here, then continue automatically at Dec 19, 3am"}],
                        "warning": "You've hit your weekly limit · resets Dec 19, 3am (UTC). Fleetlayer moves the session to an account with room when there is one, and resumes it there."});
                }
            }
        }
        // A form of two questions on the docs worker (sc-9814): who reviews, and where it goes once approved.
        if let Some(docs) = sessions.iter_mut().find(|x| x["sessionId"] == "a7c2") {
            docs["meta"]["prompt"] = json!({"id": "p2", "kind": "question", "at": iso(now - 4 * min), "source": "hook",
            "questions": [
                {"header": "Reviewer", "question": "Who should review the quick-start guide?", "options": [
                    {"n": 1, "label": "The docs team", "description": "They keep the style guide"},
                    {"n": 2, "label": "The API team", "description": "They can check the code samples run"},
                    {"n": 3, "label": "Type something"}], "other": 3},
                {"header": "Publish", "question": "Where should it go once it's approved?", "multiSelect": true, "options": [
                    {"n": 1, "label": "The docs site"}, {"n": 2, "label": "The changelog"},
                    {"n": 3, "label": "The newsletter", "description": "Goes out on Thursday"}]}
            ]});
        }
        // Questions agents asked without stopping (`fleetlayer ask`, sc-10503): one high priority with a recommended
        // option, one of two questions under a topic.
        if let Some(x) = sessions.iter_mut().find(|x| x["sessionId"] == "9be4") {
            x["meta"]["forms"] = json!([{"id": "q_rn41", "version": 1, "plugin": "questions", "priority": "high",
                "askedAt": iso(now - 12 * min), "questions": [{"header": "Version", "kind": "one",
                "question": "The release has a breaking change to the export API. Which version should it ship as?",
                "recommended": 0, "options": [
                    {"label": "2.0.0", "description": "A major version: the export API changes shape"},
                    {"label": "1.9.0", "description": "A minor version, with the old export kept for one release"},
                    {"label": "Hold it", "description": "Ship next week with the migration guide"}]}]}]);
        }
        if let Some(x) = sessions.iter_mut().find(|x| x["sessionId"] == "44aa") {
            x["meta"]["forms"] = json!([{"id": "q_ob7c", "version": 2, "plugin": "questions", "topic": "design",
                "title": "Two things before the new sign-up screens go to review", "askedAt": iso(now - 26 * min),
                "questions": [
                    {"header": "Steps", "kind": "yesNo", "question": "Should the team invite step be skippable?",
                        "options": [{"label": "Yes"}, {"label": "No"}]},
                    {"header": "Copy", "kind": "text",
                        "question": "What should the welcome screen's heading say?"}]}]);
        }
        // Every working session's turn started when its status last changed, so its page's working line shows how long
        // (the craftsman, 10 Dec: "Working" alone in the screenshots, without the time the spec has).
        for x in sessions.iter_mut().filter(|x| x["meta"]["status"] == "working" && x["meta"]["turn"].is_null()) {
            let at = x["meta"]["statusChangedAt"].as_str().or(x["updatedAt"].as_str()).map(str::to_string);
            if let Some(at) = at {
                x["meta"]["turn"] = json!({"cause": "person", "at": at, "detail": "typed"});
            }
        }
        // A step only the person can do (sc-10984): one click on Done, or a note; never a Yes/No.
        if let Some(x) = sessions.iter_mut().find(|x| x["sessionId"] == "f4e2") {
            x["meta"]["forms"] = json!([{"id": "q_dk3p", "version": 1, "plugin": "questions",
                "title": "Add a deploy key for edge",
                "askedAt": iso(now - 18 * min), "questions": [{"header": "Deploy key", "kind": "done",
                "question": "The new VPS needs a deploy key before the rollout:\n1. Create a deploy key in the hosting console\n2. Paste it into the empty \"VPS deploy key\" item in the Deploy vault",
                "options": [{"label": "Done"}]}]}]);
        }
        // A question outlives its session (closed after asking): its card says answering resumes it.
        let mut ended = session(
            "e5d1",
            "studio",
            "copy-check",
            "claude",
            "idle",
            90 * min,
            "Checked the launch copy against the style guide; one spelling left to settle.",
        );
        ended["ended"] = json!({"at": iso(now - 70 * min)});
        ended["meta"]["running"] = json!(false);
        ended["meta"]["forms"] = json!([{"id": "q_vc2e", "version": 1, "plugin": "questions",
            "askedAt": iso(now - 75 * min), "questions": [{"kind": "one",
            "question": "The launch video spells it \"sign-up\" and the site says \"signup\". Which should both use?",
            "options": [{"label": "sign-up"}, {"label": "signup"}]}]}]);
        sessions.push(ended);
        // Shared with the viewer by a teammate, on a node they can't see.
        let mut shared = session(
            "6d2b",
            "dana-mac",
            "checkout-review",
            "claude",
            "working",
            6 * min,
            "Reviewing the checkout redesign against the accessibility checklist; 9 of 14 items checked.",
        );
        shared["sharedBy"] = json!("dana");
        sessions.push(shared);
        // The account rotation moved api-refactor to another account 25 minutes ago (sc-12966): its conversation says
        // so between the passing tests and the compaction. Timed to the minute, as the conversation is.
        if let Some(x) = sessions.iter_mut().find(|x| x["sessionId"] == "d1f0") {
            let minute = now_ms() / 60_000 * 60_000;
            x["moved"] = json!({"at": iso(minute - 25 * min), "by": "account rotation"});
        }
        // Projects (sc-9141): each node groups its sessions by folder; the shared session's node is someone else's.
        for x in sessions.iter_mut() {
            let project = match x["meta"]["tab"].as_str().unwrap_or_default() {
                "api-refactor" | "billing-bugfix" | "onboarding-flow" | "pr-review" | "flaky-tests" | "perf-bench" => {
                    "Web app"
                }
                "docs-site" | "release-notes" => "Docs",
                "design-review" | "video-captions" => "Launch",
                "deploy" => "Infrastructure",
                _ if x["sharedBy"].is_string() => continue,
                _ => "Other",
            };
            x["meta"]["project"] = json!(project);
        }
        // Capacity limits (node.yaml's `capacity:`): the laptop has room; the agent box is at its cap.
        let mut nodes = nodes;
        let live_on = |n: &str| sessions.iter().filter(|x| x["node"] == n && x["ended"].is_null()).count();
        let (on_laptop, on_workers) = (live_on("laptop"), live_on("workers"));
        nodes[0]["capacity"] = json!({"limits": {"maxSessions": 12, "maxSwap": 8 * gib, "memoryPressure": "critical"},
            "sessions": on_laptop, "full": null});
        nodes[2]["capacity"] = json!({"limits": {"maxSessions": on_workers}, "sessions": on_workers,
            "full": format!("{on_workers} of its {on_workers} sessions are open (capacity.max_sessions)")});
        // The studio's sessions restarting one at a time, started by the viewer, so its row shows Stop (sc-10491).
        let on_studio: Vec<Value> = sessions
            .iter()
            .filter(|x| x["node"] == "studio" && x["ended"].is_null())
            .map(|x| x["sessionId"].clone())
            .collect();
        // The last of them restarting now, every one before it done.
        if let Some(current) = on_studio.last() {
            nodes[1]["restarting"] = json!({"of": on_studio.len(), "done": on_studio.len() - 1, "current": current,
                "skipped": [], "stopped": false, "ended": false, "yours": true});
        }
        let fleet = json!({"nodes": nodes, "sessions": sessions});

        let ev = |id: i64,
                  channel: &str,
                  kind: &str,
                  subject: &str,
                  summary: &str,
                  source: &str,
                  ago: i64,
                  to: &[&str]| {
            let d: Vec<Value> = to.iter().map(|t| json!({"target": t, "ok": true})).collect();
            json!({"id": id, "channel": channel, "kind": kind, "subject": subject, "summary": summary, "source": source,
                "at": now - ago, "deliveries": d})
        };
        let base = 4_200 + tick;
        let mut events = vec![
            ev(
                base,
                "ci",
                "workflow_run",
                "acme/web@3f9c2e1",
                "CI passed on main (3f9c2e1): 412 tests in 6m 12s",
                "github",
                40_000,
                &["api-refactor@workers"],
            ),
            ev(
                base - 1,
                "ci",
                "workflow_run",
                "acme/web@8a1d044",
                "CI failed on fix/rounding (8a1d044): 2 tests failed",
                "github",
                4 * min,
                &["billing-bugfix@workers"],
            ),
            ev(
                base - 2,
                "pr",
                "pull_request_review",
                "acme/web#218",
                "Pull request #218 approved: Fix invoice rounding",
                "github",
                11 * min,
                &["billing-bugfix@workers"],
            ),
            ev(
                base - 3,
                "fleet",
                "node.online",
                "studio",
                "studio is back online after 12 minutes",
                "control-plane",
                18 * min,
                &["deploy@edge"],
            ),
            ev(
                base - 4,
                "schedule",
                "reminder",
                "build-queue",
                "Every 3 hours: check the build queue",
                "scheduler",
                22 * min,
                &["perf-bench@build"],
            ),
            ev(
                base - 5,
                "access",
                "refused",
                "gpu@build",
                "Refused: notes on laptop can't use gpu on build",
                "policy",
                54 * min,
                &["notes@laptop"],
            ),
            ev(
                base - 6,
                "fleet",
                "node.updated",
                "build",
                "build updated to Fleetlayer 0.4.0 and restarted its plugins",
                "control-plane",
                2 * hour,
                &["deploy@edge"],
            ),
        ];
        if tick % 2 == 1 {
            events.insert(
                0,
                ev(
                    base + 1,
                    "ci",
                    "workflow_run",
                    "acme/web@d02b7f3",
                    "CI running on main (d02b7f3)",
                    "github",
                    5_000,
                    &["onboarding-flow@workers"],
                ),
            );
        }

        let mut approvals = json!({"approvals": [
            {"id": "ap_7d21", "from": "billing-bugfix@workers", "verb": "use_tool", "to": "tool:browser@laptop", "status": "pending",
             "line": fleetlayer_protocol::plain::ask_line("billing-bugfix@workers", "use_tool", "tool:browser@laptop"),
             "createdAt": now - 5 * min, "expiresAt": now + 55 * min,
             "detail": "Open the staging admin page to check the fixed invoice totals", "once": false,
             "mayDecide": true},
            // A 1Password reveal, said in plain words (which items, to run what, where, why).
            {"id": "ap_3b90", "from": "infra-plan@build", "verb": "call", "to": "tool:1password/reveal/5c6f@build", "status": "pending",
             "line": fleetlayer_protocol::plain::ask_line("infra-plan@build", "call", "tool:1password/reveal/5c6f@build"),
             "createdAt": now - 2 * min, "expiresAt": now + 58 * min,
             "detail": "reveal {\"refs\": [\"op://infra/terraform-cloud/credential\"], \"set\": \"5c6f0e9a2d41b7c3\", \
                 \"why\": \"Plan the staging network change before Friday's review\", \
                 \"command\": [\"bash\", \"/home/agent/infra/scripts/plan.sh\"], \"cwd\": \"/home/agent/infra\"}",
             "once": true, "mayDecide": true},
        ]});
        // The overflow account's cap closed it (sc-12809): Fleetlayer asks whether to allow another cap's worth.
        if self.fleet == Fleet::Capped
            && let Some(list) = approvals["approvals"].as_array_mut()
        {
            list.push(json!({"id": "ap_cap1", "from": "fleetlayer", "verb": "spend", "to": "overflow:claude", "status": "pending",
                "line": fleetlayer_protocol::plain::ask_line("fleetlayer", "spend", "overflow:claude"),
                "createdAt": now - 40 * min, "detail": "Spent $262.10 in the last 24 hours, over your $250 cap.",
                "once": true, "mayDecide": true}));
        }
        let windows = json!({"roles": [
            {"role": "ops-admin", "state": "open", "endsAt": now + 38 * min, "id": "w_19", "longestMs": 2 * hour,
             "mayClose": true},
            {"role": "db-admin", "state": "off", "longestMs": hour, "mayClose": true},
        ], "windows": [
            {"id": "w_19", "role": "ops-admin", "requestedBy": "deploy@edge", "openedAt": now - 22 * min, "endsAt": now + 38 * min},
            {"id": "w_18", "role": "db-admin", "requestedBy": "billing-bugfix@workers", "openedAt": now - day - 3 * hour,
             "endsAt": now - day - 2 * hour, "closedAt": now - day - 2 * hour - 10 * min, "closedBy": "person (dashboard)"},
        ]});

        let plugin = |name: &str, state: &str, problem: Option<&str>, services: &[&str], roles: &[&str]| {
            json!({"name": name, "enabled": true, "state": state, "since": iso(now - 3 * day), "version": "0.4.0",
                "roles": roles, "restarts": 0, "problem": problem, "services": services})
        };
        // Where each demo machine runs: made up, in the documentation address ranges.
        let placed = |n: &str| -> Value {
            let net =
                |kind: &str, interface: &str, cidr: &str| json!({"kind": kind, "interface": interface, "cidr": cidr});
            let port = |port: u16, on: &str| json!({"port": port, "on": on});
            let home = net("lan", "en0", "192.168.1.0/24");
            match n {
                "laptop" => json!({"kind": "machine", "networks": [home, net("tailnet", "utun4", "100.71.4.10/32")],
                    "listening": [port(5000, "all"), port(7000, "all")]}),
                "studio" => json!({"kind": "machine", "networks": [home, net("tailnet", "utun3", "100.71.4.22/32")],
                    "listening": [port(22, "all"), port(5900, "all")]}),
                "workers" | "reviewer" => json!({"kind": "vm", "engine": "kvm", "host": "build-server",
                    "networks": [net("lan", "ens18", "10.10.0.0/24"), net("tailnet", "tailscale0", "100.71.4.31/32")],
                    "listening": [port(22, "tailnet"), port(3000, "lan"), port(4321, "lan")]}),
                "build" => json!({"kind": "machine", "provider": "hetzner",
                    "networks": [net("public", "eth0", "198.51.100.24/32"), net("lan", "vmbr1", "10.10.0.0/24"),
                                 net("tailnet", "tailscale0", "100.71.4.30/32")],
                    "listening": [port(22, "all"), port(8006, "lan"), port(9100, "tailnet")]}),
                "rented-1" => json!({"kind": "vm", "provider": "hetzner",
                    "networks": [net("public", "eth0", "198.51.100.77/32"), net("tailnet", "tailscale0", "100.71.4.40/32")],
                    "listening": [port(22, "tailnet")]}),
                "edge" => json!({"kind": "vm", "provider": "digitalocean",
                    "networks": [net("public", "eth0", "203.0.113.40/32"), net("tailnet", "tailscale0", "100.71.4.2/32")],
                    "listening": [port(22, "tailnet"), port(80, "all"), port(443, "all")]}),
                _ => Value::Null,
            }
        };
        let status = |n: &str, os: &str, plugins: Vec<Value>| {
            let problem: Vec<String> = plugins
                .iter()
                .filter_map(|p| {
                    p["problem"]
                        .as_str()
                        .map(|w| format!("plugin {} is failing ({w})", p["name"].as_str().unwrap_or("")))
                })
                .collect();
            json!({"kind": "node.status", "key": n, "node": n, "at": iso(now - 30_000), "data": {
                "healthy": problem.is_empty(), "problem": if problem.is_empty() { Value::Null } else { json!(problem.join("; ")) },
                "version": "0.4.0", "os": os, "plugins": plugins, "placement": placed(n)}})
        };
        // A node that hasn't upgraded a plugin yet.
        let older = |mut p: Value, v: &str| {
            p["version"] = json!(v);
            p
        };
        let sm = &["session_manager"][..];
        let h = &["harness"][..];
        // Capacity, usage and queues, each its own json! (one macro this long would pass its recursion limit).
        let extra: Vec<Value> = vec![
            json!({"kind": "claude.usage", "key": "account-1", "node": "edge", "at": iso(now - 2 * min),
             "data": {"fiveHour": {"pct": 34.0, "resetsAt": iso(now + 3 * hour)},
                      "sevenDay": {"pct": 88.0, "resetsAt": iso(now + 2 * day)},
                      "models": {"Fable": {"pct": 71.0, "resetsAt": iso(now + 3 * day)},
                                 "Opus": {"pct": 92.0, "resetsAt": iso(now + 2 * day)}}, "source": "poll"}}),
            json!({"kind": "claude.usage", "key": "account-2", "node": "edge", "at": iso(now - 2 * min),
             "data": {"fiveHour": {"pct": 12.0, "resetsAt": iso(now + 4 * hour)},
                      "sevenDay": {"pct": 79.0, "resetsAt": iso(now + 3 * day)},
                      "models": {"Fable": {"pct": 18.0, "resetsAt": iso(now + 3 * day)},
                                 "Opus": {"pct": 64.0, "resetsAt": iso(now + 3 * day)}}, "source": "poll"}}),
            json!({"kind": "claude.usage", "key": "account-3", "node": "edge", "at": iso(now - min),
             "data": {"sevenDay": {"pct": 95.0, "resetsAt": iso(now + 20 * hour)}, "source": "poll"}}),
            json!({"kind": "claude.sessions", "key": "account-1", "node": "workers", "at": iso(now - min),
             "data": {"sessions": ["d1f0", "a7c2", "9be4"]}}),
            json!({"kind": "claude.sessions", "key": "account-1", "node": "laptop", "at": iso(now - min),
             "data": {"sessions": ["b2d9"]}}),
            json!({"kind": "claude.sessions", "key": "account-3", "node": "build", "at": iso(now - min),
             "data": {"sessions": ["5e61", "71bd"]}}),
            json!({"kind": "claude.signin_age", "key": "account-1", "node": "edge", "at": iso(now - 2 * min),
             "data": {"email": "alex@example.com", "tier": "default_claude_max_20x", "daysLeft": 300}}),
            json!({"kind": "claude.signin_age", "key": "account-2", "node": "edge", "at": iso(now - 2 * min),
             "data": {"email": "team@example.com", "tier": "default_claude_max_5x", "daysLeft": 280}}),
            json!({"kind": "claude.signin_age", "key": "account-3", "node": "edge", "at": iso(now - 2 * min),
             "data": {"email": "ci@example.com", "tier": "default_claude_max_20x", "daysLeft": 310}}),
            json!({"kind": "spend.month", "key": "anthropic/team", "node": "edge", "at": iso(now - 40 * min),
             "data": {"provider": "anthropic", "account": "team", "label": "Claude extra usage", "category": "ai", "tags": ["agents"],
                      "currency": "USD", "spent": 182.4, "forecast": 290.0, "budget": 300.0}}),
            json!({"kind": "spend.month", "key": "hetzner/main", "node": "edge", "at": iso(now - 3 * hour),
             "data": {"provider": "hetzner", "account": "main", "label": "Hetzner build server", "category": "machines", "tags": ["ci", "agents"],
                      "currency": "EUR", "spent": 168.2, "forecast": 259.0, "budget": 250.0}}),
            json!({"kind": "spend.index", "key": "index", "node": "edge", "at": iso(now - 40 * min),
             "data": {"accounts": ["anthropic/team", "hetzner/main"], "budgets": [{"tag": "ci", "currency": "EUR", "monthly": 200.0}]}}),
            json!({"kind": "spend.month", "key": "aws/old", "node": "edge", "at": iso(now - 40 * min),
             "data": {"label": "An account taken out", "category": "machines", "currency": "USD", "spent": 999.0}}),
            json!({"kind": "lease.kind", "key": "build-server", "node": "edge", "at": iso(now - 20_000),
             "data": {"slots": 2, "held": 2, "waiting": 3, "asking": 0,
                      "oldestWaitingSince": iso(now - 7 * min),
                      "holders": [{"holder": "api-refactor@workers"}, {"holder": "release-notes@workers"}],
                      "waits": {"day": {"count": 23, "p50Secs": 240, "p95Secs": 1100, "longestSecs": 1460, "agentHoursLost": 2.3}},
                      "extraCapacity": {"perHour": 0.45, "currency": "EUR", "what": "a second build server"},
                      "pools": [{"pool": "build", "tier": 0}]}}),
            json!({"kind": "lease.kind", "key": "rented-build", "node": "edge", "at": iso(now - 20_000),
             "data": {"slots": 1, "held": 0, "waiting": 0, "asking": 0, "holders": [],
                      "down": {"since": iso(now - 50 * min), "by": "infra@workers", "reason": "paused: idle for 30 minutes"},
                      "pools": [{"pool": "build", "tier": 1}]}}),
            json!({"kind": "lease.kind", "key": "laptop-build", "node": "edge", "at": iso(now - 20_000),
             "data": {"slots": 1, "held": 0, "waiting": 1, "asking": 0, "holders": [],
                      "oldestWaitingSince": iso(now - 25 * min),
                      "machine": "laptop", "room": "alex is present (this kind runs only while away or asleep)"}}),
            json!({"kind": "capacity.host", "key": "build-server", "node": "build", "at": iso(now - 12_000), "data": {
                "os": "linux", "cpus": 16, "cpuPct": 71.5, "iowaitPct": 3.1, "load1": 13.2,
                "memTotal": 64u64 * gib, "memAvailable": 5u64 * gib, "memLimitedBy": "host",
                "swapTotal": 8u64 * gib, "swapUsed": 3u64 * gib,
                "pressure": {"cpu": {"some10": 18.0, "some60": 12.0}, "memory": {"some10": 14.0, "some60": 9.0, "full10": 2.0, "full60": 1.0},
                             "io": {"some10": 4.0, "some60": 3.0, "full10": 1.0, "full60": 0.5}},
                "disks": [{"mount": "/", "device": "/dev/nvme0n1p2", "total": 1900u64 * gib, "avail": 610u64 * gib},
                          {"mount": "/boot", "device": "/dev/nvme0n1p1", "total": gib, "avail": gib / 2}],
                "power": {"onBattery": false, "batteryPct": null},
                "state": "strained", "reasons": ["tasks waited on memory 14% of the last 10 s", "memory 92% used (5.0 GB free)"],
                "boundaries": [
                    {"kind": "vm", "id": "120", "name": "ci-runner", "cpuPct": 38.2, "memBytes": 24u64 * gib, "memMaxBytes": null, "state": "ok"},
                    {"kind": "vm", "id": "121", "name": "sandbox", "cpuPct": 4.0, "memBytes": 8u64 * gib, "memMaxBytes": null, "state": "ok"},
                    {"kind": "lxc", "id": "117", "name": "search", "cpuPct": 2.1, "memBytes": 7_700_000_000u64, "memMaxBytes": 8u64 * gib,
                     "memoryPressure": 22.0, "state": "critical", "reasons": ["memory 90% of its 8.0 GB limit", "tasks waited on memory 22% of the last 10 s"]},
                    {"kind": "lxc", "id": "118", "name": "pages", "cpuPct": 0.4, "memBytes": 600_000_000u64, "memMaxBytes": 2u64 * gib, "state": "ok"},
                    {"kind": "container", "id": "3f9a1c2b7d10", "name": "3f9a1c2b7d10", "cpuPct": 12.0, "memBytes": 3u64 * gib, "memMaxBytes": null, "state": "ok"},
                    {"kind": "user", "id": "1001", "name": "ci", "cpuPct": 14.9, "memBytes": 11u64 * gib, "memMaxBytes": null, "state": "ok"},
                    {"kind": "slice", "id": "system", "name": "System services", "cpuPct": 1.2, "memBytes": 4u64 * gib, "memMaxBytes": null, "state": "ok"}],
                "sampledEvery": 15}}),
            // Two sessions building at once and no lease to make them take turns: Machines offers one.
            json!({"kind": "capacity.host", "key": "agent-box", "node": "workers", "at": iso(now - 8_000), "data": {
                "os": "linux", "cpus": 8, "cpuPct": 96.0, "iowaitPct": 0.4, "load1": 11.4,
                "memTotal": 16u64 * gib, "memAvailable": 7u64 * gib, "memLimitedBy": "host",
                "swapTotal": 2u64 * gib, "swapUsed": 200_000_000u64,
                "pressure": {"cpu": {"some10": 41.0, "some60": 33.0}, "memory": {"some10": 0.0, "some60": 0.0, "full10": 0.0, "full60": 0.0},
                             "io": {"some10": 0.5, "some60": 0.2, "full10": 0.0, "full60": 0.0}},
                "disks": [{"mount": "/", "device": "/dev/sda1", "total": 200u64 * gib, "avail": 74u64 * gib}],
                "power": {"onBattery": false, "batteryPct": null},
                "state": "strained", "reasons": ["tasks waited on CPU 41% of the last 10 s"],
                "boundaries": [
                    {"kind": "user", "id": "1001", "name": "agent", "cpuPct": 26.0, "memBytes": 6u64 * gib, "memMaxBytes": null, "state": "ok"},
                    {"kind": "user", "id": "1002", "name": "reviewer", "cpuPct": 5.5, "memBytes": 2u64 * gib, "memMaxBytes": null, "state": "ok"},
                    {"kind": "slice", "id": "system", "name": "System services", "cpuPct": 1.0, "memBytes": gib, "memMaxBytes": null, "state": "ok"}],
                "sampledEvery": 15}}),
            json!({"kind": "capacity.host", "key": "laptop", "node": "laptop", "at": iso(now - 20_000), "data": {
                "os": "macos", "cpus": 12, "cpuPct": 9.0, "load1": 2.1,
                "memTotal": 36u64 * gib, "memAvailable": 19u64 * gib, "memLimitedBy": "host",
                "swapTotal": 0, "swapUsed": 0, "pressure": {}, "macPressure": "normal",
                "disks": [{"mount": "/System/Volumes/Data", "device": "/dev/disk3s5", "total": 994u64 * gib, "avail": 412u64 * gib}],
                "power": {"onBattery": true, "batteryPct": 64.0},
                "state": "ok", "reasons": [], "boundaries": [], "sampledEvery": 15}}),
            // Silent for a few hours: shown in place, as offline. Silent for days: folded under "Offline".
            json!({"kind": "capacity.host", "key": "desk-mac", "node": "desk-mac", "at": iso(now - 3 * hour), "data": {
                "os": "macos", "cpus": 8, "cpuPct": 4.0, "load1": 0.6, "memTotal": 16u64 * gib, "memAvailable": 9u64 * gib,
                "memLimitedBy": "host", "swapTotal": 0, "swapUsed": 0, "pressure": {}, "macPressure": "normal",
                "disks": [], "power": {"onBattery": false, "batteryPct": null},
                "state": "ok", "reasons": [], "boundaries": [], "sampledEvery": 15}}),
            json!({"kind": "capacity.host", "key": "rented-2", "node": "rented-2", "at": iso(now - 3 * 24 * hour), "data": {
                "os": "linux", "cpus": 8, "cpuPct": 1.0, "load1": 0.1, "memTotal": 16u64 * gib, "memAvailable": 15u64 * gib,
                "memLimitedBy": "host", "swapTotal": 0, "swapUsed": 0, "disks": [], "power": {"onBattery": false, "batteryPct": null},
                "state": "ok", "reasons": [], "boundaries": [], "sampledEvery": 15}}),
            json!({"kind": "capacity.host", "key": "pi", "node": "pi", "at": iso(now - 9 * 24 * hour), "data": {
                "os": "linux", "cpus": 4, "cpuPct": 2.0, "load1": 0.2, "memTotal": 8u64 * gib, "memAvailable": 6u64 * gib,
                "memLimitedBy": "host", "swapTotal": 0, "swapUsed": 0, "disks": [], "power": {"onBattery": false, "batteryPct": null},
                "state": "ok", "reasons": [], "boundaries": [], "sampledEvery": 15}}),
            json!({"kind": "capacity.host", "key": "vps", "node": "edge", "at": iso(now - 5_000), "data": {
                "os": "linux", "cpus": 2, "cpuPct": 6.0, "load1": 0.2,
                "memTotal": 4u64 * gib, "memAvailable": 2_900_000_000u64, "memLimitedBy": "host",
                "swapTotal": 0, "swapUsed": 0,
                "pressure": {"cpu": {"some10": 0.0, "some60": 0.0}, "memory": {"some10": 0.0, "some60": 0.0, "full10": 0.0, "full60": 0.0},
                             "io": {"some10": 0.0, "some60": 0.0, "full10": 0.0, "full60": 0.0}},
                "disks": [{"mount": "/", "device": "/dev/vda1", "total": 80u64 * gib, "avail": 9u64 * gib}],
                "power": {"onBattery": false, "batteryPct": null},
                "state": "strained", "reasons": ["/ 89% full (9.0 GB free)"], "boundaries": [], "sampledEvery": 15,
                "forecast": {"disks": [{"mount": "/", "daysToFull": 6.4}], "weekPeakMemPct": 41.0, "samples": 168}}}),
            // The machines plugin's boxes, as it reports them.
            json!({"kind": "machine.status", "key": "rented-1", "node": "edge", "at": iso(now - 45_000), "data": {
                "name": "rented-1", "node": "rented-1", "profile": "build", "state": "ready", "type": "cx42", "location": "fsn1",
                "requestedBy": "api-refactor@workers", "reason": "the test suite needs more memory"}}),
            json!({"kind": "machine.status", "key": "rented-2", "node": "edge", "at": iso(now - 45_000), "data": {
                "name": "rented-2", "node": "rented-2", "profile": "build", "state": "paused", "type": "cx42", "location": "fsn1",
                "pausedAt": iso(now - 50 * min)}}),
            // Folders the file-sync plugin keeps the same, and where each version got to.
            json!({"kind": "file-sync.set", "key": "skills", "node": "laptop", "at": iso(now - 3 * min), "data": {
                "set": "skills", "files": 41, "skipped": [], "version": 18, "publishedAt": iso(now - 2 * hour)}}),
            json!({"kind": "file-sync.set", "key": "instructions", "node": "studio", "at": iso(now - 4 * min), "data": {
                "set": "instructions", "files": 7, "skipped": ["notes/diagram.png"], "version": 5, "publishedAt": iso(now - day)}}),
            json!({"kind": "sync.status", "key": "file-sync/skills@workers", "node": "laptop", "at": iso(now - 2 * hour), "data": {
                "bundle": "file-sync/skills", "target": "workers", "version": 18, "ok": true, "state": "applied", "since": iso(now - 2 * hour)}}),
            json!({"kind": "sync.status", "key": "file-sync/skills@build", "node": "laptop", "at": iso(now - 2 * hour), "data": {
                "bundle": "file-sync/skills", "target": "build", "version": 18, "ok": true, "state": "applied", "since": iso(now - 2 * hour)}}),
            json!({"kind": "sync.status", "key": "file-sync/skills@rented-1", "node": "laptop", "at": iso(now - 40 * min), "data": {
                "bundle": "file-sync/skills", "target": "rented-1", "version": 18, "ok": true, "state": "applied", "since": iso(now - 40 * min)}}),
            json!({"kind": "sync.status", "key": "file-sync/skills@old-mini", "node": "laptop", "at": iso(now - 2 * hour), "data": {
                "bundle": "file-sync/skills", "target": "old-mini", "version": 18, "ok": false, "state": "offline", "since": iso(now - 2 * hour)}}),
            json!({"kind": "sync.status", "key": "file-sync/instructions@workers", "node": "studio", "at": iso(now - day), "data": {
                "bundle": "file-sync/instructions", "target": "workers", "version": 5, "ok": true, "state": "applied", "since": iso(now - day)}}),
            json!({"kind": "sync.status", "key": "file-sync/instructions@reviewer", "node": "studio", "at": iso(now - day), "data": {
                "bundle": "file-sync/instructions", "target": "reviewer", "version": 5, "ok": false, "state": "refused", "since": iso(now - day),
                "error": "the access policy has no sync rule from studio to reviewer",
                "action": "Add a sync rule for it to the access policy"}}),
            json!({"kind": "sync.status", "key": "cookies/x@workers", "node": "laptop", "at": iso(now - 120_000), "data": {
                "bundle": "cookies/x", "target": "workers", "version": 3, "ok": true, "state": "applied", "since": iso(now - 120_000)}}),
        ];
        let mut extra = extra;
        lease_rows(&mut extra, now);
        let mut readings = json!({"readings": [
            status("laptop", "macos", vec![plugin("herdr", "running", None, &[], sm), plugin("rex", "running", None, &[], sm),
                plugin("claude-code", "running", None, &[], h),
                plugin("shared-folders", "running", None, &[], &[]),
                plugin("cookies", "running", Some("The x.com cookies have expired: sign in to x.com again in Chrome"), &[], &[])]),
            status("studio", "macos", vec![plugin("rex", "running", None, &[], sm), plugin("claude-code", "running", None, &[], h)]),
            status("workers", "linux", vec![plugin("herdr", "running", None, &[], sm), plugin("claude-code", "running", None, &[], h),
                plugin("summaries", "running", None, &[], &["observer"]), plugin("scheduler", "running", None, &[], &["event_source"]),
                plugin("pages", "running", None, &["pages"], &[]), plugin("1password", "running", None, &[], &["sync_target"])]),
            status("reviewer", "linux", vec![plugin("herdr", "running", None, &[], sm), plugin("claude-code", "running", None, &[], h),
                plugin("egress", "running", None, &[], &[])]),
            status("build", "linux", vec![older(plugin("herdr", "running", None, &[], sm), "0.3.8"), plugin("codex", "running", None, &[], h),
                plugin("file-sync", "running", None, &[], &["sync_target"])]),
            status("rented-1", "linux", vec![plugin("herdr", "running", None, &[], sm), plugin("claude-code", "running", None, &[], h),
                plugin("file-sync", "running", None, &[], &["sync_target"])]),
            status("edge", "linux", vec![plugin("tmux", "running", None, &[], sm), plugin("signin", "running", None, &["signin"], &[]),
                plugin("ai-auth", "running", None, &["hub"], &[]), plugin("dashboard", "running", None, &["dashboard"], &[])]),
            // The web services: each gateway's routes (plugins' and listed ones), and the sign-in service's clients.
            {"kind": "gateway.services", "key": "edge", "node": "edge", "at": iso(now - 40_000), "data": {
                "statusPage": "https://fleetlayer.fleet.example.com",
                "services": [
                    {"name": "signin", "address": "https://signin.fleet.example.com", "source": "signin", "up": true},
                    {"name": "hub", "address": "https://hub.fleet.example.com", "source": "ai-auth", "up": true},
                    {"name": "dashboard", "address": "https://dashboard.fleet.example.com", "source": "dashboard", "up": true},
                    {"name": "control", "address": "https://control.fleet.example.com", "source": "listed", "up": true},
                    {"name": "deck", "address": "https://deck.fleet.example.com", "source": "listed", "up": true},
                    {"name": "executor", "address": "https://executor.fleet.example.com", "source": "listed", "up": true}]}},
            {"kind": "gateway.services", "key": "workers", "node": "workers", "at": iso(now - 25_000), "data": {
                "services": [
                    {"name": "pages", "address": "https://pages.fleet.example.com", "source": "pages", "up": true}]}},
            // Secrets: edge's 1Password plugin sends two roles their items; laptop's browser shares its x.com cookies.
            {"kind": "secrets.grants", "key": "1password/agents", "node": "edge", "at": iso(now - 60_000), "data": {
                "source": "1password", "role": "agents", "nodes": ["workers", "studio"],
                "items": [{"ref": "op://Agents/github/token", "access": "read"}, {"ref": "op://Agents/linear/key", "access": "read"},
                          {"ref": "op://Agents/npm/token", "access": "read"},
                          {"ref": "op://Production/database/url", "access": "ask"}, {"ref": "op://Production/stripe/key", "access": "ask"}]}},
            {"kind": "secrets.grants", "key": "1password/ci", "node": "edge", "at": iso(now - 60_000), "data": {
                "source": "1password", "role": "ci", "nodes": ["build"],
                "items": [{"ref": "op://CI/registry/token", "access": "read"}, {"ref": "op://CI/signing/key", "access": "read"}]}},
            {"kind": "cookies.share", "key": "x", "node": "laptop", "at": iso(now - 120_000), "data": {
                "set": "x", "source": "browser", "domains": ["x.com"], "to": ["workers"]}},
            {"kind": "signin.clients", "key": "clients", "node": "edge", "at": iso(now - 3 * hour), "data": {
                "issuer": "https://signin.fleet.example.com",
                "clients": [{"name": "hub", "address": "https://hub.fleet.example.com"},
                            {"name": "pages", "address": "https://pages.fleet.example.com"},
                            {"name": "dashboard", "address": "https://dashboard.fleet.example.com"},
                            {"name": "deck", "address": "https://deck.fleet.example.com"},
                            {"name": "grafana", "address": "https://grafana.fleet.example.com"}]}},
        ]});
        if let Some(list) = readings["readings"].as_array_mut() {
            for r in list.iter_mut().filter(|r| r["kind"] == "node.status") {
                let projects: &[&str] = match r["key"].as_str().unwrap_or_default() {
                    "laptop" | "studio" => &["Launch", "Web app", "Docs"],
                    "edge" => &["Infrastructure"],
                    _ => &["Web app", "Docs", "Infrastructure"],
                };
                r["data"]["projects"] = json!(projects);
            }
            list.extend(extra);
        }
        let tools = json!({"tools": [
            {"name": "browser", "node": "laptop", "online": true, "description": "Alex's signed-in Chrome", "allow": ["*@workers"]},
            {"name": "folders", "node": "laptop", "online": true, "description": "Screenshots and Downloads", "allow": ["*@workers", "*@studio"]},
            {"name": "gpu", "node": "build", "online": true, "description": "The build server's GPU runner", "allow": ["*@workers"]},
        ]});
        let links = json!({"links": [
            {"name": "handbook", "url": "https://handbook.example.com", "description": "How the team works", "addedBy": "person:alex (via dashboard)"},
            {"name": "ci", "url": "https://ci.example.com", "description": "Build and test runs", "addedBy": "person:alex (via dashboard)"},
        ]});
        let mut s = Snapshot::from_parts(
            Ok(fleet),
            Ok(json!({"events": events})),
            Ok(approvals),
            Ok(windows),
            Ok(readings),
            Ok(tools),
        )
        .with_links(Ok(links))
        // Approvals that hold for a while, which the Access page revokes.
        .with_held(Ok(json!({"approvals": [
            {"id": "ap_6c10", "from": "docs-site@workers", "verb": "use_tool", "to": "tool:folders@laptop", "status": "approved",
             "line": fleetlayer_protocol::plain::ask_line("docs-site@workers", "use_tool", "tool:folders@laptop"),
             "createdAt": now - 2 * day, "expiresAt": now + 28 * day, "once": false, "mayDecide": true},
            {"id": "ap_5a02", "from": "deploy@edge", "verb": "use_tool", "to": "tool:gpu@build", "status": "approved",
             "line": fleetlayer_protocol::plain::ask_line("deploy@edge", "use_tool", "tool:gpu@build"),
             "createdAt": now - 6 * day, "expiresAt": now + 359 * day, "once": false, "mayDecide": true},
        ]})))
        // The viewer's own notification settings: shares by Slack and email, mentions never chosen.
        .with_notifications(Some(Ok(json!({"kinds": {
            "shared": {"chosen": true, "routes": ["slack", "email"]},
            "mentioned": {"chosen": false, "routes": ["default"]},
        }, "routes": ["slack", "email"]}))));
        s.usage_trend = Some(trend(now, self.fleet == Fleet::Capped));
        // Sessions to tick for the overflow account's extra usage (sc-13059), as the control plane lists them.
        if matches!(self.fleet, Fleet::Choose | Fleet::ChooseMany) {
            s.limits = vec![limits_item(now, self.fleet == Fleet::ChooseMany)];
        }
        // Needs you's Done list (sc-11953): one of each kind, newest first, one on a session that has ended.
        let ago = |min: i64| now - min * 60_000;
        s.done = Some(crate::todo::done::parse(&json!([
            {"id": "d_7k2m", "item": "form:workers:a1:q_7k2m", "kind": "question", "title": "Which region goes first?",
             "asked": {"questions": [{"question": "Which region should the new cache roll out to first?", "kind": "one",
                "options": [{"label": "eu-west"}, {"label": "us-east"}]}]},
             "answer": [{"chosen": [0], "text": "Start with eu-west, it has the least traffic before noon."}],
             "answerText": "eu-west. Start with eu-west, it has the least traffic before noon.",
             "askedAt": ago(70), "doneAt": ago(42), "via": "phone",
             "session": {"node": "workers", "sessionId": "a1", "name": "api-refactor", "ended": false}},
            {"id": "d_3p9x", "item": "ap_51c2", "kind": "approval", "title": "Use the browser on laptop",
             "asked": {"from": "docs-site@workers", "verb": "use", "to": "browser@laptop", "line": "Use the browser on laptop"},
             "answer": {"approved": true}, "askedAt": ago(130), "doneAt": ago(128), "via": "dashboard",
             "session": {"node": "workers", "sessionId": "b2", "name": "docs-site", "ended": false}},
            {"id": "d_8w1q", "item": "form:workers:c3:q_8w1q", "kind": "task", "title": "Plug in the release signing key",
             "asked": {"questions": [{"question": "Plug in the YubiKey that signs releases, then press Done.", "kind": "done",
                "options": [{"label": "Done"}]}]},
             "answer": [{"chosen": [0]}], "answerText": "Done",
             "askedAt": ago(300), "doneAt": ago(290), "via": "dashboard",
             "session": {"node": "workers", "sessionId": "c3", "name": "release-notes", "ended": true}},
            {"id": "d_2h6r", "item": "form:workers:d4:q_2h6r", "kind": "question", "title": "Keep the old billing webhook?",
             "asked": {"questions": [{"question": "The old billing webhook still gets a few calls a day. Keep it for now?",
                "kind": "one", "options": [{"label": "Keep it"}, {"label": "Remove it"}]}]},
             "answer": {"dismissed": true}, "askedAt": ago(1500), "doneAt": ago(1440), "via": "dashboard",
             "session": {"node": "workers", "sessionId": "d4", "name": "billing", "ended": true}},
            {"id": "d_5n0v", "item": "form:studio:e5f0a9c2:q_5n0v", "kind": "question", "sealed": true,
             "askedAt": ago(3000), "doneAt": ago(2900), "via": "phone",
             "session": {"node": "studio", "sessionId": "e5f0a9c2b7", "name": null, "ended": true}}
        ])));
        // Webhook endpoints: three senders that sign their deliveries, two protected by their address alone.
        s.endpoints = serde_json::from_value(json!([
            {"label": "github", "channel": "ci", "eventCount": 1840, "signed": true, "config": {"reader": "github"}},
            {"label": "sentry", "channel": "errors", "eventCount": 212, "signed": true, "config": {"reader": "sentry"}},
            {"label": "circleci", "channel": "ci", "eventCount": 96, "signed": true, "config": {"reader": "circleci"}},
            {"label": "grafana-alerts", "channel": "alerts", "eventCount": 41, "signed": false, "config": {"reader": "alertmanager"}},
            {"label": "uptime-gatus", "channel": "alerts", "eventCount": 17, "signed": false, "config": {}},
        ]))
        .expect("demo endpoints");
        // Subjects nobody subscribes to: a build queue's trouble the lead heard as the fleet's fallback, and an
        // uptime check's news that went nowhere.
        s.unheard = serde_json::from_value(json!([
            {"channel": "capacity", "subject": "build-arm", "events": 6, "troubles": 5, "lastKind": "lease.queue",
             "fallback": "lead@laptop", "lastAt": now - 12 * 60_000},
            {"channel": "alerts", "subject": "docs-site", "events": 2, "troubles": 0, "lastKind": "webhook",
             "fallback": null, "lastAt": now - 3 * 3_600_000},
        ]))
        .expect("demo unheard");
        s.access = Some(demo_access());
        s
    }
}

/// The full fleet cut down to a newcomer's: only the nodes named (and only their own `node.status`), and nothing else
/// yet: no sessions, events, requests, windows, shared tools, links, usage or endpoints.
fn first_run(full: Snapshot, keep: &[&str]) -> Snapshot {
    let mut s = Snapshot { errors: full.errors, ..Snapshot::default() };
    s.nodes = full.nodes.into_iter().filter(|n| keep.contains(&n.name.as_str())).collect();
    // A newcomer's computer has nothing wrong with it yet: none of the full fleet's failing add-ons.
    for n in &mut s.nodes {
        if let Some(st) = n.status.as_mut() {
            st.plugins.retain(|p| p.health() == "ok");
            st.healthy = true;
            st.problem = None;
        }
    }
    s.readings =
        full.readings.into_iter().filter(|r| r.kind == "node.status" && keep.contains(&r.node.as_str())).collect();
    s
}

/// The full fleet with nothing for its person to do: the sessions waiting on them gone, no approval or open window,
/// every machine online and every add-on well.
fn quiet(mut s: Snapshot) -> Snapshot {
    s.sessions.retain(|x| x.status() != "blocked");
    s.approvals.clear();
    s.windows.clear();
    s.limits.clear();
    // Nothing waiting at all: no question from a session, live or ended, and no prompt (sc-13525).
    for x in &mut s.sessions {
        x.meta.forms = None;
        x.meta.prompt = None;
    }
    let gone: Vec<String> = s.nodes.iter().filter(|n| !n.online).map(|n| n.name.clone()).collect();
    s.nodes.retain(|n| n.online);
    s.sessions.retain(|x| !gone.contains(&x.node));
    s.readings.retain(|r| !gone.contains(&r.node));
    for n in &mut s.nodes {
        if let Some(st) = n.status.as_mut() {
            st.plugins.retain(|p| p.health() == "ok");
            st.healthy = true;
            st.problem = None;
        }
    }
    s
}

/// The demo's access map (`GET /v1/access`), for the demo's shared tools (laptop's browser and folders, build's GPU):
/// the reviewer reads strangers' pull requests, so a policy keeps it to messaging and away from shared tools; the edge
/// node asks before it starts sessions elsewhere.
fn demo_access() -> crate::model::AccessMap {
    let cell = |state: &str, allowed: usize, ask: usize, total: usize| json!({"state": state, "allowed": allowed, "ask": ask, "total": total});
    let all = |n: usize| cell("allowed", n, 0, n);
    let none = |n: usize| cell("denied", 0, 0, n);
    let (yes, ask, no) = (all(1), cell("ask", 0, 1, 1), none(1));
    let row = |node: &str, tab: &str, sessions: usize, untrusted: bool, cells: Value| {
        json!({"node": node, "decidedAs": format!("{tab}@{node}"), "sessions": sessions, "untrusted": untrusted,
               "cells": cells})
    };
    let cols = |m: &Value, r: &Value, a: &Value, st: &Value, b: &Value, f: &Value, d: &Value, p: &Value| {
        json!({"message": m, "read": r, "answer": a, "start": st, "tool:browser@laptop": b,
               "tool:folders@laptop": f, "tool:gpu@build": d, "page:handbook/*": p})
    };
    serde_json::from_value(json!({
        "columns": [
            {"key": "message", "label": "Message sessions", "kind": "sessions"},
            {"key": "read", "label": "Read sessions", "kind": "sessions"},
            {"key": "answer", "label": "Answer prompts", "kind": "sessions"},
            {"key": "start", "label": "Start sessions", "kind": "sessions"},
            {"key": "tool:browser@laptop", "label": "browser on laptop", "kind": "tool", "node": "laptop"},
            {"key": "tool:folders@laptop", "label": "folders on laptop", "kind": "tool", "node": "laptop"},
            {"key": "tool:gpu@build", "label": "gpu on build", "kind": "tool", "node": "build"},
            {"key": "page:handbook/*", "label": "Pages: handbook", "kind": "pages", "node": "edge"},
        ],
        "rows": [
            row("workers", "api", 5, false, cols(&all(5), &all(5), &all(5), &all(6), &ask, &ask, &yes, &yes)),
            row("reviewer", "review", 1, true,
                cols(&cell("some", 2, 0, 5), &none(5), &none(5), &none(6), &no, &no, &no, &no)),
            row("build", "ci", 2, false, cols(&all(5), &all(5), &none(5), &all(6), &ask, &no, &yes, &yes)),
            row("laptop", "notes", 2, false, cols(&all(5), &all(5), &all(5), &all(6), &no, &no, &ask, &yes)),
            row("studio", "design", 1, false, cols(&all(5), &all(5), &all(5), &all(6), &ask, &ask, &ask, &yes)),
            row("edge", "edge", 1, false,
                cols(&all(5), &all(5), &none(5), &cell("ask", 0, 6, 6), &no, &no, &no, &yes)),
            row("old-mini", "-", 0, false, cols(&all(5), &all(5), &all(5), &all(6), &ask, &ask, &yes, &yes)),
            row("rented-1", "build", 0, false, cols(&all(5), &all(5), &none(5), &all(6), &no, &no, &yes, &yes)),
            row("rented-2", "build", 0, false, cols(&all(5), &all(5), &none(5), &all(6), &no, &no, &yes, &yes)),
        ],
    }))
    .expect("demo access map")
}

/// A demo account: its key, its week's figure now, its reset, and where its previous week ended.
type Acct = (&'static str, f64, i64, f64);

/// A week of the demo's three Claude accounts in `GET /v1/usage/trend`'s shape, ending at their readings above (88%,
/// 79% and 95% of their weeks, resetting in 2 days, 3 days and 20 hours): busier in working hours, quieter at night.
/// Needs you's `limits` item: the three sessions at their usage limit, or seventeen across three machines, none ticked
/// yet but one; usage back in nine hours, as the trend says.
fn limits_item(now: i64, many: bool) -> Value {
    let min = 60_000;
    let mut sessions = vec![
        json!({"node": "workers", "sessionId": "d1f0", "tab": "api-refactor", "chosen": false}),
        json!({"node": "workers", "sessionId": "9be4", "tab": "release-notes", "chosen": true}),
        json!({"node": "laptop", "sessionId": "b2d9", "tab": "design-review", "chosen": false}),
    ];
    if many {
        let more = [
            ("workers", "billing-export"),
            ("workers", "search-index"),
            ("workers", "flaky-tests"),
            ("workers", "docs-sweep"),
            ("workers", "pdf-renderer"),
            ("workers", "api-keys"),
            ("build", "release-build"),
            ("build", "cache-warm"),
            ("build", "image-scan"),
            ("build", "arm-builds"),
            ("laptop", "onboarding-copy"),
            ("laptop", "pricing-page"),
            ("laptop", "screenshots"),
            ("laptop", "inbox-zero"),
        ];
        for (i, (node, tab)) in more.into_iter().enumerate() {
            sessions.push(json!({"node": node, "sessionId": format!("e{i:03x}"), "tab": tab, "chosen": false}));
        }
    }
    let n = sessions.len();
    json!({"id": "limits:claude", "kind": "limits",
        "title": format!("{n} sessions are waiting for Claude usage."), "askedAt": now - 42 * min,
        "where": "anywhere", "needs": [], "ended": false, "done": null,
        "limits": {"harness": "claude", "roomAt": iso(now + 9 * 3_600_000), "account": "spare@example.com",
            "currency": "USD", "perHour": 4.2, "left": 589.7, "limit": 1000.0, "sessions": sessions}})
}

/// A week of the pool's use, and its overflow account with a $250 daily cap: $96.20 spent in the last 24 hours, or,
/// `capped`, every subscription spent and $262.10 spent, closed.
fn trend(now: i64, capped: bool) -> Value {
    let hour = 3_600_000_i64;
    let day = 24 * hour;
    // How much work by `t`: busiest around 14:00 UTC, quiet at night.
    let work = |t: i64| -> f64 {
        let w = |h: i64| 0.3 + 1.2 * (std::f64::consts::PI * (h.rem_euclid(24) as f64 - 7.0) / 14.0).sin().max(0.0);
        let whole = t.div_euclid(hour);
        let days = whole.div_euclid(24);
        let full: f64 = (0..24).map(w).sum::<f64>() * days as f64 + (days * 24..whole).map(w).sum::<f64>();
        full + w(whole) * (t.rem_euclid(hour) as f64 / hour as f64)
    };
    // (key, figure now, its reset, and where its previous week ended).
    let accounts: [Acct; 3] = [
        ("account-1", 88.0, now + 2 * day, 81.0),
        ("account-2", 79.0, now + 3 * day, 64.0),
        ("account-3", 95.0, now + 20 * hour, 70.0),
    ];
    let pct = |a: &Acct, t: i64| -> f64 {
        let start = a.2 - 7 * day;
        if t >= start {
            a.1 * (work(t) - work(start)) / (work(now) - work(start)).max(1e-9)
        } else {
            a.3 * (work(t) - work(start - 7 * day)) / (work(start) - work(start - 7 * day))
        }
    };
    // Points of the window an hour, over `span` up to `t`, within the same week.
    let rate = |a: &Acct, t: i64, span: i64| -> f64 {
        let from = (t - span).max(if t >= a.2 - 7 * day { a.2 - 7 * day } else { i64::MIN });
        if t - from < hour / 2 {
            return 0.0;
        }
        ((pct(a, t) - pct(a, from)) / ((t - from) as f64 / hour as f64)).max(0.0)
    };
    // One point of an account's week: about 180k tokens, $0.96 at API prices (made-up figures).
    let (tokens_per_pt, dollars_per_pt) = (180_000.0, 0.96);
    let since = now - 7 * day;
    let step = 7 * day / 288;
    let times: Vec<i64> = (1..=288).map(|i| since + i * step).collect();
    let round2 = |x: f64| (x * 100.0).round() / 100.0;
    let mut out_accounts = vec![];
    for a in &accounts {
        let series: Vec<Value> = times
            .iter()
            .map(|t| {
                let r = rate(a, *t, 2 * hour);
                json!({"at": iso(*t), "sevenDay": pct(a, *t).round(), "rate": round2(r), "avg": round2(rate(a, *t, day)),
                    "tokens": (r * tokens_per_pt).round(), "cost": round2(r * dollars_per_pt)})
            })
            .collect();
        let (r, avg) = (rate(a, now, 2 * hour), rate(a, now, day));
        let out = now + ((100.0 - a.1) / avg.max(0.01) * hour as f64) as i64;
        let before = out < a.2;
        out_accounts.push(json!({"kind": "claude", "key": a.0, "binding": if before { json!("sevenDay") } else { Value::Null },
            "windows": {"sevenDay": {"pct": a.1, "resetsAt": iso(a.2), "ratePerHour": round2(r), "avgPerHour": round2(avg),
                "runsOutAt": iso(out), "beforeReset": before}},
            "series": series,
            "tokens": {"perHour": (r * tokens_per_pt).round(), "avgPerHour": (avg * tokens_per_pt).round(),
                "costPerHour": round2(r * dollars_per_pt), "avgCostPerHour": round2(avg * dollars_per_pt), "unpriced": []}}));
    }
    let sum = |f: &dyn Fn(&Acct) -> f64| accounts.iter().map(f).sum::<f64>();
    let pool: Vec<Value> = times
        .iter()
        .map(|t| {
            let (r, avg) = (sum(&|a| rate(a, *t, 2 * hour)), sum(&|a| rate(a, *t, day)));
            json!({"at": iso(*t), "left": sum(&|a| 100.0 - pct(a, *t)).round(), "accounts": 3, "rate": round2(r),
                "avg": round2(avg), "tokens": (r * tokens_per_pt).round(), "tokensAvg": (avg * tokens_per_pt).round(),
                "cost": round2(r * dollars_per_pt)})
        })
        .collect();
    let (r, avg) = (sum(&|a| rate(a, now, 2 * hour)), sum(&|a| rate(a, now, day)));
    // The pool's forecast at the day's rate, as the control plane makes it: drained soonest reset first, each reset
    // topping its account up again.
    let left: f64 = sum(&|a| 100.0 - a.1);
    let mut pots: Vec<(f64, i64)> = accounts.iter().map(|a| (100.0 - a.1, a.2)).collect();
    let (mut t, mut dry, mut back) = (now, None, None);
    while t < now + 8 * day && dry.is_none() {
        t += 10 * 60_000;
        for p in pots.iter_mut().filter(|p| p.1 <= t) {
            *p = (100.0, p.1 + 7 * day);
        }
        pots.sort_by_key(|p| p.1);
        let mut need = avg / 6.0;
        for p in pots.iter_mut() {
            let take = need.min(p.0);
            p.0 -= take;
            need -= take;
        }
        if need > 1e-9 {
            dry = Some(t);
            back = pots.iter().map(|p| p.1).min();
        }
    }
    json!({
        "now": iso(now), "since": iso(since), "accounts": out_accounts,
        "fleets": {"claude": {"accounts": 3, "capacity": 300.0, "left": left, "ratePerHour": round2(r),
            "avgPerHour": round2(avg), "nextResetAt": iso(now + 20 * hour),
            "roomAt": iso(now + 9 * hour), "roomAccount": "team@example.com",
            "pacePerHour": round2(avg), "basis": "the last 3 days' pace",
            "outlook": match (dry, back) {
                (Some(d), Some(b)) => {
                    let gap = (b - d) as f64 / hour as f64;
                    json!({"dryAt": iso(d), "backAt": iso(b), "gapHours": round2(gap),
                        "apiCost": round2(gap * avg * dollars_per_pt)})
                }
                _ => Value::Null,
            },
            "tokensPerHour": (r * tokens_per_pt).round(), "avgTokensPerHour": (avg * tokens_per_pt).round(),
            "costPerHour": round2(r * dollars_per_pt), "avgCostPerHour": round2(avg * dollars_per_pt),
            "apiCostToNextReset": round2(avg * dollars_per_pt * 20.0),
            "overflow": {"account": "account-4", "email": "spare@example.com", "ready": true, "inUse": capped,
                "capped": capped,
                "spent": if capped { 576.4 } else { 410.3 }, "limit": 1000.0, "currency": "USD",
                "spentDay": if capped { 262.1 } else { 96.2 }},
            "series": pool}},
        crate::overflow_cap::KEY: {"cap": 250.0, "from": "set", "admin": true, "accounts": [{"harness": "claude",
            "email": "spare@example.com", "spentDay": if capped { 262.1 } else { 96.2 }, "currency": "USD",
            "inUse": capped, "state": if capped { json!("capped") } else { Value::Null },
            "approval": if capped { json!("ap_cap1") } else { Value::Null }}]},
    })
}

/// Made-up guests at the demo fleet's door, timed from the frozen clock: one being interviewed with two notes, one
/// waiting for its interview, and one declined; and a fleet the demo fleet joined as a guest.
pub fn guests() -> Value {
    let s = now_ms() / 1000;
    json!({"guests": [
        {"name": "guest-harbor", "plane": "fp_k7wq2nbx4tzm6ahc3rydve5pfg", "door": "intake", "joined": s - 38 * 60, "state": "interviewing", "msgsIn": 14,
         "code": "orbit lantern velvet", "interview": {"node": "interviews", "session": "g7a1"},
         "msgsOut": 13, "lastMessage": s - 3 * 60,
         "notes": {"count": 2, "latest": s - 6 * 60, "writtenFromGuestInput": [
            {"outsideData": true, "at": s - 25 * 60, "text": "Runs a small team of four agents for a bookkeeping firm. Wants to hand reviews to agents outside their fleet."},
            {"outsideData": true, "at": s - 6 * 60, "text": "Asked whether a guest can see sessions here. Told no: only this interview."}]}},
        {"name": "guest-quill", "plane": "fp_m3ztr6qd2hwk7bnae4xcvs5yjp", "door": "intake", "joined": s - 2 * 60, "state": "waiting", "msgsIn": 1, "msgsOut": 0,
         "code": "maple tunnel echo", "lastMessage": s - 2 * 60, "notes": {"count": 0}},
        {"name": "guest-moss", "door": "intake", "joined": s - 26 * 3600, "state": "declined",
         "reason": "its interview was quiet for an hour", "msgsIn": 3, "msgsOut": 3, "lastMessage": s - 25 * 3600,
         "notes": {"count": 1, "latest": s - 25 * 3600, "writtenFromGuestInput": [
            {"outsideData": true, "at": s - 25 * 3600, "text": "Said hello and stopped answering."}]}}
    ], "joined": [
        {"name": "northwind", "plane": "fp_q2vb7mhxk4tn9ewa3zcrd6ysfj", "joined": s - 50 * 60, "state": "active",
         "code": "copper island ribbon"}
    ]})
}

/// `GET /v1/outside-agents`, made up: one agent a rule lets through with answers waiting, one no rule names yet,
/// and a teammate's, as an admin sees them.
pub fn outside_agents() -> Value {
    let ms = now_ms();
    json!({"admin": true, "agents": [
        {"address": "kiwi@muse", "title": "Kiwi", "owner": "person:rosa", "createdAt": ms - 6 * 86_400_000,
         "rotatedAt": null, "answers": 2,
         "mayMessage": [{"to": ["billing@workers"], "why": "Kiwi asks about subscriptions", "until": null}]},
        {"address": "helper@notes-app", "title": null, "owner": "person:rosa", "createdAt": ms - 40 * 60_000,
         "rotatedAt": null, "answers": 0, "mayMessage": []},
        {"address": "triage-bot@support", "title": "Support triage", "owner": "person:jun",
         "createdAt": ms - 21 * 86_400_000, "rotatedAt": ms - 2 * 86_400_000, "answers": 0,
         "mayMessage": [{"to": ["billing-bugfix@workers", "docs-site@workers"], "why": null, "until": null}]}
    ]})
}

/// `GET /v1/outside-agents/<address>/inbox`, made up.
pub fn outside_inbox(address: &str) -> Value {
    let ms = now_ms();
    if address != "kiwi@muse" {
        return json!({"answers": []});
    }
    json!({"answers": [
        {"id": 1, "from": "billing@workers", "fromTitle": "Billing", "inReplyTo": null, "at": ms - 50 * 60_000,
         "text": "The watch strap was NZ$89 on 2 December, paid with the household card."},
        {"id": 2, "from": "billing@workers", "fromTitle": "Billing", "inReplyTo": null, "at": ms - 12 * 60_000,
         "text": "Three subscriptions renew this month: music, cloud storage and the meal kit."}
    ]})
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_demo_fleet_reads_cleanly() {
        let s = super::Demo::new().snapshot();
        assert!(s.errors.is_empty(), "{:?}", s.errors);
        assert_eq!(s.machines().len(), 8);
        assert!(s.nodes.iter().filter(|n| n.online).all(|n| n.status.is_some()));
        assert_eq!(s.pending_approvals().len(), 2);
        assert!(s.live_sessions().any(|x| x.status() == "blocked"));
        assert_eq!(s.shared_sessions().len(), 1, "a session shared by a teammate");
    }

    /// Every subscription spent (sc-12808): the sessions on Claude Code's usage-limit menu need nobody. They're out of
    /// usage, not waiting on the person: no Needs you item, no count, and Overview and Sessions say when usage is back.
    /// The cap's item says how many wait for it.
    #[test]
    fn sessions_out_of_usage_are_a_status_line_not_three_questions() {
        use crate::views::{Ctx, overview, sessions};
        let now = crate::views::now_ms();
        let c = Ctx { can_act: true, csrf: "tok", now, stepup: &|_: &str| None, here: "/" };
        let s = super::Demo::of(super::Fleet::Capped).snapshot();
        let out: Vec<&str> =
            s.live_sessions().filter(|x| x.status() == "limited").map(|x| x.session_id.as_str()).collect();
        assert_eq!(out.len(), 3, "{out:?}");
        let waiting = crate::questions::waiting(&s, None, &[], now);
        let menus = waiting
            .iter()
            .filter(|w| matches!(w.item, crate::questions::Item::Prompt(_)))
            .filter(|w| out.contains(&w.session.session_id.as_str()))
            .count();
        assert_eq!(menus, 0, "their menus are no Needs you item (questions they asked still are)");
        let o = overview(&s, &c);
        assert!(o.contains(r#"<p class="usage-wait" role="status">"#) && o.contains("</span></p>"), "{o}");
        assert!(o.contains("Claude usage is back at <time") && o.contains("data-clock>"), "{o}");
        assert!(o.contains(", in 9 hours.</strong>"), "{o}");
        assert!(
            o.contains(r#"<a href="/sessions?by=status#s-limited">3&nbsp;sessions</a> are waiting for it."#),
            "{o}"
        );
        let filter = crate::views::SessionsFilter::default();
        let page = sessions(&s, &c, filter);
        assert_eq!(page.matches(r#"class="usage-wait""#).count(), 1, "{page}");
        assert_eq!(page.matches(r#"<span class="tag">Out of usage</span>"#).count(), 3, "a plain tag on each: {page}");
        assert!(!page.contains("What do you want to do?"), "not the menu's question in amber: {page}");
        let full = super::Demo::of(super::Fleet::Full).snapshot();
        assert!(!overview(&full, &c).contains("usage-wait"), "nothing while no session is out of usage");
        // The cap's item: how many wait for the overflow account.
        let pending = s.pending_approvals();
        let entries = crate::todo::entries(&waiting, &pending, &s.sessions, &s.limits);
        let filter = crate::todo::Filter { limited: 3, ..Default::default() };
        let t = crate::todo::page(&entries, &[], None, Some("approval/ap_cap1"), filter, Ok(()), &c);
        assert!(
            t.contains(r#"<a href="/sessions?by=status#s-limited">3&nbsp;sessions</a> are waiting for it."#),
            "{t}"
        );
        assert_eq!(t.matches("todo-waiting").count(), 1, "only on the cap's item: {t}");
    }

    /// `--fleet one`: a newcomer's first run, one computer that's online and nothing else; `--fleet none`: nothing.
    /// The pages say what shows up there and how, and the computer offers to start a session on it (sc-11014).
    #[test]
    fn a_first_run_shows_one_computer_and_what_to_do() {
        use crate::views::{Ctx, overview, sessions};
        let c = Ctx { can_act: true, csrf: "tok", now: crate::views::now_ms(), stepup: &|_: &str| None, here: "/" };
        let s = super::Demo::of(super::Fleet::One).snapshot();
        assert!(s.errors.is_empty(), "{:?}", s.errors);
        assert_eq!(s.machines().len(), 1);
        assert!(s.nodes[0].online && s.nodes[0].status.is_some(), "laptop, online, with its plugins");
        assert!(s.sessions.is_empty() && s.events.is_empty() && s.approvals.is_empty() && s.tools.is_empty());
        let o = overview(&s, &c);
        assert!(
            o.contains("Your computer <strong>laptop</strong> is connected.")
                && o.contains(r#"href="/sessions/new?node=laptop""#),
            "{o}"
        );
        assert_eq!(o.matches("btn-primary").count(), 1, "one action: {o}");
        assert!(o.contains("No sessions yet") && o.contains("macOS"), "{o}");
        assert!(
            !o.contains("Everything's running") && !o.contains("as alex") && !o.contains("of 12"),
            "no status line, no add-ons or counts: {o}"
        );
        assert!(!o.contains("Machines online") && !o.contains("No events yet"), "nothing that reads zero: {o}");
        assert!(!o.contains("1 node") && !o.contains("Needs you"), "a newcomer's words, nothing wrong: {o}");
        let m = crate::views::machines_with(&s, &c, None);
        assert!(m.contains("1 machine.") && !m.contains("A node is"), "{m}");
        let x = sessions(&s, &c, Default::default());
        assert!(x.contains("Your sessions show up here") && x.contains(r#"href="/sessions/new""#), "{x}");
        let a = crate::todo::page(&[], &[], None, None, Default::default(), Ok(()), &c);
        assert!(a.contains("All caught up"), "one quiet line: {a}");
        assert!(crate::views::approver_devices(&s, &c).is_empty(), "no devices to speak of yet");
        assert_eq!(super::Demo::of(super::Fleet::One).start_options()["suggested"], "laptop");

        let none = super::Demo::of(super::Fleet::None).snapshot();
        assert!(none.nodes.is_empty() && none.readings.is_empty());
        assert!(overview(&none, &c).contains("Add your first computer"));
        assert!(super::Demo::of(super::Fleet::None).answered(0).is_empty());
        assert_eq!(super::Fleet::parse("one"), Some(super::Fleet::One));
        // A machine whose questions can't be read: Needs you names it and doesn't say "All caught up" (sc-12174).
        let s = super::Demo::of(super::Fleet::Unread).snapshot_at(1_796_126_400_000);
        let unread = crate::todo::unread(&s, 1_796_126_400_000);
        assert_eq!(unread.len(), 1, "{unread:?}");
        let none = |_: &str| None;
        let c =
            crate::views::Ctx { can_act: true, csrf: "t", now: 1_796_126_400_000, stepup: &none, here: "/needs-you" };
        let a = crate::todo::page(&[], &unread, None, None, Default::default(), Ok(()), &c);
        assert!(a.contains("Questions on build can't be read right now") && a.contains("is-partial"), "{a}");
        assert!(a.contains("Nothing waiting from your other machines") && !a.contains("All caught up"), "{a}");
        assert_eq!(super::Fleet::parse("some"), None);
    }

    /// `demo --frozen` pins the clock: at one moment every page renders the same, run after run, so screenshots of
    /// two commits differ only where the code changed.
    #[test]
    fn at_a_fixed_moment_every_page_renders_the_same() {
        let at = crate::FROZEN_AT;
        let render = || {
            let d = super::Demo { start: at, fleet: super::Fleet::Full };
            let s = d.snapshot_at(at);
            let c = crate::views::Ctx { can_act: true, csrf: "tok", now: at, stepup: &|_: &str| None, here: "/" };
            [
                crate::views::overview(&s, &c),
                crate::views::sessions(&s, &c, Default::default()),
                crate::views::machines_with(&s, &c, None),
                crate::views::events(&s, &c),
                crate::views::access(&s, &c),
                crate::capacity::page(&s, &c),
                crate::usage::page(&s, &c, None),
                {
                    let waiting = crate::questions::waiting(&s, None, &d.answered(at), at);
                    let pending = s.pending_approvals();
                    crate::todo::page(
                        &crate::todo::entries(&waiting, &pending, &s.sessions, &s.limits),
                        &[],
                        s.done.as_deref(),
                        None,
                        Default::default(),
                        Ok(()),
                        &c,
                    )
                },
            ]
            .concat()
        };
        let first = render();
        assert!(first.contains("38 min"), "times are relative to the pinned moment");
        assert!(first.contains("<h1>Needs you</h1>"));
        for _ in 0..3 {
            assert_eq!(render(), first);
        }
    }

    /// Machines shows each node's sessions against its cap, a full node marked with why, and each machine's swap.
    #[test]
    fn machines_show_sessions_against_the_cap_and_swap() {
        let s = super::Demo::new().snapshot();
        let c =
            crate::views::Ctx { can_act: true, csrf: "t", now: super::now_ms(), stepup: &|_: &str| None, here: "/" };
        let o = crate::views::machines_with(&s, &c, None);
        let laptop = s.sessions_on("laptop").len();
        assert!(o.contains(&format!("{laptop} of 12 sessions")), "{o}");
        assert!(
            o.contains(r#"<span class="tag is-warn" title=""#) && o.contains("(capacity.max_sessions)\">full</span>"),
            "{o}"
        );
        assert!(o.contains("no swap used"), "the laptop's reading: {o}");
        assert!(o.contains("in swap"), "a machine with swap in use: {o}");
    }

    #[test]
    fn sessions_show_their_usage_tier_and_a_pause() {
        let s = super::Demo::new().snapshot();
        let c =
            crate::views::Ctx { can_act: true, csrf: "t", now: super::now_ms(), stepup: &|_: &str| None, here: "/" };
        let o = crate::views::sessions(&s, &c, Default::default());
        assert!(
            o.contains(
                r#"<span class="tag" title="Claude usage is low: 13% of the week left across 3 accounts. Tier 1 sessions wait until it recovers.">Saving usage</span>"#
            ),
            "{o}"
        );
        assert!(o.contains(">tier 2</span>"), "{o}");
    }

    /// A session shared by a teammate shows on the overview and the sessions page with who shared it, in no machine.
    #[test]
    fn a_shared_session_shows_who_shared_it() {
        let s = super::Demo::new().snapshot();
        let c =
            crate::views::Ctx { can_act: true, csrf: "t", now: super::now_ms(), stepup: &|_: &str| None, here: "/" };
        let o = crate::views::overview(&s, &c);
        assert!(o.contains(">Shared with you <span") && o.contains("shared by dana"), "{o}");
        assert!(o.contains(r#"href="/sessions/dana-mac/6d2b""#), "{o}");
        assert!(crate::views::sessions(&s, &c, Default::default()).contains("shared by dana"));
        assert!(!crate::views::machines_with(&s, &c, None).contains("dana-mac"), "not a machine");
    }

    /// The api-refactor session's page shows its share with sam and the Share pane; a session shared with the viewer
    /// has none.
    #[test]
    fn the_demo_shows_a_sessions_shares() {
        let d = super::Demo::new();
        let (shares, people) = d.shares("session:d1f0@workers");
        let s = crate::share::Sharing::from_answers(&shares, Some(&people)).unwrap();
        let o = crate::share::pane("workers", "d1f0", &s, "t", super::now_ms());
        assert!(o.contains("Sam Okafor") && o.contains("Read · until") && o.contains("Stop sharing"), "{o}");
        assert!(o.contains(r#"value="team:platform""#), "{o}");
        assert!(d.share(&serde_json::json!({"verb": "chat", "agents": true})).is_err());
        assert!(d.share(&serde_json::json!({"verb": "read", "agents": true, "to": "team:design"})).is_ok());
    }

    #[test]
    fn the_demo_has_a_week_of_usage_trend() {
        let s = super::Demo::new().snapshot();
        let html = crate::trend::section(s.usage_trend.as_ref());
        assert_eq!(html.matches("<svg").count(), 3, "{html}");
        assert!(html.contains("runs out in"), "{html}");
        assert!(crate::trend::account_extra(s.usage_trend.as_ref(), "claude", "account-3").contains("trend-spark"));
    }

    /// The Guests page: each guest with its state, notes only inside a box marked as outside data, and Decline only
    /// for a guest still interviewing or waiting.
    #[test]
    fn guests_show_notes_as_outside_data_and_decline_for_live_ones() {
        let f = crate::admin::Forms { csrf: "t", here: "/guests" };
        let o = crate::admin::guests(&super::guests(), &f, super::now_ms(), None);
        assert!(o.contains("guest-harbor") && o.contains(">interviewing</span>"), "{o}");
        assert!(o.contains("One is being interviewed now"), "the waiting guest isn't counted: {o}");
        assert!(o.contains("2 notes</summary><div class=\"outside-data\""), "{o}");
        assert_eq!(o.matches("/decline\"").count(), 2, "harbor and quill, not the declined moss: {o}");
        assert!(o.contains("its interview was quiet for an hour"), "{o}");
        assert!(
            o.contains("fleetlayer-plane-signer promote fp_k7wq2nbx4tzm6ahc3rydve5pfg"),
            "the signer's command: {o}"
        );
        assert_eq!(o.matches("<summary>Promote</summary>").count(), 2, "not for the declined guest: {o}");
        // The guest being interviewed links to its interview; notes stay folded unless asked for.
        assert!(o.contains(r#"href="/sessions/interviews/g7a1" title="Watch its interview">guest-harbor</a>"#), "{o}");
        assert!(!o.contains("guest-quill</a>"), "no interview, no link: {o}");
        assert!(!o.contains(r#"<details class="guest-notes" open>"#), "{o}");
        let open = crate::admin::guests(&super::guests(), &f, super::now_ms(), Some("guest-harbor"));
        assert_eq!(open.matches(r#"<details class="guest-notes" open>"#).count(), 1, "{open}");
        // The inviter's side: each guest's read-back code in its Promote fold; the guest's side: the fleets it joined.
        assert!(o.contains("Read-back code: <strong class=\"guest-code\">orbit lantern velvet</strong>"));
        assert!(o.contains("Fleets you joined as a guest") && o.contains("copper island ribbon"));
        let none = crate::admin::guests(&serde_json::json!({"guests": []}), &f, super::now_ms(), None);
        assert!(!none.contains("Fleets you joined as a guest"), "nothing joined, no section");
        let only_joined = serde_json::json!({"guests": [], "joined": super::guests()["joined"]});
        let page = crate::admin::guests(&only_joined, &f, super::now_ms(), None);
        assert!(page.contains("No guests yet") && page.contains("copper island ribbon"), "shown with no guests too");
        assert!(none.contains("No guests yet"), "{none}");
        // A note's text is escaped: it's the guest's words, never markup.
        let evil = serde_json::json!({"guests": [{"name": "guest-x", "door": "d", "state": "interviewing",
            "notes": {"count": 1, "writtenFromGuestInput": [{"outsideData": true, "at": 0, "text": "<script>x</script>"}]}}]});
        assert!(!crate::admin::guests(&evil, &f, super::now_ms(), None).contains("<script>"));
    }
}
