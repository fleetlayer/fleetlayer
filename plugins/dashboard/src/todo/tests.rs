use serde_json::json;

use super::*;

fn form(v: serde_json::Value) -> Form {
    serde_json::from_value(v).unwrap()
}

/// A row's title is short: the asker's title, else the question's label, else its first line cut at a word.
#[test]
fn a_rows_title_is_the_askers_title_else_the_label_else_the_first_line() {
    let titled = form(
        json!({"id": "q_1", "version": 1, "askedAt": "2026-12-08T10:00:00Z", "title": "Which layout?\nMore words",
        "questions": [{"header": "Layout", "question": "Long text", "kind": "one", "options": [{"label": "A"}]}]}),
    );
    assert_eq!(form_title(&titled), "Which layout?");
    let labelled = form(json!({"id": "q_2", "version": 1, "askedAt": "2026-12-08T10:00:00Z",
        "questions": [{"header": "Release name", "question": "A paragraph…", "kind": "text"}]}));
    assert_eq!(form_title(&labelled), "Release name");
    // A one-word label says nothing in a list: the question's first line instead.
    let one_word = form(json!({"id": "q_4", "version": 1, "askedAt": "2026-12-08T10:00:00Z",
        "questions": [{"header": "Version", "question": "Which version goes out on Friday?\nDetails", "kind": "text"}]}));
    assert_eq!(form_title(&one_word), "Which version goes out on Friday?");
    let long = "word ".repeat(40);
    let bare = form(json!({"id": "q_3", "version": 1, "askedAt": "2026-12-08T10:00:00Z",
        "questions": [{"header": "", "question": format!("{long}\nsecond line"), "kind": "text"}]}));
    let t = form_title(&bare);
    assert!(t.ends_with('…') && t.chars().count() <= TITLE_MAX + 1 && !t.contains("second"), "{t}");
}

/// Questions, steps and requests share one list in the order they were asked; each row is a title and who asked,
/// with no time on it; the first is open beside the list unless the address chose another.
#[test]
fn everything_waiting_is_one_list_in_asked_order_with_the_chosen_one_open() {
    let x = crate::model::Session { session_id: "s1".into(), node: "laptop".into(), ..Default::default() };
    let step = form(json!({"id": "q_9", "version": 1, "askedAt": "2026-12-08T10:00:00Z",
        "questions": [{"header": "Token", "question": "Paste the staging token", "kind": "done", "options": [{"label": "Done"}]}]}));
    let at = |s: &str| chrono_ms(s);
    let waiting =
        vec![Waiting { session: &x, item: Item::Form(Box::new(step)), at: at("2026-12-08T10:00:00Z"), first: false }];
    let a: Approval = serde_json::from_value(json!({"id": "a1", "status": "pending", "from": "release@studio",
        "verb": "start", "to": "deploy@edge", "createdAt": at("2026-12-08T09:00:00Z"), "mayDecide": true}))
    .unwrap();
    let approvals = vec![&a];
    let all = entries(&waiting, &approvals, &[], &[]);
    assert_eq!(all.iter().map(Entry::key).collect::<Vec<_>>()[0], "approval/a1", "the older one first");
    let none = |_: &str| None;
    let c = Ctx { can_act: true, csrf: "tok", now: at("2026-12-08T11:00:00Z"), stepup: &none, here: "/needs-you" };
    let o = page(&all, &[], None, None, Filter::default(), Ok(()), &c);
    assert!(
        o.contains("<h1>Needs you</h1></div>") && !o.contains("class=\"summary\""),
        "no line under the heading: {o}"
    );
    assert!(o.contains(r#"<span class="todo-title">Paste the staging token</span>"#), "{o}");
    // How long ago each was asked, at the end of its row (Nathan, 10 Dec, in place of none).
    assert!(o.contains(r#"<span class="todo-age""#) && !o.contains("<time"), "short ages on rows: {o}");
    assert!(
        o.contains(r#"href="/needs-you?item=approval%2Fa1" data-kind="approvals" data-needs="" aria-current="true""#),
        "the first is open: {o}"
    );
    assert!(o.contains(r#"<div class="todo-item" data-item="approval/a1"><"#), "its card shows: {o}");
    let k = all[1].key();
    // Deciding the request comes back on the next one, never the first (Nathan, 9 Dec).
    assert!(o.contains(&format!(r#"name="back" value="/needs-you?item={}""#, esc(&enc(&k)))), "{o}");
    let o = page(&all, &[], None, Some(&k), Filter::default(), Ok(()), &c);
    assert!(o.contains(r#"class="todo has-sel""#) && o.contains("q-form"), "the chosen form is open: {o}");
    let o = page(&all, &[], None, Some("gone"), Filter::default(), Ok(()), &c);
    assert!(o.contains(r#"class="todo""#), "one that's gone falls back to the first: {o}");
    assert!(
        page(&[], &[], None, None, Filter::default(), Ok(()), &c).contains(r#"<div class="todo is-caught-up">"#),
        "the empty state with nothing waiting"
    );
}

/// Every item has a box to write to its agent (Nathan, 9 Dec): a request from one of the fleet's sessions gets a
/// message box to that session; a request from outside the fleet has no one to write to.
#[test]
fn a_request_has_a_box_to_write_to_the_session_that_asked() {
    let mut x = crate::model::Session { session_id: "s7".into(), node: "studio".into(), ..Default::default() };
    x.meta.tab = Some("release".into());
    let sessions = vec![x];
    let a: Approval = serde_json::from_value(json!({"id": "a1", "status": "pending", "from": "release@studio",
        "verb": "start", "to": "deploy@edge", "createdAt": 1, "mayDecide": true}))
    .unwrap();
    let approvals = vec![&a];
    let none = |_: &str| None;
    let c = Ctx { can_act: true, csrf: "tok", now: 2, stepup: &none, here: "/needs-you" };
    let o = page(&entries(&[], &approvals, &sessions, &[]), &[], None, None, Filter::default(), Ok(()), &c);
    assert!(
        o.contains(r#"<form class="todo-say" data-keep="todo-approval-a1-say" method="post" action="/_/sessions/studio/s7/say">"#)
            && o.contains(r#"placeholder="Write to the agent""#)
            && o.contains(r#"class="box-send" aria-label="Send""#),
        "{o}"
    );
    // Writing comes before deciding.
    assert!(o.find("todo-say").unwrap() < o.find("todo-actions").unwrap(), "{o}");
    let o = page(&entries(&[], &approvals, &[], &[]), &[], None, None, Filter::default(), Ok(()), &c);
    assert!(!o.contains("todo-say"), "no session to write to: {o}");
    let o = page(&entries(&[], &approvals, &sessions, &[]), &[], None, None, Filter::default(), Err("read-only"), &c);
    assert!(!o.contains("todo-say"), "not when they can't write: {o}");
}

fn chrono_ms(s: &str) -> i64 {
    s.parse::<jiff::Timestamp>().unwrap().as_millisecond()
}

/// What an item needs comes from the protocol (sc-11405): what its agent said, the desk when that's the only place, a
/// passkey that isn't the desk; approvals need nothing.
#[test]
fn needs_are_the_protocols() {
    let x = crate::model::Session { session_id: "s1".into(), node: "laptop".into(), ..Default::default() };
    let said = form(json!({"id": "q_1", "version": 1, "askedAt": "2026-12-08T10:00:00Z", "where": "desk",
        "questions": [{"question": "Plug in the key", "kind": "done", "options": [{"label": "Done"}]}]}));
    let passkey = form(json!({"id": "q_2", "version": 1, "askedAt": "2026-12-08T10:00:00Z", "needs": ["passkey"],
        "questions": [{"question": "Sign in to the registrar", "kind": "done", "options": [{"label": "Done"}]}]}));
    let waiting = vec![
        Waiting { session: &x, item: Item::Form(Box::new(said)), at: 1, first: false },
        Waiting { session: &x, item: Item::Form(Box::new(passkey)), at: 2, first: false },
    ];
    let all = entries(&waiting, &[], &[], &[]);
    assert_eq!(all[0].needs(), [Need::Desk]);
    assert_eq!(all[1].needs(), [Need::Passkey]);
    assert!(!Need::Passkey.at_desk() && !Need::OnePassword.at_desk() && Need::Desk.at_desk());
}

/// Every card is in the page, only the selected one shown, so a click on a row is instant (Nathan, 9 Dec); the
/// filter bar's kinds and where-you-are hide rows, and a needs read from an item's words marks its row.
#[test]
fn every_card_is_in_the_page_and_the_filter_hides_rows() {
    let x = crate::model::Session { session_id: "s1".into(), node: "laptop".into(), ..Default::default() };
    let step = form(json!({"id": "q_9", "version": 1, "askedAt": "2026-12-08T10:00:00Z",
        "questions": [{"question": "Approve the login with Touch ID on your Mac", "kind": "done", "options": [{"label": "Done"}]}]}));
    let ask = form(json!({"id": "q_8", "version": 1, "askedAt": "2026-12-08T11:00:00Z",
        "questions": [{"question": "Which region first?", "kind": "one", "options": [{"label": "eu"}, {"label": "us"}]}]}));
    let waiting = vec![
        Waiting { session: &x, item: Item::Form(Box::new(step)), at: 1, first: false },
        Waiting { session: &x, item: Item::Form(Box::new(ask)), at: 2, first: false },
    ];
    let all = entries(&waiting, &[], &[], &[]);
    assert_eq!((all[0].kind(), all[1].kind()), (Kind::Tasks, Kind::Questions));
    // As the control plane reads it (forms::needs_of): Touch ID, which already means the desk.
    assert_eq!(all[0].needs(), [Need::TouchId]);
    assert!(all[1].needs().is_empty());
    let none = |_: &str| None;
    let c = Ctx { can_act: true, csrf: "tok", now: 3, stepup: &none, here: "/needs-you" };
    let o = page(&all, &[], None, None, Filter::default(), Ok(()), &c);
    assert_eq!(o.matches(r#"<div class="todo-item""#).count(), 2, "every card: {o}");
    assert_eq!(o.matches(r#"<div class="todo-item" data-item"#).count(), 2);
    assert!(o.contains(r#"data-kind="tasks" data-needs="touch-id" aria-current="true">"#), "{o}");
    assert!(o.contains(r#"<span class="todo-need">Touch ID</span>"#), "{o}");
    assert!(
        o.contains(r#"<a href="/needs-you?kind=tasks" data-kind="tasks">Tasks<span class="seg-count">1</span></a>"#),
        "{o}"
    );
    // Away from the desk: the Touch ID step is hidden, and the question is the one open.
    let away = Filter { place: Where::Away, ..Filter::default() };
    let o = page(&all, &[], None, None, away, Ok(()), &c);
    assert!(o.contains(r#"data-kind="tasks" data-needs="touch-id" hidden>"#), "{o}");
    assert!(o.contains(r#"data-kind="questions" data-needs="" aria-current="true">"#), "{o}");
    assert!(
        o.contains(r#"<a href="/needs-you?where=away" data-where="away" aria-current="page">Away from desk</a>"#),
        "{o}"
    );
    // A kind with nothing in it says so.
    let o = page(&all, &[], None, None, Filter { kind: Some(Kind::Approvals), ..Filter::default() }, Ok(()), &c);
    assert!(o.contains(r#"<p class="todo-none-title">Nothing here</p>"#) && !o.contains("is-caught-up"), "{o}");
    // The filter box (Nathan, 10 Dec): every row carries the words it's found by, its questions and options too, and
    // the box shows what the address asked for; the script does the narrowing.
    let o = page(&all, &[], None, None, Filter { q: "Region <eu>", ..Filter::default() }, Ok(()), &c);
    assert!(o.contains(r#"name="q" value="Region &lt;eu&gt;""#), "{o}");
    assert!(o.contains(r#"data-find="s1@laptop which region first? eu us""#), "{o}");
    assert!(o.contains(r#"data-find="s1@laptop approve the login with touch id on your mac done""#), "{o}");
}

/// The Done list (Nathan, 10 Dec: "They can't just be completely hidden forever"): shown with `?view=done`, newest
/// first, each card what was asked, his choice and words, when and from where, and a box to follow it up; a sealed
/// row has no words; nothing of it without a history.
#[test]
fn done_shows_what_was_asked_and_answered() {
    let done = done::parse(&json!({"items": [
        {"id": "d_1", "item": "form:w:a1:q_1", "kind": "question", "title": "Which region first?",
         "asked": {"questions": [{"question": "Which region first?", "kind": "one", "options": [{"label": "eu"}, {"label": "us"}]}]},
         "answer": [{"chosen": [1], "text": "us, <quietly>"}], "answerText": "us. us, quietly",
         "askedAt": 1000, "doneAt": 2000, "via": "phone",
         "session": {"node": "w", "sessionId": "a1", "name": "api", "ended": false}},
        {"id": "d_2", "item": "ap_1", "kind": "approval", "sealed": true, "askedAt": 3000, "doneAt": "1970-01-01T00:00:04Z",
         "answer": null, "via": "dashboard", "session": {"node": "w", "sessionId": "b2c3d4e5f6", "name": null, "ended": true}}
    ]}));
    assert_eq!(done.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), ["d_2", "d_1"], "newest first");
    assert_eq!((done[0].done_at, done[0].filter_kind()), (4000, Kind::Approvals));
    let none = |_: &str| None;
    let c = Ctx { can_act: true, csrf: "tok", now: 62_000, stepup: &none, here: "/needs-you" };
    // Waiting: the switch, Done's rows in the page but hidden, so the filter box can look through them.
    let o = page(&[], &[], Some(&done), None, Filter::default(), Ok(()), &c);
    assert!(o.contains(r#"<a href="/needs-you" data-view="waiting" aria-current="page">Waiting<span class="seg-count">0</span></a>"#), "{o}");
    assert!(o.contains(r#"data-view="done" hidden>"#), "{o}");
    // Nothing waiting: the list's place is the empty state, with the last answers opening their cards.
    assert!(
        o.contains(r#"<div class="todo is-caught-up">"#)
            && o.contains(r#"<p class="todo-none-title">All caught up</p>"#),
        "{o}"
    );
    assert!(
        o.contains(r#"<a class="caught-up-row" href="/needs-you?view=done&amp;item="#)
            && o.contains("Follow up</span>"),
        "{o}"
    );
    assert!(o.contains(r#"href="/needs-you?view=done">All answered"#), "{o}");
    let o = page(&[], &[], Some(&done), None, Filter { fleet: Some((2, 9)), ..Filter::default() }, Ok(()), &c);
    assert!(o.contains("2 of your 9 sessions are working · "), "{o}");
    let o = page(&[], &[], None, None, Filter { fleet: Some((0, 1)), ..Filter::default() }, Ok(()), &c);
    assert!(o.contains("Your one session isn't working right now") && !o.contains("caught-up-recent"), "{o}");
    // Done: the newest open, its card sealed; the other's card has the question, his choice, his words and when.
    let o = page(&[], &[], Some(&done), None, Filter { done: true, ..Filter::default() }, Ok(()), &c);
    assert!(o.contains(r#"data-view="done" aria-current="true">"#), "{o}");
    assert!(
        o.contains(r#"Request from <span class="mono">b2c3d4e5</span>"#),
        "a sealed row is its kind and its session's short ID: {o}"
    );
    assert!(o.contains(r#"<span class="nm mono">b2c3d4e5</span>"#), "{o}");
    // Each row keeps its kind's icon (craftsman): a question's, a request's.
    assert!(o.contains(r#"data-view="done" aria-current="true"><span class="tile">"#), "{o}");
    assert!(o.contains("Its words are sealed to your devices."), "{o}");
    assert!(!o.contains(r#"href="/sessions/w/b2c3d4e5f6""#), "no Open session for one that has ended: {o}");
    assert!(o.contains("Follow up: it picks up where it left off"), "{o}");
    assert!(
        o.contains(
            r#"<p class="todo-done-a">us</p><blockquote class="todo-done-words">us, &lt;quietly&gt;</blockquote>"#
        ),
        "{o}"
    );
    assert!(o.contains("Answered from your phone 1\u{a0}min\u{a0}ago"), "{o}");
    assert!(o.contains(r#"action="/_/todo/done/d_1/note""#), "{o}");
    assert!(o.contains(r#"data-find="which region first? api@w which region first? eu us us. us, quietly""#), "{o}");
    assert!(o.contains(r#"aria-label="Where you are" hidden>"#), "{o}");
    // No history (a control plane without it): no switch.
    let o = page(&[], &[], Some(&[]), None, Filter::default(), Ok(()), &c);
    assert!(!o.contains("data-view"), "{o}");
}

/// A form's answer names the card it answered (sc-12965), so a card that leaves while it's open on this page says it
/// was answered, and where, rather than withdrawn. An approval's has no card to name.
#[test]
fn a_forms_answer_names_its_card() {
    let row = |item: &str, kind: &str, answer: serde_json::Value, via: &str| {
        done::parse(&json!([{"id": "d_1", "item": item, "kind": kind, "answer": answer, "askedAt": 1, "doneAt": 2,
            "via": via, "session": {"node": "w", "sessionId": "a1", "name": "api"}}]))
        .remove(0)
    };
    let q = row("form:w:a1:q_1", "question", json!([{"chosen": [0]}]), "phone");
    assert_eq!(q.form().as_deref(), Some("w/a1/q_1"));
    assert_eq!(q.elsewhere(), "You answered this from your phone.");
    assert_eq!(row("form:w:a1:q_2", "question", json!({"dismissed": true}), "terminal").elsewhere(), "You dismissed this in a terminal.");
    assert_eq!(row("form:w:a1:q_3", "task", json!([]), "dashboard").elsewhere(), "You marked this done on the dashboard.");
    assert_eq!(row("ap_1", "approval", json!({"approved": true}), "phone").form(), None);
    assert_eq!(row("prompt:w:a1", "prompt", json!({}), "phone").form(), None);
    let none = |_: &str| None;
    let c = Ctx { can_act: true, csrf: "tok", now: 62_000, stepup: &none, here: "/needs-you" };
    let o = page(&[], &[], Some(&[q]), None, Filter::default(), Ok(()), &c);
    assert!(
        o.contains(r#"<div class="todo-item" data-item="done/d_1" data-done-of="w/a1/q_1" data-done-note="You answered this from your phone." hidden>"#),
        "{o}"
    );
}

/// A linked machine whose questions can't be read gets a quiet line on Needs you, even with nothing waiting; an
/// offline one doesn't (it's offline, said elsewhere) (sc-12174).
#[test]
fn a_machine_whose_questions_cant_be_read_gets_a_quiet_line() {
    use crate::model::{Node, Reading, Snapshot};
    let now: i64 = 1_796_126_400_000;
    let at = jiff::Timestamp::from_millisecond(now - 30_000).unwrap().to_string();
    let broken = json!({"plugins": [{"name": "questions", "state": "broken", "reason": "exit code 1"}]});
    let reading = |key: &str| Reading {
        kind: "node.status".into(),
        key: key.into(),
        node: key.into(),
        at: at.clone(),
        data: broken.clone(),
    };
    let snap = Snapshot {
        nodes: vec![
            Node { name: "mac".into(), online: true, ..Default::default() },
            Node { name: "box".into(), online: false, ..Default::default() },
        ],
        readings: vec![reading("mac"), reading("box")],
        ..Default::default()
    };
    let unread = unread(&snap, now);
    assert_eq!(unread, vec![("mac".to_string(), forms::Unreadable::Stopped { reason: Some("exit code 1".into()) })]);
    let none = |_: &str| None;
    let c = Ctx { can_act: true, csrf: "tok", now, stepup: &none, here: "/needs-you" };
    let html = page(&[], &unread, None, None, Filter::default(), Ok(()), &c);
    assert!(
        html.contains(r#"<div class="notice is-warn todo-unread" role="status" title="exit code 1">"#)
            && html.contains(
                "Questions on mac can't be read right now: its questions plugin stopped and won&#39;t start again \
                 by itself. Restart Fleetlayer on mac from <a href=\"/fleet\">Machines</a>."
            ),
        "{html}"
    );
    // A machine that went quiet: when, in the page's own words.
    let silent = vec![("mac".to_string(), forms::Unreadable::Silent { since_ms: now - 12 * 60_000 })];
    let html = page(&[], &silent, None, None, Filter::default(), Ok(()), &c);
    assert!(
        html.contains("mac last reported <time datetime=") && html.contains(">12\u{a0}min\u{a0}ago</time>."),
        "{html}"
    );
    // Not "All caught up" while a machine is unread: what is known, its squares grey.
    assert!(html.contains("Nothing waiting from your other machines") && !html.contains("All caught up"), "{html}");
    assert!(html.contains(r#"<div class="todo is-caught-up is-partial">"#), "{html}");
    // The frame stays: the filters, as with something waiting.
    assert!(html.contains("todo-filters"), "{html}");
}

#[test]
fn with_no_sessions_yet_the_empty_state_offers_to_start_one() {
    let none = |_: &str| None;
    let c = Ctx { can_act: true, csrf: "tok", now: 3, stepup: &none, here: "/needs-you" };
    let f = Filter { fleet: Some((0, 0)), ..Filter::default() };
    let o = page(&[], &[], None, None, f, Ok(()), &c);
    assert!(o.contains(r#"Nothing's running yet · <a href="/sessions/new">Start a session</a>"#), "{o}");
}

/// How long ago each thing was asked (Nathan, 10 Dec): short at the end of its row, after the asker in the open one's
/// header, the exact time in the tooltip.
#[test]
fn each_row_and_the_open_one_say_how_long_ago_it_was_asked() {
    let now = chrono_ms("2026-12-10T12:00:00Z");
    let min = 60_000;
    assert_eq!(short_ago(now - 20_000, now), "just now");
    assert_eq!(short_ago(now - 5 * min, now), "5m ago");
    assert_eq!(short_ago(now - 125 * min, now), "2h ago");
    assert_eq!(short_ago(now - 30 * 60 * min, now), "yesterday");
    assert!(short_ago(chrono_ms("2026-12-03T12:00:00Z"), now).ends_with("Dec"), "a day this year");
    assert!(
        short_ago(chrono_ms("2025-12-03T12:00:00Z"), now).ends_with("2025"),
        "with the year when it isn't this one"
    );

    let mut x = crate::model::Session { session_id: "s7".into(), node: "studio".into(), ..Default::default() };
    x.meta.tab = Some("release".into());
    let sessions = vec![x];
    let a: Approval = serde_json::from_value(json!({"id": "a1", "status": "pending", "from": "release@studio",
        "verb": "start", "to": "deploy@edge", "createdAt": now - 125 * min, "mayDecide": true}))
    .unwrap();
    let approvals = vec![&a];
    let none = |_: &str| None;
    let c = Ctx { can_act: true, csrf: "tok", now, stepup: &none, here: "/needs-you" };
    let o = page(&entries(&[], &approvals, &sessions, &[]), &[], None, None, Filter::default(), Ok(()), &c);
    assert!(
        o.contains(r#"<span class="todo-age" data-asked=""#) && o.contains(r#"">2h ago</span></span>"#),
        "the row: {o}"
    );
    assert!(o.contains(r#"</span> · <span class="todo-when" data-asked=""#), "the open one's header: {o}");
}
