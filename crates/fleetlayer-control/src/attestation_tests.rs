//! The plane's revocation list: kept only when it may replace the last good one (never empty, never older, never
//! less than half), kept across restarts, a key leaving it audited, `/healthz` told when it's stale, and Android
//! confirmations paused (never opened) once it's too old.

use std::sync::Arc;

use axum::http::header;
use axum::response::IntoResponse;
use fleetlayer_plane::attestation::AndroidApp;

use super::*;
use crate::browser_keys::tests::planted;

const NOW: i64 = 1_796_860_800; // 10 Dec 2026
const HOUR: i64 = 3600;

/// What the test server answers: a body and its Last-Modified.
#[derive(Clone, Default)]
struct Answer(Arc<Mutex<(String, Option<String>)>>);

impl Answer {
    fn set(&self, serials: &[&str], last_modified: Option<&str>) {
        let entries: serde_json::Map<String, serde_json::Value> =
            serials.iter().map(|s| ((*s).to_string(), json!({"status": "REVOKED"}))).collect();
        *self.0.lock().unwrap() = (json!({"entries": entries}).to_string(), last_modified.map(Into::into));
    }

    fn raw(&self, body: &str) {
        self.0.lock().unwrap().0 = body.into();
    }
}

async fn server(answer: Answer) -> String {
    let app = axum::Router::new().route(
        "/status",
        axum::routing::get(move || {
            let answer = answer.clone();
            async move {
                let (body, lm) = answer.0.lock().unwrap().clone();
                let mut r = body.into_response();
                if let Some(lm) = lm {
                    r.headers_mut().insert(header::LAST_MODIFIED, lm.parse().unwrap());
                }
                r
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}/status")
}

fn settings(url: &str) -> Settings {
    let mut pins = Pins::production();
    pins.android_apps = vec![AndroidApp { package: "ai.example.app".into(), digests: vec!["ab".repeat(32)] }];
    Settings { pins, status_url: url.into() }
}

const MON: &str = "Mon, 07 Dec 2026 12:00:00 GMT";
const TUE: &str = "Tue, 08 Dec 2026 18:48:00 GMT";

#[tokio::test]
async fn the_list_is_kept_only_when_it_may_replace_the_last_good_one() {
    let (app, _) = planted().await;
    let answer = Answer::default();
    let url = server(answer.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let lists = Lists::new(Some(settings(&url)), Some(dir.path())).plain_http();
    assert!(lists.fetches());
    assert!(lists.problems(NOW)[0].contains("hasn't been fetched yet"));

    let serials: Vec<String> = (1..=10).map(|n| format!("{n:x}a")).collect();
    let all: Vec<&str> = serials.iter().map(String::as_str).collect();
    answer.set(&all, Some(TUE));
    lists.fetch(&app, NOW).await.unwrap();
    assert_eq!(lists.revocations().unwrap().len(), 10);
    assert!(lists.problems(NOW).is_empty());

    // Older than the kept one: a stale cache or a wrong mirror.
    answer.set(&all[..9], Some(MON));
    assert!(lists.fetch(&app, NOW + HOUR).await.unwrap_err().contains("before the kept one"));
    // Less than half of it.
    answer.set(&all[..4], Some(TUE));
    assert!(lists.fetch(&app, NOW + HOUR).await.unwrap_err().contains("4 entries against 10"));
    // Undated (a Date header doesn't count), or dated ahead of the clock, which would refuse every real list after it.
    answer.set(&all, None);
    assert!(lists.fetch(&app, NOW + HOUR).await.unwrap_err().contains("no Last-Modified"));
    answer.set(&all, Some("Fri, 11 Dec 2026 12:00:00 GMT"));
    assert!(lists.fetch(&app, NOW + HOUR).await.unwrap_err().contains("ahead of now"));
    // Empty, and not Google's format.
    answer.set(&[], Some(TUE));
    assert!(lists.fetch(&app, NOW + HOUR).await.unwrap_err().contains("empty"));
    answer.raw(r#"{"entries": {"zz": {"status": "REVOKED"}}}"#);
    assert!(lists.fetch(&app, NOW + HOUR).await.unwrap_err().contains("isn't a serial"));
    answer.raw(r#"{"entries": {"1a": {}}}"#);
    assert!(lists.fetch(&app, NOW + HOUR).await.is_err());
    // Each refusal kept the good list, as fetched.
    let kept = lists.revocations().unwrap();
    assert_eq!((kept.len(), kept.fetched_at()), (10, NOW));

    // A real update with one key gone: taken, and the key that left is audited.
    answer.set(&all[1..], Some(TUE));
    lists.fetch(&app, NOW + 2 * HOUR).await.unwrap();
    assert_eq!(lists.revocations().unwrap().len(), 9);
    let audited: Vec<String> = sqlx::query_scalar("SELECT target FROM audit_log WHERE verb = 'attestation.unrevoked'")
        .fetch_all(&app.db)
        .await
        .unwrap();
    assert_eq!(audited, ["serial:1a"]);

    // Kept across a restart.
    let again = Lists::new(Some(settings(&url)), Some(dir.path()));
    let kept = again.revocations().unwrap();
    assert_eq!((kept.len(), kept.fetched_at()), (9, NOW + 2 * HOUR));
}

#[tokio::test]
async fn a_stale_list_is_a_health_problem_then_pauses_android_confirmations() {
    let (app, _) = planted().await;
    let answer = Answer::default();
    let url = server(answer.clone()).await;
    let lists = Lists::new(Some(settings(&url)), None).plain_http();
    answer.set(&["1a", "2b"], Some(TUE));
    lists.fetch(&app, NOW).await.unwrap();
    assert!(lists.problems(NOW + 30 * HOUR).is_empty());
    let stale = lists.problems(NOW + 31 * HOUR);
    assert!(stale[0].contains("31 hours ago") && stale[0].contains("at 72 hours"), "{stale:?}");
    // A refused fetch says why.
    answer.set(&[], Some(TUE));
    let _ = lists.fetch(&app, NOW + 31 * HOUR).await;
    assert!(lists.problems(NOW + 31 * HOUR)[0].contains("The last fetch failed: the list was empty"));
}

/// The list isn't signed, so HTTPS is all that vouches for it: the plane's client never speaks plain HTTP. reqwest's
/// `https_only` checks every URL it requests, redirects included, so an https address redirecting to http is refused
/// by the same check.
#[tokio::test]
async fn the_list_is_fetched_over_https_only() {
    let (app, _) = planted().await;
    let answer = Answer::default();
    answer.set(&["1a"], Some(TUE));
    let url = server(answer).await;
    let lists = Lists::new(Some(settings(&url)), None);
    let e = lists.fetch(&app, NOW).await.unwrap_err();
    assert!(e.contains("couldn't fetch"), "{e}");
    assert!(lists.revocations().is_none());
}

#[test]
fn a_plane_without_android_apps_fetches_nothing_and_reports_nothing() {
    let mut s = settings("https://example.invalid/");
    s.pins.android_apps.clear();
    let lists = Lists::new(Some(s), None);
    assert!(!lists.fetches() && lists.problems(NOW).is_empty());
    let none = Lists::new(None, None);
    assert!(!none.fetches() && none.problems(NOW).is_empty());
}

#[test]
fn the_setting_takes_only_release_pins_it_can_read() {
    let parse = |y: &str| crate::settings::Settings::parse(y);
    let ok = parse(
        "device_chains: true\nattestation:\n  apple_apps: [{kind: phone, appId: ABCDE12345.ai.example.app}]\n  \
         android_apps: [{package: ai.example.app, digests: [\"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\"]}]\n",
    )
    .unwrap();
    let a = ok.attestation.unwrap();
    assert_eq!((a.pins.apple_apps.len(), a.pins.android_apps.len(), a.status_url.as_str()), (1, 1, GOOGLE));
    assert_eq!(a.pins.android_roots, Pins::production().android_roots);
    for (bad, why) in [
        ("attestation:\n  apple_apps: [{kind: phone, appId: ABCDE12345.ai.example.app}]\n", "needs device_chains"),
        ("device_chains: true\nattestation: {}\n", "at least one app"),
        (
            "device_chains: true\nattestation:\n  apple_apps: [{kind: phone, appId: ai.example.app}]\n",
            "isn't an App ID",
        ),
        (
            "device_chains: true\nattestation:\n  apple_apps: [{kind: cli, appId: ABCDE12345.ai.example}]\n",
            "phone or a mac",
        ),
        ("device_chains: true\nattestation:\n  android_apps: [{package: a.b, digests: [\"AB\"]}]\n", "lowercase hex"),
        ("device_chains: true\nattestation:\n  android_apps: [{package: a.b, digests: []}]\n", "digests"),
        (
            "device_chains: true\nattestation:\n  apple_apps: [{kind: mac, appId: ABCDE12345.a}]\n  status_url: http://x/\n",
            "https://",
        ),
        (
            "device_chains: true\nattestation:\n  apple_apps: [{kind: mac, appId: ABCDE12345.a, team: x}]\n",
            "unknown field",
        ),
    ] {
        let e = parse(bad).unwrap_err().to_string();
        assert!(e.contains(why), "{bad}: {e}");
    }
}
