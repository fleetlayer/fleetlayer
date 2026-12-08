//! Typed-code enrolment at the plane: a relay that carries each side's messages to the other, ends the enrolment on a
//! second join, a cancel or either side's delete (deleting its messages), and limits codes, messages and waits.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use axum::extract::ConnectInfo;
use fleetlayer_plane::chain::{self, Device, Kind};
use fleetlayer_plane::enrol::{Existing, New, Target};

use super::*;
use crate::browser_keys::tests::ed;
use crate::chains::PostLink;
use crate::chains::tests::{sign_in, started};

const PERSON: &str = "p_owner0000000000000000";

/// A request's parts from its own address (each test its own, so the per-address limits don't meet), with a token.
fn parts(ip: u8, token: Option<&str>) -> Parts {
    let mut b = axum::http::Request::builder();
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    let (mut p, ()) = b.body(()).unwrap().into_parts();
    p.extensions.insert(ConnectInfo(SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 9, ip, 1)), 1)));
    p
}

/// A request's parts from an IPv6 address.
fn parts_from(addr: IpAddr) -> Parts {
    let (mut p, ()) = axum::http::Request::builder().body(()).unwrap().into_parts();
    p.extensions.insert(ConnectInfo(SocketAddr::new(addr, 1)));
    p
}

fn target(s: &chain::State) -> Target {
    Target { plane: s.plane.clone(), root: s.root.clone(), person: PERSON.into() }
}

fn desktop() -> Device {
    Device { key: ed(2).1, kind: Kind::Cli, label: "desktop".into(), login: None }
}

/// A plane with the owner's chain, their laptop (`ed(1)`) signed in, and an enrolment it made: the app, the laptop's
/// token, and the enrolment's ID and code.
async fn made(ip: u8) -> (Arc<App>, chain::State, String, String, String) {
    let (app, _, s) = started().await;
    let e = sign_in(&app, &s, 1, "laptop").await.unwrap();
    let Json(v) = create(State(app.clone()), parts(ip, Some(&e))).await.unwrap();
    let (id, code) = (v["id"].as_str().unwrap().to_string(), v["code"].as_str().unwrap().to_string());
    (app, s, e, id, code)
}

async fn joined(app: &Arc<App>, ip: u8, code: &str) -> Result<Value, Refusal> {
    join(State(app.clone()), parts(ip, None), Json(Join { code: code.into() })).await.map(|Json(v)| v)
}

async fn send(app: &Arc<App>, ip: u8, token: &str, id: &str, m: &Message) -> Result<i64, Refusal> {
    let body = axum::body::Bytes::from(serde_json::to_vec(m).unwrap());
    post(State(app.clone()), Path(id.into()), parts(ip, Some(token)), body).await.map(|Json(v)| v["seq"].as_i64().unwrap())
}

async fn receive(app: &Arc<App>, ip: u8, token: &str, id: &str, after: i64) -> Result<Value, Refusal> {
    get(State(app.clone()), Path(id.into()), Query(After { after }), parts(ip, Some(token))).await.map(|Json(v)| v)
}

/// The next message the other side sent after `after`, and its number.
async fn next(app: &Arc<App>, ip: u8, token: &str, id: &str, after: i64) -> (i64, Message) {
    let v = receive(app, ip, token, id, after).await.unwrap();
    let m = &v["messages"][0];
    (m["seq"].as_i64().unwrap(), serde_json::from_value(m["message"].clone()).unwrap())
}

#[tokio::test]
async fn a_whole_enrolment_through_the_relay_puts_the_new_device_on_the_chain() {
    let (app, s, e_tok, id, code) = made(1).await;
    // N types the code (with its dash, in lower case) and learns whose chain.
    let j = joined(&app, 1, &code.to_lowercase()).await.unwrap();
    assert_eq!(j["id"], id.as_str());
    assert_eq!(j["person"], PERSON);
    assert_eq!(j["handle"], "owner");
    let n_tok = j["token"].as_str().unwrap().to_string();

    let (mut n, start) = New::start(target(&s), desktop()).unwrap();
    send(&app, 1, &n_tok, &id, &start).await.unwrap();
    let (at, Message::Start(st)) = next(&app, 1, &e_tok, &id, 0).await else { panic!() };
    let (mut e, accept) = Existing::started(PERSON, ed(1).1, &st).unwrap();
    assert_eq!(e.asks(), &desktop());
    send(&app, 1, &e_tok, &id, &accept).await.unwrap();
    let (nat, Message::Accept(a)) = next(&app, 1, &n_tok, &id, 0).await else { panic!() };
    send(&app, 1, &n_tok, &id, &n.accepted(&a).unwrap()).await.unwrap();
    let (at, Message::Key(nk)) = next(&app, 1, &e_tok, &id, at).await else { panic!() };
    send(&app, 1, &e_tok, &id, &e.their_key(&nk).unwrap()).await.unwrap();
    let (nat, Message::Key(ek)) = next(&app, 1, &n_tok, &id, nat).await else { panic!() };
    // The person types N's numbers on E, and E's confirmation on N.
    let numbers = n.their_key(&ek).unwrap();
    let confirmation = e.typed(numbers).unwrap();
    send(&app, 1, &n_tok, &id, &n.confirmed(confirmation).unwrap()).await.unwrap();
    let (at, Message::Mac(nm)) = next(&app, 1, &e_tok, &id, at).await else { panic!() };
    send(&app, 1, &e_tok, &id, &e.their_macs(&nm).unwrap()).await.unwrap();
    let (nat, Message::Mac(em)) = next(&app, 1, &n_tok, &id, nat).await else { panic!() };
    n.their_macs(&em).unwrap();
    send(&app, 1, &e_tok, &id, &e.link(&s, at_now()).unwrap()).await.unwrap();
    let (_, Message::Link(t)) = next(&app, 1, &n_tok, &id, nat).await else { panic!() };
    let sign = |b: &[u8]| Some(ed(2).0.sign_raw(b).to_vec());
    send(&app, 1, &n_tok, &id, &n.to_prove(&t, &sign, None).unwrap()).await.unwrap();
    let (_, Message::Proof(p)) = next(&app, 1, &e_tok, &id, at).await else { panic!() };
    let link = e.proved(&p, &|b: &[u8]| Some(ed(1).0.sign_raw(b).to_vec())).unwrap();
    crate::chains::take(&app, &PostLink { link, new_person: None }, at_now()).await.unwrap();
    delete(State(app.clone()), Path(id.clone()), parts(1, Some(&e_tok))).await.unwrap();

    // N hears it's done, with nothing left of the messages, and finds itself on the chain.
    let v = receive(&app, 1, &n_tok, &id, 0).await.unwrap();
    assert_eq!(v["ended"]["outcome"], "done");
    assert_eq!(v["messages"], json!([]));
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM chain_enrolment_messages").fetch_one(&app.db).await.unwrap();
    assert_eq!(left, 0);
    let roots = crate::chains::roots(&app.db).await.unwrap();
    let links = crate::chains::links(&app.db, &s.chain).await.unwrap();
    let j = n.joined(&links, &roots, at_now()).unwrap();
    assert_eq!(j.added_by, "laptop");
}

fn at_now() -> i64 {
    now_ms() / 1000
}

#[tokio::test]
async fn a_second_device_with_the_code_ends_it_for_everyone() {
    let (app, s, e_tok, id, code) = made(2).await;
    let n_tok = joined(&app, 2, &code).await.unwrap()["token"].as_str().unwrap().to_string();
    let (code_, why) = joined(&app, 3, &code).await.unwrap_err();
    assert_eq!((code_, why.as_str()), (StatusCode::CONFLICT, RACED));
    for t in [&e_tok, &n_tok] {
        let v = receive(&app, 2, t, &id, 0).await.unwrap();
        assert_eq!(v["ended"]["outcome"], "raced");
        assert_eq!(v["ended"]["reason"], RACED);
    }
    // And nothing more goes through it.
    let (_, start) = New::start(target(&s), desktop()).unwrap();
    assert_eq!(send(&app, 2, &n_tok, &id, &start).await.unwrap_err().0, StatusCode::GONE);
}

#[tokio::test]
async fn only_its_two_sides_post_and_each_only_its_own_messages() {
    let (app, s, e_tok, id, code) = made(4).await;
    let n_tok = joined(&app, 4, &code).await.unwrap()["token"].as_str().unwrap().to_string();
    let (_, start) = New::start(target(&s), desktop()).unwrap();
    // Another device of the same person isn't the side that made it.
    let other = sign_in(&app, &s, 1, "laptop again").await.unwrap();
    assert_eq!(send(&app, 4, &other, &id, &start).await.unwrap_err().0, StatusCode::NOT_FOUND);
    assert_eq!(send(&app, 4, "flen_guess", &id, &start).await.unwrap_err().0, StatusCode::NOT_FOUND);
    // E doesn't send a start, and nothing comes before N's.
    assert_eq!(send(&app, 4, &e_tok, &id, &start).await.unwrap_err().0, StatusCode::BAD_REQUEST);
    let Message::Start(st) = &start else { panic!() };
    let (_, accept) = Existing::started(PERSON, ed(1).1, st).unwrap();
    assert_eq!(send(&app, 4, &e_tok, &id, &accept).await.unwrap_err().0, StatusCode::CONFLICT);
    send(&app, 4, &n_tok, &id, &start).await.unwrap();
    assert_eq!(send(&app, 4, &n_tok, &id, &start).await.unwrap_err().0, StatusCode::CONFLICT, "one start");
    // A message for another transaction.
    let Message::Accept(mut a) = accept.clone() else { panic!() };
    a.transaction_id = "ffffffffffffffffffffffffffffffff".into();
    assert_eq!(send(&app, 4, &e_tok, &id, &Message::Accept(a)).await.unwrap_err().0, StatusCode::BAD_REQUEST);
    // Twelve messages at most.
    for _ in 0..(MESSAGES - 1) {
        send(&app, 4, &e_tok, &id, &accept).await.unwrap();
    }
    assert_eq!(send(&app, 4, &e_tok, &id, &accept).await.unwrap_err().0, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn a_wait_ends_when_the_other_side_posts() {
    let (app, s, e_tok, id, code) = made(5).await;
    let n_tok = joined(&app, 5, &code).await.unwrap()["token"].as_str().unwrap().to_string();
    let waiting = tokio::spawn({
        let (app, id) = (app.clone(), id.clone());
        async move { receive(&app, 5, &e_tok, &id, 0).await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let (_, start) = New::start(target(&s), desktop()).unwrap();
    send(&app, 5, &n_tok, &id, &start).await.unwrap();
    let v = tokio::time::timeout(Duration::from_secs(5), waiting).await.unwrap().unwrap().unwrap();
    assert_eq!(v["messages"][0]["message"]["type"], "start");
}

#[tokio::test]
async fn two_mismatches_make_add_device_wait_and_three_codes_are_the_most() {
    let (app, s, e_tok, _, _) = made(6).await;
    for _ in 0..2 {
        let Json(v) = create(State(app.clone()), parts(6, Some(&e_tok))).await.unwrap();
        let id = v["id"].as_str().unwrap();
        let n_tok = joined(&app, 6, v["code"].as_str().unwrap()).await.unwrap()["token"].as_str().unwrap().to_string();
        let (_, start) = New::start(target(&s), desktop()).unwrap();
        send(&app, 6, &n_tok, id, &start).await.unwrap();
        let Message::Start(st) = &start else { panic!() };
        let (e, _) = Existing::started(PERSON, ed(1).1, st).unwrap();
        let cancel = fleetlayer_plane::enrol::Ended {
            code: "m.mismatched_sas",
            reason: fleetlayer_plane::enrol::MISMATCH.into(),
        }
        .cancel(e.transaction_id());
        send(&app, 6, &e_tok, id, &cancel).await.unwrap();
        let v = receive(&app, 6, &n_tok, id, 0).await.unwrap();
        assert_eq!(v["ended"]["outcome"], "mismatch");
        assert_eq!(v["ended"]["reason"], fleetlayer_plane::enrol::MISMATCH);
    }
    let (status, why) = create(State(app.clone()), parts(6, Some(&e_tok))).await.unwrap_err();
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(why.contains("didn't match twice"), "{why}");
    // Without the mismatches: three open codes at most (the first from `made` is still open).
    sqlx::query("UPDATE chain_enrolments SET outcome = 'cancelled' WHERE outcome = 'mismatch'").execute(&app.db).await.unwrap();
    for _ in 0..2 {
        let _ = create(State(app.clone()), parts(6, Some(&e_tok))).await.unwrap();
    }
    assert_eq!(create(State(app.clone()), parts(6, Some(&e_tok))).await.unwrap_err().0, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn codes_are_guessed_only_slowly() {
    let (app, _, _, _, _) = made(7).await;
    assert_eq!(joined(&app, 7, "not a code").await.unwrap_err().0, StatusCode::NOT_FOUND);
    for _ in 1..JOINS_PER_SOURCE {
        assert_eq!(joined(&app, 7, "AAAAA-AAAAA").await.unwrap_err().0, StatusCode::NOT_FOUND);
    }
    assert_eq!(joined(&app, 7, "AAAAA-AAAAA").await.unwrap_err().0, StatusCode::TOO_MANY_REQUESTS);
    // A code is ten characters of the alphabet, shown with a dash.
    let c = new_code();
    assert_eq!(c.len(), 11);
    assert!(normal(&c).is_some());
    assert_eq!(normal("abcde fghij").as_deref(), Some("ABCDEFGHIJ"));
    assert!(normal("ABCDE-FGHI1").is_none(), "1 isn't in base32");
}

#[tokio::test]
async fn a_new_code_needs_a_signed_in_device() {
    let (app, _, _, _, _) = made(8).await;
    assert_eq!(create(State(app.clone()), parts(8, None)).await.unwrap_err().0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn junk_joins_dont_block_a_real_one() {
    let (app, _, _, _, code) = made(9).await;
    // One /64 full of addresses, then many /24s, all sending junk: each is held to its own limits.
    for i in 0..200u16 {
        let addr = IpAddr::V6(std::net::Ipv6Addr::new(0x2001, 0xdb8, 1, 2, 0, 0, 0, i));
        let _ = join(State(app.clone()), parts_from(addr), Json(Join { code: "AAAAA-AAAAA".into() })).await;
    }
    for i in 0..100u8 {
        for _ in 0..3 {
            let addr = IpAddr::V4(Ipv4Addr::new(10, 200, i, 1));
            let _ = join(State(app.clone()), parts_from(addr), Json(Join { code: "AAAAA-AAAAA".into() })).await;
        }
    }
    let one_v6 = IpAddr::V6(std::net::Ipv6Addr::new(0x2001, 0xdb8, 1, 2, 0, 0, 0, 999));
    let (status, _) =
        join(State(app.clone()), parts_from(one_v6), Json(Join { code: "AAAAA-AAAAA".into() })).await.unwrap_err();
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "the /64 is at its block's limit");
    assert!(joined(&app, 9, &code).await.is_ok(), "a real join from elsewhere goes through");
    assert!(JOINS.lock().unwrap().len() <= REMEMBERED);
}

#[tokio::test]
async fn an_enrolment_nobody_joins_ends_after_ten_minutes_and_is_swept() {
    let (app, _, e_tok, id, _) = made(10).await;
    sqlx::query("UPDATE chain_enrolments SET expires_at = ? WHERE id = ?")
        .bind(now_ms() - 1)
        .bind(&id)
        .execute(&app.db)
        .await
        .unwrap();
    let v = receive(&app, 10, &e_tok, &id, 0).await.unwrap();
    assert_eq!(v["ended"]["outcome"], "expired");
    // One the sweep missed for long enough shows in /healthz, until the sweep drops it.
    sqlx::query("UPDATE chain_enrolments SET ended_at = NULL, outcome = NULL, expires_at = ? WHERE id = ?")
        .bind(now_ms() - KEPT_MS - 3_600_000)
        .bind(&id)
        .execute(&app.db)
        .await
        .unwrap();
    assert_eq!(problems(&app.db).await.len(), 1);
    prune(&app).await.unwrap();
    assert_eq!(problems(&app.db).await.len(), 0);
}

#[tokio::test]
async fn a_cancel_says_why_in_a_few_plain_words() {
    let (app, s, _, id, code) = made(11).await;
    let n_tok = joined(&app, 11, &code).await.unwrap()["token"].as_str().unwrap().to_string();
    let (n, start) = New::start(target(&s), desktop()).unwrap();
    send(&app, 11, &n_tok, &id, &start).await.unwrap();
    let cancel = |code: &str, reason: String| {
        Message::Cancel(fleetlayer_plane::enrol::Cancel { transaction_id: n.transaction_id().into(), code: code.into(), reason })
    };
    for bad in [cancel("m.user", "x".repeat(MAX_REASON + 1)), cancel("m.user", "hidden\u{202e}text".into()), cancel("two words", "ok".into())] {
        assert_eq!(send(&app, 11, &n_tok, &id, &bad).await.unwrap_err().0, StatusCode::BAD_REQUEST);
    }
    send(&app, 11, &n_tok, &id, &cancel("m.user", "stopped".into())).await.unwrap();
}
