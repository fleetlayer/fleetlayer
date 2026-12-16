//! The door (sc-12801) over real HTTP: what it serves, its keys and limits, and what it tells an outside agent.

use serde_json::{Value, json};

use super::*;

const T: &str = "default";

async fn app() -> Arc<App> {
    let app = App {
        db: crate::db::open_memory().await.unwrap(),
        links: Default::default(),
        hook_limits: Default::default(),
        admin_token_hash: Default::default(),
        streams: Default::default(),
        authz: Default::default(),
        audit: crate::audit::Audit::new(None),
    };
    crate::db::enrol(&app.db, T, "server").await.unwrap();
    crate::people::agent_admit(&app.db, T, "*@server", "admin").await.unwrap();
    for (id, tab) in [("s1", "finances"), ("s2", "planning")] {
        let s = json!({"sessionId": id, "meta": {"harness": "claude", "tab": tab, "status": "idle", "running": true}, "ended": null});
        crate::db::upsert_session(&app.db, T, "server", &s).await.unwrap();
    }
    crate::people::person_add(&app.db, T, "masha", Some("Masha"), "admin").await.unwrap();
    Arc::new(app)
}

/// The door on a free port, trusting `trusted` for CF-Connecting-IP, with Kiwi's key.
async fn door(app: Arc<App>, trusted: &[&str]) -> (String, String) {
    let (_, key) =
        outside_agents::add(&app.db, T, "kiwi@muse", "person:masha", Some("Kiwi, Masha's Muse agent"), "admin")
            .await
            .unwrap();
    let trusted = trusted.iter().map(|r| crate::node_tokens::parse_range(r).unwrap()).collect();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let r = router(app, trusted);
    tokio::spawn(async move {
        axum::serve(l, r.into_make_service_with_connect_info::<SocketAddr>()).await.unwrap();
    });
    (url, key)
}

async fn post(url: &str, key: Option<&str>, body: Value, headers: &[(&str, &str)]) -> (u16, String) {
    let mut req = reqwest::Client::new().post(format!("{url}/door/mcp")).json(&body);
    if let Some(k) = key {
        req = req.bearer_auth(k);
    }
    for (h, v) in headers {
        req = req.header(*h, *v);
    }
    let r = req.send().await.unwrap();
    (r.status().as_u16(), r.text().await.unwrap())
}

fn rpc(method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})
}

async fn tool(url: &str, key: &str, name: &str, args: Value) -> Value {
    let (status, body) = post(url, Some(key), rpc("tools/call", json!({"name": name, "arguments": args})), &[]).await;
    assert_eq!(status, 200, "{body}");
    serde_json::from_str::<Value>(&body).unwrap()["result"].clone()
}

#[tokio::test]
async fn it_serves_only_mcp_posts_and_health() {
    let (url, key) = door(app().await, &["127.0.0.1"]).await;
    let c = reqwest::Client::new();
    assert_eq!(c.get(format!("{url}/healthz")).send().await.unwrap().text().await.unwrap(), "ok\n");
    assert_eq!(c.get(format!("{url}/door/healthz")).send().await.unwrap().text().await.unwrap(), "ok\n");
    assert_eq!(c.get(format!("{url}/door/mcp")).bearer_auth(&key).send().await.unwrap().status(), 405);
    assert_eq!(c.get(format!("{url}/v1/fleet")).bearer_auth(&key).send().await.unwrap().status(), 404);
    let (status, _) = post(&url, Some(&key), rpc("ping", json!({})), &[("origin", "https://evil.example")]).await;
    assert_eq!(status, 403, "a browser's request is refused");
    let big = "x".repeat(BODY_MAX);
    let (status, _) =
        post(&url, Some(&key), json!({"jsonrpc": "2.0", "id": 1, "method": "ping", "pad": big}), &[]).await;
    assert_eq!(status, 413, "the body is capped");
    let (status, body) = post(&url, Some(&key), json!([rpc("ping", json!({}))]), &[]).await;
    assert!(status == 200 && body.contains("-32600"), "batches are refused: {body}");
    let (status, _) =
        post(&url, Some(&key), json!({"jsonrpc": "2.0", "method": "notifications/initialized"}), &[]).await;
    assert_eq!(status, 202);
}

#[tokio::test]
async fn it_speaks_mcp() {
    let (url, key) = door(app().await, &["127.0.0.1"]).await;
    let (_, body) = post(&url, Some(&key), rpc("initialize", json!({"protocolVersion": "2025-03-26"})), &[]).await;
    let r: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(r["result"]["protocolVersion"], "2025-03-26");
    assert!(r["result"]["instructions"].as_str().unwrap().contains(MANUAL_URI));
    let (_, body) = post(&url, Some(&key), rpc("tools/list", json!({})), &[]).await;
    let names: Vec<String> = serde_json::from_str::<Value>(&body).unwrap()["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names, ["agents", "msg_send", "inbox"]);
    let (_, body) = post(&url, Some(&key), rpc("resources/read", json!({"uri": MANUAL_URI})), &[]).await;
    assert!(body.contains("Writing to someone's agents"));
    let (_, body) = post(&url, Some(&key), rpc("resources/read", json!({"uri": "file:///etc/passwd"})), &[]).await;
    assert!(body.contains("-32002"), "{body}");
    let (_, body) = post(&url, Some(&key), rpc("sessions/list", json!({})), &[]).await;
    assert!(body.contains("-32601"), "{body}");
    assert!(!body.contains(&key), "no answer echoes the key");
}

#[tokio::test]
async fn a_bad_key_is_refused_and_limited_by_address_but_never_a_good_one() {
    let (url, key) = door(app().await, &["127.0.0.1"]).await;
    let bad = wrong(&key);
    let from = |ip: &'static str| [("cf-connecting-ip", ip)];
    for _ in 0..BAD_KEYS_PER_MINUTE {
        assert_eq!(post(&url, Some(&bad), rpc("ping", json!({})), &from("203.0.113.7")).await.0, 401);
    }
    assert_eq!(post(&url, Some(&bad), rpc("ping", json!({})), &from("203.0.113.7")).await.0, 429);
    assert_eq!(post(&url, None, rpc("ping", json!({})), &from("203.0.113.7")).await.0, 429, "no key counts too");
    assert_eq!(post(&url, Some(&bad), rpc("ping", json!({})), &from("203.0.113.8")).await.0, 401, "per address");
    let (status, body) = post(&url, Some(&key), rpc("ping", json!({})), &from("203.0.113.7")).await;
    assert_eq!(status, 200, "the right key always opens: {body}");
}

#[tokio::test]
async fn cf_connecting_ip_is_believed_only_from_a_trusted_proxy() {
    let (url, key) = door(app().await, &["10.9.9.9"]).await;
    let bad = wrong(&key);
    for i in 0..BAD_KEYS_PER_MINUTE {
        // Each claims another address, but loopback isn't trusted here: they all count against 127.0.0.1.
        let ip = format!("203.0.113.{i}");
        assert_eq!(post(&url, Some(&bad), rpc("ping", json!({})), &[("cf-connecting-ip", &ip)]).await.0, 401);
    }
    let (status, _) = post(&url, Some(&bad), rpc("ping", json!({})), &[("cf-connecting-ip", "198.51.100.1")]).await;
    assert_eq!(status, 429);
}

#[tokio::test]
async fn an_agent_gets_so_many_requests_a_minute() {
    let (url, key) = door(app().await, &["127.0.0.1"]).await;
    for _ in 0..CALLS_PER_MINUTE {
        assert_eq!(post(&url, Some(&key), rpc("ping", json!({})), &[]).await.0, 200);
    }
    assert_eq!(post(&url, Some(&key), rpc("ping", json!({})), &[]).await.0, 429);
}

#[tokio::test]
async fn it_lists_the_agents_it_may_write_to() {
    let app = app().await;
    let (url, key) = door(app.clone(), &["127.0.0.1"]).await;
    // Masha is an admin, so her agents reach a machine nobody owns, and so does Kiwi (sc-8177).
    let all = tool(&url, &key, "agents", json!({})).await;
    let all: Vec<&str> = all["structuredContent"]["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["address"].as_str().unwrap())
        .collect();
    assert_eq!(all, ["finances@server", "planning@server"], "what the default reaches");
    crate::authz::store(&app.db, T, "version: 2\ndefault: deny\nask: []\n").await.unwrap();
    let none = tool(&url, &key, "agents", json!({})).await;
    assert_eq!(none["structuredContent"]["agents"], json!([]), "nothing where nothing allows it");
    crate::authz::store(
        &app.db,
        T,
        "version: 2\ndefault: deny\nask: []\nallow:\n  - { who: kiwi@muse, can: message, to: \"fin*@server\", why: \"pays the bills\" }\n",
    )
    .await
    .unwrap();
    let some = tool(&url, &key, "agents", json!({})).await;
    assert_eq!(
        some["structuredContent"]["agents"],
        json!([{"address": "finances@server", "about": "pays the bills"}]),
        "the pattern's sessions, never the pattern"
    );
}

#[tokio::test]
async fn a_refusal_never_says_whether_its_target_exists() {
    let app = app().await;
    crate::authz::store(&app.db, T, "version: 2\ndefault: deny\n").await.unwrap();
    let (url, key) = door(app.clone(), &["127.0.0.1"]).await;
    let a = tool(&url, &key, "msg_send", json!({"to": "planning@server", "text": "hi"})).await;
    let b = tool(&url, &key, "msg_send", json!({"to": "nobody@server", "text": "hi"})).await;
    assert_eq!(a["isError"], true);
    assert_eq!(a["content"][0]["text"], cannot_message("planning@server"));
    assert_eq!(b["content"][0]["text"], cannot_message("nobody@server"));
    let text = a["content"][0]["text"].as_str().unwrap();
    assert!(!text.contains("Masha") && !text.contains("admin"), "{text}");
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT verb, reason FROM audit_log WHERE verb = 'outside_agent.message'")
            .fetch_all(&app.db)
            .await
            .unwrap();
    assert_eq!(rows.len(), 2, "the audit has each refusal: {rows:?}");
}

#[tokio::test]
async fn an_outside_agent_sends_sixty_messages_an_hour() {
    let app = app().await;
    let _ = door(app.clone(), &["127.0.0.1"]).await;
    for _ in 0..crate::authz::OUTSIDE_AGENT_PER_HOUR {
        crate::authz::within_limits(&app, T, "kiwi@muse", "finances@server").await.unwrap();
    }
    let e = crate::authz::within_limits(&app, T, "kiwi@muse", "finances@server").await.unwrap_err();
    assert!(e.message.contains("60 messages in the last hour"), "{}", e.message);
    // The plane's own agents keep no limit by default.
    crate::authz::within_limits(&app, T, "planning@server", "finances@server").await.unwrap();
}

#[test]
fn an_ipv6_client_counts_as_its_64() {
    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    assert_eq!(bucket(ip("2001:db8:1:2:aaaa::1")), "2001:db8:1:2::/64");
    assert_eq!(bucket(ip("2001:db8:1:2:ffff::9")), "2001:db8:1:2::/64");
    assert_eq!(bucket(ip("203.0.113.7")), "203.0.113.7");
    assert_eq!(bucket(ip("::ffff:203.0.113.7")), "203.0.113.7");
}

#[tokio::test]
async fn rotating_through_a_64_gets_no_new_bucket() {
    let (url, key) = door(app().await, &["127.0.0.1"]).await;
    let bad = wrong(&key);
    for i in 0..BAD_KEYS_PER_MINUTE {
        let ip = format!("2001:db8:1:2::{i:x}");
        assert_eq!(post(&url, Some(&bad), rpc("ping", json!({})), &[("cf-connecting-ip", &ip)]).await.0, 401);
    }
    let (status, _) =
        post(&url, Some(&bad), rpc("ping", json!({})), &[("cf-connecting-ip", "2001:db8:1:2::ffff")]).await;
    assert_eq!(status, 429);
}

#[tokio::test]
async fn bad_keys_from_many_addresses_make_a_bounded_number_of_audit_rows() {
    let app = app().await;
    let (url, key) = door(app.clone(), &["127.0.0.1"]).await;
    let bad = wrong(&key);
    for i in 0..BAD_KEY_ROWS_PER_MINUTE + 20 {
        let ip = format!("198.51.{}.{}", i / 200, i % 200);
        assert_eq!(post(&url, Some(&bad), rpc("ping", json!({})), &[("cf-connecting-ip", &ip)]).await.0, 401);
    }
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE verb = 'outside_agent.key'")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(rows, BAD_KEY_ROWS_PER_MINUTE as i64 + 1, "one row each, then one for the rest of the minute");
}

#[tokio::test]
async fn agents_counts_live_sessions_only_and_is_limited() {
    let app = app().await;
    for i in 0..600 {
        let s = json!({"sessionId": format!("old{i}"), "meta": {"tab": format!("old{i}")}, "ended": 1});
        crate::db::upsert_session(&app.db, T, "server", &s).await.unwrap();
    }
    let (url, key) = door(app.clone(), &["127.0.0.1"]).await;
    crate::authz::store(
        &app.db,
        T,
        "version: 2\ndefault: allow\nask: []\nallow:\n  - { who: kiwi@muse, can: message, to: \"*@server\" }\n",
    )
    .await
    .unwrap();
    let list = tool(&url, &key, "agents", json!({})).await;
    let names: Vec<&str> = list["structuredContent"]["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["address"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["finances@server", "planning@server"], "ended sessions never crowd out live ones");
    for _ in 1..AGENTS_PER_MINUTE {
        assert_eq!(tool(&url, &key, "agents", json!({})).await["isError"], false);
    }
    assert_eq!(tool(&url, &key, "agents", json!({})).await["isError"], true, "so many a minute");
}

#[tokio::test]
async fn a_long_to_is_refused_without_being_repeated() {
    let (url, key) = door(app().await, &["127.0.0.1"]).await;
    let to = format!("{}@server", "a".repeat(400));
    let r = tool(&url, &key, "msg_send", json!({"to": to, "text": "hi"})).await;
    assert_eq!(r["isError"], true);
    assert!(!r["content"][0]["text"].as_str().unwrap().contains(&to));
}

/// `key` with its last character changed to another one, so it's never the real key (a random key ending in `x` made
/// the old `{}x` the real key about once in 64 runs, #586's CI).
fn wrong(key: &str) -> String {
    let (head, last) = key.split_at(key.len() - 1);
    format!("{head}{}", if last == "x" { "y" } else { "x" })
}

#[test]
fn a_wrong_key_always_differs() {
    assert_eq!(wrong("flk_out_abcx"), "flk_out_abcy");
    assert_eq!(wrong("flk_out_abcd"), "flk_out_abcx");
}

/// Its person leaves the plane: its key opens nothing at the door from then on (hosted audit, #633).
#[tokio::test]
async fn its_key_stops_working_when_its_person_leaves() {
    let app = app().await;
    let (url, key) = door(app.clone(), &["127.0.0.1"]).await;
    assert_eq!(post(&url, Some(&key), rpc("ping", json!({})), &[]).await.0, 200);
    let masha: String = sqlx::query_scalar("SELECT person FROM members WHERE handle = 'masha'")
        .fetch_one(&app.db)
        .await
        .unwrap();
    crate::people::person_remove(&app.db, &masha, "admin").await.unwrap();
    assert_eq!(post(&url, Some(&key), rpc("ping", json!({})), &[]).await.0, 403);
}
