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
    let all = entries(&waiting, &approvals, &[]);
    assert_eq!(all.iter().map(Entry::key).collect::<Vec<_>>()[0], "approval/a1", "the older one first");
    let none = |_: &str| None;
    let c = Ctx { can_act: true, csrf: "tok", now: at("2026-12-08T11:00:00Z"), stepup: &none, here: "/needs-you" };
    let o = page(&all, None, Filter::default(), Ok(()), &c);
    assert!(
        o.contains("<h1>Needs you</h1></div>") && !o.contains("class=\"summary\""),
        "no line under the heading: {o}"
    );
    assert!(o.contains(r#"<span class="todo-title">Paste the staging token</span>"#), "{o}");
    assert!(!o.contains("ago") && !o.contains("<time"), "no times on rows: {o}");
    assert!(
        o.contains(r#"href="/needs-you?item=approval%2Fa1" data-kind="approvals" data-needs="" aria-current="true""#),
        "the first is open: {o}"
    );
    assert!(o.contains(r#"<div class="todo-item" data-item="approval/a1"><"#), "its card shows: {o}");
    let k = all[1].key();
    // Deciding the request comes back on the next one, never the first (Nathan, 9 Dec).
    assert!(o.contains(&format!(r#"name="back" value="/needs-you?item={}""#, esc(&enc(&k)))), "{o}");
    let o = page(&all, Some(&k), Filter::default(), Ok(()), &c);
    assert!(o.contains(r#"class="todo has-sel""#) && o.contains("q-form"), "the chosen form is open: {o}");
    let o = page(&all, Some("gone"), Filter::default(), Ok(()), &c);
    assert!(o.contains(r#"class="todo""#), "one that's gone falls back to the first: {o}");
    assert!(
        page(&[], None, Filter::default(), Ok(()), &c).contains("quiet-empty"),
        "a quiet line with nothing waiting"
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
    let o = page(&entries(&[], &approvals, &sessions), None, Filter::default(), Ok(()), &c);
    assert!(
        o.contains(r#"<form class="todo-say" data-keep="todo-approval-a1-say" method="post" action="/_/sessions/studio/s7/say">"#)
            && o.contains(r#"placeholder="Write to the agent""#)
            && o.contains(r#"class="box-send" aria-label="Send""#),
        "{o}"
    );
    // Writing comes before deciding.
    assert!(o.find("todo-say").unwrap() < o.find("todo-actions").unwrap(), "{o}");
    let o = page(&entries(&[], &approvals, &[]), None, Filter::default(), Ok(()), &c);
    assert!(!o.contains("todo-say"), "no session to write to: {o}");
    let o = page(&entries(&[], &approvals, &sessions), None, Filter::default(), Err("read-only"), &c);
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
    let all = entries(&waiting, &[], &[]);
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
    let all = entries(&waiting, &[], &[]);
    assert_eq!((all[0].kind(), all[1].kind()), (Kind::Tasks, Kind::Questions));
    // As the control plane reads it (forms::needs_of): Touch ID, which already means the desk.
    assert_eq!(all[0].needs(), [Need::TouchId]);
    assert!(all[1].needs().is_empty());
    let none = |_: &str| None;
    let c = Ctx { can_act: true, csrf: "tok", now: 3, stepup: &none, here: "/needs-you" };
    let o = page(&all, None, Filter::default(), Ok(()), &c);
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
    let o = page(&all, None, away, Ok(()), &c);
    assert!(o.contains(r#"data-kind="tasks" data-needs="touch-id" hidden>"#), "{o}");
    assert!(o.contains(r#"data-kind="questions" data-needs="" aria-current="true">"#), "{o}");
    assert!(
        o.contains(r#"<a href="/needs-you?where=away" data-where="away" aria-current="page">Away from desk</a>"#),
        "{o}"
    );
    // A kind with nothing in it says so.
    let o = page(&all, None, Filter { kind: Some(Kind::Approvals), ..Filter::default() }, Ok(()), &c);
    assert!(o.contains(r#"<p class="quiet-empty todo-none">Nothing here</p>"#), "{o}");
    // The filter box (Nathan, 10 Dec): every row carries the words it's found by, its questions and options too, and
    // the box shows what the address asked for; the script does the narrowing.
    let o = page(&all, None, Filter { q: "Region <eu>", ..Filter::default() }, Ok(()), &c);
    assert!(o.contains(r#"name="q" value="Region &lt;eu&gt;""#), "{o}");
    assert!(o.contains(r#"data-find="s1@laptop which region first? eu us""#), "{o}");
    assert!(o.contains(r#"data-find="s1@laptop approve the login with touch id on your mac done""#), "{o}");
}
