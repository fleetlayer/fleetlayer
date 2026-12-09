//! `fleetlayer-signin demo [--listen <addr>]`: the sign-in service's pages for a made-up person, for screenshots and
//! for trying the pages out. Alex Morgan, an admin of the "Home lab" fleet, is signed in on a browser that carries the
//! cookie `fleetlayer-signin=demo-session`, with three passkeys; a stand-in control plane, run inside the demo, answers
//! for the fleet: an invite (`/invite?code=demo-invite`), a request waiting for a passkey
//! (`/stepup?tenant=home&approval=ap_registry`), a new device asking to approve as Alex
//! (`/stepup?tenant=home&approval=ap_phone`), a service Alex may not use (`vault`), and two nodes waiting for their
//! keys to be confirmed (`/workload/confirm`). The clock is pinned to
//! 1 December 2026, so two runs show the same pages pixel for pixel.
//!
//! Nothing real: the passkeys are throwaway public keys made by a software authenticator (`demo-passkeys.json`), the
//! token-signing key is made in a throwaway folder, and no passkey ceremony can finish (no browser here holds the
//! private halves).

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Json;
use axum::routing::post;
use base64::Engine;
use serde_json::{Value, json};
use webauthn_rs::prelude::{Passkey, Url, Uuid};

use crate::store::{Credentials, People, Session, StoredPasskey, sha256_hex};
use crate::web;

/// Where the demo pins the clock: 1 December 2026, 12:00 UTC (the dashboard demo's moment).
pub const FROZEN_AT_MS: i64 = 1_796_126_400_000;

/// The cookie value that signs a browser in as the demo's person.
pub const SESSION: &str = "demo-session";

const PERSON: &str = "p_alex";
const DAY: i64 = 86_400_000;
const USAGE: &str = "usage: fleetlayer-signin demo [--listen <addr>]";

pub async fn run(args: &[String]) -> anyhow::Result<()> {
    let listen: SocketAddr = match args.iter().position(|a| a == "--listen") {
        Some(i) => args.get(i + 1).and_then(|a| a.parse().ok()).ok_or_else(|| anyhow::anyhow!("{USAGE}"))?,
        None => SocketAddr::from(([127, 0, 0, 1], 7699)),
    };
    anyhow::ensure!(
        listen.ip().is_loopback(),
        "the demo signs anyone in with its cookie, so only on loopback (127.0.0.1)"
    );
    let dir = std::env::temp_dir().join(format!("fleetlayer-signin-demo-{}", std::process::id()));
    let app = app(&dir, listen.port()).await?;
    let listener = tokio::net::TcpListener::bind(listen).await?;
    println!("A made-up sign-in service at http://localhost:{}/ (cookie fleetlayer-signin={SESSION})", listen.port());
    axum::serve(listener, web::router(app).into_make_service_with_connect_info::<SocketAddr>()).await?;
    Ok(())
}

/// The demo's app: its own throwaway folder under `dir`, a stand-in control plane, the person signed in.
pub async fn app(dir: &std::path::Path, port: u16) -> anyhow::Result<Arc<web::App>> {
    crate::store::freeze(FROZEN_AT_MS);
    let control = control_plane().await?;
    let issuer = format!("http://localhost:{port}");
    let client = |name: &str, label: &str, redirect: &str, device: bool| web::Client {
        name: name.into(),
        redirect_uris: vec![redirect.into()],
        secret: (!device).then(|| "demo".into()),
        post_logout_redirect_uris: vec![],
        backchannel_logout_uri: None,
        device,
        label: Some(label.into()),
    };
    let settings = web::Settings {
        issuer: issuer.clone(),
        origin: Url::parse(&issuer)?,
        passkey_domain: "localhost".into(),
        passkeys_fixed: false,
        clients: vec![
            client("dashboard", "the dashboard", "http://dashboard.localhost:7680/_/auth/callback", false),
            client("vault", "Vault", "https://vault.example.com/_/auth/callback", false),
        ],
        previous_issuers: vec![],
        forward: None,
        stepup_return_origins: vec![],
        dashboard: Some("http://dashboard.localhost:7680".into()),
        fleet: Some("https://fleet.example.com".into()),
        trusted_proxies: 0,
    };
    let store = crate::store::Store::open(dir)?;
    let keys = crate::keys::Keys::load_or_make(dir)?;
    let mut app =
        web::App::with_upstreams(settings, store, keys, crate::control::Control::new(&control, "demo"), vec![])?;
    // Two nodes waiting for their keys to be confirmed (`/workload/confirm`): build-1 asking with the key it uses with
    // the control plane, laptop with another one. Alex is a workload admin of the fleet.
    let w = crate::workload::Workload::open(dir, vec![])?;
    for (node, seed) in [("build-1", 1), ("laptop", 2)] {
        let k = node_key(seed);
        let _ = w.start_enrolment(node, k.public(), &k.fingerprint(), FROZEN_AT_MS - 600_000).await;
    }
    app.workload = Some(w);
    crate::admins::add(dir, "t_home", PERSON, "demo")?;
    let passkeys: Vec<Passkey> = serde_json::from_str(include_str!("demo-passkeys.json"))?;
    let at = FROZEN_AT_MS;
    let named = [("MacBook Air", 210, Some(0)), ("Pixel 9", 96, Some(2)), ("Password manager", 30, None)];
    let stored: Vec<StoredPasskey> = passkeys
        .into_iter()
        .zip(named)
        .map(|(passkey, (name, added, used))| StoredPasskey {
            passkey,
            user_id: Uuid::from_u128(0x5eed),
            added_at: at - added * DAY,
            last_used_at: used.map(|d| at - d * DAY - 3_600_000),
            name: Some(name.into()),
            held: false,
            how: None,
        })
        .collect();
    let this = crate::passkeys::id_of(&stored[0].passkey);
    let mut people = People::default();
    people
        .people
        .insert(PERSON.into(), Credentials { user_id: Uuid::from_u128(0x5eed), passkeys: stored, links: vec![] });
    *app.store.people.lock().await = people;
    app.store.sessions.lock().await.sessions.insert(
        sha256_hex(SESSION),
        Session {
            person: PERSON.into(),
            created_at: at - 3_600_000,
            expires_at: at + 14 * DAY,
            verified_at: at - 60_000,
            passkey: Some(this),
            via_tenant: None,
            clients: Default::default(),
            forward: Default::default(),
        },
    );
    Ok(Arc::new(app))
}

/// A made-up approver key's public half: base64 of a 65-byte uncompressed P-256 point, the same every run.
fn key(seed: u8) -> String {
    let bytes: Vec<u8> = std::iter::once(4).chain((0..64u8).map(|i| i.wrapping_mul(37).wrapping_add(seed))).collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// A made-up node key, the same every run.
fn node_key(seed: u8) -> fleetlayer_secrets::workload::NodeKey {
    fleetlayer_secrets::workload::NodeKey::from_seed([seed; 32])
}

/// The control plane's `/v1/signin/*`, standing in for one fleet, on a port of its own on loopback. Answers its
/// address.
async fn control_plane() -> anyhow::Result<String> {
    let person = json!({"id": PERSON, "display_name": "Alex Morgan", "tenants": [{
        "tenant": "t_home", "slug": "home", "name": "Home lab", "handle": "alex", "role": "admin",
        "teams": ["infra"], "groups": ["home", "home/infra", "home/role:admin"]}]});
    let router = axum::Router::new()
        .route(
            "/v1/signin/person",
            post(move |Json(b): Json<Value>| {
                let p = person.clone();
                async move {
                    if b["person"] == PERSON {
                        (axum::http::StatusCode::OK, Json(p))
                    } else {
                        (axum::http::StatusCode::NOT_FOUND, Json(json!({})))
                    }
                }
            }),
        )
        .route(
            "/v1/signin/invite_check",
            post(|Json(b): Json<Value>| async move {
                if b["code"] == "demo-invite" {
                    (
                        axum::http::StatusCode::OK,
                        json!({"tenant": "t_home", "tenant_name": "Home lab", "handle": "jordan", "role": "member",
                            "for_person": false})
                        .to_string(),
                    )
                } else {
                    (axum::http::StatusCode::BAD_REQUEST, "that invite doesn't exist".into())
                }
            }),
        )
        .route(
            "/v1/signin/approval_view",
            post(|Json(b): Json<Value>| async move {
                let created = FROZEN_AT_MS - 90_000;
                let view = match (b["tenant"].as_str(), b["approval"].as_str()) {
                    (Some("home" | "t_home"), Some("ap_registry")) => json!({"id": "ap_registry",
                        "from": "release@build-1", "verb": "read", "to": "secret:openbao/kv/release/registry-token",
                        "detail": "Push the v0.5.0 images to the registry.", "status": "pending", "holdMs": 900_000,
                        "createdAt": created}),
                    (Some("home" | "t_home"), Some("ap_phone")) => json!({"id": "ap_phone", "from": "person:alex",
                        "verb": "enroll", "to": "approver:alex/apk_2", "detail": "Approve as Alex from this phone",
                        "status": "pending", "holdMs": 0, "createdAt": created,
                        "approverKey": {"id": "apk_2", "name": "Alex's Pixel 9", "node": "phone",
                            "signKey": key(1), "readKey": key(2)}}),
                    _ => return (axum::http::StatusCode::NOT_FOUND, Json(json!({}))),
                };
                (axum::http::StatusCode::OK, Json(view))
            }),
        )
        .route(
            "/v1/signin/check",
            post(|Json(b): Json<Value>| async move {
                let ok = b["who"] == PERSON && b["can"] == "sign_in" && b["to"] == "service:dashboard";
                let to = b["to"].as_str().unwrap_or("").to_string();
                Json(json!({"allowed": ok, "rules": if ok { vec!["allow[0]"] } else { vec![] },
                "reason": if ok { "allow[0]".to_string() } else {
                    format!("person:alex may not sign_in {to} (access control: no rule allows it)")
                }}))
            }),
        )
        .route(
            "/v1/signin/workload_check",
            post(|Json(b): Json<Value>| async move {
                // build-1 proved the key it asks with; laptop proved another (seed 3).
                let sign_key = match b["node"].as_str() {
                    Some("build-1") => node_key(1).public(),
                    _ => node_key(3).public(),
                };
                Json(json!({"allowed": b["tenant"] == "t_home", "enrolled": true, "tenantSlug": "home",
                    "enrolment": "e1", "owner": "person:alex", "ownerId": PERSON, "signKey": sign_key}))
            }),
        )
        .route("/healthz", axum::routing::get(|| async { "ok" }))
        // What the sign-in service reports (events, passkeys used): taken and dropped.
        .route("/v1/signin/event", post(|| async { Json(json!({})) }))
        .route("/v1/signin/passkey", post(|| async { Json(json!({})) }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, router).await {
            tracing::error!("the demo's stand-in control plane stopped: {e}");
        }
    });
    Ok(format!("http://{addr}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, header};
    use tower::ServiceExt;

    async fn get(app: &Arc<web::App>, uri: &str, signed_in: bool) -> (u16, String) {
        let mut req = Request::builder().uri(uri);
        if signed_in {
            req = req.header(header::COOKIE, format!("fleetlayer-signin={SESSION}"));
        }
        let res = web::router(app.clone()).oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
        let status = res.status().as_u16();
        let body = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    /// Each page the screenshots show, from the demo's made-up person and fleet, in Fleetlayer's styled page.
    #[tokio::test]
    async fn the_demo_shows_each_page_for_its_made_up_person() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path(), 7699).await.unwrap();
        let challenge = "a-challenge-of-at-least-forty-three-characters-long-01234";
        let vault = format!(
            "/authorize?response_type=code&client_id=vault&redirect_uri=https%3A%2F%2Fvault.example.com%2F_%2Fauth%2Fcallback\
             &scope=openid&state=s&code_challenge={challenge}&code_challenge_method=S256"
        );
        for (uri, signed_in, status, want) in [
            ("/login", false, 200, "Sign in with a passkey"),
            ("/invite?code=demo-invite", false, 200, "Join Home lab"),
            ("/", true, 200, "Alex Morgan"),
            ("/account/passkeys", true, 200, "Pixel 9"),
            ("/stepup?tenant=home&approval=ap_registry", true, 200, "Push the v0.5.0 images"),
            ("/stepup?tenant=home&approval=ap_phone", true, 200, "Is this your device?"),
            (vault.as_str(), true, 403, "You don't have access to <b>vault</b>"),
            ("/workload/confirm", true, 200, "Confirm 1 machine"),
        ] {
            let (got, html) = get(&app, uri, signed_in).await;
            assert_eq!(got, status, "{uri}: {html}");
            assert!(html.contains(want), "{uri}: {want:?} isn't on the page");
            fleetlayer_web::check_page(&html, None).unwrap_or_else(|e| panic!("{uri}: {e}"));
        }
        let (_, passkeys) = get(&app, "/account/passkeys", true).await;
        assert_eq!(passkeys.matches("This device").count(), 1, "the session's passkey is marked");
        assert!(passkeys.contains("Added 5 May · Last used today"), "dates from the pinned clock");
    }
}
