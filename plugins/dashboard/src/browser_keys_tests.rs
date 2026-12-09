use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use axum::body::Body;
use axum::extract::Path;
use axum::http::{Request, StatusCode, header};
use axum::routing::{get, post};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::*;
use crate::auth::Auth;
use crate::web::{App, router};

/// The test vector's browser key (`docs/browser-keys.md`), in two halves for the secret scanners.
fn vector() -> String {
    format!("{}{}", "BM4NSUEPcqvdXqYZl0hPk_t8PyYmSVJjjjFJh0avbrmwea", "-DkGxwP6SFy1G8Q0Kxw2GVG8pm9O8H2QNr8SRfhbk")
}

const ORIGIN: &str = "https://dash.example";

#[test]
fn a_key_is_named_and_shown_as_the_control_plane_and_the_app_name_and_show_it() {
    let key = public_key(&vector()).unwrap();
    assert_eq!(kid_of(&key), "vysgf2x263gw63rb");
    assert_eq!(fingerprint(&key), "ae24 62ea faf6 cd6f 6e21 c9ae 5cb1 3ad5");
    assert_eq!(DEMO_KEY, vector());
    // Not a P-256 point: too short, compressed, or not base64url
    assert!(public_key("AAAA").is_none());
    assert!(public_key(&format!("A{}", &vector()[1..])).is_none());
    assert!(public_key("not base64!").is_none());
}

#[test]
fn the_origin_is_written_as_a_browser_writes_it() {
    assert_eq!(Browser::new("https://Dash.Example:443/x").unwrap().origin, ORIGIN);
    assert_eq!(Browser::new("http://localhost:7690/").unwrap().origin, "http://localhost:7690");
    assert!(Browser::new("dash.example").is_err());
    assert!(Browser::new("https://user@dash.example").is_err());
}

#[test]
fn a_label_is_safe_to_show_and_the_code_says_everything_the_app_needs() {
    assert_eq!(label("  Chrome\u{202e} on\u{200b} Mac\n"), "Chrome on Mac");
    assert_eq!(label("\u{2066}\u{feff} "), "A browser");
    assert!(label(&"é".repeat(100)).len() <= MAX_LABEL);
    let text = code("fp_x", "a-b_c", ORIGIN, "Chrome on Mac");
    assert_eq!(text, "fleetlayer-browser:1?plane=fp_x&key=a-b_c&origin=https%3A%2F%2Fdash.example&label=Chrome+on+Mac");
    let svg = qr_svg(&text);
    assert!(svg.starts_with("<svg class=\"pair-qr\""), "{svg}");
    assert!(!svg.contains("<?xml"));
}

/// A control plane that knows one browser key: it signs in with the signature "good", until it's revoked.
struct Fake {
    url: String,
    revoked: Arc<AtomicBool>,
    asked: Arc<AtomicUsize>,
    origins: Arc<std::sync::Mutex<Vec<String>>>,
}

async fn fake() -> Fake {
    let (revoked, asked) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
    let origins = Arc::new(std::sync::Mutex::new(Vec::new()));
    let kid = kid_of(&public_key(&vector()).unwrap());
    let (k1, k2, r1, r2, r3, a) =
        (kid.clone(), kid.clone(), revoked.clone(), revoked.clone(), revoked.clone(), asked.clone());
    let o = origins.clone();
    let refused = || (StatusCode::FORBIDDEN, "that browser key can't sign in").into_response();
    let router = axum::Router::new()
        .route("/v1/token", get(|| async { Json(json!({"scope": "view", "tenant": "t_home", "tenantSlug": "home"})) }))
        .route("/.well-known/fleetlayer-plane-root", get(|| async { Json(json!({"plane": "fp_test"})) }))
        .route(
            "/v1/browser_keys/challenge",
            post(move |Json(b): Json<Value>| async move {
                if b["kid"] != k1.as_str() || r1.load(Ordering::SeqCst) {
                    return refused();
                }
                Json(json!({"challenge": "ch", "plane": "fp_test", "expiresAt": 1})).into_response()
            }),
        )
        .route(
            "/v1/browser_keys/verify",
            post(move |Json(b): Json<Value>| async move {
                o.lock().unwrap().push(b["origin"].as_str().unwrap_or_default().to_string());
                if b["kid"] != k2.as_str() || b["sig"] != "good" || b["challenge"] != "ch" || r2.load(Ordering::SeqCst)
                {
                    return refused();
                }
                Json(json!({"person": "p_sam", "handle": "sam"})).into_response()
            }),
        )
        .route(
            "/v1/browser_keys/{kid}/status",
            get(move |Path(k): Path<String>| async move {
                a.fetch_add(1, Ordering::SeqCst);
                if k != kid || r3.load(Ordering::SeqCst) {
                    return refused();
                }
                Json(json!({"person": "p_sam", "handle": "sam"})).into_response()
            }),
        );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, router).await.unwrap() });
    Fake { url, revoked, asked, origins }
}

fn app_on(url: &str) -> Arc<App> {
    let auth = Auth::new(None, None, None, "dashboard".into(), true).unwrap();
    let control = crate::control::Control::new(url, "t").unwrap();
    let mut app = App::new(Source::Control(control), auth, Some(ORIGIN.into()), vec![]);
    app.view_only = true;
    app.browser = Some(Browser::new(ORIGIN).unwrap());
    Arc::new(app)
}

async fn send(app: &Arc<App>, req: Request<Body>) -> (StatusCode, axum::http::HeaderMap, String) {
    let r = router(app.clone()).oneshot(req).await.unwrap();
    let (status, headers) = (r.status(), r.headers().clone());
    let b = axum::body::to_bytes(r.into_body(), 1 << 22).await.unwrap();
    (status, headers, String::from_utf8_lossy(&b).into())
}

fn post_json(path: &str, origin: Option<&str>, body: Value) -> Request<Body> {
    let mut req = Request::post(path).header(header::CONTENT_TYPE, "application/json");
    if let Some(o) = origin {
        req = req.header(header::ORIGIN, o);
    }
    req.body(Body::from(body.to_string())).unwrap()
}

fn get_with(path: &str, cookie: Option<&str>) -> Request<Body> {
    let mut req = Request::get(path);
    if let Some(c) = cookie {
        req = req.header(header::COOKIE, c);
    }
    req.body(Body::empty()).unwrap()
}

#[tokio::test]
async fn a_paired_browser_signs_in_for_the_dashboards_own_origin_and_a_revoked_key_signs_it_out() {
    let f = fake().await;
    let app = app_on(&f.url);
    let key = vector();

    // Signed out: the sign-in page sends the browser to its key
    let (status, h, _) = send(&app, get_with("/", None)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (status, h2, _) = send(&app, get_with(h[header::LOCATION].to_str().unwrap(), None)).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{h:?}");
    assert!(h2[header::LOCATION].to_str().unwrap().starts_with("/_/browser?next="), "{h2:?}");

    // Only the dashboard's own page asks
    for origin in [None, Some("https://evil.example")] {
        let (status, _, _) = send(&app, post_json("/_/browser/challenge", origin, json!({"key": key}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    let form = Request::post("/_/browser/challenge")
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Body::from(json!({"key": key}).to_string()))
        .unwrap();
    assert_ne!(send(&app, form).await.0, StatusCode::OK);

    // The code for the app names the plane, the key and this dashboard's origin
    let (status, _, b) =
        send(&app, post_json("/_/browser/code", Some(ORIGIN), json!({"key": key, "label": "Chrome"}))).await;
    assert_eq!(status, StatusCode::OK, "{b}");
    let c: Value = serde_json::from_str(&b).unwrap();
    assert_eq!(c["code"], code("fp_test", &key, ORIGIN, "Chrome"));
    assert_eq!(c["fingerprint"], "ae24 62ea faf6 cd6f 6e21 c9ae 5cb1 3ad5");

    // A key the control plane doesn't know isn't paired; a bad signature doesn't sign in
    let other = format!("BA{}", &key[2..]);
    let (status, _, b) = send(&app, post_json("/_/browser/challenge", Some(ORIGIN), json!({"key": other}))).await;
    assert_eq!((status, b.as_str()), (StatusCode::FORBIDDEN, r#"{"paired":false}"#));
    let (status, _, b) = send(&app, post_json("/_/browser/challenge", Some(ORIGIN), json!({"key": key}))).await;
    let c: Value = serde_json::from_str(&b).unwrap();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (c["plane"].as_str(), c["origin"].as_str(), c["kid"].as_str()),
        (Some("fp_test"), Some(ORIGIN), Some("vysgf2x263gw63rb"))
    );
    let bad = json!({"key": key, "challenge": "ch", "sig": "bad"});
    let (status, h, _) = send(&app, post_json("/_/browser/verify", Some(ORIGIN), bad)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(h.get(header::SET_COOKIE).is_none());
    // A browser can't name another origin: the dashboard sends its own
    let sneaky = json!({"key": key, "challenge": "ch", "sig": "good", "origin": "https://evil.example"});
    assert_ne!(send(&app, post_json("/_/browser/verify", Some(ORIGIN), sneaky)).await.0, StatusCode::OK);

    let good = json!({"key": key, "challenge": "ch", "sig": "good"});
    let (status, h, _) = send(&app, post_json("/_/browser/verify", Some(ORIGIN), good)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(f.origins.lock().unwrap().iter().all(|o| o == ORIGIN));
    let set = h[header::SET_COOKIE].to_str().unwrap();
    assert!(set.contains("HttpOnly") && set.contains("SameSite=Strict") && set.contains("Secure"), "{set}");
    let cookie = set.split(';').next().unwrap().to_string();

    // Signed in: a page is shown, the key rechecked once and remembered for a minute
    let (status, _, b) = send(&app, get_with("/machines", Some(&cookie))).await;
    assert_ne!(status, StatusCode::SEE_OTHER, "{b}");
    send(&app, get_with("/machines", Some(&cookie))).await;
    assert_eq!(f.asked.load(Ordering::SeqCst), 1);
    let v = app.auth.viewer(&get_with("/", Some(&cookie)).headers().clone()).await.unwrap();
    assert_eq!(v.person.as_ref().map(|p| (p.sub.as_str(), p.tenant.as_str())), Some(("p_sam", "t_home")));
    assert_eq!(app.auth.may_act(&v).await, crate::auth::Access::No);

    // Revoked: the next recheck says no, which ends the session and sends the browser back to its key
    f.revoked.store(true, Ordering::SeqCst);
    let kid = v.browser_key.clone().unwrap();
    assert_eq!(
        app.auth.browser_may_view(&kid, super::status(&app, &kid)).await,
        crate::auth::Access::Yes,
        "remembered"
    );
    // (A dashboard that hasn't asked within the minute)
    let fresh = app_on(&f.url);
    let sid = fresh.auth.start_browser(v.person.clone().unwrap(), kid.clone()).await;
    let cookie = format!("{}={sid}", crate::auth::COOKIE);
    let (status, h, _) = send(&fresh, get_with("/machines", Some(&cookie))).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(h[header::LOCATION], "/_/browser?next=%2Fmachines");
    assert!(fresh.auth.viewer(&get_with("/", Some(&cookie)).headers().clone()).await.is_none(), "the session ended");
}

#[tokio::test]
async fn the_recheck_says_cant_tell_when_the_control_plane_is_down_and_no_to_a_malformed_key() {
    let app = app_on("http://127.0.0.1:9");
    assert!(status(&app, "vysgf2x263gw63rb").await.is_err());
    assert_eq!(status(&app, "../token").await, Ok(false));
    assert_eq!(status(&app, "VYSGF2X263GW63RB").await, Ok(false));
    let auth = Auth::new(None, None, None, "dashboard".into(), true).unwrap();
    assert!(matches!(
        auth.browser_may_view("vysgf2x263gw63rb", status(&app, "vysgf2x263gw63rb")).await,
        crate::auth::Access::CantTell(_)
    ));
}

#[tokio::test]
async fn the_pairing_page_is_styled_and_the_demo_shows_a_code() {
    let f = fake().await;
    let (status, h, b) = send(&app_on(&f.url), get_with("/_/browser?next=/machines", None)).await;
    assert_eq!(status, StatusCode::OK);
    fleetlayer_web::check_page(&b, Some("/_/assets/dashboard.css")).unwrap();
    assert!(b.contains(r#"<script src="/_/assets/browser-key.js" defer>"#) && b.contains(r#"data-next="/machines""#));
    let csp = h[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
    assert!(csp.split(';').any(|d| d.trim() == "script-src 'self'"), "{csp}");
    let (status, _, js) = send(&app_on(&f.url), get_with("/_/assets/browser-key.js", None)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(js.contains("generateKey") && js.contains("fleetlayer browser login v1"));

    let mut demo = App::new(Source::Demo(crate::demo::Demo::new()), Auth::open(), None, vec![]);
    demo.view_only = true;
    let (status, _, b) = send(&Arc::new(demo), get_with("/_/browser", None)).await;
    assert_eq!(status, StatusCode::OK);
    fleetlayer_web::check_page(&b, Some("/_/assets/dashboard.css")).unwrap();
    assert!(b.contains("<svg class=\"pair-qr\"") && b.contains("ae24 62ea faf6 cd6f"), "{b}");
}

/// `demo --browser-keys`: a hosted plane's dashboard as its owner sees it, view-only and signed in with a browser key.
#[tokio::test]
async fn the_browser_keys_demo_shows_a_person_signed_in_who_only_looks() {
    let mut demo = App::new(Source::Demo(crate::demo::Demo::new()), Auth::open_as_browser(), None, vec![]);
    demo.view_only = true;
    let demo = Arc::new(demo);
    let (status, _, b) = send(&demo, get_with("/", None)).await;
    assert_eq!(status, StatusCode::OK);
    fleetlayer_web::check_page(&b, Some("/_/assets/dashboard.css")).unwrap();
    assert!(b.contains(r#"<span class="who-name">sam</span>"#), "{b}");
    let v = demo.auth.viewer(&axum::http::HeaderMap::new()).await.unwrap();
    assert_eq!(demo.auth.may_act(&v).await, crate::auth::Access::No);
    let (status, _, _) = send(&demo, post_json("/_/browser/verify", Some(ORIGIN), json!({}))).await;
    assert_ne!(status, StatusCode::OK);
}

/// The review's fixes: no way out to another site through `next`, a limit per address, and a signed-out browser that
/// stays signed out until asked.
#[tokio::test]
async fn next_stays_on_the_dashboard_each_address_is_limited_and_signing_out_sticks() {
    for sneaky in ["/\t/evil.example", "/\n/evil.example", "/ /evil.example", "//evil.example", "https://evil.example"]
    {
        assert_eq!(crate::web::safe_next(Some(sneaky)), "/", "{sneaky:?}");
    }
    assert_eq!(crate::web::safe_next(Some("/machines?x=1")), "/machines?x=1");

    let f = fake().await;
    let app = app_on(&f.url);
    let key = vector();
    for _ in 0..PER_MINUTE {
        let (status, _, _) = send(&app, post_json("/_/browser/challenge", Some(ORIGIN), json!({"key": key}))).await;
        assert_eq!(status, StatusCode::OK);
    }
    let (status, _, _) = send(&app, post_json("/_/browser/challenge", Some(ORIGIN), json!({"key": key}))).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);

    let (status, _, b) = send(&app, get_with("/_/signed-out", None)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(b.contains(r#"<div id="signed-out" hidden>"#) && b.contains("browser-key.js"), "{b}");
    fleetlayer_web::check_page(&b, Some("/_/assets/dashboard.css")).unwrap();
}

/// A view token reads only as a person, so the health check asks whether the control plane takes the token, not for the
/// fleet (which it refuses a view token without a person): ready while it answers, and not ready once it hasn't for
/// longer than a restart takes (sc-11863), or at once when it refuses the token (sc-11879).
#[tokio::test]
async fn a_view_token_dashboard_is_healthy_while_the_control_plane_takes_its_token() {
    let f = fake().await;
    let (status, _, body) = send(&app_on(&f.url), get_with("/healthz", None)).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "ok"));
    let down = app_on("http://127.0.0.1:1");
    let (status, _, _) = send(&down, get_with("/healthz", None)).await;
    assert_eq!(status, StatusCode::OK, "a plane just gone may be restarting");
    down.failing_since_for_test("no answer", std::time::Duration::from_secs(180));
    let (status, _, _) = send(&down, get_with("/healthz", None)).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);

    // A plane that's up and refuses the token won't change its mind: not ready at once (sc-11879). One rate-limiting
    // everyone reconnecting after a restart (429) isn't a bad token: it waits out the grace like a restart.
    let (status, _, body) = send(&app_on(&answering(StatusCode::UNAUTHORIZED).await), get_with("/healthz", None)).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    let busy = answering(StatusCode::TOO_MANY_REQUESTS).await;
    let (status, _, body) = send(&app_on(&busy), get_with("/healthz", None)).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "ok"));
}

/// A control plane that answers every request with `status`, at the URL returned.
async fn answering(status: StatusCode) -> String {
    let router = axum::Router::new().fallback(move || async move { (status, "no").into_response() });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await });
    url
}

/// An older question's "yes" arriving after a newer one's "no" doesn't undo it, nor keep a session started in between
/// (the browser-keys model in docs/internals.md found it: a sign-in still in flight, then the late "yes").
#[tokio::test]
async fn a_late_yes_to_an_older_question_never_undoes_a_newer_no() {
    let auth = Arc::new(Auth::new(None, None, None, "dashboard".into(), true).unwrap());
    let (send_old, old) = tokio::sync::oneshot::channel::<Result<bool, String>>();
    let first = {
        let auth = auth.clone();
        tokio::spawn(async move { auth.browser_may_view("k", async { old.await.unwrap() }).await })
    };
    tokio::task::yield_now().await;
    while auth.browser_asks.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    assert_eq!(auth.browser_may_view("k", async { Ok(false) }).await, crate::auth::Access::No);
    let person =
        fleetlayer_oidc::Person { sub: "p_sam".into(), tenant: "home".into(), handle: None, name: None, sid: None };
    let sid = auth.start_browser(person, "k".into()).await;
    send_old.send(Ok(true)).unwrap();
    assert_eq!(first.await.unwrap(), crate::auth::Access::No, "the older yes is dropped");
    assert_eq!(auth.browser_may_view("k", async { Ok(true) }).await, crate::auth::Access::No, "the no stays cached");
    assert!(!auth.sessions.lock().await.contains(&sid), "and the session started in between is ended");
}
