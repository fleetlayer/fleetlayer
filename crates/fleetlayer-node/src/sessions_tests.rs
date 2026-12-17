#[test]
fn a_managers_harnesses_not_installed_here_or_named_in_node_yaml_are_marked() {
    let r = Registry::default();
    let kinds = vec!["claude".into(), "codex".into(), "gemini".into(), "amp".into()];
    let herdr = ext::SessionManagerRole { open: true, harnesses: kinds, ..Default::default() };
    r.set_roles("herdr", ext::Roles { session_manager: Some(herdr), ..Default::default() });
    r.configure_harnesses(vec!["gemini".into()]);
    // claude is installed, gemini only configured; codex and amp neither, so they're marked (a start may still
    // name them).
    let list: Vec<(String, bool)> =
        r.harnesses_found(&|n| n == "claude").into_iter().map(|h| (h.name, h.not_installed)).collect();
    let want = [("amp", true), ("claude", false), ("codex", true), ("gemini", false)];
    assert_eq!(list, want.map(|(n, m)| (n.to_string(), m)));
    assert_eq!(super::program("cursor"), "cursor-agent");
}

/// A session acts under its tab, unless whoever renamed the terminal tab made it read like a person, a team, a
/// role or a plugin: then under its session ID (sc-9592).
#[tokio::test]
async fn a_session_whose_tab_reads_like_a_person_or_a_plugin_acts_under_its_id() {
    crate::test_watchdog::watch();
    let r = Registry::default();
    let tabs = [
        ("s1", "review"),
        ("s2", "plugin:runner"),
        ("s3", "Person:nathan"),
        ("s4", " team:ops"),
        ("plugin:x", "plugin:y"),
        ("s6", "*"),
        ("s7", "-"),
        ("*", "-"),
    ];
    r.replace("herdr", Role::Manager, tabs.iter().map(|(id, t)| info(id, t, json!({}))).collect()).await;
    let name = |id: &'static str| {
        let r = &r;
        async move { r.get(id).await.unwrap().name().to_string() }
    };
    assert_eq!(name("s1").await, "review");
    assert_eq!(name("s2").await, "s2");
    assert_eq!(name("s3").await, "s3");
    assert_eq!(name("s4").await, "s4");
    // Nor every session there, nor the node's shell (sc-11881)
    assert_eq!(name("s6").await, "s6");
    assert_eq!(name("s7").await, "s7");
    assert_eq!(name("*").await, "session-star", "no glob in a name the node picks");
    // An ID that itself reads like a reserved name (sc-10071): escaped, so it names nothing the policy knows
    assert_eq!(name("plugin:x").await, "session-plugin-x");
    assert!(!fleetlayer_protocol::ext::reserved_tab(&name("plugin:x").await));
    // and what's addressed to that name comes back to it, as to any session's name
    let found = r.find("session-plugin-x").await;
    assert_eq!(found.iter().map(|s| s.session_id.as_str()).collect::<Vec<_>>(), ["plugin:x"]);
    assert_eq!(r.find("review").await.len(), 1);
    // A real tab of that name too: both answer, so a send to it is refused as ambiguous, never guessed
    r.replace(
        "herdr",
        Role::Manager,
        tabs.iter().chain([&("s5", "session-plugin-x")]).map(|(id, t)| info(id, t, json!({}))).collect(),
    )
    .await;
    assert_eq!(r.find("session-plugin-x").await.len(), 2);
    // Its tab is still its tab, for showing and for finding it.
    assert_eq!(r.get("s2").await.unwrap().tab(), Some("plugin:runner"));
    // What the node sends the control plane as the caller when it acts (starts, handoffs, closes, shares):
    // never the reserved tab, and `-` when even its ID reads like a reserved name.
    let caller = |id: &'static str| {
        let r = &r;
        async move { Session::caller(r.get(id).await.as_ref()).to_string() }
    };
    assert_eq!(caller("s1").await, "review");
    assert_eq!(caller("s2").await, "s2");
    assert_eq!(caller("s3").await, "s3");
    assert_eq!(caller("plugin:x").await, "-");
    assert_eq!(Session::caller(None), "-");
}

#[tokio::test]
async fn a_plugins_new_roles_reach_its_sessions_capabilities_and_every_watcher() {
    crate::test_watchdog::watch();
    let r = Registry::default();
    let herdr = |keys| ext::Roles {
        session_manager: Some(ext::SessionManagerRole { keys, ..Default::default() }),
        ..Default::default()
    };
    r.set_roles("herdr", herdr(true));
    r.replace("herdr", Role::Manager, vec![info("s1", "t", json!({"harness": "claude"}))]).await;
    assert!(r.get("s1").await.unwrap().capabilities().say.is_some());
    let mut changes = r.subscribe();
    r.set_roles("herdr", herdr(true));
    assert!(changes.try_recv().is_err(), "the same roles change nothing");
    r.set_roles("herdr", herdr(false));
    assert_eq!(changes.try_recv().unwrap(), Change::Reset);
    let s = r.all().await.remove(0);
    assert!(s.capabilities().say.is_none() && !s.capabilities().interrupt, "nothing typed or pressed without keys");
    // Whatever a plugin put in the session's meta is replaced by the node's own.
    r.replace(
        "herdr",
        Role::Manager,
        vec![info("s1", "t", json!({"harness": "claude", "capabilities": {"commands": true}}))],
    )
    .await;
    assert!(!r.get("s1").await.unwrap().capabilities().commands);
}

#[tokio::test]
async fn a_session_s_project_comes_from_its_folder_then_the_person_s_latest_choice() {
    crate::test_watchdog::watch();
    let r = Registry::default();
    let cfg = vec![
        crate::projects::ProjectConfig {
            name: "VisualCI".into(),
            folders: vec!["/code/visualci*".into()],
            tabs: vec![],
        },
        crate::projects::ProjectConfig {
            name: "DocSpring".into(),
            folders: vec!["/code/docspring".into()],
            tabs: vec!["ds *".into()],
        },
    ];
    r.set_projects(crate::projects::Projects::new(&cfg, std::path::Path::new("/home/sam"), None));
    let groups = |on| ext::Roles {
        session_manager: Some(ext::SessionManagerRole { groups: on, ..Default::default() }),
        ..Default::default()
    };
    r.set_roles("herdr", groups(true));
    let at = |cwd: &str, extra| {
        let mut i = info("s1", "t", extra);
        i.cwd = Some(cwd.into());
        i
    };
    r.replace("herdr", Role::Manager, vec![at("/code/visualci-site", json!({}))]).await;
    assert_eq!(r.get("s1").await.unwrap().meta.project.as_deref(), Some("VisualCI"));
    r.replace("herdr", Role::Manager, vec![at("/tmp", json!({}))]).await;
    assert_eq!(r.get("s1").await.unwrap().meta.project.as_deref(), Some("Other"));
    // Picked in herdr: kept as the person's choice, even once herdr shows what the node sent back.
    r.replace("herdr", Role::Manager, vec![at("/code/visualci", json!({"chosenProject": "DocSpring"}))]).await;
    assert_eq!(r.get("s1").await.unwrap().meta.project.as_deref(), Some("DocSpring"));
    r.replace("herdr", Role::Manager, vec![at("/code/visualci", json!({}))]).await;
    assert_eq!(r.get("s1").await.unwrap().meta.project.as_deref(), Some("DocSpring"));
    // `fleetlayer session project` is a later choice, and --clear goes back to the folder.
    assert!(r.choose_project("s1", Some("Launch")).await.unwrap());
    assert_eq!(r.get("s1").await.unwrap().meta.project.as_deref(), Some("Launch"));
    assert!(r.choose_project("s1", None).await.unwrap());
    assert_eq!(r.get("s1").await.unwrap().meta.project.as_deref(), Some("VisualCI"));
    // A manager that can't show groups doesn't pick: whatever it says is ignored.
    r.set_roles("tmux", groups(false));
    let mut t = info("s2", "t", json!({"chosenProject": "DocSpring"}));
    t.cwd = Some("/code/visualci".into());
    r.replace("tmux", Role::Manager, vec![t]).await;
    assert_eq!(r.get("s2").await.unwrap().meta.project.as_deref(), Some("VisualCI"));
    // A tab a project names places it before any folder does.
    let mut t = info("s3", "ds billing", json!({}));
    t.cwd = Some("/code/visualci".into());
    r.replace("tmux", Role::Manager, vec![t]).await;
    assert_eq!(r.get("s3").await.unwrap().meta.project.as_deref(), Some("DocSpring"));
}

#[tokio::test]
async fn a_queued_message_the_node_typed_names_who_said_it() {
    crate::test_watchdog::watch();
    let r = Registry::default();
    let t = "From the phone: look at\nthe login page";
    r.note_said("s1", t, t, "person:nathan", Some("person:nathan/message-1"));
    r.note_said("s2", "elsewhere", "elsewhere", "person:dana", None);
    let q = |text: &str| ext::QueuedMessage { text: text.into(), at: Timestamp::now(), from: None, message_id: None };
    let mut queued = vec![q("From the phone: look at the login page"), q("typed in the terminal"), q("elsewhere")];
    r.label_queued("s1", &mut queued);
    assert_eq!(queued[0].from.as_deref(), Some("person:nathan"));
    assert_eq!(queued[0].message_id.as_deref(), Some("message-1"), "the device's own ID, not the node's key");
    assert_eq!(queued[1].from, None);
    assert_eq!(queued[2].from, None, "said into another session");
}

#[test]
fn a_queued_message_is_a_say_only_of_the_same_text_queued_near_it() {
    let r = Registry::default();
    let at = |secs: i64| Timestamp::now() + SignedDuration::from_secs(secs);
    let q = |text: &str, t: Timestamp| ext::QueuedMessage { text: text.into(), at: t, from: None, message_id: None };
    r.note_said("s1", "yes", "yes", "person:nathan", Some("person:nathan/message-1"));
    r.note_said("s1", "no", "no", "person:nathan", Some("person:nathan/message-2"));
    r.note_said("s1", "yes", "yes", "person:nathan", Some("person:nathan/message-3"));
    let ids = |said: Vec<Option<Said>>| said.into_iter().map(|s| s.and_then(|s| s.id)).collect::<Vec<_>>();
    // Two "yes" queued now: the two says of it, oldest first; the text typed in the terminal is nobody's.
    assert_eq!(
        ids(r.said_for("s1", &[q("yes", at(0)), q("typed", at(0)), q("yes", at(1))])),
        [Some("person:nathan/message-1".into()), None, Some("person:nathan/message-3".into())]
    );
    // A "yes" queued an hour later is the terminal's, not one of these says.
    assert_eq!(ids(r.said_for("s1", &[q("yes", at(3600))])), [None]);
    // Each say once: a third "yes" now has none left.
    assert!(r.said_for("s1", &[q("yes", at(0)), q("yes", at(0)), q("yes", at(0))])[2].is_none());
    // Typed again under the same ID (put back in the queue): one record.
    r.note_said("s1", "yes", "yes", "person:nathan", Some("person:nathan/message-1"));
    assert_eq!(
        ids(r.said_for("s1", &[q("yes", at(0)), q("yes", at(0))])),
        [Some("person:nathan/message-3".into()), Some("person:nathan/message-1".into())]
    );
    r.forget_said("person:nathan/message-3");
    assert_eq!(ids(r.said_for("s1", &[q("yes", at(0))])), [Some("person:nathan/message-1".into())]);
}

use super::*;
use fleetlayer_protocol::acp::SessionInfoTag;
use serde_json::json;

pub(super) fn info(id: &str, tab: &str, extra: serde_json::Value) -> SessionInfo {
    let mut meta = json!({"harness":"claude","address":format!("p-{id}"),"tab":tab,"status":"idle","running":true});
    meta.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    serde_json::from_value(json!({"sessionId":id,"title":tab,"_meta":{"fleetlayer.dev/session":meta}})).unwrap()
}

/// Codex at its hooks review screen reads as idle to its session manager: the start-up prompt read off its screen
/// makes it blocked, through every refresh of the manager's list, and idle again once the screen goes (sc-8651).
#[tokio::test]
async fn another_agent_at_a_start_up_screen_is_blocked_until_it_goes() {
    crate::test_watchdog::watch();
    let r = Registry::default();
    let codex = || info("c1", "codex", json!({"harness": "codex"}));
    r.replace("herdr", Role::Manager, vec![codex()]).await;
    let p = crate::act::read_startup(crate::act::live_tests::CODEX_HOOKS).unwrap();
    r.set_startup_prompt("c1", None, p.clone()).await;
    let s = r.get("c1").await.unwrap();
    assert_eq!((s.meta.status, s.meta.status_changed_at), (Some(Status::Blocked), Some(p.at)));
    r.replace("herdr", Role::Manager, vec![codex()]).await;
    let s = r.get("c1").await.unwrap();
    assert_eq!((s.meta.status, s.meta.status_changed_at), (Some(Status::Blocked), Some(p.at)), "kept, and since");
    r.clear_screen_prompt("c1", Some(&p.id)).await;
    let s = r.get("c1").await.unwrap();
    assert_eq!((s.meta.status, s.meta.blocked_prompt()), (Some(Status::Idle), None));
}

/// One agent session in two panes at once (resumed in a new tab while herdr revived it in its old one): a
/// problem for the node's health, naming both places, until only one is left (sc-8012).
#[tokio::test]
async fn one_session_listed_twice_is_a_problem_until_one_is_left() {
    crate::test_watchdog::watch();
    let r = Registry::default();
    let at = |pane: &str| info("7e3a6204", "talira worker 2", json!({"address": pane}));
    r.replace("herdr", Role::Manager, vec![at("w1:p3"), at("w1:p4"), info("b", "b", json!({}))]).await;
    let p = r.duplicate_problems();
    assert_eq!(p.len(), 1, "{p:?}");
    assert_eq!(
        p[0],
        "session 7e3a6204 runs 2 times at once (herdr: w1:p3, w1:p4), all on one transcript: close all but one"
    );
    // Unnamed panes (`@<pane>`) are each their own.
    r.replace(
        "herdr",
        Role::Manager,
        vec![at("w1:p4"), info("@w1:p5", "x", json!({})), info("@w1:p6", "y", json!({}))],
    )
    .await;
    assert!(r.duplicate_problems().is_empty());
}

#[tokio::test]
async fn a_typed_prompt_right_after_a_delivery_is_the_delivery() {
    crate::test_watchdog::watch();
    let r = Registry::default();
    r.replace("herdr", Role::Manager, vec![info("a", "a", json!({}))]).await;
    let t0 = Timestamp::now();
    let turn = |cause, secs: i64, detail: &str| Turn {
        cause,
        at: t0 + SignedDuration::from_secs(secs),
        from: None,
        detail: Some(detail.into()),
    };
    r.note_turn("a", turn(TurnCause::Message, 0, "message")).await;
    // The harness sees the typed-in delivery as typed: still the message.
    let u = SessionInfoUpdate {
        session_update: SessionInfoTag::SessionInfoUpdate,
        title: None,
        updated_at: None,
        meta: Some(ext::meta_with(
            meta_key::SESSION,
            &SessionMeta { turn: Some(turn(TurnCause::Person, 2, "typed")), ..Default::default() },
        )),
    };
    r.update("claude-code", "a", &u).await;
    assert_eq!(r.get("a").await.unwrap().meta.turn.unwrap().cause, TurnCause::Message);
    // Later, a person typing is theirs; an older signal never replaces a newer one.
    r.note_turn("a", turn(TurnCause::Person, 30, "typed")).await;
    r.note_turn("a", turn(TurnCause::Message, 20, "message")).await;
    assert_eq!(r.get("a").await.unwrap().meta.turn.unwrap().cause, TurnCause::Person);
    // A manager's list keeps it.
    r.replace("herdr", Role::Manager, vec![info("a", "a", json!({}))]).await;
    assert_eq!(r.get("a").await.unwrap().meta.turn.unwrap().cause, TurnCause::Person);
}

/// A start's first prompt is the starter's turn: the harness's "typed" for it, however long Claude Code takes to
/// begin, doesn't make it a person's. Once its turn began, a person typing is theirs again.
#[tokio::test]
async fn a_starts_first_prompt_is_the_starters_turn() {
    crate::test_watchdog::watch();
    let r = Registry::default();
    r.replace("herdr", Role::Manager, vec![info("a", "a", json!({}))]).await;
    let t0 = Timestamp::now();
    let typed = |secs: i64| SessionInfoUpdate {
        session_update: SessionInfoTag::SessionInfoUpdate,
        title: None,
        updated_at: None,
        meta: Some(ext::meta_with(
            meta_key::SESSION,
            &SessionMeta {
                turn: Some(Turn {
                    cause: TurnCause::Person,
                    at: t0 + SignedDuration::from_secs(secs),
                    from: None,
                    detail: Some("typed".into()),
                }),
                ..Default::default()
            },
        )),
    };
    r.note_starting("a", t0, std::time::Duration::from_secs(60));
    r.note_turn("a", crate::start::start_turn(Some("quietdeck@agents"), t0)).await;
    r.update("claude-code", "a", &typed(25)).await;
    let t = r.get("a").await.unwrap().meta.turn.unwrap();
    assert_eq!(
        (t.cause, t.from.as_deref(), t.detail.as_deref()),
        (TurnCause::Message, Some("quietdeck@agents"), Some("start"))
    );
    r.started("a");
    r.update("claude-code", "a", &typed(40)).await;
    assert_eq!(r.get("a").await.unwrap().meta.turn.unwrap().cause, TurnCause::Person);
    // A person's start (or their shell's) is a person's turn.
    let p = crate::start::start_turn(Some("person:nathan"), t0);
    assert_eq!((p.cause, p.from.as_deref()), (TurnCause::Person, Some("nathan")));
    assert_eq!(crate::start::start_turn(None, t0).cause, TurnCause::Person);
}

#[tokio::test]
async fn a_wrong_name_gets_running_tabs_that_contain_it() {
    crate::test_watchdog::watch();
    let r = Registry::default();
    r.replace(
        "herdr",
        Role::Manager,
        vec![
            info("a", "quietdeck triage", json!({})),
            info("b", "Triage Notes", json!({})),
            info("c", "ci", json!({})),
            info("d", "old triage", json!({"running": false})),
        ],
    )
    .await;
    let all = r.all().await;
    assert_eq!(
        crate::deliver::suggest(&all, "triage", "agents-triage"),
        vec!["Triage Notes@agents-triage", "quietdeck triage@agents-triage"],
        "any case, running only"
    );
    assert!(crate::deliver::suggest(&all, "billing", "n").is_empty());
}

#[tokio::test]
async fn a_managers_list_replaces_its_sessions_and_a_harness_adds_delivery() {
    crate::test_watchdog::watch();
    let r = Registry::default();
    r.replace("herdr", Role::Manager, vec![info("a", "planning", json!({"order": 4})), info("b", "ci", json!({}))])
        .await;
    r.replace("claude", Role::Harness, vec![info("a", "", json!({"deliverable": true}))]).await;
    let a = r.get("a").await.unwrap();
    assert_eq!(a.tab(), Some("planning"), "the harness doesn't overwrite the manager's fields");
    assert_eq!(a.meta.order, Some(4), "nor its place in the manager's list");
    assert_eq!(a.harness_plugin.as_deref(), Some("claude"));

    r.replace("herdr", Role::Manager, vec![info("a", "planning", json!({}))]).await;
    assert!(r.get("b").await.is_none(), "b is no longer listed by anyone");
    assert_eq!(
        r.get("a").await.unwrap().harness_plugin.as_deref(),
        Some("claude"),
        "the manager's relist keeps the harness"
    );
}

#[tokio::test]
async fn a_harness_names_an_unnamed_session_by_its_address() {
    crate::test_watchdog::watch();
    let r = Registry::default();
    let unnamed =
        |status: &str| info("@w1:p5", "gem", json!({"harness": "gemini", "address": "w1:p5", "status": status}));
    r.replace("herdr", Role::Manager, vec![unnamed("idle")]).await;
    r.replace(
        "gemini",
        Role::Harness,
        vec![info("g1", "", json!({"harness": "gemini", "address": "w1:p5", "deliverable": false}))],
    )
    .await;
    assert!(r.get("@w1:p5").await.is_none(), "moved to the harness's ID");
    let g = r.get("g1").await.unwrap();
    assert_eq!(
        (g.tab(), g.manager.as_deref(), g.harness_plugin.as_deref()),
        (Some("gem"), Some("herdr"), Some("gemini"))
    );
    assert_eq!(g.meta.named, Some(true));
    assert_eq!(r.find("@w1:p5").await.len(), 1, "still found by its old name");
    assert_eq!(g.manager_session_id(), "@w1:p5", "and the manager is asked by the ID it knows");
    // The manager keeps listing it unnamed, and its updates and end land on the named session.
    r.replace("herdr", Role::Manager, vec![unnamed("working")]).await;
    assert!(r.get("@w1:p5").await.is_none());
    assert_eq!(r.get("g1").await.unwrap().status(), Status::Working);
    assert_eq!(r.get("g1").await.unwrap().manager_session_id(), "@w1:p5", "kept across the manager's lists");
    let e = SessionEnded { session_id: "@w1:p5".into(), at: Timestamp::now(), how: How::TabClosed };
    r.ended(&e).await;
    assert!(!r.get("g1").await.unwrap().running());
}

#[tokio::test]
async fn a_prompts_tool_says_its_kind_whatever_the_harness_calls_it() {
    crate::test_watchdog::watch();
    let r = Registry::default();
    let prompt = |name: &str, input: serde_json::Value| {
        json!({"harness": "codex", "address": "w1:p1", "prompt": {"id": "p1", "kind": "permission", "at": "2026-12-01T00:00:00Z",
            "source": "hook", "tool": {"name": name, "input": input}}})
    };
    r.replace(
        "codex",
        Role::Harness,
        vec![info("t1", "", prompt("shell", json!({"command": "rm -rf build", "reason": "clean up"})))],
    )
    .await;
    let t = r.get("t1").await.unwrap().meta.blocked_prompt().unwrap().tool.clone().unwrap();
    assert_eq!(
        (t.kind.as_deref(), t.command.as_deref(), t.description.as_deref()),
        (Some("shell"), Some("rm -rf build"), Some("clean up"))
    );
    r.replace("codex", Role::Harness, vec![info("t1", "", prompt("mcp__fleetlayer__me", json!({})))]).await;
    let t = r.get("t1").await.unwrap().meta.blocked_prompt().unwrap().tool.clone().unwrap();
    assert_eq!(t.kind.as_deref(), Some("other"));
    assert_eq!(t.mcp, Some(ext::PromptMcpTool { server: "fleetlayer".into(), tool: "me".into() }));
    // What the plugin said itself is kept.
    let mut own = prompt("custom_runner", json!({}));
    own["prompt"]["tool"]["kind"] = json!("shell");
    r.replace("codex", Role::Harness, vec![info("t1", "", own)]).await;
    let t = r.get("t1").await.unwrap().meta.blocked_prompt().unwrap().tool.clone().unwrap();
    assert_eq!(t.kind.as_deref(), Some("shell"));
}

#[tokio::test]
async fn a_session_without_an_address_joins_its_pane_only_when_nothing_else_could_be_meant() {
    crate::test_watchdog::watch();
    let at = |mut i: SessionInfo, cwd: &str| {
        i.cwd = Some(cwd.into());
        i
    };
    let pane = |p: &str, cwd: &str| at(info(&format!("@{p}"), p, json!({"harness": "codex", "address": p})), cwd);
    let thread = |id: &str, cwd: &str| {
        at(info(id, "", json!({"harness": "codex", "address": null, "deliverable": true, "status": "working"})), cwd)
    };
    // One Codex pane and one thread in /w (and a trailing slash doesn't matter): joined.
    let r = Registry::default();
    r.replace("herdr", Role::Manager, vec![pane("w1:p1", "/w"), pane("w1:p2", "/other")]).await;
    r.replace("codex", Role::Harness, vec![thread("t1", "/w/"), thread("t2", "/elsewhere")]).await;
    let t = r.get("t1").await.unwrap();
    assert_eq!((t.manager.as_deref(), t.manager_session_id()), (Some("herdr"), "@w1:p1"));
    assert!(r.get("@w1:p1").await.is_none());
    let apart = r.get("t2").await.unwrap();
    assert!(apart.manager.is_none(), "no pane in its folder: apart");
    assert_eq!(apart.status(), Status::Working, "with the harness's own status, no manager saying otherwise");
    assert!(r.get("@w1:p2").await.is_some(), "a pane with no thread in its folder stays as it was");
    // Two Codex panes in /w: either could show it, so neither is taken.
    let r = Registry::default();
    r.replace("herdr", Role::Manager, vec![pane("w1:p1", "/w"), pane("w1:p3", "/w")]).await;
    r.replace("codex", Role::Harness, vec![thread("t1", "/w")]).await;
    assert!(r.get("t1").await.unwrap().manager.is_none());
    assert!(r.get("@w1:p1").await.is_some() && r.get("@w1:p3").await.is_some());
    // Two threads in /w (one whose TUI closed): the one pane could show either.
    let r = Registry::default();
    r.replace("herdr", Role::Manager, vec![pane("w1:p1", "/w")]).await;
    r.replace("codex", Role::Harness, vec![thread("t1", "/w"), thread("t2", "/w")]).await;
    assert!(r.get("t1").await.unwrap().manager.is_none() && r.get("t2").await.unwrap().manager.is_none());
    // A folder join holds through the lists after it: the pane it took is gone from the registry then, so it can't
    // be found again, and herdr's next list brought it back as a session of its own (sc-12674, after a restart).
    let r = Registry::default();
    r.replace("herdr", Role::Manager, vec![pane("w1:p1", "/w")]).await;
    r.replace("codex", Role::Harness, vec![thread("t1", "/w")]).await;
    for _ in 0..2 {
        r.replace("codex", Role::Harness, vec![thread("t1", "/w")]).await;
        r.replace("herdr", Role::Manager, vec![pane("w1:p1", "/w")]).await;
        let ids: Vec<String> = r.all().await.into_iter().map(|s| s.session_id).collect();
        assert_eq!(ids, vec!["t1".to_string()], "one session");
        assert_eq!(r.get("t1").await.unwrap().manager.as_deref(), Some("herdr"));
    }
    // herdr numbers its panes again: a new tab at a joined pane's address, with another agent or tab name, stays
    // apart, and the old session keeps its name (sc-12695).
    // A start names its thread after its tab (an unnamed one joins by folder, as above).
    let started = || {
        at(info("t1", "w1:p1", json!({"harness": "codex", "address": null, "deliverable": true, "tab": null})), "/w")
    };
    for (harness, tab) in [("claude", "w1:p1"), ("codex", "someone else")] {
        let r = Registry::default();
        r.replace("herdr", Role::Manager, vec![pane("w1:p1", "/w")]).await;
        r.replace("codex", Role::Harness, vec![started()]).await;
        assert_eq!(r.get("t1").await.unwrap().manager_session_id(), "@w1:p1");
        r.replace("herdr", Role::Manager, vec![]).await;
        let reused = at(info("@w1:p1", tab, json!({"harness": harness, "address": "w1:p1"})), "/w");
        r.replace("herdr", Role::Manager, vec![reused.clone()]).await;
        r.replace("codex", Role::Harness, vec![started()]).await;
        r.replace("herdr", Role::Manager, vec![reused]).await;
        let t1 = r.get("t1").await.unwrap();
        assert!(t1.manager.is_none(), "{harness} {tab}: the old session isn't the new pane's");
        assert!(tab == "w1:p1" || t1.tab() != Some(tab), "{harness} {tab}: nor does it take the new tab's name");
        assert!(r.get("@w1:p1").await.is_some(), "{harness} {tab}: the new tab stays apart");
        // The same with no list between the old pane going and the new one coming.
        let r = Registry::default();
        r.replace("herdr", Role::Manager, vec![pane("w1:p1", "/w")]).await;
        r.replace("codex", Role::Harness, vec![started()]).await;
        let reused = at(info("@w1:p1", tab, json!({"harness": harness, "address": "w1:p1"})), "/w");
        r.replace("herdr", Role::Manager, vec![reused]).await;
        assert!(r.get("@w1:p1").await.is_some(), "{harness} {tab}: reused between two lists, apart");
        let t1 = r.get("t1").await.unwrap();
        assert!(tab == "w1:p1" || t1.tab() != Some(tab), "{harness} {tab}: reused between two lists, not renamed");
    }
    // A start's join the same: a reused address with another tab is someone else's.
    let r = Registry::default();
    r.replace("codex", Role::Harness, vec![started()]).await;
    r.replace("herdr", Role::Manager, vec![pane("w1:p1", "/w")]).await;
    assert!(r.join("herdr", "@w1:p1", "t1").await || r.get("t1").await.unwrap().manager.is_some());
    let reused = at(info("@w1:p1", "someone else", json!({"harness": "codex", "address": "w1:p1"})), "/w");
    r.replace("herdr", Role::Manager, vec![reused]).await;
    assert!(r.get("@w1:p1").await.is_some() && r.get("t1").await.unwrap().tab() != Some("someone else"));
    // A thread named after another tab is never that tab's: after a restart of the node, the pane of a session
    // whose thread wasn't listed took a start's new thread in the same folder (sc-12674). Named after the pane's
    // tab, it joins.
    let tab_pane =
        |p: &str, tab: &str| at(info(&format!("@{p}"), tab, json!({"harness": "codex", "address": p})), "/w");
    let named = |id: &str, name: &str| {
        at(info(id, name, json!({"harness": "codex", "address": null, "deliverable": true, "tab": null})), "/w")
    };
    // A start is opening its tab, so the name is a tab's.
    let opening = crate::start::claim_tab("parity 2 (sc-12759)").unwrap();
    let r = Registry::default();
    r.replace("herdr", Role::Manager, vec![tab_pane("w1:pR", "parity 1")]).await;
    r.replace("codex", Role::Harness, vec![named("t2", "parity 2 (sc-12759)")]).await;
    assert!(r.get("t2").await.unwrap().manager.is_none(), "another tab's pane: apart");
    assert!(r.get("@w1:pR").await.is_some());
    drop(opening);
    // Its tab is listed, by an agent herdr hasn't recognised yet: the same.
    let r = Registry::default();
    let unknown = at(info("@w1:pS", "parity 2", json!({"address": "w1:pS"})), "/w");
    r.replace("herdr", Role::Manager, vec![tab_pane("w1:pR", "parity 1"), unknown]).await;
    r.replace("codex", Role::Harness, vec![named("t2", "parity 2")]).await;
    assert!(r.get("t2").await.unwrap().manager.is_none(), "another tab's pane, its own listed: apart");
    // A name Codex gave the thread itself, from its first message, is no tab's: the one pane in its folder is its own
    // (factgraph, resumed in its tab by hand: sc-12759).
    let r = Registry::default();
    r.replace("herdr", Role::Manager, vec![tab_pane("w1:pF", "factgraph")]).await;
    r.replace("codex", Role::Harness, vec![named("t3", "please check out the research notes…")]).await;
    let t3 = r.get("t3").await.unwrap();
    assert_eq!((t3.manager_session_id(), t3.tab()), ("@w1:pF", Some("factgraph")), "its own pane: joined");
    assert!(r.get("@w1:pF").await.is_none());
    // A thread a start made for a tab that has closed since keeps to that tab: its plugin's record says which, and the
    // one other Codex pane in its folder isn't it (sc-12766).
    let recorded = |id: &str, tab: &str| {
        let m = json!({"harness": "codex", "address": null, "deliverable": true, "startTab": tab});
        at(info(id, "please check out the research notes…", m), "/w")
    };
    let r = Registry::default();
    r.replace("herdr", Role::Manager, vec![tab_pane("w1:pB", "b")]).await;
    r.replace("codex", Role::Harness, vec![recorded("t4", "a")]).await;
    assert!(r.get("t4").await.unwrap().manager.is_none(), "its tab closed: apart");
    assert!(r.get("@w1:pB").await.is_some());
    // Recorded for the pane's own tab, whatever Codex named the thread: joined.
    let r = Registry::default();
    r.replace("herdr", Role::Manager, vec![tab_pane("w1:pB", "b")]).await;
    r.replace("codex", Role::Harness, vec![recorded("t5", "b")]).await;
    assert_eq!(r.get("t5").await.unwrap().manager_session_id(), "@w1:pB", "its own tab: joined");
    let r = Registry::default();
    r.replace("herdr", Role::Manager, vec![tab_pane("w1:pR", "parity 1")]).await;
    r.replace("codex", Role::Harness, vec![named("t1", "parity 1")]).await;
    assert_eq!(r.get("t1").await.unwrap().manager_session_id(), "@w1:pR", "its own tab's pane: joined");
    // Another agent's pane in the same folder is never a candidate.
    let r = Registry::default();
    let claude = at(info("@w1:p4", "c", json!({"harness": "claude", "address": "w1:p4"})), "/w");
    r.replace("herdr", Role::Manager, vec![claude]).await;
    r.replace("codex", Role::Harness, vec![thread("t1", "/w")]).await;
    assert!(r.get("t1").await.unwrap().manager.is_none());
    // A session herdr already runs under its own ID isn't the one unnamed pane another manager has in its folder
    // (Orca's chat beside a herdr tab running Claude Code in the same repository).
    let r = Registry::default();
    let tab = at(info("s1", "mobile", json!({"harness": "claude"})), "/w");
    r.replace("herdr", Role::Manager, vec![tab]).await;
    let chat =
        at(info("@orca_session_id:c1", "main", json!({"harness": "claude", "address": "orca_session_id:c1"})), "/w");
    r.replace("orca", Role::Manager, vec![chat]).await;
    let claude = at(info("s1", "", json!({"harness": "claude", "address": null, "deliverable": true})), "/w");
    r.replace("claude", Role::Harness, vec![claude]).await;
    let s1 = r.get("s1").await.unwrap();
    assert_eq!((s1.manager.as_deref(), s1.tab()), (Some("herdr"), Some("mobile")), "still herdr's tab");
    assert!(r.get("@orca_session_id:c1").await.is_some(), "the chat stays apart");
    // The same when the harness names the pane itself (an agent that inherited another manager's pane variable).
    let claude =
        at(info("s1", "", json!({"harness": "claude", "address": "orca_session_id:c1", "deliverable": true})), "/w");
    r.replace("claude", Role::Harness, vec![claude]).await;
    let s1 = r.get("s1").await.unwrap();
    assert_eq!((s1.manager.as_deref(), s1.tab()), (Some("herdr"), Some("mobile")), "still herdr's tab");
    assert!(r.get("@orca_session_id:c1").await.is_some());
    // The same while the node starts, when the harness lists before herdr does: its names wait for every plugin.
    let r = Registry::default();
    r.expect_plugins(["herdr", "orca", "claude"].map(String::from));
    let chat =
        at(info("@orca_session_id:c1", "main", json!({"harness": "claude", "address": "orca_session_id:c1"})), "/w");
    r.replace("orca", Role::Manager, vec![chat]).await;
    assert!(!r.plugin_settled("orca"));
    let claude = at(info("s1", "", json!({"harness": "claude", "address": null, "deliverable": true})), "/w");
    r.replace("claude", Role::Harness, vec![claude.clone()]).await;
    assert!(!r.plugin_settled("claude"));
    assert!(r.get("@orca_session_id:c1").await.is_some(), "the chat isn't taken before herdr lists");
    r.replace("herdr", Role::Manager, vec![at(info("s1", "mobile", json!({"harness": "claude"})), "/w")]).await;
    assert!(r.plugin_settled("herdr"), "the last one");
    r.replace("claude", Role::Harness, vec![claude]).await;
    let s1 = r.get("s1").await.unwrap();
    assert_eq!((s1.manager.as_deref(), s1.tab()), (Some("herdr"), Some("mobile")), "herdr's tab");
    assert!(r.get("@orca_session_id:c1").await.is_some(), "the chat stays apart");
    // Once every plugin has listed, the one unnamed pane in a folder takes its name as before.
    let r = Registry::default();
    r.expect_plugins(["orca", "claude"].map(String::from));
    let chat =
        at(info("@orca_session_id:c1", "main", json!({"harness": "claude", "address": "orca_session_id:c1"})), "/w");
    r.replace("orca", Role::Manager, vec![chat]).await;
    let claude = at(info("s1", "", json!({"harness": "claude", "address": null, "deliverable": true})), "/w");
    r.replace("claude", Role::Harness, vec![claude.clone()]).await;
    assert!(r.get("@orca_session_id:c1").await.is_some(), "not yet");
    assert!(!r.plugin_settled("orca") && r.plugin_settled("claude"));
    r.replace("claude", Role::Harness, vec![claude]).await;
    assert!(r.get("@orca_session_id:c1").await.is_none(), "named now");
    assert_eq!(r.get("s1").await.unwrap().manager.as_deref(), Some("orca"));
}

#[tokio::test]
async fn a_harness_never_takes_another_harnesss_session() {
    crate::test_watchdog::watch();
    let r = Registry::default();
    // herdr runs Claude Code in w1:p1; a gemini plugin claiming that pane is ignored.
    r.replace("herdr", Role::Manager, vec![info("@w1:p1", "c", json!({"harness": "claude", "address": "w1:p1"}))])
        .await;
    r.replace("gemini", Role::Harness, vec![info("g1", "", json!({"harness": "gemini", "address": "w1:p1"}))]).await;
    assert!(r.get("@w1:p1").await.is_some(), "the Claude pane stays as it was");
    // A claude session the Claude plugin reports can't be claimed by ID through another pane either.
    r.replace("claude", Role::Harness, vec![info("s1", "", json!({"deliverable": true}))]).await;
    r.replace("herdr", Role::Manager, vec![info("@w1:p2", "x", json!({"harness": "gemini", "address": "w1:p2"}))])
        .await;
    r.replace("gemini", Role::Harness, vec![info("s1", "", json!({"harness": "gemini", "address": "w1:p2"}))]).await;
    assert!(r.get("@w1:p2").await.is_some(), "not moved onto the Claude session");
    assert_eq!(r.get("s1").await.unwrap().meta.harness.as_deref(), Some("claude"));
}

#[tokio::test]
async fn a_harness_without_a_channel_still_owns_its_sessions_transcripts() {
    crate::test_watchdog::watch();
    let r = Registry::default();
    r.replace("herdr", Role::Manager, vec![info("g", "gem", json!({}))]).await;
    r.replace("gemini", Role::Harness, vec![info("g", "", json!({"deliverable": false}))]).await;
    let g = r.get("g").await.unwrap();
    assert_eq!(g.harness_plugin.as_deref(), Some("gemini"), "asked for its transcript and prompts");
    assert_eq!(g.meta.deliverable, Some(false), "and still typed into");
    r.replace("gemini", Role::Harness, vec![]).await;
    assert_eq!(r.get("g").await.unwrap().harness_plugin, None);
}

#[tokio::test]
async fn updates_merge_ended_sessions_stay_listed_and_names_resolve() {
    crate::test_watchdog::watch();
    let r = Registry::default();
    r.replace("herdr", Role::Manager, vec![info("a", "planning", json!({})), info("b", "planning", json!({}))]).await;
    let u = SessionInfoUpdate {
        session_update: SessionInfoTag::SessionInfoUpdate,
        title: None,
        updated_at: None,
        meta: Some(ext::meta_with(meta_key::SESSION, &json!({"status":"working"}))),
    };
    assert!(r.update("herdr", "a", &u).await);
    assert_eq!(r.get("a").await.unwrap().status(), Status::Working);
    assert!(!r.update("herdr", "zzz", &u).await, "an unknown session with too little to list");

    assert_eq!(r.find("planning").await.len(), 2, "ambiguous");
    r.ended(&SessionEnded { session_id: "b".into(), at: Timestamp::now(), how: How::TabClosed }).await;
    assert_eq!(r.find("planning").await.len(), 1);
    r.replace("herdr", Role::Manager, vec![info("a", "planning", json!({}))]).await;
    assert!(!r.get("b").await.unwrap().running(), "an ended session stays listed, not running");
}

#[tokio::test]
async fn an_unnamed_session_moves_to_its_real_id() {
    crate::test_watchdog::watch();
    let r = Registry::default();
    r.replace("herdr", Role::Manager, vec![info("@p1", "new", json!({"named": false}))]).await;
    r.renamed("herdr", "@p1", "real").await;
    assert!(r.get("@p1").await.is_none());
    assert_eq!(r.get("real").await.unwrap().meta.named, Some(true));
}

/// The harness's list carries the queue, labelled with who the node typed it for; the manager's relist keeps it;
/// the plugin going away takes it off.
#[tokio::test]
async fn queued_messages_come_from_the_harness_list_and_outlast_a_managers_relist() {
    crate::test_watchdog::watch();
    let r = Registry::default();
    r.replace("herdr", Role::Manager, vec![pane_named()]).await;
    let t = "From the phone: look at the footer";
    r.note_said("2a8e", t, t, "person:nathan", None);
    let mut cc = claude_code();
    cc.meta.as_mut().unwrap().insert(
        meta_key::SESSION.into(),
        json!({"harness": "claude", "deliverable": true, "queued": [
            {"text": "From the phone: look at  the footer", "at": Timestamp::now().to_string()},
            {"text": "typed in the terminal", "at": Timestamp::now().to_string()}]}),
    );
    r.replace("claude-code", Role::Harness, vec![cc]).await;
    let q = r.get("2a8e").await.unwrap().meta.queued.unwrap();
    assert_eq!((q[0].from.as_deref(), q[1].from.as_deref()), (Some("person:nathan"), None));
    r.replace("herdr", Role::Manager, vec![pane_named()]).await;
    assert_eq!(r.get("2a8e").await.unwrap().meta.queued.map(|q| q.len()), Some(2), "the manager's relist keeps it");
    r.plugin_gone("claude-code").await;
    assert_eq!(r.get("2a8e").await.unwrap().meta.queued, None);
}

/// The model a session is on is its harness's to say, in its list or in an update: the manager's relist, which
/// replaces the rest of what's known of the session, keeps it (found live: no session showed a model, sc-10674).
#[tokio::test]
async fn a_sessions_model_comes_from_its_harness_and_outlasts_a_managers_relist() {
    crate::test_watchdog::watch();
    let r = Registry::default();
    r.replace("herdr", Role::Manager, vec![pane_named()]).await;
    let mut cc = claude_code();
    cc.meta.as_mut().unwrap().insert(
        meta_key::SESSION.into(),
        json!({"harness": "claude", "deliverable": true,
            "model": {"name": "Opus 5.5", "id": "claude-opus-5-5", "value": "opus"}}),
    );
    r.replace("claude-code", Role::Harness, vec![cc]).await;
    let name = |s: Session| s.meta.model.map(|m| m.name);
    assert_eq!(name(r.get("2a8e").await.unwrap()).as_deref(), Some("Opus 5.5"), "from the harness's list");
    r.replace("herdr", Role::Manager, vec![pane_named()]).await;
    assert_eq!(name(r.get("2a8e").await.unwrap()).as_deref(), Some("Opus 5.5"), "the manager's relist keeps it");
    // A harness list that names none (a session resumed, before its first reply) leaves what was known.
    r.replace("claude-code", Role::Harness, vec![claude_code()]).await;
    assert_eq!(name(r.get("2a8e").await.unwrap()).as_deref(), Some("Opus 5.5"));
}

/// herdr's pane before it ties it to the session's ID.
fn pane() -> SessionInfo {
    info("@w5:p70", "fltest", json!({"address": "w5:p70", "named": false, "order": 7}))
}

/// herdr's entry once it knows the ID.
fn pane_named() -> SessionInfo {
    info("2a8e", "fltest", json!({"address": "w5:p70", "order": 7}))
}

/// Claude Code's own registration: its ID and a channel, no pane.
fn claude_code() -> SessionInfo {
    serde_json::from_value(json!({"sessionId": "2a8e", "cwd": "/w", "title": "fltest",
        "_meta": {"fleetlayer.dev/session": {"harness": "claude", "deliverable": true}}}))
    .unwrap()
}

async fn assert_both_halves(r: &Registry, manager_id: Option<&str>) {
    assert!(r.get("@w5:p70").await.is_none(), "one record: {:?}", r.all().await);
    let s = r.get("2a8e").await.unwrap();
    assert_eq!(
        (s.manager.as_deref(), s.harness_plugin.as_deref(), s.meta.deliverable),
        (Some("herdr"), Some("claude-code"), Some(true)),
        "{s:?}"
    );
    assert_eq!((s.meta.address.as_deref(), s.tab()), (Some("w5:p70"), Some("fltest")));
    assert_eq!(s.meta.order, Some(7), "its place in the manager's list comes with the manager's half");
    assert_eq!(s.manager_id.as_deref(), manager_id);
    assert_ne!(s.meta.named, Some(false), "never shown as unnamed");
}

/// The relists that can follow a merge, in either order and with a list herdr took before it knew the name.
async fn relist_keeps_both_halves(r: &Registry) {
    r.replace("herdr", Role::Manager, vec![pane()]).await;
    assert_both_halves(r, Some("@w5:p70")).await;
    r.replace("claude-code", Role::Harness, vec![claude_code()]).await;
    assert_both_halves(r, Some("@w5:p70")).await;
    r.replace("herdr", Role::Manager, vec![pane_named()]).await;
    assert_both_halves(r, None).await;
    r.replace("claude-code", Role::Harness, vec![claude_code()]).await;
    r.replace("herdr", Role::Manager, vec![pane_named()]).await;
    assert_both_halves(r, None).await;
}

fn renamed_change(rx: &mut broadcast::Receiver<Change>) -> Option<String> {
    while let Ok(c) = rx.try_recv() {
        if let Change::Removed { session_id, renamed_to } = c {
            assert_eq!(session_id, "@w5:p70");
            return renamed_to;
        }
    }
    None
}

#[tokio::test]
async fn a_pane_renamed_after_the_harness_listed_the_session_keeps_its_channel() {
    crate::test_watchdog::watch();
    let r = Registry::default();
    r.replace("claude-code", Role::Harness, vec![claude_code()]).await;
    r.replace("herdr", Role::Manager, vec![pane()]).await;
    assert_eq!(r.all().await.len(), 2, "two records until herdr knows the ID");
    let mut rx = r.subscribe();
    r.renamed("herdr", "@w5:p70", "2a8e").await;
    assert_eq!(renamed_change(&mut rx).as_deref(), Some("2a8e"), "renamed, never just removed");
    assert_both_halves(&r, None).await;
    relist_keeps_both_halves(&r).await;
}

#[tokio::test]
async fn a_pane_renamed_before_or_after_the_harness_lists_it_keeps_its_channel() {
    crate::test_watchdog::watch();
    // herdr's pane first, then the harness, then the rename.
    let r = Registry::default();
    r.replace("herdr", Role::Manager, vec![pane()]).await;
    r.replace("claude-code", Role::Harness, vec![claude_code()]).await;
    r.renamed("herdr", "@w5:p70", "2a8e").await;
    assert_both_halves(&r, None).await;
    relist_keeps_both_halves(&r).await;
    // The rename before the harness lists it.
    let r = Registry::default();
    r.replace("herdr", Role::Manager, vec![pane()]).await;
    r.renamed("herdr", "@w5:p70", "2a8e").await;
    r.replace("claude-code", Role::Harness, vec![claude_code()]).await;
    assert_both_halves(&r, None).await;
    relist_keeps_both_halves(&r).await;
}

#[tokio::test]
async fn a_start_joins_its_pane_to_the_harnesss_session() {
    crate::test_watchdog::watch();
    let r = Registry::default();
    r.replace("claude-code", Role::Harness, vec![claude_code()]).await;
    r.replace("herdr", Role::Manager, vec![pane()]).await;
    let mut rx = r.subscribe();
    assert!(r.join("herdr", "@w5:p70", "2a8e").await);
    assert_eq!(renamed_change(&mut rx).as_deref(), Some("2a8e"));
    assert_both_halves(&r, Some("@w5:p70")).await;
    assert_eq!(r.get("2a8e").await.unwrap().manager_session_id(), "@w5:p70", "herdr is asked by the pane");
    // herdr's own rename comes later and changes nothing; its lists then name it.
    r.renamed("herdr", "@w5:p70", "2a8e").await;
    assert_both_halves(&r, Some("@w5:p70")).await;
    relist_keeps_both_halves(&r).await;
    // Joined before herdr listed the pane at all: its first list lands on the session.
    let r = Registry::default();
    r.replace("claude-code", Role::Harness, vec![claude_code()]).await;
    assert!(r.join("herdr", "@w5:p70", "2a8e").await);
    r.replace("herdr", Role::Manager, vec![pane()]).await;
    assert_both_halves(&r, Some("@w5:p70")).await;
}

/// A session that ended in its pane (closed by a switch) and is resumed in a new pane joins the new one, though its
/// old record still names its old pane's manager (sc-13307: a switch back to Codex left it unreachable). A pane
/// that isn't listed, or has ended itself, doesn't take it.
#[tokio::test]
async fn a_resumed_session_joins_its_new_pane_though_it_ended_in_its_old_one() {
    crate::test_watchdog::watch();
    let r = Registry::default();
    r.replace("claude-code", Role::Harness, vec![claude_code()]).await;
    r.replace("herdr", Role::Manager, vec![pane()]).await;
    assert!(r.join("herdr", "@w5:p70", "2a8e").await);
    r.ended(&SessionEnded { session_id: "2a8e".into(), at: Timestamp::now(), how: How::TabClosed }).await;
    assert!(r.get("2a8e").await.unwrap().ended.is_some());
    // Its harness lists it again: the record keeps its old pane's manager, so the relist alone doesn't revive it.
    r.replace("claude-code", Role::Harness, vec![claude_code()]).await;
    assert!(!r.join("herdr", "@w5:p71", "2a8e").await, "the new pane isn't listed yet");
    let new_pane = info("@w5:p71", "fltest", json!({"address": "w5:p71", "named": false, "order": 8}));
    r.replace("herdr", Role::Manager, vec![new_pane]).await;
    assert!(r.join("herdr", "@w5:p71", "2a8e").await);
    let s = r.get("2a8e").await.unwrap();
    assert!(s.ended.is_none() && s.running(), "{s:?}");
    assert_eq!((s.manager.as_deref(), s.meta.address.as_deref()), (Some("herdr"), Some("w5:p71")));
    assert_eq!(s.meta.deliverable, Some(true), "its channel comes back with it");
    assert!(r.get("@w5:p71").await.is_none(), "one record");
}

#[tokio::test]
async fn a_relist_says_which_merged_sessions_got_their_harness_back() {
    crate::test_watchdog::watch();
    let r = Registry::default();
    assert!(r.replace("claude-code", Role::Harness, vec![claude_code()]).await.is_empty(), "new: nothing lacked");
    r.replace("herdr", Role::Manager, vec![pane_named()]).await;
    assert!(r.replace("claude-code", Role::Harness, vec![claude_code()]).await.is_empty(), "an ordinary listing");
    // A session the manager listed first gains its harness on the harness's first list: nothing to warn about.
    let r = Registry::default();
    r.replace("herdr", Role::Manager, vec![pane_named()]).await;
    assert!(r.replace("claude-code", Role::Harness, vec![claude_code()]).await.is_empty(), "first listing");
    // A merged record that lost the harness's half gets it back, and says so.
    let r = Registry::default();
    r.replace("claude-code", Role::Harness, vec![claude_code()]).await;
    r.replace("herdr", Role::Manager, vec![pane()]).await;
    r.renamed("herdr", "@w5:p70", "2a8e").await;
    {
        let mut sessions = r.sessions.write().await;
        let s = sessions.get_mut("2a8e").unwrap();
        (s.harness_plugin, s.meta.deliverable) = (None, None);
    }
    assert_eq!(r.replace("claude-code", Role::Harness, vec![claude_code()]).await, vec!["2a8e".to_string()]);
    assert_both_halves(&r, None).await;
}

/// Claude Code's registration for session `id`.
fn claude_code_as(id: &str) -> SessionInfo {
    let mut i = claude_code();
    i.session_id = id.into();
    i
}

#[tokio::test]
async fn after_clear_a_new_agent_in_the_same_pane_is_its_own_session() {
    crate::test_watchdog::watch();
    let r = Registry::default();
    r.replace("claude-code", Role::Harness, vec![claude_code()]).await;
    r.replace("herdr", Role::Manager, vec![pane()]).await;
    r.renamed("herdr", "@w5:p70", "2a8e").await;
    // `/clear`: the same pane takes a new ID, a real-to-real rename. The old ID's names follow it.
    r.replace("claude-code", Role::Harness, vec![claude_code_as("b")]).await;
    r.renamed("herdr", "2a8e", "b").await;
    assert!(r.get("2a8e").await.is_none());
    let b = r.get("b").await.unwrap();
    assert_eq!((b.manager.as_deref(), b.harness_plugin.as_deref()), (Some("herdr"), Some("claude-code")));
    r.replace("herdr", Role::Manager, vec![pane()]).await;
    assert!(r.get("@w5:p70").await.is_none(), "a list taken before it knew the new name lands on b");
    assert!(r.get("b").await.unwrap().manager.is_some());
    // The agent exits; another starts in the same pane, unnamed: it isn't b, and b's end isn't its.
    let e = SessionEnded { session_id: "b".into(), at: Timestamp::now(), how: How::TabClosed };
    r.ended(&e).await;
    r.replace("claude-code", Role::Harness, vec![]).await;
    r.replace("herdr", Role::Manager, vec![pane()]).await;
    let new = r.get("@w5:p70").await.expect("its own record");
    assert!(new.running() && new.harness_plugin.is_none());
    assert!(!r.get("b").await.unwrap().running());
    // Once the manager lists a session under its real ID, the rename's name for it is dropped too.
    let r = Registry::default();
    r.replace("herdr", Role::Manager, vec![pane()]).await;
    r.renamed("herdr", "@w5:p70", "2a8e").await;
    r.replace("herdr", Role::Manager, vec![pane_named()]).await;
    assert!(r.aliases.lock().unwrap().is_empty(), "{:?}", r.aliases.lock().unwrap());
}

#[tokio::test]
async fn a_restarted_session_manager_starts_with_no_names_for_its_panes() {
    crate::test_watchdog::watch();
    let r = Registry::default();
    r.replace("claude-code", Role::Harness, vec![claude_code()]).await;
    r.replace("herdr", Role::Manager, vec![pane()]).await;
    assert!(r.join("herdr", "@w5:p70", "2a8e").await);
    r.plugin_gone("herdr").await;
    // herdr numbers its panes again; w5:p70 now runs another agent, not yet named.
    r.replace("herdr", Role::Manager, vec![info("@w5:p70", "other", json!({"address": "w5:p70", "named": false}))])
        .await;
    assert_eq!(r.get("@w5:p70").await.unwrap().tab(), Some("other"), "its own record");
    let a = r.get("2a8e").await.unwrap();
    assert_eq!((a.manager.as_deref(), a.harness_plugin.as_deref()), (None, Some("claude-code")));
}

#[tokio::test]
async fn a_rename_or_join_never_takes_another_agents_session() {
    crate::test_watchdog::watch();
    let r = Registry::default();
    let gemini = info("g1", "gem", json!({"harness": "gemini", "address": "w9:p1"}));
    r.replace("gemini", Role::Harness, vec![gemini]).await;
    r.replace("herdr", Role::Manager, vec![pane()]).await;
    // A name that led to the pane before stays as it was too.
    r.aliases.lock().unwrap().insert("@w5:p1".into(), ("@w5:p70".into(), "renamed:herdr".into()));
    r.renamed("herdr", "@w5:p70", "g1").await;
    assert!(r.get("@w5:p70").await.is_some(), "left as it was");
    assert_eq!(r.aliases.lock().unwrap().get("@w5:p1").map(|(t, _)| t.as_str()), Some("@w5:p70"));
    assert!(!r.aliases.lock().unwrap().contains_key("@w5:p70"), "no name added for the pane");
    assert_eq!(r.get("g1").await.unwrap().meta.harness.as_deref(), Some("gemini"));
    assert!(!r.join("herdr", "@w5:p70", "g1").await);
    // Nor a session that has a session manager already.
    let r = Registry::default();
    r.replace("claude-code", Role::Harness, vec![claude_code()]).await;
    r.replace("herdr", Role::Manager, vec![pane_named(), info("@w6:p1", "t2", json!({"address": "w6:p1"}))]).await;
    assert!(!r.join("herdr", "@w6:p1", "2a8e").await);
    assert!(r.get("@w6:p1").await.is_some());
}

/// A hook's permission prompt arriving while the usage-limit menu is up keeps its own ID: it never takes the menu's,
/// which Needs you and push leave out (hosted audit, sc-12808). Over a permission dialog it still takes the dialog's.
#[test]
fn a_hook_permission_never_takes_the_usage_limit_menus_id() {
    let menu: BlockedPrompt =
        serde_json::from_value(json!({"id": format!("{}0123456789abcdef", ext::USAGE_LIMIT_PROMPT),
        "kind": "question", "at": "2026-12-15T09:00:00Z", "source": "screen",
        "questions": [{"header": "Usage limit", "question": "What do you want to do?", "multiSelect": false,
            "options": [{"n": 1, "label": "Stop and wait for limit to reset"}]}]}))
        .unwrap();
    assert!(menu.is_usage_limit());
    let hook: BlockedPrompt = serde_json::from_value(json!({"id": "toolu_01", "kind": "permission",
        "at": "2026-12-15T09:01:00Z", "source": "hook", "toolUseId": "toolu_01",
        "tool": {"name": "Bash", "kind": "shell", "input": {"command": "rm -rf build"}}}))
    .unwrap();
    let after = over_screen_prompt(Some(&menu), Some(hook.clone())).unwrap();
    assert_eq!(after.id, "toolu_01");
    assert!(!after.is_usage_limit());
    assert!(!ext::is_usage_limit_prompt(&serde_json::to_value(&after).unwrap()), "Needs you and push show it");
    // Over the dialog for the same call, the hook's prompt still binds to it.
    let mut dialog = hook.clone();
    dialog.id = "screen-00000000000000aa".into();
    dialog.source = "screen".into();
    dialog.tool_use_id = None;
    assert_eq!(over_screen_prompt(Some(&dialog), Some(hook.clone())).unwrap().id, "screen-00000000000000aa");
    // A question asked without stopping covers neither the dialog nor the menu (hosted audit, #673); a question on
    // screen gives way to it.
    let asked: BlockedPrompt = serde_json::from_value(json!({"id": "codex-ask-c1", "kind": "question",
        "at": "2026-12-15T09:02:00Z", "source": "hook", "keepsWorking": true,
        "questions": [{"header": "", "question": "Which colour?", "multiSelect": false, "options": [{"n": 1, "label": "Red"}]}]}))
    .unwrap();
    assert_eq!(over_screen_prompt(Some(&dialog), Some(asked.clone())).unwrap().id, "screen-00000000000000aa");
    assert_eq!(over_screen_prompt(Some(&menu), Some(asked.clone())).unwrap().id, menu.id);
    let mut on_screen = asked.clone();
    on_screen.id = "screen-00000000000000cc".into();
    on_screen.source = "screen".into();
    on_screen.keeps_working = false;
    assert_eq!(over_screen_prompt(Some(&on_screen), Some(asked)).unwrap().id, "codex-ask-c1");
    // A permission prompt is never the menu, whatever its ID.
    let mut forged = serde_json::to_value(&after).unwrap();
    forged["id"] = json!(menu.id);
    forged["source"] = json!("screen");
    assert!(!ext::is_usage_limit_prompt(&forged));
}

/// sc-13257, 16 Dec 2026: herdr read a Codex turn as done right after its first message, while Codex's app-server
/// still had the turn running, and the session's parent was told it was done. The agent's own word wins over the
/// pane's reading, except for a prompt the pane shows.
#[tokio::test]
async fn codex_says_whether_it_works_over_its_panes_reading() {
    crate::test_watchdog::watch();
    let at = |mut i: SessionInfo| {
        i.cwd = Some("/w".into());
        i
    };
    let pane =
        |status: &str| at(info("@w1:p1", "w1:p1", json!({"harness": "codex", "address": "w1:p1", "status": status})));
    let thread = |status: &str| {
        at(info("t1", "", json!({"harness": "codex", "address": null, "deliverable": true, "status": status})))
    };
    let r = Registry::default();
    r.replace("herdr", Role::Manager, vec![pane("idle")]).await;
    r.replace("codex", Role::Harness, vec![thread("working")]).await;
    assert_eq!(r.get("t1").await.unwrap().status(), Status::Working, "joined: Codex says it works");
    let since = r.get("t1").await.unwrap().meta.status_changed_at;
    // herdr's list and its updates read done mid-turn: still working, and not a change.
    r.replace("herdr", Role::Manager, vec![pane("done")]).await;
    assert_eq!(r.get("t1").await.unwrap().status(), Status::Working);
    let u = SessionInfoUpdate {
        session_update: SessionInfoTag::SessionInfoUpdate,
        title: None,
        updated_at: None,
        meta: Some(ext::meta_with(
            meta_key::SESSION,
            &SessionMeta { status: Some(Status::Done), ..Default::default() },
        )),
    };
    r.update("herdr", "@w1:p1", &u).await;
    let t = r.get("t1").await.unwrap();
    assert_eq!((t.status(), t.meta.status_changed_at), (Status::Working, since));
    // A prompt on its screen shows, whatever Codex says.
    r.replace("herdr", Role::Manager, vec![pane("blocked")]).await;
    assert_eq!(r.get("t1").await.unwrap().status(), Status::Blocked);
    // A question Codex asked without stopping shows on its screen, so the pane reads blocked; Codex works on, and the
    // session is working, its question still listed (sc-13310's live check, 17 Dec 2026: messages were refused).
    let asked = json!({"id": "codex-ask-c1", "kind": "question", "at": "2026-12-17T10:57:15Z", "source": "hook",
        "questions": [{"header": "", "question": "Which colour?", "multiSelect": false,
            "options": [{"n": 1, "label": "Red"}, {"n": 2, "label": "Type something"}], "other": 2}],
        "keepsWorking": true});
    let asking = |status: &str, prompt: &serde_json::Value| {
        at(info(
            "t1",
            "",
            json!({"harness": "codex", "address": null, "deliverable": true, "status": status, "prompt": prompt}),
        ))
    };
    r.replace("codex", Role::Harness, vec![asking("working", &asked)]).await;
    let t = r.get("t1").await.unwrap();
    assert_eq!(t.status(), Status::Working);
    assert!(t.meta.blocked_prompt().is_some_and(|p| p.keeps_working));
    assert!(t.meta.waiting_prompt().is_none());
    // Its turn over, the question still open: idle, whichever reading came last, since a message is its answer.
    r.replace("codex", Role::Harness, vec![asking("idle", &asked)]).await;
    assert_eq!(r.get("t1").await.unwrap().status(), Status::Idle);
    r.replace("herdr", Role::Manager, vec![pane("blocked")]).await;
    let t = r.get("t1").await.unwrap();
    assert_eq!(t.status(), Status::Idle);
    assert!(t.meta.blocked_prompt().is_some_and(|p| p.keeps_working));
    // A prompt that stops the agent (keepsWorking unset): blocked, whatever Codex says.
    let mut stops = asked.clone();
    stops.as_object_mut().unwrap().remove("keepsWorking");
    r.replace("codex", Role::Harness, vec![asking("working", &stops)]).await;
    r.replace("herdr", Role::Manager, vec![pane("blocked")]).await;
    assert_eq!(r.get("t1").await.unwrap().status(), Status::Blocked);
    r.replace("codex", Role::Harness, vec![thread("working")]).await;
    r.replace("herdr", Role::Manager, vec![pane("blocked")]).await;
    // A dialog read off the screen that holds Codex (a permission prompt), then Codex's next report with a question asked
    // without stopping: the dialog stays, and so does blocked (hosted audit, #673).
    let dialog = json!({"id": "screen-00000000000000bb", "kind": "permission", "at": "2026-12-17T10:58:00Z",
        "source": "screen", "tool": {"name": "Bash", "kind": "shell", "input": {"command": "rm -rf build"}}});
    r.replace("codex", Role::Harness, vec![thread("working")]).await;
    r.replace("herdr", Role::Manager, vec![pane("blocked")]).await;
    r.set_startup_prompt("t1", None, serde_json::from_value(dialog).unwrap()).await;
    assert_eq!(
        r.get("t1").await.unwrap().meta.blocked_prompt().map(|p| p.id.as_str()),
        Some("screen-00000000000000bb")
    );
    r.replace("codex", Role::Harness, vec![asking("working", &asked)]).await;
    let t = r.get("t1").await.unwrap();
    assert_eq!(t.meta.blocked_prompt().map(|p| p.id.as_str()), Some("screen-00000000000000bb"));
    assert_eq!(t.status(), Status::Blocked);
    r.replace("herdr", Role::Manager, vec![pane("blocked")]).await;
    r.replace("codex", Role::Harness, vec![thread("working")]).await;
    // Codex idle: the pane's done stays done.
    r.replace("codex", Role::Harness, vec![thread("idle")]).await;
    r.replace("herdr", Role::Manager, vec![pane("done")]).await;
    assert_eq!(r.get("t1").await.unwrap().status(), Status::Done);
    // Codex working again, the pane still done: working.
    r.replace("codex", Role::Harness, vec![thread("working")]).await;
    assert_eq!(r.get("t1").await.unwrap().status(), Status::Working);
    // The plugin stops listing the thread (it restarted, or the thread ended): its last word goes with it, and the
    // pane's reading counts again (hosted audit, on #659).
    r.replace("codex", Role::Harness, vec![]).await;
    r.replace("herdr", Role::Manager, vec![pane("idle")]).await;
    let t = match r.get("t1").await {
        Some(t) => t,
        None => r.get("@w1:p1").await.unwrap(),
    };
    assert_eq!((t.status(), t.harness_status), (Status::Idle, None));
    r.replace("codex", Role::Harness, vec![thread("working")]).await;
    // A TUI read from its files (no channel to the agent): the pane's reading, as before.
    let local =
        at(info("t1", "", json!({"harness": "codex", "address": null, "deliverable": false, "status": "working"})));
    r.replace("codex", Role::Harness, vec![local]).await;
    r.replace("herdr", Role::Manager, vec![pane("done")]).await;
    assert_eq!(r.get("t1").await.unwrap().status(), Status::Done);
}
