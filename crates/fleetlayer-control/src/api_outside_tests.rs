use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use serde_json::json;

use super::*;
use crate::notifications::tests::{app, bearer, join};

const SID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

async fn phone(app: &App, person: &str, name: &str) -> HeaderMap {
    let (_, token) = crate::devices::add(&app.db, DEFAULT_TENANT, person, name, Some(SID), "test").await.unwrap();
    bearer(&token)
}

async fn passkey(app: &App, person: &str) {
    let r = crate::people::PasskeyReport { person, sid: SID, held: false, passkey: Some("ab12") };
    crate::people::passkey_used(&app.db, &r).await.unwrap();
}

fn adding(address: &str, owner: Option<&str>) -> Json<Add> {
    Json(
        serde_json::from_value(json!({"address": address, "title": "Kiwi, Masha's Muse agent", "owner": owner}))
            .unwrap(),
    )
}

/// A person adds an outside agent for themselves and gets its key once; they see, re-key, read, clear and remove only
/// their own. Another member sees none of it and can't add one for them. The admin token sees and manages everyone's.
#[tokio::test]
async fn a_person_manages_their_own_outside_agents_and_an_admin_everyones() {
    let app = app().await;
    let masha = join(&app, "masha").await;
    let sam = join(&app, "sam").await;
    let (masha_phone, sam_phone) = (phone(&app, &masha, "Masha's phone").await, phone(&app, &sam, "Sam's phone").await);
    let admin = bearer(&crate::db::add_token(&app.db, DEFAULT_TENANT, "ops", "admin").await.unwrap());

    let Json(added) = add(State(app.clone()), masha_phone.clone(), adding("kiwi@muse", None)).await.unwrap();
    let key = added["key"].as_str().unwrap().to_string();
    assert!(key.starts_with("flk_out_"), "{added}");
    assert_eq!(added["agent"]["owner"], "person:masha");
    let e = add(State(app.clone()), sam_phone.clone(), adding("fig@muse", Some("person:masha"))).await.unwrap_err();
    assert_eq!(e.0, StatusCode::FORBIDDEN, "{}", e.1);

    let Json(l) = list(State(app.clone()), masha_phone.clone()).await.unwrap();
    assert_eq!((l["agents"].as_array().unwrap().len(), &l["admin"]), (1, &json!(false)));
    let Json(l) = list(State(app.clone()), sam_phone.clone()).await.unwrap();
    assert!(l["agents"].as_array().unwrap().is_empty(), "{l}");
    let Json(l) = list(State(app.clone()), admin.clone()).await.unwrap();
    assert_eq!((l["agents"].as_array().unwrap().len(), &l["admin"]), (1, &json!(true)));

    let at = || Path("kiwi@muse".to_string());
    for e in [
        rotate(State(app.clone()), sam_phone.clone(), at()).await.unwrap_err(),
        remove(State(app.clone()), sam_phone.clone(), at()).await.unwrap_err(),
        inbox(State(app.clone()), sam_phone.clone(), at(), Query(After::default())).await.unwrap_err(),
        clear(State(app.clone()), sam_phone.clone(), at()).await.unwrap_err(),
    ] {
        assert_eq!(e.0, StatusCode::NOT_FOUND, "another person's agent looks like none: {}", e.1);
    }

    // A new key needs her passkey from the last ten minutes (hosted audit), and the refusal is audited.
    let e = rotate(State(app.clone()), masha_phone.clone(), at()).await.unwrap_err();
    assert_eq!(e.0, StatusCode::FORBIDDEN, "{}", e.1);
    assert!(e.1.contains("passkey"), "{}", e.1);
    passkey(&app, &masha).await;
    let Json(r) = rotate(State(app.clone()), masha_phone.clone(), at()).await.unwrap();
    assert_ne!(r["key"].as_str().unwrap(), key);
    assert!(crate::outside_agents::for_key(&app.db, &key).await.unwrap().is_none(), "the old key stops working");

    let kiwi = crate::outside_agents::get(&app.db, DEFAULT_TENANT, "kiwi@muse").await.unwrap().unwrap();
    crate::outside_inbox::note(&app.db, &kiwi, "m_1", "It shipped on Tuesday.").await.unwrap();
    let Json(i) = inbox(State(app.clone()), masha_phone.clone(), at(), Query(After::default())).await.unwrap();
    assert_eq!(i["answers"][0]["text"], "It shipped on Tuesday.");
    let Json(l) = list(State(app.clone()), masha_phone.clone()).await.unwrap();
    assert_eq!(l["agents"][0]["answers"], 1);
    let Json(c) = clear(State(app.clone()), admin.clone(), at()).await.unwrap();
    assert_eq!(c["cleared"], 1);
    let Json(i) = inbox(State(app.clone()), masha_phone.clone(), at(), Query(After::default())).await.unwrap();
    assert!(i["answers"].as_array().unwrap().is_empty());

    let _ = remove(State(app.clone()), masha_phone.clone(), at()).await.unwrap();
    let Json(l) = list(State(app.clone()), admin).await.unwrap();
    assert!(l["agents"].as_array().unwrap().is_empty());
}

/// Who an agent may message comes from the allow rules that name it. A page's chat token manages nothing here.
#[tokio::test]
async fn an_agent_shows_who_it_may_message_and_a_pages_chat_is_refused() {
    let app = app().await;
    let masha = join(&app, "masha").await;
    let masha_phone = phone(&app, &masha, "Masha's phone").await;
    let _ = add(State(app.clone()), masha_phone.clone(), adding("kiwi@muse", None)).await.unwrap();
    let policy = "version: 2\ndefault: allow\nask: []\nallow:\n  - { who: kiwi@muse, can: message, to: finances@laptop, \
                  why: purchases }\n";
    crate::authz::store(&app.db, DEFAULT_TENANT, policy).await.unwrap();
    let Json(l) = list(State(app.clone()), masha_phone).await.unwrap();
    assert_eq!(l["agents"][0]["mayMessage"], json!([{"to": ["finances@laptop"], "why": "purchases", "until": null}]));

    let mut speak = bearer(&crate::db::add_token(&app.db, DEFAULT_TENANT, "pages", "speak").await.unwrap());
    speak.insert(crate::api::PERSON_HEADER, masha.parse().unwrap());
    let e = list(State(app.clone()), speak).await.unwrap_err();
    assert_eq!(e.0, StatusCode::FORBIDDEN, "{}", e.1);
}

/// A member has at most ten outside agents, and an address another person's agent has is refused without saying so.
#[tokio::test]
async fn a_member_has_at_most_ten_and_cant_tell_others_agents_apart() {
    let app = app().await;
    let (masha, sam) = (join(&app, "masha").await, join(&app, "sam").await);
    let (masha_phone, sam_phone) = (phone(&app, &masha, "Masha's phone").await, phone(&app, &sam, "Sam's phone").await);
    let _ = add(State(app.clone()), sam_phone, adding("fig@muse", None)).await.unwrap();
    let e = add(State(app.clone()), masha_phone.clone(), adding("fig@muse", None)).await.unwrap_err();
    assert_eq!(e.1, "fig@muse can't be used: choose another name");
    for n in 0..PER_PERSON {
        let _ = add(State(app.clone()), masha_phone.clone(), adding(&format!("a{n}@muse"), None)).await.unwrap();
    }
    let e = add(State(app.clone()), masha_phone, adding("one-more@muse", None)).await.unwrap_err();
    assert!(e.1.contains("the most you can have"), "{}", e.1);
}
