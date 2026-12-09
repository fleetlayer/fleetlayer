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
    let waiting = vec![Waiting { session: &x, item: Item::Form(step), at: at("2026-12-08T10:00:00Z"), first: false }];
    let a: Approval = serde_json::from_value(json!({"id": "a1", "status": "pending", "from": "release@studio",
        "verb": "start", "to": "deploy@edge", "createdAt": at("2026-12-08T09:00:00Z"), "mayDecide": true}))
    .unwrap();
    let approvals = vec![&a];
    let all = entries(&waiting, &approvals);
    assert_eq!(all.iter().map(Entry::key).collect::<Vec<_>>()[0], "approval/a1", "the older one first");
    let none = |_: &str| None;
    let c = Ctx { can_act: true, csrf: "tok", now: at("2026-12-08T11:00:00Z"), stepup: &none, here: "/needs-you" };
    let o = page(&all, None, Ok(()), &c);
    assert!(
        o.contains("<h1>Needs you</h1></div>") && !o.contains("class=\"summary\""),
        "no line under the heading: {o}"
    );
    assert!(o.contains(r#"<span class="todo-title">Paste the staging token</span>"#), "{o}");
    assert!(!o.contains("ago") && !o.contains("<time"), "no times on rows: {o}");
    assert!(o.contains(r#"href="/needs-you?item=approval%2Fa1" aria-current="true""#), "the first is open: {o}");
    let k = all[1].key();
    let o = page(&all, Some(&k), Ok(()), &c);
    assert!(o.contains(r#"class="todo has-sel""#) && o.contains("q-form"), "the chosen form is open: {o}");
    let o = page(&all, Some("gone"), Ok(()), &c);
    assert!(o.contains(r#"class="todo""#), "one that's gone falls back to the first: {o}");
    assert!(page(&[], None, Ok(()), &c).contains("quiet-empty"), "a quiet line with nothing waiting");
}

fn chrono_ms(s: &str) -> i64 {
    s.parse::<jiff::Timestamp>().unwrap().as_millisecond()
}
