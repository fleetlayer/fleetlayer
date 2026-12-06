//! A subscription that stops being allowed is said (sc-10305).

use serde_json::json;

use super::super::tests::start::fleet;
use super::super::{SUBSCRIPTION_RESUMED as RESUMED, SUBSCRIPTION_STOPPED as STOPPED, publish};
use fleetlayer_protocol::ext::Event;

/// Said once on `access`, and to the agent itself, however many events it misses; once more when it applies again;
/// and a fresh subscription isn't said as resumed.
#[tokio::test]
async fn a_subscription_that_stops_being_allowed_is_said_once_and_its_resumption_too() {
    let (app, home) = fleet().await;
    let store = async |text: &str| crate::authz::store(&app.db, "default", text).await.unwrap();
    let allow = "version: 2\ndefault: allow\nask: []\n";
    let deny = "version: 2\ndefault: allow\nask: []\ndeny:\n  - { who: \"plugin:own@home\", can: subscribe }\n";
    store(allow).await;
    let own =
        crate::db::Subscription { channel: "rooms".into(), target: "plugin:own@home".into(), ..Default::default() };
    crate::db::subscribe(&app.db, "default", &own).await.unwrap();
    let send = async |text: &str| {
        let e = Event {
            channel: "rooms".into(),
            kind: "matrix.message".into(),
            subject: Some("!ops".into()),
            at: jiff::Timestamp::now(),
            dedupe_key: None,
            summary: format!("sam: {text}"),
            body: json!({"text": text}),
        };
        publish(&app, "default", e, "matrix on home").await.unwrap();
    };
    let said = async |kind: &str| -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE channel = 'access' AND kind = ? AND subject = ?")
            .bind(kind)
            .bind("plugin:own@home")
            .fetch_one(&app.db)
            .await
            .unwrap()
    };
    let served = |kind: Option<&str>| -> Vec<String> {
        let served = home.served.try_lock().unwrap().clone();
        served
            .iter()
            .filter(|p| p["plugin"] == "own")
            .filter(|p| kind.is_none_or(|k| p["event"]["kind"] == k))
            .filter_map(|p| p["event"]["body"]["text"].as_str().or(p["event"]["kind"].as_str()).map(String::from))
            .collect()
    };
    send("one").await;
    store(deny).await;
    send("two").await;
    send("three").await;
    assert_eq!(said(STOPPED).await, 1, "once, however many it misses");
    assert_eq!(served(Some(STOPPED)).len(), 1, "the agent hears its subscription stopped");
    store(allow).await;
    send("four").await;
    send("five").await;
    assert_eq!(said(RESUMED).await, 1);
    assert_eq!(served(Some("matrix.message")), ["one", "four", "five"]);
    // Stopped again, then subscribed again (a fresh decision): no "resumed" for the old stop.
    store(deny).await;
    send("six").await;
    assert_eq!(said(STOPPED).await, 2);
    store(allow).await;
    crate::db::subscribe(&app.db, "default", &own).await.unwrap();
    send("seven").await;
    assert_eq!(said(RESUMED).await, 1);
}
