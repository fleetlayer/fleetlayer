//! The pages, as HTML: the overview, machines, sessions, events, access (approvals and admin windows), the architecture diagram and
//! readings. Each renders from one `Snapshot`; the page's `<main>` is fetched again every few seconds for the live view.
//!
//! The building blocks are the AI auth hub's: a page head with a one-line summary, then sections that are each one
//! bordered list of rows (an icon tile, the text, and what to do or when on the right).

use std::fmt::Write as _;

use crate::icons::icon;
use crate::model::{Approval, Event, Node, Session, Snapshot};

pub fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            _ => o.push(c),
        }
    }
    o
}

/// A request's detail with several lines (a proposed change's diff and text), as HTML: line for line in a box that
/// scrolls (`.detail-block`), with the added and removed lines of a diff's hunks marked. Only inside a hunk (from an
/// `@@` line to the next empty line), so a list's "- item" elsewhere isn't shown as removed.
pub fn detail_block(d: &str) -> String {
    let mut out = String::from("<pre class=\"detail-block\">");
    let mut in_hunk = false;
    for line in d.lines() {
        if line.starts_with("@@") {
            in_hunk = true;
        } else if line.is_empty() {
            in_hunk = false;
        }
        let class = match line.chars().next() {
            Some('+') if in_hunk => Some("add"),
            Some('-') if in_hunk => Some("del"),
            _ => None,
        };
        match class {
            Some(c) => out.push_str(&format!("<span class=\"{c}\">{}</span>", esc(line))),
            None => {
                out.push_str(&esc(line));
                out.push('\n');
            }
        }
    }
    out.push_str("</pre>");
    out
}

/// What the agent wrote on a sensitive tool's request, set apart by a bar beside it (a control plane keeps it apart
/// from the detail it wrote itself), or nothing. No heading saying whose words they are: it's obvious (Nathan, 8 Dec
/// 2026).
pub(crate) fn agent_words(a: &Approval) -> String {
    match a.agent_detail.as_deref().filter(|d| !d.trim().is_empty()) {
        Some(d) => format!("<div class=\"agent-words\">{}</div>", short_or_block(d, esc)),
        None => String::new(),
    }
}

/// A request that reads better in plain words than as its tool's arguments (a 1Password reveal): which items, to run
/// what, where, the agent's reason set apart, and everything the request holds (its line and arguments) behind
/// "Details". `asker` (HTML, as `names::asker_title` makes it) leads the sentence where nothing above names who asks.
/// None for any other request.
pub(crate) fn plain_request(a: &Approval, asker: Option<&str>) -> Option<String> {
    let r = fleetlayer_protocol::plain::reveal(a.detail.as_deref()?)?;
    let lead = match asker {
        Some(who) => format!("{who} wants"),
        None => "Wants".into(),
    };
    Some(format!(
        "{}<details class=\"ask-raw\"><summary>Details</summary><pre class=\"detail-block\">{}\n\n{}</pre></details>",
        fleetlayer_web::reveal_words(&lead, &r.items, r.command.as_deref(), r.dir.as_deref(), r.why.as_deref()),
        esc(&a.line),
        esc(a.detail.as_deref().unwrap_or_default()),
    ))
}

/// One line of detail as `one` makes it; several in a [`detail_block`].
fn short_or_block(d: &str, one: impl Fn(&str) -> String) -> String {
    if d.trim_end().contains('\n') { detail_block(d) } else { one(d) }
}

pub(crate) fn enc(s: &str) -> String {
    form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// A clock pinned by `demo --frozen`, so every page of the demo renders the same on every run (for screenshots
/// compared between commits).
static FROZEN: std::sync::OnceLock<i64> = std::sync::OnceLock::new();

/// Pins the clock at `ms` for the rest of the process.
pub fn freeze(ms: i64) {
    let _ = FROZEN.set(ms);
}

/// Whether the clock is pinned (`demo --frozen`): nothing changes, so pages hold no live stream.
pub fn frozen() -> bool {
    FROZEN.get().is_some()
}

pub fn now_ms() -> i64 {
    FROZEN.get().copied().unwrap_or_else(|| jiff::Timestamp::now().as_millisecond())
}

/// "just now", "4 min ago", "3 h ago", "2 days ago", each held together by no-break spaces.
pub fn ago(ms: i64, now: i64) -> String {
    let s = (now - ms).max(0) / 1000;
    // Its words held together (no-break spaces), so a wrapped line never leaves "ago" alone (craftsman, 10 Dec).
    match s {
        0..=44 => "just\u{a0}now".into(),
        45..=3599 => format!("{}\u{a0}min\u{a0}ago", (s + 30) / 60),
        3600..=86_399 => format!("{}\u{a0}h\u{a0}ago", s / 3600),
        _ => {
            let d = s / 86_400;
            format!("{d}\u{a0}day{}\u{a0}ago", if d == 1 { "" } else { "s" })
        }
    }
}

/// "in 38 min", "in 2 h 5 min".
pub fn until(ms: i64, now: i64) -> String {
    let s = (ms - now).max(0) / 1000;
    match s {
        0..=59 => "in under a minute".into(),
        60..=3599 => format!("in {} min", (s + 30) / 60),
        _ => format!("in {} h {} min", s / 3600, (s % 3600) / 60),
    }
}

/// "28 Nov 2026", for an expiry.
pub fn until_words(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms).map(|t| t.strftime("%-d %b %Y").to_string()).unwrap_or_default()
}

fn iso_ms(s: &str) -> Option<i64> {
    s.parse::<jiff::Timestamp>().ok().map(|t| t.as_millisecond())
}

fn ago_iso(s: Option<&str>, now: i64) -> String {
    s.and_then(iso_ms).map(|ms| ago(ms, now)).unwrap_or_default()
}

pub(crate) fn time_tag(ms: i64, now: i64) -> String {
    let iso = jiff::Timestamp::from_millisecond(ms).map(|t| t.to_string()).unwrap_or_default();
    format!(r#"<time datetime="{0}" title="{0}">{1}</time>"#, esc(&iso), esc(&ago(ms, now)))
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn status_word(s: &str) -> &str {
    use fleetlayer_protocol::copy::status;
    match s {
        "blocked" => status::NEEDS_YOU,
        "working" => status::WORKING,
        "limited" => status::OUT_OF_USAGE,
        "idle" => status::IDLE,
        "done" => status::FINISHED,
        _ => status::OTHER,
    }
}

pub(crate) fn os_word(os: Option<&str>) -> &'static str {
    match os {
        Some("macos") => "macOS",
        Some("linux") => "Linux",
        Some("windows") => "Windows",
        _ => "",
    }
}

/// A detail as a sentence: a full stop added when it ends without one.
pub(crate) fn sentence(s: &str) -> String {
    let s = s.trim();
    if s.is_empty() || s.ends_with(['.', '!', '?', ':']) { s.to_string() } else { format!("{s}.") }
}

/// What the viewer may do, and the form token for doing it.
pub struct Ctx<'a> {
    pub can_act: bool,
    pub csrf: &'a str,
    pub now: i64,
    /// The passkey step-up page for an approval that opens a role window, when this viewer may open one here.
    pub stepup: &'a dyn Fn(&str) -> Option<String>,
    /// This page's path, for its forms to come back to.
    pub here: &'a str,
}

// ------------------------------------------------------------------ building blocks

/// One notice per part of the control plane that couldn't be read.
pub fn errors(s: &Snapshot) -> String {
    if s.errors.is_empty() {
        return String::new();
    }
    let mut o = format!(
        r#"<div class="notice is-bad" role="alert">{}<div><p class="notice-text"><strong>Some of the fleet can't be read right now.</strong></p><ul>"#,
        icon("alert-triangle")
    );
    for (part, e) in &s.errors {
        let _ = write!(o, "<li><span class=mono>{}</span>: {}</li>", esc(part), esc(e));
    }
    o.push_str("</ul></div></div>");
    o
}

pub fn page_head(title: &str, summary: &str) -> String {
    format!(r#"<div class="page-head"><h1>{}</h1><p class="summary">{}</p></div>"#, esc(title), summary)
}

/// A section's heading over its list: a title, an optional count and an optional link.
pub fn sec_head(id: &str, title: &str, count: Option<usize>, link: Option<(&str, &str)>) -> String {
    format!(
        r#"<div class="sec-head"><h2 id="{id}">{}{}</h2>{}</div>"#,
        esc(title),
        count.map(|n| format!(r#" <span class="count">{n}</span>"#)).unwrap_or_default(),
        link.map(|(href, text)| format!(r#"<a href="{href}">{}</a>"#, esc(text))).unwrap_or_default()
    )
}

/// An icon in a small square: `warn`, `bad`, `accent` or plain.
pub fn tile(name: &str, tone: &str) -> String {
    format!(
        r#"<span class="tile{}">{}</span>"#,
        if tone.is_empty() { String::new() } else { format!(" is-{tone}") },
        icon(name)
    )
}

/// A list with nothing in it: a line, and what puts something there (no icon, as every empty state).
pub fn empty(title: &str, body: &str) -> String {
    format!(r#"<div class="empty"><h3>{}</h3><p>{}</p></div>"#, esc(title), body)
}

/// A dot that means something: a session's state or a machine's health.
pub fn dot(kind: &str, label: &str) -> String {
    format!(r#"<span class="dot {}" role="img" aria-label="{}" title="{}"></span>"#, esc(kind), esc(label), esc(label))
}

fn session_dot(s: &Session) -> String {
    let st = s.status();
    let kind = match st {
        "blocked" => "warn",
        "working" => "busy",
        "idle" | "done" => "",
        _ => "",
    };
    dot(kind, status_word(st))
}

pub use crate::names::{addr, session_title};
use crate::names::{ask_sub, asker_title};

pub(crate) fn approval_buttons(id: &str, verb: &str, strong: bool, may_decide: bool, c: &Ctx) -> String {
    // A request they see but someone else decides (their agent's that goes to an admin, someone else's browser
    // takeover): shown, without buttons.
    if !may_decide {
        return format!(
            r#"<span class="row-meta">{}</span>"#,
            fleetlayer_protocol::copy::approval::SOMEONE_ELSE_DECIDES
        );
    }
    if !c.can_act {
        return String::new();
    }
    // Opening a role window, enrolling an approver key, or a request marked strong needs the approver's passkey for
    // that very request (`docs/access-control.md`, `docs/approvals.md`): approving goes through the sign-in service's
    // step-up page, and comes back to confirm. A plain click never approves those.
    if verb == "activate" || verb == "enroll" || strong {
        let deny = format!(
            r#"<form class="row-actions" method="post" action="/_/approvals/{id}"><input type="hidden" name="csrf" value="{csrf}"><input type="hidden" name="back" value="{here}"><button class="btn btn-sm" name="decision" value="deny">Deny</button>{approve}</form>"#,
            id = esc(&enc(id)),
            csrf = esc(c.csrf),
            here = esc(c.here),
            approve = match (c.stepup)(id) {
                Some(url) => format!(
                    r#"<a class="btn btn-sm btn-primary" href="{}">{}Approve with passkey</a>"#,
                    esc(&url),
                    icon("key")
                ),
                None => String::new(),
            },
        );
        return deny;
    }
    format!(
        r#"<form class="row-actions" method="post" action="/_/approvals/{id}"><input type="hidden" name="csrf" value="{csrf}"><input type="hidden" name="back" value="{here}"><button class="btn btn-sm" name="decision" value="deny">Deny</button><button class="btn btn-sm btn-primary" name="decision" value="approve">{check}Approve</button></form>"#,
        id = esc(&enc(id)),
        csrf = esc(c.csrf),
        here = esc(c.here),
        check = icon("check"),
    )
}

fn close_button(role: &str, may_close: bool, c: &Ctx) -> String {
    if !c.can_act || !may_close {
        return String::new();
    }
    format!(
        r#"<form class="row-actions" method="post" action="/_/windows/{r}/close"><input type="hidden" name="csrf" value="{csrf}"><input type="hidden" name="back" value="{here}"><button class="btn btn-sm">Close now</button></form>"#,
        r = esc(&enc(role)),
        csrf = esc(c.csrf),
        here = esc(c.here),
    )
}

fn channel_icon(channel: &str) -> &'static str {
    match channel {
        "ci" | "github" | "git" => "git-commit",
        "pr" | "review" => "git-pull-request",
        "email" | "mail" => "mail",
        "schedule" | "scheduler" | "cron" => "clock",
        "deploy" | "release" => "rocket",
        "uptime" | "monitor" | "alerts" => "activity",
        "fleet" | "node" | "nodes" => "server",
        "access" | "policy" => "hand-stop",
        _ => "webhook",
    }
}

// ------------------------------------------------------------------ overview

pub fn overview(s: &Snapshot, c: &Ctx) -> String {
    let now = c.now;
    let machines = s.machines();
    let live: Vec<&Session> = s.live_sessions().collect();
    let blocked: Vec<&&Session> = live.iter().filter(|x| x.status() == "blocked").collect();
    let approvals = s.pending_approvals();
    let waiting = blocked.len() + approvals.len();
    // A rented machine paused to a snapshot is off on purpose: not a problem.
    let offline: Vec<&Node> = s.nodes.iter().filter(|n| !n.online && !paused_rental(s, n)).collect();
    let plugin_problems = s.plugin_problems();
    let problems = offline.len() + plugin_problems.len();
    let windows = s.open_windows();

    let mut o = errors(s);
    // No computer yet: the one thing to do, and nothing else.
    if machines.is_empty() && s.shared_sessions().is_empty() {
        o.push_str(&page_head("Overview", ""));
        o.push_str(&crate::first_run::add_computer(
            crate::first_run::overview::TITLE,
            crate::first_run::overview::BODY,
        ));
        return o;
    }
    // The same count as the "Needs you" list below: what's waiting, the open windows and the problems.
    let need = waiting + windows.len() + problems;
    // A computer and no session yet: nothing to report, so no status line above the next step.
    let first = live.is_empty() && s.shared_sessions().is_empty();
    let summary = if need == 0 && first {
        String::new()
    } else if need == 0 {
        format!(r#"{}Everything's running. Nothing needs you."#, dot("ok", "Healthy"))
    } else {
        let mut parts = vec![];
        if waiting > 0 {
            parts.push(format!("{waiting} waiting for an answer"));
        }
        if !windows.is_empty() {
            parts.push(format!("{} open", plural(windows.len(), "admin window", "admin windows")));
        }
        if problems > 0 {
            parts.push(plural(problems, "problem", "problems"));
        }
        format!(
            "{}{} {}: {}.",
            dot(if problems > 0 { "bad" } else { "warn" }, "Needs a look"),
            plural(need, "thing", "things"),
            if need == 1 { "needs you" } else { "need you" },
            esc(&parts.join(", "))
        )
    };
    o.push_str(&page_head("Overview", &summary));
    o.push_str(&crate::out_of_usage::line(s, now, "/sessions?by=status#s-limited"));

    // What needs the person, most urgent first: the three most urgent here, every one on Needs you.
    let mut needs: Vec<String> = vec![];
    for b in &blocked {
        needs.push(format!(
            r#"<div class="row">{}<div class="row-body"><p class="row-title">{}</p><p class="row-sub">{}</p></div><div class="row-end"><span class="row-meta">{}</span></div></div>"#,
            tile("message-question", "warn"),
            session_title(b),
            // What it waits for, then what it's doing: the name stands alone as the title.
            esc(&[b.prompt_line(), b.sentence()].into_iter().flatten().collect::<Vec<_>>().join(" · ")),
            esc(&ago_iso(b.meta.status_changed_at.as_deref(), now)),
        ));
    }
    for a in &approvals {
        needs.push(format!(
            r#"<div class="row">{}<div class="row-body"><p class="row-title">{}</p><div class="row-sub">{}{}</div></div><div class="row-end"><span class="row-meta">{}</span>{}</div></div>"#,
            tile("key", "warn"),
            asker_title(&a.from),
            ask_sub(a, esc),
            agent_words(a),
            esc(&ago(a.created_at, now)),
            approval_buttons(&a.id, &a.verb, a.strong, a.may_decide, c),
        ));
    }
    for w in &windows {
        needs.push(format!(
            r#"<div class="row">{}<div class="row-body"><p class="row-title">The {} window is open</p><p class="row-sub">It closes by itself {}.</p></div><div class="row-end">{}</div></div>"#,
            tile("lock-open", "accent"),
            addr(&w.role),
            esc(&w.ends_at.map(|e| until(e, now)).unwrap_or_default()),
            close_button(&w.role, w.may_close, c),
        ));
    }
    for n in &offline {
        needs.push(format!(
            r#"<div class="row">{}<div class="row-body"><p class="row-title">{} is offline</p><p class="row-sub">Last heard from {}.</p></div></div>"#,
            tile("server-off", "bad"),
            addr(&n.name),
            esc(&n.last_seen_at.map(|t| ago(t, now)).unwrap_or_else(|| "never".into())),
        ));
    }
    for (node, plugin, why) in &plugin_problems {
        needs.push(format!(
            r#"<div class="row">{}<div class="row-body"><p class="row-title">{} is failing on {}</p><p class="row-sub">{}</p></div></div>"#,
            tile("plug-x", "bad"),
            addr(plugin),
            addr(&format!("-@{node}")),
            esc(why),
        ));
    }
    let needs_html = if need == 0 {
        String::new()
    } else {
        format!(
            r#"<section class="ov-needs" aria-labelledby="needs">{}<div class="list">{}{}</div></section>"#,
            sec_head("needs", "Needs you", Some(need), None),
            needs.iter().take(OVERVIEW_NEEDS).map(String::as_str).collect::<String>(),
            see_all("/needs-you", need, OVERVIEW_NEEDS),
        )
    };

    // A computer and no session yet: one line on what to do next, then the computer with its one button, without
    // the numbers and lists that would all read zero.
    if first {
        o.push_str(&needs_html);
        if let Some((machine, _)) = machines.iter().find(|(_, ns)| ns.iter().any(|n| n.online)) {
            let _ =
                write!(o, r#"<p class="first-intro">{}</p>"#, crate::first_run::overview::first_session_body(machine));
        }
        o.push_str(r#"<section aria-labelledby="machines-h">"#);
        // A count over a single card says nothing.
        let count = (machines.len() > 1).then_some(machines.len());
        o.push_str(&sec_head("machines-h", "Machines", count, Some(("/machines", "Details"))));
        o.push_str(&crate::first_run::machines_card(&machines));
        o.push_str("</section>");
        return o;
    }

    // Two columns at a desk: what needs the person over the machines, and what's happening beside them. Stacked on a
    // phone, in the order the person reads it: Needs you, Working now, Machines, Events (the `ov` order in the CSS).
    o.push_str(r#"<div class="split ov"><div class="split-main">"#);
    o.push_str(&needs_html);
    let capped = machines.len() > OVERVIEW_MACHINES;
    o.push_str(r#"<section class="ov-machines" aria-labelledby="machines-h">"#);
    o.push_str(&sec_head(
        "machines-h",
        "Machines",
        Some(machines.len()),
        (!capped).then_some(("/machines", "Details")),
    ));
    o.push_str(&machine_lines(s, &machines));
    o.push_str("</section></div>");

    o.push_str(r#"<aside class="split-side">"#);
    let mut active: Vec<&&Session> = live.iter().filter(|x| x.status() == "working").collect();
    active.sort_by_key(|x| std::cmp::Reverse(x.meta.status_changed_at.clone()));
    o.push_str(r#"<section class="ov-working" aria-labelledby="working-h">"#);
    o.push_str(&sec_head("working-h", "Working now", Some(active.len()), Some(("/sessions", "All sessions"))));
    o.push_str(r#"<div class="list">"#);
    for x in active.iter().take(OVERVIEW_WORKING) {
        let _ = write!(
            o,
            r#"<div class="row row-tight">{}<div class="row-body"><p class="row-title">{}</p><p class="row-sub clamp">{}</p></div></div>"#,
            session_dot(x),
            session_title(x),
            esc(&x.sentence().unwrap_or_default()),
        );
    }
    if active.is_empty() {
        o.push_str(&empty("Nothing working right now", "Sessions show here while their agent is busy."));
    }
    o.push_str("</div></section>");

    // Sessions shared with them on machines they can't see: in no machine.
    let shared = s.shared_sessions();
    if !shared.is_empty() {
        o.push_str(r#"<section class="ov-shared" aria-labelledby="shared-h">"#);
        o.push_str(&sec_head("shared-h", "Shared with you", Some(shared.len()), None));
        o.push_str(r#"<div class="list">"#);
        for x in shared.iter().take(OVERVIEW_SHARED) {
            let _ = write!(
                o,
                r#"<div class="row row-tight">{}<div class="row-body"><p class="row-title"><a class="row-link" href="/sessions/{}/{}">{}</a></p><p class="row-sub clamp">{}</p></div></div>"#,
                session_dot(x),
                esc(&enc(&x.node)),
                esc(&enc(&x.session_id)),
                session_title(x),
                esc(&[x.share_line(), x.sentence()].into_iter().flatten().collect::<Vec<_>>().join(" · ")),
            );
        }
        o.push_str(&see_all("/sessions", shared.len(), OVERVIEW_SHARED));
        o.push_str("</div></section>");
    }

    o.push_str(r#"<section class="ov-events" aria-labelledby="events-h">"#);
    o.push_str(&sec_head("events-h", "Events", None, Some(("/events", "All events"))));
    o.push_str(r#"<div class="list">"#);
    for e in s.events.iter().take(OVERVIEW_EVENTS) {
        o.push_str(&event_row(e, now, true));
    }
    if s.events.is_empty() {
        o.push_str(&empty("No events yet", "Webhooks, CI results and schedules show here as they arrive."));
    }
    o.push_str("</div></section></aside></div>");
    o
}

/// How much of each list the overview shows, so that it fits one 1440x900 screen (DESIGN.md's limits): the rest is a
/// "See all" away.
const OVERVIEW_NEEDS: usize = 3;
const OVERVIEW_MACHINES: usize = 6;
const OVERVIEW_WORKING: usize = 4;
const OVERVIEW_SHARED: usize = 2;
const OVERVIEW_EVENTS: usize = 3;

/// A list's last line when it shows only part of what there is: "See all 9", to the page with all of them.
fn see_all(href: &str, total: usize, shown: usize) -> String {
    if total <= shown {
        return String::new();
    }
    format!(r#"<a class="list-more" href="{href}">See all {total}</a>"#)
}

/// The overview's machines, a line each: its state, its name and its sessions. Machines with a problem come first, so
/// the cap never hides one that's broken; Fleet's Machines has the rest, in full.
fn machine_lines(s: &Snapshot, machines: &[(String, Vec<&Node>)]) -> String {
    if machines.is_empty() {
        return crate::first_run::add_computer(crate::first_run::machines::TITLE, crate::first_run::machines::BODY);
    }
    let mut lines: Vec<(u8, String)> = vec![];
    for (machine, nodes) in machines {
        let (tone, word) = machine_state(s, machine, nodes);
        let rank = match word {
            "Offline" => 0,
            "Needs a look" => 1,
            "Healthy" => 2,
            _ => 3,
        };
        let sessions: Vec<&Session> = nodes.iter().flat_map(|n| s.sessions_on(&n.name)).collect();
        let working = sessions.iter().filter(|x| x.status() == "working").count();
        let waiting = sessions.iter().filter(|x| x.status() == "blocked").count();
        let mut words = vec![if sessions.is_empty() {
            "No sessions".to_string()
        } else {
            plural(sessions.len(), "session", "sessions")
        }];
        if working > 0 {
            words.push(format!("{working} working"));
        }
        if waiting > 0 {
            words.push(format!("{waiting} waiting"));
        }
        let rented = rental(s, machine, nodes).map(rented_pill).unwrap_or_default();
        lines.push((
            rank,
            format!(
                r#"<div class="row row-tight mline">{}<div class="row-body"><p class="row-title">{}{rented} <span class="mline-sess">{}</span></p></div><div class="row-end"><span class="row-meta">{word}</span></div></div>"#,
                dot(tone, word),
                esc(machine),
                esc(&words.join(", ")),
            ),
        ));
    }
    // A stable sort: within each state, the machines keep the fleet's own order.
    lines.sort_by_key(|(rank, _)| *rank);
    let mut o = String::from(r#"<div class="list">"#);
    for (_, l) in lines.iter().take(OVERVIEW_MACHINES) {
        o.push_str(l);
    }
    o.push_str(&see_all("/machines", machines.len(), OVERVIEW_MACHINES));
    o.push_str("</div>");
    o
}

/// A machine's state, as its dot's tone and its word: Paused (a rented machine paused to a snapshot), Offline,
/// Healthy or Needs a look.
fn machine_state(s: &Snapshot, machine: &str, nodes: &[&Node]) -> (&'static str, &'static str) {
    let online = nodes.iter().any(|n| n.online);
    let paused = !online && rental(s, machine, nodes).is_some_and(is_paused);
    if paused {
        ("", "Paused")
    } else if !online {
        ("bad", "Offline")
    } else if nodes.iter().all(|n| n.problem().is_none()) {
        ("ok", "Healthy")
    } else {
        ("warn", "Needs a look")
    }
}

/// Every machine as a group of rows, one per node (one per Unix user); in detail on the Machines page (`page`), with
/// each node's Restart sessions.
fn machine_list(s: &Snapshot, machines: &[(String, Vec<&Node>)], now: i64, page: Option<&Ctx>) -> String {
    let detail = page.is_some();
    if machines.is_empty() {
        return crate::first_run::add_computer(crate::first_run::machines::TITLE, crate::first_run::machines::BODY);
    }
    // Before the first session, each computer that's online offers to start one on it.
    let first = s.live_sessions().next().is_none();
    let mut o = String::from(r#"<div class="list">"#);
    for (machine, nodes) in machines {
        let online = nodes.iter().any(|n| n.online);
        let os = nodes.iter().find_map(|n| n.status.as_ref().and_then(|x| x.os.as_deref()));
        let rental = rental(s, machine, nodes);
        let (tone, word) = machine_state(s, machine, nodes);
        let paused = word == "Paused";
        let d = dot(tone, word);
        let mut meta = vec![];
        if !os_word(os).is_empty() {
            meta.push(os_word(os).to_string());
        }
        if nodes.len() > 1 {
            meta.push(plural(nodes.len(), "node", "nodes"));
        }
        if let Some(swap) = crate::capacity::machine_swap(s, machine, nodes, now) {
            meta.push(swap);
        }
        let _ = write!(
            o,
            r#"<div class="mgroup{}"><div class="mhead">{d}<h3>{}</h3>{}<span class="mmeta">{}</span><span class="mstate">{word}</span></div>"#,
            if paused {
                " is-paused"
            } else if online {
                ""
            } else {
                " is-off"
            },
            esc(machine),
            rental.map(rented_pill).unwrap_or_default(),
            esc(&meta.join(" · ")),
        );
        for n in nodes {
            o.push_str(&node_row(s, n, now, detail));
            if let Some(c) = page {
                o.push_str(&crate::web::node_restart::row(s, n, c.csrf));
            }
        }
        o.push_str(&page.map(|c| crate::web::turns::row(s, machine, nodes, c)).unwrap_or_default());
        if let Some(n) = nodes.iter().find(|n| n.online).filter(|_| first) {
            let _ = write!(
                o,
                r#"<div class="mstart"><a class="btn btn-primary" href="/sessions/new?node={}">{}</a></div>"#,
                esc(&enc(&n.name)),
                esc(crate::first_run::sessions::START)
            );
        }
        o.push_str("</div>");
    }
    o.push_str("</div>");
    o
}

/// A node's sessions against its `capacity.max_sessions`, and whether it's full (with why, on hover).
fn cap_words(n: &Node, count: usize) -> (String, String) {
    let cap = n.capacity.as_ref();
    let max = cap.and_then(|c| c["limits"]["maxSessions"].as_u64());
    let words = match max {
        Some(m) => format!("{count} of {m} sessions"),
        None => plural(count, "session", "sessions"),
    };
    // A drained node is "full" too (it takes nothing new): say which.
    let tag = if cap.is_some_and(|c| c["drain"].is_object()) { "draining" } else { "full" };
    let full = cap
        .and_then(|c| c["full"].as_str())
        .map(|why| format!(r#" <span class="tag is-warn" title="{}">{tag}</span>"#, esc(why)))
        .unwrap_or_default();
    (words, full)
}

/// The machine, if the machines plugin rented it: its newest `machine.status` reading, keyed by the machine's name or
/// naming one of its nodes. A box being destroyed isn't one any more.
fn rental<'a>(s: &'a Snapshot, machine: &str, nodes: &[&Node]) -> Option<&'a crate::model::Reading> {
    crate::capacity::newest(s, "machine.status").into_iter().find(|r| {
        let node = r.data["node"].as_str().unwrap_or(&r.key);
        (r.key == machine || nodes.iter().any(|n| n.name == node)) && r.data["state"].as_str() != Some("destroying")
    })
}

fn is_paused(r: &crate::model::Reading) -> bool {
    matches!(r.data["state"].as_str(), Some("paused" | "pausing"))
}

/// A node on a rented machine that's paused (or pausing): offline on purpose.
fn paused_rental(s: &Snapshot, n: &Node) -> bool {
    rental(s, n.machine(), &[n]).is_some_and(is_paused)
}

/// The purple pill on a rented machine, with what it is on hover.
fn rented_pill(r: &crate::model::Reading) -> String {
    let what: Vec<&str> = ["profile", "type", "location"].iter().filter_map(|k| r.data[*k].as_str()).collect();
    let title = if what.is_empty() {
        "Rented by the machines plugin".to_string()
    } else {
        format!("Rented by the machines plugin: {}", what.join(" · "))
    };
    format!(r#"<span class="pill pill-rented" title="{}">rented</span>"#, esc(&title))
}

fn node_row(s: &Snapshot, n: &Node, now: i64, detail: bool) -> String {
    let id = format!(
        r#"<div class="n-id"><span class="n-name">{}</span><span class="sub">{}</span></div>"#,
        esc(&n.name),
        esc(&n.user.as_deref().map(|u| format!("as {u}")).unwrap_or_default())
    );
    let version = match &n.version_problem {
        // Too old for the control plane: marked, with why as its title.
        Some(why) => format!(
            r#"<div class="n-ver too-old" title="{}">{} · too old</div>"#,
            esc(why),
            esc(&n.version.as_deref().map(|v| format!("v{v}")).unwrap_or_default())
        ),
        None => format!(
            r#"<div class="n-ver">{}</div>"#,
            esc(&n.version.as_deref().map(|v| format!("v{v}")).unwrap_or_default())
        ),
    };
    if !n.online {
        let words = if paused_rental(s, n) {
            "Paused to a snapshot; it starts again when it's needed".to_string()
        } else {
            format!(
                "Offline, last heard from {}",
                n.last_seen_at.map(|t| ago(t, now)).unwrap_or_else(|| "never".into())
            )
        };
        return format!(r#"<div class="noderow">{id}<div class="n-sess sub">{}.</div>{version}</div>"#, esc(&words));
    }
    // Sessions: a bar of one segment each, waiting first, then working.
    let sessions = s.sessions_on(&n.name);
    let working = sessions.iter().filter(|x| x.status() == "working").count();
    let blocked = sessions.iter().filter(|x| x.status() == "blocked").count();
    let mut sess = String::from(r#"<div class="n-sess">"#);
    let (cap_count, full) = cap_words(n, sessions.len());
    if sessions.is_empty() {
        let none = if n.capacity.as_ref().is_some_and(|c| c["limits"]["maxSessions"].is_u64()) {
            cap_count.clone()
        } else {
            "No sessions".into()
        };
        let _ = write!(sess, r#"<span class="sub">{}{full}</span>"#, esc(&none));
    } else {
        let mut sorted = sessions.clone();
        sorted.sort_by_key(|x| match x.status() {
            "blocked" => 0,
            "working" => 1,
            "limited" => 2,
            "idle" => 3,
            _ => 4,
        });
        let _ = write!(sess, r#"<span class="segs" aria-hidden="true">"#);
        for x in &sorted {
            let _ = write!(sess, r#"<i class="seg-{}"></i>"#, esc(x.status()));
        }
        let mut words = vec![cap_count];
        if working > 0 {
            words.push(format!("{working} working"));
        }
        if blocked > 0 {
            words.push(format!("{blocked} waiting"));
        }
        let _ = write!(sess, r#"</span><span class="sub">{}{full}</span>"#, esc(&words.join(", ")));
    }
    sess.push_str("</div>");

    // Plugins: names in a quiet line, a failing one called out.
    let mut plugins = String::from(r#"<div class="n-plug">"#);
    match &n.status {
        Some(st) => {
            let on: Vec<_> = st.plugins.iter().filter(|p| p.enabled).collect();
            let bad: Vec<_> = on.iter().filter(|p| p.health() != "ok").collect();
            // The well ones by name, then each one with a problem in words, not only in red (sc-11015).
            let mut names: Vec<String> = on.iter().filter(|p| p.health() == "ok").map(|p| esc(&p.name)).collect();
            for p in &bad {
                names.push(format!(
                    // The problem red whatever its health, as the reason under it (craftsman, sc-11015).
                    r#"<b class="is-bad" title="{}">{} is failing</b>"#,
                    esc(&p.problem.clone().or_else(|| p.reason.clone()).unwrap_or_else(|| p.state.clone())),
                    esc(&p.name)
                ));
            }
            let _ = write!(plugins, r#"<span class="plist">{}</span>"#, names.join(", "));
            let tools: Vec<String> = s.tools_on(&n.name).iter().map(|t| esc(&t.name)).collect();
            if !tools.is_empty() {
                let _ = write!(plugins, r#"<span class="sub">Shares {}</span>"#, tools.join(", "));
            }
            if detail && let Some(p) = bad.first().and_then(|p| p.problem.clone().or_else(|| p.reason.clone())) {
                let _ = write!(plugins, r#"<span class="sub is-bad">{}</span>"#, esc(&p));
            }
        }
        None => plugins.push_str(r#"<span class="sub">Plugins not reported (Fleetlayer before 0.4)</span>"#),
    }
    plugins.push_str("</div>");
    let seen = if detail {
        format!(r#"<div class="n-seen sub">{}</div>"#, esc(&n.last_seen_at.map(|t| ago(t, now)).unwrap_or_default()))
    } else {
        String::new()
    };
    format!(
        r#"<div class="noderow{}">{id}{sess}{plugins}{seen}{version}</div>"#,
        if detail { " is-detail" } else { "" }
    )
}

fn event_row(e: &Event, now: i64, compact: bool) -> String {
    let to = e.delivered_to();
    let to = if to.is_empty() {
        "no one subscribed".to_string()
    } else {
        format!("to {}", to.iter().map(|t| addr(t)).collect::<Vec<_>>().join(", "))
    };
    let from = if compact {
        String::new()
    } else {
        format!(
            " · from {}{}",
            esc(&e.source),
            e.subject.as_deref().map(|x| format!(" · {}", addr(x))).unwrap_or_default()
        )
    };
    format!(
        r#"<div class="row{}">{}<div class="row-body"><p class="row-text">{}</p><p class="row-sub">{}{from} · {to}</p></div></div>"#,
        if compact { " row-tight" } else { "" },
        tile(channel_icon(&e.channel), ""),
        esc(&e.summary),
        time_tag(e.at, now),
    )
}

// ------------------------------------------------------------------ machines

/// The Machines page, with a link to the sign-in service's form for putting a secret on one of the viewer's machines
/// (`put`), when there's a sign-in service.
pub fn machines_with(s: &Snapshot, c: &Ctx, put: Option<&str>) -> String {
    let mut o = errors(s);
    let ms = s.machines();
    // Nodes come up only once a machine has more than one (a second Unix user): a newcomer's machine is just that.
    let summary = if ms.is_empty() {
        String::new()
    } else if s.nodes.len() > ms.len() {
        format!(
            "{} with {}. A node is one Unix user's Fleetlayer on a machine.",
            plural(ms.len(), "machine", "machines"),
            plural(s.nodes.len(), "node", "nodes")
        )
    } else {
        format!("{}.", plural(ms.len(), "machine", "machines"))
    };
    o.push_str(&page_head("Machines", &esc(&summary)));
    if !s.ownerless.is_empty() {
        let n = s.ownerless.len();
        let _ = write!(
            o,
            r#"<p class="hint" role="note">{} no owner ({}), so nobody signed in sees {}: people read what they own. Give each one: <code>fleetlayer admin node owner &lt;name&gt; &lt;person&gt;</code>.</p>"#,
            if n == 1 { "1 node has".to_string() } else { format!("{n} nodes have") },
            esc(&s.ownerless.join(", ")),
            if n == 1 { "it" } else { "them" }
        );
    }
    if let Some(put) = put {
        let _ = write!(
            o,
            r#"<p class="hint"><a href="{}">Put a secret on one of your machines</a>: encrypted in your browser to the machine's own keys and signed with your passkey, on your sign-in page.</p>"#,
            esc(put)
        );
    }
    o.push_str(&machine_list(s, &ms, c.now, Some(c)));
    if !s.tools.is_empty() {
        o.push_str(r#"<section aria-labelledby="tools-h">"#);
        o.push_str(&sec_head("tools-h", "Shared tools", Some(s.tools.len()), None));
        o.push_str(r#"<div class="list">"#);
        for t in &s.tools {
            let line = t
                .not_offered
                .as_deref()
                .map(|w| format!("Not offered now: {w}"))
                .or_else(|| t.description.clone())
                .unwrap_or_default();
            // Each allowed caller in plain words, one by one ("every session on workers"), never the joined list as
            // one address; and the tool itself as a tool, not a session.
            let to = if t.allow.is_empty() {
                esc("anyone the policy allows")
            } else {
                t.allow.iter().map(|a| if a == "*" { esc("anyone") } else { addr(a) }).collect::<Vec<_>>().join(", ")
            };
            let _ = write!(
                o,
                r#"<div class="row">{}<div class="row-body"><p class="row-title">{}</p><p class="row-sub">{}</p></div><div class="row-end"><span class="row-meta">for {}</span></div></div>"#,
                tile("bolt", if t.online { "" } else { "bad" }),
                addr(&format!("tool:{}@{}", t.name, t.node)),
                esc(&line),
                to
            );
        }
        o.push_str("</div></section>");
    }
    o
}

// ------------------------------------------------------------------ sessions

/// A session's usage tier, and that the tiers are saving usage for others (with why and the tier, on hover). Neutral, as
/// "Out of usage" is: neither waits on the person (sc-13062).
fn usage_tag(x: &Session) -> String {
    use fleetlayer_protocol::copy::{session::saving, status};
    match (&x.paused_for_usage, x.usage_tier) {
        (Some(p), t) => {
            let why = p["why"].as_str().unwrap_or_default().trim().trim_end_matches('.');
            let tier = t.map(|t| saving::tier_waits(&t.to_string()));
            let title = [(!why.is_empty()).then(|| format!("{why}.")), tier].into_iter().flatten().collect::<Vec<_>>();
            format!(r#" <span class="tag" title="{}">{}</span>"#, esc(&title.join(" ")), status::SAVING_USAGE)
        }
        (None, Some(t)) => format!(r#" <span class="tag" title="Paused when usage runs low">tier {t}</span>"#),
        _ => String::new(),
    }
}

/// The box that searches what every session said (`POST /_/search`): a form, so the text never goes in an address.
pub fn search_form(csrf: &str, q: &str) -> String {
    format!(
        r#"<form class="search" method="post" action="/_/search" role="search"><input type="hidden" name="csrf" value="{}"><input type="search" name="q" value="{}" minlength="3" required placeholder="Search what the agents said" aria-label="Search every session's transcripts"><button class="btn btn-sm">Search</button></form>"#,
        esc(csrf),
        esc(q)
    )
}

/// A search's answer (`POST /v1/search`): the hits, best first, each where to read it; then the nodes it couldn't
/// search, and those still indexing. The excerpts are what the agents and people wrote: shown as text, never markup.
pub fn search_results(q: &str, answer: Result<&serde_json::Value, &str>, csrf: &str) -> String {
    let mut o = page_head("Search", "What every session you may read said, best matches first.");
    o.push_str(&search_form(csrf, q));
    let v = match answer {
        Ok(v) => v,
        Err(why) => {
            let _ = write!(o, r#"<p class="hint" role="note">{}</p>"#, esc(why));
            return o;
        }
    };
    let hits = v["hits"].as_array().cloned().unwrap_or_default();
    if hits.is_empty() {
        o.push_str(r#"<p class="empty">Nothing found.</p>"#);
    } else {
        o.push_str(r#"<ul class="search-hits">"#);
        for h in &hits {
            let node = h["node"].as_str().unwrap_or("?");
            let who = h["tab"].as_str().or(h["sessionId"].as_str()).unwrap_or("?");
            let agent = h["agentId"].as_str().map(|a| format!(" · subagent {}", esc(a))).unwrap_or_default();
            let when = h["timestamp"]
                .as_str()
                .map(|t| format!(r#" <time datetime="{0}">{0}</time>"#, esc(t)))
                .unwrap_or_default();
            let _ = write!(
                o,
                r#"<li><p class="hit-where"><a href="{}">{}@{}</a>{agent}{when}</p><p class="hit-text">{}</p><p class="hint">Read it: <code>fleetlayer transcript {}@{}{} --offset {}</code></p></li>"#,
                esc(&match h["sessionId"].as_str() {
                    Some(id) => format!("/sessions/{}/{}", enc(node), enc(id)),
                    None => format!("/sessions?node={}", enc(node)),
                }),
                esc(who),
                esc(node),
                esc(h["excerpt"].as_str().unwrap_or("")),
                esc(who),
                esc(node),
                h["agentId"].as_str().map(|a| format!(" --agent {}", esc(a))).unwrap_or_default(),
                h["offset"].as_u64().unwrap_or(0)
            );
        }
        o.push_str("</ul>");
    }
    let missing: Vec<String> = v["missing"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| format!("{} ({})", esc(m["node"].as_str().unwrap_or("?")), esc(m["why"].as_str().unwrap_or(""))))
        .collect();
    if !missing.is_empty() {
        let _ = write!(o, r#"<p class="hint" role="note">Not searched: {}.</p>"#, missing.join(", "));
    }
    let indexing: Vec<String> =
        v["indexing"].as_array().into_iter().flatten().filter_map(|n| n.as_str()).map(esc).collect();
    if !indexing.is_empty() {
        let _ = write!(
            o,
            r#"<p class="hint" role="note">Still indexing, so searched newest first rather than ranked: {}.</p>"#,
            indexing.join(", ")
        );
    }
    if v["partial"].as_bool() == Some(true) {
        o.push_str(r#"<p class="hint" role="note">There's more: narrow the text to see it.</p>"#);
    }
    o
}

/// Whether a session is held by `manager` (`none`: by no manager, a plain terminal).
fn held_by(x: &Session, manager: &str) -> bool {
    match x.manager.as_deref().filter(|m| !m.is_empty()) {
        Some(m) => m == manager,
        None => manager == "none",
    }
}

/// The Sessions page's filters: one node, one session manager (`none`: no manager), and the grouping (`status` to group
/// by state when sessions have projects).
#[derive(Default, Clone, Copy)]
pub struct SessionsFilter<'a> {
    pub node: Option<&'a str>,
    pub manager: Option<&'a str>,
    pub by: Option<&'a str>,
    /// Change settings: the panel open (`?settings=1`), this model's sessions ticked, and whether the viewer may.
    pub settings: bool,
    pub model: Option<&'a str>,
    pub can_change: bool,
}

impl SessionsFilter<'_> {
    /// The Sessions page's address with these filters, `node` and `manager` as given.
    fn href(&self, node: Option<&str>, manager: Option<&str>) -> String {
        let mut q = vec![];
        if let Some(m) = manager {
            q.push(format!("manager={}", enc(m)));
        }
        if let Some(n) = node {
            q.push(format!("node={}", enc(n)));
        }
        if let Some(b) = self.by {
            q.push(format!("by={}", enc(b)));
        }
        if q.is_empty() { "/sessions".into() } else { format!("/sessions?{}", q.join("&")) }
    }
}

fn manager_word(m: &str) -> &str {
    match m {
        "none" => "No manager",
        "rex" => "Rex",
        m => m,
    }
}

/// The questions its agent asked without stopping (sc-10503), as the phone marks them beside its name. Whoever they
/// are for: the Questions page shows only the viewer's.
fn questions_tag(x: &Session) -> String {
    match x.forms().len() {
        0 => String::new(),
        1 => r#" <a class="tag is-warn" href="/needs-you">Has a question</a>"#.into(),
        n => format!(r#" <a class="tag is-warn" href="/needs-you">Has {n} questions</a>"#),
    }
}

/// One session's line in a list, its model in the tag beside its name (its harness on hover) once it has said one.
fn session_row(x: &Session, now: i64) -> String {
    let tag = match x.model_name() {
        Some(m) => format!(r#"<span class="tag" title="{}">{}</span>"#, esc(x.harness()), esc(m)),
        None => format!(r#"<span class="tag">{}</span>"#, esc(&crate::usage::harness_word(x.harness()))),
    };
    format!(
        r#"<div class="row">{}<div class="row-body"><p class="row-title"><a class="row-link" href="/sessions/{}/{}">{}</a> {tag}{}</p><p class="row-sub">{}</p></div><div class="row-end"><span class="row-meta">{}</span></div></div>"#,
        session_dot(x),
        esc(&enc(&x.node)),
        esc(&enc(&x.session_id)),
        session_title(x),
        // A harness prompt's words; a question it asked is the "Has a question" tag after it, not said twice.
        // The usage-limit menu waits on nobody: a plain "Out of usage" tag, not the menu's question in amber.
        if x.status() == "limited" {
            format!(r#" <span class="tag">{}</span>"#, fleetlayer_protocol::copy::status::OUT_OF_USAGE)
        } else {
            x.prompt_line()
                .filter(|_| x.meta.prompt.as_ref().is_some_and(|p| !p.is_null()))
                .map(|p| format!(r#" <span class="tag is-warn">{}</span>"#, esc(&p)))
                .unwrap_or_default()
        } + &questions_tag(x)
            + &usage_tag(x)
            + if x.meta.restart_needed.as_ref().is_some_and(|r| !r.is_empty()) {
                r#" <span class="tag">Restart needed</span>"#
            } else {
                ""
            },
        esc(&[x.share_line(), x.parent_line(), x.sentence()].into_iter().flatten().collect::<Vec<_>>().join(" · ")),
        esc(&ago_iso(x.meta.status_changed_at.as_deref().or(x.updated_at.as_deref()), now)),
    )
}

const STATES: [(&str, &str); 6] = [
    ("blocked", fleetlayer_protocol::copy::status::NEEDS_YOU),
    ("working", fleetlayer_protocol::copy::status::WORKING),
    ("limited", fleetlayer_protocol::copy::status::OUT_OF_USAGE),
    ("idle", fleetlayer_protocol::copy::status::IDLE),
    ("done", fleetlayer_protocol::copy::status::FINISHED),
    ("unknown", fleetlayer_protocol::copy::status::OTHER),
];

pub fn sessions(s: &Snapshot, c: &Ctx, f: SessionsFilter) -> String {
    let (node, manager) = (f.node, f.manager);
    let mut o = errors(s);
    let live: Vec<&Session> = s
        .live_sessions()
        .filter(|x| node.is_none_or(|n| x.node == n) && manager.is_none_or(|m| held_by(x, m)))
        .collect();
    let where_ = node.map(|n| format!(" on {n}")).unwrap_or_else(|| " across the fleet".into());
    let in_ = match manager {
        Some("none") => " in a plain terminal".to_string(),
        Some(m) => format!(" in {}", manager_word(m)),
        None => String::new(),
    };
    // Nothing anywhere yet, and no filter to blame: what shows up here, and how to start one.
    if node.is_none() && manager.is_none() && s.live_sessions().next().is_none() {
        o.push_str(&page_head("Sessions", ""));
        o.push_str(&crate::first_run::no_sessions(s.nodes.iter().any(|n| n.online)));
        return o;
    }
    o.push_str(&crate::settings::head(&esc(&format!(
        "{} running{in_}{where_}.",
        plural(live.len(), "session", "sessions")
    ))));
    o.push_str(&crate::out_of_usage::line(s, c.now, "/sessions?by=status#s-limited"));
    let _ = write!(
        o,
        r#"<div class="sessions-tools">{}{}<a class="btn btn-sm btn-primary" href="/sessions/new{}">{}New session</a></div>{}"#,
        search_form(c.csrf, ""),
        crate::settings::button(s, f.can_change, f.settings),
        // Sessions on one machine: a new one there.
        node.map(|n| esc(&format!("?node={}", enc(n)))).unwrap_or_default(),
        icon("plus"),
        if f.settings && f.can_change { crate::settings::panel(s, c, f.model) } else { String::new() },
    );
    // The node filter keeps the manager filter, and the manager filter is one chip to take off.
    o.push_str(r#"<nav class="filters" aria-label="Filter by node">"#);
    if let Some(m) = manager {
        let _ = write!(
            o,
            r#"<a href="{}" class="filter-on" title="Show every manager's sessions">{} {}</a>"#,
            esc(&f.href(node, None)),
            esc(manager_word(m)),
            icon("x")
        );
    }
    let _ = write!(
        o,
        r#"<a href="{}"{}>All</a>"#,
        esc(&f.href(None, manager)),
        if node.is_none() { r#" aria-current="page""# } else { "" }
    );
    for n in &s.nodes {
        let count = s.sessions_on(&n.name).iter().filter(|x| manager.is_none_or(|m| held_by(x, m))).count();
        if count == 0 {
            continue;
        }
        let _ = write!(
            o,
            r#"<a href="{}"{}>{} <span class="count">{count}</span></a>"#,
            esc(&f.href(Some(&n.name), manager)),
            if node == Some(n.name.as_str()) { r#" aria-current="page""# } else { "" },
            esc(&n.name)
        );
    }
    o.push_str("</nav>");
    // Grouped by project when any session has one (its node has `projects:`), unless asked to group by state.
    let has_projects = live.iter().any(|x| x.meta.project.is_some());
    let by_project = has_projects && f.by != Some("status");
    if has_projects {
        let by = |b: Option<&'static str>| SessionsFilter { by: b, ..f }.href(node, manager);
        let _ = write!(
            o,
            r#"<nav class="filters filters-group" aria-label="Group by"><a href="{}"{}>By project</a><a href="{}"{}>By state</a></nav>"#,
            esc(&by(None)),
            if by_project { r#" aria-current="page""# } else { "" },
            esc(&by(Some("status"))),
            if by_project { "" } else { r#" aria-current="page""# },
        );
    }
    let rank = |x: &Session| STATES.iter().position(|(st, _)| *st == x.status()).unwrap_or(STATES.len());
    let groups: Vec<(String, String, Vec<&Session>)> = if by_project {
        s.project_order(&live)
            .into_iter()
            .enumerate()
            .map(|(i, p)| {
                let mut g: Vec<&Session> = live
                    .iter()
                    .copied()
                    .filter(|x| match x.meta.project.as_deref() {
                        Some(xp) => xp == p,
                        None => p == "Other",
                    })
                    .collect();
                // Waiting first, then working, idle and done; the newest change first within each.
                g.sort_by_key(|x| (rank(x), std::cmp::Reverse(x.meta.status_changed_at.clone())));
                (format!("p-{i}"), p, g)
            })
            .collect()
    } else {
        STATES
            .iter()
            .map(|(st, title)| {
                let mut g: Vec<&Session> = live.iter().copied().filter(|x| x.status() == *st).collect();
                g.sort_by_key(|x| std::cmp::Reverse(x.meta.status_changed_at.clone()));
                (format!("s-{st}"), title.to_string(), g)
            })
            .collect()
    };
    for (id, title, group) in groups {
        if group.is_empty() {
            continue;
        }
        let _ = write!(
            o,
            r#"<section aria-labelledby="{id}">{}<div class="list">"#,
            sec_head(&id, &title, Some(group.len()), None)
        );
        for x in group {
            o.push_str(&session_row(x, c.now));
        }
        o.push_str("</div></section>");
    }
    if live.is_empty() {
        o.push_str(&crate::first_run::quiet(crate::first_run::sessions::FILTERED));
    }
    o
}

// ------------------------------------------------------------------ events

pub fn events(s: &Snapshot, c: &Ctx) -> String {
    let mut o = errors(s);
    o.push_str(&page_head(
        "Events",
        "The newest hundred: webhooks, CI results, schedules and anything else published to a channel, and who each reached.",
    ));
    o.push_str(r#"<div class="list">"#);
    for e in &s.events {
        o.push_str(&event_row(e, c.now, false));
    }
    if s.events.is_empty() {
        o.push_str(&empty(
            "No events yet",
            "Point a webhook at the control plane, or subscribe a session to CI results.",
        ));
    }
    o.push_str("</div>");
    o
}

// ------------------------------------------------------------------ access

/// The devices that approve with Touch ID or Face ID, on the Access page: a new one is listed at once, and one nobody
/// meant to add can be removed while its first ten minutes run. Nothing when there are none.
pub fn approver_devices(s: &Snapshot, c: &Ctx) -> String {
    let now = c.now;
    let mut o = String::new();
    if !s.approver_keys.is_empty() {
        o.push_str(r#"<section aria-labelledby="keys-h">"#);
        o.push_str(&sec_head("keys-h", "Approving devices", Some(s.approver_keys.len()), None));
        o.push_str(r#"<div class="list">"#);
        for k in &s.approver_keys {
            let state = match (k.status.as_str(), k.usable_at) {
                ("pending", _) => "Waiting for its person's passkey.".to_string(),
                ("active", Some(u)) if u > now => {
                    format!("New: approves from {}. Not yours? Remove it now.", until(u, now))
                }
                _ => k
                    .last_used_at
                    .map(|t| format!("Last used {}.", ago(t, now)))
                    .unwrap_or_else(|| "Not used yet.".into()),
            };
            let remove = if c.can_act {
                format!(
                    r#"<form class="row-actions" method="post" action="/_/approver_keys/{}/remove"><input type="hidden" name="csrf" value="{}"><button class="btn btn-sm">Remove</button></form>"#,
                    esc(&enc(&k.id)),
                    esc(c.csrf)
                )
            } else {
                String::new()
            };
            let _ = write!(
                o,
                r#"<div class="row">{}<div class="row-body"><p class="row-title">{} <span class="row-meta">person:{}, from {}</span></p><p class="row-sub">{} Fingerprint {}.</p></div><div class="row-end">{}</div></div>"#,
                tile("key", if k.usable_at.is_some_and(|u| u > now) { "warn" } else { "" }),
                esc(&k.name),
                esc(&k.handle),
                esc(&k.node),
                esc(&state),
                esc(&k.sign_fingerprint),
                remove
            );
        }
        o.push_str("</div></section>");
    }

    o
}

pub fn access(s: &Snapshot, c: &Ctx) -> String {
    let now = c.now;
    let mut o = errors(s);
    o.push_str(&page_head(
        "Access",
        "How you're told of shares and mentions, roles that stay off until someone opens a window for them, and the approvals that still hold.",
    ));
    if let Some(n) = &s.notifications {
        o.push_str(&notifications(n, c));
    }

    o.push_str(r#"<section aria-labelledby="win-h">"#);
    o.push_str(&sec_head("win-h", "Admin windows", None, None));
    o.push_str(r#"<div class="list">"#);
    if s.windows.is_empty() {
        o.push_str(&empty("No windowed roles",
            "A role can stay switched off until you <a href=\"https://fleetlayer.ai/docs/guides/admin-window/\">open a timed window for it</a>.",
        ));
    }
    for w in &s.windows {
        let (t, line) = match w.state.as_str() {
            "open" => (
                tile("lock-open", "accent"),
                format!("Open, closes {}.", w.ends_at.map(|e| until(e, now)).unwrap_or_default()),
            ),
            "pending" => (tile("key", "warn"), "Asked for: approve it under Needs you.".to_string()),
            _ => (tile("lock-open", ""), format!("Off. Opens for up to {} at a time.", duration_words(w.longest_ms))),
        };
        let _ = write!(
            o,
            r#"<div class="row">{t}<div class="row-body"><p class="row-title">{}</p><p class="row-sub">{}</p></div><div class="row-end">{}</div></div>"#,
            addr(&w.role),
            esc(&line),
            if w.state == "open" { close_button(&w.role, w.may_close, c) } else { String::new() }
        );
    }
    o.push_str("</div></section>");

    // What holds now before the history (the craftsman, sc-10504).
    o.push_str(&held_approvals(s, c));
    o.push_str(&recent_windows(s, now));
    o
}

fn duration_words(ms: i64) -> String {
    let m = ms / 60_000;
    if m >= 120 && m % 60 == 0 {
        format!("{} hours", m / 60)
    } else if m == 60 {
        "an hour".into()
    } else {
        format!("{m} minutes")
    }
}

// ------------------------------------------------------------------ readings

pub fn readings(s: &Snapshot, c: &Ctx) -> String {
    let mut o = errors(s);
    o.push_str(&page_head(
        "Readings",
        "The newest numbers each node publishes: account usage, token health, plugin status and the rest.",
    ));
    let mut kinds: Vec<&str> = s.readings.iter().map(|r| r.kind.as_str()).collect();
    kinds.sort_unstable();
    kinds.dedup();
    for (i, k) in kinds.iter().enumerate() {
        let id = format!("r-{i}");
        let _ = write!(
            o,
            r#"<section aria-labelledby="{id}"><div class="sec-head"><h2 id="{id}" class="mono">{}</h2></div><div class="list"><div class="table-wrap"><table><thead><tr><th>Key</th><th>From</th><th>When</th><th>Reading</th></tr></thead><tbody>"#,
            esc(k)
        );
        for r in s.readings.iter().filter(|r| r.kind == *k) {
            let _ = write!(
                o,
                r#"<tr><td>{}</td><td>{}</td><td class="nowrap">{}</td><td>{}</td></tr>"#,
                addr(&r.key),
                addr(&r.node),
                esc(&ago_iso(Some(&r.at), c.now)),
                reading_cell(k, &r.data)
            );
        }
        o.push_str("</tbody></table></div></div></section>");
    }
    if s.readings.is_empty() {
        let _ = write!(
            o,
            r#"<div class="list">{}</div>"#,
            empty("No readings yet", "Nodes publish them as their plugins report.")
        );
    }
    o
}

fn reading_cell(kind: &str, data: &serde_json::Value) -> String {
    match kind {
        "node.status" => {
            let n = data["plugins"].as_array().map(Vec::len).unwrap_or(0);
            match data["problem"].as_str() {
                Some(p) => format!(r#"<span class="is-bad">{}</span>"#, esc(p)),
                None => esc(&format!("healthy, {}", plural(n, "plugin", "plugins"))),
            }
        }
        "plugin.status" => match data["problem"].as_str() {
            Some(p) => format!(r#"<span class="is-bad">{}</span>"#, esc(p)),
            // A plugin that's fine can still say why it looks quiet (a laptop's herdr that isn't running).
            None => data["detail"]["note"].as_str().map_or_else(|| "ok".into(), |n| format!("ok: {}", esc(n))),
        },
        _ => {
            // Percentages as the hub's meters; anything else as compact JSON.
            if let Some(obj) = data.as_object()
                && !obj.is_empty()
                && obj.values().all(|v| v.as_f64().is_some_and(|f| (0.0..=100.0).contains(&f)))
            {
                let mut o = String::from(r#"<div class="meters">"#);
                for (k, v) in obj {
                    let f = v.as_f64().unwrap_or(0.0);
                    let tone = if f >= 90.0 {
                        " is-bad"
                    } else if f >= 75.0 {
                        " is-warn"
                    } else {
                        ""
                    };
                    let _ = write!(
                        o,
                        r#"<div class="meter{tone}"><span>{}</span><span class="bar"><i style="--pct:{f:.0}%"></i></span><span class="pct">{f:.0}%</span></div>"#,
                        esc(k)
                    );
                }
                o.push_str("</div>");
                o
            } else {
                let t: String = data.to_string().chars().take(240).collect();
                format!(r#"<code class="json">{}</code>"#, esc(&t))
            }
        }
    }
}

// ------------------------------------------------------------------ one session

/// What a session is doing, for its page's head and for each update the chat asks for: its status, its harness,
/// what it waits on, who shared it and its parent, and since when.
pub fn session_status(x: &Session, now: i64) -> String {
    let mut sub = vec![format!(r#"{} {}"#, session_dot(x), esc(status_word(x.status())))];
    sub.push(esc(&crate::usage::harness_word(x.harness())));
    if let Some(m) = x.model_name() {
        sub.push(esc(m));
    }
    if let Some(p) = x.prompt_line() {
        sub.push(format!(r#"<span class="tag is-warn" title="{0}">{0}</span>"#, esc(&p)));
    }
    if let Some(p) = x.share_line() {
        sub.push(esc(&p));
    }
    if let Some(p) = x.parent_line() {
        sub.push(esc(&p));
    }
    sub.push(esc(&ago_iso(x.meta.status_changed_at.as_deref().or(x.updated_at.as_deref()), now)));
    // Its turn ended but work it started goes on: said after the rest, so it doesn't read as all done (sc-12024), and
    // last, so on a phone it takes the second line whole rather than cutting off how long ago. Named under Details.
    let bg = x.background_running().len();
    if bg > 0 && matches!(x.status(), "idle" | "done") {
        sub.push(format!(
            r#"<span class="session-bg">{} running in the background</span>"#,
            if bg == 1 { "1 task".to_string() } else { format!("{bg} tasks") }
        ));
    }
    // Each dot stays with the item after it, so a wrapped line never ends on one (the craftsman, 10 Dec).
    sub.join(" ·&nbsp;")
}

/// The line at the end of the conversation while the agent works, as the phone's and the chat reference's
/// (sc-12024): three squares with light running through them, "Working · 12s" counting from the turn's start, and the
/// tool running now. Always the `#chat-working` element, hidden while it doesn't work: the chat's live updates set its
/// parts in place (never redraw it, so the squares never start over) and the page's script ticks the time.
pub fn working_line(x: &Session, items: &[serde_json::Value], now: i64) -> String {
    let working = x.status() == "working";
    let secs = working_secs(x, now);
    let tool = if working { crate::chat::running(items) } else { None };
    format!(
        r#"<p class="chat-working" id="chat-working" role="status" data-elapsed="{}"{}{}><span class="working-sq" aria-hidden="true"><i></i><i></i><i></i></span><span><b>{}</b><span class="chat-working-time"{}> · {}</span><span class="chat-working-tool"{}> · running <code>{}</code></span></span></p>"#,
        secs.map(|s| s.to_string()).unwrap_or_default(),
        // A frozen demo's clock doesn't move, so neither does the time (its screenshots stay the same run after run).
        if frozen() { r#" data-still="""# } else { "" },
        if working { "" } else { " hidden" },
        fleetlayer_protocol::copy::status::WORKING,
        if secs.is_none() { " hidden" } else { "" },
        secs.map(crate::chat::duration_words).unwrap_or_default(),
        if tool.is_none() { " hidden" } else { "" },
        esc(tool.as_deref().unwrap_or_default()),
    )
}

/// How long the turn has run, by the dashboard's clock (the page counts on from it with its own, so a browser whose
/// clock differs still shows the right time), or none when the agent isn't working or nobody said when it started.
pub fn working_secs(x: &Session, now: i64) -> Option<i64> {
    x.working_since().and_then(iso_ms).map(|t| ((now - t) / 1000).max(0))
}

/// Whether the chat should look again soon: the session is working (or its status is unknown).
pub fn session_busy(x: &Session) -> bool {
    !matches!(x.status(), "idle" | "done" | "blocked" | "limited")
}

/// What a session's page shows besides its conversation: the Share pane (inside Details), whether Details opens, and
/// what goes under the newest messages (the queue and the message box).
pub struct SessionParts<'a> {
    pub sharing: &'a str,
    pub details_open: bool,
    /// What waits on the person at the end of the conversation (its questions and its prompt): cards in the chat's
    /// flow, reached by scrolling like any message, never pinned over it.
    pub waiting: &'a str,
    pub foot: &'a str,
}

/// A session's own page (sc-9814): its chat, live, with what it is (folder, ID, handoffs) folded away above it.
/// `transcript`: the timeline, read as the person signed in (or why it can't be), or none when the page goes first and
/// its script reads it over an outline (`/chat?tail=1`, sc-12016; `?full=1` without script); `handoffs` the ones this
/// session is an end of, as that person may see them; `before`, the earlier page shown (the pager without script);
/// `sharing`, the Share pane in Details, which `details_open` opens; `composer`, the queue and the message box.
pub fn session_page(
    x: &Session,
    c: &Ctx,
    transcript: Option<Result<&serde_json::Value, &str>>,
    handoffs: &[serde_json::Value],
    before: Option<u64>,
    parts: SessionParts,
) -> String {
    let SessionParts { sharing, details_open, waiting, foot: composer } = parts;
    let mut o = String::new();
    let _ = write!(
        o,
        r#"<p class="crumbs"><a href="/sessions">Sessions</a> / <a href="/sessions?node={}">{}</a></p>"#,
        esc(&enc(&x.node)),
        esc(&x.node)
    );

    // What it is, folded: the chat is what the page is for.
    let mut facts = String::new();
    if let Some(s) = x.sentence() {
        let _ = write!(facts, r#"<p class="session-sentence">{}</p>"#, esc(&s));
    }
    let _ = write!(facts, r#"<dl class="facts"><dt>Session</dt><dd class="mono">{}</dd>"#, esc(&x.session_id));
    if let Some(cwd) = &x.cwd {
        let _ = write!(facts, r#"<dt>Folder</dt><dd class="mono">{}</dd>"#, esc(cwd));
    }
    let bg = x.background_running();
    if !bg.is_empty() {
        let _ = write!(
            facts,
            r#"<dt>Running in the background</dt><dd><ul class="session-bg-list">{}</ul></dd>"#,
            bg.iter().map(|b| format!("<li>{}</li>", esc(b))).collect::<String>()
        );
    }
    let _ = write!(
        facts,
        r#"<dt>Read it</dt><dd><code>fleetlayer transcript {}@{}</code></dd></dl>"#,
        esc(&x.session_id),
        esc(&x.node)
    );
    if !handoffs.is_empty() {
        let _ = write!(
            facts,
            r#"<section aria-labelledby="s-handoffs">{}<div class="list">"#,
            sec_head("s-handoffs", "Handoffs", Some(handoffs.len()), None)
        );
        for h in handoffs {
            facts.push_str(&handoff_parts::row(h, &x.session_id, c.now));
        }
        facts.push_str("</div></section>");
    }
    // The head stays at the top while the conversation scrolls under it, with Details at its right (sc-9814).
    let _ = write!(
        o,
        r#"<header class="session-top"><div class="session-title"><h1>{name}</h1><p class="summary" id="session-status" aria-live="polite">{}</p></div><details class="session-details"{}><summary class="btn btn-sm">{}Details</summary><div class="session-details-body">{facts}{sharing}</div></details></header>"#,
        session_status(x, c.now),
        if details_open { " open" } else { "" },
        icon("list-details"),
        name = crate::names::session_title(x),
    );

    // Its machine runs no plugin for its harness: say why its conversation can't be read, and the fix (sc-12591)
    if let Some(why) = x.missing_plugin() {
        let _ = write!(
            o,
            r#"<div class="notice is-warn" role="note">{}<div><p class="notice-text"><strong>Its machine has no plugin for it.</strong> {}</p></div></div>"#,
            icon("alert-triangle"),
            esc(why)
        );
    }
    let w = crate::chat::Where { node: &x.node, id: &x.session_id };
    let here = format!("/sessions/{}/{}", enc(&x.node), enc(&x.session_id));
    match transcript {
        None => {
            let _ = write!(
                o,
                r#"<section class="chat" aria-label="Conversation" data-chat="{}/chat" data-epoch="" data-offset="0" data-busy="{}" data-load="tail" data-node="{}"><div class="chat-scroll" tabindex="0"><ol class="chat-rows" aria-busy="true"></ol><div class="chat-loading" role="status" aria-label="Reading the conversation"><i class="bone"></i><i class="bone is-you"></i><i class="bone is-long"></i><i class="bone"></i></div><noscript><p class="chat-older"><a class="btn btn-sm" href="{}?full=1">Show the conversation</a></p></noscript>{waiting}{}</div><div class="chat-foot"><button type="button" class="chat-jump btn btn-sm" hidden>{}Latest</button>{composer}</div></section>"#,
                esc(&w_base(&w)),
                session_busy(x),
                esc(&x.node),
                esc(&here),
                working_line(x, &[], c.now),
                icon("arrow-down")
            );
        }
        Some(Err(why)) => {
            let _ = write!(
                o,
                r#"<section class="chat" aria-label="Conversation"><p class="hint" role="note">{}</p></section>"#,
                esc(why)
            );
        }
        Some(Ok(t)) => {
            let items = t["items"].as_array().cloned().unwrap_or_default();
            let offset = t["offset"].as_u64().unwrap_or(0);
            let live = before.is_none();
            let _ = write!(
                o,
                r#"<section class="chat" aria-label="Conversation"{}>"#,
                if live {
                    format!(
                        r#" data-chat="{}/chat" data-epoch="{}" data-offset="{offset}" data-busy="{}""#,
                        esc(&w_base(&w)),
                        esc(t["epoch"].as_str().unwrap_or_default()),
                        session_busy(x)
                    )
                } else {
                    String::new()
                }
            );
            o.push_str(r#"<div class="chat-scroll" tabindex="0">"#);
            if offset > 0 {
                let _ = write!(
                    o,
                    r#"<p class="chat-older"><a class="btn btn-sm" href="{}?before={offset}">Earlier messages</a></p>"#,
                    esc(&here)
                );
            } else if !items.is_empty() {
                o.push_str(r#"<p class="chat-start">The start of the conversation.</p>"#);
            }
            let shown = crate::chat::with_move(items.clone(), x.moved.as_ref());
            let rows = crate::chat::rows(&shown, !session_busy(x));
            let _ = write!(o, r#"<ol class="chat-rows">{}</ol>"#, crate::chat::rows_html(&rows, &w));
            if items.is_empty() {
                o.push_str(r#"<p class="empty chat-empty">Nothing said yet.</p>"#);
            }
            if live {
                o.push_str(waiting);
                o.push_str(&working_line(x, &items, c.now));
            }
            if !live {
                let _ = write!(
                    o,
                    r#"<p class="chat-older"><a class="btn btn-sm" href="{}">Newest messages</a></p>"#,
                    esc(&here)
                );
            }
            o.push_str("</div>");
            if live {
                let _ = write!(
                    o,
                    r#"<div class="chat-foot"><button type="button" class="chat-jump btn btn-sm" hidden>{}Latest</button>{composer}</div>"#,
                    icon("arrow-down")
                );
            }
            o.push_str("</section>");
        }
    }
    o
}

/// What waits in a session's queue (the person's and others' messages it reads when its turn ends), with Send now when
/// the person may act: the line above the message box, which the chat's live updates replace.
pub fn session_queue(x: &Session, base: &str, csrf: &str, can_say: bool) -> String {
    let queued = x.meta.queued.as_deref().unwrap_or_default();
    let mut o = String::from(r#"<div class="chat-queue" id="chat-queue">"#);
    if !queued.is_empty() {
        let _ = write!(
            o,
            r#"<p class="chat-queue-head">{} waiting in its queue</p><ol class="chat-queue-list">"#,
            if queued.len() == 1 { "1 message".to_string() } else { format!("{} messages", queued.len()) }
        );
        for q in queued {
            let _ = write!(o, r#"<li class="chat-queued">{}</li>"#, esc(q["text"].as_str().unwrap_or_default()));
        }
        o.push_str("</ol>");
        if can_say {
            let _ = write!(
                o,
                r#"<form method="post" action="{}/send-now" class="chat-queue-act"><input type="hidden" name="csrf" value="{}"><button type="submit" class="btn btn-sm">Send now</button></form>"#,
                esc(base),
                esc(csrf)
            );
        }
    }
    o.push_str("</div>");
    o
}

/// The message box under the chat (sc-9814, stage 2): words go in as the person's own, through the control plane's
/// say, as the phone's do. `can_say` is why it can't be used, when it can't (no person, or no delegate token);
/// `note`, what the last send did (`Ok`) or why it didn't go (`Err`), when the page shows it without script;
/// `draft_owner`, whose unsent draft the browser keeps (one person's never shows to the next on a shared browser).
/// Pictures (sc-9814, stage 4) are added with script only (pick, paste or drop), within what the session takes: the
/// button stays hidden until the page's script shows it.
pub fn composer(
    x: &Session,
    base: &str,
    csrf: &str,
    draft_owner: &str,
    can_say: Result<(), &str>,
    note: Option<Result<&str, &str>>,
) -> String {
    let pics = crate::pictures::limits(x);
    let files = crate::pictures::file_limits(x);
    if let Some(w) = can_say.err() {
        return format!(r#"<p class="hint composer-off" role="note">{}</p>"#, esc(w));
    }
    let note_html = match note {
        Some(Ok(m)) => format!(r#"<span class="is-ok">{}</span>"#, esc(m)),
        Some(Err(m)) => format!(r#"<span class="is-bad">{}</span>"#, esc(m)),
        None => String::new(),
    };
    format!(
        r#"<form class="composer" method="post" action="{base}/say" data-draft="{draft}"{pic_data}{file_data}><input type="hidden" name="csrf" value="{csrf}"><ul class="composer-pics" aria-label="{to_send}" hidden></ul><div class="composer-box">{attach}<label class="sr-only" for="say-text">Message to {tab}</label><textarea id="say-text" class="composer-text" name="text" rows="1" maxlength="100000" placeholder="Message {tab}" required></textarea><div class="composer-actions"><button type="submit" class="btn btn-sm composer-stop" formaction="{base}/interrupt" formnovalidate{stop_hidden}>{stop_icon}<span class="composer-stop-word">Stop</span></button><button type="submit" class="btn btn-sm btn-primary composer-send">Send</button></div></div><p class="composer-note" role="status" aria-live="polite">{note_html}</p></form>"#,
        base = esc(base),
        draft = esc(&format!("{}/{}/{}", draft_owner, x.node, x.session_id)),
        csrf = esc(csrf),
        tab = esc(&x.name()),
        stop_hidden = if session_busy(x) { "" } else { " hidden" },
        stop_icon = icon("player-pause"),
        pic_data = pics
            .map(|l| format!(
                r#" data-pics-max="{}" data-pic-bytes="{}""#,
                l.max,
                l.max_bytes.min(l.total_bytes / l.max)
            ))
            .unwrap_or_default(),
        file_data = files
            .map(|l| format!(
                r#" data-files-max="{}" data-file-bytes="{}" data-all-bytes="{}""#,
                l.max, l.max_bytes, l.total_bytes
            ))
            .unwrap_or_default(),
        to_send = if files.is_some() { "Pictures and files to send" } else { "Pictures to send" },
        attach = match (pics.is_some(), files.is_some()) {
            // Any file: pictures among them are still shrunk and sent as pictures.
            (_, true) => format!(
                r#"<button type="button" class="composer-attach" aria-label="Add pictures or files" title="Add pictures or files (or paste or drop them)" hidden>{}</button><input type="file" class="composer-file" multiple hidden tabindex="-1">"#,
                icon("paperclip")
            ),
            (true, false) => format!(
                r#"<button type="button" class="composer-attach" aria-label="Add pictures" title="Add pictures (or paste or drop them)" hidden>{}</button><input type="file" class="composer-file" accept="image/png,image/jpeg,image/gif,image/webp,image/heic" multiple hidden tabindex="-1">"#,
                icon("photo-plus")
            ),
            (false, false) => String::new(),
        },
    )
}

fn w_base(w: &crate::chat::Where) -> String {
    format!("/_/sessions/{}/{}", enc(w.node), enc(w.id))
}

#[path = "views_access.rs"]
mod access_parts;
#[path = "views_handoff.rs"]
mod handoff_parts;
use access_parts::{held_approvals, notifications, recent_windows};

#[cfg(test)]
#[path = "views_tests.rs"]
mod tests;
