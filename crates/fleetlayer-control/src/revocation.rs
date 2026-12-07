//! Revocation, measured (sc-9906). Every [`CANARY_EVERY`] the control plane makes a throwaway API token and, when the
//! tenant has a person to hold one, a throwaway device; opens a long-poll with each (`GET /v1/events?wait=`, `GET
//! /v1/fleet?wait=`); revokes it; and times how long the open request takes to be refused, then checks a new request
//! is refused at once. Over [`TARGET`], a request still answered after its credential went, or no measurement for
//! three rounds is a `/healthz` problem, which the heartbeat carries to the alerts. Each result is also published as a
//! `revocation.canary` reading from `control-plane`.
//!
//! The admin token file is re-read here too ([`AdminToken`]), so replacing or emptying it takes effect within
//! [`ADMIN_RELOAD_EVERY`].

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use serde_json::{Value, json};

use crate::App;
use crate::db::{self, DEFAULT_TENANT};

/// How often the canary runs.
pub const CANARY_EVERY: Duration = Duration::from_secs(5 * 60);
/// The longest an open request may outlive its credential.
pub const TARGET: Duration = Duration::from_secs(15);
/// How often a waiting long-poll checks that what made it is still allowed (`api::get_events`,
/// `devices::fleet_when_changed`).
#[cfg(not(test))]
pub const RECHECK_WAIT: Duration = Duration::from_secs(5);
#[cfg(test)]
pub const RECHECK_WAIT: Duration = Duration::from_millis(200);
/// How often the admin token file is read again.
pub const ADMIN_RELOAD_EVERY: Duration = Duration::from_secs(10);
/// The node readings from the control plane itself are published as.
const READING_NODE: &str = "control-plane";
/// The longest the canary waits for an open request to end.
const GIVE_UP: Duration = Duration::from_secs(90);

/// The newest result of each kind of canary, for `/healthz`.
#[derive(Debug, Default)]
pub struct Canary {
    /// When the canary started (milliseconds), so a server just up isn't stale.
    pub started: Option<i64>,
    pub token: Option<Measured>,
    pub device: Option<Measured>,
}

/// One canary's result.
#[derive(Debug, Clone, PartialEq)]
pub struct Measured {
    /// When it ran (milliseconds).
    pub at: i64,
    /// How long the open request lasted after the revocation, or what went wrong (a problem).
    pub outcome: Result<Duration, String>,
    /// True when it couldn't be measured this round for a reason that isn't a fault (a busy fleet answered the
    /// request first, no person to hold a device); `outcome` says why.
    pub skipped: bool,
}

impl Measured {
    fn json(&self) -> Value {
        match &self.outcome {
            Ok(d) => json!({"ms": d.as_millis() as u64, "targetMs": TARGET.as_millis() as u64,
                "ok": *d <= TARGET}),
            Err(e) => json!({"error": e, "skipped": self.skipped, "ok": self.skipped}),
        }
    }
}

/// The admin token's hash, re-read from its file (`serve --admin-token-file`) every [`ADMIN_RELOAD_EVERY`]. A file
/// that can't be read leaves no admin token (every admin call refused) and says why in `/healthz`: a credential that
/// was withdrawn mustn't outlive its file.
#[derive(Debug, Default)]
pub struct AdminToken {
    hash: std::sync::RwLock<Option<String>>,
    file: Option<PathBuf>,
    problem: std::sync::RwLock<Option<String>>,
}

impl AdminToken {
    /// A fixed hash, never re-read (tests, admin commands).
    pub fn fixed(hash: Option<String>) -> Self {
        AdminToken { hash: std::sync::RwLock::new(hash), ..Default::default() }
    }

    /// Read from `file`, and again on each [`AdminToken::reload`]. The first read must work.
    pub fn from_file(file: PathBuf) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(&file)?;
        anyhow::ensure!(!text.trim().is_empty(), "the admin token file {} is empty", file.display());
        let hash = db::hash(text.trim());
        Ok(AdminToken { hash: std::sync::RwLock::new(Some(hash)), file: Some(file), ..Default::default() })
    }

    pub fn hash(&self) -> Option<String> {
        self.hash.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn problem(&self) -> Option<String> {
        self.problem.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Read the file again: true when the token changed.
    pub fn reload(&self) -> bool {
        let Some(file) = &self.file else { return false };
        let (now, problem) = match std::fs::read_to_string(file) {
            Ok(s) if !s.trim().is_empty() => (Some(db::hash(s.trim())), None),
            Ok(_) => (None, Some("the admin token file is empty: the admin token is refused".to_string())),
            Err(e) => (None, Some(format!("the admin token file can't be read ({e}): the admin token is refused"))),
        };
        *self.problem.write().unwrap_or_else(|e| e.into_inner()) = problem;
        let mut hash = self.hash.write().unwrap_or_else(|e| e.into_inner());
        let changed = *hash != now;
        *hash = now;
        changed
    }
}

/// Re-read the admin token file every [`ADMIN_RELOAD_EVERY`].
pub async fn run_admin_reload(app: Arc<App>) {
    loop {
        tokio::time::sleep(ADMIN_RELOAD_EVERY).await;
        if app.admin_token_hash.reload() {
            tracing::info!("the admin token file changed: the new admin token is in use");
        }
    }
}

/// Run the canary every [`CANARY_EVERY`].
pub async fn run(app: Arc<App>) {
    app.links.revocation.lock().unwrap_or_else(|e| e.into_inner()).started = Some(now_ms());
    // What a round cut short (a restart between making and removing) left behind.
    if let Err(e) = sweep(&app).await {
        tracing::warn!("removing an earlier canary's token or device: {e}");
    }
    loop {
        round(&app).await;
        tokio::time::sleep(CANARY_EVERY).await;
    }
}

/// Remove canary tokens and devices an earlier round didn't get to remove.
async fn sweep(app: &App) -> anyhow::Result<()> {
    for (name, _, _) in db::tokens(&app.db, DEFAULT_TENANT).await? {
        if name.starts_with(TOKEN_PREFIX) {
            db::remove_token(&app.db, DEFAULT_TENANT, &name).await?;
        }
    }
    let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM devices WHERE tenant = ? AND label = ? AND added_by = ?")
        .bind(DEFAULT_TENANT)
        .bind(DEVICE_LABEL)
        .bind(DEVICE_LABEL)
        .fetch_all(&app.db)
        .await?;
    crate::devices::delete(&app.db, DEFAULT_TENANT, &ids).await?;
    Ok(())
}

/// The canary's token names start with this.
const TOKEN_PREFIX: &str = "revocation-check-";
/// The canary's device label, and who it's recorded as added by.
const DEVICE_LABEL: &str = "revocation check";

/// One round: both canaries, kept and published.
pub async fn round(app: &Arc<App>) {
    let token = token_canary(app).await;
    let device = device_canary(app).await;
    let mut readings = vec![];
    for (key, m) in [("token", &token), ("device", &device)] {
        if let Err(e) = &m.outcome {
            if m.skipped {
                tracing::info!("revocation canary ({key}) not measured: {e}");
            } else {
                tracing::warn!("revocation canary ({key}): {e}");
            }
        }
        readings.push(json!({"kind": "revocation.canary", "key": key, "data": m.json()}));
    }
    {
        let mut c = app.links.revocation.lock().unwrap_or_else(|e| e.into_inner());
        // One skipped this round keeps the last real measurement, so staleness counts from it.
        let c = &mut *c;
        for (slot, m) in [(&mut c.token, token), (&mut c.device, device)] {
            if !m.skipped || slot.as_ref().is_none_or(|d| d.skipped) {
                *slot = Some(m);
            }
        }
    }
    if let Err(e) = crate::readings::publish(app, DEFAULT_TENANT, READING_NODE, readings).await {
        tracing::warn!("publishing the revocation canary's readings: {e}");
    }
}

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

fn bearer(token: &str) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert("authorization", HeaderValue::from_str(&format!("Bearer {token}")).expect("a token is a header value"));
    h
}

fn result(outcome: Result<Duration, String>) -> Measured {
    Measured { at: now_ms(), outcome, skipped: false }
}

fn skipped(why: String) -> Measured {
    Measured { at: now_ms(), outcome: Err(why), skipped: true }
}

/// Time an open long-poll's end after `revoke`, then check a new request (`again`) is refused. `start` opens the
/// long-poll; one that ends before the revocation (a busy fleet answering it) is opened again, up to three times.
async fn time_cut<S, SF, R, RF, A, AF>(start: S, revoke: R, again: A) -> Measured
where
    S: Fn() -> SF,
    SF: std::future::Future<Output = Result<(), (StatusCode, String)>> + Send + 'static,
    R: FnOnce() -> RF,
    RF: std::future::Future<Output = anyhow::Result<()>>,
    A: FnOnce() -> AF,
    AF: std::future::Future<Output = Result<(), (StatusCode, String)>>,
{
    for _ in 0..3 {
        let mut open = tokio::spawn(start());
        // Long enough for the request to reach its wait (a device's first reads its fleet before waiting).
        if tokio::time::timeout(Duration::from_millis(1500), &mut open).await.is_ok() {
            continue;
        }
        if let Err(e) = revoke().await {
            open.abort();
            return result(Err(format!("revoking the canary's credential failed: {e}")));
        }
        let at = Instant::now();
        let ended = tokio::time::timeout(GIVE_UP, &mut open).await;
        let took = at.elapsed();
        let outcome = match ended {
            Err(_) => {
                open.abort();
                Err(format!("an open request was still waiting {} s after its credential was revoked", GIVE_UP.as_secs()))
            }
            Ok(Err(e)) => Err(format!("the canary's request failed: {e}")),
            // Answered: a change came in as it was revoked, or the revocation went unnoticed. The wait it should have
            // been refused in is what the target bounds, so it counts against it when it's over.
            Ok(Ok(Ok(()))) if took > Duration::from_secs(1) => {
                Err(format!("an open request was answered {} ms after its credential was revoked", took.as_millis()))
            }
            Ok(Ok(Ok(()))) => return skipped("the request was answered as its credential was revoked".into()),
            Ok(Ok(Err((StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN, _)))) => Ok(took),
            Ok(Ok(Err((s, e)))) => Err(format!("an open request ended with {s} ({e}), not a refusal")),
        };
        if outcome.is_ok() {
            match again().await {
                Ok(()) => return result(Err("a new request was answered after its credential was revoked".into())),
                Err((StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN, _)) => {}
                Err((s, e)) => return result(Err(format!("a new request ended with {s} ({e}), not a refusal"))),
            }
        }
        return result(outcome);
    }
    skipped("the fleet answered each long-poll before its credential could be revoked".into())
}

/// A read token with no owner, long-polling a channel nothing is sent on (so no event answers it).
async fn token_canary(app: &Arc<App>) -> Measured {
    let name = format!("{TOKEN_PREFIX}{}", db::new_id());
    let token = match db::add_scoped_token(&app.db, DEFAULT_TENANT, &name, "read", None, None).await {
        Ok(t) => t,
        Err(e) => return result(Err(format!("making the canary's token failed: {e}"))),
    };
    let channel = format!("revocation-check.{}", db::new_id());
    let after = match db::latest_event_id(&app.db, DEFAULT_TENANT).await {
        Ok(id) => id,
        Err(e) => {
            let _ = db::remove_token(&app.db, DEFAULT_TENANT, &name).await;
            return result(Err(format!("reading the newest event failed: {e}")));
        }
    };
    let poll = |wait| {
        let (app, headers, q) = (app.clone(), bearer(&token), crate::api::EventsQuery::long_poll(after, &channel, wait));
        async move { crate::api::get_events(State(app), headers, Query(q)).await.map(|_| ()) }
    };
    let m = time_cut(
        || poll(60),
        || async { db::remove_token(&app.db, DEFAULT_TENANT, &name).await.map(|_| ()) },
        || poll(0),
    )
    .await;
    // However it went, the token doesn't stay.
    let _ = db::remove_token(&app.db, DEFAULT_TENANT, &name).await;
    m
}

/// A device of the tenant's first person, long-polling its fleet until it changes.
async fn device_canary(app: &Arc<App>) -> Measured {
    let person = match app.authz.fleet(&app.db).await {
        Ok(f) => f.tenant(DEFAULT_TENANT).and_then(|t| t.handles.keys().min().cloned()),
        Err(e) => return result(Err(format!("reading the fleet failed: {e}"))),
    };
    let Some(person) = person else { return skipped("no person to hold a canary device".into()) };
    let (id, token) =
        match crate::devices::add(&app.db, DEFAULT_TENANT, &person, DEVICE_LABEL, None, DEVICE_LABEL).await {
            Ok(d) => d,
            Err(e) => return skipped(format!("a canary device couldn't be added: {e}")),
        };
    let (app2, token) = (app.clone(), token);
    let fleet = move |unless: Option<String>, wait| {
        let (app, headers) = (app2.clone(), bearer(&token));
        let q = crate::api::FleetQuery { unless, wait, reader: None, forms: None };
        async move { crate::api::get_fleet(State(app), headers, Query(q)).await.map(|j| j.0) }
    };
    let ids = [id];
    let m = time_cut(
        || {
            let first = fleet(None, None);
            let fleet = fleet.clone();
            async move {
                let etag = first.await?["etag"].as_str().map(str::to_string);
                fleet(etag, Some(60)).await.map(|_| ())
            }
        },
        || async { crate::devices::delete(&app.db, DEFAULT_TENANT, &ids).await.map(|_| ()) },
        || async { fleet(None, None).await.map(|_| ()) },
    )
    .await;
    let _ = crate::devices::delete(&app.db, DEFAULT_TENANT, &ids).await;
    m
}

/// What `/healthz` reports: a canary over [`TARGET`] or failing, none for three rounds, or an unreadable admin token
/// file.
pub fn problems(app: &App) -> Vec<String> {
    let mut out: Vec<String> = app.admin_token_hash.problem().into_iter().collect();
    let c = app.links.revocation.lock().unwrap_or_else(|e| e.into_inner());
    let Some(started) = c.started else { return out };
    let now = now_ms();
    let stale = 3 * CANARY_EVERY.as_millis() as i64;
    for (what, m) in [("API token", &c.token), ("device", &c.device)] {
        match m {
            Some(Measured { outcome: Ok(d), .. }) if *d > TARGET => out.push(format!(
                "revocation: an open request outlived its {what} by {} ms (target {} s)",
                d.as_millis(),
                TARGET.as_secs()
            )),
            Some(Measured { outcome: Err(e), skipped: false, .. }) => out.push(format!("revocation ({what}): {e}")),
            _ => {}
        }
        // Measured lately? Only the token is always expected: a device can't always be made (no person, one at its
        // device limit) or measured (a fleet that changes faster than it can wait), which shows in `summary` instead.
        let measured_at = m.as_ref().filter(|m| !m.skipped).map(|m| m.at);
        if what == "API token" && now - measured_at.unwrap_or(started) > stale {
            out.push(format!("revocation: the {what} canary hasn't been measured for {} minutes", (now - measured_at.unwrap_or(started)) / 60_000));
        }
    }
    out
}

/// For `/healthz`: each canary's newest result.
pub fn summary(app: &App) -> Value {
    let c = app.links.revocation.lock().unwrap_or_else(|e| e.into_inner());
    let one = |m: &Option<Measured>| {
        m.as_ref().map_or(Value::Null, |m| {
            let mut v = m.json();
            v["at"] = json!(jiff::Timestamp::from_millisecond(m.at).map(|t| t.to_string()).unwrap_or_default());
            v
        })
    };
    json!({"token": one(&c.token), "device": one(&c.device), "targetMs": TARGET.as_millis() as u64})
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn app() -> Arc<App> {
        Arc::new(App {
            db: db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: Default::default(),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        })
    }

    async fn person(app: &App, handle: &'static str) {
        let i = crate::people::NewInvite { handle, role: "member", teams: &[], person: None };
        let code = crate::people::invite(&app.db, DEFAULT_TENANT, i, "admin").await.unwrap();
        crate::people::invite_redeem(&app.db, &code, crate::people::Redeemer::New { display_name: handle })
            .await
            .unwrap();
    }

    /// The canary times both kinds of credential: each open long-poll is refused within a recheck of its revocation,
    /// a new request at once, and nothing it made stays; the results show on `/healthz` and as readings (sc-9906).
    #[tokio::test]
    async fn the_canary_measures_an_open_request_cut_at_its_revocation() {
        let app = app().await;
        app.links.revocation.lock().unwrap().started = Some(now_ms());
        // No person: the device canary is skipped, not a problem.
        round(&app).await;
        {
            let c = app.links.revocation.lock().unwrap();
            let took = c.token.as_ref().unwrap().outcome.clone().unwrap();
            assert!(took <= RECHECK_WAIT * 3, "cut within a recheck, took {took:?}");
            assert!(c.device.as_ref().unwrap().skipped);
        }
        assert!(problems(&app).is_empty(), "{:?}", problems(&app));

        person(&app, "alice").await;
        round(&app).await;
        let c = app.links.revocation.lock().unwrap().device.clone().unwrap();
        let took = c.outcome.unwrap();
        assert!(took <= RECHECK_WAIT * 3, "cut within a recheck, took {took:?}");
        assert!(problems(&app).is_empty(), "{:?}", problems(&app));
        assert!(db::tokens(&app.db, DEFAULT_TENANT).await.unwrap().is_empty(), "the token is gone");
        let devices: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM devices").fetch_one(&app.db).await.unwrap();
        assert_eq!(devices, 0, "the device is gone");
        let kinds = vec!["revocation.canary".to_string()];
        let readings = crate::readings::latest(&app.db, DEFAULT_TENANT, &kinds).await.unwrap();
        assert_eq!(readings.len(), 2, "{readings:?}");
        assert!(readings.iter().all(|r| r["data"]["ok"] == json!(true)), "{readings:?}");
        assert_eq!(summary(&app)["device"]["ok"], json!(true));
    }

    /// What a round cut short left behind goes when the canary starts; other tokens and devices stay.
    #[tokio::test]
    async fn a_canary_cut_short_is_cleaned_up_at_start() {
        let app = app().await;
        person(&app, "alice").await;
        let alice = app.authz.fleet(&app.db).await.unwrap().tenant(DEFAULT_TENANT).unwrap().handles.keys().next().cloned();
        let alice = alice.unwrap();
        db::add_scoped_token(&app.db, DEFAULT_TENANT, "revocation-check-x", "read", None, None).await.unwrap();
        db::add_scoped_token(&app.db, DEFAULT_TENANT, "ci", "read", None, None).await.unwrap();
        crate::devices::add(&app.db, DEFAULT_TENANT, &alice, DEVICE_LABEL, None, DEVICE_LABEL).await.unwrap();
        crate::devices::add(&app.db, DEFAULT_TENANT, &alice, DEVICE_LABEL, None, "person:alice").await.unwrap();
        sweep(&app).await.unwrap();
        let names: Vec<String> = db::tokens(&app.db, DEFAULT_TENANT).await.unwrap().into_iter().map(|t| t.0).collect();
        assert_eq!(names, ["ci"]);
        let left: Vec<String> = sqlx::query_scalar("SELECT added_by FROM devices").fetch_all(&app.db).await.unwrap();
        assert_eq!(left, ["person:alice"], "a device the person named the same stays");
    }

    /// Over the target, failing, or not measured for three rounds: each is a problem.
    #[tokio::test]
    async fn a_slow_failing_or_missing_canary_is_a_problem() {
        let app = app().await;
        let old = now_ms() - 4 * CANARY_EVERY.as_millis() as i64;
        app.links.revocation.lock().unwrap().started = Some(old);
        assert_eq!(problems(&app).len(), 1, "never measured: {:?}", problems(&app));
        {
            let mut c = app.links.revocation.lock().unwrap();
            c.token = Some(result(Ok(TARGET + Duration::from_secs(1))));
            c.device = Some(result(Err("an open request was answered 3000 ms after its credential was revoked".into())));
        }
        let p = problems(&app);
        assert_eq!(p.len(), 2, "{p:?}");
        assert!(p[0].contains("outlived its API token"), "{p:?}");
        assert!(p[1].contains("answered 3000 ms"), "{p:?}");
    }

    /// The admin token file is read again: a new token replaces the old one, an emptied file refuses both and says so.
    #[tokio::test]
    async fn the_admin_token_follows_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("admin");
        std::fs::write(&file, "first\n").unwrap();
        let t = AdminToken::from_file(file.clone()).unwrap();
        assert_eq!(t.hash(), Some(db::hash("first")));
        assert!(!t.reload(), "unchanged");
        std::fs::write(&file, "second").unwrap();
        assert!(t.reload());
        assert_eq!(t.hash(), Some(db::hash("second")));
        assert!(t.problem().is_none());
        std::fs::write(&file, "").unwrap();
        assert!(t.reload());
        assert_eq!(t.hash(), None);
        assert!(t.problem().unwrap().contains("empty"));
        assert!(AdminToken::from_file(file).is_err(), "an empty file isn't a token at start either");
    }
}
