//! HTTPS served by the control plane itself (`tls:` in control.yaml, docs/tls.md), for a control plane with nothing in
//! front of it but a passthrough ingress (a hosted cell): it gets its own certificate (`fleetlayer_tls`) and serves the
//! API and the webhooks on listeners of their own, beside the plain ones, which then serve only the machine or the
//! cell's own pods.
//!
//! ```yaml
//! tls:
//!   names: [fleet.example.com]             # or names_file: one name per line (a hosted cell's, from its Secret)
//!   hooks_names: [hooks.fleet.example.com] # optional, or hooks_names_file: names for the webhooks' listener
//!   listen: 0.0.0.0:7443                   # the API, links and pages
//!   hooks_listen: 0.0.0.0:7444             # webhooks
//!   dir: /data/tls                         # optional: the private key's directory (default: tls/ beside the database)
//!   acme_directory: https://…              # optional (Let's Encrypt), or acme_directory_file
//!   relay: https://fleetlayer.link         # optional: carry the name under it through that relay (docs/relay.md)
//! ```

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use axum::Router;
use serde::Deserialize;

use crate::App;
use crate::db::Db;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TlsFile {
    #[serde(default)]
    names: Vec<String>,
    names_file: Option<String>,
    #[serde(default)]
    hooks_names: Vec<String>,
    hooks_names_file: Option<String>,
    listen: SocketAddr,
    hooks_listen: Option<SocketAddr>,
    dir: Option<String>,
    acme_directory: Option<String>,
    acme_directory_file: Option<String>,
    /// A CA root for the ACME server itself: only for a test CA.
    acme_root: Option<String>,
    /// A relay to carry the name under it (`<label>.fleetlayer.link`): the control plane keeps a tunnel open to it.
    relay: Option<String>,
    /// With a relay: watch Certificate Transparency for certificates for its name on someone else's key (on unless
    /// false).
    ct_watch: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct TlsSettings {
    names: Names,
    hooks_names: Names,
    pub listen: SocketAddr,
    pub hooks_listen: Option<SocketAddr>,
    dir: Option<PathBuf>,
    acme_directory: Names,
    acme_root: Option<PathBuf>,
    pub relay: Option<String>,
    pub ct_watch: bool,
}

/// Values given in the settings, or a file read at start (one per line, `#` comments and blank lines ignored).
#[derive(Debug, Clone)]
enum Names {
    Given(Vec<String>),
    File(PathBuf),
}

impl Names {
    fn new(field: &str, given: Vec<String>, file: Option<PathBuf>) -> anyhow::Result<Self> {
        match (given.is_empty(), file) {
            (_, None) => Ok(Names::Given(given)),
            (true, Some(f)) => Ok(Names::File(f)),
            (false, Some(_)) => anyhow::bail!("tls: {field} and {field}_file both given; use one"),
        }
    }

    /// The values. A file that isn't there is empty: a hosted cell's Secret holds only the keys it has.
    fn read(&self, field: &str) -> anyhow::Result<Vec<String>> {
        match self {
            Names::Given(v) => Ok(v.clone()),
            Names::File(f) => {
                let text = match std::fs::read_to_string(f) {
                    Ok(t) => t,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
                    Err(e) => anyhow::bail!("tls: {field}_file: reading {}: {e}", f.display()),
                };
                Ok(text
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty() && !l.starts_with('#'))
                    .map(str::to_owned)
                    .collect())
            }
        }
    }
}

impl TlsFile {
    pub fn resolve(self, expand: impl Fn(&str) -> PathBuf) -> anyhow::Result<TlsSettings> {
        if let (Some(hooks), listen) = (self.hooks_listen, self.listen) {
            // Port 0 (any free port) gives each its own.
            anyhow::ensure!(hooks != listen || listen.port() == 0, "tls: listen and hooks_listen are the same address");
        }
        Ok(TlsSettings {
            names: Names::new("names", self.names, self.names_file.as_deref().map(&expand))?,
            hooks_names: Names::new("hooks_names", self.hooks_names, self.hooks_names_file.as_deref().map(&expand))?,
            listen: self.listen,
            hooks_listen: self.hooks_listen,
            dir: self.dir.as_deref().map(&expand),
            acme_directory: Names::new(
                "acme_directory",
                self.acme_directory.into_iter().collect(),
                self.acme_directory_file.as_deref().map(&expand),
            )?,
            acme_root: self.acme_root.as_deref().map(&expand),
            relay: self.relay,
            ct_watch: self.ct_watch.unwrap_or(true),
        })
    }
}

/// The certificate chain, in the database (`tls_store`): public, so it may be replicated and backed up. The keys stay in
/// `tls.dir`.
struct DbStore(Db);

#[async_trait]
impl fleetlayer_tls::Store for DbStore {
    async fn get(&self, key: &str) -> anyhow::Result<Option<String>> {
        Ok(sqlx::query_scalar::<_, String>("SELECT value FROM tls_store WHERE key = ?")
            .bind(key)
            .fetch_optional(&self.0)
            .await?)
    }

    async fn put(&self, key: &str, value: &str) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO tls_store (key, value, at) VALUES (?, ?, ?) \
             ON CONFLICT (key) DO UPDATE SET value = excluded.value, at = excluded.at",
        )
        .bind(key)
        .bind(value)
        .bind(crate::db::now_ms())
        .execute(&self.0)
        .await?;
        Ok(())
    }
}

/// Where the TLS keys (and the relay's key) live: `tls.dir`, or `tls/` beside the database.
/// On the HTTPS listener, which faces the internet (through the relay, or a router), `/healthz` answers only whether
/// the plane is healthy, with the same status, for uptime checks: its warnings name nodes and people, and the rest
/// tells an attacker which nodes there are. The full answer stays on the plain listener (`listen`), where
/// `fleetlayer up`, a cell's manager and the gateway read it. `/version` stays public: apps read it to know which API
/// they're talking to.
async fn public_healthz(req: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response {
    use axum::response::IntoResponse;
    if req.uri().path() != "/healthz" {
        return next.run(req).await;
    }
    let res = next.run(req).await;
    let status = res.status();
    let body = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap_or_default();
    let ok = serde_json::from_slice::<serde_json::Value>(&body).ok().and_then(|v| v["ok"].as_bool()).unwrap_or(false);
    (status, axum::Json(serde_json::json!({ "ok": ok }))).into_response()
}

pub fn key_dir(settings: Option<&TlsSettings>, db_path: Option<&Path>) -> anyhow::Result<PathBuf> {
    match (settings.and_then(|s| s.dir.as_ref()), db_path.and_then(Path::parent)) {
        (Some(d), _) => Ok(d.clone()),
        (None, Some(parent)) => Ok(parent.join("tls")),
        (None, None) => anyhow::bail!("tls: an in-memory database needs tls.dir for the key"),
    }
}

/// Reads the names, starts keeping the certificate current, and binds the TLS listeners, before the server answers.
/// `db_path`: where the database is, for the key's default directory (an in-memory database needs `tls.dir`).
pub async fn start(settings: Option<&TlsSettings>, db: &Db, db_path: Option<&Path>) -> anyhow::Result<Option<Started>> {
    let Some(s) = settings else { return Ok(None) };
    // A names file that isn't there yet (a hosted cell made before its names were): plain HTTP only, as before.
    if let Names::File(f) = &s.names
        && !f.exists()
    {
        tracing::warn!(file = %f.display(), "tls: names_file isn't there, so no HTTPS listeners");
        return Ok(None);
    }
    let started = start_one(s, db, db_path).await?;
    let _ = RUNNING.set(started.tls.clone());
    Ok(Some(started))
}

/// The certificate's state and the listeners that stopped, for `/healthz`.
static RUNNING: std::sync::OnceLock<Arc<fleetlayer_tls::Tls>> = std::sync::OnceLock::new();
static STOPPED: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());

/// How long before the certificate ends `/healthz` reports it degraded: renewal starts about a month before, so this is
/// weeks of failed renewals, still days before browsers and nodes refuse the plane.
const EXPIRY_DEGRADED: u64 = 7 * 86_400;
/// How long the first certificate may take before `/healthz` warns: a new cell's DNS can take a while to reach the
/// CA, and a degraded rollout would roll back for that.
const FIRST_WARN: u64 = 86_400;
/// How long before it's degraded: well past any rollout's soak, and by then nobody can reach the plane over HTTPS.
const FIRST_DEGRADED: u64 = 3 * 86_400;

/// `/healthz`'s view of HTTPS: (degraded, warnings, the certificate's state), all empty without `tls`.
/// The pins of the certificate this plane serves: its key's, once it has one (sc-11359).
fn pins() -> Vec<String> {
    match RUNNING.get().map(|t| t.status()) {
        Some(fleetlayer_tls::Status::Ready { pin, .. }) => vec![pin],
        _ => vec![],
    }
}

pub fn health() -> (Vec<String>, Vec<String>, Option<fleetlayer_tls::Status>) {
    let Some(tls) = RUNNING.get() else { return (vec![], vec![], None) };
    let stopped = STOPPED.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let status = tls.status();
    let now = jiff::Timestamp::now().as_second();
    let (mut degraded, mut warnings) = judge(&status, &stopped, now.max(0) as u64);
    degraded.extend(tls.problems());
    let (relay_degraded, relay_warnings) = crate::relay::health(now);
    degraded.extend(relay_degraded);
    warnings.extend(relay_warnings);
    let (ct_degraded, ct_warnings) = crate::ct::health(now);
    degraded.extend(ct_degraded);
    warnings.extend(ct_warnings);
    (degraded, warnings, Some(status))
}

fn judge(status: &fleetlayer_tls::Status, stopped: &[&str], now: u64) -> (Vec<String>, Vec<String>) {
    use fleetlayer_tls::Status;
    let mut degraded: Vec<String> =
        stopped.iter().map(|l| format!("tls: the {l}'s HTTPS listener stopped: restart the control plane")).collect();
    let mut warnings = vec![];
    let why = |e: &Option<String>| e.as_deref().map(|e| format!(" (last error: {e})")).unwrap_or_default();
    match status {
        Status::Ready { not_after, last_error, .. } if *not_after <= now + EXPIRY_DEGRADED => degraded.push(format!(
            "tls: the certificate ends in {} hours and hasn't been renewed{}",
            not_after.saturating_sub(now) / 3600,
            why(last_error)
        )),
        Status::Ready { last_error: Some(e), .. } => {
            warnings.push(format!("tls: the last renewal attempt failed: {e}"))
        }
        Status::Ready { .. } => {}
        Status::Waiting { since, last_error, .. } if now.saturating_sub(*since) >= FIRST_WARN => {
            let line = format!(
                "tls: no certificate for {} hours, so HTTPS refuses every handshake{}",
                now.saturating_sub(*since) / 3600,
                why(last_error)
            );
            if now.saturating_sub(*since) >= FIRST_DEGRADED { degraded.push(line) } else { warnings.push(line) }
        }
        Status::Waiting { .. } => {}
    }
    (degraded, warnings)
}

fn stopped(listener: &'static str) {
    STOPPED.lock().unwrap_or_else(|e| e.into_inner()).push(listener);
}

/// Serves the same routers as the plain listeners on the TLS ones, when `tls` is set, until the server shuts down.
pub fn spawn(started: Option<Started>, api: Router, hooks: Router, app: Arc<App>) -> anyhow::Result<()> {
    match started {
        Some(s) => s.spawn(api, hooks, app),
        None => Ok(()),
    }
}

async fn start_one(settings: &TlsSettings, db: &Db, db_path: Option<&Path>) -> anyhow::Result<Started> {
    let api_names = settings.names.read("names")?;
    anyhow::ensure!(!api_names.is_empty(), "tls: names is empty");
    let hooks_names = settings.hooks_names.read("hooks_names")?;
    anyhow::ensure!(hooks_names.is_empty() || settings.hooks_listen.is_some(), "tls: hooks_names needs hooks_listen");
    let directory = match settings.acme_directory.read("acme_directory")?.as_slice() {
        [] => fleetlayer_tls::LETS_ENCRYPT.to_owned(),
        [one] => one.clone(),
        more => anyhow::bail!("tls: acme_directory: one address, not {}", more.len()),
    };
    let dir = key_dir(Some(settings), db_path)?;
    let tls = fleetlayer_tls::Tls::new(
        fleetlayer_tls::Settings {
            names: api_names.into_iter().chain(hooks_names).collect(),
            directory,
            dir: dir.clone(),
            acme_root: settings.acme_root.clone(),
            eab: None,
        },
        Arc::new(DbStore(db.clone())),
    )?;
    let names = tls.names().to_vec();
    let api = tokio::net::TcpListener::bind(settings.listen).await?;
    if let Some(relay) = &settings.relay {
        let name = crate::relay::start(relay, &dir, &names, api.local_addr()?)?;
        if settings.ct_watch {
            crate::ct::start(name, &dir, crate::ct::floor(&crate::relay::key_path(&dir)), pins);
        }
    }
    let hooks = match settings.hooks_listen {
        Some(a) => Some(tokio::net::TcpListener::bind(a).await?),
        None => None,
    };
    tracing::info!(names = ?tls.names(), listen = %settings.listen, hooks_listen = ?settings.hooks_listen, "tls: serving HTTPS");
    tokio::spawn(tls.clone().run());
    Ok(Started { tls, api, hooks })
}

pub struct Started {
    tls: Arc<fleetlayer_tls::Tls>,
    api: tokio::net::TcpListener,
    hooks: Option<tokio::net::TcpListener>,
}

impl Started {
    fn spawn(self, api: Router, hooks: Router, app: Arc<App>) -> anyhow::Result<()> {
        let config = self.tls.server_config();
        let api_listener = fleetlayer_tls::TlsListener::new(self.api, config.clone())?;
        let api = api
            .layer(axum::middleware::from_fn(public_healthz))
            .layer(axum::middleware::from_fn(crate::relay::client_address))
            .layer(axum::middleware::from_fn(fleetlayer_tls::plain_connect_info))
            .into_make_service_with_connect_info::<fleetlayer_tls::TlsAddr>();
        let stop = |app: Arc<App>| async move { app.links.closed().await };
        tokio::spawn({
            let app = app.clone();
            async move {
                if let Err(e) = axum::serve(api_listener, api).with_graceful_shutdown(stop(app)).await {
                    tracing::error!(error = %e, "tls: the API's HTTPS listener stopped");
                    stopped("API");
                }
            }
        });
        if let Some(tcp) = self.hooks {
            let listener = fleetlayer_tls::TlsListener::new(tcp, config)?;
            let hooks = hooks.layer(axum::middleware::from_fn(fleetlayer_tls::plain_connect_info));
            tokio::spawn(async move {
                if let Err(e) = axum::serve(listener, hooks).with_graceful_shutdown(stop(app)).await {
                    tracing::error!(error = %e, "tls: the webhooks' HTTPS listener stopped");
                    stopped("webhooks");
                }
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use fleetlayer_tls::Store;

    use super::*;

    fn parse(yaml: &str) -> anyhow::Result<TlsSettings> {
        let f: TlsFile = yaml_serde::from_str(yaml)?;
        f.resolve(|p: &str| PathBuf::from(p))
    }

    #[tokio::test]
    async fn healthz_on_the_https_listener_says_only_whether_it_is_healthy() {
        use axum::routing::get;
        let full = || async {
            (
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                axum::Json(serde_json::json!({"ok": false, "warnings": ["node laptop is down"], "version": "1.2.3"})),
            )
        };
        let app = axum::Router::new()
            .route("/healthz", get(full))
            .route("/other", get(|| async { "untouched" }))
            .layer(axum::middleware::from_fn(super::public_healthz));
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = tcp.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(tcp, app).await });
        let res = reqwest::get(format!("http://{addr}/healthz")).await.unwrap();
        assert_eq!(res.status(), 503, "the status stays, for uptime checks");
        assert_eq!(res.text().await.unwrap(), r#"{"ok":false}"#);
        assert_eq!(reqwest::get(format!("http://{addr}/other")).await.unwrap().text().await.unwrap(), "untouched");
    }

    #[test]
    fn settings() {
        let s = parse("names: [a.example.com]\nlisten: 0.0.0.0:7443\nhooks_listen: 0.0.0.0:7444\n").unwrap();
        assert_eq!(s.names.read("names").unwrap(), ["a.example.com"]);
        assert!(s.hooks_names.read("hooks_names").unwrap().is_empty());
        assert!(parse("names: [a.example.com]\nnames_file: /x\nlisten: 0.0.0.0:7443\n").is_err(), "both");
        assert!(parse("names: [a.example.com]\nlisten: 0.0.0.0:7443\nhooks_listen: 0.0.0.0:7443\n").is_err(), "same");
        assert!(parse("names: [a.example.com]\n").is_err(), "no listen");
        assert!(parse("names: [a.example.com]\nlisten: 0.0.0.0:7443\nport: 1\n").is_err(), "unknown field");
    }

    #[test]
    fn names_file() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("names");
        std::fs::write(&f, "# the cell's names\nacme.example.com\n\n  hooks.acme.example.com \n").unwrap();
        let s = parse(&format!("names_file: {}\nlisten: 0.0.0.0:7443\n", f.display())).unwrap();
        assert_eq!(s.names.read("names").unwrap(), ["acme.example.com", "hooks.acme.example.com"]);
    }

    #[test]
    fn health_degrades_only_near_expiry_or_with_a_stopped_listener() {
        use fleetlayer_tls::Status;
        let now = 1_000_000_000;
        let ready = |days: u64, e: Option<&str>| Status::Ready {
            not_after: now + days * 86_400,
            pin: "pin".to_owned(),
            last_error: e.map(str::to_owned),
        };
        assert_eq!(judge(&ready(60, None), &[], now), (vec![], vec![]));
        let (d, w) = judge(&ready(30, Some("rate limited")), &[], now);
        assert!(d.is_empty() && w.len() == 1, "a failed renewal with weeks left: a warning");
        let (d, _) = judge(&ready(6, Some("rate limited")), &[], now);
        assert!(d[0].contains("144 hours") && d[0].contains("rate limited"), "{d:?}");
        let waiting = |hours: u64| Status::Waiting { since: now - hours * 3600, last_error: None, next_try: None };
        assert_eq!(judge(&waiting(2), &[], now), (vec![], vec![]), "a new cell waiting for DNS: nothing yet");
        let (d, w) = judge(&waiting(30), &[], now);
        assert!(d.is_empty() && w[0].contains("30 hours"), "only a warning, so a rollout doesn't roll back");
        let (d, w) = judge(&waiting(80), &[], now);
        assert!(w.is_empty() && d[0].contains("80 hours"), "three days without one: degraded, so it alerts");
        let (d, _) = judge(&ready(60, None), &["webhooks"], now);
        assert!(d[0].contains("webhooks"));
    }

    #[tokio::test]
    async fn starts_with_a_file_of_names_and_refuses_bad_ones() {
        let db = crate::db::open_memory().await.unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("tls");
        let s = parse(&format!(
            "names: [Acme.Example.com.]\nlisten: 127.0.0.1:0\nhooks_listen: 127.0.0.1:0\n\
             hooks_names: [hooks.acme.example.com]\ndir: {}\nacme_directory: https://127.0.0.1:1/dir\n",
            dir.display()
        ))
        .unwrap();
        let started = start_one(&s, &db, None).await.unwrap();
        assert_eq!(started.tls.names(), ["acme.example.com", "hooks.acme.example.com"]);
        assert!(matches!(started.tls.status(), fleetlayer_tls::Status::Waiting { .. }));
        let bad = parse("names: ['*.example.com']\nlisten: 127.0.0.1:0\ndir: /tmp/x\n").unwrap();
        assert!(start_one(&bad, &db, None).await.is_err());
        let no_hooks_file = parse(&format!(
            "names: [acme.example.com]\nhooks_names_file: {}/missing\nlisten: 127.0.0.1:0\ndir: {}\n",
            tmp.path().display(),
            dir.display()
        ))
        .unwrap();
        let started = start_one(&no_hooks_file, &db, None).await.unwrap();
        assert_eq!(started.tls.names(), ["acme.example.com"], "a missing hooks names file is empty");
        let missing = parse("names_file: /nonexistent/tls-names\nlisten: 127.0.0.1:0\n").unwrap();
        assert!(start(Some(&missing), &db, None).await.unwrap().is_none(), "no names file: plain HTTP only");
        let no_dir = parse("names: [a.example.com]\nlisten: 127.0.0.1:0\n").unwrap();
        assert!(start_one(&no_dir, &db, None).await.is_err(), "in-memory database without tls.dir");
        let store = DbStore(db.clone());
        store.put("k", "one").await.unwrap();
        store.put("k", "two").await.unwrap();
        assert_eq!(store.get("k").await.unwrap().as_deref(), Some("two"));
        assert_eq!(store.get("missing").await.unwrap(), None);
    }
}
