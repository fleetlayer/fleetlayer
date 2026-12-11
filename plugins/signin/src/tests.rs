//! A whole sign-in, against a stand-in control plane and a software passkey: an invite makes an account and its
//! passkey, a service gets a code only where the policy allows `sign_in`, the code becomes a signed ID token, and the
//! folder copied to a second instance keeps the passkey and the key (`docs/sso.md`, "Moving it").

use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tower::ServiceExt;
use webauthn_authenticator_rs::WebauthnAuthenticator;
use webauthn_authenticator_rs::softpasskey::SoftPasskey;
use webauthn_rs::prelude::Url;

use crate::web;

const ORIGIN: &str = "https://signin.example.com";

/// What the stand-in control plane was told.
#[derive(Default)]
struct Seen {
    events: Vec<String>,
    /// The enrolment the stand-in control plane names for node agents (`e1` unless a test enrols it again): per test,
    /// so tests running at once don't see each other's.
    enrolment: u8,
    /// The sign-in session (`sid`) of each passkey use reported, in order.
    sids: Vec<String>,
    /// `/v1/signin/signed_out` answers 503 while this is set.
    devices_down: bool,
    /// The sessions `/v1/signin/signed_out` was told of.
    sids_signed_out: Vec<String>,
    /// The owner the stand-in control plane names for node agents (`person:nathan` unless a test sets one).
    owner: Option<String>,
    /// The key each node proved on its link, as the stand-in control plane names it (none unless a test sets one).
    sign_keys: std::collections::HashMap<String, String>,
    /// `/healthz` reports a relay (and this pin) while set; `Some(None)` is a relay with no certificate yet.
    relay: Option<Option<String>>,
    /// `/healthz` answers plain text, which says nothing about how phones reach it, while set.
    healthz_plain: bool,
}

/// The control plane's `/v1/signin/*`, for one person (A) in one tenant (Acme), where `sign_in` is allowed on
/// `service:hub` only.
async fn control_plane(seen: Arc<Mutex<Seen>>) -> String {
    use axum::Json;
    use axum::routing::{get, post};
    let person = json!({"id": "p_a", "display_name": "A", "tenants": [{
        "tenant": "t_acme", "slug": "acme", "name": "Acme", "handle": "a", "role": "admin",
        "teams": ["engineering"], "groups": ["acme", "acme/engineering", "acme/role:admin"]}]});
    let s1 = seen.clone();
    let s_enrol = seen.clone();
    let s3 = seen.clone();
    let router = axum::Router::new()
        .route(
            "/v1/signin/passkey",
            post({
                let s = seen.clone();
                move |Json(b): Json<Value>| {
                    let s = s.clone();
                    async move {
                        let held = if b["held"] == true { " held" } else { "" };
                        // Which passkey and session: always named (sc-9087).
                        assert!(b["passkey"].as_str().is_some_and(|p| p.len() == 64), "{b}");
                        assert!(b["sid"].as_str().is_some_and(|p| p.len() == 32), "{b}");
                        s.lock().unwrap().sids.push(b["sid"].as_str().unwrap_or("").to_string());
                        s.lock().unwrap().events.push(format!("passkey {}{held}", b["person"].as_str().unwrap_or("-")));
                        Json(json!({}))
                    }
                }
            }),
        )
        .route(
            "/healthz",
            get({
                let s = seen.clone();
                move || {
                    let s = s.clone();
                    async move {
                        let s = s.lock().unwrap();
                        if s.healthz_plain {
                            return "ok".to_string();
                        }
                        match &s.relay {
                            None => json!({"ok": true, "relay": null, "tls": null}),
                            Some(pin) => json!({"ok": true, "relay": {"connected": true}, "tls": {"pin": pin}}),
                        }
                        .to_string()
                    }
                }
            }),
        )
        .route(
            "/v1/signin/device",
            post({
                let s = seen.clone();
                move |Json(b): Json<Value>| {
                    let s = s.clone();
                    async move {
                        let (person, label) = (b["person"].as_str().unwrap_or("-"), b["label"].as_str().unwrap_or("-"));
                        let tenant = b["tenant"].as_str().unwrap_or("-");
                        if b["dry"] == true {
                            return Json(json!({}));
                        }
                        s.lock().unwrap().events.push(format!("device {person} {tenant} {label}"));
                        s.lock().unwrap().events.push(format!("device_sid {}", b["sid"].as_str().unwrap_or("-")));
                        Json(json!({"id": "dev_1", "token": "fld_for-the-phone"}))
                    }
                }
            }),
        )
        .route(
            "/v1/signin/person",
            post(move |Json(b): Json<Value>| {
                let p = person.clone();
                async move {
                    if b["person"] == "p_a" {
                        (StatusCode::OK, Json(p))
                    } else if b["person"] == "p_member" {
                        let mut m = p.clone();
                        m["id"] = json!("p_member");
                        m["tenants"][0]["role"] = json!("member");
                        (StatusCode::OK, Json(m))
                    } else if b["person"] == "p_two" {
                        // In Acme and in Home.
                        let mut two = p.clone();
                        two["id"] = json!("p_two");
                        two["tenants"].as_array_mut().unwrap().push(json!({"tenant": "t_home", "slug": "home",
                            "name": "Home", "handle": "two", "role": "admin", "teams": [], "groups": ["home"]}));
                        (StatusCode::OK, Json(two))
                    } else if b["person"] == "p_imposter" {
                        // A control plane someone has taken over answers with a listed admin's record (sc-9080).
                        (StatusCode::OK, Json(p))
                    } else if b["person"] == "p_slug" {
                        // An admin listed for Home only, whose Home membership has Acme's ID for a slug, beside an
                        // Acme membership (sc-9080): a check by slug would pass for Home and pin in Acme.
                        let mut m = p.clone();
                        m["id"] = json!("p_slug");
                        m["tenants"].as_array_mut().unwrap().insert(0, json!({"tenant": "t_home", "slug": "t_acme",
                            "name": "Home", "handle": "s", "role": "admin", "teams": [], "groups": ["home"]}));
                        (StatusCode::OK, Json(m))
                    } else {
                        (StatusCode::NOT_FOUND, Json(json!({})))
                    }
                }
            }),
        )
        .route(
            "/v1/signin/invite_check",
            post(|Json(b): Json<Value>| async move {
                match b["code"].as_str() {
                    Some("good-invite") => (StatusCode::OK, json!({"tenant": "t_acme", "tenant_name": "Acme",
                        "handle": "a", "role": "admin", "for_person": false}).to_string()),
                    Some("plain-invite") => (StatusCode::OK, json!({"tenant": "default", "tenant_name": "Default",
                        "handle": "masha", "role": "member", "for_person": false}).to_string()),
                    Some("revoked-invite") => (StatusCode::BAD_REQUEST, "that invite was revoked: ask for a new one".into()),
                    _ => (StatusCode::BAD_REQUEST, "that invite doesn't exist".into()),
                }
            }),
        )
        .route(
            "/v1/signin/invite_redeem",
            post(|Json(b): Json<Value>| async move {
                if b["code"] == "good-invite" {
                    (
                        StatusCode::OK,
                        Json(json!({"tenant": "t_acme", "person": "p_a", "handle": "a", "recovery": false})),
                    )
                } else {
                    (StatusCode::BAD_REQUEST, Json(json!({"error": "no such invite"})))
                }
            }),
        )
        .route(
            "/v1/signin/teams_sync",
            post({
                let s = seen.clone();
                move |Json(b): Json<Value>| {
                    let s = s.clone();
                    async move {
                        let teams: Vec<&str> =
                            b["teams"].as_array().unwrap().iter().map(|t| t.as_str().unwrap()).collect();
                        s.lock().unwrap().events.push(format!(
                            "teams_sync {} {} {}",
                            b["person"].as_str().unwrap(),
                            b["upstream"].as_str().unwrap(),
                            teams.join(",")
                        ));
                        Json(json!({"added": [], "removed": [], "missing": []}))
                    }
                }
            }),
        )
        .route(
            "/v1/signin/join",
            post(|Json(b): Json<Value>| async move {
                assert_eq!(b["tenant"], "acme");
                let person = if b["hint"] == "two" { "p_two" } else { "p_a" };
                Json(json!({"tenant": "t_acme", "person": person, "handle": b["hint"], "recovery": false}))
            }),
        )
        // Approver keys as the control plane holds them: key1 is A's and active; key_removed was taken away.
        .route(
            "/v1/signin/approver_key",
            post(|Json(b): Json<Value>| async move {
                match b["key"].as_str() {
                    Some("key1") => (StatusCode::OK, Json(json!({"status": "active", "person": "p_a"}))),
                    Some("key_removed") => (StatusCode::OK, Json(json!({"status": "removed", "person": "p_a"}))),
                    // A proxy's (or an older control plane's) 404: not an answer about the key.
                    Some("key_proxy404") => (StatusCode::NOT_FOUND, Json(json!({}))),
                    _ => (StatusCode::OK, Json(json!({"status": "none", "person": null}))),
                }
            }),
        )
        .route(
            "/v1/signin/approval_view",
            post(|Json(b): Json<Value>| async move {
                // An approved OpenBao ask of the node agents (the test's run), by device or by passkey.
                if let (Some("t_acme"), Some(id)) = (b["tenant"].as_str(), b["approval"].as_str())
                    && id.starts_with("ap_ask")
                {
                    let ask = test_ask();
                    // ap_ask_old was asked for and decided long ago.
                    let (created, decided) = match id {
                        "ap_ask_old" => (7, 8),
                        "ap_ask_future" => (crate::store::now_ms() + 600_000, crate::store::now_ms()),
                        _ => (ask_created(), crate::store::now_ms()),
                    };
                    let mut v = json!({"id": id, "from": "-@agents", "verb": "read", "to": ask.target("t_acme", "agents"),
                        "detail": ask.detail("t_acme", "agents"), "status": "approved", "holdMs": 0, "createdAt": created,
                        "decidedAt": decided});
                    if (id == "ap_ask_dev" || id == "ap_ask_old") && let Some((key, dev, old)) = DEVICE.get() {
                        v["decisionKey"] = json!(key);
                        v["decisionSig"] = json!(if id == "ap_ask_dev" { dev } else { old });
                    }
                    return (StatusCode::OK, Json(v));
                }
                // An approver key's enrolment: its keys, and fingerprints the control plane made up (never shown).
                if let (Some("acme"), Some(id @ ("ap_enrol" | "ap_enrol_again"))) = (b["tenant"].as_str(), b["approval"].as_str()) {
                    let (sign, read) = if id == "ap_enrol" { ENROL_KEYS[0] } else { ENROL_KEYS[1] };
                    return (StatusCode::OK, Json(json!({"id": id, "from": "person:a", "verb": "enroll",
                        "to": "approver:a/apk_9", "detail": "Enrol", "status": "pending", "holdMs": 0, "createdAt": 1,
                        "approverKey": {"id": "apk_9", "name": "Sam's iPhone", "node": "phone", "signKey": sign,
                        "readKey": read, "signFingerprint": "0000 made up", "readFingerprint": "0000 made up"}})));
                }
                // A node's OpenBao ask with an enrolment's key added: the page must not show the key in place of the
                // paths and reason.
                if let (Some("acme"), Some("ap_fake_key")) = (b["tenant"].as_str(), b["approval"].as_str()) {
                    let ask = test_ask();
                    return (StatusCode::OK, Json(json!({"id": "ap_fake_key", "from": "-@agents", "verb": "read",
                        "to": ask.target("t_acme", "agents"), "detail": ask.detail("t_acme", "agents"),
                        "status": "pending", "holdMs": 0, "createdAt": 1,
                        "approverKey": {"id": "apk_9", "name": "harmless", "node": "phone", "signKey": ENROL_KEYS[0].0,
                        "readKey": ENROL_KEYS[0].1}})));
                }
                // A request that reads one way on its page and another way by the time the passkey is in.
                if let (Some("acme"), Some("ap_shift")) = (b["tenant"].as_str(), b["approval"].as_str()) {
                    let n = SHIFT_VIEWS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let detail = if n == 0 { "look at the logs" } else { "rotate every key" };
                    return (StatusCode::OK, Json(json!({"id": "ap_shift", "from": "admin-window@laptop",
                        "verb": "activate", "to": "window:infra", "detail": detail, "status": "pending",
                        "holdMs": 60_000, "createdAt": 1})));
                }
                let status = match (b["tenant"].as_str(), b["approval"].as_str()) {
                    (Some("acme"), Some("ap_1" | "ap_refused")) => "pending",
                    (Some("acme"), Some("ap_done")) => "approved",
                    _ => return (StatusCode::NOT_FOUND, Json(json!({}))),
                };
                (StatusCode::OK, Json(json!({"id": b["approval"], "from": "admin-window@laptop", "verb": "activate",
                    "to": "window:infra", "detail": "rotate <the> keys", "status": status, "holdMs": 5_400_000, "createdAt": 1})))
            }),
        )
        .route(
            "/v1/signin/enrol_confirm",
            post(|Json(b): Json<Value>| async move {
                // A person's first key: active once it matches.
                let enrolled = (b["matches"] == true).then_some("apk_9");
                Json(json!({"approval": b["approval"], "matches": b["matches"], "enrolled": enrolled}))
            }),
        )
        // A device enrolling its approver key with the token it was just given (as the sign-in service does for it).
        .route(
            "/v1/approver_keys",
            post(|headers: axum::http::HeaderMap, Json(b): Json<Value>| async move {
                let device = headers.get("authorization").and_then(|v| v.to_str().ok()) == Some("Bearer fld_for-the-phone");
                if !device || b["signKey"] != ENROL_KEYS[0].0 || b["readKey"] != ENROL_KEYS[0].1 {
                    return (StatusCode::UNAUTHORIZED, Json(json!({})));
                }
                (StatusCode::OK, Json(json!({"id": "apk_9", "request": "ap_enrol",
                    "fleet": {"id": "t_acme", "name": "Acme", "issuer": "https://signin.example"}})))
            }),
        )
        .route(
            "/v1/signin/stepup",
            post(move |Json(b): Json<Value>| {
                let s = s3.clone();
                async move {
                    if b["approval"] == "ap_refused" {
                        return (StatusCode::FORBIDDEN, "person:a isn't an admin of acme".to_string());
                    }
                    s.lock().unwrap().events.push(format!("stepup_call {} {} {}", b["tenant"], b["person"], b["approval"]));
                    // An enrolment of the person's own key: the control plane says it still needs "they match".
                    let confirm = b["approval"].as_str().is_some_and(|a| a.starts_with("ap_enrol")).then_some("enrol");
                    (StatusCode::OK, json!({"approval": b["approval"], "person": "person:a", "expiresAt": 1,
                        "confirm": confirm}).to_string())
                }
            }),
        )
        .route(
            "/v1/signin/workload_check",
            post(move |Json(b): Json<Value>| {
                let s = s_enrol.clone();
                async move {
                // agents (and agents-<anything>) is enrolled in Acme and may have openbao-workload tokens; gone was removed. Its enrolment is
                // the one this test's `Seen` says (a test enrols it again).
                let ok = b["tenant"] == "t_acme" && b["node"].as_str().is_some_and(|n| n == "agents" || n.starts_with("agents-")) && (b["aud"].is_null() || b["aud"] == "openbao-workload");
                let gone = b["node"] == "gone";
                let reason = if gone { "node gone isn't enrolled in acme" } else { "deny[0]" };
                let enrolment = format!("e{}", s.lock().unwrap().enrolment.max(1));
                let owner = s.lock().unwrap().owner.clone().unwrap_or_else(|| "person:nathan".into());
                // The ID a person's handle resolves to: `p_<handle>` here.
                let owner_id = owner.strip_prefix("person:").map_or(owner.clone(), |h| format!("p_{h}"));
                let sign_key = b["node"].as_str().and_then(|n| s.lock().unwrap().sign_keys.get(n).cloned());
                Json(json!({"allowed": ok, "enrolled": !gone, "reason": reason, "tenantSlug": "acme", "enrolment": enrolment,
                    "owner": owner, "ownerId": owner_id, "signKey": sign_key}))
                }
            }),
        )
        .route(
            "/v1/signin/secrets/put",
            post({
                let s = seen.clone();
                move |Json(b): Json<Value>| {
                    let s = s.clone();
                    async move {
                        s.lock().unwrap().events.push(format!(
                            "secret_put {} {} {} {}",
                            b["tenant"].as_str().unwrap_or("-"),
                            b["person"].as_str().unwrap_or("-"),
                            b["put"]["target"].as_str().unwrap_or("-"),
                            b["put"]["sealed"].as_str().unwrap_or("-")
                        ));
                        Json(json!({"ok": true, "receipt": "r"}))
                    }
                }
            }),
        )
        .route(
            "/v1/signin/check",
            post(|Json(b): Json<Value>| async move {
                let ok = (b["tenant"] == "t_acme" || b["tenant"] == "t_home")
                    && (b["who"] == "p_a" || b["who"] == "p_two")
                    && b["can"] == "sign_in"
                    && (b["to"] == "service:hub" || b["to"] == "service:phone" || b["to"] == "service:tablet");
                Json(json!({"allowed": ok, "rules": if ok { vec!["allow[0]"] } else { vec![] },
                "reason": if ok { "allow[0]".to_string() } else {
                    format!("person:a may not sign_in {} (access control: no rule allows it). If this stops you \
                             doing your job, report it to your person.", b["to"].as_str().unwrap_or(""))
                }}))
            }),
        )
        .route(
            "/v1/signin/signed_out",
            post({
                let s = seen.clone();
                move |Json(b): Json<Value>| {
                    let s = s.clone();
                    async move {
                        let mut s = s.lock().unwrap();
                        if s.devices_down {
                            return Err(axum::http::StatusCode::SERVICE_UNAVAILABLE);
                        }
                        // 0 when only the sessions count (a removed passkey, a device added as its session ended).
                        assert!(b["before"].as_i64().is_some_and(|t| t >= 0), "{b}");
                        s.events.push(format!("devices_signed_out {}", b["person"].as_str().unwrap_or("-")));
                        let sids = b["sids"].as_array().cloned().unwrap_or_default();
                        s.sids_signed_out.extend(sids.iter().filter_map(|v| v.as_str().map(str::to_string)));
                        Ok(Json(json!({"removed": 1})))
                    }
                }
            }),
        )
        .route(
            "/v1/signin/event",
            post(move |Json(b): Json<Value>| {
                let s = s1.clone();
                async move {
                    let mut s = s.lock().unwrap();
                    s.events.push(format!("{} {}", b["kind"].as_str().unwrap_or(""), b["client"].as_str().unwrap_or("-")));
                    // The detail beside it, for tests that check what an event says.
                    s.events.push(format!("detail:{} {}", b["kind"].as_str().unwrap_or(""), b["detail"].as_str().unwrap_or("")));
                    // And the address it names, for tests of where a request came from.
                    s.events.push(format!("ip:{} {}", b["kind"].as_str().unwrap_or(""), b["ip"].as_str().unwrap_or("-")));
                    Json(json!({}))
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{addr}")
}

/// Where the phone app takes its code: its own scheme.
const PHONE_RETURN: &str = "ai.fleetlayer.app:/signin";

fn app(dir: &std::path::Path, control: &str) -> Arc<web::App> {
    app_with(dir, control, None)
}

/// The same, with the hub taking back-channel logouts at `backchannel`.
fn app_with(dir: &std::path::Path, control: &str, backchannel: Option<String>) -> Arc<web::App> {
    let store = crate::store::Store::open(dir).unwrap();
    let keys = crate::keys::Keys::load_or_make(dir).unwrap();
    let client = |name: &str| web::Client {
        name: name.into(),
        redirect_uris: vec![format!("https://{name}.example.com/cb")],
        secret: Some("s3cret".into()),
        post_logout_redirect_uris: vec![],
        backchannel_logout_uri: if name == "hub" { backchannel.clone() } else { None },
        device: false,
        label: None,
    };
    // The phone app: a public client that returns to its own scheme.
    let device = |name: &str, label: Option<&str>| web::Client {
        name: name.into(),
        redirect_uris: vec![PHONE_RETURN.into(), "ai.fleetlayer.app:/other".into()],
        secret: None,
        post_logout_redirect_uris: vec![],
        backchannel_logout_uri: None,
        device: true,
        label: label.map(String::from),
    };
    let settings = web::Settings {
        issuer: ORIGIN.into(),
        origin: Url::parse(ORIGIN).unwrap(),
        passkey_domain: "example.com".into(),
        passkeys_fixed: false,
        previous_issuers: vec![],
        forward: None,
        stepup_return_origins: vec![],
        dashboard: Some("https://dashboard.example.com".into()),
        fleet: Some("https://control.example.com".into()),
        trusted_proxies: 0,
        clients: vec![
            client("hub"),
            client("vault"),
            device("phone", Some("Fleetlayer <app>")),
            device("tablet", None),
            device("kiosk", None),
        ],
    };
    Arc::new(web::App::new(settings, store, keys, crate::control::Control::new(control, "fls_test")).unwrap())
}

struct Resp {
    status: StatusCode,
    location: Option<String>,
    cookie: Option<String>,
    body: Value,
    text: String,
}

async fn call(
    app: &Arc<web::App>,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    body: Option<Body>,
    ctype: &str,
) -> Resp {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        req = req.header(header::COOKIE, c);
    }
    if body.is_some() {
        req = req.header(header::CONTENT_TYPE, ctype);
    }
    // A browser sends its page's origin with every POST; the passkeys page checks it.
    if method == "POST" {
        req = req.header(header::ORIGIN, ORIGIN);
    }
    if method == "POST" && uri == "/token" {
        req = req.header(
            header::AUTHORIZATION,
            format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("hub:s3cret")),
        );
    }
    let resp = web::router(app.clone()).oneshot(req.body(body.unwrap_or_else(Body::empty)).unwrap()).await.unwrap();
    let status = resp.status();
    let location = resp.headers().get(header::LOCATION).map(|v| v.to_str().unwrap().to_string());
    let cookie =
        resp.headers().get(header::SET_COOKIE).map(|v| v.to_str().unwrap().split(';').next().unwrap().to_string());
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    let text = String::from_utf8_lossy(&bytes).to_string();
    Resp { status, location, cookie, body: serde_json::from_slice(&bytes).unwrap_or(Value::Null), text }
}

async fn post_json(app: &Arc<web::App>, uri: &str, body: Value) -> Resp {
    call(app, "POST", uri, None, Some(Body::from(body.to_string())), "application/json").await
}

/// A session for `person` just verified by a passkey of theirs (a copy of p_a's first, kept for them if they have
/// none), as signing in with it makes: its cookie's value. `via` for an upstream provider's session.
async fn passkey_session(app: &Arc<web::App>, person: &str, via: Option<&str>) -> String {
    let id = {
        let mut people = app.store.people.lock().await;
        let k = people.people["p_a"].passkeys[0].clone();
        let c = people.people.entry(person.to_string()).or_insert_with(|| crate::store::Credentials {
            user_id: k.user_id,
            passkeys: vec![],
            links: vec![],
        });
        if c.passkeys.is_empty() && person != "p_a" {
            // Its own credential ID: one ID is one passkey (`People::vouches`).
            let mut v = serde_json::to_value(&k.passkey).unwrap();
            fn swap(v: &mut Value, to: &str) {
                match v {
                    Value::Object(m) => {
                        for (key, val) in m.iter_mut() {
                            if key == "cred_id" {
                                *val = json!(to);
                            } else {
                                swap(val, to);
                            }
                        }
                    }
                    Value::Array(a) => a.iter_mut().for_each(|x| swap(x, to)),
                    _ => {}
                }
            }
            let fresh = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(person.as_bytes());
            swap(&mut v, &fresh);
            let passkey = serde_json::from_value(v).unwrap();
            c.passkeys.push(crate::store::StoredPasskey { held: false, passkey, ..k });
        } else if c.passkeys.is_empty() {
            c.passkeys.push(crate::store::StoredPasskey { held: false, ..k });
        }
        crate::passkeys::id_of(&c.passkeys[0].passkey)
    };
    let (value, _) = app.start_session_via(person, via).await.unwrap();
    app.verified_by(&crate::store::sha256_hex(&value), &id).await;
    value
}

/// Make an account from the invite with a software passkey; returns the session cookie.
async fn register(app: &Arc<web::App>, key: &mut SoftPasskey) -> String {
    register_to(app, key).await.0
}

/// The same, with the page the browser goes to next.
async fn register_to(app: &Arc<web::App>, key: &mut SoftPasskey) -> (String, String) {
    let start = post_json(app, "/passkey/register/start", json!({"code": "good-invite", "display_name": "A"})).await;
    assert_eq!(start.status, StatusCode::OK, "{}", start.text);
    let mut options = start.body["options"].clone();
    assert_eq!(
        options["publicKey"]["authenticatorSelection"]["residentKey"], "required",
        "a passkey that names its person"
    );
    // The software key can't keep a resident key; the user handle is supplied at sign-in below instead.
    options["publicKey"]["authenticatorSelection"]["residentKey"] = json!("discouraged");
    options["publicKey"]["authenticatorSelection"]["requireResidentKey"] = json!(false);
    let cred = key.do_registration(Url::parse(ORIGIN).unwrap(), serde_json::from_value(options).unwrap()).unwrap();
    let done = post_json(app, "/passkey/register/finish", json!({"id": start.body["id"], "credential": cred})).await;
    assert_eq!(done.status, StatusCode::OK, "{}", done.text);
    let next = done.body["redirect"].as_str().expect("a page to go to").to_string();
    (done.cookie.expect("signed in"), next)
}

/// Sign in with the software passkey, as an authenticator holding a discoverable passkey would.
async fn sign_in(app: &Arc<web::App>, key: &mut SoftPasskey) -> Resp {
    sign_in_with(app, key, None).await
}

/// The same, from a browser that has `cookie` already.
async fn sign_in_with(app: &Arc<web::App>, key: &mut SoftPasskey, cookie: Option<&str>) -> Resp {
    passkey_for(app, key, cookie, "/", false).await
}

/// The passkey a page's button asks for, going back to `ret`; `device` when it's a device's sign-in page.
async fn passkey_for(
    app: &Arc<web::App>,
    key: &mut SoftPasskey,
    cookie: Option<&str>,
    ret: &str,
    device: bool,
) -> Resp {
    let (user_id, cred_id) = {
        let people = app.store.people.lock().await;
        let k = &people.people["p_a"].passkeys[0];
        (k.user_id, k.passkey.cred_id().clone())
    };
    let start = post_json(app, "/passkey/login/start", json!({})).await;
    assert_eq!(start.status, StatusCode::OK, "{}", start.text);
    let mut options = start.body["options"].clone();
    assert_eq!(options["publicKey"]["allowCredentials"], json!([]), "no username: the passkey says whose it is");
    options["publicKey"]["allowCredentials"] =
        json!([{"type": "public-key", "id": B64.encode(AsRef::<[u8]>::as_ref(&cred_id))}]);
    let mut cred =
        key.do_authentication(Url::parse(ORIGIN).unwrap(), serde_json::from_value(options).unwrap()).unwrap();
    cred.response.user_handle = Some(user_id.as_bytes().to_vec());
    let body = json!({"id": start.body["id"], "credential": cred, "return": ret, "device": device}).to_string();
    call(app, "POST", "/passkey/login/finish", cookie, Some(Body::from(body)), "application/json").await
}

fn pkce() -> (String, String) {
    let verifier = "a-verifier-of-at-least-forty-three-characters-long-0123456789".to_string();
    let challenge = B64.encode(Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

fn authorize_uri(client: &str, challenge: &str) -> String {
    format!(
        "/authorize?response_type=code&client_id={client}&redirect_uri=https%3A%2F%2F{client}.example.com%2Fcb&scope=openid&state=xyz&nonce=n1&code_challenge={challenge}&code_challenge_method=S256"
    )
}

/// An authorize URI that also asks for the `email` scope.
fn with_email(uri: &str) -> String {
    uri.replace("scope=openid", "scope=openid%20email")
}

fn code_of(location: &str) -> String {
    let u = Url::parse(location).unwrap();
    assert_eq!(u.query_pairs().find(|(k, _)| k == "state").unwrap().1, "xyz");
    u.query_pairs().find(|(k, _)| k == "code").expect("a code").1.into_owned()
}

async fn exchange(app: &Arc<web::App>, code: &str, verifier: &str) -> Resp {
    let form = format!(
        "grant_type=authorization_code&code={code}&redirect_uri=https%3A%2F%2Fhub.example.com%2Fcb&code_verifier={verifier}"
    );
    call(app, "POST", "/token", None, Some(Body::from(form)), "application/x-www-form-urlencoded").await
}

#[tokio::test]
async fn an_invite_a_passkey_and_a_token_for_a_service_the_policy_allows() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let a = app(dir.path(), &control);
    let mut key = SoftPasskey::new(true);
    let cookie = register(&a, &mut key).await;

    // Signed in: the hub gets a code, then an ID token.
    let (verifier, challenge) = pkce();
    let r = call(&a, "GET", &authorize_uri("hub", &challenge), Some(&cookie), None, "").await;
    assert!(r.status.is_redirection(), "{} {}", r.status, r.text);
    let code = code_of(r.location.as_deref().unwrap());
    let t = exchange(&a, &code, &verifier).await;
    assert_eq!(t.status, StatusCode::OK, "{}", t.text);
    let claims = crate::keys::verify(&a.keys.jwks(), t.body["id_token"].as_str().unwrap()).unwrap();
    assert_eq!(claims["sub"], "p_a");
    assert_eq!(claims["aud"], "hub");
    assert_eq!(claims["iss"], ORIGIN);
    assert_eq!(claims["nonce"], "n1");
    assert_eq!(claims["fleetlayer.dev/tenant"], "acme");
    assert_eq!(claims["fleetlayer.dev/principal"], "person:a");
    assert_eq!(claims["groups"], json!(["acme", "acme/engineering", "acme/role:admin"]));
    // auth_time is when they used their passkey; a service that wants a fresher one gets the passkey page first.
    let auth_time = claims["auth_time"].as_i64().unwrap();
    assert!((crate::store::now_ms() / 1000 - auth_time).abs() < 60, "{claims}");
    // Just after the passkey, max_age=0 still gets a code (a few seconds' slack, or it would loop).
    let fresh = format!("{}&max_age=0", authorize_uri("hub", &challenge));
    let r = call(&a, "GET", &fresh, Some(&cookie), None, "").await;
    assert!(r.location.as_deref().is_some_and(|l| l.contains("code=")), "{:?}", r.location);
    // A minute later it sends them to the passkey first; signing in again gets them a code with a new auth_time.
    {
        let mut sessions = a.store.sessions.lock().await;
        for s in sessions.sessions.values_mut() {
            s.verified_at -= 60_000;
        }
    }
    let r = call(&a, "GET", &fresh, Some(&cookie), None, "").await;
    assert!(r.location.as_deref().is_some_and(|l| l.starts_with("/login?return=%2Fauthorize")), "{:?}", r.location);
    let r =
        call(&a, "GET", &format!("{}&max_age=600", authorize_uri("hub", &challenge)), Some(&cookie), None, "").await;
    assert!(r.location.as_deref().is_some_and(|l| l.contains("code=")), "{:?}", r.location);
    let again = sign_in(&a, &mut key).await;
    let new_cookie = again.cookie.clone().expect("a new session");
    let r = call(&a, "GET", &fresh, Some(&new_cookie), None, "").await;
    let code2 = code_of(r.location.as_deref().expect("a code after signing in again"));
    let t2 = exchange(&a, &code2, &verifier).await;
    let claims2 = crate::keys::verify(&a.keys.jwks(), t2.body["id_token"].as_str().unwrap()).unwrap();
    assert!(claims2["auth_time"].as_i64().unwrap() >= auth_time, "{claims2}");
    // And the control plane heard about each passkey use (for changes to people).
    assert!(
        seen.lock().unwrap().events.iter().filter(|e| e.as_str() == "passkey p_a").count() >= 2,
        "{:?}",
        seen.lock().unwrap().events
    );
    // A code works once.
    assert_eq!(exchange(&a, &code, &verifier).await.status, StatusCode::BAD_REQUEST);
    // Userinfo with the access token.
    let token = t.body["access_token"].as_str().unwrap().to_string();
    let req = Request::builder()
        .uri("/userinfo")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let u = web::router(a.clone()).oneshot(req).await.unwrap();
    assert_eq!(u.status(), StatusCode::OK);

    // The policy doesn't allow `sign_in` on the vault: no code at all.
    let r = call(&a, "GET", &authorize_uri("vault", &challenge), Some(&cookie), None, "").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text);
    assert!(r.text.contains("don&#39;t have access") || r.text.contains("don't have access"), "{}", r.text);
    assert!(r.text.contains("no rule allows it") && r.text.contains("ask one of its admins"), "{}", r.text);
    assert!(!r.text.contains("your person"), "the line for agents isn't shown to people: {}", r.text);

    // A wrong verifier, and no PKCE at all, get nothing.
    let r = call(&a, "GET", &authorize_uri("hub", &challenge), Some(&cookie), None, "").await;
    let code = code_of(r.location.as_deref().unwrap());
    assert_eq!(
        exchange(&a, &code, "the-wrong-verifier-but-long-enough-to-look-plausible-0000").await.status,
        StatusCode::BAD_REQUEST
    );
    let no_pkce = "/authorize?response_type=code&client_id=hub&redirect_uri=https%3A%2F%2Fhub.example.com%2Fcb&scope=openid&state=xyz";
    let r = call(&a, "GET", no_pkce, Some(&cookie), None, "").await;
    assert!(r.location.as_deref().unwrap().contains("error=invalid_request"), "{:?}", r.location);
    // An unregistered return address is never redirected to.
    let evil = authorize_uri("hub", &challenge).replace("hub.example.com", "evil.example.com");
    let r = call(&a, "GET", &evil, Some(&cookie), None, "").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.location.is_none());

    // Not signed in: sent to the sign-in page, which comes back here.
    let r = call(&a, "GET", &authorize_uri("hub", &challenge), None, None, "").await;
    assert!(r.location.as_deref().unwrap().starts_with("/login?return=%2Fauthorize"), "{:?}", r.location);
    // And signing in with the passkey works without a username.
    let s = sign_in(&a, &mut key).await;
    assert_eq!(s.status, StatusCode::OK, "{}", s.text);
    assert!(s.cookie.is_some());

    let events = seen.lock().unwrap().events.clone();
    assert!(events.contains(&"passkey_added -".to_string()), "{events:?}");
    assert!(events.contains(&"signed_in service:hub".to_string()), "{events:?}");
    assert!(events.contains(&"refused service:vault".to_string()), "{events:?}");
}

/// An app that sends its approver keys with its sign-in: the page shows their fingerprints, worked out here, beside
/// "They match: …" and "They don't match", and that one passkey adds the device and enrols its key, so the token
/// response carries the key, active, with no step-up page after.
#[tokio::test]
async fn a_device_signing_in_with_its_approver_keys_is_enrolled_by_that_one_passkey() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut a = app(dir.path(), &control);
    let aud = crate::workload::Audience { name: "openbao-workload".into(), lifetime_secs: 300 };
    Arc::get_mut(&mut a).unwrap().workload = Some(crate::workload::Workload::open(dir.path(), vec![aud]).unwrap());
    let mut key = SoftPasskey::new(true);
    let cookie = register(&a, &mut key).await;
    let (verifier, challenge) = pkce();
    let enc = |k: &str| form_urlencoded::byte_serialize(k.as_bytes()).collect::<String>();
    let base = authorize_uri("hub", &challenge)
        .replace("client_id=hub", "client_id=phone")
        .replace("https%3A%2F%2Fhub.example.com%2Fcb", "ai.fleetlayer.app%3A%2Fsignin");
    let uri = format!(
        "{base}&fleetlayer_approver_sign={}&fleetlayer_approver_read={}",
        enc(ENROL_KEYS[0].0),
        enc(ENROL_KEYS[0].1)
    );
    let print = |k: &str| {
        fleetlayer_secrets::workload::approver_fingerprint(
            &base64::engine::general_purpose::STANDARD.decode(k).unwrap(),
        )
    };
    let r = call(&a, "GET", &uri, Some(&cookie), None, "").await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.location);
    assert!(r.text.contains(&print(ENROL_KEYS[0].0)) && r.text.contains(&print(ENROL_KEYS[0].1)), "{}", r.text);
    assert!(r.text.contains("They match: add this device with your passkey"), "{}", r.text);
    assert!(r.text.contains("ai.fleetlayer.app:/signin?error=access_denied"), "They don't match: {}", r.text);
    // Saying no shows its own panel before the app gets the answer.
    assert!(r.text.contains("<h1>Not added</h1>"), "the panel after They don't match: {}", r.text);

    // Only one key, a key that isn't one, or keys for a service that isn't an app on a device: refused.
    for bad in [
        format!("{base}&fleetlayer_approver_sign={}", enc(ENROL_KEYS[0].0)),
        format!("{base}&fleetlayer_approver_sign=AAAA&fleetlayer_approver_read={}", enc(ENROL_KEYS[0].1)),
        format!(
            "{}&fleetlayer_approver_sign={}&fleetlayer_approver_read={}",
            authorize_uri("hub", &challenge),
            enc(ENROL_KEYS[0].0),
            enc(ENROL_KEYS[0].1)
        ),
    ] {
        let r = call(&a, "GET", &bad, Some(&cookie), None, "").await;
        assert!(r.location.as_deref().is_some_and(|l| l.contains("error=invalid_request")), "{bad}: {:?}", r.location);
    }

    // The page's one passkey, then the code, then the token: the device and its key, enrolled and pinned.
    let made_up = format!("{uri}&fleetlayer_confirm={}", "0".repeat(64));
    let tapped = passkey_for(&a, &mut key, Some(&cookie), &made_up, true).await;
    assert_eq!(tapped.status, StatusCode::OK, "{}", tapped.text);
    let uri_yes = tapped.body["redirect"].as_str().unwrap().to_string();
    let r = call(&a, "GET", &uri_yes, Some(&cookie), None, "").await;
    let location = r.location.clone().expect("a redirect to the app");
    // Other keys than the page showed are asked about again.
    let swapped = uri_yes.replace(&enc(ENROL_KEYS[0].0), &enc(ENROL_KEYS[1].0));
    let r = call(&a, "GET", &swapped, Some(&cookie), None, "").await;
    assert!(r.location.is_none() && r.text.contains(&print(ENROL_KEYS[1].0)), "{:?}", r.location);
    let req = Request::builder()
        .method("POST")
        .uri("/token")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(format!(
            "grant_type=authorization_code&client_id=phone&code={}&redirect_uri=ai.fleetlayer.app%3A%2Fsignin&code_verifier={verifier}&device_label=Sam%27s+Mac",
            code_of(&location)
        )))
        .unwrap();
    let resp = web::router(a.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let t: Value = serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!(t["fleetlayer_device_token"], "fld_for-the-phone");
    // sc-9087: the device is registered with the session that said yes, the one its ID token names.
    let claims: Value = serde_json::from_slice(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(t["id_token"].as_str().unwrap().split('.').nth(1).unwrap())
            .unwrap(),
    )
    .unwrap();
    let sid = claims["sid"].as_str().unwrap().to_string();
    assert_eq!(sid.len(), 32);
    assert!(seen.lock().unwrap().events.contains(&format!("device_sid {sid}")), "{:?}", seen.lock().unwrap().events);
    assert_eq!(t["fleetlayer_approver"]["id"], "apk_9", "{t}");
    assert_eq!(t["fleetlayer_approver"]["request"], "ap_enrol");
    assert_eq!(t["fleetlayer_approver"]["active"], true);
    assert_eq!(t["fleetlayer_approver"]["fleet"]["id"], "t_acme");
    let events = seen.lock().unwrap().events.clone();
    assert!(events.iter().any(|e| e == "stepup_call \"t_acme\" \"p_a\" \"ap_enrol\""), "{events:?}");
    let w = a.workload.as_ref().unwrap();
    assert!(w.can_pin_approver("apk_9", "t_acme", ENROL_KEYS[1].0).await.is_err(), "pinned to the key shown");
}

#[tokio::test]
async fn an_app_on_a_device_signs_in_with_a_fresh_passkey_and_gets_its_device_token() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let a = app(dir.path(), &control);
    let mut key = SoftPasskey::new(true);
    let cookie = register(&a, &mut key).await;
    let (verifier, challenge) = pkce();
    let uri = authorize_uri("hub", &challenge)
        .replace("client_id=hub", "client_id=phone")
        .replace("https%3A%2F%2Fhub.example.com%2Fcb", "ai.fleetlayer.app%3A%2Fsignin");
    // Signed in already: a page that asks, saying who as, and no code yet. Any app can open this address, so nothing
    // is handed over until the person says yes.
    let r = call(&a, "GET", &uri, Some(&cookie), None, "").await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.location);
    assert!(r.location.is_none() && r.text.contains("Add this device?"), "{}", r.text);
    assert!(r.text.contains("Signed in as <b>"), "says who: {}", r.text);
    assert!(r.text.contains("<b>Fleetlayer &lt;app&gt;</b> on this device"), "names the app, escaped: {}", r.text);
    assert!(r.text.contains("/logout?return=%2Fauthorize"), "and how to use another account: {}", r.text);
    assert!(r.text.contains("{device: true}") && !r.text.contains("fleetlayer_confirm"), "{}", r.text);
    let made_up = format!("{uri}&fleetlayer_confirm={}", "0".repeat(64));
    let r = call(&a, "GET", &made_up, Some(&cookie), None, "").await;
    assert!(
        r.location.is_none() && r.text.contains("Add this device?"),
        "a yes nobody gave gets no code: {:?}",
        r.location
    );
    // An ordinary sign-in going back to this address isn't a yes: only the device page's own passkey is.
    let plain = passkey_for(&a, &mut key, Some(&cookie), &uri, false).await;
    assert_eq!(plain.body["redirect"], uri.as_str(), "{}", plain.text);
    // The page's one passkey: the same session (verified now), back to the address with the yes, then a code.
    let tapped = passkey_for(&a, &mut key, Some(&cookie), &made_up, true).await;
    assert_eq!(tapped.status, StatusCode::OK, "{}", tapped.text);
    assert!(tapped.cookie.is_none(), "signing in again as the same person keeps the session: {:?}", tapped.cookie);
    let uri_yes = tapped.body["redirect"].as_str().unwrap().to_string();
    assert!(uri_yes.starts_with(&uri) && uri_yes.matches("fleetlayer_confirm=").count() == 1, "{uri_yes}");
    assert!(!uri_yes.contains(&"0".repeat(64)), "the made-up yes is dropped: {uri_yes}");
    let r = call(&a, "GET", &uri_yes, Some(&cookie), None, "").await;
    let location = r.location.clone().expect("a redirect to the app");
    assert!(location.starts_with("ai.fleetlayer.app:/signin?code="), "{location}");
    // The yes is for this request only: another device client, return address or tenant is asked again.
    for other in [
        uri_yes.replace("client_id=phone", "client_id=tablet"),
        uri_yes.replace("ai.fleetlayer.app%3A%2Fsignin", "ai.fleetlayer.app%3A%2Fother"),
        format!("{uri_yes}&tenant=acme"),
    ] {
        let r = call(&a, "GET", &other, Some(&cookie), None, "").await;
        assert!(r.location.is_none() && r.text.contains("Add this device?"), "{other}: {:?}", r.location);
    }
    let form = |code: &str, extra: &str| {
        format!(
            "grant_type=authorization_code&client_id=phone&code={code}&redirect_uri=ai.fleetlayer.app%3A%2Fsignin&code_verifier={verifier}{extra}"
        )
    };
    let public = |body: String| {
        let a = a.clone();
        async move {
            let req = Request::builder()
                .method("POST")
                .uri("/token")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap();
            let resp = web::router(a).oneshot(req).await.unwrap();
            let status = resp.status();
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
            (status, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
        }
    };
    let (status, t) = public(form(&code_of(&location), "&device_label=Sam%27s+iPhone")).await;
    assert_eq!(status, StatusCode::OK, "{t}");
    assert_eq!(t["fleetlayer_device_token"], "fld_for-the-phone");
    assert_eq!(t["fleetlayer_device_id"], "dev_1");
    assert!(seen.lock().unwrap().events.contains(&"device p_a t_acme Sam's iPhone".to_string()));
    // The code works once, and the phone's code is no other service's.
    assert_eq!(public(form(&code_of(&location), "")).await.0, StatusCode::BAD_REQUEST);
    let r = call(&a, "GET", &uri_yes, Some(&cookie), None, "").await;
    let as_hub = exchange(&a, &code_of(r.location.as_deref().unwrap()), &verifier).await;
    assert_eq!(as_hub.status, StatusCode::BAD_REQUEST, "{}", as_hub.text);
    // Another service's token response never carries one.
    let r = call(&a, "GET", &authorize_uri("hub", &challenge), Some(&cookie), None, "").await;
    let t = exchange(&a, &code_of(r.location.as_deref().unwrap()), &verifier).await;
    assert!(t.body.get("fleetlayer_device_token").is_none(), "{}", t.text);
    // Any later passkey in the session makes an earlier yes stale.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    assert_eq!(sign_in_with(&a, &mut key, Some(&cookie)).await.status, StatusCode::OK);
    let r = call(&a, "GET", &uri_yes, Some(&cookie), None, "").await;
    assert!(r.location.is_none() && r.text.contains("Add this device?"), "{:?}", r.location);
    // A yes with a passkey from two minutes ago isn't enough, whatever max_age the app asks for: the page asks again.
    {
        let mut sessions = a.store.sessions.lock().await;
        for s in sessions.sessions.values_mut() {
            s.verified_at -= 120_000;
        }
    }
    for stale in [uri_yes.clone(), format!("{uri_yes}&max_age=86400")] {
        let r = call(&a, "GET", &stale, Some(&cookie), None, "").await;
        assert!(r.location.is_none() && r.text.contains("Add this device?"), "{:?}", r.location);
    }
    // A yes belongs to the session that gave it: a new session is asked again.
    let again = sign_in(&a, &mut key).await.cookie.expect("a new session");
    let r = call(&a, "GET", &uri_yes, Some(&again), None, "").await;
    assert!(r.location.is_none() && r.text.contains("Add this device?"), "{:?}", r.location);
    // Not signed in: one page, one passkey, and back to the app. That passkey signs them in and is their yes.
    let r = call(&a, "GET", &uri, None, None, "").await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.location);
    assert!(r.text.contains("Signing in adds <b>Fleetlayer &lt;app&gt;</b> on this device"), "{}", r.text);
    assert!(!r.text.contains("Signed in as"), "{}", r.text);
    let fresh = passkey_for(&a, &mut key, None, &uri, true).await;
    let new_cookie = fresh.cookie.clone().expect("a session");
    let r = call(&a, "GET", fresh.body["redirect"].as_str().unwrap(), Some(&new_cookie), None, "").await;
    let code = code_of(r.location.as_deref().expect("a code at once"));
    // The wrong verifier gets no device.
    let wrong = form(&code, "").replace(&verifier, "the-wrong-verifier-but-long-enough-to-look-plausible-0000");
    assert_eq!(public(wrong).await.0, StatusCode::BAD_REQUEST);
    let devices = seen.lock().unwrap().events.iter().filter(|e| e.starts_with("device ")).count();
    assert_eq!(devices, 1);
    // Signing out from the page comes back to it, signed out.
    let r = call(
        &a,
        "GET",
        &format!("/logout?return={}", form_urlencoded::byte_serialize(uri.as_bytes()).collect::<String>()),
        Some(&new_cookie),
        None,
        "",
    )
    .await;
    assert_eq!(r.location.as_deref(), Some(uri.as_str()));
    // Signed in through another provider (no passkey of their own here): asked to sign in with a passkey, which
    // starts a session of their own and is the yes.
    {
        let mut sessions = a.store.sessions.lock().await;
        for s in sessions.sessions.values_mut() {
            s.via_tenant = Some("t_acme".into());
        }
    }
    let r = call(&a, "GET", &uri, Some(&again), None, "").await;
    assert!(r.text.contains("Signing in adds <b>Fleetlayer &lt;app&gt;</b>"), "{}", r.text);
    let tapped = passkey_for(&a, &mut key, Some(&again), &uri, true).await;
    let own = tapped.cookie.clone().expect("a session of their own, not the provider's");
    assert_ne!(own, again);
    let r = call(&a, "GET", tapped.body["redirect"].as_str().unwrap(), Some(&own), None, "").await;
    assert!(
        r.location.as_deref().is_some_and(|l| l.starts_with("ai.fleetlayer.app:/signin?code=")),
        "{:?}",
        r.location
    );
}

#[tokio::test]
async fn an_app_the_policy_refuses_says_so_before_asking_for_a_passkey() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let a = app(dir.path(), &control);
    let mut key = SoftPasskey::new(true);
    let cookie = register(&a, &mut key).await;
    let (_, challenge) = pkce();
    let uri = authorize_uri("hub", &challenge)
        .replace("client_id=hub", "client_id=kiosk")
        .replace("https%3A%2F%2Fhub.example.com%2Fcb", "ai.fleetlayer.app%3A%2Fsignin");
    // Signed in (just after an invite): the policy doesn't let them use this app, so no passkey is asked for.
    let r = call(&a, "GET", &uri, Some(&cookie), None, "").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text);
    assert!(r.text.contains("No access") && !r.text.contains("Add this device?"), "{}", r.text);
    assert!(r.text.contains("<b>kiosk</b> in Acme"), "{}", r.text);
    assert!(!r.text.contains("report it to your person"), "{}", r.text);
    // Signed out, there's nobody to check yet: the passkey signs them in, and the check comes after.
    let r = call(&a, "GET", &uri, None, None, "").await;
    assert!(r.text.contains("Sign in with a passkey"), "{}", r.text);
}

#[tokio::test]
async fn someone_who_has_just_joined_is_told_to_get_the_phone_app() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let a = app(dir.path(), &control);
    let mut key = SoftPasskey::new(true);
    let cookie = register(&a, &mut key).await;
    let r = call(&a, "GET", "/", Some(&cookie), None, "").await;
    assert!(r.text.contains("Next: the Fleetlayer app."), "{}", r.text);
    assert!(r.text.contains("<b class=\"address\">control.example.com</b>"), "the address to type: {}", r.text);
    assert!(r.text.contains("https://apps.apple.com/app/fleetlayer/"), "{}", r.text);
    assert!(r.text.contains("https://play.google.com/store/apps/details?id=ai.fleetlayer.app"), "{}", r.text);
    let link = "ai.fleetlayer.mobile:/connect?fleet=https%3A%2F%2Fcontrol.example.com";
    assert!(r.text.contains(&format!("href=\"{link}\"")), "opens the app on this fleet: {}", r.text);
    assert!(r.text.contains("<svg class=\"qr\""), "and a QR code of it: {}", r.text);
}

#[tokio::test]
async fn through_the_relay_the_link_carries_the_pin_and_without_one_the_page_offers_no_link() {
    let seen = Arc::new(Mutex::new(Seen { relay: Some(Some("p".repeat(43))), ..Seen::default() }));
    let control = control_plane(seen.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let a = app(dir.path(), &control);
    let mut key = SoftPasskey::new(true);
    let cookie = register(&a, &mut key).await;
    let r = call(&a, "GET", "/", Some(&cookie), None, "").await;
    assert!(r.text.contains("Next: the Fleetlayer app."), "{}", r.text);
    let link =
        format!("ai.fleetlayer.mobile:/connect?fleet=https%3A%2F%2Fcontrol.example.com&amp;pin={}", "p".repeat(43));
    assert!(r.text.contains(&format!("href=\"{link}\"")), "the link carries the pin: {}", r.text);
    assert!(r.text.contains("<svg class=\"qr\""), "and a QR code of it: {}", r.text);
    assert!(!r.text.contains("connecting the fleet with Tailscale"), "{}", r.text);
    // A relay that reports no pin: no link the app couldn't check.
    seen.lock().unwrap().relay = Some(None);
    let r = call(&a, "GET", "/", Some(&cookie), None, "").await;
    assert!(r.text.contains("connecting the fleet with Tailscale"), "{}", r.text);
    assert!(r.text.contains("Use your browser for now: <a href=\"https://dashboard.example.com\">"), "{}", r.text);
    for gone in ["mobile:/connect", "<svg class=\"qr\"", "class=\"address\"", "control.example.com"] {
        assert!(!r.text.contains(gone), "{gone}: {}", r.text);
    }
    // An address under the hosted relay is the relay's even when /healthz says otherwise.
    let s = web::Settings {
        issuer: ORIGIN.into(),
        origin: Url::parse(ORIGIN).unwrap(),
        passkey_domain: "example.com".into(),
        passkeys_fixed: false,
        previous_issuers: vec![],
        forward: None,
        stepup_return_origins: vec![],
        dashboard: None,
        fleet: Some("https://k7m2qx4fpa.fleetlayer.link".into()),
        trusted_proxies: 0,
        clients: vec![web::Client {
            name: "phone".into(),
            redirect_uris: vec![PHONE_RETURN.into()],
            secret: None,
            post_logout_redirect_uris: vec![],
            backchannel_logout_uri: None,
            device: true,
            label: None,
        }],
    };
    let next = crate::phone_next::phone_app_next(&s, Some(&crate::control::Reach::Direct));
    assert!(next.contains("connecting the fleet with Tailscale") && !next.contains("mobile:/connect"), "{next}");
    // A control plane that doesn't say how phones reach it: no address to type, no link.
    seen.lock().unwrap().healthz_plain = true;
    let r = call(&a, "GET", "/", Some(&cookie), None, "").await;
    assert!(r.text.contains("whoever invited you") && !r.text.contains("mobile:/connect"), "{}", r.text);
}

#[tokio::test]
async fn an_invite_names_the_place_only_when_someone_named_it() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let a = app(dir.path(), &control);
    let named = call(&a, "GET", "/invite?code=good-invite", None, None, "").await;
    assert!(named.text.contains("Join Acme"), "{}", named.text);
    let plain = call(&a, "GET", "/invite?code=plain-invite", None, None, "").await;
    assert!(plain.text.contains("You&#39;re invited") && !plain.text.contains("Join Default"), "{}", plain.text);
    assert!(!plain.text.contains("masha"), "the handle is the admins' word, not hers: {}", plain.text);
}

#[tokio::test]
async fn a_return_address_stays_on_this_site() {
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let dir = tempfile::tempdir().unwrap();
    let a = app(dir.path(), &control);
    for bad in ["//x", "/\\x", "/\t/x", "/\n/x", "/ /x", "https:x", "x"] {
        assert_eq!(web::safe_return(Some(bad)), "/", "{bad:?}");
    }
    assert_eq!(web::safe_return(Some("/authorize?a=b")), "/authorize?a=b");
    // Signing out goes back only to a device's sign-in, never elsewhere: a tab or newline is dropped by browsers.
    for bad in ["//x", "/%5Cx", "/%09/x", "/%0a/x", "/%0d%0aSet-Cookie:%20a=b", "https:x", "/dashboard"] {
        let r = call(&a, "GET", &format!("/logout?return={bad}"), None, None, "").await;
        assert_eq!(r.status, StatusCode::OK, "{bad}: {:?}", r.location);
        assert!(r.location.is_none() && r.text.contains("Signed out"), "{bad}: {:?}", r.location);
    }
    let r = call(&a, "GET", "/logout?return=%2Fauthorize%3Fclient_id%3Dphone", None, None, "").await;
    assert_eq!(r.location.as_deref(), Some("/authorize?client_id=phone"));
    // Nor does a passkey's return.
    let mut key = SoftPasskey::new(true);
    register(&a, &mut key).await;
    let r = passkey_for(&a, &mut key, None, "/\t/evil.example", true).await;
    assert_eq!(r.body["redirect"], "/", "{}", r.text);
}

#[tokio::test]
async fn moving_the_folder_keeps_passkeys_tokens_and_sessions() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen).await;
    let first = tempfile::tempdir().unwrap();
    let a = app(first.path(), &control);
    let mut key = SoftPasskey::new(true);
    let cookie = register(&a, &mut key).await;
    let (verifier, challenge) = pkce();
    let r = call(&a, "GET", &authorize_uri("hub", &challenge), Some(&cookie), None, "").await;
    let t = exchange(&a, &code_of(r.location.as_deref().unwrap()), &verifier).await;
    let id_token = t.body["id_token"].as_str().unwrap().to_string();

    // Stop, copy the folder, start elsewhere.
    let second = tempfile::tempdir().unwrap();
    for f in ["people.json", "sessions.json", "keys/signing.pem", "keys/state.json"] {
        std::fs::create_dir_all(second.path().join("keys")).unwrap();
        std::fs::copy(first.path().join(f), second.path().join(f)).unwrap();
    }
    drop(a);
    let b = app(second.path(), &control);
    // A token issued before the move still verifies against the new instance's keys.
    assert!(crate::keys::verify(&b.keys.jwks(), &id_token).is_ok());
    // The browser stays signed in, and the passkey still signs in.
    let r = call(&b, "GET", &authorize_uri("hub", &challenge), Some(&cookie), None, "").await;
    assert!(r.status.is_redirection(), "{}", r.text);
    let s = sign_in(&b, &mut key).await;
    assert_eq!(s.status, StatusCode::OK, "{}", s.text);
}

#[tokio::test]
async fn discovery_names_the_endpoints_and_requires_pkce() {
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let dir = tempfile::tempdir().unwrap();
    let a = app(dir.path(), &control);
    let d = call(&a, "GET", "/.well-known/openid-configuration", None, None, "").await;
    assert_eq!(d.body["issuer"], ORIGIN);
    assert_eq!(d.body["code_challenge_methods_supported"], json!(["S256"]));
    assert_eq!(d.body["jwks_uri"], format!("{ORIGIN}/jwks"));
    let h = call(&a, "GET", "/healthz", None, None, "").await;
    assert_eq!(h.status, StatusCode::OK, "{}", h.text);
}

#[tokio::test]
async fn the_pages_fonts_are_served_and_allowed() {
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let dir = tempfile::tempdir().unwrap();
    let a = app(dir.path(), &control);
    let req = Request::builder().uri("/_/fonts/inter.woff2").body(Body::empty()).unwrap();
    let resp = web::router(a.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()[header::CONTENT_TYPE], "font/woff2");
    assert!(resp.headers()[header::CACHE_CONTROL].to_str().unwrap().contains("max-age"));
    assert_eq!(call(&a, "GET", "/_/fonts/../signin.key", None, None, "").await.status, StatusCode::NOT_FOUND);
    assert_eq!(call(&a, "GET", "/_/fonts/other.woff2", None, None, "").await.status, StatusCode::NOT_FOUND);
    // The sign-in page asks for them, and its policy lets it load them.
    let req = Request::builder().uri("/login").body(Body::empty()).unwrap();
    let resp = web::router(a.clone()).oneshot(req).await.unwrap();
    assert!(resp.headers()["content-security-policy"].to_str().unwrap().contains("font-src 'self'"));
    assert_eq!(resp.headers()["referrer-policy"], "no-referrer");
    let page = call(&a, "GET", "/login", None, None, "").await;
    assert!(page.text.contains(r#"url("/_/fonts/inter.woff2")"#), "{}", page.text);
}

#[tokio::test]
async fn people_are_managed_on_the_dashboard_and_the_signed_in_page_links_there() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let a = app(dir.path(), &control);
    let mut key = SoftPasskey::new(true);
    let cookie = register(&a, &mut key).await;
    // An admin is pointed at the dashboard's People page; sign-in keeps no admin pages of its own.
    let r = call(&a, "GET", "/", Some(&cookie), None, "").await;
    assert!(r.text.contains(r#"href="https://dashboard.example.com/people">Manage people"#), "{}", r.text);
    let r = call(&a, "GET", "/admin", Some(&cookie), None, "").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn on_plain_http_localhost_the_cookie_isnt_secure_and_everywhere_else_it_is() {
    // WebKit treats http://*.localhost as a secure context but drops Secure cookies there (homeserver's Mac test).
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let dir = tempfile::tempdir().unwrap();
    let https = app(dir.path(), &control);
    let set = |a: &Arc<web::App>| a.session_cookie_header("v", 60);
    let h = set(&https);
    assert!(h.starts_with("__Host-fleetlayer-signin=v;") && h.contains("; Secure"), "{h}");
    let local_dir = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(local_dir.path()).unwrap();
    let keys = crate::keys::Keys::load_or_make(local_dir.path()).unwrap();
    let settings = web::Settings {
        issuer: "http://signin.localhost:7680".into(),
        origin: Url::parse("http://signin.localhost:7680").unwrap(),
        passkey_domain: "signin.localhost".into(),
        passkeys_fixed: true,
        previous_issuers: vec![],
        forward: None,
        stepup_return_origins: vec![],
        dashboard: None,
        fleet: None,
        trusted_proxies: 0,
        clients: vec![],
    };
    let local = Arc::new(web::App::new(settings, store, keys, crate::control::Control::new(&control, "t")).unwrap());
    let h = set(&local);
    assert!(h.starts_with("fleetlayer-signin=v;") && !h.contains("Secure"), "{h}");
    assert!(h.contains("HttpOnly") && h.contains("SameSite=Lax"));
}

/// The sign-in service with one upstream: an OIDC provider standing in for Acme's Google Workspace.
async fn with_upstream(
    dir: &std::path::Path,
    control: &str,
    join: bool,
) -> (Arc<web::App>, Arc<fleetlayer_oidc::testing::FakeIssuer>) {
    let f = fleetlayer_oidc::testing::FakeIssuer::start_for("fleetlayer").await;
    let store = crate::store::Store::open(dir).unwrap();
    let keys = crate::keys::Keys::load_or_make(dir).unwrap();
    let settings = web::Settings {
        issuer: ORIGIN.into(),
        origin: Url::parse(ORIGIN).unwrap(),
        passkey_domain: "example.com".into(),
        passkeys_fixed: false,
        previous_issuers: vec![],
        forward: None,
        stepup_return_origins: vec![],
        dashboard: None,
        fleet: None,
        trusted_proxies: 0,
        clients: vec![web::Client {
            name: "hub".into(),
            redirect_uris: vec!["https://hub.example.com/cb".into()],
            secret: Some("s3cret".into()),
            post_logout_redirect_uris: vec![],
            backchannel_logout_uri: None,
            device: false,
            label: None,
        }],
    };
    let oidc = fleetlayer_oidc::Oidc::with_redirect(
        &f.url,
        "fleetlayer",
        "up-secret",
        &format!("{ORIGIN}/upstream/acme-google/callback"),
        ORIGIN,
    )
    .unwrap();
    let up = crate::upstream::Upstream {
        name: "acme-google".into(),
        label: "Google".into(),
        domain: Some("acme.example".into()),
        hd: true,
        tenant: "acme".into(),
        join,
        oidc,
        teams: None,
    };
    let control = crate::control::Control::new(control, "fls_test");
    (Arc::new(web::App::with_upstreams(settings, store, keys, control, vec![up]).unwrap()), f)
}

/// Through the upstream: start, the provider answers with `claims` (given the nonce), back to the callback.
async fn via_upstream(
    a: &Arc<web::App>,
    f: &fleetlayer_oidc::testing::FakeIssuer,
    claims: impl Fn(&str) -> Value,
) -> Resp {
    use fleetlayer_oidc::testing::{good, param};
    let r = call(a, "GET", "/upstream/acme-google/start?return=%2Fadmin", None, None, "").await;
    let to = r.location.expect("off to the provider");
    assert_eq!(param(&to, "code_challenge_method"), "S256");
    assert_eq!(param(&to, "redirect_uri"), format!("{ORIGIN}/upstream/acme-google/callback"));
    // Google puts email, email_verified and hd in the ID token only when email is asked for (sc-8281).
    assert_eq!(param(&to, "scope"), "openid email profile");
    let state = param(&to, "state");
    *f.token.lock().unwrap() = Some(good(f, claims(&param(&to, "nonce"))));
    call(
        a,
        "GET",
        &format!("/upstream/acme-google/callback?code=c&state={state}"),
        Some(&format!("fleetlayer-upstream={state}")),
        None,
        "",
    )
    .await
}

fn workspace_claims(f: &fleetlayer_oidc::testing::FakeIssuer, nonce: &str) -> Value {
    let now = jiff::Timestamp::now().as_second();
    json!({"iss": f.url, "aud": "fleetlayer", "sub": "google-123", "exp": now + 600, "iat": now, "nonce": nonce,
        "hd": "acme.example", "email": "sam@acme.example", "email_verified": true, "name": "Sam"})
}

#[tokio::test]
async fn a_workspace_account_joins_once_and_signs_in_by_its_subject_after() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let (a, f) = with_upstream(dir.path(), &control, true).await;
    let page = call(&a, "GET", "/login", None, None, "").await;
    assert!(page.text.contains("Continue with Google"), "{}", page.text);

    let r = via_upstream(&a, &f, |n| workspace_claims(&f, n)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert!(r.text.contains("http-equiv=\"refresh\"") && r.text.contains("/admin"));
    let cookie = r.cookie.clone().expect("signed in");
    {
        let people = a.store.people.lock().await;
        let link = &people.people["p_a"].links[0];
        assert_eq!(
            (link.upstream.as_str(), link.sub.as_str(), link.iss.as_str()),
            ("acme-google", "google-123", f.url.as_str())
        );
    }
    // The hub signs them in, for Acme, with the email Google verified.
    let (verifier, challenge) = pkce();
    let r2 = call(&a, "GET", &with_email(&authorize_uri("hub", &challenge)), Some(&cookie), None, "").await;
    assert!(r2.status.is_redirection(), "{}", r2.text);
    let t = exchange(&a, &code_of(r2.location.as_deref().unwrap()), &verifier).await;
    let id = crate::keys::verify(&a.keys.jwks(), t.body["id_token"].as_str().unwrap()).unwrap();
    assert_eq!((&id["email"], &id["email_verified"]), (&json!("sam@acme.example"), &json!(true)));
    // Again: by the subject, without joining again.
    let r = via_upstream(&a, &f, |n| workspace_claims(&f, n)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let events = seen.lock().unwrap().events.clone();
    assert_eq!(events.iter().filter(|e| e.starts_with("upstream_linked")).count(), 1, "{events:?}");
}

#[tokio::test]
async fn a_workspace_account_outside_the_domain_or_unverified_is_refused() {
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let dir = tempfile::tempdir().unwrap();
    let (a, f) = with_upstream(dir.path(), &control, true).await;
    let r = via_upstream(&a, &f, |n| {
        let mut c = workspace_claims(&f, n);
        c["hd"] = json!("other.example");
        c
    })
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.text.contains("isn&#39;t in acme.example") || r.text.contains("isn't in acme.example"), "{}", r.text);
    let r = via_upstream(&a, &f, |n| {
        let mut c = workspace_claims(&f, n);
        c["email_verified"] = json!(false);
        c
    })
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // A personal Gmail with no hd at all.
    let r = via_upstream(&a, &f, |n| {
        let mut c = workspace_claims(&f, n);
        c.as_object_mut().unwrap().remove("hd");
        c
    })
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(a.store.people.lock().await.people.is_empty(), "nothing linked");
}

/// A Workspace upstream asks Google's chooser for that domain's accounts and always shows it; an OIDC upstream doesn't.
#[tokio::test]
async fn a_workspace_upstream_hints_its_domain_to_googles_account_chooser() {
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let dir = tempfile::tempdir().unwrap();
    let (a, _f) = with_upstream(dir.path(), &control, true).await;
    let pairs = |a: &Arc<web::App>| {
        let a = a.clone();
        async move {
            let r = call(&a, "GET", "/upstream/acme-google/start?return=%2F", None, None, "").await;
            let to = Url::parse(&r.location.expect("off to the provider")).unwrap();
            to.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect::<std::collections::HashMap<_, _>>()
        }
    };
    let q = pairs(&a).await;
    assert_eq!(q.get("hd").map(String::as_str), Some("acme.example"), "{q:?}");
    assert_eq!(q.get("prompt").map(String::as_str), Some("select_account"), "{q:?}");
    assert!(q.contains_key("state") && q.contains_key("code_challenge"), "the provider's own parameters stay: {q:?}");
    let a = {
        let mut a = Arc::try_unwrap(a).ok().expect("one owner");
        a.upstreams[0].hd = false;
        Arc::new(a)
    };
    let q = pairs(&a).await;
    assert!(!q.contains_key("hd") && !q.contains_key("prompt"), "{q:?}");
}

/// A refused upstream sign-in is logged with the upstream and the reason, and nothing from the token: the line is made
/// from those two alone (tested as text, since capturing a log in parallel tests is unreliable).
#[test]
fn a_refused_upstream_sign_in_is_logged_with_its_reason() {
    assert_eq!(
        crate::upstream::refusal_line("acme-google", "this account isn't in acme.example"),
        "refused a sign-in through acme-google: this account isn't in acme.example"
    );
}

#[tokio::test]
async fn without_join_an_unlinked_account_needs_an_invite() {
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let dir = tempfile::tempdir().unwrap();
    let (a, f) = with_upstream(dir.path(), &control, false).await;
    let r = via_upstream(&a, &f, |n| workspace_claims(&f, n)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.text.contains("Ask an admin for an invite"), "{}", r.text);
    // With the invite: "Join with Google" redeems it and links the account.
    let page = call(&a, "GET", "/invite?code=good-invite", None, None, "").await;
    assert!(page.text.contains("Join with Google"), "{}", page.text);
    use fleetlayer_oidc::testing::{good, param};
    let r = call(&a, "GET", "/upstream/acme-google/start?return=%2F&invite=good-invite", None, None, "").await;
    let to = r.location.unwrap();
    let state = param(&to, "state");
    *f.token.lock().unwrap() = Some(good(&f, workspace_claims(&f, &param(&to, "nonce"))));
    let r = call(
        &a,
        "GET",
        &format!("/upstream/acme-google/callback?code=c&state={state}"),
        Some(&format!("fleetlayer-upstream={state}")),
        None,
        "",
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(a.store.people.lock().await.people["p_a"].links.len(), 1);
}

#[tokio::test]
async fn an_upstream_signs_in_for_its_own_tenant_only() {
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let dir = tempfile::tempdir().unwrap();
    let (a, f) = with_upstream(dir.path(), &control, true).await;
    // Someone in Acme and Home signs in with Acme's Google.
    let r = via_upstream(&a, &f, |n| {
        let mut c = workspace_claims(&f, n);
        c["email"] = json!("two@acme.example");
        c["sub"] = json!("google-two");
        c
    })
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let cookie = r.cookie.unwrap();
    let (_, challenge) = pkce();
    // Acme: yes, and no chooser (Home isn't offered).
    let r = call(&a, "GET", &authorize_uri("hub", &challenge), Some(&cookie), None, "").await;
    assert!(r.status.is_redirection(), "{} {}", r.status, r.text);
    // Home: asked to sign in with a passkey instead.
    let r =
        call(&a, "GET", &format!("{}&tenant=home", authorize_uri("hub", &challenge)), Some(&cookie), None, "").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text);
    assert!(r.text.contains("Sign in with your passkey"), "{}", r.text);
}

#[test]
fn join_without_a_domain_must_be_said_outright() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("token"), "fls_x").unwrap();
    std::fs::write(dir.path().join("up"), "secret").unwrap();
    let config = |join: &str| {
        serde_json::from_value::<crate::Config>(json!({
            "dir": dir.path().join("state"), "issuer": "https://signin.example.com",
            "control_plane": "http://127.0.0.1:1", "token_file": dir.path().join("token"), "listen": "127.0.0.1:0",
            "upstreams": [{"name": "gitlab", "kind": "oidc", "issuer": "https://gitlab.com", "tenant": "acme",
                "client_id": "x", "client_secret_file": dir.path().join("up"), "join": serde_json::from_str::<Value>(join).unwrap()}],
        }))
        .unwrap()
    };
    let e = crate::build(config(r#"{"role": "member"}"#), dir.path()).err().expect("refused").to_string();
    assert!(e.contains("anyone on the internet") && e.contains("anyone_it_vouches_for"), "{e}");
    assert!(crate::build(config(r#"{"role": "member", "anyone_it_vouches_for": true}"#), dir.path()).is_ok());
    assert!(crate::build(config(r#"{"role": "admin", "anyone_it_vouches_for": true}"#), dir.path()).is_err());
}

#[tokio::test]
async fn an_oidc_upstream_with_a_domain_checks_the_verified_email_without_hd() {
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let dir = tempfile::tempdir().unwrap();
    let (a, f) = with_upstream(dir.path(), &control, true).await;
    // The same upstream as an OIDC provider: no hd claim to check, only the verified email's domain.
    let a = {
        let mut a = Arc::try_unwrap(a).ok().expect("one owner");
        a.upstreams[0].hd = false;
        Arc::new(a)
    };
    let without_hd = |n: &str| {
        let mut c = workspace_claims(&f, n);
        c.as_object_mut().unwrap().remove("hd");
        c
    };
    assert_eq!(via_upstream(&a, &f, without_hd).await.status, StatusCode::OK);
    let elsewhere = |n: &str| {
        let mut c = without_hd(n);
        c["email"] = json!("sam@gmail.com");
        c["sub"] = json!("other");
        c
    };
    assert_eq!(via_upstream(&a, &f, elsewhere).await.status, StatusCode::FORBIDDEN);
}

/// A service's back-channel logout endpoint: keeps each logout token, and answers 503 while `up` is false.
struct Receiver {
    url: String,
    up: Arc<std::sync::atomic::AtomicBool>,
    tokens: Arc<Mutex<Vec<String>>>,
}

async fn receiver() -> Receiver {
    use std::sync::atomic::{AtomicBool, Ordering};
    let up = Arc::new(AtomicBool::new(true));
    let tokens = Arc::new(Mutex::new(vec![]));
    let (u, t) = (up.clone(), tokens.clone());
    let router = axum::Router::new().route(
        "/backchannel",
        axum::routing::post(move |axum::Form(f): axum::Form<std::collections::HashMap<String, String>>| {
            let (u, t) = (u.clone(), t.clone());
            async move {
                if !u.load(Ordering::SeqCst) {
                    return StatusCode::SERVICE_UNAVAILABLE;
                }
                t.lock().unwrap().push(f["logout_token"].clone());
                StatusCode::OK
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    Receiver { url: format!("http://{addr}/backchannel"), up, tokens }
}

/// Signed in to the hub: its ID token's claims and its access token.
async fn signed_in_to_hub(a: &Arc<web::App>, cookie: &str) -> (Value, String) {
    let (verifier, challenge) = pkce();
    let r = call(a, "GET", &authorize_uri("hub", &challenge), Some(cookie), None, "").await;
    let t = exchange(a, &code_of(r.location.as_deref().unwrap()), &verifier).await;
    assert_eq!(t.status, StatusCode::OK, "{}", t.text);
    let claims = crate::keys::verify(&a.keys.jwks(), t.body["id_token"].as_str().unwrap()).unwrap();
    (claims, t.body["access_token"].as_str().unwrap().to_string())
}

fn header_of(token: &str) -> Value {
    serde_json::from_slice(&B64.decode(token.split('.').next().unwrap()).unwrap()).unwrap()
}

#[tokio::test]
async fn signing_out_sends_a_logout_token_to_each_service_the_session_signed_in_to() {
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let rx = receiver().await;
    let dir = tempfile::tempdir().unwrap();
    let a = app_with(dir.path(), &control, Some(rx.url.clone()));
    let cookie = register(&a, &mut SoftPasskey::new(true)).await;
    let (id, _) = signed_in_to_hub(&a, &cookie).await;
    let sid = id["sid"].as_str().expect("the ID token names the session").to_string();

    let r = call(&a, "POST", "/logout", Some(&cookie), None, "").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(a.store.logouts.lock().await.logouts.len(), 1, "one service signed in, one logout");
    a.deliver_logouts().await;
    let tokens = rx.tokens.lock().unwrap().clone();
    assert_eq!(tokens.len(), 1);
    assert_eq!(header_of(&tokens[0])["typ"], "logout+jwt");
    let c = crate::keys::verify(&a.keys.jwks(), &tokens[0]).unwrap();
    assert_eq!((c["iss"].as_str(), c["aud"].as_str(), c["sub"].as_str()), (Some(ORIGIN), Some("hub"), Some("p_a")));
    assert_eq!(c["sid"], sid);
    assert!(c["events"][crate::logout::EVENT].is_object());
    assert!(c.get("nonce").is_none() && c["jti"].is_string());
    assert!(a.store.logouts.lock().await.logouts.is_empty(), "delivered, so gone");
    assert!(a.problems().await.is_empty());
}

#[tokio::test]
async fn a_logout_a_service_misses_waits_on_disk_is_retried_and_is_a_problem_after_an_hour() {
    use std::sync::atomic::Ordering;
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let rx = receiver().await;
    let dir = tempfile::tempdir().unwrap();
    let a = app_with(dir.path(), &control, Some(rx.url.clone()));
    let cookie = register(&a, &mut SoftPasskey::new(true)).await;
    signed_in_to_hub(&a, &cookie).await;

    rx.up.store(false, Ordering::SeqCst);
    call(&a, "POST", "/logout", Some(&cookie), None, "").await;
    a.deliver_logouts().await;
    {
        let out = a.store.logouts.lock().await;
        let l = &out.logouts[0];
        assert_eq!(l.attempts, 1);
        assert!(l.next_at > crate::store::now_ms(), "backs off");
        assert!(l.last_error.as_deref().unwrap().contains("503"), "{:?}", l.last_error);
    }
    // Not due yet: not sent again.
    a.deliver_logouts().await;
    assert_eq!(a.store.logouts.lock().await.logouts[0].attempts, 1);
    // It survives a restart.
    drop(a);
    let a = app_with(dir.path(), &control, Some(rx.url.clone()));
    assert_eq!(a.store.logouts.lock().await.logouts.len(), 1);

    // Undelivered for over an hour: a problem.
    a.store.logouts.lock().await.logouts[0].queued_at -= 2 * crate::logout::LATE_MS;
    let problems = a.problems().await;
    assert!(problems.iter().any(|p| p.contains("not delivered for more than an hour")), "{problems:?}");

    // The service is back: delivered on the next try, and the problem clears.
    rx.up.store(true, Ordering::SeqCst);
    a.store.logouts.lock().await.logouts[0].next_at = 0;
    a.deliver_logouts().await;
    assert_eq!(rx.tokens.lock().unwrap().len(), 1);
    assert!(a.problems().await.is_empty());
}

#[tokio::test]
async fn a_logout_is_dropped_once_its_session_would_have_expired() {
    use std::sync::atomic::Ordering;
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let rx = receiver().await;
    let dir = tempfile::tempdir().unwrap();
    let a = app_with(dir.path(), &control, Some(rx.url.clone()));
    let cookie = register(&a, &mut SoftPasskey::new(true)).await;
    signed_in_to_hub(&a, &cookie).await;
    rx.up.store(false, Ordering::SeqCst);
    call(&a, "POST", "/logout", Some(&cookie), None, "").await;
    a.store.logouts.lock().await.logouts[0].give_up_at = crate::store::now_ms() - 1;
    a.deliver_logouts().await;
    assert!(a.store.logouts.lock().await.logouts.is_empty());
    assert!(rx.tokens.lock().unwrap().is_empty());
}

#[tokio::test]
async fn signing_out_everywhere_ends_every_session_its_access_tokens_and_tells_the_services() {
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let rx = receiver().await;
    let dir = tempfile::tempdir().unwrap();
    let a = app_with(dir.path(), &control, Some(rx.url.clone()));
    let mut key = SoftPasskey::new(true);
    let laptop = register(&a, &mut key).await;
    let phone = sign_in(&a, &mut key).await.cookie.expect("a second session");
    let (_, access) = signed_in_to_hub(&a, &laptop).await;

    let r = call(&a, "POST", "/logout/everywhere", Some(&phone), None, "").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert!(a.store.sessions.lock().await.sessions.is_empty(), "both browsers signed out");
    let (_, challenge) = pkce();
    let r = call(&a, "GET", &authorize_uri("hub", &challenge), Some(&laptop), None, "").await;
    assert!(r.location.as_deref().unwrap().starts_with("/login"), "{:?}", r.location);
    let req = Request::builder()
        .uri("/userinfo")
        .header(header::AUTHORIZATION, format!("Bearer {access}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(web::router(a.clone()).oneshot(req).await.unwrap().status(), StatusCode::UNAUTHORIZED);
    a.deliver_logouts().await;
    assert_eq!(rx.tokens.lock().unwrap().len(), 1, "the hub, which the laptop signed in to");
}

#[tokio::test]
async fn the_signout_command_signs_someone_out_everywhere_from_the_command_line() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let a = app(dir.path(), &control);
    let mut key = SoftPasskey::new(true);
    register(&a, &mut key).await;
    crate::logout::revoke(dir.path(), "p_a", crate::store::now_ms()).unwrap();
    a.apply_revocations().await.unwrap();
    assert!(a.store.sessions.lock().await.sessions.is_empty());
    // Their devices too, at the control plane.
    let devices =
        |s: &Arc<Mutex<Seen>>| s.lock().unwrap().events.iter().filter(|e| *e == "devices_signed_out p_a").count();
    assert_eq!(devices(&seen), 1);
    // Signing in again afterwards works, and the revocation doesn't end the new session.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let s = sign_in(&a, &mut key).await;
    assert_eq!(s.status, StatusCode::OK);
    a.apply_revocations().await.unwrap();
    assert_eq!(a.store.sessions.lock().await.sessions.len(), 1);
    // Read again every few seconds, the revocation isn't sent to the control plane again.
    assert_eq!(devices(&seen), 1);
}

/// A code given just before signing out everywhere gives nothing afterwards (it would have brought a device that
/// outlives the sign-out), and the sign-out names the sessions it ended, so devices added from them go whenever they
/// were added (sc-9587).
#[tokio::test]
async fn a_code_from_before_signing_out_everywhere_gives_nothing() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let a = app(dir.path(), &control);
    let mut key = SoftPasskey::new(true);
    let cookie = register(&a, &mut key).await;
    let (verifier, challenge) = pkce();
    let r = call(&a, "GET", &authorize_uri("hub", &challenge), Some(&cookie), None, "").await;
    let code = code_of(r.location.as_deref().expect("a code"));
    let sid = crate::logout::sid(a.store.sessions.lock().await.sessions.keys().next().unwrap());
    a.sign_out_everywhere("p_a", crate::store::now_ms()).await.unwrap();
    assert_eq!(exchange(&a, &code, &verifier).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(seen.lock().unwrap().sids_signed_out, vec![sid]);
}

#[tokio::test]
async fn signing_out_everywhere_signs_out_the_devices_once_the_control_plane_answers() {
    let seen = Arc::new(Mutex::new(Seen { devices_down: true, ..Default::default() }));
    let control = control_plane(seen.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let a = app(dir.path(), &control);
    let mut key = SoftPasskey::new(true);
    register(&a, &mut key).await;
    a.sign_out_everywhere("p_a", crate::store::now_ms()).await.unwrap();
    {
        let out = a.store.logouts.lock().await;
        assert_eq!(out.devices.len(), 1, "kept for a retry");
        assert_eq!(out.devices[0].attempts, 1);
        assert!(out.devices[0].last_error.as_deref().is_some_and(|e| e.contains("503")), "{:?}", out.devices[0]);
    }
    // Kept on disk: a restart still sends it.
    let saved: crate::logout::Outbox =
        serde_json::from_slice(&std::fs::read(dir.path().join("logouts.json")).unwrap()).unwrap();
    assert_eq!(saved.devices.len(), 1);
    // A retry before it's due sends nothing; once due, it goes, and leaves the outbox.
    seen.lock().unwrap().devices_down = false;
    a.deliver_logouts().await;
    assert!(!seen.lock().unwrap().events.iter().any(|e| e == "devices_signed_out p_a"));
    a.store.logouts.lock().await.devices[0].next_at = 0;
    a.deliver_logouts().await;
    assert!(seen.lock().unwrap().events.iter().any(|e| e == "devices_signed_out p_a"));
    let out = a.store.logouts.lock().await;
    assert!(out.devices.is_empty());
    assert!(out.devices_sent.contains_key("p_a"));
}

#[tokio::test]
async fn a_previous_address_serves_the_jwks_and_sends_everything_else_to_the_issuer_only() {
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let dir = tempfile::tempdir().unwrap();
    let mut a = Arc::try_unwrap(app(dir.path(), &control)).ok().unwrap();
    a.settings.previous_issuers = vec!["signin.old.example".into()];
    let a = Arc::new(a);
    let at = |host: &'static str, method: &'static str, uri: &'static str| {
        let req = Request::builder().method(method).uri(uri).header(header::HOST, host).body(Body::empty()).unwrap();
        let r = web::router(a.clone());
        async move { r.oneshot(req).await.unwrap() }
    };
    let r = at("signin.old.example", "GET", "/.well-known/openid-configuration").await;
    assert_eq!(r.status(), StatusCode::PERMANENT_REDIRECT);
    assert_eq!(r.headers()[header::LOCATION], format!("{ORIGIN}/.well-known/openid-configuration"));
    let r = at("signin.old.example", "GET", "/jwks").await;
    assert_eq!(r.status(), StatusCode::OK, "tokens issued there still verify");
    let r = at("SIGNIN.OLD.EXAMPLE", "GET", "/authorize?client_id=hub&x=1").await;
    assert_eq!(r.headers()[header::LOCATION], format!("{ORIGIN}/authorize?client_id=hub&x=1"));
    // Never to anywhere the request names.
    let r = at("signin.old.example", "GET", "//evil.example/x").await;
    assert!(r.headers()[header::LOCATION].to_str().unwrap().starts_with(&format!("{ORIGIN}/")));
    // The issuer's own address is served as usual.
    let r = at("signin.example.com", "GET", "/.well-known/openid-configuration").await;
    assert_eq!(r.status(), StatusCode::OK);
}

/// An app with forward-auth for `grafana.example.com` (the policy's `service:hub`, allowed) and `vault.example.com`
/// (`service:vault`, refused).
fn forward_app(dir: &std::path::Path, control: &str) -> Arc<web::App> {
    let mut a = Arc::try_unwrap(app(dir, control)).ok().unwrap();
    let host = |h: &str, s: &str| crate::forward::Host { host: h.into(), service: s.into(), tenant: "acme".into() };
    a.settings.forward = Some(crate::forward::Settings {
        cookie_domain: "example.com".into(),
        hosts: vec![host("grafana.example.com", "hub"), host("vault.example.com", "vault")],
    });
    Arc::new(a)
}

async fn forward_check(a: &Arc<web::App>, headers: &[(&str, &str)]) -> axum::response::Response {
    let mut req = Request::builder().uri("/forward-auth");
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    web::router(a.clone()).oneshot(req.body(Body::empty()).unwrap()).await.unwrap()
}

fn set_cookies(r: &axum::response::Response) -> Vec<String> {
    r.headers().get_all(header::SET_COOKIE).iter().map(|v| v.to_str().unwrap().to_string()).collect()
}

async fn text_of(r: axum::response::Response) -> String {
    String::from_utf8_lossy(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).to_string()
}

#[tokio::test]
async fn forward_auth_lets_in_whom_the_policy_allows_and_sends_others_to_sign_in() {
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let dir = tempfile::tempdir().unwrap();
    let a = forward_app(dir.path(), &control);
    let grafana =
        [("x-forwarded-proto", "https"), ("x-forwarded-host", "grafana.example.com"), ("x-forwarded-uri", "/d/1?x=2")];

    // No cookie: off to sign in, and back to the page after. nginx gets a 401 its config turns into that.
    let r = forward_check(&a, &grafana).await;
    assert_eq!(r.status(), StatusCode::SEE_OTHER);
    let to = r.headers()[header::LOCATION].to_str().unwrap().to_string();
    assert_eq!(to, format!("{ORIGIN}/forward/start?rd=https%3A%2F%2Fgrafana.example.com%2Fd%2F1%3Fx%3D2"));
    let r = forward_check(&a, &[("x-original-url", "https://grafana.example.com/d/1")]).await;
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    // A host that isn't set up: refused.
    let r = forward_check(&a, &[("x-forwarded-host", "other.example.com")]).await;
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    // Not signed in at /forward/start: to the sign-in page first, which comes back.
    let start = "/forward/start?rd=https%3A%2F%2Fgrafana.example.com%2Fd%2F1%3Fx%3D2";
    let r = call(&a, "GET", start, None, None, "").await;
    assert!(r.location.as_deref().unwrap().starts_with("/login?return=%2Fforward%2Fstart"), "{:?}", r.location);
    // Signed in: the cookie, on the shared domain, and on to the page.
    let session = register(&a, &mut SoftPasskey::new(true)).await;
    let req = Request::builder().uri(start).header(header::COOKIE, &session).body(Body::empty()).unwrap();
    let r = web::router(a.clone()).oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let set = set_cookies(&r).into_iter().find(|c| c.starts_with("__Secure-fleetlayer-fwd=")).expect("the cookie");
    assert!(set.contains("Domain=example.com") && set.contains("HttpOnly") && set.contains("Secure"), "{set}");
    assert!(text_of(r).await.contains("https://grafana.example.com/d/1?x=2"));
    let fwd = set.split(';').next().unwrap().to_string();

    // With it: in, with who they are.
    let mut with = grafana.to_vec();
    with.push(("cookie", fwd.as_str()));
    let r = forward_check(&a, &with).await;
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(r.headers()["x-fleetlayer-person"], "a");
    assert_eq!(r.headers()["x-forwarded-user"], "a");
    assert_eq!(r.headers()["x-fleetlayer-tenant"], "acme");
    assert_eq!(r.headers()["x-fleetlayer-teams"], "engineering");

    // The vault isn't theirs: 403, saying only that, with no rule names.
    let r = forward_check(&a, &[("x-forwarded-host", "vault.example.com"), ("cookie", fwd.as_str())]).await;
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    assert_eq!(text_of(r).await.trim(), "You're not allowed to use vault.");
    let req = Request::builder()
        .uri("/forward/start?rd=https%3A%2F%2Fvault.example.com%2F")
        .header(header::COOKIE, &session)
        .body(Body::empty())
        .unwrap();
    assert_eq!(web::router(a.clone()).oneshot(req).await.unwrap().status(), StatusCode::FORBIDDEN);

    // Signing out ends it at once, decisions included, and clears the cookie.
    assert!(a.forward_cache.len().await > 0);
    let req =
        Request::builder().method("POST").uri("/logout").header(header::COOKIE, &session).body(Body::empty()).unwrap();
    let r = web::router(a.clone()).oneshot(req).await.unwrap();
    assert!(set_cookies(&r).iter().any(|c| c.starts_with("__Secure-fleetlayer-fwd=;") && c.contains("Max-Age=0")));
    assert_eq!(a.forward_cache.len().await, 0);
    let r = forward_check(&a, &with).await;
    assert_eq!(r.status(), StatusCode::SEE_OTHER, "the cookie no longer works");
}

#[tokio::test]
async fn forward_auth_only_returns_to_a_configured_host() {
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let dir = tempfile::tempdir().unwrap();
    let a = forward_app(dir.path(), &control);
    let f = a.settings.forward.as_ref().unwrap();
    assert!(crate::forward::safe_rd(&a, f, "https://grafana.example.com/d/1?x=2").is_some());
    assert!(crate::forward::safe_rd(&a, f, "HTTPS://Grafana.Example.com/").is_some());
    for bad in [
        "https://evil.example.org/",
        "https://grafana.example.com.evil.org/",
        "https://evilgrafana.example.com/",
        "https://user@grafana.example.com/",
        "https://grafana.example.com@evil.org/",
        "https://evil.org\\@grafana.example.com/",
        "https://evil.org#@grafana.example.com/",
        "//grafana.example.com/",
        "/grafana.example.com/",
        "http://grafana.example.com/",
        "https://grafana.example.com:444/",
        "javascript:alert(1)",
        "https:/\\grafana.example.com/",
        "https://grafana.example.com\t/",
    ] {
        assert!(crate::forward::safe_rd(&a, f, bad).is_none(), "{bad}");
    }
    let session = register(&a, &mut SoftPasskey::new(true)).await;
    let req = Request::builder()
        .uri("/forward/start?rd=https%3A%2F%2Fevil.example.org%2F")
        .header(header::COOKIE, &session)
        .body(Body::empty())
        .unwrap();
    let r = web::router(a.clone()).oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    assert!(r.headers().get(header::LOCATION).is_none() && set_cookies(&r).iter().all(|c| !c.contains("fwd")));
}

#[tokio::test]
async fn signing_out_everywhere_ends_forward_auth_too() {
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let dir = tempfile::tempdir().unwrap();
    let a = forward_app(dir.path(), &control);
    let session = register(&a, &mut SoftPasskey::new(true)).await;
    let req = Request::builder()
        .uri("/forward/start?rd=https%3A%2F%2Fgrafana.example.com%2F")
        .header(header::COOKIE, &session)
        .body(Body::empty())
        .unwrap();
    let r = web::router(a.clone()).oneshot(req).await.unwrap();
    let fwd = set_cookies(&r).into_iter().find(|c| c.starts_with("__Secure-fleetlayer-fwd=")).unwrap();
    let fwd = fwd.split(';').next().unwrap().to_string();
    let with = [("x-forwarded-host", "grafana.example.com"), ("cookie", fwd.as_str())];
    assert_eq!(forward_check(&a, &with).await.status(), StatusCode::OK);
    crate::logout::revoke(dir.path(), "p_a", crate::store::now_ms()).unwrap();
    a.apply_revocations().await.unwrap();
    assert_eq!(a.forward_cache.len().await, 0);
    assert_eq!(forward_check(&a, &with).await.status(), StatusCode::SEE_OTHER);
}

// ---------------------------------------------------------------- upstream groups to teams (step 4b)

/// The upstream app, with `teams` on its upstream.
fn with_teams(a: Arc<web::App>, teams: crate::teams::Teams) -> Arc<web::App> {
    let mut a = Arc::try_unwrap(a).ok().unwrap();
    a.upstreams[0].teams = Some(teams);
    Arc::new(a)
}

fn synced(seen: &Arc<Mutex<Seen>>) -> Vec<String> {
    seen.lock().unwrap().events.iter().filter(|e| e.starts_with("teams_sync")).cloned().collect()
}

async fn age_reads(a: &web::App, by_ms: i64) {
    let mut people = a.store.people.lock().await;
    for c in people.people.values_mut() {
        for l in &mut c.links {
            l.teams_read_at = l.teams_read_at.map(|t| t - by_ms);
        }
    }
}

#[tokio::test]
async fn an_oidc_providers_groups_claim_maps_to_teams_and_lapses_without_a_sign_in() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let (a, f) = with_upstream(dir.path(), &control, true).await;
    let a = with_teams(
        a,
        crate::teams::Teams {
            source: crate::teams::Source::Claim("groups".into()),
            map: [("engineering-group".to_string(), vec!["engineering".to_string()])].into(),
            grace_ms: 0,
            expire_ms: 30 * 86_400_000,
        },
    );
    let r = via_upstream(&a, &f, |n| {
        let mut c = workspace_claims(&f, n);
        c["groups"] = json!(["Engineering-Group", "unmapped"]);
        c
    })
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(synced(&seen), ["teams_sync p_a acme-google engineering"], "only mapped groups, before the session");

    // The daily pass leaves them alone while the last sign-in is recent, and drops them after 30 days without one.
    a.resync_teams(true).await;
    assert_eq!(synced(&seen).len(), 1);
    age_reads(&a, 31 * 86_400_000).await;
    a.resync_teams(true).await;
    assert_eq!(synced(&seen).last().unwrap(), "teams_sync p_a acme-google ");
}

/// A stand-in for Google: the token endpoint and the Directory API, for accounts set in `accounts`
/// (`active:<group>,<group>`, `suspended`, `gone`, or `error`).
struct FakeGoogle {
    url: String,
    accounts: Arc<Mutex<std::collections::HashMap<String, String>>>,
    queries: Arc<Mutex<Vec<String>>>,
}

async fn fake_google() -> FakeGoogle {
    use axum::extract::{Path, Query, RawQuery};
    use axum::routing::{get, post};
    let accounts: Arc<Mutex<std::collections::HashMap<String, String>>> = Arc::default();
    let queries: Arc<Mutex<Vec<String>>> = Arc::default();
    let (a1, a2, q) = (accounts.clone(), accounts.clone(), queries.clone());
    let router = axum::Router::new()
        .route(
            "/token",
            post(|axum::Form(f): axum::Form<std::collections::HashMap<String, String>>| async move {
                assert_eq!(f["grant_type"], "urn:ietf:params:oauth:grant-type:jwt-bearer");
                assert_eq!(f["assertion"].split('.').count(), 3);
                axum::Json(json!({"access_token": "at", "expires_in": 3600}))
            }),
        )
        .route(
            "/users/{id}",
            get(move |Path(id): Path<String>| {
                let a = a1.clone();
                async move {
                    match a.lock().unwrap().get(&id).map(String::as_str).unwrap_or("gone") {
                        "error" => (StatusCode::FORBIDDEN, axum::Json(json!({"error": {"message": "not authorized"}}))),
                        "gone" => (StatusCode::NOT_FOUND, axum::Json(json!({}))),
                        "suspended" => (StatusCode::OK, axum::Json(json!({"suspended": true}))),
                        _ => (StatusCode::OK, axum::Json(json!({"suspended": false}))),
                    }
                }
            }),
        )
        .route(
            "/groups",
            get(move |Query(p): Query<std::collections::HashMap<String, String>>, RawQuery(raw): RawQuery| {
                let (a, q) = (a2.clone(), q.clone());
                async move {
                    q.lock().unwrap().push(raw.unwrap_or_default());
                    let state = a.lock().unwrap().get(&p["userKey"]).cloned().unwrap_or_default();
                    let groups: Vec<Value> = state
                        .strip_prefix("active:")
                        .unwrap_or("")
                        .split(',')
                        .filter(|g| !g.is_empty())
                        .map(|g| json!({"email": g}))
                        .collect();
                    axum::Json(json!({"groups": groups}))
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    FakeGoogle { url: format!("http://{addr}"), accounts, queries }
}

fn google_teams(g: &FakeGoogle) -> crate::teams::Teams {
    use rsa::pkcs8::{EncodePrivateKey, LineEnding};
    let key = rsa::PrivateKey::new(&mut crypto_common::getrandom::SysRng, 2048).unwrap();
    let pem = key.to_pkcs8_pem(LineEnding::LF).unwrap();
    let dir = crate::google::Directory::new("sa@example.iam", &pem, &format!("{}/token", g.url), None, &g.url).unwrap();
    crate::teams::Teams {
        source: crate::teams::Source::Google(Box::new(dir)),
        map: [("eng@acme.example".to_string(), vec!["engineering".to_string()])].into(),
        grace_ms: 24 * 3_600_000,
        expire_ms: 0,
    }
}

#[tokio::test]
async fn workspace_groups_map_to_teams_at_sign_in_and_every_day_and_a_suspended_account_is_signed_out() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let g = fake_google().await;
    let dir = tempfile::tempdir().unwrap();
    let (a, f) = with_upstream(dir.path(), &control, true).await;
    let a = with_teams(a, google_teams(&g));
    // eng@ maps (case aside); other@ maps to nothing.
    g.accounts.lock().unwrap().insert("google-123".into(), "active:Eng@acme.example,other@acme.example".into());
    let r = via_upstream(&a, &f, |n| workspace_claims(&f, n)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(synced(&seen), ["teams_sync p_a acme-google engineering"]);
    assert_eq!(
        g.queries.lock().unwrap()[0],
        "userKey=google-123&maxResults=200",
        "direct groups only: no nesting asked for"
    );
    assert!(a.problems().await.iter().all(|p| !p.contains("groups")));

    // Out of the group: the daily read drops the team without a sign-in.
    g.accounts.lock().unwrap().insert("google-123".into(), "active:other@acme.example".into());
    a.resync_teams(true).await;
    assert_eq!(synced(&seen).last().unwrap(), "teams_sync p_a acme-google ");

    // Suspended: teams gone and signed out everywhere.
    assert_eq!(a.store.sessions.lock().await.sessions.len(), 1);
    g.accounts.lock().unwrap().insert("google-123".into(), "suspended".into());
    a.resync_teams(true).await;
    assert_eq!(synced(&seen).last().unwrap(), "teams_sync p_a acme-google ");
    assert!(a.store.sessions.lock().await.sessions.is_empty(), "signed out");
    assert!(seen.lock().unwrap().events.iter().any(|e| e.starts_with("signed_out")));
}

#[tokio::test]
async fn when_google_cant_be_read_teams_last_a_grace_period_and_it_becomes_a_problem_after_an_hour() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let g = fake_google().await;
    let dir = tempfile::tempdir().unwrap();
    let (a, f) = with_upstream(dir.path(), &control, true).await;
    let a = with_teams(a, google_teams(&g));
    g.accounts.lock().unwrap().insert("google-123".into(), "active:eng@acme.example".into());
    via_upstream(&a, &f, |n| workspace_claims(&f, n)).await;
    assert_eq!(synced(&seen).len(), 1);

    // Google refuses: within the grace period, nothing changes.
    g.accounts.lock().unwrap().insert("google-123".into(), "error".into());
    a.resync_teams(true).await;
    assert_eq!(synced(&seen).len(), 1, "kept for now");
    assert!(a.problems().await.iter().all(|p| !p.contains("groups")), "not yet an hour");
    // Failing for over an hour: a problem.
    a.teams_tracker.states.lock().await.get_mut("acme-google").unwrap().failing_since =
        Some(crate::store::now_ms() - 2 * 3_600_000);
    let problems = a.problems().await;
    assert!(problems.iter().any(|p| p.contains("reading acme-google's groups has failed")), "{problems:?}");
    // Past the grace period: the upstream's teams go until a read works.
    age_reads(&a, 25 * 3_600_000).await;
    a.resync_teams(true).await;
    assert_eq!(synced(&seen).last().unwrap(), "teams_sync p_a acme-google ");
    // It works again: back, and the problem clears.
    g.accounts.lock().unwrap().insert("google-123".into(), "active:eng@acme.example".into());
    a.resync_teams(true).await;
    assert_eq!(synced(&seen).last().unwrap(), "teams_sync p_a acme-google engineering");
    assert!(a.problems().await.iter().all(|p| !p.contains("groups")));
}

#[test]
fn group_settings_are_checked_at_start() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("token"), "fls_x").unwrap();
    std::fs::write(dir.path().join("up"), "secret").unwrap();
    let build = |up: Value| {
        let mut u =
            json!({"name": "up", "tenant": "acme", "client_id": "x", "client_secret_file": dir.path().join("up")});
        u.as_object_mut().unwrap().extend(up.as_object().unwrap().clone());
        let cfg = serde_json::from_value::<crate::Config>(json!({
            "dir": dir.path().join("state"), "issuer": "https://signin.example.com",
            "control_plane": "http://127.0.0.1:1", "token_file": dir.path().join("token"), "listen": "127.0.0.1:0",
            "upstreams": [u],
        }))
        .unwrap();
        crate::build(cfg, dir.path()).err().map(|e| e.to_string())
    };
    let oidc = json!({"kind": "oidc", "issuer": "https://idp.example.com"});
    let with = |base: &Value, extra: Value| {
        let mut b = base.clone();
        b.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        b
    };
    assert_eq!(
        build(with(&oidc, json!({"map": {"Engineering": "engineering", "Leads": ["engineering", "leads"]}}))),
        None
    );
    assert!(build(with(&oidc, json!({"map": {"Eng": "Not A Team"}}))).unwrap().contains("isn't a team name"));
    assert!(build(with(&oidc, json!({"teams_claim": "roles"}))).unwrap().contains("set map"));
    let google = json!({"kind": "google", "domain": "acme.example"});
    assert!(build(with(&google, json!({"map": {"eng@acme.example": "engineering"}}))).unwrap().contains("teams:"));
    let missing =
        build(with(&google, json!({"teams": {"service_account_file": dir.path().join("nope.json"), "map": {}}})));
    assert!(missing.unwrap().contains("nope.json"));
}

#[tokio::test]
async fn the_email_scope_gives_a_verified_email_only_when_asked_and_only_one_someone_vouched_for() {
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let dir = tempfile::tempdir().unwrap();
    let a = app(dir.path(), &control);
    let cookie = register(&a, &mut SoftPasskey::new(true)).await;
    let sign_in = |scope_email: bool| {
        let (a, cookie) = (a.clone(), cookie.clone());
        async move {
            let (verifier, challenge) = pkce();
            let mut uri = authorize_uri("hub", &challenge);
            if scope_email {
                uri = with_email(&uri);
            }
            let r = call(&a, "GET", &uri, Some(&cookie), None, "").await;
            let t = exchange(&a, &code_of(r.location.as_deref().unwrap()), &verifier).await;
            assert_eq!(t.status, StatusCode::OK, "{}", t.text);
            let id = crate::keys::verify(&a.keys.jwks(), t.body["id_token"].as_str().unwrap()).unwrap();
            let req = Request::builder()
                .uri("/userinfo")
                .header(header::AUTHORIZATION, format!("Bearer {}", t.body["access_token"].as_str().unwrap()))
                .body(Body::empty())
                .unwrap();
            let info = web::router(a.clone()).oneshot(req).await.unwrap();
            let info: Value =
                serde_json::from_slice(&axum::body::to_bytes(info.into_body(), 1 << 20).await.unwrap()).unwrap();
            (id, info)
        }
    };
    let discovery = call(&a, "GET", "/.well-known/openid-configuration", None, None, "").await;
    assert!(discovery.body["scopes_supported"].as_array().unwrap().contains(&json!("email")));

    // A passkey account with no email: none, even when asked.
    let (id, info) = sign_in(true).await;
    assert!(id.get("email").is_none() && info.get("email").is_none(), "{id} {info}");

    // A provider verified one: given when asked, in the ID token and userinfo, and not otherwise.
    a.store.people.lock().await.people.get_mut("p_a").unwrap().links.push(crate::store::Link {
        upstream: "acme-google".into(),
        iss: "https://accounts.google.com".into(),
        sub: "g-1".into(),
        added_at: 1,
        teams_read_at: None,
        email: Some("a@acme.example".into()),
    });
    let (id, info) = sign_in(true).await;
    assert_eq!((&id["email"], &id["email_verified"]), (&json!("a@acme.example"), &json!(true)));
    assert_eq!((&info["email"], &info["email_verified"]), (&json!("a@acme.example"), &json!(true)));
    let (id, info) = sign_in(false).await;
    assert!(id.get("email").is_none() && info.get("email").is_none(), "not asked for: {id} {info}");

    // One an operator set on the control plane comes first.
    let mut p: crate::control::Person = serde_json::from_value(json!({"id": "p_a", "display_name": "A"})).unwrap();
    p.email = Some("a@home.example".into());
    assert_eq!(a.email(&p).await.as_deref(), Some("a@home.example"));
    p.email = None;
    assert_eq!(a.email(&p).await.as_deref(), Some("a@acme.example"));
}

/// A step-up through the page's endpoints with the software passkey: the finish response.
async fn step_up(a: &Arc<web::App>, cookie: &str, key: &mut SoftPasskey, approval: &str, ret: &str) -> Resp {
    let (user_id, cred_id) = {
        let people = a.store.people.lock().await;
        let k = &people.people["p_a"].passkeys[0];
        (k.user_id, k.passkey.cred_id().clone())
    };
    let page = call(a, "GET", &format!("/stepup?tenant=acme&approval={approval}"), Some(cookie), None, "").await;
    let shown = page.text.split("\"shown\":\"").nth(1).and_then(|s| s.split('"').next()).unwrap_or_default();
    let body = json!({"tenant": "acme", "approval": approval, "return": ret, "shown": shown}).to_string();
    let start = call(a, "POST", "/stepup/start", Some(cookie), Some(Body::from(body)), "application/json").await;
    assert_eq!(start.status, StatusCode::OK, "{}", start.text);
    let mut options = start.body["options"].clone();
    assert_eq!(options["publicKey"]["userVerification"], "required", "a fresh check of the person, not a touch");
    options["publicKey"]["allowCredentials"] =
        json!([{"type": "public-key", "id": B64.encode(AsRef::<[u8]>::as_ref(&cred_id))}]);
    let mut cred =
        key.do_authentication(Url::parse(ORIGIN).unwrap(), serde_json::from_value(options).unwrap()).unwrap();
    cred.response.user_handle = Some(user_id.as_bytes().to_vec());
    let body = json!({"id": start.body["id"], "credential": cred}).to_string();
    call(a, "POST", "/stepup/finish", Some(cookie), Some(Body::from(body)), "application/json").await
}

#[tokio::test]
async fn a_step_up_shows_the_request_checks_a_fresh_passkey_and_tells_the_control_plane() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let a = app(dir.path(), &control);
    let mut key = SoftPasskey::new(true);
    let cookie = register(&a, &mut key).await;

    // Not signed in: sign in first, then back here.
    let r = call(&a, "GET", "/stepup?tenant=acme&approval=ap_1&return=%2Fdone", None, None, "").await;
    let to = r.location.expect("off to sign in");
    assert!(to.starts_with("/login?return=%2Fstepup%3Ftenant%3Dacme%26approval%3Dap_1"), "{to}");

    // The page shows what's being approved, escaped.
    let r = call(&a, "GET", "/stepup?tenant=acme&approval=ap_1", Some(&cookie), None, "").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert!(r.text.contains("window:infra") && r.text.contains("rotate &lt;the&gt; keys"), "{}", r.text);
    assert!(r.text.contains("Acme (t_acme)"), "the fleet, by name and ID: {}", r.text);
    assert!(r.text.contains("<th>For</th><td>1 h 30 min</td>"), "how long it opens for: {}", r.text);
    assert!(r.text.contains("Confirm with your passkey"));
    // A node's ask with an enrolment's key added: refused, never shown as an enrolment.
    let r = call(&a, "GET", "/stepup?tenant=acme&approval=ap_fake_key", Some(&cookie), None, "").await;
    assert_eq!(r.status, StatusCode::BAD_GATEWAY, "{}", r.text);
    assert!(!r.text.contains("harmless") && !r.text.contains("id=\"go\""), "{}", r.text);
    // Decided already, or no such request: no button.
    let r = call(&a, "GET", "/stepup?tenant=acme&approval=ap_done", Some(&cookie), None, "").await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert!(r.text.contains("already approved") && !r.text.contains("id=\"go\""), "{}", r.text);
    let r = call(&a, "GET", "/stepup?tenant=acme&approval=ap_x", Some(&cookie), None, "").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    // The passkey: the control plane hears it, and the browser goes back to an allowed address.
    let r = step_up(&a, &cookie, &mut key, "ap_1", "https://hub.example.com/approvals").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["redirect"], "https://hub.example.com/approvals", "a client's origin is allowed");
    let events = seen.lock().unwrap().events.clone();
    assert!(events.iter().any(|e| e == "stepup_call \"acme\" \"p_a\" \"ap_1\""), "{events:?}");

    // Anywhere else: the "close this tab" page, never an open redirect.
    let r = step_up(&a, &cookie, &mut key, "ap_1", "https://evil.example.net/x").await;
    assert_eq!(r.body["redirect"], "/stepup/done");
    let r = step_up(&a, &cookie, &mut key, "ap_1", "//evil.example.net/x").await;
    assert_eq!(r.body["redirect"], "/stepup/done");

    // The control plane's refusal is shown as it gave it.
    let r = step_up(&a, &cookie, &mut key, "ap_refused", "").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.body["error"], "person:a isn't an admin of acme");

    // Without the session that started it, or with another browser's session: refused.
    let body = json!({"tenant": "acme", "approval": "ap_1"}).to_string();
    let r = call(&a, "POST", "/stepup/start", None, Some(Body::from(body)), "application/json").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    // Without a page's record of what it showed: refused.
    let body = json!({"tenant": "acme", "approval": "ap_1", "shown": "made-up"}).to_string();
    let r = call(&a, "POST", "/stepup/start", Some(&cookie), Some(Body::from(body)), "application/json").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // The request reads differently by the time the passkey is in: nothing is confirmed, and the control plane isn't
    // told.
    let r = step_up(&a, &cookie, &mut key, "ap_shift", "").await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.text);
    let events = seen.lock().unwrap().events.clone();
    assert!(!events.iter().any(|e| e.contains("ap_shift")), "{events:?}");
}

/// An enrolment's step-up page shows the device's fingerprints, worked out here from its keys, and its one passkey
/// button is the person's "they match": the device is enrolled and the key the page showed is pinned, with no second
/// page. "They don't match" needs no passkey, and can't be turned into a yes.
#[tokio::test]
async fn an_enrolment_is_one_passkey_on_the_page_that_shows_its_fingerprints() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut a = app(dir.path(), &control);
    let aud = crate::workload::Audience { name: "openbao-workload".into(), lifetime_secs: 300 };
    Arc::get_mut(&mut a).unwrap().workload = Some(crate::workload::Workload::open(dir.path(), vec![aud]).unwrap());
    let mut key = SoftPasskey::new(true);
    let cookie = register(&a, &mut key).await;
    let print = |k: &str| {
        fleetlayer_secrets::workload::approver_fingerprint(
            &base64::engine::general_purpose::STANDARD.decode(k).unwrap(),
        )
    };
    let r = call(&a, "GET", "/stepup?tenant=acme&approval=ap_enrol", Some(&cookie), None, "").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert!(r.text.contains(&print(ENROL_KEYS[0].0)) && r.text.contains(&print(ENROL_KEYS[0].1)), "{}", r.text);
    assert!(!r.text.contains("made up"), "never the control plane's fingerprints: {}", r.text);
    assert!(r.text.contains("They match: confirm with passkey") && r.text.contains("They don't match"), "{}", r.text);

    // "They don't match" from this page: a no, never a yes.
    let ticket = r.text.split("\"ticket\":\"").nth(1).and_then(|s| s.split('"').next()).unwrap().to_string();
    let post = |matches: bool| {
        let (a, cookie, ticket) = (a.clone(), cookie.clone(), ticket.clone());
        async move {
            let body = json!({"tenant": "acme", "approval": "ap_enrol", "matches": matches, "ticket": ticket});
            call(&a, "POST", "/stepup/match", Some(&cookie), Some(Body::from(body.to_string())), "application/json")
                .await
        }
    };
    assert_eq!(post(true).await.status, StatusCode::BAD_REQUEST, "a yes needs the passkey");
    // The ticket is used up.
    assert_eq!(post(false).await.status, StatusCode::BAD_REQUEST);
    // From a fresh page: refused, with no passkey.
    let r = call(&a, "GET", "/stepup?tenant=acme&approval=ap_enrol", Some(&cookie), None, "").await;
    let ticket = r.text.split("\"ticket\":\"").nth(1).and_then(|s| s.split('"').next()).unwrap().to_string();
    let body = json!({"tenant": "acme", "approval": "ap_enrol", "matches": false, "ticket": ticket});
    let r =
        call(&a, "POST", "/stepup/match", Some(&cookie), Some(Body::from(body.to_string())), "application/json").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["redirect"], "/stepup/refused");
    let w = a.workload.as_ref().unwrap();
    assert!(w.can_pin_approver("apk_9", "t_acme", ENROL_KEYS[1].0).await.is_ok(), "nothing pinned");

    // The passkey: enrolled at once, the key pinned, and back to the app.
    let r = step_up(&a, &cookie, &mut key, "ap_enrol", "ai.fleetlayer.mobile:/stepup").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["redirect"], "ai.fleetlayer.mobile:/stepup", "no second page");
    let w = a.workload.as_ref().unwrap();
    assert!(w.can_pin_approver("apk_9", "t_acme", ENROL_KEYS[0].0).await.is_ok());
    assert!(w.can_pin_approver("apk_9", "t_acme", ENROL_KEYS[1].0).await.is_err(), "pinned to the key shown");
    // Without a return, the sign-in service's own "enrolled" page.
    let r = step_up(&a, &cookie, &mut key, "ap_enrol", "").await;
    assert_eq!(r.body["redirect"], "/stepup/enrolled", "{}", r.text);

    // The same key ID with another key: refused before the control plane hears of it.
    let r = step_up(&a, &cookie, &mut key, "ap_enrol_again", "").await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.text);
    let events = seen.lock().unwrap().events.clone();
    assert!(!events.iter().any(|e| e.contains("ap_enrol_again")), "{events:?}");
}

#[test]
fn step_up_return_origins_are_only_origins() {
    assert_eq!(crate::stepup::origins(&["https://deck.example.com".into()]).unwrap(), ["https://deck.example.com"]);
    assert!(crate::stepup::origins(&["http://deck.example.com".into()]).is_err());
    assert!(crate::stepup::origins(&["https://deck.example.com/approve".into()]).is_err());
}

#[tokio::test]
async fn an_invite_that_cant_be_used_is_refused_before_any_passkey_is_made() {
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let dir = tempfile::tempdir().unwrap();
    let a = app(dir.path(), &control);
    // The page says so at once, with no button to make a passkey.
    let r = call(&a, "GET", "/invite?code=revoked-invite", None, None, "").await;
    assert_eq!(r.status, StatusCode::GONE, "{}", r.text);
    assert!(r.text.contains("revoked") && !r.text.contains("Make my passkey"), "{}", r.text);
    // A good one names the place and the handle.
    let r = call(&a, "GET", "/invite?code=good-invite", None, None, "").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.text.contains("Acme") && r.text.contains("Make my passkey"), "{}", r.text);
    // And the passkey ceremony doesn't start for a bad one.
    let start = post_json(&a, "/passkey/register/start", json!({"code": "revoked-invite", "display_name": "A"})).await;
    assert_eq!(start.status, StatusCode::BAD_REQUEST);
    assert_eq!(start.body["error"], "that invite was revoked: ask for a new one");
    assert!(start.body.get("options").is_none());
}

#[tokio::test]
async fn a_control_plane_that_doesnt_answer_stops_the_passkey_before_it_is_made() {
    // Nothing listens here.
    let dir = tempfile::tempdir().unwrap();
    let a = app(dir.path(), "http://127.0.0.1:9");
    let start = post_json(&a, "/passkey/register/start", json!({"code": "good-invite", "display_name": "A"})).await;
    assert_eq!(start.status, StatusCode::BAD_REQUEST);
    assert!(start.body["error"].as_str().unwrap().contains("nothing was saved"), "{}", start.text);
}

#[tokio::test]
async fn the_clients_reading_names_each_service_and_where_people_open_it_but_no_secret() {
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let dir = tempfile::tempdir().unwrap();
    let a = app(dir.path(), &control);
    let r = crate::clients_reading(&a.settings);
    let reading = &r["readings"][0];
    assert_eq!(reading["kind"], "signin.clients");
    assert_eq!(reading["data"]["issuer"], ORIGIN);
    assert_eq!(reading["data"]["clients"][0], json!({"name": "hub", "address": "https://hub.example.com"}));
    assert!(!r.to_string().contains("s3cret"), "{r}");
}

/// A node asks for workload tokens: refused until an admin confirms its key with a fresh passkey; then each signed,
/// fresh, never-replayed request for a configured audience gets a `workload+jwt` signed with the workload keys (not
/// the ID tokens'), naming the tenant's ID and the node. A node the control plane says was removed can't be pinned.
#[tokio::test]
async fn a_node_gets_workload_tokens_only_after_an_admin_confirms_its_key() {
    use fleetlayer_secrets::workload as wl;
    let dir = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let mut app = app(dir.path(), &control);
    let aud = crate::workload::Audience { name: "openbao-workload".into(), lifetime_secs: 300 };
    Arc::get_mut(&mut app).unwrap().workload = Some(crate::workload::Workload::open(dir.path(), vec![aud]).unwrap());
    let key = wl::NodeKey::load_or_create(&dir.path().join("node-sign-key")).unwrap();
    let now = || crate::store::now_ms() / 1000;
    let signed = |purpose: &str, node: &str, aud: &str, with_key: bool| {
        let req = wl::Request {
            purpose: purpose.into(),
            node: node.into(),
            kid: key.fingerprint(),
            aud: aud.into(),
            iat: now(),
            nonce: wl::nonce(),
            public_key: with_key.then(|| key.public()),
            approval: None,
        };
        let (r, s) = key.sign(&req);
        format!("request={r}&signature={s}")
    };
    let form = |app: &Arc<web::App>, uri: &'static str, body: String| {
        let app = app.clone();
        async move { call(&app, "POST", uri, None, Some(Body::from(body)), "application/x-www-form-urlencoded").await }
    };
    let cookie_for = |value: String| {
        format!(
            "{}={value}",
            if ORIGIN.starts_with("https") { "__Host-fleetlayer-signin" } else { "fleetlayer-signin" }
        )
    };
    // Not confirmed yet.
    let r = form(&app, "/workload/token", signed("token", "agents", "openbao-workload", false)).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text);
    assert!(r.text.contains("fleetlayer identity enrol"));
    // Enrol: a page for a person.
    let r = form(&app, "/workload/enrol", signed("enrol", "agents", "", true)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let url = r.body["confirmUrl"].as_str().unwrap().to_string();
    assert_eq!(r.body["fingerprint"], key.fingerprint());
    let path = url.strip_prefix(ORIGIN).unwrap().to_string();
    let code = path.split("code=").nth(1).unwrap().to_string();
    // Without a passkey just now, it asks for one.
    let page = call(&app, "GET", &path, None, None, "").await;
    assert!(page.text.contains("Sign in to confirm"), "{}", page.text);
    let mut passkey = SoftPasskey::new(true);
    let cookie = register(&app, &mut passkey).await;
    // An admin according to the control plane, but not on this service's own list: refused, told the way in.
    let page = call(&app, "GET", &path, Some(&cookie), None, "").await;
    assert_eq!(page.status, StatusCode::FORBIDDEN, "{}", page.text);
    assert!(page.text.contains("fleetlayer-signin admins add") && page.text.contains("t_acme"), "{}", page.text);
    let health = call(&app, "GET", "/healthz", None, None, "").await;
    assert!(health.text.contains("no admin is listed"), "{}", health.text);
    crate::admins::add(dir.path(), "t_acme", "p_a", "operator").unwrap();
    assert!(!call(&app, "GET", "/healthz", None, None, "").await.text.contains("no admin is listed"));
    let page = call(&app, "GET", &path, Some(&cookie), None, "").await;
    assert!(page.text.contains("agents") && page.text.contains(&key.fingerprint()), "{}", page.text);
    // One tenant: the button doesn't name it.
    assert!(page.text.contains(">Confirm</button>") && !page.text.contains("Confirm for"), "{}", page.text);
    let confirm = |code: String| {
        let (app, cookie) = (app.clone(), cookie.clone());
        async move {
            call(
                &app,
                "POST",
                "/workload/confirm",
                Some(&cookie),
                Some(Body::from(json!({"code": code, "tenant": "t_acme", "owner": "p_nathan"}).to_string())),
                "application/json",
            )
            .await
        }
    };
    let r = confirm(code.clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    // Success moves on to a page of its own: what was confirmed, marked as done, with no form or button left.
    let to = r.body["redirect"].as_str().expect("a page to go to").to_string();
    let done = call(&app, "GET", &to, Some(&cookie), None, "").await;
    assert_eq!(done.status, StatusCode::OK, "{}", done.text);
    assert!(done.text.contains("Node key confirmed") && done.text.contains("agents"), "{}", done.text);
    assert!(done.text.contains(&key.fingerprint()) && done.text.contains("mark is-ok"), "{}", done.text);
    assert!(no_action_left(&done.text), "{}", done.text);
    assert!(
        seen.lock().unwrap().events.iter().any(|e| e.starts_with("workload_key_confirmed")),
        "{:?}",
        seen.lock().unwrap().events
    );
    assert_eq!(confirm(code).await.status, StatusCode::NOT_FOUND, "a code confirms once");
    // Now a token, signed with the workload keys.
    let body = signed("token", "agents", "openbao-workload", false);
    let r = form(&app, "/workload/token", body.clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let jwt = r.body["token"].as_str().unwrap().to_string();
    let part = |i: usize| -> Value {
        let b = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(jwt.split('.').nth(i).unwrap()).unwrap();
        serde_json::from_slice(&b).unwrap()
    };
    let (header, claims) = (part(0), part(1));
    assert_eq!(header["typ"], "workload+jwt");
    assert_eq!(claims["sub"], "t_acme/node/agents");
    // No owner claim: only the control plane knows the owner today, and a role bound on its word would trust it.
    assert!(claims.get("fleetlayer_owner").is_none());
    assert_eq!((claims["aud"].as_str(), claims["token_use"].as_str()), (Some("openbao-workload"), Some("workload")));
    assert_eq!(claims["exp"].as_i64().unwrap() - claims["iat"].as_i64().unwrap(), 300);
    let workload_jwks = call(&app, "GET", "/workload/jwks", None, None, "").await.body;
    let people_jwks = call(&app, "GET", "/jwks", None, None, "").await.body;
    let kids = |j: &Value| -> Vec<String> {
        j["keys"].as_array().unwrap().iter().map(|k| k["kid"].as_str().unwrap().to_string()).collect()
    };
    assert!(kids(&workload_jwks).contains(&header["kid"].as_str().unwrap().to_string()));
    assert!(!kids(&people_jwks).contains(&header["kid"].as_str().unwrap().to_string()), "never the ID tokens' key");
    // The same request again, another audience, or a key confirmed for another node name: no.
    assert_eq!(form(&app, "/workload/token", body).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        form(&app, "/workload/token", signed("token", "agents", "aws", false)).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        form(&app, "/workload/token", signed("token", "other", "openbao-workload", false)).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert!(
        !r.text.is_empty() && !format!("{:?}", seen.lock().unwrap().events).contains(&jwt),
        "no token in what's recorded"
    );
    // A node the control plane doesn't have can't be pinned.
    let r = form(&app, "/workload/enrol", signed("enrol", "gone", "", true)).await;
    let code = r.body["confirmUrl"].as_str().unwrap().split("code=").nth(1).unwrap().to_string();
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let fresh = passkey_session(&app, "p_a", None).await;
    let r = call(
        &app,
        "POST",
        "/workload/confirm",
        Some(&cookie_for(fresh)),
        Some(Body::from(json!({"code": code, "tenant": "t_acme", "owner": "p_nathan"}).to_string())),
        "application/json",
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text);
    assert!(r.text.contains("isn't enrolled"));
    assert_eq!(app.workload.as_ref().unwrap().pinned().await.len(), 1);

    // A request from two minutes ago is refused at the endpoint.
    let stale = {
        let req = wl::Request {
            purpose: "token".into(),
            node: "agents".into(),
            kid: key.fingerprint(),
            aud: "openbao-workload".into(),
            iat: now() - 120,
            nonce: wl::nonce(),
            public_key: None,
            approval: None,
        };
        let (r, sig) = key.sign(&req);
        format!("request={r}&signature={sig}")
    };
    let r = form(&app, "/workload/token", stale).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert!(r.text.contains("clock"), "{}", r.text);

    // Who may confirm: not a session from an upstream provider, not a member, not an admin of another tenant.
    // (Another node's name: this key is trusted for agents already, which answers "pinned" with no link.)
    let names = std::sync::atomic::AtomicU8::new(0);
    let enrol_code = |app: Arc<web::App>| {
        // A name each: at most three enrolments wait for one node name.
        let name = format!("agents-{}", names.fetch_add(1, std::sync::atomic::Ordering::SeqCst));
        let body = signed("enrol", &name, "", true);
        async move {
            let r = form(&app, "/workload/enrol", body).await;
            r.body["confirmUrl"].as_str().unwrap().split("code=").nth(1).unwrap().to_string()
        }
    };
    // This service's own records decide; the control plane only narrows them (sc-9080). p_member is listed here, but
    // the control plane says they're no longer an admin; p_slug is listed for Home only.
    crate::admins::add(dir.path(), "t_acme", "p_member", "operator").unwrap();
    crate::admins::add(dir.path(), "t_home", "p_slug", "operator").unwrap();
    for (who, person, via, tenant, status) in [
        ("an upstream session", "p_a", Some("t_acme"), "t_acme", StatusCode::UNAUTHORIZED),
        ("a listed admin the control plane calls a member", "p_member", None, "t_acme", StatusCode::FORBIDDEN),
        ("an admin of another tenant", "p_a", None, "t_home", StatusCode::FORBIDDEN),
        (
            "someone the control plane answers for with a listed admin's record",
            "p_imposter",
            None,
            "t_acme",
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            "an admin listed for another fleet whose slug there is this fleet's ID",
            "p_slug",
            None,
            "t_acme",
            StatusCode::FORBIDDEN,
        ),
        ("someone the control plane doesn't have (removed)", "p_gone", None, "t_acme", StatusCode::SERVICE_UNAVAILABLE),
    ] {
        let code = enrol_code(app.clone()).await;
        // Signed in after the node asked, as a passkey for it would be.
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let value = passkey_session(&app, person, via).await;
        let r = call(
            &app,
            "POST",
            "/workload/confirm",
            Some(&cookie_for(value)),
            Some(Body::from(json!({"code": code, "tenant": tenant, "owner": "p_nathan"}).to_string())),
            "application/json",
        )
        .await;
        assert_eq!(r.status, status, "{who}: {}", r.text);
    }
    assert_eq!(app.workload.as_ref().unwrap().pinned().await.len(), 1, "none of them pinned a key");
    // A passkey used before the node asked doesn't count either.
    let code = enrol_code(app.clone()).await;
    let r = confirm(code).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text);

    // The node is enrolled again at the control plane: its pin lapses, and a token needs a new confirmation.
    seen.lock().unwrap().enrolment = 2;
    let r = form(&app, "/workload/token", signed("token", "agents", "openbao-workload", false)).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text);
    assert!(r.text.contains("enrolled again"));
    assert!(app.workload.as_ref().unwrap().pinned().await.is_empty(), "the pin went");
    seen.lock().unwrap().enrolment = 1;
}

/// Enrolments need no sign-in, so their limits count only requests a key signed: junk can't use them up, one node
/// name can't fill the waiting list, and one address can't enrol without end.
#[tokio::test]
async fn enrolment_limits_count_only_signed_requests() {
    use fleetlayer_secrets::workload as wl;
    let dir = tempfile::tempdir().unwrap();
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let mut app = app(dir.path(), &control);
    let aud = crate::workload::Audience { name: "openbao-workload".into(), lifetime_secs: 300 };
    Arc::get_mut(&mut app).unwrap().workload = Some(crate::workload::Workload::open(dir.path(), vec![aud]).unwrap());
    let enrol = |node: &str, key: &wl::NodeKey, forged: bool| {
        let req = wl::Request {
            purpose: "enrol".into(),
            node: node.into(),
            kid: key.fingerprint(),
            aud: String::new(),
            iat: crate::store::now_ms() / 1000,
            nonce: wl::nonce(),
            public_key: Some(key.public()),
            approval: None,
        };
        let (r, mut sig) = key.sign(&req);
        if forged {
            sig = sig.chars().rev().collect();
        }
        let app = app.clone();
        async move {
            call(
                &app,
                "POST",
                "/workload/enrol",
                None,
                Some(Body::from(format!("request={r}&signature={sig}"))),
                "application/x-www-form-urlencoded",
            )
            .await
            .status
        }
    };
    let keys: Vec<wl::NodeKey> =
        (0..12).map(|i| wl::NodeKey::load_or_create(&dir.path().join(format!("k{i}"))).unwrap()).collect();
    for _ in 0..50 {
        assert_eq!(enrol("agents", &keys[0], true).await, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(enrol("agents", &keys[0], false).await, StatusCode::OK, "forged requests used up nothing");
    // At most three waiting for one node name.
    assert_eq!(enrol("agents", &keys[1], false).await, StatusCode::OK);
    assert_eq!(enrol("agents", &keys[2], false).await, StatusCode::OK);
    assert_eq!(enrol("agents", &keys[3], false).await, StatusCode::TOO_MANY_REQUESTS);
    // Ten a minute from one address: four so far, six more, then no.
    for (i, k) in keys[4..10].iter().enumerate() {
        assert_eq!(enrol(&format!("n{i}"), k, false).await, StatusCode::OK, "{i}");
    }
    assert_eq!(enrol("n-last", &keys[10], false).await, StatusCode::TOO_MANY_REQUESTS);
}

/// The device approving `ap_ask_dev` in the stand-in control plane: its key ID and its signature
/// (and of `ap_ask_old`, asked for and decided long ago).
static DEVICE: std::sync::OnceLock<(String, String, String)> = std::sync::OnceLock::new();

/// When the stand-in control plane's OpenBao asks were made: the test's start.
fn ask_created() -> i64 {
    static AT: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    *AT.get_or_init(crate::store::now_ms)
}

/// How often `ap_shift` was read.
static SHIFT_VIEWS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Two enrolments' keys (sign, read), base64: any bytes do, since a fingerprint is their SHA-256.
const ENROL_KEYS: [(&str, &str); 2] = [
    (
        "BAEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=",
        "BAICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI=",
    ),
    (
        "BAMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwM=",
        "BAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQ=",
    ),
];

fn test_ask() -> fleetlayer_secrets::workload::Ask {
    fleetlayer_secrets::workload::Ask {
        paths: vec!["secret-ask/data/agents/hetzner".into()],
        why: "deploy the api".into(),
        command: vec!["make".into(), "deploy".into()],
        cwd: "/src".into(),
        nonce: "0123456789abcdef0123".into(),
    }
}

/// A token for ask-each-time items needs the person's yes, checked by the sign-in service itself: a device signature
/// over exactly this run's request, with a key the person confirmed here, or this service's own passkey record of it.
/// Each approval makes one token, which names the paths and lasts 30 seconds; anything else is refused.
#[tokio::test]
async fn an_approved_token_needs_the_persons_yes_checked_here() {
    use fleetlayer_secrets::workload as wl;
    use openssl::{ec, hash::MessageDigest, nid::Nid, pkey::PKey, sign::Signer};
    let dir = tempfile::tempdir().unwrap();
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let mut app = app(dir.path(), &control);
    let aud = crate::workload::Audience { name: "openbao-workload".into(), lifetime_secs: 300 };
    Arc::get_mut(&mut app).unwrap().workload = Some(crate::workload::Workload::open(dir.path(), vec![aud]).unwrap());
    let w = app.workload.as_ref().unwrap();
    crate::admins::add(dir.path(), "t_acme", "p_a", "operator").unwrap();
    let key = wl::NodeKey::load_or_create(&dir.path().join("node-sign-key")).unwrap();
    w.pin_for_test(
        &key.fingerprint(),
        crate::workload::Pinned {
            node: "agents".into(),
            public_key: key.public(),
            tenant: "t_acme".into(),
            confirmed_by: "p_a".into(),
            confirmed_at: 1,
            enrolment: "e1".into(),
            owner: None,
            owner_at: 0,
        },
    )
    .await;
    // The device: a P-256 key, its signature over this approval's decision bytes.
    let group = ec::EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
    let device = ec::EcKey::generate(&group).unwrap();
    let mut ctx = openssl::bn::BigNumContext::new().unwrap();
    let public = device.public_key().to_bytes(&group, ec::PointConversionForm::UNCOMPRESSED, &mut ctx).unwrap();
    let ask = test_ask();
    let pkey = PKey::from_ec_key(device).unwrap();
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    // The phone and Mac apps sign v2, bound to the fleet they paired with (sc-8761): this service's issuer and the
    // key's tenant.
    let issuer = app.settings.issuer.clone();
    let sign = |id: &str, created: i64| {
        let (target, detail) = (ask.target("t_acme", "agents"), ask.detail("t_acme", "agents"));
        let msg = wl::decision_bytes_v2(
            "t_acme",
            Some(&issuer),
            id,
            true,
            "-@agents",
            "read",
            &target,
            Some(&detail),
            0,
            created,
        )
        .unwrap();
        let mut signer = Signer::new(MessageDigest::sha256(), &pkey).unwrap();
        signer.update(&msg).unwrap();
        b64(&signer.sign_to_vec().unwrap())
    };
    DEVICE.set(("key1".into(), sign("ap_ask_dev", ask_created()), sign("ap_ask_old", 7))).ok();
    let token = |id: &str, ask: wl::Ask| {
        let req = wl::Request {
            purpose: "token".into(),
            node: "agents".into(),
            kid: key.fingerprint(),
            aud: "openbao-workload".into(),
            iat: crate::store::now_ms() / 1000,
            nonce: wl::nonce(),
            public_key: None,
            approval: Some(wl::Approved { id: id.into(), ask }),
        };
        let (r, sig) = key.sign(&req);
        let app = app.clone();
        async move {
            call(
                &app,
                "POST",
                "/workload/token",
                None,
                Some(Body::from(format!("request={r}&signature={sig}"))),
                "application/x-www-form-urlencoded",
            )
            .await
        }
    };
    // The device's key isn't one a person confirmed here yet: refused.
    let r = token("ap_ask_dev", test_ask()).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text);
    assert!(r.text.contains("isn't one this service can check"));
    w.pin_approver("key1", "t_acme", "p_a", &b64(&public)).await.unwrap();
    // A pinned key ID keeps its key.
    assert!(w.pin_approver("key1", "t_acme", "p_a", "AAAA").await.is_err());
    assert!(w.can_pin_approver("key1", "t_acme", "AAAA").await.is_err());
    assert!(w.can_pin_approver("key1", "t_acme", &b64(&public)).await.is_ok());
    // What a node checks a change to its person's own file against (sc-8682): the pinned key, or nothing.
    let pinned = call(&app, "GET", "/workload/approver_keys/key1", None, None, "").await;
    assert_eq!(pinned.status, StatusCode::OK, "{}", pinned.text);
    assert_eq!(
        (pinned.body["tenant"].as_str(), pinned.body["person"].as_str(), pinned.body["signKey"].as_str()),
        (Some("t_acme"), Some("p_a"), Some(b64(&public).as_str()))
    );
    assert_eq!(
        call(&app, "GET", "/workload/approver_keys/key_none", None, None, "").await.status,
        StatusCode::NOT_FOUND
    );
    // A device removed at the control plane stops counting here, and is unpinned for good.
    w.pin_approver("key_removed", "t_acme", "p_a", &b64(&public)).await.unwrap();
    let gone = call(&app, "GET", "/workload/approver_keys/key_removed", None, None, "").await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND, "{}", gone.text);
    assert!(w.can_pin_approver("key_removed", "t_acme", "AAAA").await.is_ok(), "no pin left for it");
    // A 404 that isn't the control plane's answer: unavailable, and the pin stays.
    w.pin_approver("key_proxy404", "t_acme", "p_a", &b64(&public)).await.unwrap();
    let r = call(&app, "GET", "/workload/approver_keys/key_proxy404", None, None, "").await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE, "{}", r.text);
    assert!(w.can_pin_approver("key_proxy404", "t_acme", "AAAA").await.is_err(), "still pinned");
    let r = token("ap_ask_dev", test_ask()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let claims: Value = serde_json::from_slice(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(r.body["token"].as_str().unwrap().split('.').nth(1).unwrap())
            .unwrap(),
    )
    .unwrap();
    assert_eq!(claims["fleetlayer_approved"], json!(["secret-ask/data/agents/hetzner"]));
    assert_eq!(claims["exp"].as_i64().unwrap() - claims["iat"].as_i64().unwrap(), 30);
    assert_eq!(r.body["expiresIn"], 30);
    // One token per approval, even after a restart.
    assert_eq!(token("ap_ask_dev", test_ask()).await.status, StatusCode::FORBIDDEN);
    let reopened = crate::workload::Workload::open(dir.path(), vec![]).unwrap();
    assert!(!reopened.take_for_test("ap_ask_dev").await, "the used approvals are kept on disk");
    // An approval decided long ago: refused.
    let r = token("ap_ask_old", test_ask()).await;
    assert!(r.status == StatusCode::FORBIDDEN && r.text.contains("too old"), "{}", r.text);
    // Another run's reason, under the same approval: the detail doesn't match.
    let mut other = test_ask();
    other.why = "something else".into();
    let r = token("ap_ask_pk", other).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(
        r.text.contains("something else") || r.text.contains("for something else") || r.text.contains("other paths"),
        "{}",
        r.text
    );
    // By passkey: only once this service has its own record of the person's yes to this very detail.
    assert_eq!(token("ap_ask_pk", test_ask()).await.status, StatusCode::FORBIDDEN);
    let acme = crate::stepup::Fleet { id: "t_acme".into(), name: "Acme".into() };
    let page = |detail: &str| {
        json!({"from": "-@agents", "verb": "read", "to": test_ask().target("t_acme", "agents"), "detail": detail,
            "holdMs": 0})
    };
    let shown = crate::stepup::view_sha(&page(&test_ask().detail("t_acme", "agents")), &acme);
    w.record_stepup("ap_ask_pk2", "t_acme", "p_a", &shown).await;
    assert_eq!(token("ap_ask_pk2", test_ask()).await.status, StatusCode::OK);
    let elsewhere = crate::stepup::view_sha(&page("another detail"), &acme);
    w.record_stepup("ap_ask_pk3", "t_acme", "p_a", &elsewhere).await;
    assert_eq!(token("ap_ask_pk3", test_ask()).await.status, StatusCode::FORBIDDEN, "a step-up on another detail");
    // A passkey yes from someone who isn't an admin of the fleet.
    w.record_stepup("ap_ask_pk4", "t_acme", "p_member", &shown).await;
    let r = token("ap_ask_pk4", test_ask()).await;
    assert!(r.status == StatusCode::FORBIDDEN && r.text.contains("isn't an admin"), "{}", r.text);
    // An admin according to the control plane whom this service doesn't list: refused too.
    w.record_stepup("ap_ask_pk6", "t_acme", "p_two", &shown).await;
    let r = token("ap_ask_pk6", test_ask()).await;
    assert!(r.status == StatusCode::FORBIDDEN && r.text.contains("doesn't list"), "{}", r.text);
    // Another fleet's name on the page: not what this approval showed.
    let home = crate::stepup::Fleet { id: "t_acme".into(), name: "Home".into() };
    w.record_stepup(
        "ap_ask_pk5",
        "t_acme",
        "p_a",
        &crate::stepup::view_sha(&page(&test_ask().detail("t_acme", "agents")), &home),
    )
    .await;
    assert_eq!(token("ap_ask_pk5", test_ask()).await.status, StatusCode::FORBIDDEN);
    // Made in the future: refused.
    let r = token("ap_ask_future", test_ask()).await;
    assert!(r.status == StatusCode::FORBIDDEN && r.text.contains("future"), "{}", r.text);
    // A run the person couldn't read as it is: refused before anything else.
    let mut hidden = test_ask();
    hidden.why = "deploy\u{202E}ipa eht".into();
    let r = token("ap_ask_pk2", hidden).await;
    assert!(r.status == StatusCode::FORBIDDEN && r.text.contains("can't be approved"), "{}", r.text);
}

/// A page after a one-shot action: nothing left to press (links to go on are fine), and no red message box.
fn no_action_left(page: &str) -> bool {
    !page.contains("<form") && !page.contains("<button") && !page.contains("<input") && !page.contains("id=\"msg\"")
}

/// Admins the sign-in config lists (`workload: admins:`, for configuration management) are on the list with nothing in
/// `admins.json`: the first admin confirms and adds others; the page shows them as set in the config and can't take
/// them off; others they add can be taken off even though they're the only ones in the file.
#[tokio::test]
async fn admins_from_the_config_are_listed_and_only_the_config_removes_them() {
    let dir = tempfile::tempdir().unwrap();
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let mut app = app(dir.path(), &control);
    let aud = crate::workload::Audience { name: "openbao-workload".into(), lifetime_secs: 300 };
    let mut w = crate::workload::Workload::open(dir.path(), vec![aud]).unwrap();
    w.admins.push(("t_acme".into(), "p_a".into()));
    Arc::get_mut(&mut app).unwrap().workload = Some(w);
    let mut passkey = SoftPasskey::new(true);
    let cookie = register(&app, &mut passkey).await;
    // Listed before they joined: their first passkey came from an invite, so the operator approves it (sc-9080).
    assert!(app.store.people.lock().await.people["p_a"].passkeys[0].held);
    crate::approved::command(&["approve", "--dir", dir.path().to_str().unwrap(), "--person", "p_a"]).unwrap();
    let post = |person: &str, action: &str| {
        let (app, cookie) = (app.clone(), cookie.clone());
        let body = json!({"tenant": "t_acme", "person": person, "action": action}).to_string();
        async move {
            call(&app, "POST", "/workload/admins", Some(&cookie), Some(Body::from(body)), "application/json").await
        }
    };
    let page = call(&app, "GET", "/workload/admins", Some(&cookie), None, "").await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    assert!(
        page.text.contains("set in the sign-in config") && !page.text.contains("data-action=\"remove\""),
        "{}",
        page.text
    );
    let r = post("p_a", "remove").await;
    assert!(r.status == StatusCode::CONFLICT && r.text.contains("sign-in config"), "{}", r.text);
    let r = post("p_two", "add").await;
    assert!(r.status.is_success(), "{}", r.text);
    let r = post("p_two", "remove").await;
    assert!(r.status.is_success(), "{}", r.text);
    assert!(crate::admins::load(dir.path()).unwrap().is_empty(), "the file was never needed");
    let health = call(&app, "GET", "/healthz", None, None, "").await;
    assert!(!health.text.contains("no admin is listed"), "{}", health.text);
}

/// The list of a fleet's workload admins on `/workload/admins`: only a listed admin with a fresh passkey changes it;
/// someone added must be an admin of the fleet in Fleetlayer too; the last one stays (sc-8741).
#[tokio::test]
async fn listed_admins_add_others_who_are_admins_and_never_empty_the_list() {
    let dir = tempfile::tempdir().unwrap();
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let mut app = app(dir.path(), &control);
    let aud = crate::workload::Audience { name: "openbao-workload".into(), lifetime_secs: 300 };
    Arc::get_mut(&mut app).unwrap().workload = Some(crate::workload::Workload::open(dir.path(), vec![aud]).unwrap());
    let mut passkey = SoftPasskey::new(true);
    let cookie = register(&app, &mut passkey).await;
    let post = |person: &str, action: &str| {
        let (app, cookie) = (app.clone(), cookie.clone());
        let body = json!({"tenant": "t_acme", "person": person, "action": action}).to_string();
        async move {
            call(&app, "POST", "/workload/admins", Some(&cookie), Some(Body::from(body)), "application/json").await
        }
    };
    // Not listed yet: the page says how to get on, and changes nothing.
    let page = call(&app, "GET", "/workload/admins", Some(&cookie), None, "").await;
    assert_eq!(page.status, StatusCode::FORBIDDEN, "{}", page.text);
    assert_eq!(post("p_two", "add").await.status, StatusCode::FORBIDDEN);
    assert!(crate::admins::load(dir.path()).unwrap().is_empty());
    // The operator lists A; now A sees the list and adds another admin of Acme, never a member.
    crate::admins::add(dir.path(), "t_acme", "p_a", "operator").unwrap();
    let page = call(&app, "GET", "/workload/admins", Some(&cookie), None, "").await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    assert!(page.text.contains("p_a") && page.text.contains("Acme"), "{}", page.text);
    let r = post("p_member", "add").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text);
    let r = post("p_two", "add").await;
    assert!(r.status.is_success(), "{}", r.text);
    assert_eq!(crate::admins::load(dir.path()).unwrap().of("t_acme"), ["p_a", "p_two"]);
    // Each change moves on to its own page, with nothing left to press.
    let done = call(&app, "GET", r.body["redirect"].as_str().unwrap(), Some(&cookie), None, "").await;
    assert!(
        done.text.contains("Admin added") && done.text.contains("p_two") && no_action_left(&done.text),
        "{}",
        done.text
    );
    // Off again; the last one stays.
    let r = post("p_two", "remove").await;
    assert!(r.status.is_success(), "{}", r.text);
    let done = call(&app, "GET", r.body["redirect"].as_str().unwrap(), Some(&cookie), None, "").await;
    assert!(done.text.contains("Admin taken off") && no_action_left(&done.text), "{}", done.text);
    // The address alone says nothing: a "done" page for a change that didn't happen shows nothing.
    let fake =
        call(&app, "GET", "/workload/admins/done?tenant=t_acme&person=p_x&action=add", Some(&cookie), None, "").await;
    assert!(fake.text.contains("Nothing to show") && !fake.text.contains("Admin added"), "{}", fake.text);

    // Stopping trusting a node's key: its own page too.
    let w = app.workload.as_ref().unwrap();
    w.pin_for_test(
        "kid-1",
        crate::workload::Pinned {
            node: "agents".into(),
            public_key: "pk".into(),
            tenant: "t_acme".into(),
            confirmed_by: "p_a".into(),
            confirmed_at: 1,
            enrolment: "e1".into(),
            owner: None,
            owner_at: 0,
        },
    )
    .await;
    let r = call(
        &app,
        "POST",
        "/workload/revoke",
        Some(&cookie),
        Some(Body::from(json!({"kid": "kid-1"}).to_string())),
        "application/json",
    )
    .await;
    assert!(r.status.is_success(), "{}", r.text);
    let done = call(&app, "GET", r.body["redirect"].as_str().unwrap(), Some(&cookie), None, "").await;
    assert!(done.text.contains("Key no longer trusted") && done.text.contains("agents"), "{}", done.text);
    assert!(done.text.contains("mark is-ok") && no_action_left(&done.text), "{}", done.text);
    let r = post("p_a", "remove").await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.text);
    assert!(r.text.contains("last admin"), "{}", r.text);
    // Without a session: nothing.
    let body = json!({"tenant": "t_acme", "person": "p_two", "action": "add"}).to_string();
    let r = call(&app, "POST", "/workload/admins", None, Some(Body::from(body)), "application/json").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

/// A passkey assertion with `key` (the person's passkey number `n`) for a confirmation started at `/account/passkeys/confirm`.
async fn confirm_with(
    app: &Arc<web::App>,
    key: &mut SoftPasskey,
    n: usize,
    cookie: &str,
    body: Value,
) -> (Value, Value) {
    confirm_at(app, key, n, cookie, "/account/passkeys/confirm", body).await
}

/// [`confirm_with`], for a confirmation started at `uri`.
async fn confirm_at(
    app: &Arc<web::App>,
    key: &mut SoftPasskey,
    n: usize,
    cookie: &str,
    uri: &str,
    body: Value,
) -> (Value, Value) {
    let (user_id, cred_id) = {
        let people = app.store.people.lock().await;
        let k = &people.people["p_a"].passkeys[n];
        (k.user_id, k.passkey.cred_id().clone())
    };
    let start = call(app, "POST", uri, Some(cookie), Some(Body::from(body.to_string())), "application/json").await;
    assert_eq!(start.status, StatusCode::OK, "{}", start.text);
    let mut options = start.body["options"].clone();
    options["publicKey"]["allowCredentials"] =
        json!([{"type": "public-key", "id": B64.encode(AsRef::<[u8]>::as_ref(&cred_id))}]);
    let mut cred =
        key.do_authentication(Url::parse(ORIGIN).unwrap(), serde_json::from_value(options).unwrap()).unwrap();
    cred.response.user_handle = Some(user_id.as_bytes().to_vec());
    (start.body["id"].clone(), serde_json::to_value(cred).unwrap())
}

async fn post_as(app: &Arc<web::App>, uri: &str, cookie: &str, body: Value) -> Resp {
    call(app, "POST", uri, Some(cookie), Some(Body::from(body.to_string())), "application/json").await
}

/// Adding a passkey needs a passkey given for adding, from this session, and then the new one's registration.
async fn add_passkey(app: &Arc<web::App>, key: &mut SoftPasskey, new: &mut SoftPasskey, cookie: &str) -> Resp {
    let (id, credential) = confirm_with(app, key, 0, cookie, json!({"action": "add"})).await;
    let start = post_as(
        app,
        "/account/passkeys/add/start",
        cookie,
        json!({"id": id, "credential": credential, "name": "work laptop"}),
    )
    .await;
    assert_eq!(start.status, StatusCode::OK, "{}", start.text);
    let mut options = start.body["options"].clone();
    options["publicKey"]["authenticatorSelection"]["residentKey"] = json!("discouraged");
    options["publicKey"]["authenticatorSelection"]["requireResidentKey"] = json!(false);
    let cred = new.do_registration(Url::parse(ORIGIN).unwrap(), serde_json::from_value(options).unwrap()).unwrap();
    post_as(app, "/account/passkeys/add/finish", cookie, json!({"id": start.body["id"], "credential": cred})).await
}

/// sc-9006: a person adds, renames and removes their own passkeys. Adding and removing each take a passkey given for
/// that action from this browser's session, once, within two minutes; the last passkey stays; removing one ends the
/// sessions it last verified.
#[tokio::test]
async fn a_person_manages_their_passkeys_with_a_passkey_for_each_change() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let a = app(dir.path(), &control);
    let mut first = SoftPasskey::new(true);
    let mut second = SoftPasskey::new(true);
    let cookie = register(&a, &mut first).await;

    // The page lists the one passkey, which can't be removed.
    let page = call(&a, "GET", "/account/passkeys", Some(&cookie), None, "").await;
    assert!(page.text.contains("You need at least one passkey.") && page.text.contains("This device"), "{}", page.text);
    let only = a.store.people.lock().await.people["p_a"].passkeys[0].clone();
    let first_id = crate::passkeys::id_of(&only.passkey);
    let refused =
        post_as(&a, "/account/passkeys/confirm", &cookie, json!({"action": "remove", "passkey": first_id})).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "the last passkey stays");

    // Without the page's own origin, nothing.
    let req = Request::builder()
        .method("POST")
        .uri("/account/passkeys/confirm")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ORIGIN, "https://evil.example.com")
        .body(Body::from(json!({"action": "add"}).to_string()))
        .unwrap();
    let resp = web::router(a.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // Add: a passkey for adding, then the new one.
    let added = add_passkey(&a, &mut first, &mut second, &cookie).await;
    assert_eq!(added.status, StatusCode::OK, "{}", added.text);
    let keys = a.store.people.lock().await.people["p_a"].passkeys.clone();
    assert_eq!(keys.len(), 2);
    assert_eq!(keys[1].name.as_deref(), Some("work laptop"));
    let second_id = crate::passkeys::id_of(&keys[1].passkey);
    assert!(seen.lock().unwrap().events.iter().any(|e| e.starts_with("passkey_added")), "told the control plane");

    // A passkey given for adding isn't one for removing, and none is good twice.
    let (id, credential) = confirm_with(&a, &mut first, 0, &cookie, json!({"action": "add"})).await;
    let wrong =
        post_as(&a, "/account/passkeys/remove", &cookie, json!({"id": id, "credential": credential.clone()})).await;
    assert_eq!(wrong.status, StatusCode::BAD_REQUEST, "{}", wrong.text);
    assert!(wrong.text.contains("something else"), "{}", wrong.text);
    let again = post_as(&a, "/account/passkeys/add/start", &cookie, json!({"id": id, "credential": credential})).await;
    assert_eq!(again.status, StatusCode::BAD_REQUEST, "used once: {}", again.text);

    // One given in another browser session, or that waited too long, is refused.
    let other = sign_in(&a, &mut first).await.cookie.expect("another browser");
    let (id, credential) =
        confirm_with(&a, &mut first, 0, &cookie, json!({"action": "remove", "passkey": second_id})).await;
    let elsewhere = post_as(&a, "/account/passkeys/remove", &other, json!({"id": id, "credential": credential})).await;
    assert_eq!(elsewhere.status, StatusCode::UNAUTHORIZED, "{}", elsewhere.text);
    let (id, credential) =
        confirm_with(&a, &mut first, 0, &cookie, json!({"action": "remove", "passkey": second_id})).await;
    for c in a.pending.lock().await.confirming.values_mut() {
        c.expires = 0;
    }
    let late = post_as(&a, "/account/passkeys/remove", &cookie, json!({"id": id, "credential": credential})).await;
    assert_eq!(late.status, StatusCode::BAD_REQUEST, "{}", late.text);

    // Rename needs only the session.
    let renamed =
        post_as(&a, "/account/passkeys/rename", &cookie, json!({"passkey": second_id, "name": "old laptop\n"})).await;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.text);
    assert_eq!(a.store.people.lock().await.people["p_a"].passkeys[1].name.as_deref(), Some("old laptop"));

    // A browser signed in with the second passkey is signed out when it's removed; this one stays.
    let laptop = passkey_for_n(&a, &mut second, 1).await.cookie.expect("signed in with the second passkey");
    assert_eq!(call(&a, "GET", "/account/passkeys", Some(&laptop), None, "").await.status, StatusCode::OK);
    let (id, credential) =
        confirm_with(&a, &mut first, 0, &cookie, json!({"action": "remove", "passkey": second_id})).await;
    let removed = post_as(&a, "/account/passkeys/remove", &cookie, json!({"id": id, "credential": credential})).await;
    assert_eq!(removed.status, StatusCode::OK, "{}", removed.text);
    assert_eq!(removed.body["redirect"], "/account/passkeys", "this browser was verified by the first passkey");
    assert_eq!(a.store.people.lock().await.people["p_a"].passkeys.len(), 1);
    let gone = call(&a, "GET", "/account/passkeys", Some(&laptop), None, "").await;
    assert!(gone.status.is_redirection(), "the laptop's session ended: {}", gone.status);
    assert!(call(&a, "GET", "/account/passkeys", Some(&cookie), None, "").await.status.is_success());
    assert!(seen.lock().unwrap().events.iter().any(|e| e.starts_with("passkey_removed")));
    // The devices the laptop's session added go too, by its session; this browser's stay.
    let kept = crate::logout::sid(a.store.sessions.lock().await.sessions.keys().next().unwrap());
    let sids = seen.lock().unwrap().sids_signed_out.clone();
    assert!(sids.len() == 1 && sids[0] != kept, "{sids:?}");
}

/// Sign in with the person's passkey number `n`.
async fn passkey_for_n(app: &Arc<web::App>, key: &mut SoftPasskey, n: usize) -> Resp {
    let (user_id, cred_id) = {
        let people = app.store.people.lock().await;
        let k = &people.people["p_a"].passkeys[n];
        (k.user_id, k.passkey.cred_id().clone())
    };
    let start = post_json(app, "/passkey/login/start", json!({})).await;
    let mut options = start.body["options"].clone();
    options["publicKey"]["allowCredentials"] =
        json!([{"type": "public-key", "id": B64.encode(AsRef::<[u8]>::as_ref(&cred_id))}]);
    let mut cred =
        key.do_authentication(Url::parse(ORIGIN).unwrap(), serde_json::from_value(options).unwrap()).unwrap();
    cred.response.user_handle = Some(user_id.as_bytes().to_vec());
    let body = json!({"id": start.body["id"], "credential": cred, "return": "/", "device": false}).to_string();
    call(app, "POST", "/passkey/login/finish", None, Some(Body::from(body)), "application/json").await
}

/// The review's cases for sc-9006: a passkey that isn't theirs, another session's add, an upstream session, two
/// removals at once, access tokens and sessions from before passkeys were noted.
#[tokio::test]
async fn passkey_changes_hold_against_the_reviews_cases() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let a = app(dir.path(), &control);
    let mut first = SoftPasskey::new(true);
    let mut second = SoftPasskey::new(true);
    let mut third = SoftPasskey::new(true);
    let cookie = register(&a, &mut first).await;
    assert_eq!(add_passkey(&a, &mut first, &mut second, &cookie).await.status, StatusCode::OK);
    assert_eq!(add_passkey(&a, &mut first, &mut third, &cookie).await.status, StatusCode::OK);
    let ids: Vec<String> =
        a.store.people.lock().await.people["p_a"].passkeys.iter().map(|k| crate::passkeys::id_of(&k.passkey)).collect();

    // A passkey that isn't theirs (one this service never registered) confirms nothing.
    let (id, _) = confirm_with(&a, &mut first, 0, &cookie, json!({"action": "add"})).await;
    let mut stranger = SoftPasskey::new(true);
    let start = post_as(&a, "/account/passkeys/confirm", &cookie, json!({"action": "add"})).await;
    let opts = start.body["options"].clone();
    let foreign = stranger.do_authentication(Url::parse(ORIGIN).unwrap(), serde_json::from_value(opts).unwrap());
    if let Ok(mut c) = foreign {
        c.response.user_handle = Some(webauthn_rs::prelude::Uuid::new_v4().as_bytes().to_vec());
        let r =
            post_as(&a, "/account/passkeys/add/start", &cookie, json!({"id": start.body["id"], "credential": c})).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text);
    }
    let _ = id;

    // An add's registration finished from another session is refused.
    let other = sign_in(&a, &mut first).await.cookie.expect("another browser");
    let (id, credential) = confirm_with(&a, &mut first, 0, &cookie, json!({"action": "add"})).await;
    let start = post_as(&a, "/account/passkeys/add/start", &cookie, json!({"id": id, "credential": credential})).await;
    assert_eq!(start.status, StatusCode::OK, "{}", start.text);
    let mut options = start.body["options"].clone();
    options["publicKey"]["authenticatorSelection"]["residentKey"] = json!("discouraged");
    options["publicKey"]["authenticatorSelection"]["requireResidentKey"] = json!(false);
    let mut fourth = SoftPasskey::new(true);
    let cred = fourth.do_registration(Url::parse(ORIGIN).unwrap(), serde_json::from_value(options).unwrap()).unwrap();
    let r =
        post_as(&a, "/account/passkeys/add/finish", &other, json!({"id": start.body["id"], "credential": cred})).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text);

    // A session that came through an upstream provider can't start a change.
    {
        let mut sessions = a.store.sessions.lock().await;
        let key = crate::store::sha256_hex(other.split_once('=').unwrap().1);
        sessions.sessions.get_mut(&key).unwrap().via_tenant = Some("acme".into());
    }
    let r = post_as(&a, "/account/passkeys/confirm", &other, json!({"action": "add"})).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text);

    // An access token from a browser the second passkey signed in stops working when it's removed; so does a session
    // with no record of its passkey started after that passkey was added. One started before it stays.
    let laptop = passkey_for_n(&a, &mut second, 1).await.cookie.expect("signed in with the second passkey");
    let (verifier, challenge) = pkce();
    let r = call(&a, "GET", &authorize_uri("hub", &challenge), Some(&laptop), None, "").await;
    let t = exchange(&a, &code_of(r.location.as_deref().unwrap()), &verifier).await;
    let token = t.body["access_token"].as_str().unwrap().to_string();
    let info = |tok: String| {
        let a = a.clone();
        async move {
            let req = Request::builder().uri("/userinfo").header(header::AUTHORIZATION, format!("Bearer {tok}"));
            web::router(a).oneshot(req.body(Body::empty()).unwrap()).await.unwrap().status()
        }
    };
    assert_eq!(info(token.clone()).await, StatusCode::OK);
    let unnoted_new = sign_in(&a, &mut first).await.cookie.unwrap();
    let unnoted_old = sign_in(&a, &mut first).await.cookie.unwrap();
    let second_added = a.store.people.lock().await.people["p_a"].passkeys[1].added_at;
    {
        let mut sessions = a.store.sessions.lock().await;
        for (c, created) in [(&unnoted_new, second_added + 1), (&unnoted_old, second_added - 1)] {
            let s = sessions.sessions.get_mut(&crate::store::sha256_hex(c.split_once('=').unwrap().1)).unwrap();
            s.passkey = None;
            s.created_at = created;
        }
    }
    assert!(
        call(&a, "GET", "/account/passkeys", Some(&cookie), None, "")
            .await
            .text
            .contains("Sign out everywhere ends them all")
    );

    let (id1, c1) = confirm_with(&a, &mut first, 0, &cookie, json!({"action": "remove", "passkey": ids[1]})).await;
    let r1 = post_as(&a, "/account/passkeys/remove", &cookie, json!({"id": id1, "credential": c1})).await;
    assert_eq!(r1.status, StatusCode::OK, "{}", r1.text);
    assert_eq!(info(token).await, StatusCode::UNAUTHORIZED, "the removed passkey's access tokens are dropped");
    assert!(call(&a, "GET", "/account/passkeys", Some(&laptop), None, "").await.status.is_redirection());
    assert!(call(&a, "GET", "/account/passkeys", Some(&unnoted_new), None, "").await.status.is_redirection());
    assert!(call(&a, "GET", "/account/passkeys", Some(&unnoted_old), None, "").await.status.is_success());
    // Two removals at once with two passkeys left: both start, one goes, the other finds it would be the last.
    let (id2, c2) = confirm_with(&a, &mut first, 0, &cookie, json!({"action": "remove", "passkey": ids[2]})).await;
    let (id3, c3) = confirm_with(&a, &mut first, 0, &cookie, json!({"action": "remove", "passkey": ids[0]})).await;
    let r2 = post_as(&a, "/account/passkeys/remove", &cookie, json!({"id": id2, "credential": c2})).await;
    assert_eq!(r2.status, StatusCode::OK, "{}", r2.text);
    let r3 = post_as(&a, "/account/passkeys/remove", &cookie, json!({"id": id3, "credential": c3})).await;
    assert_eq!(r3.status, StatusCode::CONFLICT, "{}", r3.text);
    assert_eq!(a.store.people.lock().await.people["p_a"].passkeys.len(), 1);
    let r = post_as(&a, "/account/passkeys/confirm", &cookie, json!({"action": "remove", "passkey": ids[0]})).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "never the last");

    // Names lose invisible characters, and a rename is told.
    assert_eq!(crate::passkeys::clean_name("i\u{202E}Phone\u{200B}").as_deref(), Some("iPhone"));
    let r = post_as(&a, "/account/passkeys/rename", &cookie, json!({"passkey": ids[0], "name": "desk"})).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(seen.lock().unwrap().events.iter().any(|e| e.starts_with("passkey_renamed")));
}

/// A node's sealing-key binding (sc-9054) is kept only when signed by a key pinned here for that node in that tenant,
/// not dated ahead, the newest wins (an older one can't roll it back), and it's served only for its own tenant and
/// node, with the pinned key, over HTTP as sources fetch it. `whoami` tells a node its tenant, from its pin.
#[tokio::test]
async fn a_nodes_sealing_key_binding_is_kept_and_served_for_its_tenant() {
    use fleetlayer_secrets::workload as wl;
    let dir = tempfile::tempdir().unwrap();
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let mut app = app(dir.path(), &control);
    Arc::get_mut(&mut app).unwrap().workload = Some(crate::workload::Workload::open(dir.path(), vec![]).unwrap());
    let w = app.workload.as_ref().unwrap();
    let key = wl::NodeKey::load_or_create(&dir.path().join("node-sign-key")).unwrap();
    let stranger = wl::NodeKey::load_or_create(&dir.path().join("other-key")).unwrap();
    let now = 1_800_000_000;
    let binding = |k: &wl::NodeKey, tenant: &str, node: &str, pq: &str, at: i64| {
        k.sign_binding(&wl::Binding {
            tenant: tenant.into(),
            node: node.into(),
            kid: k.fingerprint(),
            x25519: "age1x".into(),
            pq: pq.into(),
            at,
        })
    };
    // Not pinned yet: refused.
    let (b, s) = binding(&key, "t_acme", "agents", "age1pq1a", now);
    assert_eq!(w.keep_binding(&b, &s, now).await.unwrap_err().0, StatusCode::NOT_FOUND);
    let pin = crate::workload::Pinned {
        node: "agents".into(),
        public_key: key.public(),
        tenant: "t_acme".into(),
        confirmed_by: "p_a".into(),
        confirmed_at: 1,
        enrolment: "e1".into(),
        owner: None,
        owner_at: 0,
    };
    w.pin_for_test(&key.fingerprint(), pin).await;
    w.keep_binding(&b, &s, now).await.unwrap();
    // Another tenant or node, a key that isn't pinned, an older or equal binding, one dated ahead: refused.
    let (b2, s2) = binding(&key, "t_other", "agents", "age1pq1b", now + 1);
    assert_eq!(w.keep_binding(&b2, &s2, now).await.unwrap_err().0, StatusCode::BAD_REQUEST, "another tenant");
    let (b2, s2) = binding(&key, "t_acme", "other", "age1pq1b", now + 1);
    assert_eq!(w.keep_binding(&b2, &s2, now).await.unwrap_err().0, StatusCode::BAD_REQUEST, "another node");
    let (b3, s3) = binding(&stranger, "t_acme", "agents", "age1pq1b", now + 1);
    assert_eq!(w.keep_binding(&b3, &s3, now).await.unwrap_err().0, StatusCode::NOT_FOUND);
    let (b4, s4) = binding(&key, "t_acme", "agents", "age1pq1old", now);
    assert_eq!(w.keep_binding(&b4, &s4, now).await.unwrap_err().0, StatusCode::CONFLICT);
    let (b6, s6) = binding(&key, "t_acme", "agents", "age1pq1late", now + 3600);
    assert_eq!(w.keep_binding(&b6, &s6, now).await.unwrap_err().0, StatusCode::BAD_REQUEST, "dated ahead");
    assert_eq!(w.keep_binding(&b2, &s, now).await.unwrap_err().0, StatusCode::UNAUTHORIZED, "another's signature");
    let (b5, s5) = binding(&key, "t_acme", "agents", "age1pq1new", now + 20);
    w.keep_binding(&b5, &s5, now).await.unwrap();
    // Served for its tenant and node only, with the pinned key; it checks out with that key.
    let r = call(&app, "GET", "/workload/node_keys/t_acme/agents", None, None, "").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let v: serde_json::Value = serde_json::from_str(&r.text).unwrap();
    let got = &v["binding"];
    assert_eq!(got["publicKey"], key.public().as_str());
    let raw = wl::public_key(got["publicKey"].as_str().unwrap()).unwrap();
    let checked =
        wl::verify_binding(got["binding"].as_str().unwrap(), got["signature"].as_str().unwrap(), &raw).unwrap();
    assert_eq!((checked.pq.as_str(), checked.tenant.as_str()), ("age1pq1new", "t_acme"));
    for other in ["/workload/node_keys/t_other/agents", "/workload/node_keys/t_acme/nobody"] {
        let r = call(&app, "GET", other, None, None, "").await;
        assert_eq!(r.text.trim(), r#"{"binding":null}"#, "{other}");
    }
    // whoami: the tenant and node the key is pinned for, from a fresh signed request; another key gets nothing.
    let ask = |k: &wl::NodeKey, node: &str| {
        k.sign(&wl::Request {
            purpose: "whoami".into(),
            node: node.into(),
            kid: k.fingerprint(),
            aud: String::new(),
            iat: jiff::Timestamp::now().as_second(),
            nonce: wl::nonce(),
            public_key: None,
            approval: None,
        })
    };
    let form = |(b, s): (String, String)| format!("request={b}&signature={s}");
    let r = call(
        &app,
        "POST",
        "/workload/whoami",
        None,
        Some(Body::from(form(ask(&key, "agents")))),
        "application/x-www-form-urlencoded",
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert!(r.text.contains("\"tenant\":\"t_acme\""), "{}", r.text);
    let r = call(
        &app,
        "POST",
        "/workload/whoami",
        None,
        Some(Body::from(form(ask(&stranger, "agents")))),
        "application/x-www-form-urlencoded",
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = call(
        &app,
        "POST",
        "/workload/whoami",
        None,
        Some(Body::from(form(ask(&key, "someone")))),
        "application/x-www-form-urlencoded",
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

/// sc-9080: an invite is the control plane's word alone, so a passkey it adds to someone this service already knew
/// (a recovery), or to a workload admin, is held: it signs in, but confirms no node key, approves no step-up and
/// can't add a passkey that isn't held, until the operator approves it on this machine.
#[tokio::test]
async fn a_passkey_an_invite_adds_to_a_known_person_vouches_for_nothing_until_the_operator_approves_it() {
    use fleetlayer_secrets::workload as wl;
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut a = app(dir.path(), &control);
    let aud = crate::workload::Audience { name: "openbao-workload".into(), lifetime_secs: 300 };
    Arc::get_mut(&mut a).unwrap().workload = Some(crate::workload::Workload::open(dir.path(), vec![aud]).unwrap());
    let mut first = SoftPasskey::new(true);
    register(&a, &mut first).await;
    assert!(!a.store.people.lock().await.people["p_a"].passkeys[0].held, "a new person's first passkey counts");
    crate::admins::add(dir.path(), "t_acme", "p_a", "operator").unwrap();
    // An unlisted admin is told how to get on the list, never who is on it (a hostile control plane's target).
    let two = a.control.person("p_two").await.unwrap().unwrap();
    let why = crate::workload::administers(&a, &two, "t_acme").unwrap_err();
    assert!(why.contains("ask one of this fleet's admins") && !why.contains("p_a"), "{why}");

    // A "recovery" invite redeemed as p_a, who has a passkey here already: the new one is held.
    let mut planted = SoftPasskey::new(true);
    let cookie = register(&a, &mut planted).await;
    {
        let mut people = a.store.people.lock().await;
        let keys = &mut people.people.get_mut("p_a").unwrap().passkeys;
        assert!(keys[1].held, "added by an invite to someone known");
        // The helpers use the person's first passkey: make it the held one.
        keys.swap(0, 1);
    }

    // sc-9087: the control plane is told the use was with a held passkey, so it doesn't count it as fresh.
    let uses = |seen: &Arc<Mutex<Seen>>| -> Vec<String> {
        seen.lock().unwrap().events.iter().filter(|e| e.starts_with("passkey p_a")).cloned().collect()
    };
    assert_eq!(uses(&seen), ["passkey p_a", "passkey p_a held"], "the first passkey, then the planted one");
    // It can't confirm a node's key: told why and how to get it approved.
    let key = wl::NodeKey::load_or_create(&dir.path().join("node-sign-key")).unwrap();
    let req = wl::Request {
        purpose: "enrol".into(),
        node: "agents".into(),
        kid: key.fingerprint(),
        aud: String::new(),
        iat: crate::store::now_ms() / 1000,
        nonce: wl::nonce(),
        public_key: Some(key.public()),
        approval: None,
    };
    let (r, sig) = key.sign(&req);
    let enrol = call(
        &a,
        "POST",
        "/workload/enrol",
        None,
        Some(Body::from(format!("request={r}&signature={sig}"))),
        "application/x-www-form-urlencoded",
    )
    .await;
    let code = enrol.body["confirmUrl"].as_str().unwrap().split("code=").nth(1).unwrap().to_string();
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    assert_eq!(sign_in_with(&a, &mut planted, Some(&cookie)).await.status, StatusCode::OK);
    let page = call(&a, "GET", &format!("/workload/confirm?code={code}"), Some(&cookie), None, "").await;
    assert_eq!(page.status, StatusCode::FORBIDDEN, "{}", page.text);
    assert!(page.text.contains("passkeys approve"), "{}", page.text);
    let body = json!({"code": code, "tenant": "t_acme", "owner": "p_nathan"}).to_string();
    let r =
        call(&a, "POST", "/workload/confirm", Some(&cookie), Some(Body::from(body.clone())), "application/json").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text);
    assert!(a.workload.as_ref().unwrap().pinned().await.is_empty(), "nothing pinned");

    // Nor a step-up, nor add a passkey that would count.
    let r = step_up(&a, &cookie, &mut planted, "ap_1", "").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text);
    assert!(r.text.contains("operator"), "{}", r.text);
    // Nor rename itself, nor remove the person's own passkey (now second).
    let own_id = crate::passkeys::id_of(&a.store.people.lock().await.people["p_a"].passkeys[1].passkey);
    let planted_id0 = crate::passkeys::id_of(&a.store.people.lock().await.people["p_a"].passkeys[0].passkey);
    let r = post_as(&a, "/account/passkeys/rename", &cookie, json!({"passkey": planted_id0, "name": "MacBook"})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text);
    let (id, credential) =
        confirm_with(&a, &mut planted, 0, &cookie, json!({"action": "remove", "passkey": own_id})).await;
    let r = post_as(&a, "/account/passkeys/remove", &cookie, json!({"id": id, "credential": credential})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text);
    assert_eq!(a.store.people.lock().await.people["p_a"].passkeys.len(), 2, "the person's own passkey stays");
    let mut third = SoftPasskey::new(true);
    assert_eq!(add_passkey(&a, &mut planted, &mut third, &cookie).await.status, StatusCode::OK);
    assert!(a.store.people.lock().await.people["p_a"].passkeys[2].held, "added with a held passkey: held too");

    // The operator approves p_a's held passkeys on the sign-in machine: now it confirms.
    // Two held now: approving needs each one named, so the one added with it isn't approved alongside.
    let d = dir.path().to_str().unwrap();
    assert!(crate::approved::command(&["approve", "--dir", d, "--person", "p_a"]).is_err());
    let planted_id = crate::passkeys::id_of(&a.store.people.lock().await.people["p_a"].passkeys[0].passkey);
    crate::approved::command(&["approve", "--dir", d, "--person", "p_a", "--passkey", &planted_id]).unwrap();
    // Its next use is reported as not held (the fresh=1 re-verify path, signed in already).
    assert_eq!(sign_in_with(&a, &mut planted, Some(&cookie)).await.status, StatusCode::OK);
    assert_eq!(uses(&seen).last().map(String::as_str), Some("passkey p_a"), "{:?}", uses(&seen));
    // Each use names its sign-in session: the planted registration's and its re-verifies share one (the same cookie),
    // which the first passkey's sign-in doesn't.
    let sids = seen.lock().unwrap().sids.clone();
    assert_ne!(sids[0], sids[1], "two sign-in sessions");
    assert_eq!(sids.last(), Some(&sids[1]), "a re-verify keeps its session's sid: {sids:?}");
    let r = call(&a, "POST", "/workload/confirm", Some(&cookie), Some(Body::from(body)), "application/json").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
}

/// sc-9080: a step-up page names its fleet by slug or ID, and exactly one membership may answer to it: a membership
/// whose slug is another fleet's ID makes the fleet ambiguous, and nothing is shown.
#[tokio::test]
async fn a_step_up_fleet_that_two_memberships_answer_to_is_refused() {
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let dir = tempfile::tempdir().unwrap();
    let a = app(dir.path(), &control);
    assert!(crate::stepup::fleet(&a, "p_slug", "t_acme").await.unwrap().is_none(), "t_home's slug and t_acme's ID");
    assert_eq!(crate::stepup::fleet(&a, "p_slug", "acme").await.unwrap().map(|f| f.id), Some("t_acme".into()));
    assert_eq!(crate::stepup::fleet(&a, "p_a", "t_acme").await.unwrap().map(|f| f.id), Some("t_acme".into()));
}

/// sc-9080: a device signing in with its approver keys from a session whose passkey is held is added without them:
/// nothing is pinned, and the device enrols its key later with a passkey that vouches.
#[tokio::test]
async fn a_held_passkey_adds_a_device_without_its_approver_keys() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut a = app(dir.path(), &control);
    let aud = crate::workload::Audience { name: "openbao-workload".into(), lifetime_secs: 300 };
    Arc::get_mut(&mut a).unwrap().workload = Some(crate::workload::Workload::open(dir.path(), vec![aud]).unwrap());
    let mut key = SoftPasskey::new(true);
    let cookie = register(&a, &mut key).await;
    a.store.people.lock().await.people.get_mut("p_a").unwrap().passkeys[0].held = true;
    let (verifier, challenge) = pkce();
    let enc = |k: &str| form_urlencoded::byte_serialize(k.as_bytes()).collect::<String>();
    let base = authorize_uri("hub", &challenge)
        .replace("client_id=hub", "client_id=phone")
        .replace("https%3A%2F%2Fhub.example.com%2Fcb", "ai.fleetlayer.app%3A%2Fsignin");
    let uri = format!(
        "{base}&fleetlayer_approver_sign={}&fleetlayer_approver_read={}&fleetlayer_confirm={}",
        enc(ENROL_KEYS[0].0),
        enc(ENROL_KEYS[0].1),
        "0".repeat(64)
    );
    let tapped = passkey_for(&a, &mut key, Some(&cookie), &uri, true).await;
    assert_eq!(tapped.status, StatusCode::OK, "{}", tapped.text);
    let r = call(&a, "GET", tapped.body["redirect"].as_str().unwrap(), Some(&cookie), None, "").await;
    let location = r.location.clone().expect("a redirect to the app");
    let req = Request::builder()
        .method("POST")
        .uri("/token")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(format!(
            "grant_type=authorization_code&client_id=phone&code={}&redirect_uri=ai.fleetlayer.app%3A%2Fsignin&code_verifier={verifier}&device_label=Mac",
            code_of(&location)
        )))
        .unwrap();
    let resp = web::router(a.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let t: Value = serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!(t["fleetlayer_device_token"], "fld_for-the-phone", "the device is added");
    assert!(t.get("fleetlayer_approver").is_none(), "but not its approver keys: {t}");
    let w = a.workload.as_ref().unwrap();
    assert!(w.can_pin_approver("apk_9", "t_acme", ENROL_KEYS[1].0).await.is_ok(), "nothing pinned");
}

/// sc-9080: one credential ID is one passkey. A second entry with someone's credential ID (a software authenticator
/// picks its own) vouches for neither person, and is seen as registered already.
#[tokio::test]
async fn a_credential_id_registered_twice_vouches_for_nobody() {
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let dir = tempfile::tempdir().unwrap();
    let a = app(dir.path(), &control);
    let mut key = SoftPasskey::new(true);
    register(&a, &mut key).await;
    let mut people = a.store.people.lock().await;
    let k = people.people["p_a"].passkeys[0].clone();
    let id = crate::passkeys::id_of(&k.passkey);
    assert!(people.vouches(dir.path(), "p_a", Some(&id)));
    assert!(people.has_credential(AsRef::<[u8]>::as_ref(k.passkey.cred_id())));
    let copy = crate::store::StoredPasskey { held: true, ..k.clone() };
    people.people.insert(
        "p_x".into(),
        crate::store::Credentials { user_id: k.user_id, passkeys: vec![copy.clone()], links: vec![] },
    );
    assert!(!people.vouches(dir.path(), "p_x", Some(&id)), "the copy");
    assert!(!people.vouches(dir.path(), "p_a", Some(&id)), "nor the original, while a copy exists");
    // Within one person too.
    people.people.remove("p_x");
    people.people.get_mut("p_a").unwrap().passkeys.push(copy);
    assert!(!people.vouches(dir.path(), "p_a", Some(&id)));
}

/// sc-9064: the phone app asks for a passkey again in the system sign-in sheet, which comes back to the app by its own
/// address. Only exactly its scheme with a plain path is allowed, and the way back carries nothing added.
#[tokio::test]
async fn a_passkey_asked_for_by_the_phone_app_comes_back_to_it_with_nothing_added() {
    for good in ["ai.fleetlayer.mobile:/fresh", "ai.fleetlayer.mobile:/share/done", "ai.fleetlayer.mobile:/"] {
        assert_eq!(web::safe_return(Some(good)), good, "{good}");
    }
    for bad in [
        "ai.fleetlayer.mobile://evil.example/x",
        "ai.fleetlayer.mobile:/x?code=1",
        "ai.fleetlayer.mobile:/x#t",
        "ai.fleetlayer.mobile:/%2F%2Fevil",
        "ai.fleetlayer.mobile:/../x",
        "ai.fleetlayer.mobile:/x y",
        "ai.fleetlayer.mobile:x",
        "AI.fleetlayer.mobile:/x",
        "ai.fleetlayer.mobile.evil:/x",
        "evil:/x",
        "javascript:/x",
    ] {
        assert_eq!(web::safe_return(Some(bad)), "/", "{bad:?}");
    }
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let dir = tempfile::tempdir().unwrap();
    let a = app(dir.path(), &control);
    let mut key = SoftPasskey::new(true);
    let cookie = register(&a, &mut key).await;
    let page = call(&a, "GET", "/login?return=ai.fleetlayer.mobile%3A%2Ffresh", Some(&cookie), None, "").await;
    assert!(page.text.contains("data-return=\"ai.fleetlayer.mobile:/fresh\""), "{}", page.text);
    let r = passkey_for(&a, &mut key, Some(&cookie), "ai.fleetlayer.mobile:/fresh", false).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["redirect"], "ai.fleetlayer.mobile:/fresh", "exactly the app's address, nothing added");
    // Even when the page is a device's (the yes is added only to /authorize).
    let r = passkey_for(&a, &mut key, Some(&cookie), "ai.fleetlayer.mobile:/fresh", true).await;
    assert_eq!(r.body["redirect"], "ai.fleetlayer.mobile:/fresh");
}

/// Nothing a browser lands on paints unstyled or white in dark mode (sc-9172): the sign-in page, the invite page, a
/// refusal, and an OAuth error that would otherwise be axum's plain text, as a styled page for a browser and the
/// same text for a script.
#[tokio::test]
async fn every_page_a_browser_lands_on_is_styled() {
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let dir = tempfile::tempdir().unwrap();
    let a = app(dir.path(), &control);
    let nav = |uri: &str| {
        Request::builder()
            .uri(uri)
            .header("sec-fetch-mode", "navigate")
            .header("accept", "text/html")
            .body(Body::empty())
            .unwrap()
    };
    for uri in ["/login", "/invite?code=nope", "/", "/nowhere", "/authorize", "/token", "/stepup"] {
        let resp = web::router(a.clone()).oneshot(nav(uri)).await.unwrap();
        let status = resp.status();
        if status.is_redirection() {
            continue;
        }
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        let page = String::from_utf8_lossy(&bytes);
        fleetlayer_web::check_page(&page, None).unwrap_or_else(|e| panic!("{uri} ({status}): {e}\n{page}"));
    }
    // A script asking the same keeps its plain answer (axum's empty 405).
    let r = call(&a, "GET", "/token", None, None, "").await;
    assert_eq!((r.status, r.text.as_str()), (StatusCode::METHOD_NOT_ALLOWED, ""));
}

/// A node's enrolment waits through a restart of the service (sc-9402: an auto-deploy dropped a link minutes before
/// the person opened it), kept by its code's hash, and is still confirmed once and dropped when it expires.
#[tokio::test]
async fn a_waiting_enrolment_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let aud = crate::workload::Audience { name: "openbao-workload".into(), lifetime_secs: 300 };
    let now = crate::store::now_ms();
    let w = crate::workload::Workload::open(dir.path(), vec![aud.clone()]).unwrap();
    let code = w.start_enrolment("agents", "pk".into(), "kid1", now).await.ok().flatten().unwrap();
    let gone = w.start_enrolment("old", "pk2".into(), "kid2", now - 31 * 60_000).await.ok().flatten().unwrap();
    // Asking again with the same key keeps the same request waiting (its link still works), from when it first asked.
    assert_eq!(w.start_enrolment("agents", "pk".into(), "kid1", now + 1_000).await.ok(), Some(None));
    let listed = w.waiting_enrolments(now + 1_000).await;
    assert_eq!(listed.len(), 1, "one request per key, and the lapsed one isn't listed");
    assert_eq!(listed[0].created, now, "it keeps when it first asked");
    let file = std::fs::read_to_string(dir.path().join("workload/enrolling.json")).unwrap();
    assert!(!file.contains(&code), "the file keeps only the code's hash");
    drop(w);
    let w = crate::workload::Workload::open(dir.path(), vec![aud.clone()]).unwrap();
    let e = w.enrolment(&code, now + 60_000).await.expect("still waiting after the restart");
    assert_eq!(e, w.enrolment(&code, now).await.unwrap());
    assert!(w.enrolment(&gone, now).await.is_none(), "an expired one isn't brought back");
    assert!(w.enrolment("not-a-code", now).await.is_none());
    assert!(w.take_enrolment(&code, now + 60_000).await.is_some());
    drop(w);
    let w = crate::workload::Workload::open(dir.path(), vec![aud]).unwrap();
    assert!(w.take_enrolment(&code, now + 60_000).await.is_none(), "taken once, and that's kept too");
    // A file it can't read (an older format) is set aside: the service still starts, with nothing waiting.
    drop(w);
    std::fs::write(dir.path().join("workload/enrolling.json"), b"{\"x\": 1}").unwrap();
    let aud = crate::workload::Audience { name: "openbao-workload".into(), lifetime_secs: 300 };
    let w = crate::workload::Workload::open(dir.path(), vec![aud]).unwrap();
    assert!(w.enrolment(&code, now).await.is_none());
    assert!(dir.path().join("workload/enrolling.json.unreadable").exists());
    assert!(w.start_enrolment("agents", "pk".into(), "kid1", now).await.is_ok());
}

#[path = "links_tests.rs"]
mod links;

#[path = "owner_tests.rs"]
mod owner;

#[path = "proxy_tests.rs"]
mod proxy;

#[path = "waiting_tests.rs"]
mod waiting;

#[tokio::test]
async fn someone_new_from_an_invite_is_welcomed_with_what_fleetlayer_is() {
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let dir = tempfile::tempdir().unwrap();
    let a = app(dir.path(), &control);
    const WHAT_IS: &str = "https://fleetlayer.ai/docs/what-is-fleetlayer/";
    // The invite page links to it.
    let page = call(&a, "GET", "/invite?code=good-invite", None, None, "").await;
    assert!(page.text.contains(&format!("href=\"{WHAT_IS}\"")), "{}", page.text);
    // Making the passkey goes to the welcome, which links to it.
    let mut key = SoftPasskey::new(true);
    let (cookie, next) = register_to(&a, &mut key).await;
    assert_eq!(next, "/?joined=1");
    let home = call(&a, "GET", &next, Some(&cookie), None, "").await;
    assert_eq!(home.status, StatusCode::OK, "{}", home.text);
    assert!(home.text.contains("<title>Welcome · Fleetlayer</title>"), "{}", home.text);
    assert!(home.text.contains(&format!("<a href=\"{WHAT_IS}\">")), "{}", home.text);
    // Signing in on another day is the ordinary page, without it.
    let home = call(&a, "GET", "/", Some(&cookie), None, "").await;
    assert!(home.text.contains("<title>Signed in · Fleetlayer</title>"), "{}", home.text);
    assert!(!home.text.contains(WHAT_IS), "{}", home.text);
    // Someone signed in already who joins with an invite is told too.
    let form = Some(Body::from("code=good-invite"));
    let joined = call(&a, "POST", "/invite/join", Some(&cookie), form, "application/x-www-form-urlencoded").await;
    assert_eq!(joined.status, StatusCode::OK, "{}", joined.text);
    assert!(joined.text.contains("joined · Fleetlayer</title>") && joined.text.contains(WHAT_IS), "{}", joined.text);
}

#[path = "devices_tests.rs"]
mod devices;

#[path = "messages_keys_tests.rs"]
mod messages_keys;

#[path = "puts_tests.rs"]
mod puts;

#[tokio::test]
async fn the_phone_apps_client_is_built_in_and_a_listed_one_takes_its_place() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("token"), "fls_x").unwrap();
    let build = |clients: Value| {
        let cfg = serde_json::from_value::<crate::Config>(json!({
            "dir": dir.path().join("state"), "issuer": "https://signin.example.com",
            "control_plane": "http://127.0.0.1:1", "token_file": dir.path().join("token"), "listen": "127.0.0.1:0",
            "clients": clients,
        }))
        .unwrap();
        crate::build(cfg, dir.path()).unwrap().0
    };
    let app = build(json!([]));
    let mobile = app.client("mobile").expect("built in");
    assert!(mobile.device);
    assert_eq!(mobile.redirect_uris, vec!["ai.fleetlayer.mobile:/signin".to_string()]);
    let app = build(json!([{"name": "mobile", "device": true, "redirect_uris": ["ai.example.app:/signin"]}]));
    assert_eq!(
        app.client("mobile").unwrap().redirect_uris,
        vec!["ai.example.app:/signin".to_string()],
        "the listed one"
    );
}

/// A hosted plane's address means the sign-in service doesn't take its word for nodes' keys unless set otherwise
/// (hosted audit, sc-11713); an address it can't read counts as hosted.
#[test]
fn a_hosted_planes_address_isnt_trusted_by_default() {
    assert!(crate::hosted_address("https://acme.fleetlayer.cloud"));
    assert!(!crate::hosted_address("https://fleet.example.com"));
    assert!(!crate::hosted_address("http://127.0.0.1:7700"));
    assert!(crate::hosted_address("not a url"));
}
