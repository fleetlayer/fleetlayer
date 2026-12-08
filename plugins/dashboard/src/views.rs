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

/// What the agent wrote on a sensitive tool's request, labelled as its words (a control plane keeps it apart from the
/// detail it wrote itself), or nothing.
fn agent_words(a: &Approval) -> String {
    match a.agent_detail.as_deref().filter(|d| !d.trim().is_empty()) {
        Some(d) => format!("<p class=\"row-sub\">Written by the agent:</p>{}", short_or_block(d, esc)),
        None => String::new(),
    }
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

/// "just now", "4 min ago", "3 h ago", "2 days ago".
pub fn ago(ms: i64, now: i64) -> String {
    let s = (now - ms).max(0) / 1000;
    match s {
        0..=44 => "just now".into(),
        45..=3599 => format!("{} min ago", (s + 30) / 60),
        3600..=86_399 => format!("{} h ago", s / 3600),
        _ => {
            let d = s / 86_400;
            format!("{d} day{} ago", if d == 1 { "" } else { "s" })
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
fn sentence(s: &str) -> String {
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

/// Parts of a sentence (fleetlayer_protocol::plain) as HTML, styled the same on every surface: a name in sans, a
/// computer in grey, code in mono.
pub fn parts_html(parts: &[fleetlayer_protocol::plain::Part]) -> String {
    use fleetlayer_protocol::plain::Part;
    parts
        .iter()
        .map(|p| match p {
            Part::Text(t) => esc(t),
            Part::Name(n) => format!(r#"<span class="nm">{}</span>"#, esc(n)),
            Part::Machine(m) => format!(r#"<span class="mach">{}</span>"#, esc(m)),
            Part::Code(c) => format!("<code>{}</code>", esc(c)),
        })
        .collect()
}

/// A principal in plain words (`-@laptop` as "laptop", `plugin:x@laptop` as "the x plugin on laptop", `a@b` as "a on
/// b"), the raw form kept as its tooltip.
///
/// Standing on its own (a title, a meta line), a name's styling marks it, so the quotes plain text puts round a name an
/// agent chose are left off; inside a sentence ([`parts_html`] alone) they stay, the only marker there.
pub fn addr(a: &str) -> String {
    use fleetlayer_protocol::plain::Part;
    let bare = |s: &str| s.strip_prefix('\u{201C}').and_then(|s| s.strip_suffix('\u{201D}')).unwrap_or(s).to_string();
    let parts: Vec<Part> = fleetlayer_protocol::plain::principal_parts(a)
        .into_iter()
        .map(|p| match p {
            Part::Name(n) => Part::Name(bare(&n)),
            Part::Machine(m) => Part::Machine(bare(&m)),
            Part::Code(c) => Part::Code(bare(&c)),
            text => text,
        })
        .collect();
    if fleetlayer_protocol::plain::plain_text(&parts) == a {
        format!(r#"<span class="named">{}</span>"#, parts_html(&parts))
    } else {
        format!(r#"<span class="named" title="{}">{}</span>"#, esc(a), parts_html(&parts))
    }
}

/// A session standing alone (a row's title): its name, and the computer it's on in grey (copy.toml's voice), its
/// address as the tooltip.
pub fn session_title(x: &Session) -> String {
    format!(
        r#"<span class="named" title="{}"><span class="nm">{}</span> <span class="mach">{}</span></span>"#,
        esc(&x.address()),
        esc(&fleetlayer_protocol::plain::one_line(&x.name())),
        esc(&x.node),
    )
}

/// Who's asking, standing alone as a request's title: a session is its name with the computer in grey beside it, as
/// in every other row (copy.toml's voice); anyone else is named as [`addr`] names them.
fn asker_title(from: &str) -> String {
    match from.rsplit_once('@') {
        Some((tab, node)) if !tab.contains(':') && !matches!(tab, "-" | "*" | "") => format!(
            r#"<span class="named" title="{}"><span class="nm">{}</span> <span class="mach">{}</span></span>"#,
            esc(from),
            esc(&fleetlayer_protocol::plain::one_line(tab)),
            esc(&fleetlayer_protocol::plain::one_line(node)),
        ),
        _ => addr(from),
    }
}

/// The line under a request's title: what it asks ("Wants to use laptop's browser", its terms on hover), then the
/// detail its asker gave, `one` making a one-line detail.
fn ask_sub(a: &crate::model::Approval, one: impl Fn(&str) -> String) -> String {
    let ask = format!(
        r#"<span title="{}">{}</span>"#,
        esc(&format!("{} {} {}", a.from, a.verb, a.to)),
        parts_html(&fleetlayer_protocol::plain::ask_predicate_parts(&a.verb, &a.to))
    );
    let detail = a.detail.as_deref().unwrap_or("");
    if detail.trim().is_empty() {
        ask
    } else if detail.trim_end().contains('\n') {
        format!("<p>{ask}</p>{}", detail_block(detail))
    } else {
        format!("{ask} · {}", one(detail))
    }
}

fn approval_buttons(id: &str, verb: &str, strong: bool, may_decide: bool, c: &Ctx) -> String {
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
    let online_machines = machines.iter().filter(|(_, ns)| ns.iter().any(|n| n.online)).count();
    let live: Vec<&Session> = s.live_sessions().collect();
    let working = live.iter().filter(|x| x.status() == "working").count();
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

    // What needs the person, most urgent first, above everything else on the page.
    if waiting + problems + windows.len() > 0 {
        o.push_str(r#"<section aria-labelledby="needs">"#);
        o.push_str(&sec_head("needs", "Needs you", Some(waiting + problems + windows.len()), None));
        o.push_str(r#"<div class="list">"#);
        for b in &blocked {
            let _ = write!(
                o,
                r#"<div class="row">{}<div class="row-body"><p class="row-title">{}</p><p class="row-sub">{}</p></div><div class="row-end"><span class="row-meta">{}</span></div></div>"#,
                tile("message-question", "warn"),
                session_title(b),
                // What it waits for, then what it's doing: the name stands alone as the title.
                esc(&[b.prompt_line(), b.sentence()].into_iter().flatten().collect::<Vec<_>>().join(" · ")),
                esc(&ago_iso(b.meta.status_changed_at.as_deref(), now)),
            );
        }
        for a in &approvals {
            let _ = write!(
                o,
                r#"<div class="row">{}<div class="row-body"><p class="row-title">{}</p><div class="row-sub">{}{}</div></div><div class="row-end"><span class="row-meta">{}</span>{}</div></div>"#,
                tile("key", "warn"),
                asker_title(&a.from),
                ask_sub(a, esc),
                agent_words(a),
                esc(&ago(a.created_at, now)),
                approval_buttons(&a.id, &a.verb, a.strong, a.may_decide, c),
            );
        }
        for w in &windows {
            let _ = write!(
                o,
                r#"<div class="row">{}<div class="row-body"><p class="row-title">The {} window is open</p><p class="row-sub">It closes by itself {}.</p></div><div class="row-end">{}</div></div>"#,
                tile("lock-open", "accent"),
                addr(&w.role),
                esc(&w.ends_at.map(|e| until(e, now)).unwrap_or_default()),
                close_button(&w.role, w.may_close, c),
            );
        }
        for n in &offline {
            let _ = write!(
                o,
                r#"<div class="row">{}<div class="row-body"><p class="row-title">{} is offline</p><p class="row-sub">Last heard from {}.</p></div></div>"#,
                tile("server-off", "bad"),
                addr(&n.name),
                esc(&n.last_seen_at.map(|t| ago(t, now)).unwrap_or_else(|| "never".into())),
            );
        }
        for (node, plugin, why) in &plugin_problems {
            let _ = write!(
                o,
                r#"<div class="row">{}<div class="row-body"><p class="row-title">{} is failing on {}</p><p class="row-sub">{}</p></div></div>"#,
                tile("plug-x", "bad"),
                addr(plugin),
                addr(&format!("-@{node}")),
                esc(why),
            );
        }
        o.push_str("</div></section>");
    }

    // A computer and no session yet: one line on what to do next, then the computer with its one button, without
    // the numbers and lists that would all read zero.
    if first {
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

    // The four numbers, as one strip.
    let cell = |href: &str, label: &str, value: usize, rest: String, tone: &str| {
        format!(
            r#"<div class="cell{}"><dt><a href="{href}">{}</a></dt><dd><span class="big">{value}</span> <span class="rest">{}</span></dd></div>"#,
            if tone.is_empty() { String::new() } else { format!(" is-{tone}") },
            esc(label),
            esc(&rest)
        )
    };
    let _ = write!(
        o,
        r#"<dl class="strip" aria-label="At a glance">{}{}{}{}</dl>"#,
        cell("/machines", "Machines online", online_machines, format!("of {}", machines.len()), ""),
        cell("/sessions", "Sessions", live.len(), format!("{working} working"), ""),
        cell(
            "/approvals",
            fleetlayer_protocol::copy::status::NEEDS_YOU,
            waiting,
            format!(
                "{}, {}",
                plural(blocked.len(), "prompt", "prompts"),
                plural(approvals.len(), "request", "requests")
            ),
            if waiting > 0 { "warn" } else { "" }
        ),
        cell(
            "/machines",
            "Problems",
            problems,
            if problems == 0 {
                "all healthy".into()
            } else {
                format!("{} offline, {} failing", offline.len(), plugin_problems.len())
            },
            if problems > 0 { "bad" } else { "" }
        ),
    );

    o.push_str(r#"<div class="split"><div class="split-main">"#);

    // Machines.
    o.push_str(r#"<section aria-labelledby="machines-h">"#);
    o.push_str(&sec_head("machines-h", "Machines", Some(machines.len()), Some(("/machines", "Details"))));
    o.push_str(&machine_list(s, &machines, now, None));
    o.push_str("</section>");

    // Sessions shared with them on machines they can't see: in no machine above.
    let shared = s.shared_sessions();
    if !shared.is_empty() {
        o.push_str(r#"<section aria-labelledby="shared-h">"#);
        o.push_str(&sec_head("shared-h", "Shared with you", Some(shared.len()), None));
        o.push_str(r#"<div class="list">"#);
        for x in &shared {
            let _ = write!(
                o,
                r#"<div class="row">{}<div class="row-body"><p class="row-title"><a class="row-link" href="/sessions/{}/{}">{}</a></p><p class="row-sub">{}</p></div><div class="row-end"><span class="row-meta">{}</span></div></div>"#,
                session_dot(x),
                esc(&enc(&x.node)),
                esc(&enc(&x.session_id)),
                session_title(x),
                esc(&[x.share_line(), x.sentence()].into_iter().flatten().collect::<Vec<_>>().join(" · ")),
                esc(&ago_iso(x.meta.status_changed_at.as_deref().or(x.updated_at.as_deref()), now)),
            );
        }
        o.push_str("</div></section>");
    }
    o.push_str("</div>");

    // The side column: what's arriving, and what's being worked on.
    o.push_str(r#"<aside class="split-side">"#);
    o.push_str(r#"<section aria-labelledby="events-h">"#);
    o.push_str(&sec_head("events-h", "Events", None, Some(("/events", "All events"))));
    o.push_str(r#"<div class="list">"#);
    for e in s.events.iter().take(7) {
        o.push_str(&event_row(e, now, true));
    }
    if s.events.is_empty() {
        o.push_str(&empty("No events yet", "Webhooks, CI results and schedules show here as they arrive."));
    }
    o.push_str("</div></section>");

    let mut active: Vec<&&Session> = live.iter().filter(|x| x.status() == "working").collect();
    active.sort_by_key(|x| std::cmp::Reverse(x.meta.status_changed_at.clone()));
    o.push_str(r#"<section aria-labelledby="working-h">"#);
    o.push_str(&sec_head("working-h", "Working now", Some(active.len()), Some(("/sessions", "All sessions"))));
    o.push_str(r#"<div class="list">"#);
    for x in active.iter().take(6) {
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
    o.push_str("</div></section></aside></div>");
    o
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
        let healthy = nodes.iter().all(|n| n.problem().is_none());
        let rental = rental(s, machine, nodes);
        let paused = !online && rental.is_some_and(is_paused);
        let (d, word) = if paused {
            (dot("", "Paused"), "Paused")
        } else if !online {
            (dot("bad", "Offline"), "Offline")
        } else if healthy {
            (dot("ok", "Healthy"), "Healthy")
        } else {
            (dot("warn", "Needs a look"), "Needs a look")
        };
        let mut meta = vec![];
        if !os_word(os).is_empty() {
            meta.push(os_word(os).to_string());
        }
        if nodes.len() > 1 {
            meta.push(plural(nodes.len(), "node", "nodes"));
        }
        if let Some(swap) = machine_swap(s, machine, nodes, now) {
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
        if let Some(n) = nodes.iter().find(|n| n.online).filter(|_| first) {
            let _ = write!(
                o,
                r#"<div class="mstart"><a class="btn btn-primary" href="/sessions/new?node={}">{}</a></div>"#,
                esc(&enc(&n.name)),
                esc(crate::first_run::sessions::ACTION)
            );
        }
        o.push_str("</div>");
    }
    o.push_str("</div>");
    o
}

/// The machine's swap in use, from its fresh `capacity.host` reading (keyed by the machine's name, or published by one
/// of its nodes).
fn machine_swap(s: &Snapshot, machine: &str, nodes: &[&Node], now: i64) -> Option<String> {
    let r = crate::capacity::newest(s, "capacity.host")
        .into_iter()
        .filter(|r| !crate::capacity::is_stale(r, now))
        .find(|r| r.key == machine || nodes.iter().any(|n| n.name == r.node))?;
    let used = r.data["swapUsed"].as_u64()?;
    Some(if used == 0 { "no swap used".into() } else { format!("{} in swap", crate::capacity::bytes(used as f64)) })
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
            "idle" => 2,
            _ => 3,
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
            let names: Vec<String> = on
                .iter()
                .map(|p| {
                    if p.health() == "ok" {
                        esc(&p.name)
                    } else {
                        format!(
                            r#"<b class="is-{}" title="{}">{}</b>"#,
                            p.health(),
                            esc(&p.problem.clone().or_else(|| p.reason.clone()).unwrap_or_else(|| p.state.clone())),
                            esc(&p.name)
                        )
                    }
                })
                .collect();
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
            r#"<p class="hint" role="note">{} no owner ({}), so nobody signed in sees {}: people read what they own. Give each one: <code>fleetlayer-control node owner &lt;name&gt; &lt;person&gt;</code>.</p>"#,
            if n == 1 { "1 node has".to_string() } else { format!("{n} nodes have") },
            esc(&s.ownerless.join(", ")),
            if n == 1 { "it" } else { "them" }
        );
    }
    if let Some(put) = put {
        let _ = write!(
            o,
            r#"<p class="hint"><a href="{}">Put a secret on one of your machines</a>: sealed in your browser to the machine's own keys and signed with your passkey, on your sign-in page.</p>"#,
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

/// A session's usage tier, and that it's paused for usage (with why, on hover).
fn usage_tag(x: &Session) -> String {
    match (&x.paused_for_usage, x.usage_tier) {
        (Some(p), t) => format!(
            r#" <span class="tag is-warn" title="{}">paused for usage{}</span>"#,
            esc(p["why"].as_str().unwrap_or_default()),
            t.map(|t| format!(", tier {t}")).unwrap_or_default()
        ),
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
        1 => r#" <a class="tag is-warn" href="/questions">Has a question</a>"#.into(),
        n => format!(r#" <a class="tag is-warn" href="/questions">Has {n} questions</a>"#),
    }
}

/// One session's line in a list.
fn session_row(x: &Session, now: i64) -> String {
    format!(
        r#"<div class="row">{}<div class="row-body"><p class="row-title"><a class="row-link" href="/sessions/{}/{}">{}</a> <span class="tag">{}</span>{}</p><p class="row-sub">{}</p></div><div class="row-end"><span class="row-meta">{}</span></div></div>"#,
        session_dot(x),
        esc(&enc(&x.node)),
        esc(&enc(&x.session_id)),
        session_title(x),
        esc(x.harness()),
        x.prompt_line().map(|p| format!(r#" <span class="tag is-warn">{}</span>"#, esc(&p))).unwrap_or_default()
            + &questions_tag(x)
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

const STATES: [(&str, &str); 5] =
    [
        ("blocked", fleetlayer_protocol::copy::status::NEEDS_YOU),
        ("working", fleetlayer_protocol::copy::status::WORKING),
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
    o.push_str(&crate::settings::head(
        &esc(&format!("{} running{in_}{where_}.", plural(live.len(), "session", "sessions"))),
        false,
    ));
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

/// The kinds of notice a person chooses routes for, and what each is in words.
pub const NOTIFY_KINDS: &[(&str, &str)] =
    &[("shared", "Someone shares a page or session with you"), ("mentioned", "Someone mentions you on a page")];

/// The signed-in person's own notification settings: per kind, Slack and email. Saved as them
/// (`PUT /v1/me/notifications`), whoever they are: it changes nothing but how they're told.
fn notifications(n: &crate::model::Notifications, c: &Ctx) -> String {
    let mut o = String::from(r#"<section aria-labelledby="notify-h">"#);
    o.push_str(&sec_head("notify-h", "Notifications", None, None));
    let _ = write!(
        o,
        r#"<form class="notify-form" method="post" action="/_/notifications"><input type="hidden" name="csrf" value="{}">"#,
        esc(c.csrf)
    );
    for (kind, words) in NOTIFY_KINDS {
        let k = n.kinds.get(*kind).cloned().unwrap_or_default();
        let on = |route: &str| if k.chosen && k.routes.iter().any(|r| r == route) { " checked" } else { "" };
        let _ = write!(
            o,
            r#"<fieldset class="choices"><legend class="label">{}</legend><label class="choice"><input type="checkbox" name="{kind}_slack" value="1"{}><span><span class="choice-title">Slack</span><span class="sub">A direct message from the bot.</span></span></label><label class="choice"><input type="checkbox" name="{kind}_email" value="1"{}><span><span class="choice-title">Email</span><span class="sub">Who did it and the link, nothing from the page.</span></span></label>"#,
            esc(words),
            on("slack"),
            on("email"),
        );
        if k.chosen {
            let _ = write!(
                o,
                r#"<button class="btn btn-sm btn-ghost notify-reset" name="reset" value="{kind}">Back to the default</button>"#
            );
        } else {
            let _ = write!(
                o,
                r#"<input type="hidden" name="{kind}_default" value="1"><p class="hint">Not chosen yet: Slack, or email when Slack can't reach you.</p>"#
            );
        }
        o.push_str("</fieldset>");
    }
    o.push_str(r#"<div><button class="btn btn-primary">Save</button></div></form></section>"#);
    o
}

pub fn approvals(s: &Snapshot, c: &Ctx) -> String {
    let now = c.now;
    let mut o = errors(s);
    o.push_str(&page_head(
        "Approvals",
        if s.approver_keys.is_empty() {
            "Requests waiting for a person's answer."
        } else {
            "Requests waiting for a person's answer, and the devices that approve with Touch ID or Face ID."
        },
    ));
    let pending = s.pending_approvals();
    if pending.is_empty() {
        o.push_str(&crate::first_run::quiet(crate::first_run::approvals::TITLE));
    } else {
        o.push_str(r#"<section aria-labelledby="req-h">"#);
        o.push_str(&sec_head("req-h", "Requests", Some(pending.len()), None));
        o.push_str(r#"<div class="list">"#);
        for a in &pending {
            let _ = write!(
                o,
                r#"<div class="row">{}<div class="row-body"><p class="row-title">{}</p><div class="row-sub">{}{}{}</div></div><div class="row-end"><span class="row-meta">{}</span>{}</div></div>"#,
                tile("key", "warn"),
                asker_title(&a.from),
                ask_sub(a, |d| esc(&sentence(d))),
                a.expires_at.map(|e| format!(" Expires {}.", esc(&until(e, now)))).unwrap_or_default(),
                agent_words(a),
                esc(&ago(a.created_at, now)),
                approval_buttons(&a.id, &a.verb, a.strong, a.may_decide, c),
            );
        }
        o.push_str("</div>");
        if !c.can_act {
            o.push_str(r#"<p class="hint">You can see these but not decide them here: that needs <code>admin</code> on the dashboard in the access policy, and the dashboard's delegate token (“The dashboard” in the docs).</p>"#);
        }
        o.push_str("</section>");
    }

    // The devices that approve with Touch ID or Face ID: a new one is listed here at once, and one nobody meant to add
    // can be removed while its first ten minutes run.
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
        "How you're told of shares and mentions, and roles that stay off until someone opens a window for them.",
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
            "pending" => (tile("key", "warn"), "Asked for: approve it under Approvals.".to_string()),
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

    if !s.window_history.is_empty() {
        o.push_str(r#"<section aria-labelledby="hist-h">"#);
        o.push_str(&sec_head("hist-h", "Recent windows", None, None));
        o.push_str(r#"<div class="list"><div class="table-wrap"><table><thead><tr><th>Role</th><th>Asked by</th><th>Opened</th><th>Ended</th></tr></thead><tbody>"#);
        for w in s.window_history.iter().take(20) {
            let ended = match (w.closed_at, &w.closed_by) {
                (Some(t), Some(by)) => format!("{} by {}", ago(t, now), by),
                (Some(t), None) => ago(t, now),
                (None, _) if w.ends_at > now => format!("open, closes {}", until(w.ends_at, now)),
                (None, _) => ago(w.ends_at, now),
            };
            let _ = write!(
                o,
                r#"<tr><td>{}</td><td>{}</td><td>{}</td><td>{}{}</td></tr>"#,
                addr(&w.role),
                addr(&w.requested_by),
                time_tag(w.opened_at, now),
                esc(&ended),
                w.problem
                    .as_deref()
                    .map(|p| format!(r#" <span class="tag is-warn">{}</span>"#, esc(p)))
                    .unwrap_or_default()
            );
        }
        o.push_str("</tbody></table></div></div></section>");
    }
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
    sub.push(esc(x.harness()));
    if let Some(m) = x.model_name() {
        sub.push(esc(m));
    }
    if let Some(p) = x.prompt_line() {
        sub.push(format!(r#"<span class="tag is-warn">{}</span>"#, esc(&p)));
    }
    if let Some(p) = x.share_line() {
        sub.push(esc(&p));
    }
    if let Some(p) = x.parent_line() {
        sub.push(esc(&p));
    }
    sub.push(esc(&ago_iso(x.meta.status_changed_at.as_deref().or(x.updated_at.as_deref()), now)));
    sub.join(" · ")
}

/// Whether the chat should look again soon: the session is working (or its status is unknown).
pub fn session_busy(x: &Session) -> bool {
    !matches!(x.status(), "idle" | "done" | "blocked")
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

/// A session's own page (sc-9814): its conversation as a chat, live, with what it is (folder, ID, handoffs) folded
/// away above it. `transcript` is the control plane's timeline answer, read as the person signed in (or why it
/// can't be shown); `handoffs` the ones this session is an end of, as that person may see them; `before`, the page
/// being shown when it's an earlier one (the pager that works without script); `sharing`, the Share pane, inside
/// Details, which `details_open` opens (the pane open, or what a share just did); `composer`, the queue and the
/// message box under the newest messages.
pub fn session_page(
    x: &Session,
    c: &Ctx,
    transcript: Result<&serde_json::Value, &str>,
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
            let into = h["toSessionId"].as_str() == Some(x.session_id.as_str());
            let other = if into { h["from"].as_str() } else { h["to"].as_str() }.unwrap_or_default();
            let other_id = if into { h["fromSessionId"].as_str() } else { h["toSessionId"].as_str() };
            let other_html = match (other.is_empty(), other_id, other.rsplit_once('@')) {
                (true, _, _) => "a session you can't see".to_string(),
                (false, Some(id), Some((_, node))) => {
                    format!(r#"<a href="/sessions/{}/{}">{}</a>"#, esc(&enc(node)), esc(&enc(id)), addr(other))
                }
                _ => addr(other),
            };
            let by =
                h["by"].as_str().filter(|b| !b.is_empty()).map(|b| format!(" · by {}", addr(b))).unwrap_or_default();
            let _ = write!(
                facts,
                r#"<div class="row">{}<div class="row-body"><p class="row-title">{} {other_html}</p><p class="row-sub">{}{by}</p></div></div>"#,
                tile("arrow-right", if into { "accent" } else { "" }),
                if into { "Handed over from" } else { "Handed over to" },
                esc(&ago_iso(h["createdAt"].as_str(), c.now)),
            );
        }
        facts.push_str("</div></section>");
    }
    // The head stays at the top while the conversation scrolls under it, with Details at its right (sc-9814).
    let _ = write!(
        o,
        r#"<header class="session-top"><div class="session-title"><h1 title="{name}">{name}</h1><p class="summary" id="session-status" aria-live="polite">{}</p></div><details class="session-details"{}><summary class="btn btn-sm">{}Details</summary><div class="session-details-body">{facts}{sharing}</div></details></header>"#,
        session_status(x, c.now),
        if details_open { " open" } else { "" },
        icon("list-details"),
        name = esc(&x.address()),
    );

    let w = crate::chat::Where { node: &x.node, id: &x.session_id };
    let here = format!("/sessions/{}/{}", enc(&x.node), enc(&x.session_id));
    match transcript {
        Err(why) => {
            let _ = write!(
                o,
                r#"<section class="chat" aria-label="Conversation"><p class="hint" role="note">{}</p></section>"#,
                esc(why)
            );
        }
        Ok(t) => {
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
            let rows = crate::chat::rows(&items, !session_busy(x));
            let _ = write!(o, r#"<ol class="chat-rows">{}</ol>"#, crate::chat::rows_html(&rows, &w));
            if items.is_empty() {
                o.push_str(r#"<p class="empty chat-empty">Nothing said yet.</p>"#);
            }
            if live {
                o.push_str(waiting);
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
                    r#"<button type="button" class="chat-jump btn btn-sm" hidden>{}Latest</button><div class="chat-foot">{composer}</div>"#,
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
        r#"<form class="composer" method="post" action="{base}/say" data-draft="{draft}"{pic_data}{file_data}><input type="hidden" name="csrf" value="{csrf}"><ul class="composer-pics" aria-label="{to_send}" hidden></ul><div class="composer-box">{attach}<label class="sr-only" for="say-text">Message to {tab}</label><textarea id="say-text" class="composer-text" name="text" rows="1" maxlength="100000" placeholder="Message {tab}" required></textarea><div class="composer-actions"><button type="submit" class="btn btn-sm composer-stop" formaction="{base}/interrupt" formnovalidate{stop_hidden}>{stop_icon}Stop</button><button type="submit" class="btn btn-sm btn-primary composer-send">Send</button></div></div><p class="composer-note" role="status" aria-live="polite">{note_html}</p></form>"#,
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A node too old for the control plane shows it beside its version, why in the title, escaped (sc-10084).
    #[test]
    fn a_name_standing_alone_is_marked_by_its_style_not_quotes() {
        let a = addr("copy deck@agents");
        assert!(a.contains(r#"<span class="nm">copy deck</span> on <span class="mach">agents</span>"#), "{a}");
        assert!(!a.contains('\u{201C}'), "{a}");
        // In a sentence the quotes stay, the only marker there.
        let s = parts_html(&fleetlayer_protocol::plain::ask_predicate_parts("start", "copy deck@agents"));
        assert!(s.contains('\u{201C}'), "{s}");
    }

    #[test]
    fn a_node_too_old_for_the_control_plane_is_marked() {
        let s = Snapshot::default();
        let mut n = Node { name: "old-box".into(), version: Some("0.4.27".into()), ..Default::default() };
        let plain = node_row(&s, &n, 0, false);
        assert!(plain.contains(r#"<div class="n-ver">v0.4.27</div>"#) && !plain.contains("too old"), "{plain}");
        n.version_problem = Some("v0.4.27 is older than <v0.4.28>".into());
        let marked = node_row(&s, &n, 0, false);
        assert!(
            marked.contains(r#"class="n-ver too-old" title="v0.4.27 is older than &lt;v0.4.28&gt;">v0.4.27 · too old"#),
            "{marked}"
        );
    }

    /// A multi-line detail keeps its lines; only a diff hunk's + and - lines are marked, never a list's "- item".
    #[test]
    fn a_detail_block_keeps_lines_and_marks_only_the_diff() {
        let d = "FROM FLEETLAYER: x\n\nTHE CHANGE:\n--- a\n+++ b\n@@ -1 +1 @@\n-Old <b>\n+New\n context\n\nTHE NEW TEXT:\n- a rule\n";
        let h = detail_block(d);
        assert!(h.starts_with("<pre class=\"detail-block\">"));
        assert!(
            h.contains("<span class=\"del\">-Old &lt;b&gt;</span><span class=\"add\">+New</span> context\n"),
            "{h}"
        );
        assert!(h.contains("--- a\n+++ b\n"), "headers before the hunk aren't marked: {h}");
        assert!(h.contains("THE NEW TEXT:\n- a rule\n"), "a list item isn't a removal: {h}");
        assert_eq!(short_or_block("one line", esc), "one line");
    }

    /// The message box under a session's chat (sc-9814, stage 2): Stop only while it works, its queue with Send now,
    /// everything escaped, and in its place why it can't be used.
    #[test]
    fn the_message_box_shows_stop_and_the_queue_while_it_works() {
        let x: Session = serde_json::from_value(serde_json::json!({
            "sessionId": "s1", "node": "laptop",
            "meta": {"tab": "api", "status": "working", "queued": [{"text": "then <b>ship</b>", "at": "2026-12-05T10:00:00Z"}]}
        }))
        .unwrap();
        let q = session_queue(&x, "/_/sessions/laptop/s1", "c", true);
        assert!(q.contains("1 message waiting in its queue") && q.contains("then &lt;b&gt;ship&lt;/b&gt;"), "{q}");
        assert!(q.contains(r#"action="/_/sessions/laptop/s1/send-now""#), "{q}");
        assert!(
            !session_queue(&x, "/_/sessions/laptop/s1", "c", false).contains("send-now"),
            "no Send now without the right"
        );
        let c = composer(&x, "/_/sessions/laptop/s1", "c", "p", Ok(()), Some(Err("Not sent: <x>.")));
        assert!(
            c.contains(
                r#"class="btn btn-sm composer-stop" formaction="/_/sessions/laptop/s1/interrupt" formnovalidate>"#
            ),
            "{c}"
        );
        assert!(c.contains("Message api") && c.contains("Not sent: &lt;x&gt;."), "{c}");
        let idle: Session = serde_json::from_value(
            serde_json::json!({"sessionId": "s1", "node": "laptop", "meta": {"status": "idle"}}),
        )
        .unwrap();
        assert!(composer(&idle, "/b", "c", "p", Ok(()), None).contains("formnovalidate hidden>"));
        assert_eq!(session_queue(&idle, "/b", "c", true), r#"<div class="chat-queue" id="chat-queue"></div>"#);
        let off = composer(&idle, "/b", "c", "p", Err("sign in <first>"), None);
        assert!(off.contains("composer-off") && !off.contains("<form") && off.contains("&lt;first&gt;"), "{off}");
    }

    fn ctx() -> Ctx<'static> {
        Ctx {
            can_act: true,
            csrf: "tok",
            now: now_ms(),
            stepup: &|id: &str| Some(format!("https://signin.test/stepup?approval={id}")),
            here: "/",
        }
    }

    #[test]
    fn every_page_renders_the_demo_and_escapes() {
        let s = crate::demo::Demo::new().snapshot();
        let c = ctx();
        let o = overview(&s, &c);
        assert!(
            o.contains("<h1>Overview</h1>") && o.contains("Needs you") && o.contains("billing-bugfix@workers"),
            "{o}"
        );
        assert!(o.contains(r#"action="/_/approvals/ap_7d21""#));
        assert!(o.contains("old-mini") && o.contains("is offline"));
        for page in [
            machines_with(&s, &c, None),
            sessions(&s, &c, Default::default()),
            sessions(&s, &c, SessionsFilter { node: Some("build"), ..Default::default() }),
            events(&s, &c),
            access(&s, &c),
            readings(&s, &c),
            crate::arch::page(&s, "cloud", crate::arch::Theme::Auto),
        ] {
            assert!(!page.is_empty());
            assert!(!page.contains("<script"));
            assert!(!page.contains('\u{2014}'), "no em dashes");
        }
        let mut evil = s.clone();
        evil.sessions[0].meta.tab = Some("<img src=x onerror=alert(1)>".into());
        assert!(!overview(&evil, &c).contains("<img src=x"));
        assert!(!sessions(&evil, &c, Default::default()).contains("<img src=x"));
    }

    #[test]
    fn the_sessions_page_groups_by_project_in_the_nodes_order() {
        let s = crate::demo::Demo::new().snapshot();
        let c = ctx();
        let o = sessions(&s, &c, Default::default());
        let at = |h: &str| o.find(&format!(">{h} <span")).unwrap_or_else(|| panic!("{h}: {o}"));
        assert!(at("Launch") < at("Web app") && at("Web app") < at("Docs") && at("Docs") < at("Infrastructure"));
        assert!(at("Infrastructure") < at("Other"), "Other last");
        // In a project, the session waiting on you comes first.
        let web = &o[at("Web app")..at("Docs")];
        assert!(web.find("billing-bugfix").unwrap() < web.find("pr-review").unwrap(), "{web}");
        assert!(o.contains(r#"<a href="/sessions?by=status">By state</a>"#), "{o}");
        // By state, as before, and the node filter keeps it.
        let by_state = sessions(&s, &c, SessionsFilter { by: Some("status"), ..Default::default() });
        assert!(by_state.contains(">Needs you <span") && !by_state.contains(">Launch <span"));
        assert!(by_state.contains(r#"href="/sessions?node=build&amp;by=status""#), "{by_state}");
    }

    /// What needs the person comes first on the overview; a rented machine carries its pill, and one paused to a
    /// snapshot is paused, not offline, and never a problem (sc-9537).
    #[test]
    fn the_overview_puts_needs_you_first_and_marks_rented_machines() {
        let s = crate::demo::Demo::new().snapshot();
        let o = overview(&s, &ctx());
        let needs = o.find(r#"id="needs""#).expect("a Needs you section");
        assert!(needs < o.find(r#"class="strip""#).unwrap() && needs < o.find(r#"id="machines-h""#).unwrap(), "{o}");
        assert_eq!(o.matches(r#"class="pill pill-rented""#).count(), 2, "rented-1 and rented-2: {o}");
        assert!(o.contains(r#"title="Rented by the machines plugin: build · cx42 · fsn1">rented</span>"#), "{o}");
        assert!(o.contains(r#"<div class="mgroup is-paused">"#) && o.contains("Paused to a snapshot"), "{o}");
        assert!(!o.contains("rented-2</span></span> is offline"), "a paused box isn't a problem: {o}");
        assert!(o.contains("old-mini</span></span> is offline"), "a machine that's really offline still is: {o}");
        assert!(o.contains(r#"<a href="/approvals">Needs you</a>"#), "{o}");
    }

    /// Approvals has the requests and the approving devices; Access keeps the windows and nothing to decide.
    #[test]
    fn approvals_and_access_are_separate_pages() {
        let s = crate::demo::Demo::new().snapshot();
        let a = approvals(&s, &ctx());
        assert!(a.contains("<h1>Approvals</h1>") && a.contains(r#"action="/_/approvals/ap_7d21""#), "{a}");
        let x = access(&s, &ctx());
        assert!(!x.contains("/_/approvals/ap_7d21") && x.contains(r#"id="win-h""#), "{x}");
    }

    /// The Sync page: each folder with its source and every target's state, the refusal with what to do; other
    /// deliveries by bundle; an empty fleet says how to start.
    #[test]
    fn the_sync_page_shows_folders_and_their_targets() {
        let s = crate::demo::Demo::new().snapshot();
        let o = crate::sync::page(&s, &ctx());
        assert!(
            o.contains(r#"<p class="row-title">skills <span class="row-meta">from <span class="nm">laptop</span>"#),
            "{o}"
        );
        assert!(o.contains("41 files · version 18, sent 2 h ago") && o.contains("4 targets"), "{o}");
        assert!(o.contains("Offline: version 18 goes when it&#39;s back"), "{o}");
        assert!(o.contains("Refused by the access policy: the access policy has no sync rule from studio to reviewer. Add a sync rule"), "{o}");
        assert!(o.contains("1 file left out"), "{o}");
        assert!(o.contains(r#"id="other-h""#) && o.contains("cookies/x"), "{o}");
        let mut empty = s.clone();
        empty.readings.retain(|r| r.kind != "file-sync.set" && r.kind != "sync.status");
        let o = crate::sync::page(&empty, &ctx());
        assert!(o.contains("No folders sync yet") && !o.contains(r#"id="other-h""#), "{o}");
    }

    #[test]
    fn the_sessions_page_filters_by_manager() {
        let s = crate::demo::Demo::new().snapshot();
        let c = ctx();
        let rex = sessions(&s, &c, SessionsFilter { manager: Some("rex"), ..Default::default() });
        assert!(rex.contains("2 sessions running in Rex across the fleet."), "{rex}");
        assert!(rex.contains("design-review@laptop") && !rex.contains("api-refactor@workers"), "{rex}");
        assert!(rex.contains(r#"href="/sessions?manager=rex&amp;node=studio""#), "the node filter keeps it: {rex}");
        assert!(rex.contains(r#"<a href="/sessions" class="filter-on""#), "one chip takes it off: {rex}");
        let plain =
            sessions(&s, &c, SessionsFilter { node: Some("laptop"), manager: Some("none"), ..Default::default() });
        assert!(plain.contains("1 session running in a plain terminal on laptop.") && plain.contains("notes@laptop"));
        assert!(plain.contains(r#"<a href="/sessions?node=laptop" class="filter-on""#), "{plain}");
        assert!(plain.contains(r#"href="/sessions/new?node=laptop""#), "a new session on the machine shown");
    }

    #[test]
    fn without_admin_there_are_no_buttons() {
        let s = crate::demo::Demo::new().snapshot();
        let c = Ctx { can_act: false, csrf: "tok", now: now_ms(), stepup: &|_: &str| None, here: "/access" };
        assert!(!overview(&s, &c).contains("/_/approvals/"));
        assert!(!access(&s, &c).contains("Close now"));
    }

    #[test]
    fn a_window_request_is_not_approved_here() {
        let mut s = crate::demo::Demo::new().snapshot();
        s.approvals[0].verb = "activate".into();
        let o = approvals(&s, &ctx());
        assert!(
            o.contains(r#"href="https://signin.test/stepup?approval=ap_7d21""#),
            "approved through the passkey page: {o}"
        );
        assert!(o.contains(r#"value="deny""#) && !o.contains(r#"value="approve""#), "{o}");
        let none = Ctx { can_act: true, csrf: "tok", now: now_ms(), stepup: &|_: &str| None, here: "/access" };
        assert!(!access(&s, &none).contains("stepup"), "no passkey page, no approve button");
    }

    #[test]
    fn an_empty_fleet_says_what_to_do() {
        let s = Snapshot::default();
        let c = ctx();
        let first = overview(&s, &c);
        assert!(first.contains("Add your first computer") && first.contains("data-copy="), "{first}");
        assert!(!first.contains("Machines online"), "no strip of zeros: {first}");
        let none = sessions(&s, &c, Default::default());
        assert!(none.contains("Your sessions show up here") && none.contains(r#"href="/machines""#), "{none}");
        assert!(!none.contains("sessions-tools"), "no search over nothing: {none}");
        assert!(machines_with(&s, &c, None).contains("Your computers show up here"));
        assert!(events(&s, &c).contains("No events yet"));
    }

    #[test]
    fn times_read_naturally() {
        let now = 10 * 86_400_000;
        assert_eq!(ago(now - 10_000, now), "just now");
        assert_eq!(ago(now - 4 * 60_000, now), "4 min ago");
        assert_eq!(ago(now - 3 * 3_600_000, now), "3 h ago");
        assert_eq!(ago(now - 86_400_000, now), "1 day ago");
        assert_eq!(until(now + 38 * 60_000, now), "in 38 min");
    }
}
