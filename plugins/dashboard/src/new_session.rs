//! New session (sc-9591): the dashboard's way to start a session, as the phone's New Session does (sc-9584). The
//! machine (the one with the most room chosen first; a full one marked and not choosable, warned about when a link names it), a name,
//! the folder (with that machine's recent ones), its harness, session manager and model, a first message and a usage
//! tier, all from what `GET /v1/sessions/start` reports for the person signed in. Start is `POST /v1/sessions/start`
//! as that person (the dashboard's delegate token naming them), so the control plane's checks are theirs: start
//! limits, room, the policy's `start`, and the first message checked as their say is.

use std::fmt::Write as _;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::icons::icon;
use crate::views::{esc, page_head};

/// The form, as the browser sends it. Blank fields are left to the node's defaults.
#[derive(Debug, Default, Clone, Deserialize)]
pub struct StartForm {
    pub csrf: String,
    #[serde(default)]
    pub node: String,
    #[serde(default)]
    pub tab: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub harness: String,
    #[serde(default)]
    pub manager: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub tier: String,
}

/// The longest first message the form takes (the control plane has its own limit, and says so).
const MAX_PROMPT: usize = 20_000;

/// Folders suggested per machine, as the control plane's (12).
const FOLDERS: usize = 12;

/// Each machine's suggested folders (`nodes[].folders`): those its sessions in `sessions` (what the viewer may read,
/// opened by the dashboard's own node) work in, most recently active first, then the control plane's, which has
/// none while names are sealed (sc-10079).
pub fn with_fleet_folders(options: &mut Value, sessions: &[crate::model::Session]) {
    let Some(nodes) = options["nodes"].as_array_mut() else { return };
    for node in nodes {
        let name = node["node"].as_str().unwrap_or_default().to_string();
        let mut here: Vec<(&str, &str)> = sessions
            .iter()
            .filter(|s| s.node == name)
            .filter_map(|s| {
                Some((s.updated_at.as_deref().unwrap_or_default(), s.cwd.as_deref().filter(|c| !c.is_empty())?))
            })
            .collect();
        here.sort_by(|a, b| b.0.cmp(a.0));
        let mut folders: Vec<String> = vec![];
        let plane: Vec<String> = strings(&node["folders"]).into_iter().map(str::to_string).collect();
        for f in here.into_iter().map(|(_, c)| c.to_string()).chain(plane) {
            if folders.len() < FOLDERS && !folders.contains(&f) {
                folders.push(f);
            }
        }
        node["folders"] = Value::from(folders);
    }
}

/// `POST /v1/sessions/start`'s body, or what to fix first.
pub fn body(f: &StartForm) -> Result<Value, String> {
    let blank = |s: &str| Some(s.trim()).filter(|s| !s.is_empty()).map(str::to_string);
    // Left blank, the control plane names it and the machine makes its folder, ~/fleetlayer/<name> (sc-12518).
    let tab = blank(&f.tab);
    let cwd = blank(&f.cwd);
    if cwd.as_deref().is_some_and(|c| !c.starts_with('/') && !c.starts_with("~/")) {
        return Err("The folder is a full path, from / or ~/.".into());
    }
    let tier = match f.tier.trim() {
        "" => None,
        t => Some(t.parse::<u8>().ok().filter(|t| (1..=9).contains(t)).ok_or_else(|| "A tier is 1 to 9.".to_string())?),
    };
    if f.prompt.chars().count() > MAX_PROMPT {
        return Err(format!("A first message is at most {MAX_PROMPT} characters."));
    }
    // Line endings as a browser sends them (CRLF) become the plain newlines a terminal paste takes.
    let prompt = Some(f.prompt.replace("\r\n", "\n")).filter(|p| !p.trim().is_empty());
    Ok(json!({
        "node": blank(&f.node), "tab": tab, "cwd": cwd, "harness": blank(&f.harness), "manager": blank(&f.manager),
        "model": blank(&f.model), "prompt": prompt, "tier": tier,
    }))
}

/// What a start answers, in words for the Sessions page.
pub fn done_words(answer: &Value) -> String {
    let tab = answer["tab"].as_str().unwrap_or("the session");
    let done = match answer["node"].as_str() {
        Some(node) => format!("Started {tab} on {node}. It shows here once {node} lists it."),
        None => format!("Started {tab}."),
    };
    match tier_words(answer) {
        Some(t) => format!("{done} {t}"),
        None => done,
    }
}

/// When a start asked for a usage tier the node couldn't set (`tierError`), what to tell the person: the session
/// runs, without its tier.
pub fn tier_words(answer: &Value) -> Option<String> {
    let e = answer["tierError"].as_str().map(str::trim).filter(|e| !e.is_empty())?;
    Some(format!("Its usage tier wasn't set ({}), so it runs without one.", e.trim_end_matches('.')))
}

/// The warning a start's tier problem shows on the session's pages, until they're reloaded without it.
pub fn tier_notice(words: &str) -> String {
    format!(
        r#"<div class="notice is-warn" role="status">{}<p class="notice-text">{}</p></div>"#,
        icon("alert-triangle"),
        esc(words)
    )
}

/// The page that waits for a session just started to show in the fleet (its node lists it within a few seconds), then
/// reloads into the session's own page.
pub fn starting(node: &str, tab: &str, tier: Option<&str>) -> String {
    let tab = if tab.is_empty() { "The session" } else { tab };
    let mut o = page_head(&format!("Starting {tab}"), &esc(&format!("On {node}.")));
    if let Some(t) = tier {
        o.push_str(&tier_notice(t));
    }
    let _ = write!(
        o,
        r#"<p class="hint" role="status">{} started it. This page opens the session once {} lists it, usually within a few seconds. If it doesn't, look on <a href="/sessions">Sessions</a>.</p>"#,
        esc(node),
        esc(node)
    );
    o
}

/// A refusal that waits for someone to approve the start says where to find it.
fn approval_hint(problem: &str) -> Option<&'static str> {
    problem.contains("to approve request").then_some(
        r#"<p class="hint">It waits for an approval: see it on <a href="/needs-you">Needs you</a>. Once it's approved, start it again with the same choices.</p>"#,
    )
}

/// The machine the form is for: the one asked for, if the person may start there; else the control plane's
/// suggestion; else one of the person's own or nobody's with room. Never a team's or the organisation's on its own:
/// others read sessions there, so the person picks that themselves (sc-10303).
fn chosen<'a>(options: &'a Value, asked: Option<&str>) -> Option<&'a Value> {
    let nodes = options["nodes"].as_array()?;
    let named = |n: Option<&str>| n.and_then(|n| nodes.iter().find(|x| x["node"].as_str() == Some(n)));
    named(asked)
        .or_else(|| named(options["suggested"].as_str()))
        .or_else(|| nodes.iter().find(|n| n["full"].is_null() && shared_with(n).is_none()))
}

/// Who else reads the sessions started on `node`, in words: a team's name, or "everyone" on the organisation's own
/// machine. None on the person's own machine and on one nobody owns (as the phone's `sharedWith`).
fn shared_with(node: &Value) -> Option<String> {
    match node["owner"].as_str()? {
        "tenant" => Some("everyone".into()),
        o => o.strip_prefix("team:").filter(|t| !t.is_empty()).map(|t| format!("the {t} team")),
    }
}

fn strings(v: &Value) -> Vec<&str> {
    v.as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default()
}

/// The page: the options for the person (or why there are none), with `kept` filled in again after a refusal
/// (`problem`).
pub fn page(
    options: Result<&Value, &str>,
    asked: Option<&str>,
    csrf: &str,
    kept: Option<&StartForm>,
    problem: Option<&str>,
) -> String {
    let mut o = page_head("New session", "Start an agent session on one of your machines.");
    if let Some(p) = problem {
        let _ = write!(
            o,
            r#"<div class="notice is-bad" role="alert">{}<p class="notice-text">{}</p></div>"#,
            icon("alert-triangle"),
            esc(p)
        );
    }
    if let Some(h) = problem.and_then(approval_hint) {
        o.push_str(h);
    }
    let options = match options {
        Ok(o) => o,
        Err(why) => {
            let _ = write!(o, r#"<p class="empty">{}</p>"#, esc(why));
            return o;
        }
    };
    let nodes = options["nodes"].as_array().map(Vec::as_slice).unwrap_or_default();
    let why_not = unavailable(options);
    if nodes.is_empty() {
        if why_not.is_empty() {
            o.push_str(
                r#"<p class="empty">There's no machine you may start a session on now: none is online with a harness, or the access rules don't let you start one.</p>"#,
            );
        }
        o.push_str(&why_not);
        return o;
    }
    let node = chosen(options, asked.or(kept.map(|k| k.node.as_str())));
    let name = node.and_then(|n| n["node"].as_str()).unwrap_or_default();

    // The machine is a form of its own (sent on change, or with its button without script), so the rest shows that
    // machine's harnesses, managers and folders.
    o.push_str(
        r#"<div class="new-session"><form class="new-session-node" method="get" action="/sessions/new"><label class="field"><span class="label">Machine</span><select class="input" name="node" data-autosubmit>"#,
    );
    if node.is_none() {
        o.push_str(r#"<option value="" selected>Choose a machine</option>"#);
    }
    for n in nodes {
        let n_name = n["node"].as_str().unwrap_or_default();
        let room = n["room"].as_str().unwrap_or_default();
        let mut about: Vec<&str> = vec![];
        match n["full"].as_str() {
            Some(_) => about.push("full"),
            None if !room.is_empty() => about.push(room),
            None => {}
        }
        if shared_with(n).is_some() {
            about.push("shared");
        }
        let label = if about.is_empty() { n_name.to_string() } else { format!("{n_name} ({})", about.join(", ")) };
        // A start on a full machine is refused, so it can't be chosen; a link that names one still shows why (sc-11260).
        let attrs = if n_name == name {
            " selected"
        } else if n["full"].is_string() {
            " disabled"
        } else {
            ""
        };
        let _ = write!(o, r#"<option value="{}"{attrs}>{}</option>"#, esc(n_name), esc(&label));
    }
    o.push_str(r#"</select></label><noscript><button class="btn btn-sm">Use this machine</button></noscript></form>"#);
    let Some(node) = node else {
        o.push_str(
            r#"<p class="hint" role="note">Every machine with room here is shared with other people, who can read and message the sessions started on it. Choose one to go on.</p></div>"#,
        );
        return o;
    };
    if let Some(who) = shared_with(node) {
        let _ = write!(
            o,
            r#"<div class="notice is-warn" role="note">{}<p class="notice-text">Shared with {}: they can read and message sessions on {}.</p></div>"#,
            icon("users"),
            esc(&who),
            esc(name)
        );
    }
    if let Some(full) = node["full"].as_str() {
        let other = options["suggested"].as_str().filter(|s| *s != name);
        let _ = write!(
            o,
            r#"<div class="notice is-warn" role="note">{}<p class="notice-text">{} has no room: {}. A start there is refused until it has room{}.</p></div>"#,
            icon("alert-triangle"),
            esc(name),
            esc(full),
            other.map(|s| format!("; {} has room", esc(s))).unwrap_or_default()
        );
    }
    if node["ask"] == true {
        let _ = write!(
            o,
            r#"<p class="hint" role="note">Starting a session on {} waits for an admin's approval first.</p>"#,
            esc(name)
        );
    }

    let k = kept.filter(|k| k.node == name);
    let val = |f: fn(&StartForm) -> &str| k.map(f).unwrap_or_default();
    let folders = strings(&node["folders"]);
    // Blank name and folder are the machine's next name and a new folder named after it: shown as placeholders, the
    // folder's following what's typed (dashboard.js).
    let harnesses = strings(&node["harnesses"]);
    let first_harness = harnesses.first().copied().unwrap_or("claude");
    let default_tab =
        node["defaultTabs"][first_harness].as_str().map_or_else(|| format!("{first_harness}-1"), str::to_string);
    let shown_tab = Some(val(|k| &k.tab).trim()).filter(|t| !t.is_empty()).unwrap_or(&default_tab);
    let _ = write!(
        o,
        r#"<form class="new-session-form" method="post" action="/_/sessions/start" data-default-tabs="{tabs}" data-first-harness="{first}"><input type="hidden" name="csrf" value="{csrf}"><input type="hidden" name="node" value="{node}">
<div class="form-fields"><label class="field"><span class="label">Name</span><input class="input" name="tab" maxlength="60" value="{tab}" placeholder="{default_tab}" autocomplete="off" spellcheck="false"></label>
<label class="field field-folder"><span class="label">Folder</span><input class="input mono" name="cwd" value="{cwd}" list="new-session-folders" placeholder="New folder: {folder}" autocomplete="off" spellcheck="false"></label></div>
<datalist id="new-session-folders">"#,
        tabs = esc(&node["defaultTabs"].to_string()),
        first = esc(first_harness),
        csrf = esc(csrf),
        node = esc(name),
        tab = esc(val(|k| &k.tab)),
        default_tab = esc(&default_tab),
        folder = esc(&fleetlayer_protocol::scratch::folder(shown_tab)),
        cwd = esc(val(|k| &k.cwd)),
    );
    for f in &folders {
        let _ = write!(o, r#"<option value="{}"></option>"#, esc(f));
    }
    o.push_str("</datalist>");

    let select = |o: &mut String, field: &str, label: &str, items: &[&str], default: &str, kept: &str| {
        let _ = write!(
            o,
            r#"<label class="field"><span class="label">{label}</span><select class="input" name="{field}">"#
        );
        let _ = write!(o, r#"<option value="">{}</option>"#, esc(default));
        for i in items {
            let _ = write!(
                o,
                r#"<option value="{}"{}>{}</option>"#,
                esc(i),
                if *i == kept { " selected" } else { "" },
                esc(i)
            );
        }
        o.push_str("</select></label>");
    };
    o.push_str(r#"<div class="form-fields">"#);
    // The first harness and manager are the machine's defaults, which a blank field leaves to the node.
    let first = harnesses
        .first()
        .map(|h| format!("{h} (the machine's default)"))
        .unwrap_or_else(|| "The machine's default".into());
    select(&mut o, "harness", "Harness", harnesses.get(1..).unwrap_or_default(), &first, val(|k| &k.harness));
    let managers = strings(&node["managers"]);
    let first = managers
        .first()
        .map(|m| format!("{m} (the machine's default)"))
        .unwrap_or_else(|| "The machine's default".into());
    select(&mut o, "manager", "Session manager", managers.get(1..).unwrap_or_default(), &first, val(|k| &k.manager));
    o.push_str("</div><div class=\"form-fields\">");
    let _ = write!(
        o,
        r#"<label class="field"><span class="label">Model <span class="sub">(optional)</span></span><input class="input" name="model" maxlength="100" value="{}" placeholder="The harness's default" autocomplete="off" spellcheck="false"></label>"#,
        esc(val(|k| &k.model))
    );
    o.push_str(r#"<label class="field"><span class="label">Usage tier <span class="sub">(optional)</span></span><select class="input" name="tier"><option value="">None</option>"#);
    for t in 1..=9u8 {
        let words = match t {
            1 => " (paused first)",
            9 => " (paused last)",
            _ => "",
        };
        let v = t.to_string();
        let _ = write!(
            o,
            r#"<option value="{v}"{}>{v}{words}</option>"#,
            if k.is_some_and(|k| k.tier == v) { " selected" } else { "" }
        );
    }
    o.push_str("</select></label></div>");
    let _ = write!(
        o,
        r#"<label class="field field-wide"><span class="label">First message <span class="sub">(optional: without one it starts idle)</span></span><textarea class="input" name="prompt" rows="5" maxlength="{MAX_PROMPT}" placeholder="What should it work on?">{}</textarea></label>
<div class="share-actions"><button class="btn btn-primary">{}Start session</button></div></form></div>"#,
        esc(val(|k| &k.prompt)),
        icon("plus"),
    );
    o.push_str(&why_not);
    o
}

#[cfg(test)]
const NO_AGENT_TEST: &str = "No agent is installed on mini: install Claude Code there.";

/// Why each machine the person could start on can't start a session (sc-12514: no agent installed there), as the
/// control plane says in `unavailable`.
fn unavailable(options: &Value) -> String {
    let mut o = String::new();
    for u in options["unavailable"].as_array().into_iter().flatten() {
        if let Some(reason) = u["reason"].as_str() {
            let _ = write!(o, r#"<p class="hint" role="note">{}</p>"#, esc(reason));
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> Value {
        json!({"suggested": "workers", "nodes": [
            {"node": "studio", "harnesses": ["claude"], "managers": ["herdr"], "folders": [], "full": "8 of 8 sessions",
             "room": "8 of 8 sessions"},
            {"node": "workers", "harnesses": ["claude", "codex"], "managers": ["herdr", "tmux"],
             "folders": ["/srv/api", "/srv/docs"], "room": "2 of 8 sessions", "ask": true,
             "defaultTabs": {"claude": "claude-3", "codex": "codex-1"}},
        ]})
    }

    /// Name and folder may be left blank: the placeholders say what the machine will use (sc-12518).
    #[test]
    fn a_blank_name_and_folder_show_what_the_machine_will_use() {
        let shown = page(Ok(&options()), Some("workers"), "c1", None, None);
        assert!(shown.contains(r#"placeholder="claude-3""#), "{shown}");
        assert!(shown.contains(r#"placeholder="New folder: ~/fleetlayer/claude-3""#), "{shown}");
        assert!(!shown.contains(r#"name="tab" required"#) && !shown.contains(r#"name="cwd" required"#));
        // A machine whose plane doesn't say: the harness's first.
        let shown = page(Ok(&options()), Some("studio"), "c1", None, None);
        assert!(shown.contains(r#"placeholder="claude-1""#), "{shown}");
    }

    #[test]
    fn the_machine_with_the_most_room_comes_first_and_a_full_one_is_warned_about() {
        let o = options();
        let page = page(Ok(&o), None, "c1", None, None);
        assert!(page.contains(r#"<option value="workers" selected>workers (2 of 8 sessions)</option>"#), "{page}");
        assert!(
            page.contains(r#"<option value="studio" disabled>studio (full)</option>"#),
            "a full machine can't be chosen"
        );
        assert!(page.contains(r#"<option value="codex">codex</option>"#), "the node's other harnesses");
        assert!(page.contains(r#"<option value="/srv/api"></option>"#), "its recent folders");
        assert!(page.contains("waits for an admin"), "the policy asks first there");
        assert!(page.contains(r#"name="csrf" value="c1""#));
        let full = page_for("studio");
        assert!(full.contains("studio has no room: 8 of 8 sessions") && full.contains("workers has room"), "{full}");
        assert!(full.contains(r#"<input type="hidden" name="node" value="studio">"#), "still allowed");
        let none = super::page(Ok(&json!({"nodes": []})), None, "c", None, None);
        assert!(none.contains("no machine you may start a session on"));
        let why =
            json!({"nodes": [], "unavailable": [{"node": "mini", "reason": super::NO_AGENT_TEST, "owner": "yours"}]});
        let why = super::page(Ok(&why), None, "c", None, None);
        assert!(why.contains("No agent is installed on mini") && !why.contains("no machine you may start"), "{why}");
        let mut some = options();
        some["unavailable"] = json!([{"node": "mini", "reason": super::NO_AGENT_TEST}]);
        let some = super::page(Ok(&some), None, "c", None, None);
        assert!(some.contains("<form") && some.contains("No agent is installed on mini"), "said beside the form");
        let refused = super::page(Err("Sign in with your account."), None, "c", None, None);
        assert!(refused.contains("Sign in with your account.") && !refused.contains("<form"));
    }

    fn page_for(node: &str) -> String {
        page(Ok(&options()), Some(node), "c", None, None)
    }

    #[test]
    fn a_machine_others_read_is_marked_and_never_picked_for_the_person() {
        let mine = serde_json::json!({"node": "laptop", "harnesses": ["claude"], "full": null, "owner": "yours"});
        let team = serde_json::json!({"node": "studio", "harnesses": ["claude"], "full": null, "owner": "team:design"});
        let org = serde_json::json!({"node": "office", "harnesses": ["claude"], "full": null, "owner": "tenant"});
        // No suggestion and only shared machines with room: the person chooses, and nothing else is shown yet.
        let o = serde_json::json!({"suggested": null, "nodes": [team, org]});
        let p = page(Ok(&o), None, "c1", None, None);
        assert!(p.contains(r#"<option value="" selected>Choose a machine</option>"#), "{p}");
        assert!(p.contains("studio (shared)") && p.contains("office (shared)"), "{p}");
        assert!(!p.contains("Start session"), "{p}");
        // With one of their own, that's picked; choosing the team's says who else reads its sessions.
        let o = serde_json::json!({"suggested": null, "nodes": [team, mine]});
        let p = page(Ok(&o), None, "c1", None, None);
        assert!(p.contains(r#"<option value="laptop" selected>laptop</option>"#), "{p}");
        assert!(!p.contains("Shared with"), "{p}");
        let p = page(Ok(&o), Some("studio"), "c1", None, None);
        assert!(p.contains("Shared with the design team: they can read and message sessions on studio."), "{p}");
        let o = serde_json::json!({"suggested": null, "nodes": [org]});
        assert!(page(Ok(&o), Some("office"), "c1", None, None).contains("Shared with everyone"));
    }

    #[test]
    fn the_form_sends_what_was_chosen_and_leaves_blanks_to_the_node() {
        let mut f = StartForm {
            csrf: "c".into(),
            node: "workers".into(),
            tab: " docs-review ".into(),
            cwd: "/srv/docs".into(),
            prompt: "Read the docs\r\nand fix typos".into(),
            ..Default::default()
        };
        let b = body(&f).unwrap();
        assert_eq!(
            b,
            json!({"node": "workers", "tab": "docs-review", "cwd": "/srv/docs", "harness": null, "manager": null,
                   "model": null, "prompt": "Read the docs\nand fix typos", "tier": null})
        );
        f.tier = "9".into();
        f.harness = "codex".into();
        assert_eq!(body(&f).unwrap()["tier"], 9);
        assert_eq!(body(&f).unwrap()["harness"], "codex");
        f.tier = "12".into();
        assert!(body(&f).is_err());
        f.tier = String::new();
        // Blank name and folder are left to the control plane and the machine (sc-12518).
        f.tab = "  ".into();
        f.cwd = String::new();
        assert_eq!(body(&f).unwrap()["tab"], Value::Null);
        assert_eq!(body(&f).unwrap()["cwd"], Value::Null);
        f.tab = "docs".into();
        f.cwd = "~/code".into();
        assert_eq!(body(&f).unwrap()["cwd"], "~/code");
        f.cwd = "code".into();
        assert!(body(&f).unwrap_err().contains("full path"));
        f.cwd = "/srv/docs".into();
        // What was typed comes back after a refusal, escaped.
        f.tab = "<b>x</b>".into();
        let kept = page(Ok(&options()), None, "c", Some(&f), Some("start limit reached"));
        assert!(kept.contains("&lt;b&gt;x&lt;/b&gt;") && kept.contains("start limit reached"), "{kept}");
        assert!(kept.contains(r#"<option value="codex" selected>"#));
        assert_eq!(
            done_words(&json!({"node": "workers", "tab": "docs-review"})),
            "Started docs-review on workers. It shows here once workers lists it."
        );
        // A tier asked for that the node couldn't set (sc-9589's tierError): the session runs, and the person is told.
        let answer = json!({"node": "workers", "tab": "docs-review", "sessionId": "s9", "tierError": "the rotator isn't answering."});
        assert_eq!(
            tier_words(&answer).as_deref(),
            Some("Its usage tier wasn't set (the rotator isn't answering), so it runs without one.")
        );
        assert!(done_words(&answer).ends_with("so it runs without one."));
        assert_eq!(tier_words(&json!({"tierError": " "})), None);
        let waiting = starting("workers", "docs-review", tier_words(&answer).as_deref());
        assert!(waiting.contains(r#"class="notice is-warn""#) && waiting.contains("rotator"), "{waiting}");
    }

    #[test]
    fn folders_come_from_the_sessions_the_viewer_reads_then_the_control_plane() {
        let session = |node: &str, cwd: &str, at: &str| crate::model::Session {
            node: node.into(),
            cwd: Some(cwd.into()),
            updated_at: Some(at.into()),
            ..Default::default()
        };
        let sessions = vec![
            session("laptop", "/code/old", "2026-12-01T10:00:00Z"),
            session("laptop", "/code/new", "2026-12-06T10:00:00Z"),
            session("laptop", "", "2026-12-06T11:00:00Z"),
            session("build", "/code/ci", "2026-12-05T10:00:00Z"),
        ];
        let mut options = json!({"nodes": [
            {"node": "laptop", "folders": ["/code/new", "/code/plane"]},
            {"node": "studio", "folders": []},
        ]});
        with_fleet_folders(&mut options, &sessions);
        assert_eq!(options["nodes"][0]["folders"], json!(["/code/new", "/code/old", "/code/plane"]));
        // Names sealed: the plane suggests none, the fleet still does; a machine with neither has none.
        assert_eq!(options["nodes"][1]["folders"], json!([]));
        let mut sealed = json!({"nodes": [{"node": "build", "folders": []}]});
        with_fleet_folders(&mut sealed, &sessions);
        assert_eq!(sealed["nodes"][0]["folders"], json!(["/code/ci"]));
        let many: Vec<_> = (0..20).map(|i| session("build", &format!("/code/{i}"), "2026-12-06T00:00:00Z")).collect();
        with_fleet_folders(&mut sealed, &many);
        assert_eq!(sealed["nodes"][0]["folders"].as_array().unwrap().len(), FOLDERS);
    }
}
