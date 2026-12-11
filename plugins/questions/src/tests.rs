use fleetlayer_protocol::forms::{AnsweredBy, FormAnswer, FormKind, FormOption, FormQuestion, QuestionAnswer};
use jiff::Timestamp;

use crate::store::{self, Ask, State, Store};

fn ship() -> Ask {
    Ask {
        title: Some("The release".into()),
        questions: vec![
            FormQuestion {
                header: String::new(),
                question: "Ship it today?".into(),
                kind: FormKind::YesNo,
                options: vec![],
                recommended: None,
            },
            FormQuestion {
                header: "Region".into(),
                question: "Which region first?".into(),
                kind: FormKind::One,
                options: ["eu", "us"].map(|l| FormOption { label: l.into(), description: None, preview: None }).into(),
                recommended: Some(0),
            },
        ],
        ..Default::default()
    }
}

fn by(person: &str) -> AnsweredBy {
    AnsweredBy { person: person.into(), from: "iPhone".into(), at: Timestamp::now(), id: None }
}

fn answer(id: &str, version: u32, person: &str) -> FormAnswer {
    let chosen = |c| QuestionAnswer { chosen: vec![c], text: None, sealed: None };
    FormAnswer {
        session_id: "s1".into(),
        form_id: id.into(),
        version,
        answers: vec![
            chosen(0),
            QuestionAnswer { chosen: vec![], text: Some("eu, but tell me first".into()), sealed: None },
        ],
        by: by(person),
        dismiss: false,
        sealed: false,
    }
}

#[test]
fn the_first_answer_to_the_open_version_is_taken_and_nothing_after_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Store::open(dir.path().into()).unwrap();
    let q = s.ask("review@laptop", "s1", ship(), Timestamp::now()).unwrap();
    assert_eq!((q.form.id.as_str(), q.form.version), ("q_1", 1));
    assert_eq!(q.form.questions[0].options.len(), 2, "yes and no filled in");
    // The agent replaces it: an answer to the old version is refused as changed.
    let mut again = ship();
    again.replaces = Some("q_1".into());
    assert_eq!(s.ask("review@laptop", "s1", again, Timestamp::now()).unwrap().form.version, 2);
    let old = s.answer(&answer("q_1", 1, "nathan"));
    assert_eq!((old.taken, old.reason.as_deref()), (false, Some("changed")));
    assert!(s.answer(&answer("q_1", 2, "nathan")).taken);
    // A second device, the same answer again (a retry): refused, saying who answered.
    let second = s.answer(&answer("q_1", 2, "dana"));
    assert_eq!((second.taken, second.answered_by.map(|b| b.person)), (false, Some("nathan".into())));
    assert!(s.open_of("s1").is_empty(), "off the session");
    assert_eq!(s.unsent(), ["q_1"]);
    // Another session's answer can't reach it.
    let mut elsewhere = answer("q_1", 2, "nathan");
    elsewhere.session_id = "s2".into();
    assert_eq!(s.answer(&elsewhere).reason.as_deref(), Some("gone"));
}

#[test]
fn an_answer_taken_survives_a_restart_and_is_sent_after_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Store::open(dir.path().into()).unwrap();
    s.ask("review@laptop", "s1", ship(), Timestamp::now()).unwrap();
    assert!(s.answer(&answer("q_1", 1, "nathan")).taken);
    drop(s);
    let mut s = Store::open(dir.path().into()).unwrap();
    assert_eq!(s.unsent(), ["q_1"], "still to send");
    assert!(!s.answer(&answer("q_1", 1, "dana")).taken, "taken stays taken");
    s.sent("q_1");
    assert!(Store::open(dir.path().into()).unwrap().unsent().is_empty());
    // The next question gets a new number.
    assert_eq!(s.ask("review@laptop", "s1", ship(), Timestamp::now()).unwrap().form.id, "q_2");
}

#[test]
fn a_withdrawn_question_takes_no_answer_and_only_its_session_withdraws_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Store::open(dir.path().into()).unwrap();
    s.ask("review@laptop", "s1", ship(), Timestamp::now()).unwrap();
    assert!(s.cancel("s2", "q_1", Timestamp::now()).is_err(), "not another session's");
    s.cancel("s1", "q_1", Timestamp::now()).unwrap();
    assert_eq!(s.answer(&answer("q_1", 1, "nathan")).reason.as_deref(), Some("withdrawn"));
    assert!(s.cancel("s1", "q_1", Timestamp::now()).is_err(), "once");
    let mut again = ship();
    again.replaces = Some("q_1".into());
    assert!(s.ask("review@laptop", "s1", again, Timestamp::now()).is_err(), "never opens again");
    assert!(matches!(s.get("q_1").unwrap().state, State::Withdrawn { .. }));
}

#[test]
fn a_session_keeps_at_most_eight_open_and_a_bad_question_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Store::open(dir.path().into()).unwrap();
    for _ in 0..store::MAX_OPEN {
        s.ask("review@laptop", "s1", ship(), Timestamp::now()).unwrap();
    }
    assert!(s.ask("review@laptop", "s1", ship(), Timestamp::now()).unwrap_err().contains("open questions"));
    let mut bad = ship();
    bad.questions[1].options.truncate(1);
    assert!(s.ask("review@laptop", "s2", bad, Timestamp::now()).unwrap_err().contains("2 to 8 options"));
}

#[test]
fn the_answer_reads_as_labels_and_the_persons_own_words() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Store::open(dir.path().into()).unwrap();
    s.ask("review@laptop", "s1", ship(), Timestamp::now()).unwrap();
    s.answer(&answer("q_1", 1, "nathan"));
    let text = store::answer_message(s.get("q_1").unwrap());
    assert_eq!(
        text,
        "Your question q_1 (\"The release\") was answered by nathan from iPhone:\n- Ship it today? → Yes\n- Which \
         region first? → in their own words: eu, but tell me first"
    );
}

#[test]
fn own_words_over_several_lines_are_quoted_so_the_message_can_be_typed() {
    // The phone's box takes Return as a new line: a line of the person's own words that starts with / or ! would make
    // the whole message unsayable (a command or a shell line), so each line is quoted under the answer.
    let dir = tempfile::tempdir().unwrap();
    let mut s = Store::open(dir.path().into()).unwrap();
    s.ask("review@laptop", "s1", ship(), Timestamp::now()).unwrap();
    let mut a = answer("q_1", 1, "nathan");
    a.answers[1].text = Some("eu first\n\n/tmp can go\n!important: ask me".into());
    s.answer(&a);
    let text = store::answer_message(s.get("q_1").unwrap());
    assert!(
        text.ends_with(
            "- Which region first? → in their own words:\n  > eu first\n  >\n  > /tmp can go\n  > !important: ask me"
        ),
        "{text}"
    );
    assert!(fleetlayer_protocol::link::sayable(&text).is_ok(), "{text}");
}

#[test]
fn a_question_for_one_person_takes_only_their_answer_even_before_the_node_shows_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Store::open(dir.path().into()).unwrap();
    s.ask("review@laptop", "s1", ship(), Timestamp::now()).unwrap();
    let mut for_dana = ship();
    for_dana.replaces = Some("q_1".into());
    for_dana.to = Some("@dana".into());
    let v2 = s.ask("review@laptop", "s1", for_dana, Timestamp::now()).unwrap();
    assert_eq!(v2.form.asked_at, s.get("q_1").unwrap().form.asked_at, "keeps its place");
    assert!(!s.answer(&answer("q_1", 2, "nathan")).taken);
    assert!(s.answer(&answer("q_1", 2, "dana")).taken);
    let mut email = ship();
    email.to = Some("dana@example.com".into());
    assert!(s.ask("review@laptop", "s1", email, Timestamp::now()).unwrap_err().contains("handle"));
}

#[test]
fn a_new_file_never_reuses_a_delivery_id() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Store::open(dir.path().into()).unwrap();
    s.ask("review@laptop", "s1", ship(), Timestamp::now()).unwrap();
    let first = s.delivery_id("q_1");
    drop(s);
    assert_eq!(Store::open(dir.path().into()).unwrap().delivery_id("q_1"), first, "kept across a restart");
    std::fs::remove_file(dir.path().join("questions.json")).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert_ne!(Store::open(dir.path().into()).unwrap().delivery_id("q_1"), first, "a lost file starts afresh");
}

/// A question outlives its session (Nathan, 8 Dec 2026): a restart keeps it open, with the tab its session had, so the
/// node can list that session again; nothing but its asker or a person ends it.
#[test]
fn a_question_stays_open_across_restarts_and_knows_its_sessions_tab() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Store::open(dir.path().into()).unwrap();
    s.ask("api review@laptop", "s1", ship(), Timestamp::now()).unwrap();
    drop(s);
    let s = Store::open(dir.path().into()).unwrap();
    assert_eq!(s.sessions(), ["s1"], "shown again after the restart");
    assert_eq!(s.open_of("s1").len(), 1);
    assert_eq!(s.tab_of("s1").as_deref(), Some("api review"));
    assert_eq!(s.tab_of("s2"), None);
}

#[test]
fn a_person_dismisses_any_version_once_and_the_asker_is_told() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Store::open(dir.path().into()).unwrap();
    s.ask("review@laptop", "s1", ship(), Timestamp::now()).unwrap();
    let mut again = ship();
    again.replaces = Some("q_1".into());
    s.ask("review@laptop", "s1", again, Timestamp::now()).unwrap();
    // Dismissed from a device still showing version 1: a dismissal names no answer, so the version doesn't matter.
    let mut d = answer("q_1", 1, "nathan");
    (d.answers, d.dismiss) = (vec![], true);
    assert!(s.answer(&d).taken);
    assert!(s.open_of("s1").is_empty(), "off every screen");
    assert_eq!(s.unsent(), ["q_1"], "the asker is still to be told");
    let late = s.answer(&answer("q_1", 2, "dana"));
    assert_eq!(
        (late.reason.as_deref(), late.answered_by.map(|b| b.person)),
        (Some("dismissed"), Some("nathan".into()))
    );
    assert!(s.cancel("s1", "q_1", Timestamp::now()).is_err(), "not open any more");
    assert!(
        store::answer_message(s.get("q_1").unwrap()).starts_with(
            "Your question q_1 (\"The release\") was dismissed by nathan from iPhone: they won't answer it."
        )
    );
    assert_eq!(s.status("s1", Timestamp::now())["questions"][0]["state"], "dismissed");
    s.sent("q_1");
    assert!(Store::open(dir.path().into()).unwrap().unsent().is_empty(), "told once");
    // A question for one person: only they dismiss it.
    let mut for_dana = ship();
    for_dana.to = Some("dana".into());
    s.ask("review@laptop", "s1", for_dana, Timestamp::now()).unwrap();
    let mut d = answer("q_2", 1, "nathan");
    (d.answers, d.dismiss) = (vec![], true);
    assert!(!s.answer(&d).taken);
}

/// An answer to a session that had ended resumes it. A resume that carried it is the send; one refused keeps the
/// answer, waiting for the session (not a problem of the plugin's), with why in `status`; never resumed twice.
#[test]
fn an_answer_kept_when_its_session_cant_be_resumed_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Store::open(dir.path().into()).unwrap();
    s.ask("review@laptop", "s1", ship(), Timestamp::now()).unwrap();
    s.ask("review@laptop", "s1", ship(), Timestamp::now()).unwrap();
    assert!(s.answer(&answer("q_1", 1, "nathan")).taken);
    assert!(s.answer(&answer("q_2", 1, "nathan")).taken);
    s.resumed("q_1", Timestamp::now(), None);
    s.resumed("q_2", Timestamp::now(), Some("laptop doesn't know where session s1 worked".into()));
    drop(s);
    let mut s = Store::open(dir.path().into()).unwrap();
    assert_eq!(s.unsent(), ["q_2"], "q_1 went with the resume");
    assert_eq!(s.waiting_for_session(), ["q_2"]);
    let st = s.status("s1", Timestamp::now());
    let q2 = &st["questions"][1];
    assert_eq!((q2["state"].as_str(), q2["sent"].as_bool()), (Some("answered"), Some(false)));
    assert!(q2["resume"].as_str().unwrap().contains("couldn't be resumed (laptop doesn't know"), "{q2}");
    assert!(st["questions"][0]["resume"].is_null() && st["questions"][0]["resumedAt"].is_string());
    // The session came back: the answer went as a message.
    s.sent("q_2");
    assert!(s.unsent().is_empty() && s.waiting_for_session().is_empty());
}

/// An answer that came sealed to this node (sc-12477) never crosses the plane in the clear: an ended session's resume
/// names the question and who answered, and the agent reads the words here, where they're kept.
#[test]
fn a_sealed_answer_resumes_an_ended_session_without_its_words() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Store::open(dir.path().into()).unwrap();
    s.ask("review@laptop", "s1", ship(), Timestamp::now()).unwrap();
    s.ask("review@laptop", "s1", ship(), Timestamp::now()).unwrap();
    let mut sealed = answer("q_1", 1, "nathan");
    sealed.sealed = true;
    assert!(s.answer(&sealed).taken);
    assert!(s.answer(&answer("q_2", 1, "nathan")).taken);
    drop(s);
    let mut s = Store::open(dir.path().into()).unwrap();
    let q1 = s.get("q_1").unwrap().clone();
    let q1 = &q1;
    let resume = store::sealed_resume_prompt(q1).unwrap();
    assert!(!resume.contains("tell me first"), "{resume}");
    assert!(resume.contains("answered by nathan") && resume.contains("fleetlayer ask status q_1"), "{resume}");
    // On this node the words are all there: in a message to the running session, and in `status`.
    assert!(store::answer_message(q1).contains("eu, but tell me first"));
    assert!(s.status("s1", Timestamp::now())["questions"][0].to_string().contains("eu, but tell me first"));
    // An answer that came in the clear resumes with itself, as before.
    assert_eq!(store::sealed_resume_prompt(s.get("q_2").unwrap()), None);
    let note = crate::Sent::Resumed { tab: "api review".into(), sealed: true }.note().unwrap();
    assert_eq!(
        note,
        "Answering resumed api review, whose session had ended. Your answer stays sealed until it reaches the agent's machine."
    );
}

#[test]
fn the_person_is_told_plainly_what_became_of_an_answer_to_an_ended_session() {
    use crate::Sent;
    assert_eq!(Sent::Delivered.note(), None);
    assert_eq!(
        Sent::Resumed { tab: "api review".into(), sealed: false }.note().unwrap(),
        "Its session had ended: answering resumed it (api review), with your answer as its first message."
    );
    let kept = Sent::Kept { why: "access control refused it".into() }.note().unwrap();
    assert!(kept.starts_with("Its session has ended and couldn't be resumed (access control refused it). Your answer"));
}

/// A send cut short by a restart may have arrived: its mark survives the restart, so a session that ended since isn't
/// resumed with the answer a second time (the model's counterexample: delivered, ended, restarted, resumed).
#[test]
fn a_send_under_way_is_on_disk_before_its_asked() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Store::open(dir.path().into()).unwrap();
    s.ask("review@laptop", "s1", ship(), Timestamp::now()).unwrap();
    assert!(s.answer(&answer("q_1", 1, "nathan")).taken);
    assert!(s.sending("q_1", true));
    drop(s);
    let mut s = Store::open(dir.path().into()).unwrap();
    assert!(matches!(s.get("q_1").unwrap().state, State::Answered { sending: true, sent: false, .. }));
    assert!(s.sending("q_1", false));
    assert!(matches!(s.get("q_1").unwrap().state, State::Answered { sending: false, .. }));
}

#[test]
fn a_step_reads_as_done_their_words_or_both() {
    // sc-10984: a step for the person is one Done checkbox, never Yes and No; words alone say it isn't done yet.
    let step = || Ask {
        questions: vec![FormQuestion {
            header: String::new(),
            question: "Create the deploy key".into(),
            kind: FormKind::Done,
            options: vec![],
            recommended: None,
        }],
        ..Default::default()
    };
    let cases = [
        (vec![0], None, "Create the deploy key → Done"),
        (vec![0], Some("it's in the vault"), "Create the deploy key → Done; in their own words: it's in the vault"),
        (
            vec![],
            Some("the console is down"),
            "Create the deploy key → not done yet; in their own words: the console is down",
        ),
    ];
    for (session, (chosen, text, line)) in cases.into_iter().enumerate() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open(dir.path().into()).unwrap();
        let q = s.ask("ops@laptop", &format!("s{session}"), step(), Timestamp::now()).unwrap();
        assert_eq!(q.form.questions[0].options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(), ["Done"]);
        let taken = s.answer(&FormAnswer {
            session_id: format!("s{session}"),
            form_id: q.form.id.clone(),
            version: 1,
            answers: vec![QuestionAnswer { chosen, text: text.map(str::to_owned), sealed: None }],
            by: by("nathan"),
            dismiss: false,
            sealed: false,
        });
        assert!(taken.taken, "{taken:?}");
        assert_eq!(store::answer_lines(s.get(&q.form.id).unwrap()), [line]);
    }
}

/// An answer goes to its own session on this node by `<id>@<node>` (sc-12477): with the node named, one the node no
/// longer lists is refused here, never looked for on other nodes through the plane with the words in it.
#[test]
fn an_answer_is_addressed_to_its_session_on_this_node() {
    assert_eq!(crate::own_session("s1", "laptop"), "s1@laptop");
}
