use super::*;
use crate::notifications::tests::{app, bearer, join};

fn form(id: &str, kind: &str, question: &str) -> Value {
    let options = if kind == "done" { json!([{"label": "Done"}]) } else { json!([{"label": "A"}, {"label": "B"}]) };
    json!({"id": id, "version": 2, "plugin": "questions", "askedAt": "2026-12-08T10:00:00Z",
        "questions": [{"header": "", "question": question, "kind": kind, "options": options}]})
}

fn session(forms: Vec<Value>, prompt: Value) -> Value {
    json!({"node": "workers", "sessionId": "9be4", "meta": {"tab": "deploy", "forms": forms, "prompt": prompt,
        "statusChangedAt": "2026-12-08T09:00:00Z"}})
}

#[test]
fn a_sessions_forms_become_questions_tasks_and_pages_and_its_prompt_an_item() {
    let mut page = form("q_3", "done", "Review the onboarding screens");
    page["page"] = json!("design/onboarding");
    let mut theirs = form("q_4", "one", "Which one?");
    theirs["to"] = json!("dana");
    let prompt = json!({"kind": "permission", "tool": {"name": "Bash"}});
    let items = session_items(
        &session(
            vec![form("q_1", "one", "Which layout?"), form("q_2", "done", "Rotate the key"), page, theirs],
            prompt,
        ),
        "sam",
    );
    let kinds: Vec<_> = items.iter().map(|i| (i["id"].as_str().unwrap(), i["kind"].as_str().unwrap())).collect();
    assert_eq!(
        kinds,
        [
            ("form:workers:9be4:q_1", "question"),
            ("form:workers:9be4:q_2", "task"),
            ("form:workers:9be4:q_3", "page"),
            ("prompt:workers:9be4", "prompt")
        ],
        "a form for someone else isn't theirs to do"
    );
    assert_eq!(items[0]["done"], Value::Null);
    assert_eq!(items[1]["done"], "answer");
    assert_eq!(items[2]["done"], "looked");
    assert_eq!(items[2]["page"], json!({"space": "design", "folder": "onboarding"}));
    assert_eq!(items[0]["from"], json!({"session": "deploy@workers", "node": "workers", "sessionId": "9be4"}));
    assert_eq!(items[0]["form"]["version"], 2, "the form keeps its version");
    assert_eq!(items[3]["title"], "Wants to run Bash");
    assert!(items.iter().all(|i| !i["id"].as_str().unwrap().contains('/')), "IDs sit in a path segment");
}

#[test]
fn the_usage_limit_menu_is_no_item_but_the_sessions_questions_still_are() {
    let menu = json!({"id": "screen-limit-0123456789abcdef", "kind": "question", "source": "screen",
        "questions": [{"header": "Usage limit", "question": "What do you want to do?"}]});
    let items = session_items(&session(vec![form("q_1", "one", "Which layout?")], menu), "sam");
    let ids: Vec<_> = items.iter().map(|i| i["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["form:workers:9be4:q_1"], "the node moves it once an account has room (sc-12808)");
}

#[test]
fn an_ended_sessions_questions_stay_and_say_so_but_its_prompt_doesnt() {
    let mut s = session(vec![form("q_1", "one", "Which?")], json!({"kind": "plan"}));
    s["ended"] = json!({"at": "2026-12-08T11:00:00Z"});
    let items = session_items(&s, "sam");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["ended"], true);
}

#[test]
fn a_title_is_the_askers_else_a_header_that_says_something_else_the_first_line_cut_on_a_word() {
    let mut f: Form = serde_json::from_value(form("q_1", "one", "Which layout?\nMore words here.")).unwrap();
    assert_eq!(form_title(&f), "Which layout?");
    f.questions[0].header = "Q1".into();
    assert_eq!(form_title(&f), "Which layout?", "a header of three characters says nothing");
    f.questions[0].header = "Layout".into();
    assert_eq!(form_title(&f), "Layout");
    f.title = Some("  The invoices table  ".into());
    assert_eq!(form_title(&f), "The invoices table");
    f.title = Some("word ".repeat(40));
    let t = form_title(&f);
    assert!(t.ends_with('…') && t.chars().count() <= TITLE_MAX + 1 && !t.contains("wo…"), "{t}");
}

#[test]
fn an_item_carries_where_and_what_it_needs() {
    let items = session_items(&session(vec![form("q_1", "done", "Approve it with Touch ID")], Value::Null), "sam");
    assert_eq!((&items[0]["where"], &items[0]["needs"]), (&json!("desk"), &json!(["touch-id"])));
    let items = session_items(&session(vec![form("q_1", "done", "Paste it into 1Password")], Value::Null), "sam");
    assert_eq!(
        (&items[0]["where"], &items[0]["needs"]),
        (&json!("anywhere"), &json!(["1password"])),
        "the phone has it"
    );
    let mut said = form("q_1", "done", "Approve it with Touch ID");
    said["where"] = json!("machine:mac");
    said["needs"] = json!(["passkey"]);
    let items = session_items(&session(vec![said], Value::Null), "sam");
    assert_eq!(
        (&items[0]["where"], &items[0]["needs"]),
        (&json!("machine:mac"), &json!(["passkey"])),
        "the agent's word wins"
    );
}

#[test]
fn only_to_dos_own_ids_are_taken() {
    assert!(valid_id("form:workers:9be4:q_1"));
    assert!(valid_id("prompt:workers:9be4"));
    assert!(valid_id("ap_7f2c"));
    for bad in ["", "form:a/b", "q_1", "form:../x", "ap_ x"] {
        assert!(!valid_id(bad), "{bad}");
    }
}

/// Snoozes are the person's own: one until a time leaves the count, one until the desk stays in it, and a time past
/// drops it.
#[tokio::test]
async fn snoozes_are_each_persons_and_a_desk_snooze_still_counts() {
    let app = app().await;
    let sam = join(&app, "sam").await;
    let alex = join(&app, "alex").await;
    let (_, device) = crate::devices::add(&app.db, DEFAULT_TENANT, &sam, "Sam's phone", None, "test").await.unwrap();
    let delegate = crate::db::add_token(&app.db, DEFAULT_TENANT, "dashboard", "delegate").await.unwrap();
    let mut as_alex = bearer(&delegate);
    as_alex.insert(crate::api::PERSON_HEADER, alex.parse().unwrap());
    let later = jiff::Timestamp::now().as_millisecond() + 3_600_000;

    let snooze = |h: HeaderMap, id: &str, body: Value| {
        let app = app.clone();
        let id = id.to_string();
        async move { post_snooze(State(app), h, Path(id), Json(serde_json::from_value(body).unwrap())).await }
    };
    let _ = snooze(bearer(&device), "form:w:s:q_1", json!({"until": later})).await.unwrap();
    let _ = snooze(bearer(&device), "form:w:s:q_2", json!({"desk": true})).await.unwrap();
    let mine = snoozes(&app, &sam, jiff::Timestamp::now().as_millisecond()).await.unwrap();
    assert_eq!(mine["form:w:s:q_1"], json!({"until": later}));
    assert_eq!(mine["form:w:s:q_2"], json!({"desk": true}));
    assert!(snoozes(&app, &alex, 0).await.unwrap().is_empty(), "Alex's list isn't Sam's");

    // Neither both nor neither, nor a time gone, nor an ID Needs you didn't make.
    assert!(snooze(bearer(&device), "form:w:s:q_3", json!({})).await.is_err());
    assert!(snooze(bearer(&device), "form:w:s:q_3", json!({"until": later, "desk": true})).await.is_err());
    assert!(snooze(bearer(&device), "form:w:s:q_3", json!({"until": 5})).await.is_err());
    assert!(snooze(bearer(&device), "q_1", json!({"desk": true})).await.is_err());

    // Once its time passes, it's gone.
    let after = snoozes(&app, &sam, later + 1).await.unwrap();
    assert!(!after.contains_key("form:w:s:q_1") && after.contains_key("form:w:s:q_2"));

    let _ = delete_snooze(State(app.clone()), bearer(&device), Path("form:w:s:q_2".into())).await.unwrap();
    assert!(snoozes(&app, &sam, 0).await.unwrap().is_empty());
    let _ = snooze(as_alex.clone(), "ap_1", json!({"desk": true})).await.unwrap();
    assert_eq!(snoozes(&app, &alex, 0).await.unwrap().len(), 1, "the dashboard snoozes as its person");
}

/// Needs you is read as its person: their device or the dashboard naming them, never an agent's or the admin's token.
#[tokio::test]
async fn to_do_is_read_as_its_person() {
    let app = app().await;
    let sam = join(&app, "sam").await;
    let (_, device) = crate::devices::add(&app.db, DEFAULT_TENANT, &sam, "Sam's phone", None, "test").await.unwrap();
    let read = crate::db::add_token(&app.db, DEFAULT_TENANT, "agent", "read").await.unwrap();
    let admin = crate::db::add_token(&app.db, DEFAULT_TENANT, "ops", "admin").await.unwrap();
    let delegate = crate::db::add_token(&app.db, DEFAULT_TENANT, "dashboard", "delegate").await.unwrap();
    let Json(v) = get_todo(State(app.clone()), bearer(&device), Query(TodoQuery::default())).await.unwrap();
    assert_eq!(v["count"], 0);
    assert_eq!(v["items"], json!([]));
    assert_eq!(v["presence"], "unknown", "nothing says where they are");
    assert!(v["rev"].is_string());
    for t in [read, admin, delegate] {
        assert!(get_todo(State(app.clone()), bearer(&t), Query(TodoQuery::default())).await.is_err());
    }
    // An action on an item that's gone did what was asked: a retry is harmless.
    let Json(v) = post_done(State(app.clone()), bearer(&device), Path("form:w:s:q_1".into()), None).await.unwrap();
    assert_eq!(v["ok"], true);
}

/// Presence: present is the desk; away, asleep and the phone are away; a stale reading or none says nothing.
#[tokio::test]
async fn presence_says_desk_or_away_only_when_a_fresh_reading_does() {
    let app = app().await;
    let now = jiff::Timestamp::now().as_millisecond();
    let put = |state: &str, at: i64| {
        let (app, state) = (app.clone(), state.to_string());
        async move {
            sqlx::query("DELETE FROM readings").execute(&app.db).await.unwrap();
            sqlx::query(
                "INSERT INTO readings (tenant, kind, key, node, at, data) VALUES (?, 'presence', 'sam', 'home', ?, ?)",
            )
            .bind(DEFAULT_TENANT)
            .bind(at)
            .bind(json!({"person": "sam", "state": state}).to_string())
            .execute(&app.db)
            .await
            .unwrap();
        }
    };
    assert_eq!(presence(&app, "sam", now).await, "unknown");
    put("present", now).await;
    assert_eq!(presence(&app, "sam", now).await, "desk");
    assert_eq!(presence(&app, "alex", now).await, "unknown");
    for s in ["semi-present", "away", "asleep"] {
        put(s, now).await;
        assert_eq!(presence(&app, "sam", now).await, "away", "{s}");
    }
    put("present", now - PRESENCE_STALE_MS - 1).await;
    assert_eq!(presence(&app, "sam", now).await, "unknown", "a stale reading says nothing");
}

#[test]
fn a_pages_address_is_its_space_and_folder_under_the_fleets_pages_service() {
    let page = json!({"space": "design", "folder": "onboarding"});
    assert_eq!(
        page_link("https://pages.example.invalid", &page).as_deref(),
        Some("https://pages.example.invalid/design/onboarding/")
    );
    assert_eq!(
        page_link("https://pages.example.invalid/", &page).as_deref(),
        Some("https://pages.example.invalid/design/onboarding/")
    );
    assert_eq!(
        page_link("https://pages.example.invalid", &json!({"space": "design", "folder": ""})).as_deref(),
        Some("https://pages.example.invalid/design/")
    );
    assert_eq!(page_link("https://pages.example.invalid", &json!({"space": "", "folder": "x"})), None);
}

#[test]
fn an_approvals_title_says_what_it_asks_without_who() {
    let a = json!({"id": "ap_1", "from": "session:release@studio", "verb": "use_tool", "to": "tool:browser@laptop",
        "line": "release on studio wants to use laptop's browser"});
    let item = approval_item(&a);
    assert_eq!(item["title"], json!("Use laptop's browser"));
    assert_eq!(item["from"]["session"], json!("release@studio"));
    // Worded some other way (no verb or target): its own line.
    let bare = json!({"id": "ap_2", "from": "session:x@y", "line": "Something else entirely\nmore"});
    assert_eq!(approval_item(&bare)["title"], json!("Something else entirely"));
}

/// What a note's words follow is the plane's own framing, served with each item so a client that seals a note writes
/// it the same (sc-12455); a sealed note goes on with no words of the plane's, under the ID sealed in it.
#[test]
fn a_note_is_framed_the_same_whoever_writes_it() {
    let items = session_items(&session(vec![form("q_1", "one", "Which layout?")], Value::Null), "sam");
    assert_eq!(note_prefix(&items[0]), "A note on your question q_1 (\"Which layout?\"): ");
    let approval = json!({"kind": "approval", "title": "Read the secret"});
    assert_eq!(note_prefix(&approval), "A note on your request \"Read the secret\": ");
    assert!(sealed_note("9be4@workers", "AAAA", Some("m-12345678")).is_ok());
    assert_eq!(sealed_note("9be4@workers", "AAAA", None).unwrap_err().0, StatusCode::BAD_REQUEST);
}
