use axum::http::HeaderValue;
use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;

use super::*;
use crate::db;

const T: &str = DEFAULT_TENANT;

async fn person(db: &Db, handle: &'static str) -> String {
    let i = crate::people::NewInvite { handle, role: "member", teams: &[], person: None };
    let code = crate::people::invite(db, T, i, "admin").await.unwrap();
    crate::people::invite_redeem(db, &code, crate::people::Redeemer::New { display_name: handle }).await.unwrap().person
}

async fn node(db: &Db, name: &str, owner: &str) {
    db::enrol(db, T, name).await.unwrap();
    crate::people::agent_admit(db, T, &format!("*@{name}"), "admin").await.unwrap();
    sqlx::query("UPDATE nodes SET owner = ? WHERE tenant = ? AND name = ?")
        .bind(owner)
        .bind(T)
        .bind(name)
        .execute(db)
        .await
        .unwrap();
}

/// Sam owns the laptop, Ana the kitchen; the laptop runs `project` (s1) and `sam-q` (s2). Everyone may read
/// everything, so only the notification rules decide.
pub(crate) async fn family() -> (Arc<App>, String, String) {
    let app = crate::peers::tests::app().await;
    let (sam, ana) = (person(&app.db, "sam").await, person(&app.db, "ana").await);
    node(&app.db, "laptop", &sam).await;
    node(&app.db, "kitchen", &ana).await;
    crate::authz::store(&app.db, T, "version: 2\ndefault: allow\nask: []\n").await.unwrap();
    let live = |id: &str, tab: &str| json!({"sessionId": id, "meta": {"tab": tab, "running": true}, "ended": null});
    db::replace_sessions(&app.db, T, "laptop", &[live("s1", "project"), live("s2", "sam-q")]).await.unwrap();
    (app, sam, ana)
}

fn ask(person: Option<&str>, session: Option<&str>) -> l::NotifySettings {
    l::NotifySettings {
        caller: "project".into(),
        caller_session_id: Some("s1".into()),
        person: person.map(str::to_string),
        session: session.map(str::to_string),
        ..Default::default()
    }
}

fn mute(mut r: l::NotifySettings) -> l::NotifySettings {
    r.muted = Some(true);
    r
}

async fn share(app: &App, to: &str, session: &str) {
    sqlx::query(
        "INSERT INTO shares (id, tenant, person, verb, target, by, created_at) VALUES (?, ?, ?, 'read', ?, 'project@laptop', 0)",
    )
    .bind(db::new_id())
    .bind(T)
    .bind(to)
    .bind(format!("session:{session}"))
    .execute(&app.db)
    .await
    .unwrap();
}

fn refused(r: Result<Value, RpcError>) -> String {
    r.expect_err("refused").message
}

/// An agent sets its owner's defaults and sessions; someone else's only for a session shared with them, never their
/// defaults, and not once they turn agents off. Every change is audited.
#[tokio::test]
async fn an_agent_sets_its_owners_settings_and_others_only_on_shared_sessions() {
    let (app, sam, ana) = family().await;
    let mut d = ask(None, None);
    d.events = Some(vec!["needs-you".into(), "done".into()]);
    let v = from_agent(&app, T, "laptop", d).await.unwrap();
    assert_eq!(v["person"], "sam");
    assert_eq!(v["settings"]["events"], json!(["needs-you", "done"]));
    assert_eq!(v["settings"]["setBy"], "project@laptop");

    // Ana's defaults: never an agent's of someone else's to set.
    let e = refused(from_agent(&app, T, "laptop", ask(Some("ana"), None)).await);
    assert!(e.contains("only for a session shared with them"), "{e}");
    // Sam's question session isn't shared with Ana: she may not read it, so it never notifies her.
    let e = refused(from_agent(&app, T, "laptop", mute(ask(Some("ana"), Some("sam-q")))).await);
    assert!(e.contains("ana may not read sam-q@laptop"), "{e}");

    // The project session, shared with Ana: muted for her.
    share(&app, &ana, "s1@laptop").await;
    let v = from_agent(&app, T, "laptop", mute(ask(Some("ana"), Some("project")))).await.unwrap();
    assert_eq!(v["session"], "s1@laptop");
    assert_eq!(v["settings"]["muted"], true);
    assert_eq!(v["settings"]["byAgent"], true, "an agent muted it, not Ana");
    let e = effective(&app.db, T, &ana, "laptop", "s1").await.unwrap();
    assert!(!e.delivers("question", "phone"));
    // Sam's own settings are untouched by it.
    assert!(effective(&app.db, T, &sam, "laptop", "s1").await.unwrap().delivers("needs-you", "phone"));

    let audited: Vec<(String, String, String)> =
        sqlx::query_as("SELECT subject, verb, target FROM audit_log WHERE verb = 'notify' ORDER BY seq")
            .fetch_all(&app.db)
            .await
            .unwrap();
    assert_eq!(
        audited,
        [
            // By session ID, as the audit log names a session.
            ("s1@laptop".into(), "notify".into(), "person:sam".into()),
            ("s1@laptop".into(), "notify".into(), "person:ana session:s1@laptop".into()),
        ]
    );

    // Sam's own agent resets his defaults: what notifies goes back, never a choice about agents.
    write(&app.db, T, &sam, None, &Change { agents_may: Some(false), ..Default::default() }, PERSON).await.unwrap();
    let mut reset = ask(None, None);
    reset.reset = true;
    let v = from_agent(&app, T, "laptop", reset).await.unwrap();
    assert_eq!(v["agentsMay"], false, "{v}");
    assert_eq!(v["settings"]["events"], json!(["needs-you", "question"]));

    // Ana turns agents off: no more changes for her, even on the shared session.
    write(&app.db, T, &ana, None, &Change { agents_may: Some(false), ..Default::default() }, PERSON).await.unwrap();
    let e = refused(from_agent(&app, T, "laptop", ask(Some("ana"), Some("project"))).await);
    assert!(e.contains("doesn't let agents"), "{e}");
}

/// The person's own changes: their mute is theirs (a permission prompt may then be silenced), a session's choice
/// overrides their defaults, and a reset goes back to them.
#[tokio::test]
async fn a_sessions_settings_override_the_defaults_and_the_persons_mute_is_theirs() {
    let (app, sam, _) = family().await;
    let c =
        |events: &[&str]| Change { events: Some(events.iter().map(|e| e.to_string()).collect()), ..Default::default() };
    write(&app.db, T, &sam, None, &c(&["done"]), PERSON).await.unwrap();
    write(&app.db, T, &sam, Some(("laptop", "s2")), &c(&["question"]), PERSON).await.unwrap();
    let s1 = effective(&app.db, T, &sam, "laptop", "s1").await.unwrap();
    assert_eq!((s1.events.clone(), s1.by_agent), (vec!["done".to_string()], false));
    assert!(effective(&app.db, T, &sam, "laptop", "s2").await.unwrap().delivers("question", "phone"));

    // An agent leaves needs-you out; Sam then changes only the devices: the events are still the agent's.
    write(&app.db, T, &sam, Some(("laptop", "s1")), &c(&["done"]), "x@laptop").await.unwrap();
    let devices = Change { devices: Some(vec!["phone".into()]), ..Default::default() };
    write(&app.db, T, &sam, Some(("laptop", "s1")), &devices, PERSON).await.unwrap();
    assert!(effective(&app.db, T, &sam, "laptop", "s1").await.unwrap().by_agent, "the events are still the agent's");

    // An agent's mute, then the person's own.
    write(&app.db, T, &sam, Some(("laptop", "s2")), &Change { muted: Some(true), ..Default::default() }, "x@laptop")
        .await
        .unwrap();
    assert!(effective(&app.db, T, &sam, "laptop", "s2").await.unwrap().by_agent);
    person_muted(&app.db, T, &sam, "laptop", "s2").await.unwrap();
    let e = effective(&app.db, T, &sam, "laptop", "s2").await.unwrap();
    assert!(e.muted && !e.by_agent, "{e:?}");

    let reset = Change { reset: true, ..Default::default() };
    write(&app.db, T, &sam, Some(("laptop", "s2")), &reset, PERSON).await.unwrap();
    let e = effective(&app.db, T, &sam, "laptop", "s2").await.unwrap();
    assert_eq!((e.events, e.muted), (vec!["done".to_string()], false), "back to the defaults, unmuted");
}

#[test]
fn names_are_checked_and_a_mute_needs_a_session() {
    let c = Change { events: Some(vec!["Done".into(), "done".into()]), ..Default::default() };
    assert_eq!(c.clean(false).unwrap().events, Some(vec!["done".to_string()]));
    let bad = Change { devices: Some(vec!["fax".into()]), ..Default::default() };
    assert!(bad.clean(true).unwrap_err().contains("isn't a device"));
    assert!(Change { muted: Some(true), ..Default::default() }.clean(false).is_err());
    assert!(Change { agents_may: Some(true), ..Default::default() }.clean(true).is_err());
}

/// From their device: `PUT /v1/me/notify` changes theirs, for a session they may read.
#[tokio::test]
async fn a_person_changes_theirs_from_a_device() {
    let (app, sam, _) = family().await;
    let (_, token) = crate::devices::add(&app.db, T, &sam, "Sam's phone", None, "test").await.unwrap();
    let mut h = HeaderMap::new();
    h.insert("authorization", HeaderValue::from_str(&format!("Bearer {token}")).unwrap());
    let p = Put { session: Some("s2@laptop".into()), devices: Some(vec!["web".into()]), ..Default::default() };
    let Json(v) = put(State(app.clone()), h.clone(), Json(p)).await.unwrap();
    assert_eq!(v["sessions"][0]["devices"], json!(["web"]));
    assert_eq!(v["sessions"][0]["setBy"], "person");
    let p = Put { session: Some("nope@laptop".into()), muted: Some(true), ..Default::default() };
    assert_eq!(put(State(app.clone()), h.clone(), Json(p)).await.unwrap_err().0, StatusCode::NOT_FOUND);
    assert_eq!(get(State(app.clone()), HeaderMap::new()).await.unwrap_err().0, StatusCode::UNAUTHORIZED);
}
