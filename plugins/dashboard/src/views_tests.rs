use super::*;

/// A finished turn that left work running says so beside "Finished" (the tasks named under Details), and only tasks
/// still running count; the working line shows only while the agent works, counting from its turn's start and naming
/// the tool running now (sc-12024).
#[test]
fn a_finished_turn_with_work_running_says_so_and_the_working_line_follows_status() {
    let mut x: Session = serde_json::from_value(serde_json::json!({
        "node": "laptop", "sessionId": "s1",
        "meta": {"status": "done", "turn": {"cause": "message", "at": "2026-12-10T00:00:00Z"}, "background": [
            {"kind": "shell", "id": "b1", "description": "Keep the queue entry <alive>", "status": "running"},
            {"kind": "shell", "id": "b2", "description": "An old build", "status": "completed"}
        ]}
    }))
    .unwrap();
    let st = session_status(&x, 0);
    assert!(
        st.contains("Finished")
            && st.ends_with(r#" ·&nbsp;<span class="session-bg">1 task running in the background</span>"#),
        "last, so a phone's second line never cuts off how long ago: {st}"
    );
    assert!(!st.contains("alive"), "named under Details, never only on hover: {st}");
    let now = iso_ms("2026-12-10T00:01:05Z").unwrap();
    let call = vec![serde_json::json!({"kind": "tool", "tool": {"name": "Bash", "summary": "cargo test"}})];
    let idle = working_line(&x, &call, now);
    assert!(idle.contains(r#"role="status" data-elapsed="" hidden>"#), "{idle}");
    x.meta.status = Some("working".into());
    assert!(!session_status(&x, 0).contains("in the background"), "working says it all");
    let w = working_line(&x, &call, now);
    assert!(w.contains(r#"data-elapsed="65">"#) && w.contains("<i></i><i></i><i></i>"), "{w}");
    assert!(w.contains(r#"<b>Working</b><span class="chat-working-time"> · 1m 5s</span>"#), "{w}");
    assert!(w.contains(r#"<span class="chat-working-tool"> · running <code>cargo test</code>"#), "{w}");
    let answered = vec![
        serde_json::json!({"kind": "tool", "tool": {"name": "Bash"}}),
        serde_json::json!({"kind": "result", "text": "ok"}),
    ];
    assert!(working_line(&x, &answered, now).contains(r#"<span class="chat-working-tool" hidden>"#));
    x.meta.status = Some("done".into());
    x.meta.background = Some(vec![]);
    assert!(!session_status(&x, 0).contains("in the background"));
    x.meta.background = Some(vec![serde_json::json!({"description": "a"}), serde_json::json!({"description": "b"})]);
    assert!(session_status(&x, 0).contains("2 tasks running in the background"));
}

/// A node too old for the control plane shows it beside its version, why in the title, escaped (sc-10084).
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
/// A 1Password reveal reads in plain words, its reason set apart; the set's hash and full paths only under Details.
#[test]
fn a_reveal_request_is_said_in_plain_words() {
    let a = Approval {
        line: "\u{201C}ds infra\u{201D} on mac wants to call \u{201C}reveal/5c6f\u{201D}".into(),
        detail: Some(
            "reveal {\"refs\": [\"op://tokens/terraform/credential\"], \"set\": \"5c6f\", \"why\": \"plan only\", \
             \"command\": [\"bash\", \"/tmp/x/plan.sh\"], \"cwd\": \"/code/racks\"}"
                .into(),
        ),
        ..Default::default()
    };
    let html = plain_request(&a, None).unwrap();
    let plain = html.split("<details").next().unwrap();
    assert!(plain.contains("<strong>tokens / terraform / credential</strong> from 1Password"), "{html}");
    assert!(plain.contains("<code>bash plan.sh</code>") && plain.contains("racks"), "{html}");
    assert!(plain.contains(r#"<p class="why">plan only</p>"#), "{html}");
    assert!(!plain.contains("5c6f") && !plain.contains("/tmp/x"), "only under Details: {html}");
    assert!(html.contains("<summary>Details</summary>") && html.contains("5c6f"), "{html}");
    assert!(plain_request(&Approval { detail: Some("call {}".into()), ..Default::default() }, None).is_none());
}

#[test]
fn a_detail_block_keeps_lines_and_marks_only_the_diff() {
    let d = "FROM FLEETLAYER: x\n\nTHE CHANGE:\n--- a\n+++ b\n@@ -1 +1 @@\n-Old <b>\n+New\n context\n\nTHE NEW TEXT:\n- a rule\n";
    let h = detail_block(d);
    assert!(h.starts_with("<pre class=\"detail-block\">"));
    assert!(h.contains("<span class=\"del\">-Old &lt;b&gt;</span><span class=\"add\">+New</span> context\n"), "{h}");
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
        c.contains(r#"class="btn btn-sm composer-stop" formaction="/_/sessions/laptop/s1/interrupt" formnovalidate>"#),
        "{c}"
    );
    assert!(c.contains("Message api") && c.contains("Not sent: &lt;x&gt;."), "{c}");
    let idle: Session =
        serde_json::from_value(serde_json::json!({"sessionId": "s1", "node": "laptop", "meta": {"status": "idle"}}))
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
    assert!(o.contains("<h1>Overview</h1>") && o.contains("Needs you") && o.contains("billing-bugfix@workers"), "{o}");
    // The demo's approvals are past the overview's three (Needs you has them, with their buttons); the offline
    // machine is at the top of Machines.
    assert!(o.contains("old-mini") && o.contains("Offline"));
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
    assert!(needs < o.find(r#"id="machines-h""#).unwrap(), "{o}");
    assert!(o.contains(r#"title="Rented by the machines plugin: build · cx42 · fsn1">rented</span>"#), "{o}");
    assert!(o.contains("2 problems"), "old-mini and cookies; the paused box isn't one: {o}");
    let rented2: Vec<&crate::model::Node> = s.nodes.iter().filter(|n| n.name == "rented-2").collect();
    assert_eq!(super::machine_state(&s, "rented-2", &rented2), ("", "Paused"));
}

/// The overview fits one 1440x900 screen (sc-11015): no strip of numbers, the three most urgent of Needs you, a line
/// for each of six machines (broken ones first), four working sessions and three events, each list with a "See all"
/// where it's cut.
#[test]
fn the_overview_shows_the_top_of_each_list() {
    let s = crate::demo::Demo::new().snapshot();
    let o = overview(&s, &ctx());
    assert!(!o.contains(r#"class="strip""#) && !o.contains("Machines online"), "{o}");
    let section = |id: &str| {
        let at = o.find(&format!(r#"aria-labelledby="{id}""#)).unwrap_or_else(|| panic!("{id}: {o}"));
        o[at..at + o[at..].find("</section>").unwrap()].to_string()
    };
    let needs = section("needs");
    assert_eq!(needs.matches(r#"<div class="row">"#).count(), 3, "{needs}");
    assert!(needs.contains(r#"<a class="list-more" href="/needs-you">See all 8</a>"#), "{needs}");

    let machines = section("machines-h");
    assert_eq!(machines.matches(r#"class="row row-tight mline""#).count(), 6, "{machines}");
    assert!(machines.contains(r#"<a class="list-more" href="/machines">See all 8</a>"#), "{machines}");
    assert!(!machines.contains("Details"), "one link to the rest, not two: {machines}");
    let (offline, look, healthy) =
        (machines.find("Offline").unwrap(), machines.find("Needs a look").unwrap(), machines.find("Healthy").unwrap());
    assert!(offline < look && look < healthy, "broken machines first: {machines}");
    assert!(!machines.contains("plist") && !machines.contains("noderow"), "no plugins or node rows: {machines}");

    let working = section("working-h");
    assert_eq!(working.matches(r#"class="row row-tight""#).count(), 4, "{working}");
    let events = section("events-h");
    assert!(o.find(r#"aria-labelledby="working-h""#) < o.find(r#"aria-labelledby="events-h""#), "working, then events");
    assert_eq!(events.matches(r#"<div class="row row-tight">"#).count(), 3, "{events}");
}

/// With nothing waiting, the headline says so and there's no Needs you list to repeat it.
#[test]
fn a_quiet_fleet_has_no_needs_you_list() {
    let s = crate::demo::Demo::of(crate::demo::Fleet::Quiet).snapshot();
    let o = overview(&s, &ctx());
    assert!(o.contains("Everything's running. Nothing needs you."), "{o}");
    assert!(!o.contains(r#"id="needs""#), "{o}");
    assert!(o.contains(r#"id="working-h""#) && o.contains(r#"id="machines-h""#), "{o}");
}

/// Fleet's Machines names a plugin with a problem in words, not only in red, and in the sans face (sc-11015).
#[test]
fn a_failing_plugin_is_named_in_words() {
    let s = crate::demo::Demo::new().snapshot();
    let (_, why) =
        s.plugin_problems().into_iter().map(|(n, p, w)| (n, (p, w))).next().expect("the demo's failing plugin");
    let page = machine_list(&s, &s.machines(), 0, None);
    assert!(
        page.contains(&format!(r#"<b class="is-bad" title="{}">{} is failing</b>"#, esc(&why.1), why.0)),
        "in the problem red: {page}"
    );
}

/// A request opened on Needs you (`crate::todo`), as the first entry.
fn approvals(s: &Snapshot, c: &Ctx) -> String {
    crate::todo::page(
        &crate::todo::entries(&[], &s.pending_approvals(), &s.sessions, &s.limits),
        &[],
        None,
        None,
        Default::default(),
        Ok(()),
        c,
    )
}

/// Needs you has the requests; Access keeps the windows and the approving devices, and nothing to decide.
#[test]
fn approvals_and_access_are_separate_pages() {
    let s = crate::demo::Demo::new().snapshot();
    let a = approvals(&s, &ctx());
    assert!(a.contains("<h1>Needs you</h1>") && a.contains(r#"action="/_/approvals/ap_7d21""#), "{a}");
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
    assert!(o.contains("41 files · version 18, sent 2\u{a0}h\u{a0}ago") && o.contains("4 targets"), "{o}");
    assert!(o.contains("Offline: version 18 goes when it&#39;s back"), "{o}");
    assert!(
        o.contains(
            "Refused by the access policy: the access policy has no sync rule from studio to reviewer. Add a sync rule"
        ),
        "{o}"
    );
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
    let plain = sessions(&s, &c, SessionsFilter { node: Some("laptop"), manager: Some("none"), ..Default::default() });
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
    s.approvals.truncate(1);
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
    assert_eq!(ago(now - 10_000, now), "just\u{a0}now");
    assert_eq!(ago(now - 4 * 60_000, now), "4\u{a0}min\u{a0}ago");
    assert_eq!(ago(now - 3 * 3_600_000, now), "3\u{a0}h\u{a0}ago");
    assert_eq!(ago(now - 86_400_000, now), "1\u{a0}day\u{a0}ago");
    assert_eq!(until(now + 38 * 60_000, now), "in 38 min");
}

/// A session whose machine runs no plugin for its harness says so above its conversation, with the node's words on
/// the fix (sc-12591).
#[test]
fn a_session_without_its_harness_plugin_says_so() {
    let x: Session = serde_json::from_value(serde_json::json!({
        "sessionId": "s1", "node": "laptop",
        "meta": {"tab": "review", "harness": "codex", "status": "blocked",
                 "capabilities": {"interrupt": true, "missingPlugin": "Codex sessions run here, but <no> codex plugin"}}
    }))
    .unwrap();
    let parts = || SessionParts { sharing: "", details_open: false, waiting: "", foot: "" };
    let page = session_page(&x, &ctx(), Some(Err("Its transcript can't be read")), &[], None, parts());
    assert!(
        page.contains(
            "<strong>Its machine has no plugin for it.</strong> Codex sessions run here, but &lt;no&gt; codex plugin"
        ),
        "{page}"
    );
    let fine: Session =
        serde_json::from_value(serde_json::json!({"sessionId": "s1", "node": "laptop", "meta": {}})).unwrap();
    assert!(!session_page(&fine, &ctx(), None, &[], None, parts()).contains("has no plugin"));
}

/// A session waiting on a question it asked reads "Needs you" with the question's title on its page, and its row in a
/// list says "Has a question" once, without the title again (sc-12390).
#[test]
fn a_session_waiting_on_its_question_reads_needs_you_and_its_row_says_so_once() {
    let x: Session = serde_json::from_value(serde_json::json!({
        "node": "edge", "sessionId": "f4e2",
        "meta": {"status": "idle", "tab": "deploy", "forms": [{"id": "q_dk3p", "version": 1, "plugin": "questions",
            "title": "Add a deploy key for edge", "askedAt": "2026-12-15T09:00:00Z",
            "questions": [{"header": "Deploy key", "kind": "done", "question": "Create a deploy key",
                "options": [{"label": "Done"}]}]}]}
    }))
    .unwrap();
    let st = session_status(&x, 0);
    assert!(st.contains("Needs you") && st.contains(r#"title="Add a deploy key for edge">"#), "{st}");
    let row = session_row(&x, 0);
    assert!(row.contains(">Has a question</a>") && !row.contains("Add a deploy key"), "{row}");
}

/// The overview lists what Needs you lists, and counts what the sidebar counts (sc-13525): a question asked by a
/// session that has since ended is still waiting, so the overview doesn't say "Nothing needs you" beside a 1.
#[test]
fn the_overview_counts_what_needs_you_counts() {
    let s = crate::demo::Demo::new().snapshot();
    let asked = crate::questions::waiting(&s, None, &[], ctx().now);
    let o = super::overview_with(&s, &ctx(), &asked);
    let sidebar = crate::waiting::Counts::of(asked.len(), &s, true).waiting;
    assert!(o.contains(&format!("{sidebar} waiting for an answer")), "the sidebar's {sidebar}: {o}");
    assert!(o.contains(&format!(r#"Needs you <span class="count">{sidebar}</span>"#)), "the section's number too: {o}");
    let page = crate::todo::entries(&asked, &s.pending_approvals(), &s.sessions, &s.limits).len();
    assert_eq!(page, sidebar, "Needs you's list and the sidebar agree");

    // Only an ended session's question left: it's on the overview, not "Nothing needs you".
    let mut s = crate::demo::Demo::of(crate::demo::Fleet::Quiet).snapshot();
    let ended =
        crate::demo::Demo::new().snapshot().sessions.into_iter().find(|x| x.title.as_deref() == Some("copy-check"));
    s.sessions.push(ended.expect("the demo's ended copy-check session"));
    let asked = crate::questions::waiting(&s, None, &[], ctx().now);
    assert_eq!(asked.len(), 1);
    let o = super::overview_with(&s, &ctx(), &asked);
    assert!(!o.contains("Nothing needs you"), "{o}");
    assert!(o.contains("1 thing needs you: 1 waiting for an answer."), "{o}");
    assert!(o.contains("copy-check"), "{o}");
}
