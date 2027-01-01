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

    let many = form(json!({"id": "q_2", "version": 1, "askedAt": "2026-12-07T10:00:00Z", "questions": [
        {"question": "Where?", "kind": "many", "options": [{"label": "a"}, {"label": "b"}, {"label": "c"}]},
        {"question": "Why?", "kind": "text"}]}));
    let a = answers(&many, &fields(&[("q0", "0"), ("q0", "2"), ("t0", "and d"), ("t1", "because")])).unwrap();
    assert_eq!(a[0], QuestionAnswer { chosen: vec![0, 2], text: Some("and d".into()) });
    assert_eq!(answers(&many, &fields(&[("q0", "0")])).unwrap_err(), "Answer each question first.");
}

#[test]
fn what_became_of_an_answer_reads_as_on_the_phone() {
    assert_eq!(outcome(&json!({"done": "taken", "form": {"taken": true}}), Some("sam")), Ok(None));
    let resumed = "Its session had ended: answering resumed it (api review), with your answer as its first message.";
    assert_eq!(
        outcome(&json!({"done": "taken", "form": {"taken": true, "note": resumed}}), Some("sam")),
        Ok(Some(resumed.to_string())),
        "the control plane's note is said to the person"
    );
    let by = |who: &str| {
        json!({"done": "refused", "form": {"taken": false, "reason": "answered",
        "answeredBy": {"person": who, "from": "Kim's phone"}}})
    };
    assert_eq!(outcome(&by("kim"), Some("sam")).unwrap_err(), "Answered by kim from Kim's phone.");
    assert_eq!(outcome(&by("sam"), Some("sam")), Ok(None), "its own answer, sent again");
    let why = |r: &str| outcome(&json!({"done": "refused", "form": {"taken": false, "reason": r}}), None).unwrap_err();
    assert_eq!(why("changed"), "The question changed. Look again and answer.");
    assert_eq!(why("withdrawn"), "The agent took that question back.");
    assert_eq!(why("gone"), "That question is gone.");
    assert_eq!(why("dismissed"), "Someone dismissed that question.");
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
    assert!(!off.contains("Dismiss"), "nothing to press without the right to answer: {off}");
}

/// Dismiss sits beside Send as a button of its own, after it in the form so Enter in a field never dismisses.
#[test]
fn the_card_has_a_dismiss_button_after_send() {
    let x = Session { session_id: "s1".into(), node: "laptop".into(), ..Default::default() };
    let card = form_card(&x, &one(), "tok", Ok(()), 0);
    let send = card.find(">Send</button>").expect("Send");
    let dismiss = card.find(r#"name="dismiss" value="1""#).expect("Dismiss");
    assert!(send < dismiss, "{card}");
    assert!(card.contains(r#"<button type="submit" class="btn btn-sm q-dismiss""#), "{card}");
    assert!(!card.contains("This session has ended"), "a live session: {card}");
}

/// The card names its question whatever the version (the draft of an answer is kept by it), who asked, and where a
/// message to them goes: what the page needs to keep an answer when the question is withdrawn under it (sc-12196).
#[test]
fn the_card_says_which_question_who_asked_and_where_a_message_goes() {
    let x = Session { session_id: "s1".into(), node: "lap top".into(), ..Default::default() };
    let card = form_card(&x, &one(), "tok", Ok(()), 0);
    let id = &one().id;
    assert!(card.contains(&format!(r#"data-form="lap top/s1/{id}""#)), "{card}");
    // Needs you's ID for it, as a Done row names it (sc-12965).
    assert!(card.contains(&format!(r#"data-item="form:lap top:s1:{id}""#)), "{card}");
    assert!(card.contains(r#"data-say="/_/sessions/lap+top/s1/say""#), "{card}");
    assert!(card.contains(&format!(r#"data-asker="{}""#, x.name())), "{card}");
}

/// A question outlives its session: an ended session's questions stay on the list, marked, and its prompt doesn't.
#[test]
fn an_ended_sessions_question_is_listed_and_marked() {
    let sessions: Vec<Session> = serde_json::from_value(json!([
        {"sessionId": "e", "node": "n", "ended": {"at": "2026-12-07T11:00:00Z"}, "meta": {"tab": "gone", "running": false,
            "prompt": {"id": "p9", "kind": "permission", "at": "2026-12-07T10:50:00Z", "tool": {"name": "Bash"}},
            "forms": [{"id": "q_e", "version": 1, "askedAt": "2026-12-07T10:00:00Z", "questions": [{"question": "still?", "kind": "text"}]}]}},
        {"sessionId": "r", "node": "n", "meta": {"tab": "stopped", "running": false,
            "forms": [{"id": "q_r", "version": 1, "askedAt": "2026-12-07T10:10:00Z", "questions": [{"question": "too?", "kind": "text"}]}]}}]))
    .unwrap();
    let s = Snapshot { sessions, ..Default::default() };
    let w = waiting(&s, Some("sam"), &[], 0);
    assert_eq!(w.iter().map(Waiting::key).collect::<Vec<_>>(), ["n/e/q_e/1", "n/r/q_r/1"], "no prompt of an ended one");
    let html: String = w
        .iter()
        .filter_map(|w| match &w.item {
            Item::Form(f) => Some(form_card(w.session, f, "tok", Ok(()), 0)),
            Item::Prompt(_) => None,
        })
        .collect();
    assert_eq!(html.matches("This session has ended: answering resumes it.").count(), 2, "{html}");
    assert!(html.contains(r#"action="/_/questions/n/e/q_e""#) && html.contains("Dismiss"), "{html}");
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
    let done = Answered { key: "n/a/q_old/1".into(), at: 0 };
    assert_eq!(keys(&[done]), ["n/b/q_hi/1", "n/c/prompt/p1", "n/a/q_new/1"], "answered here a moment ago");
}

#[tokio::test]
async fn answered_recently_keeps_the_last_ten_for_a_day() {
    let r = Recent::default();
    let a = |n: i64| Answered { key: format!("k{}", n / 1000), at: n };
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
fn a_lone_step_is_one_click_done_with_a_box_beside_it_and_in_a_form_a_box_to_tick() {
    // sc-10984, Nathan's q_37: a lone step is answered with one click on Done; the box beside it takes anything else
    // (Nathan, 9 Dec: every item has one, and no "Can't do it yet").
    let step = form(json!({"id": "q_3", "version": 1, "askedAt": "2026-12-07T10:00:00Z", "questions": [
        {"question": "Create the deploy key", "kind": "done", "options": [{"label": "Done"}]}]}));
    let x = Session { session_id: "s1".into(), node: "laptop".into(), ..Default::default() };
    let card = form_card(&x, &step, "tok", Ok(()), 0);
    assert!(card.contains(r#"data-one-click"#), "{card}");
    assert!(
        card.contains(
            r#"<button type="submit" class="btn btn-sm btn-primary" name="q0" value="0" data-step-done>Done</button>"#
        ),
        "{card}"
    );
    assert!(!card.contains("Can't do it"), "{card}");
    assert!(
        card.contains(r#"<textarea name="t0" rows="3" maxlength="8000" placeholder="Write to the agent">"#)
            && card.contains(r#"<button type="submit" class="box-send" aria-label="Send" data-step-send>"#),
        "{card}"
    );
    // The box, then Dismiss quietly, then Done as the one primary button.
    let (b, d, k) = (card.find("box-send").unwrap(), card.find(">Dismiss<").unwrap(), card.find(">Done<").unwrap());
    assert!(b < d && d < k && card.contains("btn-ghost q-dismiss"), "{card}");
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

#[test]
fn every_question_has_a_box_for_the_persons_own_words() {
    // Nathan, 9 Dec: every item takes anything else he wants to tell the agent, whatever the asker allowed: a form
    // asked before with "other": false gets the box too, and its words are taken.
    let yes_no = form(json!({"id": "q_4", "version": 1, "askedAt": "2026-12-07T10:00:00Z", "questions": [
        {"question": "Ship it?", "kind": "yesNo", "options": [{"label": "Yes"}, {"label": "No"}], "other": false}]}));
    let x = Session { session_id: "s1".into(), node: "laptop".into(), ..Default::default() };
    let card = form_card(&x, &yes_no, "tok", Ok(()), 0);
    assert!(card.contains(r#"<textarea name="t0""#), "{card}");
    assert_eq!(
        answers(&yes_no, &fields(&[("t0", "wait for the release")])).unwrap(),
        vec![QuestionAnswer { chosen: vec![], text: Some("wait for the release".into()) }]
    );
}
