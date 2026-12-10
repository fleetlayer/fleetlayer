//! The relay: a public https name for a control plane that has none (no Tailscale, no domain, behind NAT), with no
//! way to read its traffic (docs/relay.md).
//!
//! - **A name belongs to a key.** A control plane claims a name (`k7m2qx4fpa.fleetlayer.link`) with an Ed25519 key it
//!   keeps, and only a tunnel signed by that key carries the name's connections. No accounts.
//! - **Connections pass through by name.** The relay reads only a connection's ClientHello, for the name it asks
//!   for, and copies every byte on to the control plane, which ends TLS with its own certificate. Let's Encrypt's
//!   TLS-ALPN-01 check passes through the same way, so the control plane gets that certificate itself.
//! - **The control plane dials out.** It keeps one WebSocket to the relay (the tunnel) and, for each connection the
//!   relay announces on it, opens one more to carry it. The relay answers its own name, its API, with a certificate
//!   of its own.

pub mod client;
pub mod config;
pub mod hello;
pub mod names;
pub mod proxy;

mod api;
mod refusals;
mod route;

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sqlx::SqlitePool;
use tokio::sync::{Notify, Semaphore, mpsc, oneshot};

pub use config::{Config, Limits};

/// What a control plane signs to open its tunnel: this, its name's label, a newline and the relay's nonce.
pub const AUTH_CONTEXT: &str = "fleetlayer-relay tunnel v1\n";

/// The bytes signed for `label` and the relay's `nonce` (base64, as sent).
pub fn auth_message(label: &str, nonce: &str) -> Vec<u8> {
    format!("{AUTH_CONTEXT}{label}\n{nonce}").into_bytes()
}

/// A message on the tunnel, as JSON text frames.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Frame {
    /// Relay to plane, first: sign this.
    Hello { nonce: String },
    /// Plane to relay: the name's label and the signature, both base64.
    Auth { name: String, sig: String },
    /// Relay to plane: the tunnel carries `address` now.
    Ready { address: String },
    /// Relay to plane: a client is waiting; open `/v1/accept/<id>` to carry it.
    Open { id: String },
}

/// What the relay sends first on each connection's socket (`/v1/accept/<id>`), before the client's bytes: who the
/// client is, since every relayed connection reaches the control plane's listener from loopback.
#[derive(Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct Opened {
    pub client: IpAddr,
}

/// Handshakes (PROXY header and ClientHello) read at once; a connection arriving when all are taken is closed.
const HANDSHAKES: usize = 4096;
/// How long a client has to send its ClientHello.
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);

pub struct Relay {
    pub cfg: Config,
    db: SqlitePool,
    salt: Vec<u8>,
    tls: Option<Arc<fleetlayer_tls::Tls>>,
    tunnels: Mutex<HashMap<String, Arc<Tunnel>>>,
    /// Connections waiting for their control plane to open its side, by the id sent in [`Frame::Open`].
    pending: Mutex<HashMap<String, oneshot::Sender<axum::extract::ws::WebSocket>>>,
    /// Connections to the relay's own name, spliced to its API over loopback: the API sees the loopback port, and
    /// this gives back the client's address for it.
    loopback: Mutex<HashMap<u16, IpAddr>>,
    handshakes: Arc<Semaphore>,
    /// Handshakes in progress per client ([`names::client_key`]).
    handshaking: Mutex<HashMap<IpAddr, u32>>,
    /// Clients blocked for abuse, read from the database at start and every minute.
    blocked_clients: std::sync::RwLock<Vec<names::Blocked>>,
    generation: AtomicU64,
    /// The relay has given out `names_per_week` new names in the last 7 days, shown in `/healthz`: set by a refused
    /// claim, and worked out again every minute so it clears once the week frees up.
    pub(crate) week_full: AtomicBool,
    /// New-name refusals over the last hour, by reason, shown in `/healthz`.
    pub(crate) refusals: Mutex<refusals::Refusals>,
    started: Instant,
}

pub(crate) struct Tunnel {
    generation: u64,
    frames: mpsc::Sender<Frame>,
    kick: Notify,
    streams: Arc<Semaphore>,
    bucket: Mutex<(f64, Instant)>,
    /// Bytes since the last flush to the database.
    bytes: AtomicU64,
    over_cap: AtomicBool,
    /// Each client's share of the name's limits, by [`names::client_key`].
    shares: Mutex<HashMap<IpAddr, Share>>,
}

/// Clients a name keeps shares for at once.
const MAX_SHARES: usize = 50_000;

/// One client's use of one name: its open connections, its rate and its bytes this month (in memory: a relay that
/// restarts starts every share again, which costs an attacker nothing they couldn't get from a second address).
struct Share {
    streams: Arc<Semaphore>,
    bucket: (f64, Instant),
    bytes: Arc<AtomicU64>,
    month: String,
    last: Instant,
}

/// Takes one token from a bucket that fills at `rate` a second, up to a burst of as many.
fn take(bucket: &mut (f64, Instant), rate: u32) -> bool {
    let now = Instant::now();
    let rate = f64::from(rate.max(1));
    bucket.0 = (bucket.0 + now.duration_since(bucket.1).as_secs_f64() * rate).min(rate);
    bucket.1 = now;
    if bucket.0 >= 1.0 {
        bucket.0 -= 1.0;
        true
    } else {
        false
    }
}

/// What a connection the relay let through holds: its slot among the name's connections and its client's, and where
/// its client's bytes are counted.
pub(crate) struct Admitted {
    _name: tokio::sync::OwnedSemaphorePermit,
    _client: tokio::sync::OwnedSemaphorePermit,
    pub(crate) client_bytes: Arc<AtomicU64>,
}

impl Tunnel {
    /// Lets one more connection from `client` through, or says which limit it's past. The client's own share is
    /// checked first, so a client past theirs never takes from the name's.
    fn admit(&self, client: IpAddr, limits: &Limits, month: &str) -> Result<Admitted, &'static str> {
        let (client_slot, client_bytes) = {
            let mut shares = self.shares.lock().expect("shares");
            let key = names::client_key(client);
            if !shares.contains_key(&key) && shares.len() >= MAX_SHARES {
                // Many clients at once (rotating addresses): forget the ones holding nothing first.
                shares.retain(|_, s| {
                    s.last.elapsed() < Duration::from_secs(60)
                        || s.streams.available_permits() < limits.client_streams_per_name
                });
                if shares.len() >= MAX_SHARES {
                    return Err("the name has too many clients at once");
                }
            }
            let share = shares.entry(key).or_insert_with(|| Share {
                streams: Arc::new(Semaphore::new(limits.client_streams_per_name)),
                bucket: (f64::from(limits.client_connections_per_second), Instant::now()),
                bytes: Arc::new(AtomicU64::new(0)),
                month: month.to_owned(),
                last: Instant::now(),
            });
            share.last = Instant::now();
            if share.month != month {
                share.month = month.to_owned();
                share.bytes.store(0, Ordering::Relaxed);
            }
            if share.bytes.load(Ordering::Relaxed) >= limits.client_bytes_per_month {
                return Err("the client is past its monthly bytes for the name");
            }
            let Ok(slot) = share.streams.clone().try_acquire_owned() else {
                return Err("the client has its most connections open to the name");
            };
            if !take(&mut share.bucket, limits.client_connections_per_second) {
                return Err("the client is over its connections a second to the name");
            }
            (slot, share.bytes.clone())
        };
        let Ok(name_slot) = self.streams.clone().try_acquire_owned() else {
            return Err("the name has its most connections open");
        };
        if !take(&mut self.bucket.lock().expect("bucket"), limits.connections_per_second) {
            return Err("the name is over its connections a second");
        }
        Ok(Admitted { _name: name_slot, _client: client_slot, client_bytes })
    }

    /// Forgets shares nobody has used for an hour and that hold no connection.
    fn prune(&self, limits: &Limits) {
        self.shares.lock().expect("shares").retain(|_, s| {
            s.last.elapsed() < Duration::from_secs(3600)
                || s.streams.available_permits() < limits.client_streams_per_name
        });
    }
}

/// A handshake slot one client holds; given back when dropped.
pub(crate) struct Handshaking<'a> {
    relay: &'a Relay,
    key: IpAddr,
}

impl Drop for Handshaking<'_> {
    fn drop(&mut self) {
        let mut map = self.relay.handshaking.lock().expect("handshaking");
        if let Some(n) = map.get_mut(&self.key) {
            *n -= 1;
            if *n == 0 {
                map.remove(&self.key);
            }
        }
    }
}

/// A started relay: where it listens.
pub struct Running {
    pub public: SocketAddr,
    pub api: SocketAddr,
    pub relay: Arc<Relay>,
}

/// Starts the relay: its own certificate (unless `own_tls` is false, for tests: the API is then plain HTTP on
/// loopback), the API, the public listener and the housekeeping.
pub async fn start(cfg: Config, own_tls: bool) -> anyhow::Result<Running> {
    let db = names::open(&cfg.dir).await?;
    let blocked_clients = names::blocked_clients(&db).await?;
    let salt = names::salt(&cfg.dir)?;
    let api_tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let api_addr = api_tcp.local_addr()?;
    let tls = if own_tls {
        let tls = fleetlayer_tls::Tls::new(
            fleetlayer_tls::Settings {
                names: vec![cfg.name.clone()],
                directory: cfg.acme_directory.clone().unwrap_or_else(|| fleetlayer_tls::LETS_ENCRYPT.to_owned()),
                dir: cfg.dir.join("tls"),
                acme_root: cfg.acme_root.clone(),
                eab: None,
            },
            Arc::new(fleetlayer_tls::DirStore::new(cfg.dir.join("certificates"))),
        )?;
        tokio::spawn(tls.clone().run());
        Some(tls)
    } else {
        None
    };
    let public = tokio::net::TcpListener::bind(&cfg.listen).await?;
    let public_addr = public.local_addr()?;
    let relay = Arc::new(Relay {
        db,
        salt,
        tls: tls.clone(),
        tunnels: Mutex::default(),
        pending: Mutex::default(),
        loopback: Mutex::default(),
        handshakes: Arc::new(Semaphore::new(HANDSHAKES)),
        handshaking: Mutex::default(),
        blocked_clients: std::sync::RwLock::new(blocked_clients),
        generation: AtomicU64::new(0),
        week_full: AtomicBool::new(false),
        refusals: Mutex::default(),
        started: Instant::now(),
        cfg,
    });
    let router = api::router(relay.clone());
    match tls {
        Some(tls) => {
            let listener = fleetlayer_tls::TlsListener::new(api_tcp, tls.server_config())?;
            let app = router
                .layer(axum::middleware::from_fn(fleetlayer_tls::plain_connect_info))
                .into_make_service_with_connect_info::<fleetlayer_tls::TlsAddr>();
            tokio::spawn(async move {
                let e = axum::serve(listener, app).await;
                tracing::error!(error = ?e, "the API stopped");
                std::process::exit(1);
            });
        }
        None => {
            let app = router.into_make_service_with_connect_info::<SocketAddr>();
            tokio::spawn(async move {
                let e = axum::serve(api_tcp, app).await;
                tracing::error!(error = ?e, "the API stopped");
            });
        }
    }
    tokio::spawn(route::run(public, relay.clone(), api_addr));
    tokio::spawn(housekeeping(relay.clone()));
    tracing::info!(name = %relay.cfg.name, listen = %public_addr, "relay running");
    Ok(Running { public: public_addr, api: api_addr, relay })
}

impl Relay {
    fn now() -> i64 {
        jiff::Timestamp::now().as_second()
    }

    fn month() -> String {
        jiff::Timestamp::now().strftime("%Y-%m").to_string()
    }

    /// The control plane's address for a label.
    pub fn address(&self, label: &str) -> String {
        format!("https://{label}.{}", self.cfg.name)
    }

    /// The label of `host` when it's one of this relay's control planes (`<label>.<name>`).
    fn label_of<'a>(&self, host: &'a str) -> Option<&'a str> {
        let label = host.strip_suffix(&self.cfg.name)?.strip_suffix('.')?;
        names::is_label(label).then_some(label)
    }

    /// Notes a refused claim for `/healthz`.
    pub(crate) fn refused(&self, reason: refusals::Reason) {
        self.refusals.lock().expect("refusals").add(reason, Self::now());
    }

    /// The client's address for a request the API got from `peer`.
    fn client_ip(&self, peer: SocketAddr) -> IpAddr {
        if peer.ip().is_loopback()
            && let Some(ip) = self.loopback.lock().expect("loopback").get(&peer.port())
        {
            return *ip;
        }
        peer.ip()
    }

    /// Whether `client` is blocked for abuse.
    pub(crate) fn client_blocked(&self, client: IpAddr) -> bool {
        self.blocked_clients.read().expect("blocked clients").iter().any(|b| b.contains(client))
    }

    /// A handshake slot for `client`, unless they already hold their share of them.
    pub(crate) fn handshake(&self, client: IpAddr) -> Option<Handshaking<'_>> {
        let key = names::client_key(client);
        let mut map = self.handshaking.lock().expect("handshaking");
        let n = map.entry(key).or_insert(0);
        if *n >= self.cfg.limits.handshakes_per_client {
            return None;
        }
        *n += 1;
        Some(Handshaking { relay: self, key })
    }

    fn tunnel(&self, label: &str) -> Option<Arc<Tunnel>> {
        self.tunnels.lock().expect("tunnels").get(label).cloned()
    }

    /// Adds a tunnel for `label`, replacing (and ending) any it had.
    async fn add_tunnel(&self, label: &str, frames: mpsc::Sender<Frame>) -> anyhow::Result<Arc<Tunnel>> {
        let over = names::month_bytes(&self.db, label, &Self::month()).await? >= self.cfg.limits.bytes_per_month;
        let t = Arc::new(Tunnel {
            generation: self.generation.fetch_add(1, Ordering::Relaxed),
            frames,
            kick: Notify::new(),
            streams: Arc::new(Semaphore::new(self.cfg.limits.streams_per_name)),
            bucket: Mutex::new((f64::from(self.cfg.limits.connections_per_second), Instant::now())),
            bytes: AtomicU64::new(0),
            over_cap: AtomicBool::new(over),
            shares: Mutex::default(),
        });
        if let Some(old) = self.tunnels.lock().expect("tunnels").insert(label.to_owned(), t.clone()) {
            old.kick.notify_one();
        }
        names::touch(&self.db, label, Self::now()).await?;
        Ok(t)
    }

    async fn remove_tunnel(&self, label: &str, t: &Tunnel) {
        {
            let mut map = self.tunnels.lock().expect("tunnels");
            if map.get(label).is_some_and(|cur| cur.generation == t.generation) {
                map.remove(label);
            }
        }
        self.flush(label, t).await;
    }

    async fn flush(&self, label: &str, t: &Tunnel) {
        // A connected tunnel counts as seen even when nothing passes, so a quiet name is never released (and can
        // still be blocked or capped).
        let _ = names::touch(&self.db, label, Self::now()).await;
        let n = t.bytes.swap(0, Ordering::Relaxed);
        if n == 0 {
            return;
        }
        match names::add_bytes(&self.db, label, &Self::month(), n).await {
            Ok(total) => {
                // An alert, never a stop: many clients together could otherwise cut the owner off for the month.
                let over = total >= self.cfg.limits.bytes_per_month;
                if over && !t.over_cap.swap(true, Ordering::Relaxed) {
                    tracing::warn!(
                        label,
                        total,
                        "a name passed its monthly bytes: look at who uses it, and block if it's abuse"
                    );
                }
            }
            Err(e) => tracing::warn!(label, error = %e, "couldn't count a name's bytes"),
        }
    }

    /// What `/healthz` says.
    pub fn health(&self) -> serde_json::Value {
        let mut problems = Vec::new();
        let tls = self.tls.as_ref().map(|t| t.status());
        let now = u64::try_from(Self::now()).unwrap_or(0);
        match &tls {
            Some(fleetlayer_tls::Status::Waiting { since, last_error, .. }) if now.saturating_sub(*since) > 86_400 => {
                problems.push(format!("no certificate for the relay's own name after a day: {last_error:?}"));
            }
            Some(fleetlayer_tls::Status::Ready { not_after, .. }) if *not_after < now + 7 * 86_400 => {
                problems.push("the relay's own certificate ends within a week".to_owned());
            }
            _ => {}
        }
        problems.extend(self.tls.as_ref().map(|t| t.problems()).unwrap_or_default());
        serde_json::json!({
            "ok": problems.is_empty(),
            "problems": problems,
            "tls": tls,
            "tunnels": self.tunnels.lock().expect("tunnels").len(),
            "namesPastMonthlyBytes": self
                .tunnels
                .lock()
                .expect("tunnels")
                .iter()
                .filter(|(_, t)| t.over_cap.load(Ordering::Relaxed))
                .map(|(l, _)| l.clone())
                .collect::<Vec<_>>(),
            "newNamesFullThisWeek": self.week_full.load(Ordering::Relaxed),
            "newNameRefusalsLastHour": self.refusals.lock().expect("refusals").last_hour(Self::now()),
            "uptimeSeconds": self.started.elapsed().as_secs(),
        })
    }
}

/// Every minute: counts each tunnel's bytes, ends tunnels of names blocked since, checks the week's new names, and
/// once a day releases idle names.
async fn housekeeping(relay: Arc<Relay>) {
    let mut tick = tokio::time::interval(Duration::from_secs(60));
    let mut last_sweep: Option<Instant> = None;
    loop {
        tick.tick().await;
        let all: Vec<(String, Arc<Tunnel>)> =
            relay.tunnels.lock().expect("tunnels").iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        for (label, t) in &all {
            relay.flush(label, t).await;
            t.prune(&relay.cfg.limits);
        }
        match names::blocked(&relay.db).await {
            Ok(blocked) => {
                for label in blocked {
                    if let Some(t) = relay.tunnel(&label) {
                        tracing::info!(label, "ending a blocked name's tunnel");
                        t.kick.notify_one();
                    }
                }
            }
            Err(e) => tracing::warn!(error = %e, "couldn't read blocked names"),
        }
        match names::blocked_clients(&relay.db).await {
            Ok(list) => *relay.blocked_clients.write().expect("blocked clients") = list,
            Err(e) => tracing::warn!(error = %e, "couldn't read blocked clients"),
        }
        match names::new_this_week(&relay.db, Relay::now()).await {
            Ok(n) => {
                let full = n >= i64::from(relay.cfg.limits.names_per_week);
                if full && !relay.week_full.swap(true, Ordering::Relaxed) {
                    tracing::warn!(new_names = n, "the relay has given out this week's new names: claims are refused");
                } else if !full {
                    relay.week_full.store(false, Ordering::Relaxed);
                }
            }
            Err(e) => tracing::warn!(error = %e, "couldn't count the week's new names"),
        }
        if last_sweep.is_none_or(|t| t.elapsed() > Duration::from_secs(86_400)) {
            last_sweep = Some(Instant::now());
            let cutoff = Relay::now() - i64::from(relay.cfg.limits.idle_days) * 86_400;
            match names::sweep(&relay.db, cutoff).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(released = n, "released idle names"),
                Err(e) => tracing::warn!(error = %e, "couldn't release idle names"),
            }
        }
    }
}

#[cfg(test)]
mod tests;
