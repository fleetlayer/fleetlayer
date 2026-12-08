use serde_json::json;

use super::*;

fn form(v: serde_json::Value) -> Form {
    serde_json::from_value(v).unwrap()
}

fn one() -> Form {
    form(json!({"id": "q_1", "version": 3, "askedAt": "2026-12-07T10:00:00Z", "questions": [
        {"question": "Which <version>?", "kind": "one", "recommended": 1,
         "options": [{"label": "2.0.0"}, {"label": "1.9.0", "description": "keeps the old export"}]}]}))
}

fn fields(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

#[test]
fn a_form_is_shown_only_to_whom_it_is_for() {
    let mut f = one();
    assert!(for_person(&f, Some("sam")) && for_person(&f, None));
    f.to = Some("kim".into());
    assert!(!for_person(&f, Some("sam")), "someone else's");
    assert!(for_person(&f, Some("kim")));
    assert!(for_person(&f, None), "the login key sees it; the control plane refuses its answer");
}

#[test]
fn an_answer_is_read_off_the_card_as_shown() {
    let f = one();
    assert_eq!(answers(&f, &fields(&[("q0", "1")])).unwrap(), vec![QuestionAnswer { chosen: vec![1], text: None }]);
    let words = answers(&f, &fields(&[("q0", "1"), ("t0", "  only on weekends ")])).unwrap();
    assert_eq!(
        words,
        vec![QuestionAnswer { chosen: vec![], text: Some("only on weekends".into()) }],
        "words replace it"
    );
    assert_eq!(answers(&f, &fields(&[])).unwrap_err(), "Choose an answer first.");
    assert!(answers(&f, &fields(&[("q0", "7")])).unwrap_err().contains("doesn't fit"));
    let mut closed = one();
    closed.questions[0].other = false;
    assert_eq!(answers(&closed, &fields(&[("t0", "mine")])).unwrap_err(), "Choose an answer first.", "no own words");

    let many = form(json!({"id": "q_2", "version": 1, "askedAt": "2026-12-07T10:00:00Z", "questions": [
        {"question": "Where?", "kind": "many", "options": [{"label": "a"}, {"label": "b"}, {"label": "c"}]},
        {"question": "Why?", "kind": "text"}]}));
    let a = answers(&many, &fields(&[("q0", "0"), ("q0", "2"), ("t0", "and d"), ("t1", "because")])).unwrap();
    assert_eq!(a[0], QuestionAnswer { chosen: vec![0, 2], text: Some("and d".into()) });
    assert_eq!(answer_lines(&many, &a), vec!["a, c, “and d”", "“because”"]);
    assert_eq!(answers(&many, &fields(&[("q0", "0")])).unwrap_err(), "Answer each question first.");
}

#[test]
fn what_became_of_an_answer_reads_as_on_the_phone() {
    assert_eq!(outcome(&json!({"done": "taken", "form": {"taken": true}}), Some("sam")), Ok(()));
    let by = |who: &str| {
        json!({"done": "refused", "form": {"taken": false, "reason": "answered",
        "answeredBy": {"person": who, "from": "Kim's phone"}}})
    };
    assert_eq!(outcome(&by("kim"), Some("sam")).unwrap_err(), "Answered by kim from Kim's phone.");
    assert_eq!(outcome(&by("sam"), Some("sam")), Ok(()), "its own answer, sent again");
    let why = |r: &str| outcome(&json!({"done": "refused", "form": {"taken": false, "reason": r}}), None).unwrap_err();
    assert_eq!(why("changed"), "The question changed. Look again and answer.");
    assert_eq!(why("withdrawn"), "The agent took that question back.");
    assert_eq!(why("gone"), "That question is gone.");
}

#[test]
fn the_card_chooses_the_recommended_option_and_escapes_what_the_agent_wrote() {
    let x = Session { session_id: "s1".into(), node: "laptop".into(), ..Default::default() };
    let card = form_card(&x, &one(), "tok", Ok(()), 0);
    assert!(card.contains("Which &lt;version&gt;?"), "{card}");
    assert!(card.contains(r#"name="q0" value="1" checked"#) && card.contains("Recommended"), "{card}");
    assert!(card.contains(r#"placeholder="Or write your own""#) && card.contains(r#"name="version" value="3""#));
    assert!(card.contains(r#"data-keep="laptop/s1/q_1/3""#));
    let off = form_card(&x, &one(), "tok", Err("Sign in with your passkey."), 0);
    assert!(!off.contains("<form") && off.contains("Sign in with your passkey."), "{off}");
}

#[test]
fn the_list_puts_high_priority_and_stopped_sessions_first_then_the_oldest() {
    let sessions: Vec<Session> = serde_json::from_value(json!([
        {"sessionId": "a", "node": "n", "meta": {"tab": "a", "running": true, "forms": [
            {"id": "q_new", "version": 1, "askedAt": "2026-12-07T10:30:00Z", "questions": [{"question": "new", "kind": "text"}]},
            {"id": "q_old", "version": 1, "askedAt": "2026-12-07T10:00:00Z", "questions": [{"question": "old", "kind": "text"}]},
            {"id": "q_bad", "version": 1, "askedAt": "not a time", "questions": []},
            {"id": "q_kim", "version": 1, "to": "kim", "askedAt": "2026-12-07T09:00:00Z", "questions": [{"question": "k", "kind": "text"}]}]}},
        {"sessionId": "b", "node": "n", "meta": {"tab": "b", "running": true, "forms": [
            {"id": "q_hi", "version": 1, "priority": "high", "askedAt": "2026-12-07T10:40:00Z", "questions": [{"question": "hi", "kind": "text"}]}]}},
        {"sessionId": "c", "node": "n", "meta": {"tab": "c", "running": true,
            "prompt": {"id": "p1", "kind": "permission", "at": "2026-12-07T10:50:00Z", "tool": {"name": "Bash"}}}}]))
    .unwrap();
    let s = Snapshot { sessions, ..Default::default() };
    let keys = |answered: &[Answered]| -> Vec<String> {
        waiting(&s, Some("sam"), answered, 0).iter().map(Waiting::key).collect()
    };
    assert_eq!(keys(&[]), ["n/b/q_hi/1", "n/c/prompt/p1", "n/a/q_old/1", "n/a/q_new/1"]);
    let done = Answered {
        key: "n/a/q_old/1".into(),
        node: "n".into(),
        session_id: "a".into(),
        session: "a@n".into(),
        what: "old".into(),
        lines: vec![],
        at: 0,
    };
    assert_eq!(keys(&[done]), ["n/b/q_hi/1", "n/c/prompt/p1", "n/a/q_new/1"], "answered here a moment ago");
}

#[tokio::test]
async fn answered_recently_keeps_the_last_ten_for_a_day() {
    let r = Recent::default();
    let a = |n: i64| Answered {
        key: format!("k{}", n / 1000),
        node: "n".into(),
        session_id: "s".into(),
        session: "s@n".into(),
        what: String::new(),
        lines: vec![],
        at: n,
    };
    for n in 0..12 {
        r.add("p_sam", a(n * 1000)).await;
    }
    let mine = r.of("p_sam", 12_000).await;
    assert_eq!((mine.len(), mine[0].key.as_str()), (10, "k11"), "newest first");
    assert!(r.of("p_kim", 12_000).await.is_empty(), "each viewer their own");
    assert!(r.of("p_sam", 11_000 + RECENT_MS).await.is_empty(), "a day later");
}

#[test]
fn a_questions_web_address_is_a_link_and_the_rest_stays_escaped() {
    let html = linked("1) Open https://signin.example.com/account/links and <b>sign in</b>.");
    assert!(html.contains(r#"<a href="https://signin.example.com/account/links" target="_blank" rel="noopener noreferrer">https://signin.example.com/account/links</a>"#), "{html}");
    assert!(html.contains("&lt;b&gt;sign in&lt;/b&gt;."), "{html}");
    assert_eq!(linked("no address here"), "no address here");
}

#[test]
fn an_answered_rows_session_reads_like_the_waiting_cards() {
    assert_eq!(session_label("pr-review@reviewer", "reviewer"), "<b>pr-review</b> on reviewer");
    assert_eq!(session_label("a<b@n", "n"), "<b>a&lt;b</b> on n");
}

#[test]
fn a_lone_step_is_one_click_done_or_a_note_and_in_a_form_a_box_to_tick() {
    // sc-10984, Nathan's q_37: a lone step is answered with one click on Done, or "Can't do it yet" and a note.
    let step = form(json!({"id": "q_3", "version": 1, "askedAt": "2026-12-07T10:00:00Z", "questions": [
        {"question": "Create the deploy key", "kind": "done", "options": [{"label": "Done"}]}]}));
    let x = Session { session_id: "s1".into(), node: "laptop".into(), ..Default::default() };
    let card = form_card(&x, &step, "tok", Ok(()), 0);
    assert!(card.contains(r#"data-one-click"#), "{card}");
    assert!(
        card.contains(
            r#"<button type="submit" name="q0" value="0" class="btn btn-sm btn-primary" data-step-done>Done</button>"#
        ),
        "{card}"
    );
    assert!(card.contains("Can't do it yet"), "{card}");
    assert!(
        card.contains(r#"hidden><label class="prompt-other">"#)
            && card.contains("Can't do it yet: tell the agent why</span>")
            && card.contains("data-step-send>Send note"),
        "{card}"
    );
    assert!(!card.contains(r#"type="checkbox""#) && !card.contains(r#"type="radio""#), "{card}");
    // In a form of several questions, Done is a box to tick, sent with the rest.
    let mut two = step.clone();
    two.questions.push(serde_json::from_value(json!({"question": "Anything else?", "kind": "text"})).unwrap());
    let card = form_card(&x, &two, "tok", Ok(()), 0);
    assert!(
        card.contains(r#"<input type="checkbox" name="q0" value="0">"#) && !card.contains("data-one-click"),
        "{card}"
    );
    let both = answers(&step, &fields(&[("q0", "0"), ("t0", "it's in the vault")])).unwrap();
    assert_eq!(
        both,
        vec![QuestionAnswer { chosen: vec![0], text: Some("it's in the vault".into()) }],
        "words don't untick it"
    );
    assert_eq!(answer_lines(&step, &both), vec!["Done, “it's in the vault”"]);
    let words = answers(&step, &fields(&[("t0", "the console is down")])).unwrap();
    assert_eq!(words, vec![QuestionAnswer { chosen: vec![], text: Some("the console is down".into()) }]);
    assert_eq!(answers(&step, &fields(&[])).unwrap_err(), "Choose an answer first.");
}

#[test]
fn a_steps_lines_after_the_first_are_numbered_steps() {
    assert_eq!(step_lines("Create the key"), ("Create the key", vec![]));
    assert_eq!(
        step_lines("Set up the key:\n1. Create it\n  2) Paste it\n\n- Save\n2024 budget"),
        ("Set up the key:", vec!["Create it", "Paste it", "Save", "2024 budget"])
    );
    let step = form(json!({"id": "q_3", "version": 1, "askedAt": "2026-12-07T10:00:00Z", "questions": [
        {"question": "Set up the key:\n1. Create it\n2. Paste it", "kind": "done", "options": [{"label": "Done"}]}]}));
    let x = Session { session_id: "s1".into(), node: "laptop".into(), ..Default::default() };
    let card = form_card(&x, &step, "tok", Ok(()), 0);
    assert!(card.contains(r#"<span class="prompt-q prompt-q-step">Set up the key:</span>"#), "{card}");
    assert!(card.contains(r#"<ol class="prompt-steps"><li>Create it</li><li>Paste it</li></ol>"#), "{card}");
}
