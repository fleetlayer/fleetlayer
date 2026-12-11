use super::*;
use crate::notifications::tests::{app, bearer, join};

fn form(id: &str, kind: &str) -> Value {
    let options =
        if kind == "done" { json!([{"label": "Done"}]) } else { json!([{"label": "Postgres"}, {"label": "SQLite"}]) };
    json!({"id": id, "version": 1, "plugin": "questions", "askedAt": "2026-12-08T10:00:00Z",
        "questions": [{"header": "", "question": "Which database?", "kind": kind, "options": options}]})
}

async fn session(app: &App, forms: Vec<Value>, prompt: Value) {
    let s = json!({"sessionId": "9be4", "ended": null,
        "meta": {"tab": "deploy", "running": true, "forms": forms, "prompt": prompt}});
    crate::db::replace_sessions(&app.db, DEFAULT_TENANT, "workers", &[s]).await.unwrap();
}

/// A form's answer is kept as the person saw the form: its kind, title, Needs you ID and session, and the answer in
/// plain words (each option by its label, and what was typed), for search; a dismissal says so.
#[tokio::test]
async fn an_answer_is_kept_with_the_form_as_it_was_asked() {
    let app = app().await;
    session(&app, vec![form("q_1", "one"), form("q_2", "done")], Value::Null).await;
    let answers = [QuestionAnswer { chosen: vec![1], text: Some("it's small".into()), sealed: None }];
    let d = form_done(&app, DEFAULT_TENANT, "deploy@workers", "q_1", &answers, false).await.unwrap();
    assert_eq!((d.kind, d.item.as_str(), d.title.as_str()), ("question", "form:workers:9be4:q_1", "Which database?"));
    assert_eq!(
        (d.node.as_deref(), d.session_id.as_deref(), d.session_name.as_deref()),
        (Some("workers"), Some("9be4"), Some("deploy"))
    );
    assert_eq!(d.answer_text, "SQLite\nit's small");
    assert_eq!(d.asked["id"], "q_1");
    let d = form_done(&app, DEFAULT_TENANT, "9be4@workers", "q_2", &[], true).await.unwrap();
    assert_eq!((d.kind, &d.answer), ("task", &json!({"dismissed": true})), "by its ID too");
    assert!(form_done(&app, DEFAULT_TENANT, "deploy@workers", "q_9", &[], false).await.is_none());
}

/// A sealed answer's words never reached the plane (sc-12477): history keeps the option chosen and "(sealed)" where the
/// words were, and only that it was sealed, not the envelope.
#[tokio::test]
async fn a_sealed_answer_is_kept_without_its_envelope() {
    let app = app().await;
    session(&app, vec![form("q_1", "one")], Value::Null).await;
    let answers = [QuestionAnswer { chosen: vec![1], text: None, sealed: Some("ENVELOPE".into()) }];
    let d = form_done(&app, DEFAULT_TENANT, "deploy@workers", "q_1", &answers, false).await.unwrap();
    assert_eq!(d.answer_text, "SQLite\n(sealed)");
    assert_eq!(d.answer, json!([{"chosen": [1], "sealed": true}]));
    assert!(!d.answer.to_string().contains("ENVELOPE"));
}

/// A prompt's answer names the options picked by their labels.
#[tokio::test]
async fn a_prompts_answer_is_kept_with_the_prompt() {
    let app = app().await;
    let prompt = json!({"id": "p1", "kind": "question", "questions": [{"question": "Ship it?",
        "options": [{"label": "Yes"}, {"label": "No"}]}]});
    session(&app, vec![], prompt).await;
    let a = [fleetlayer_protocol::ext::PromptAnswer { pick: Some(0), picks: vec![], text: None }];
    let d = prompt_done(&app, DEFAULT_TENANT, "deploy@workers", "p1", &a).await.unwrap();
    assert_eq!((d.kind, d.item.as_str(), d.answer_text.as_str()), ("prompt", "prompt:workers:9be4", "Yes"));
    assert!(prompt_done(&app, DEFAULT_TENANT, "deploy@workers", "p2", &a).await.is_none(), "another prompt");
}

fn done(person: &str, title: &str, text: &str) -> Done {
    Done {
        person: person.into(),
        kind: "question",
        item: "form:workers:9be4:q_1".into(),
        node: Some("workers".into()),
        session_id: Some("9be4".into()),
        session_name: Some("deploy".into()),
        title: title.into(),
        asked: json!({"id": "q_1"}),
        answer: json!([{"chosen": [1]}]),
        answer_text: text.into(),
        via: "phone".into(),
        asked_at: Some(1),
    }
}

/// The history is the person's own, newest first, searchable by every word, paged by `before`; on a plane that
/// seals, a row keeps neither the question nor the answer, only that it was one, where and when.
#[tokio::test]
async fn the_history_is_each_persons_own_searchable_and_sealed_where_the_plane_seals() {
    let app = app().await;
    let sam = join(&app, "sam").await;
    let alex = join(&app, "alex").await;
    let (_, device) = crate::devices::add(&app.db, DEFAULT_TENANT, &sam, "Sam's phone", None, "test").await.unwrap();
    let delegate = crate::db::add_token(&app.db, DEFAULT_TENANT, "dashboard", "delegate").await.unwrap();
    let mut as_alex = bearer(&delegate);
    as_alex.insert(crate::api::PERSON_HEADER, alex.parse().unwrap());
    session(&app, vec![], Value::Null).await;

    record_sealed(&app, DEFAULT_TENANT, done(&sam, "Which database?", "SQLite"), false).await;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    record_sealed(&app, DEFAULT_TENANT, done(&sam, "Ship the release?", "yes"), false).await;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    record_sealed(&app, DEFAULT_TENANT, done(&sam, "Rotate the key", "done"), true).await;
    record_sealed(&app, DEFAULT_TENANT, done(&alex, "Alex's own", "x"), false).await;

    let read = |h: HeaderMap, q: DoneQuery| {
        let app = app.clone();
        async move { get_done(State(app), h, Query(q)).await.unwrap().0["items"].as_array().unwrap().clone() }
    };
    let all = read(bearer(&device), DoneQuery::default()).await;
    assert_eq!(all.len(), 3, "only Sam's: {all:?}");
    assert_eq!(all[0]["sealed"], true, "newest first");
    assert_eq!((&all[0]["title"], &all[0]["asked"], &all[0]["answerText"]), (&Value::Null, &Value::Null, &Value::Null));
    assert_eq!((&all[0]["kind"], &all[0]["via"]), (&json!("question"), &json!("phone")));
    assert_eq!(all[0]["session"]["name"], Value::Null, "a tab is a name: not kept where names are sealed");
    assert_eq!(all[0]["session"]["sessionId"], "9be4");
    assert_eq!(all[1]["title"], "Ship the release?");
    assert!(all[1].get("sealed").is_none());
    assert_eq!(all[2]["answer"], json!([{"chosen": [1]}]));
    assert_eq!(all[2]["session"], json!({"node": "workers", "sessionId": "9be4", "name": "deploy", "ended": false}));
    assert!(all[2]["id"].as_str().unwrap().starts_with("d_"));

    let q = |w: &str| DoneQuery { q: Some(w.into()), ..Default::default() };
    let found = read(bearer(&device), q("sqlite which")).await;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0]["title"], "Which database?");
    assert_eq!(read(bearer(&device), q("deploy")).await.len(), 2, "the session's name matches");
    assert!(read(bearer(&device), q("100%")).await.is_empty(), "a % is a character, not a pattern");
    let before = all[1]["doneAt"].as_i64().unwrap();
    let older = read(bearer(&device), DoneQuery { before: Some(before), ..Default::default() }).await;
    assert_eq!(older.len(), 1);
    assert_eq!(read(bearer(&device), DoneQuery { limit: Some(1), ..Default::default() }).await.len(), 1);
    assert_eq!(read(as_alex, DoneQuery::default()).await.len(), 1, "the dashboard reads as its person");

    // Never an agent's or the admin's token.
    let admin = crate::db::add_token(&app.db, DEFAULT_TENANT, "ops", "admin").await.unwrap();
    assert!(get_done(State(app.clone()), bearer(&admin), Query(DoneQuery::default())).await.is_err());
}

/// A follow-up goes only from the person's own row that has a session, and isn't empty.
#[tokio::test]
async fn a_follow_up_needs_the_persons_own_row_with_a_session() {
    let app = app().await;
    let sam = join(&app, "sam").await;
    let alex = join(&app, "alex").await;
    let (_, device) = crate::devices::add(&app.db, DEFAULT_TENANT, &sam, "Sam's phone", None, "test").await.unwrap();
    record_sealed(&app, DEFAULT_TENANT, done(&alex, "Alex's", "x"), false).await;
    record_sealed(&app, DEFAULT_TENANT, Done { node: None, session_id: None, ..done(&sam, "No session", "x") }, false)
        .await;
    let ids: Vec<(String, String)> =
        sqlx::query_as("SELECT person, id FROM todo_done").fetch_all(&app.db).await.unwrap();
    let id_of = |p: &str| ids.iter().find(|(who, _)| who == p).unwrap().1.clone();
    let follow = |id: String, text: &str| {
        let app = app.clone();
        let device = device.clone();
        let f: FollowUp = serde_json::from_value(json!({"text": text, "key": "k1"})).unwrap();
        async move { post_followup(State(app), bearer(&device), Path(id), Json(f)).await }
    };
    assert_eq!(follow(id_of(&alex), "hi").await.unwrap_err().0, StatusCode::NOT_FOUND, "Alex's isn't Sam's");
    assert_eq!(follow(id_of(&sam), "hi").await.unwrap_err().0, StatusCode::BAD_REQUEST);
    assert_eq!(follow(id_of(&sam), "  ").await.unwrap_err().0, StatusCode::BAD_REQUEST);
}

#[test]
fn a_follow_up_says_what_its_about_and_when_it_was_answered() {
    let at = jiff::Timestamp::from_second(1_765_350_000).unwrap().as_millisecond();
    let q = framed("question", "form:workers:9be4:q_7", Some("Which database?"), at, "actually, Postgres");
    assert_eq!(
        q,
        "A follow-up on your question q_7 (\"Which database?\"), answered 10 Dec 2025 07:00 UTC: actually, Postgres"
    );
    let sealed = framed("question", "form:workers:9be4:q_7", None, at, "more");
    assert!(sealed.starts_with("A follow-up on your question q_7, answered"), "{sealed}");
    assert!(
        framed("approval", "ap_12", Some("Read the secret"), at, "x")
            .contains("your request ap_12 (\"Read the secret\")")
    );
}

/// A terminal's read (`fleetlayer todo done`) gets only its owner's rows from that machine's sessions: every process
/// there can ask. A machine no person owns has none to give.
#[tokio::test]
async fn a_machine_reads_only_its_owners_rows_from_its_own_sessions() {
    let app = app().await;
    let sam = join(&app, "sam").await;
    let alex = join(&app, "alex").await;
    record_sealed(&app, DEFAULT_TENANT, done(&sam, "Here", "x"), false).await;
    record_sealed(&app, DEFAULT_TENANT, Done { node: Some("laptop".into()), ..done(&sam, "Elsewhere", "x") }, false)
        .await;
    record_sealed(&app, DEFAULT_TENANT, done(&alex, "Alex's", "x"), false).await;
    assert!(for_node(&app, DEFAULT_TENANT, "workers", DoneQuery::default()).await.is_err(), "nobody owns it");
    sqlx::query("INSERT INTO nodes (tenant, name, token_hash, created_at) VALUES ('default', 'workers', 'h', 0)")
        .execute(&app.db)
        .await
        .unwrap();
    let owner = crate::people::Owner::Person(sam.clone());
    crate::people::node_owner(&app.db, DEFAULT_TENANT, "workers", Some(&owner), "admin", "default").await.unwrap();
    let v = for_node(&app, DEFAULT_TENANT, "workers", DoneQuery::default()).await.unwrap();
    let titles: Vec<_> = v["items"].as_array().unwrap().iter().map(|i| i["title"].clone()).collect();
    assert_eq!(titles, [json!("Here")]);
    let asked: DoneQuery = serde_json::from_value(json!({"node": "laptop"})).unwrap();
    assert!(asked.node.is_none(), "a request never chooses the node");
}

/// A follow-up's key is claimed once: of two retries at once only one goes on, and a key given back goes again.
#[tokio::test]
async fn a_follow_up_key_is_claimed_once_and_given_back_on_failure() {
    let app = app().await;
    let (a, b) = tokio::join!(claim(&app, "p", "d_1", "k"), claim(&app, "p", "d_1", "k"));
    assert_eq!([a.unwrap(), b.unwrap()].iter().filter(|x| **x).count(), 1);
    assert!(!claim(&app, "p", "d_1", "k").await.unwrap());
    assert!(claim(&app, "p", "d_1", "k2").await.unwrap(), "another key");
    assert!(claim(&app, "q", "d_1", "k").await.unwrap(), "another person's");
    unclaim(&app, "p", "d_1", "k").await.unwrap();
    assert!(claim(&app, "p", "d_1", "k").await.unwrap(), "given back after a failed resume");
}

/// A sealed follow-up to a session that has ended is refused, sending nothing: resuming would take the words in the
/// clear, which only the person decides (sc-12455). A sealed one needs the message ID sealed in it. Each row says what
/// a follow-up's words follow, so a client that seals writes it as this plane would.
#[tokio::test]
async fn a_sealed_follow_up_never_resumes_an_ended_session() {
    let app = app().await;
    let sam = join(&app, "sam").await;
    let (_, device) = crate::devices::add(&app.db, DEFAULT_TENANT, &sam, "Sam's phone", None, "test").await.unwrap();
    record_sealed(&app, DEFAULT_TENANT, done(&sam, "Which database?", "x"), false).await;
    let id: String = sqlx::query_scalar("SELECT id FROM todo_done").fetch_one(&app.db).await.unwrap();
    let follow = |body: Value| {
        let (app, device, id) = (app.clone(), device.clone(), id.clone());
        let f: FollowUp = serde_json::from_value(body).unwrap();
        async move { post_followup(State(app), bearer(&device), Path(id), Json(f)).await }
    };
    // The session isn't running (the plane has no record of it): ended.
    let (status, body) = follow(json!({"sealed": "AAAA", "messageId": "m-12345678", "key": "k1"})).await.unwrap_err();
    assert_eq!(status, StatusCode::CONFLICT);
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["error"], "ended");
    assert!(body["message"].as_str().unwrap().starts_with("this session has ended"), "{body}");
    let claimed: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM todo_done_followups").fetch_one(&app.db).await.unwrap();
    assert_eq!(claimed, 0, "nothing resumed, no key used");
    assert!(crate::todo::sealed_note("9be4@workers", "AAAA", None).is_err(), "a sealed note names its message ID");

    let rows = rows(&app, DEFAULT_TENANT, &sam, &DoneQuery::default()).await.unwrap();
    let prefix = rows[0]["followUpPrefix"].as_str().unwrap();
    assert!(prefix.starts_with("A follow-up on your question q_1 (\"Which database?\"), answered "), "{prefix}");
    assert!(prefix.ends_with(": "), "{prefix}");
}
