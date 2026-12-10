//! Making cells: what `fleetlayer-cells create` does with the administrator's credentials, and the provisioner
//! (`fleetlayer-cells provision`), which does the same on signed requests from an account service.
//!
//! The provisioner holds the only rights the manager lacks: creating a cell's namespace and writing its Secrets. It
//! never deletes (a deletion will need the owner's device-signed statement), never picks a cell's release beyond its
//! settings' default, and answers only requests signed with an Ed25519 key its settings list, each once.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, anyhow, ensure};
use axum::body::Bytes;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use k8s_openapi::api::core::v1::{Namespace, Secret};
use k8s_openapi::api::rbac::v1::RoleBinding;
use kube::api::{Api, ApiResource, DynamicObject, GroupVersionKind, ListParams, Patch, PatchParams, PostParams};
use kube::{Client, ResourceExt};
use rand::Rng as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::config::{self, Config, namespace};
use crate::crd::{Cell, CellSpec, Phase};
use crate::creds::{self, Credentials, Key};
use crate::{policy, render};

/// Annotation naming the plane a cell was made for, on its namespace and its Cell.
pub const PLANE_ANNOTATION: &str = "fleetlayer.dev/plane";
pub const SIGNATURE_HEADER: &str = "fleetlayer-signature";
/// How far a request's time may be from ours, and how long its nonce is remembered.
pub const SKEW_SECS: i64 = 300;
const MAX_BODY: usize = 16 * 1024;

/// The settings' `provisioner:` section.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(default = "default_listen")]
    pub listen: String,
    /// The region this cluster serves: a request for another is refused.
    pub region: String,
    /// New cells' release. Default: the last one in `releases:`.
    #[serde(default)]
    pub release: Option<String>,
    /// The public keys requests may be signed with (Ed25519, base64), by ID: more than one while one is replaced.
    pub keys: Vec<RequestKey>,
    /// age recipients (`age1…`, post-quantum `age1pq…`) each new cell's replica encryption key is sealed to, in the
    /// provisioner's log: without one, the only copy is the cell's own Secret.
    #[serde(default)]
    pub escrow_recipients: Vec<String>,
    /// The append-only log, on the provisioner's volume.
    #[serde(default = "default_log")]
    pub log: String,
    /// The folder holding the key cells' credentials are made from (`access-key-id`, `secret-access-key`): R2's
    /// parent key, or the cells' shared key.
    #[serde(default = "default_key_dir")]
    pub key_dir: String,
    /// Give every cell the same storage key (`replica.credentials: static`): only for one team's cells, since any
    /// cell could then reach every other cell's replica. Without it, the provisioner needs per-cell credentials.
    #[serde(default)]
    pub shared_key: bool,
    /// Namespaces whose pods may reach the provisioner (its account service): a NetworkPolicy then shuts out the
    /// rest. Empty: no policy, any pod can try (requests still need a signature).
    #[serde(default)]
    pub ingress_namespaces: Vec<String>,
    /// How often credentials are checked for renewal, in seconds.
    #[serde(default = "default_renew_interval")]
    pub renew_interval_secs: u64,
    /// The public addresses your ingress gives each cell, for the account service to show its owner.
    #[serde(default)]
    pub public: PublicUrls,
    /// How many suspensions it accepts in any hour. Unpaid planes trickle in: a burst means the account service's key
    /// is in the wrong hands or its clock went wrong, so past this it refuses them and its heartbeat fails.
    #[serde(default = "default_max_suspensions")]
    pub max_suspensions_per_hour: usize,
    /// Support access windows (`crate::support`): off unless `support.windows` is on.
    #[serde(default, skip_serializing_if = "crate::support::Settings::is_off_and_empty")]
    pub support: crate::support::Settings,
    /// The witnesses every cell's key log asks to cosign its checkpoints (`crate::witnesses`), as control.yaml's
    /// `key_log_witnesses`: `{url, key}` each. A running cell takes a change at its next restart.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub key_log_witnesses: Vec<crate::witnesses::Witness>,
    /// Key-log keys made ahead of the cells that use them, listed for the witnesses (`crate::key_log_pool`). Without
    /// it each cell's key is made with the cell, and no list is served.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_log_pool: Option<crate::key_log_pool::Settings>,
}

fn default_max_suspensions() -> usize {
    5
}

/// Suspensions accepted in the last hour, and when one was last refused for being past the limit.
#[derive(Default)]
pub struct Burst {
    accepted: std::collections::VecDeque<std::time::Instant>,
    refused: Option<std::time::Instant>,
}

const HOUR: Duration = Duration::from_secs(3600);

impl Burst {
    /// Counts one more suspension at `now`, or refuses it when `max` were accepted in the hour before.
    fn take(&mut self, max: usize, now: std::time::Instant) -> bool {
        while self.accepted.front().is_some_and(|t| now.duration_since(*t) >= HOUR) {
            self.accepted.pop_front();
        }
        if self.accepted.len() >= max {
            self.refused = Some(now);
            return false;
        }
        self.accepted.push_back(now);
        true
    }

    /// Whether one was refused within the last hour.
    fn tripped(&self, now: std::time::Instant) -> bool {
        self.refused.is_some_and(|t| now.duration_since(t) < HOUR)
    }
}

/// URL patterns with `{cell}` for the cell's name (`https://hooks-{cell}.example.com`): the manager assumes no
/// hostname, so whoever runs the ingress says where it routes each cell. Unset: the answer gives null.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PublicUrls {
    /// Where senders deliver the cell's webhooks (routed to its `hooks_address`).
    #[serde(default)]
    pub hooks_url: Option<String>,
    /// The cell's dashboard (routed to its `dashboard_address`).
    #[serde(default)]
    pub dashboard_url: Option<String>,
}

impl PublicUrls {
    fn check(&self) -> anyhow::Result<()> {
        for (name, url) in [("hooks_url", &self.hooks_url), ("dashboard_url", &self.dashboard_url)] {
            if let Some(u) = url {
                ensure!(
                    u.starts_with("https://") && u.contains("{cell}"),
                    "provisioner.public.{name} {u:?} isn't an https:// URL with {{cell}} in it"
                );
            }
        }
        // The dashboard's goes to its control plane (`dashboard_file`), which refuses to start on an address it can't
        // take, and is its origin for browser keys: a host and nothing else.
        if let Some(u) = &self.dashboard_url {
            let host = u.strip_prefix("https://").unwrap_or_default();
            ensure!(
                !host.is_empty()
                    && !host.contains(['?', '#', '@', '/', '\\'])
                    && !u.chars().any(|c| c.is_whitespace() || c.is_control()),
                "provisioner.public.dashboard_url {u:?} must be https://<host> and nothing else (no path, query or credentials)"
            );
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RequestKey {
    pub id: String,
    pub public_key: String,
}

fn default_listen() -> String {
    "0.0.0.0:7701".into()
}
fn default_log() -> String {
    "/data/provisioner.jsonl".into()
}
fn default_key_dir() -> String {
    "/secrets/provisioner".into()
}
fn default_renew_interval() -> u64 {
    600
}

impl Settings {
    pub fn check(&self, config: &Config) -> anyhow::Result<()> {
        ensure!(!self.keys.is_empty(), "provisioner.keys is empty: no request could be accepted");
        self.support.check()?;
        crate::witnesses::check(&self.key_log_witnesses)?;
        if let Some(p) = &self.key_log_pool {
            p.check()?;
            crate::key_log_pool::check_witnesses(&self.key_log_witnesses)?;
        }
        for k in &self.keys {
            public_key(&k.public_key).with_context(|| format!("provisioner.keys {}", k.id))?;
            ensure!(
                !k.id.is_empty() && k.id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
                "provisioner.keys: the ID {:?} isn't letters, digits, - and _",
                k.id
            );
        }
        ensure!(
            self.shared_key || config.replica.credentials.renew_hours().is_some(),
            "the provisioner gives every cell the same storage key with replica.credentials static, so one cell could \
             reach another's replica: use per-cell credentials (kind: r2), or set provisioner.shared_key: true for \
             one team's cells"
        );
        if let Some(r) = &self.release {
            ensure!(config.release(r).is_some(), "provisioner.release {r} isn't one of the releases");
        }
        for r in &self.escrow_recipients {
            recipient(r).with_context(|| format!("provisioner.escrow_recipients {r}"))?;
        }
        ensure!(
            config.tls.is_none() || self.public.hooks_url.is_none(),
            "provisioner.public.hooks_url and tls: both name the cells' webhook addresses; with tls: leave hooks_url out \
             (each cell's is https://<cell>.hooks.<zone>)"
        );
        self.public.check()
    }

    pub fn release<'a>(&'a self, config: &'a Config) -> Option<&'a str> {
        self.release.as_deref().or_else(|| config.releases.last().map(|r| r.name.as_str()))
    }
}

fn public_key(b64: &str) -> anyhow::Result<VerifyingKey> {
    let raw = STANDARD.decode(b64.trim()).context("not base64")?;
    let raw: [u8; 32] = raw.try_into().map_err(|_| anyhow!("not 32 bytes"))?;
    VerifyingKey::from_bytes(&raw).map_err(|e| anyhow!("not an Ed25519 key: {e}"))
}

fn recipient(r: &str) -> anyhow::Result<Box<dyn age::Recipient + Send>> {
    use std::str::FromStr;
    if let Ok(pq) = age::pq::Recipient::from_str(r) {
        return Ok(Box::new(pq));
    }
    // Classic recipients are still accepted for an operator's existing key; prefer post-quantum ones.
    #[allow(
        deprecated,
        reason = "age's classic X25519 keys, deprecated in favour of post-quantum ones: an operator's existing escrow key is still accepted"
    )]
    age::x25519::Recipient::from_str(r).map(|x| Box::new(x) as _).map_err(|e| anyhow!("not an age recipient: {e}"))
}

/// `plain` sealed to every recipient, armored.
pub fn seal(recipients: &[String], plain: &[u8]) -> anyhow::Result<String> {
    let rs: Vec<Box<dyn age::Recipient + Send>> = recipients.iter().map(|r| recipient(r)).collect::<Result<_, _>>()?;
    let enc = age::Encryptor::with_recipients(rs.iter().map(|r| r.as_ref() as &dyn age::Recipient))?;
    let mut out = vec![];
    let a = age::armor::ArmoredWriter::wrap_output(&mut out, age::armor::Format::AsciiArmor)?;
    let mut w = enc.wrap_output(a)?;
    w.write_all(plain)?;
    w.finish()?.finish()?;
    Ok(String::from_utf8(out)?)
}

// ---- Signed requests ----

/// What a signature covers of a request, besides its time and nonce.
#[derive(Clone, Copy)]
pub struct Req<'a> {
    pub method: &'a str,
    /// The Host header as sent (`host[:port]`); compared in lowercase.
    pub host: &'a str,
    /// The path with any query.
    pub path: &'a str,
    pub body: &'a [u8],
}

/// The text a request's signature covers: its time, nonce, method, host, path (with any query) and body's hash.
pub fn signed_text(t: i64, nonce: &str, r: Req) -> String {
    format!(
        "{t}\n{nonce}\n{}\n{}\n{}\n{}",
        r.method,
        r.host.to_ascii_lowercase(),
        r.path,
        hex::encode(Sha256::digest(r.body))
    )
}

/// The `Fleetlayer-Signature` header for a request (the account service's side; here for tests and the CLI).
pub fn sign(key: &SigningKey, keyid: &str, t: i64, nonce: &str, r: Req) -> String {
    let sig = key.sign(signed_text(t, nonce, r).as_bytes());
    format!("keyid={keyid},t={t},n={nonce},sig={}", URL_SAFE_NO_PAD.encode(sig.to_bytes()))
}

/// The nonces seen within the skew window, by key, and when this process started: a request signed before that is
/// refused, since a nonce it used before a restart isn't remembered.
pub struct Seen(Mutex<HashMap<(String, String), i64>>, i64);

impl Seen {
    pub fn new(started: i64) -> Seen {
        Seen(Mutex::new(HashMap::new()), started)
    }
}

#[derive(Debug, PartialEq)]
pub enum Refused {
    Malformed(&'static str),
    UnknownKey,
    Stale,
    Replayed,
    BadSignature,
}

/// Checks a request's signature against the settings' keys and records its nonce. Returns the key's ID.
pub fn verify(header: &str, r: Req, keys: &[RequestKey], now: i64, seen: &Seen) -> Result<String, Refused> {
    let mut fields: HashMap<&str, &str> = HashMap::new();
    for part in header.split(',') {
        let (k, v) = part.trim().split_once('=').ok_or(Refused::Malformed("a field without ="))?;
        if fields.insert(k, v).is_some() {
            return Err(Refused::Malformed("a field twice"));
        }
    }
    let get = |k: &str| fields.get(k).copied().ok_or(Refused::Malformed("a field is missing"));
    let (keyid, t, nonce, sig) = (get("keyid")?, get("t")?, get("n")?, get("sig")?);
    let t: i64 = t.parse().map_err(|_| Refused::Malformed("t isn't a number"))?;
    if nonce.is_empty()
        || nonce.len() > 64
        || !nonce.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(Refused::Malformed("n isn't a nonce"));
    }
    let key = keys.iter().find(|k| k.id == keyid).ok_or(Refused::UnknownKey)?;
    let public = public_key(&key.public_key).map_err(|_| Refused::UnknownKey)?;
    if (now - t).abs() > SKEW_SECS || t < seen.1 {
        return Err(Refused::Stale);
    }
    let raw =
        URL_SAFE_NO_PAD.decode(sig.trim_end_matches('=')).map_err(|_| Refused::Malformed("sig isn't base64url"))?;
    let raw: [u8; 64] = raw.try_into().map_err(|_| Refused::Malformed("sig isn't 64 bytes"))?;
    public
        .verify_strict(signed_text(t, nonce, r).as_bytes(), &Signature::from_bytes(&raw))
        .map_err(|_| Refused::BadSignature)?;
    // Only a valid signature takes a place in the replay list, so nobody can fill it with junk.
    let mut seen = seen.0.lock().expect("seen lock");
    seen.retain(|_, at| (now - *at).abs() <= 2 * SKEW_SECS);
    if seen.insert((keyid.to_string(), nonce.to_string()), now).is_some() {
        return Err(Refused::Replayed);
    }
    Ok(keyid.to_string())
}

// ---- The log ----

/// An append-only log of requests and what was done, each line holding the hash of the one before, written and
/// synced before the provisioner acts.
pub struct Log {
    path: PathBuf,
    last: Mutex<String>,
}

impl Log {
    pub fn open(path: &Path) -> anyhow::Result<Log> {
        let last = match std::fs::read_to_string(path) {
            Ok(text) => text.lines().last().map(|l| hex::encode(Sha256::digest(l.as_bytes()))).unwrap_or_default(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        Ok(Log { path: path.to_path_buf(), last: Mutex::new(last) })
    }

    pub fn append(&self, mut entry: Value) -> anyhow::Result<()> {
        let mut last = self.last.lock().expect("log lock");
        entry["at"] = json!(jiff::Timestamp::now().to_string());
        entry["prev"] = json!(*last);
        let line = serde_json::to_string(&entry)?;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .with_context(|| format!("opening {}", self.path.display()))?;
        writeln!(f, "{line}")?;
        f.sync_all()?;
        *last = hex::encode(Sha256::digest(line.as_bytes()));
        tracing::info!(target: "provisioner_log", "{line}");
        Ok(())
    }
}

// ---- Making a cell ----

pub struct NewCell {
    pub name: String,
    pub release: String,
    pub node: Option<String>,
    pub storage: Option<String>,
    pub plane: Option<String>,
    /// Make the plane's setup code with the cell, one that lasts until the root is made, and answer it once: for the
    /// operator's `create`. The provisioner makes none: the account service asks for a short-lived one when the owner
    /// is ready (`POST /v1/cells/<name>/setup-code`).
    pub standing_code: bool,
    /// The key log's secret, from the key log pool: without it the cell gets a new one.
    pub key_log_secret: Option<String>,
    /// Asked just before the cell's Secret is written with `key_log_secret`: false when the pool withdrew the key (a
    /// burn), and the create is refused.
    pub key_log_check: Option<Box<dyn Fn() -> bool + Send + Sync>>,
}

/// How long a setup code from the provisioner works: long enough for the owner to type it into the app.
pub const SETUP_CODE_SECS: i64 = 15 * 60;

#[derive(Debug)]
pub enum CreateError {
    /// The name is taken by a cell made for another plane.
    Taken(String),
    Other(anyhow::Error),
}

impl<E: Into<anyhow::Error>> From<E> for CreateError {
    fn from(e: E) -> Self {
        CreateError::Other(e.into())
    }
}

fn exists(e: &kube::Error) -> bool {
    matches!(e, kube::Error::Api(a) if a.code == 409)
}

pub(crate) async fn create_or_keep<K>(api: &Api<K>, obj: &K) -> Result<(), kube::Error>
where
    K: kube::Resource + Clone + serde::de::DeserializeOwned + Serialize + std::fmt::Debug,
{
    match api.create(&PostParams::default(), obj).await {
        Ok(_) => Ok(()),
        Err(e) if exists(&e) => Ok(()),
        Err(e) => Err(e),
    }
}

/// Makes a cell, or finishes making one an earlier call started: its namespace, the manager's and the provisioner's
/// access to it, its Secrets and the Cell. Nothing that exists is changed but the key log's witnesses, kept in step with the
/// provisioner's, so a retry can't replace a cell's keys.
/// `sse_key` is the replica's encryption key to use if the cell has none yet (else a new one is made).
pub async fn create_cell(
    client: &Client,
    config: &Config,
    key: &Key,
    new: &NewCell,
    sse_key: Option<String>,
) -> Result<Created, CreateError> {
    config::check_cell_name(&new.name)?;
    if config.release(&new.release).is_none() {
        return Err(anyhow!("release {} isn't one of the approved releases", new.release).into());
    }
    let ns = namespace(&new.name);
    let namespaces: Api<Namespace> = Api::all(client.clone());
    let cells: Api<Cell> = Api::all(client.clone());
    let plane_of =
        |a: Option<&std::collections::BTreeMap<String, String>>| a.and_then(|a| a.get(PLANE_ANNOTATION)).cloned();
    if let Some(existing) = namespaces.get_opt(&ns).await? {
        if plane_of(existing.metadata.annotations.as_ref()) != new.plane {
            return Err(CreateError::Taken(format!("{ns} exists for another plane")));
        }
    } else {
        let mut object = render::namespace_object(&new.name)?;
        if let Some(p) = &new.plane {
            object.annotations_mut().insert(PLANE_ANNOTATION.into(), p.clone());
        }
        create_or_keep(&namespaces, &object).await?;
        // Another request may have made it between our look and our create: check whose it is.
        let made = namespaces.get(&ns).await?;
        if plane_of(made.metadata.annotations.as_ref()) != new.plane {
            return Err(CreateError::Taken(format!("{ns} was just made for another plane")));
        }
    }
    if let Some(existing) = cells.get_opt(&new.name).await?
        && plane_of(existing.metadata.annotations.as_ref()) != new.plane
    {
        return Err(CreateError::Taken(format!("the cell {} exists for another plane", new.name)));
    }

    let bindings: Api<RoleBinding> = Api::namespaced(client.clone(), &ns);
    create_or_keep(&bindings, &serde_json::from_value(policy::cell_role_binding(config, &new.name))?).await?;
    create_or_keep(&bindings, &serde_json::from_value(policy::provisioner_role_binding(config, &new.name))?).await?;

    let secrets: Api<Secret> = Api::namespaced(client.clone(), &ns);
    // The signer's join token first, then read back: a retry after a crash between the two Secrets puts the hash of
    // the token that's really there into cell-secrets, never a new one's.
    if secrets.get_opt(render::SIGNER).await?.is_none() {
        let signer: Secret = serde_json::from_value(json!({
            "metadata": { "name": render::SIGNER },
            "stringData": { render::SIGNER_JOIN_KEY: format!("flj_{}", hex::encode(random_bytes(32))) }
        }))?;
        create_or_keep(&secrets, &signer).await?;
    }
    let signer = secrets.get(render::SIGNER).await?;
    let join = signer
        .data
        .as_ref()
        .and_then(|d| d.get(render::SIGNER_JOIN_KEY))
        .map(|b| String::from_utf8_lossy(&b.0).trim().to_string())
        .filter(|t| t.starts_with("flj_"))
        .ok_or_else(|| CreateError::Other(anyhow!("the cell's Secret {} holds no join token", render::SIGNER)))?;
    // The dashboard's view token and its public address (when the ingress gives it one), the same way: its Secret
    // first, then read back, so cell-secrets holds the hash of the token that's really there.
    let dashboard_url = config
        .provisioner
        .as_ref()
        .and_then(|p| p.public.dashboard_url.as_ref())
        .map(|p| p.replace("{cell}", &new.name));
    if secrets.get_opt(render::DASHBOARD_SECRET).await?.is_none() {
        let mut data = json!({ render::DASHBOARD_TOKEN_KEY: format!("flt_{}", hex::encode(random_bytes(32))) });
        if let Some(url) = &dashboard_url {
            data[render::DASHBOARD_URL_KEY] = json!(url);
        }
        let dashboard: Secret =
            serde_json::from_value(json!({ "metadata": { "name": render::DASHBOARD_SECRET }, "stringData": data }))?;
        create_or_keep(&secrets, &dashboard).await?;
    }
    let dashboard = secrets.get(render::DASHBOARD_SECRET).await?;
    let read = |key: &str| {
        dashboard.data.as_ref().and_then(|d| d.get(key)).map(|b| String::from_utf8_lossy(&b.0).trim().to_string())
    };
    let view_token = read(render::DASHBOARD_TOKEN_KEY)
        .filter(|t| t.starts_with("flt_"))
        .ok_or_else(|| CreateError::Other(anyhow!("the cell's Secret {} holds no token", render::DASHBOARD_SECRET)))?;
    if secrets.get_opt(render::SECRETS).await?.is_none() {
        if new.key_log_check.as_ref().is_some_and(|still| !still()) {
            return Err(anyhow!("the key log pool withdrew the cell's key log key: ask again").into());
        }
        let mut data = json!({
            "admin-token": random(48),
            "audit-key": random(48),
            render::KEY_LOG_KEY: new.key_log_secret.clone().unwrap_or_else(|| random(48)),
            render::SIGNER_JOIN_HASH_KEY: hex::encode(Sha256::digest(join.as_bytes())),
            render::VIEW_TOKEN_HASH_KEY: hex::encode(Sha256::digest(view_token.as_bytes())),
        });
        if let Some(url) = read(render::DASHBOARD_URL_KEY) {
            data[render::DASHBOARD_URL_KEY] = json!(url);
        }
        // The names control gets its certificate for and answers to (docs/tls.md), and where it gets it.
        if let Some(tls) = &config.tls {
            let names = tls.names(&new.name);
            data[render::TLS_NAMES_KEY] = json!(names.api);
            data[render::TLS_HOOKS_NAMES_KEY] = json!(names.hooks);
            data[render::ACME_DIRECTORY_KEY] = json!(tls.acme_directory);
        }
        let cell_secrets: Secret =
            serde_json::from_value(json!({ "metadata": { "name": render::SECRETS }, "stringData": data }))?;
        create_or_keep(&secrets, &cell_secrets).await?;
    }
    // The key log's witnesses before the pod starts, since the plane reads them only then; and before the setup code,
    // which a failure after it would lose.
    if let Some(p) = &config.provisioner {
        crate::witnesses::sync(client, &new.name, &p.key_log_witnesses).await?;
    }
    // The plane's setup code: only its hash is kept, so only the call that writes it can answer it.
    let mut setup_code = None;
    if new.standing_code && secrets.get_opt(render::SETUP_SECRET).await?.is_none() {
        let code = new_setup_code();
        match secrets.create(&PostParams::default(), &setup_secret(&code, None)?).await {
            Ok(_) => setup_code = Some(code),
            Err(e) if exists(&e) => {}
            Err(e) => return Err(e.into()),
        }
    }
    let mut key_used = false;
    if secrets.get_opt(render::REPLICA_SECRET).await?.is_none() {
        let sse = sse_key.unwrap_or_else(|| STANDARD.encode(random_bytes(32)));
        let replica = replica_secret(config, key, &new.name, &sse, jiff::Timestamp::now())?;
        match secrets.create(&PostParams::default(), &replica).await {
            Ok(_) => key_used = true,
            Err(e) if exists(&e) => {}
            Err(e) => return Err(e.into()),
        }
    }
    // The cell's route, before its Cell: the control plane asks for its certificate as it starts, and the CA's check
    // must reach it.
    if let Some(tls) = &config.tls {
        let routes: Api<DynamicObject> = Api::namespaced_with(client.clone(), &ns, &route_resource());
        let route: DynamicObject = serde_json::from_value(render::route_object(&new.name, tls))?;
        create_or_keep(&routes, &route).await?;
    }
    if cells.get_opt(&new.name).await?.is_none() {
        let mut cell = Cell::new(
            &new.name,
            CellSpec {
                release: new.release.clone(),
                node: new.node.clone(),
                storage: new.storage.clone(),
                ..Default::default()
            },
        );
        if let Some(p) = &new.plane {
            cell.annotations_mut().insert(PLANE_ANNOTATION.into(), p.clone());
        }
        create_or_keep(&cells, &cell).await?;
    }
    let made = cells.get(&new.name).await?;
    if plane_of(made.metadata.annotations.as_ref()) != new.plane {
        return Err(CreateError::Taken(format!("the cell {} was just made for another plane", new.name)));
    }
    Ok(Created { key_used, setup_code })
}

/// Traefik's IngressRouteTCP, for the cells' routes.
pub fn route_resource() -> ApiResource {
    ApiResource::from_gvk_with_plural(
        &GroupVersionKind::gvk("traefik.io", "v1alpha1", "IngressRouteTCP"),
        "ingressroutetcps",
    )
}

/// What [`create_cell`] did.
pub struct Created {
    /// It wrote the cell's replica Secret, so the `sse_key` given is the cell's key.
    pub key_used: bool,
    /// The plane's standing setup code, when this call made it (only its hash is kept): the owner's app sets the plane
    /// up with it (`POST /v1/plane/init`, then the root).
    pub setup_code: Option<String>,
}

/// A setup code as the control plane makes them (`frs_`, 20 random bytes in base32).
fn new_setup_code() -> String {
    format!("{}{}", fleetlayer_plane::hosted::HOSTED_CODE_PREFIX, fleetlayer_plane::base32(&random_bytes(20)))
}

/// The Secret the control plane reads its standing setup code from: the code's SHA-256 (hex), then when it stops
/// working (unix seconds), if it does.
fn setup_secret(code: &str, expires: Option<jiff::Timestamp>) -> anyhow::Result<Secret> {
    let hash = hex::encode(Sha256::digest(code.as_bytes()));
    let line = match expires {
        Some(t) => format!("{hash} {}", t.as_second()),
        None => hash,
    };
    Ok(serde_json::from_value(json!({
        "metadata": { "name": render::SETUP_SECRET },
        "stringData": { render::SETUP_CODE_HASH_KEY: line }
    }))?)
}

/// A new setup code for a cell whose owner hasn't made its root yet, replacing the one before (lost, or never
/// received). 409 once the root exists. The control plane reads the hash at each check, and a mounted Secret changes
/// within a minute or so.
async fn new_code(server: &Server, keyid: &str, name: &str) -> Response {
    if config::check_cell_name(name).is_err() {
        return answer(StatusCode::NOT_FOUND, json!({ "error": "no such cell" }));
    }
    let cells: Api<Cell> = Api::all(server.client.clone());
    let cell = match cells.get_opt(name).await {
        Ok(Some(c)) => c,
        Ok(None) => return answer(StatusCode::NOT_FOUND, json!({ "error": "no such cell" })),
        Err(e) => {
            tracing::error!("reading cell {name}: {e}");
            return answer(StatusCode::SERVICE_UNAVAILABLE, json!({ "error": "the cluster didn't answer" }));
        }
    };
    if cell.status.as_ref().is_some_and(|s| s.plane_root) {
        return answer(StatusCode::CONFLICT, json!({ "error": "this cell's plane is set up already: it has a root" }));
    }
    // Initialised: its root takes only the code the init used, so a new code would make nothing (and in other hands
    // couldn't either). An owner who lost that code re-initialises with the same recovery key and a new code only
    // through support.
    if cell.status.as_ref().is_some_and(|s| s.plane_id.is_some()) {
        return answer(
            StatusCode::CONFLICT,
            json!({ "error": "this cell's plane was initialised already: its root is made with the code that did it" }),
        );
    }
    let code = new_setup_code();
    let expires = jiff::Timestamp::now() + jiff::SignedDuration::from_secs(SETUP_CODE_SECS);
    let secrets: Api<Secret> = Api::namespaced(server.client.clone(), &namespace(name));
    let written = match setup_secret(&code, Some(expires)) {
        Ok(secret) => match secrets.create(&PostParams::default(), &secret).await {
            Err(e) if exists(&e) => secrets
                .patch(render::SETUP_SECRET, &kube::api::PatchParams::default(), &kube::api::Patch::Merge(&secret))
                .await
                .map(|_| ()),
            other => other.map(|_| ()),
        },
        Err(e) => {
            tracing::error!("a setup code for {name}: {e}");
            return answer(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": "the setup code couldn't be made" }));
        }
    };
    if let Err(e) = written {
        tracing::error!("writing {name}'s setup code: {e}");
        return answer(StatusCode::SERVICE_UNAVAILABLE, json!({ "error": "the cluster didn't answer" }));
    }
    let _ =
        server.log.append(json!({ "event": "setup-code", "cell": name, "key": keyid, "expires": expires.to_string() }));
    answer(StatusCode::OK, setup_code_answer(&code, expires))
}

/// The answer to `POST /v1/cells/<name>/setup-code`.
fn setup_code_answer(code: &str, expires: jiff::Timestamp) -> Value {
    json!({ "setup_code": code, "expires_at": expires.to_string() })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SuspendRequest {
    /// Why: `unpaid`, `owner`, `support`. Each reason is a suspension of its own, and resume lifts only the one named.
    reason: String,
}

/// The reason the cluster's operator's own switch (`spec.suspended`) shows as. The account service can't use it.
const OPERATOR_REASON: &str = "operator";

fn reason_ok(r: &str) -> bool {
    crate::crd::SUSPEND_REASONS.contains(&r)
}

/// Suspends a cell for a reason (no pod runs; its volume, replica and the signer's keys stay), or lifts that reason's
/// suspension. The cell runs again only when no reason is left. Asking for what's already so changes nothing and
/// answers the same, so the account service can retry.
async fn suspend(server: &Server, keyid: &str, name: &str, on: bool, body: &[u8]) -> Response {
    let req: SuspendRequest = match serde_json::from_slice(body) {
        Ok(r) => r,
        Err(e) => return answer(StatusCode::UNPROCESSABLE_ENTITY, json!({ "error": format!("the body: {e}") })),
    };
    if !reason_ok(&req.reason) {
        return answer(
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "error": format!("reason is one of {}", crate::crd::SUSPEND_REASONS.join(", ")) }),
        );
    }
    if req.reason == crate::crd::DELETED {
        return answer(
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "error": "a cell is deleted with DELETE and brought back with undelete" }),
        );
    }
    if config::check_cell_name(name).is_err() {
        return answer(StatusCode::NOT_FOUND, json!({ "error": "no such cell" }));
    }
    let cells: Api<Cell> = Api::all(server.client.clone());
    let cell = match cells.get_opt(name).await {
        Ok(Some(c)) => c,
        Ok(None) => return answer(StatusCode::NOT_FOUND, json!({ "error": "no such cell" })),
        Err(e) => {
            tracing::error!("reading cell {name}: {e}");
            return answer(StatusCode::SERVICE_UNAVAILABLE, json!({ "error": "the cluster didn't answer" }));
        }
    };
    let event = if on { "suspend" } else { "resume" };
    let cell = if cell.spec.suspensions.contains_key(&req.reason) == on {
        cell
    } else {
        if on && let Some(refused) = server.refuse_burst(keyid, name, "suspend", &req.reason).await {
            return refused;
        }
        let at = jiff::Timestamp::now().to_string();
        // Logged before it acts, like every change.
        if let Err(e) =
            server.log.append(json!({ "event": event, "cell": name, "key": keyid, "reason": req.reason, "at": at }))
        {
            tracing::error!("writing the log: {e:#}");
            return answer(StatusCode::SERVICE_UNAVAILABLE, json!({ "error": "the provisioner can't write its log" }));
        }
        let mut cell = cell;
        let mut tries = 0;
        loop {
            // A merge patch sets the reason's entry, or removes it with null, leaving the other reasons as they are.
            let mut patch =
                json!({ "spec": { "suspensions": { req.reason.as_str(): if on { json!(at) } else { Value::Null } } } });
            // Lifting the last one takes the purger's suspended-since off too, so a new suspension starts its own
            // clock: only if nothing else was suspended meanwhile (the version read).
            if !on && cell.spec.suspensions.len() == 1 {
                patch["metadata"] = json!({
                    "resourceVersion": cell.resource_version(),
                    "annotations": { crate::crd::SUSPENDED_SINCE: null }
                });
            }
            match cells.patch(name, &PatchParams::default(), &Patch::Merge(&patch)).await {
                Ok(c) => break c,
                // The cell changed since it was read (another suspension, the purger's mark): read it again and
                // retry a few times, then ask the caller to.
                Err(kube::Error::Api(e)) if e.code == 409 && tries < 3 => {
                    tries += 1;
                    match cells.get_opt(name).await {
                        Ok(Some(c)) => cell = c,
                        _ => {
                            return answer(
                                StatusCode::SERVICE_UNAVAILABLE,
                                json!({ "error": "the cluster didn't answer" }),
                            );
                        }
                    }
                }
                Err(kube::Error::Api(e)) if e.code == 409 => {
                    return answer(
                        StatusCode::CONFLICT,
                        json!({ "error": "the cell changed while this was asked: ask again" }),
                    );
                }
                Err(e) => {
                    tracing::error!("{event} {name}: {e}");
                    let _ = server
                        .log
                        .append(json!({ "event": "failed", "cell": name, "request": event, "error": e.to_string() }));
                    return answer(StatusCode::SERVICE_UNAVAILABLE, json!({ "error": "the cluster didn't answer" }));
                }
            }
        }
    };
    answer(StatusCode::OK, state(&cell, &server.config, &server.settings.public))
}

/// Why a cell is stopped, and since when: the account service's reasons, plus the operator's switch.
fn suspended_reasons(spec: &crate::crd::CellSpec) -> (Vec<String>, Option<String>) {
    let mut reasons: Vec<String> = spec.suspensions.keys().cloned().collect();
    if spec.suspended {
        reasons.push(OPERATOR_REASON.to_string());
    }
    let since = spec.suspensions.values().filter_map(|t| t.parse::<jiff::Timestamp>().ok()).min();
    (reasons, since.map(|t| t.to_string()))
}

fn replica_secret(
    config: &Config,
    key: &Key,
    cell: &str,
    sse_key: &str,
    now: jiff::Timestamp,
) -> anyhow::Result<Secret> {
    let r = &config.replica;
    let creds = creds::mint(
        &r.credentials,
        key,
        creds::endpoint_host(&r.endpoint)?,
        &config.bucket(cell),
        &config.prefix(cell),
        now,
    )?;
    let mut data = json!({
        "endpoint": r.endpoint,
        "region": r.region,
        "bucket": config.bucket(cell),
        "prefix": config.prefix(cell),
        "encryption": match r.encryption { config::Encryption::SseC => "sse-c", config::Encryption::None => "none" },
        "skip-verify": r.skip_verify.to_string(),
        "sse-key": sse_key,
    });
    for (k, v) in creds.secret_data().as_object().expect("an object") {
        data[k] = v.clone();
    }
    Ok(serde_json::from_value(json!({ "metadata": { "name": render::REPLICA_SECRET }, "stringData": data }))?)
}

/// Renews every cell's credentials that run out within the settings' renewal window. Returns how many it renewed.
pub async fn renew(client: &Client, config: &Config, key: &Key, log: Option<&Log>) -> anyhow::Result<usize> {
    let kind = &config.replica.credentials;
    if kind.renew_hours().is_none() {
        return Ok(0);
    }
    let cells: Api<Cell> = Api::all(client.clone());
    let now = jiff::Timestamp::now();
    let mut renewed = 0;
    let mut failed = vec![];
    for cell in cells.list(&ListParams::default()).await? {
        let name = cell.name_any();
        let secrets: Api<Secret> = Api::namespaced(client.clone(), &namespace(&name));
        let result: anyhow::Result<bool> = async {
            let Some(secret) = secrets.get_opt(render::REPLICA_SECRET).await? else { return Ok(false) };
            let data = secret.data.unwrap_or_default();
            let current = Credentials::from_values(|k| {
                Ok(data.get(k).map(|v| String::from_utf8_lossy(&v.0).trim().to_string()).unwrap_or_default())
            })
            .ok();
            if current.as_ref().is_some_and(|c| !c.due(kind, now)) {
                return Ok(false);
            }
            let r = &config.replica;
            let fresh = creds::mint(
                kind,
                key,
                creds::endpoint_host(&r.endpoint)?,
                &config.bucket(&name),
                &config.prefix(&name),
                now,
            )?;
            if let Some(log) = log {
                log.append(
                    json!({ "event": "renew", "cell": name, "expires": fresh.expiration.map(|e| e.to_string()) }),
                )?;
            }
            secrets
                .patch(
                    render::REPLICA_SECRET,
                    &PatchParams::default(),
                    &Patch::Merge(json!({ "stringData": fresh.secret_data() })),
                )
                .await?;
            Ok(true)
        }
        .await;
        match result {
            Ok(true) => renewed += 1,
            Ok(false) => {}
            Err(e) => failed.push(format!("{name}: {e:#}")),
        }
    }
    ensure!(failed.is_empty(), "renewing credentials failed for {}", failed.join("; "));
    Ok(renewed)
}

pub fn random_bytes(n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n];
    rand::rng().fill_bytes(&mut b);
    b
}

pub fn random(n: usize) -> String {
    URL_SAFE_NO_PAD.encode(random_bytes(n))
}

// ---- What a cell's state is, for the account service ----

pub fn state(cell: &Cell, config: &Config, public: &PublicUrls) -> Value {
    let s = cell.status.clone().unwrap_or_default();
    let state = match s.phase {
        _ if crate::deletion::purging(cell) => "purging",
        Phase::Suspended => "suspended",
        Phase::Failed if s.last_good == 0 => "failed",
        _ if s.last_good == 0 => "creating",
        _ => "ready",
    };
    let ns = namespace(&cell.name_any());
    // Where the ingress sends the cell's API and its webhooks from outside (GitHub's, Sentry's): with `tls:`, control's
    // own HTTPS, which the ingress passes through; without, plain HTTP the ingress ends TLS for (docs/cells.md).
    let (api_port, hooks_port) = if config.tls.is_some() {
        (render::TLS_PORT, render::HOOKS_TLS_PORT)
    } else {
        (render::API_PORT, render::HOOKS_PORT)
    };
    let address = (state == "ready").then(|| format!("control.{ns}.svc:{api_port}"));
    let hooks_address = (state == "ready").then(|| format!("control.{ns}.svc:{hooks_port}"));
    // Its dashboard, when its release runs one.
    let dashboard = state == "ready" && config.release(&s.release).is_some_and(|r| r.dashboard.is_some());
    let dashboard_address = dashboard.then(|| format!("{}.{ns}.svc:{}", render::DASHBOARD, render::DASHBOARD_PORT));
    let fill = |pattern: &Option<String>| pattern.as_ref().map(|p| p.replace("{cell}", &cell.name_any()));
    let (reasons, suspended_at) = suspended_reasons(&cell.spec);
    // With `tls:` the cell's own names, routed by the provisioner's route; without, the ingress's patterns.
    let names = config.tls.as_ref().map(|t| t.names(&cell.name_any()));
    let api_url = names.as_ref().map(|n| format!("https://{}", n.api));
    let hooks_url = match &names {
        Some(n) => Some(format!("https://{}", n.hooks)),
        None => fill(&public.hooks_url),
    };
    let updated = s.last_check.clone().or_else(|| cell.metadata.creation_timestamp.as_ref().map(|t| t.0.to_string()));
    json!({
        "name": cell.name_any(),
        "state": state,
        "phase": format!("{:?}", s.phase),
        // The manager's own words on what went wrong (never the cell's text): for staff, beside the runbook.
        "message": s.message,
        "healthy": s.healthy,
        "address": address,
        "hooks_address": hooks_address,
        "dashboard_address": dashboard_address,
        "api_url": address.is_some().then_some(api_url).flatten(),
        "hooks_url": hooks_address.is_some().then_some(hooks_url).flatten(),
        "dashboard_url": dashboard_address.is_some().then(|| fill(&public.dashboard_url)).flatten(),
        "release": if s.release.is_empty() { None } else { Some(s.release.clone()) },
        "updated_at": updated,
        "plane_id": s.plane_id,
        "waiting_for": s.plane_waiting.then_some("owner"),
        "plane_root": s.plane_root,
        "plane_policy": s.plane_policy,
        "suspended_reasons": reasons,
        "suspended_at": suspended_at,
        "purge_at": cell.spec.deletion.as_ref().map(|d| d.purge_at.clone()),
    })
}

// ---- The server ----

pub struct Server {
    pub client: Client,
    pub config: Config,
    pub settings: Settings,
    pub key: Key,
    pub log: Log,
    pub seen: Seen,
    /// When the last renewal pass finished without a failure.
    pub renewed: Mutex<Option<std::time::Instant>>,
    pub burst: Mutex<Burst>,
    /// `heartbeat.provisioner_url` and its token, and a client to push it with.
    pub heartbeat: Option<(String, Option<String>)>,
    pub http: reqwest::Client,
    /// The key log pool, when `key_log_pool` is set.
    pub pool: Option<Arc<Mutex<crate::key_log_pool::Pool>>>,
}

impl Server {
    /// Takes one of the hour's suspensions (a suspend or a delete), or refuses: logged, answered 429, and the
    /// heartbeat failed at once, not at the next renewal pass, which could come after the hour has passed.
    pub(crate) async fn refuse_burst(&self, keyid: &str, name: &str, request: &str, reason: &str) -> Option<Response> {
        let max = self.settings.max_suspensions_per_hour;
        if self.burst.lock().expect("burst lock").take(max, std::time::Instant::now()) {
            return None;
        }
        tracing::error!("refused {request} of {name}: more than {max} suspensions in an hour");
        if let Some((url, token)) = &self.heartbeat {
            crate::reconcile::push_with(&self.http, token.as_deref(), url, false, &burst_problem(max)).await;
        }
        let _ = self.log.append(json!({
            "event": "refused", "request": request, "cell": name, "key": keyid, "reason": reason, "why": "burst"
        }));
        Some(answer(
            StatusCode::TOO_MANY_REQUESTS,
            json!({ "error": format!("more than {max} cells were suspended in the last hour: ask again later") }),
        ))
    }
}

/// The message its heartbeat fails with while suspensions past the limit were refused in the last hour.
fn burst_problem(max: usize) -> String {
    format!(
        "suspensions past {max} in an hour were refused: check the provisioner's log for ones the account service \
         didn't ask for"
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateRequest {
    name: String,
    region: String,
    plane: String,
}

pub(crate) fn answer(code: StatusCode, body: Value) -> Response {
    (code, axum::Json(body)).into_response()
}

fn plane_ok(p: &str) -> bool {
    (1..=64).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

pub async fn handle(server: Arc<Server>, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    if body.len() > MAX_BODY {
        return answer(StatusCode::PAYLOAD_TOO_LARGE, json!({ "error": "the body is too large" }));
    }
    let path = uri.path_and_query().map(|p| p.as_str()).unwrap_or("/");
    // HTTP/1.1 sends Host; HTTP/2 sends :authority, which arrives as the URI's.
    let host = headers
        .get(axum::http::header::HOST)
        .and_then(|h| h.to_str().ok())
        .or_else(|| uri.authority().map(|a| a.as_str()))
        .unwrap_or_default();
    let Some(sig) = headers.get(SIGNATURE_HEADER).and_then(|h| h.to_str().ok()) else {
        return answer(StatusCode::UNAUTHORIZED, json!({ "error": "the request isn't signed" }));
    };
    let now = jiff::Timestamp::now().as_second();
    let req = Req { method: method.as_str(), host, path, body: &body };
    let keyid = match verify(sig, req, &server.settings.keys, now, &server.seen) {
        Ok(k) => k,
        Err(why) => {
            tracing::warn!("refused a request to {method} {path}: {why:?}");
            return answer(StatusCode::UNAUTHORIZED, json!({ "error": "the request's signature wasn't accepted" }));
        }
    };
    let segments: Vec<&str> = uri.path().trim_matches('/').split('/').collect();
    match (method.clone(), segments.as_slice()) {
        (Method::POST, ["v1", "cells"]) => create(&server, &keyid, &body).await,
        (Method::GET, ["v1", "cells", name]) => {
            if config::check_cell_name(name).is_err() {
                return answer(StatusCode::NOT_FOUND, json!({ "error": "no such cell" }));
            }
            let cells: Api<Cell> = Api::all(server.client.clone());
            match cells.get_opt(name).await {
                Ok(Some(cell)) => answer(StatusCode::OK, state(&cell, &server.config, &server.settings.public)),
                Ok(None) => answer(StatusCode::NOT_FOUND, json!({ "error": "no such cell" })),
                Err(e) => {
                    tracing::error!("reading cell {name}: {e}");
                    answer(StatusCode::SERVICE_UNAVAILABLE, json!({ "error": "the cluster didn't answer" }))
                }
            }
        }
        (Method::POST, ["v1", "cells", name, "setup-code"]) => new_code(&server, &keyid, name).await,
        (Method::POST, ["v1", "cells", name, "suspend"]) => suspend(&server, &keyid, name, true, &body).await,
        (Method::POST, ["v1", "cells", name, "resume"]) => suspend(&server, &keyid, name, false, &body).await,
        (Method::DELETE, ["v1", "cells", name]) => crate::deletion::delete(&server, &keyid, name, &body).await,
        (Method::POST, ["v1", "cells", name, "undelete"]) => crate::deletion::undelete(&server, &keyid, name).await,
        (_, ["v1", "cells", name, "support-windows", rest @ ..]) => {
            crate::support::relay(&server, &keyid, &method, name, rest, &body).await
        }
        _ => answer(StatusCode::NOT_FOUND, json!({ "error": "no such endpoint" })),
    }
}

async fn create(server: &Server, keyid: &str, body: &[u8]) -> Response {
    let req: CreateRequest = match serde_json::from_slice(body) {
        Ok(r) => r,
        Err(e) => return answer(StatusCode::UNPROCESSABLE_ENTITY, json!({ "error": format!("the body: {e}") })),
    };
    if req.region != server.settings.region {
        return answer(
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "error": format!("this provisioner serves the region {}", server.settings.region) }),
        );
    }
    if let Err(e) = config::check_cell_name(&req.name) {
        return answer(StatusCode::UNPROCESSABLE_ENTITY, json!({ "error": e.to_string() }));
    }
    if !plane_ok(&req.plane) {
        return answer(StatusCode::UNPROCESSABLE_ENTITY, json!({ "error": "plane isn't a plane ID" }));
    }
    let Some(release) = server.settings.release(&server.config).map(str::to_string) else {
        return answer(StatusCode::SERVICE_UNAVAILABLE, json!({ "error": "no release is approved" }));
    };
    // The replica's key is made here, so it's sealed into the log before anything can use it.
    let sse_key = STANDARD.encode(random_bytes(32));
    let escrow = if server.settings.escrow_recipients.is_empty() {
        None
    } else {
        match seal(&server.settings.escrow_recipients, sse_key.as_bytes()) {
            Ok(s) => Some(s),
            Err(e) => {
                tracing::error!("sealing a replica key: {e:#}");
                return answer(StatusCode::SERVICE_UNAVAILABLE, json!({ "error": "the provisioner can't seal keys" }));
            }
        }
    };
    let entry = json!({
        "event": "create", "cell": req.name, "plane": req.plane, "region": req.region, "release": release,
        "key": keyid, "sse_key_sealed": escrow,
    });
    if let Err(e) = server.log.append(entry) {
        tracing::error!("writing the log: {e:#}");
        return answer(StatusCode::SERVICE_UNAVAILABLE, json!({ "error": "the provisioner can't write its log" }));
    }
    // The cell's key log key, from the pool when there is one: listed with the witnesses already, and checked unused.
    let pooled = match crate::key_log_pool::key_for(server, &req.name).await {
        Ok(k) => k,
        Err(why) => {
            tracing::error!("creating {}: {why}", req.name);
            return answer(StatusCode::SERVICE_UNAVAILABLE, json!({ "error": why }));
        }
    };
    let new = NewCell {
        name: req.name.clone(),
        release,
        node: None,
        storage: None,
        plane: Some(req.plane.clone()),
        standing_code: false,
        key_log_secret: pooled.as_ref().map(|(_, secret)| secret.clone()),
        key_log_check: match (&pooled, &server.pool) {
            (Some((origin, _)), Some(pool)) => {
                let (pool, origin, cell) = (pool.clone(), origin.clone(), req.name.clone());
                Some(Box::new(move || crate::key_log_pool::still_marked(&pool, &origin, &cell)))
            }
            _ => None,
        },
    };
    match create_cell(&server.client, &server.config, &server.key, &new, Some(sse_key)).await {
        Ok(Created { key_used, setup_code: _ }) => {
            if let Some((origin, secret)) = &pooled {
                let secrets: Api<Secret> = Api::namespaced(server.client.clone(), &namespace(&req.name));
                // Left marked if this fails: the renewal pass finishes it.
                match secrets.get_opt(render::SECRETS).await {
                    Ok(Some(s)) => {
                        let holds = s.data.as_ref().and_then(|d| d.get(render::KEY_LOG_KEY));
                        let holds = holds.map(|b| String::from_utf8_lossy(&b.0).to_string());
                        crate::key_log_pool::handed_over(server, origin, holds.as_deref(), secret);
                    }
                    Ok(None) => {}
                    Err(e) => tracing::warn!("reading {}'s Secret after its create: {e}", req.name),
                }
            }
            // Which sealed key is the cell's: the one in the create entry just before, or one from an earlier
            // request (this was a retry). No setup code yet: the account service asks for one when the owner is
            // ready, and it lasts 15 minutes.
            let _ = server.log.append(json!({ "event": "created", "cell": req.name, "sse_key_used": key_used }));
            let cells: Api<Cell> = Api::all(server.client.clone());
            let body = match cells.get_opt(&req.name).await {
                Ok(Some(cell)) => state(&cell, &server.config, &server.settings.public),
                _ => json!({ "name": req.name, "state": "creating" }),
            };
            answer(StatusCode::ACCEPTED, body)
        }
        Err(CreateError::Taken(why)) => {
            let _ = server.log.append(json!({ "event": "refused", "request": "create", "cell": req.name, "why": why }));
            answer(StatusCode::CONFLICT, json!({ "error": "that name is taken" }))
        }
        Err(CreateError::Other(e)) => {
            tracing::error!("creating cell {}: {e:#}", req.name);
            let _ = server.log.append(json!({ "event": "failed", "cell": req.name, "error": format!("{e:#}") }));
            answer(StatusCode::SERVICE_UNAVAILABLE, json!({ "error": "the cell couldn't be made yet; ask again" }))
        }
    }
}

/// Runs the provisioner: the request server, and renewal every `renew_interval_secs`.
pub async fn serve(config: Config) -> anyhow::Result<()> {
    let settings = config.provisioner.clone().context("the settings have no provisioner: section")?;
    let client = Client::try_default().await.context("connecting to the cluster")?;
    let dir = PathBuf::from(&settings.key_dir);
    let key = Key::read(&dir.join("access-key-id"), &dir.join("secret-access-key"))?;
    let log = Log::open(Path::new(&settings.log))?;
    let listen = settings.listen.clone();
    let interval = Duration::from_secs(settings.renew_interval_secs.max(60));
    let heartbeat = match config.heartbeat.as_ref() {
        Some(h) => match &h.provisioner_url {
            Some(url) => {
                let token = match &h.token_file {
                    Some(f) => {
                        Some(std::fs::read_to_string(f).with_context(|| format!("reading {f}"))?.trim().to_string())
                    }
                    None => None,
                };
                Some((url.clone(), token))
            }
            None => None,
        },
        None => None,
    };
    let pool = match &settings.key_log_pool {
        Some(p) => {
            let dir = Path::new(&settings.log).parent().unwrap_or(Path::new("/data"));
            let made_before = std::fs::read_to_string(&settings.log)
                .map(|l| l.contains(&format!("\"event\":\"{}\"", crate::key_log_pool::MADE_EVENT)))
                .unwrap_or(false);
            let mut pool = crate::key_log_pool::Pool::open(dir, p.clone(), made_before)?;
            let made = pool.top_up(jiff::Timestamp::now().as_second())?;
            if made > 0 {
                log.append(json!({ "event": crate::key_log_pool::MADE_EVENT, "made": made, "listed": pool.listed() }))?;
            }
            Some(Arc::new(Mutex::new(pool)))
        }
        None => None,
    };
    let server = Arc::new(Server {
        client,
        config,
        settings,
        key,
        log,
        seen: Seen::new(jiff::Timestamp::now().as_second()),
        renewed: Mutex::new(None),
        burst: Mutex::new(Burst::default()),
        heartbeat,
        http: reqwest::Client::builder().timeout(Duration::from_secs(10)).build()?,
        pool,
    });
    let started = std::time::Instant::now();
    let s = server.clone();
    let health = move || {
        let s = s.clone();
        async move {
            let at = *s.renewed.lock().expect("renewed lock");
            let ok = match at {
                Some(t) => t.elapsed() < interval * 3,
                None => started.elapsed() < interval * 3,
            };
            if ok {
                (StatusCode::OK, "ok")
            } else {
                (StatusCode::SERVICE_UNAVAILABLE, "credentials haven't been checked for renewal lately")
            }
        }
    };
    let s = server.clone();
    let list_server = server.clone();
    let app = axum::Router::new()
        .route("/healthz", axum::routing::get(health))
        .route("/livez", axum::routing::get(|| async { "ok" }))
        .route("/v1/key-logs", axum::routing::get(move || async move { crate::key_log_pool::answer(&list_server) }))
        .fallback(move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
            let s = s.clone();
            async move { handle(s, method, uri, headers, body).await }
        })
        .layer(axum::extract::DefaultBodyLimit::max(MAX_BODY));
    let listener = tokio::net::TcpListener::bind(&listen).await.with_context(|| format!("listening on {listen}"))?;
    tracing::info!("fleetlayer-cells provisioner on {listen}");
    let s = server.clone();
    tokio::spawn(async move {
        loop {
            let renewal = renew(&s.client, &s.config, &s.key, Some(&s.log)).await;
            // Support windows' settings and the key log's witnesses, kept in step at the same pace: a revoked key
            // reaches every plane within a pass, and a failure fails the same heartbeat.
            let support = crate::support::sync_all(&s.client, &s.settings.support).await;
            let witnesses = crate::witnesses::sync_all(&s.client, &s.settings.key_log_witnesses).await;
            let pool = crate::key_log_pool::renew(&s).await;
            let errors: Vec<String> =
                [support.err(), witnesses.err(), pool.err()].into_iter().flatten().map(|e| format!("{e:#}")).collect();
            let support = if errors.is_empty() { Ok(0) } else { Err(anyhow!("{}", errors.join("; "))) };
            let renewal_error = match (renewal, support) {
                (Ok(n), Ok(_)) => {
                    if n > 0 {
                        tracing::info!("renewed {n} cells' credentials");
                    }
                    *s.renewed.lock().expect("renewed lock") = Some(std::time::Instant::now());
                    None
                }
                (Err(e), _) | (_, Err(e)) => {
                    tracing::error!("{e:#}");
                    Some(format!("{e:#}"))
                }
            };
            if let Some((url, token)) = &s.heartbeat {
                let tripped = s.burst.lock().expect("burst lock").tripped(std::time::Instant::now());
                let problem = match (&renewal_error, tripped) {
                    (Some(e), _) => e.clone(),
                    (None, true) => burst_problem(s.settings.max_suspensions_per_hour),
                    (None, false) => String::new(),
                };
                // A burnt pool fails the heartbeat for a day, so someone looks; it doesn't stop the provisioner.
                let problem = match crate::key_log_pool::problem(&s) {
                    Some(p) if problem.is_empty() => p,
                    Some(p) => format!("{problem}; {p}"),
                    None => problem,
                };
                crate::reconcile::push_with(&s.http, token.as_deref(), url, problem.is_empty(), &problem).await;
            }
            tokio::time::sleep(interval).await;
        }
    });
    axum::serve(listener, app).await?;
    Ok(())
}

/// Sends one signed request (for an operator or a test): prints the answer, fails on an error status.
pub async fn request(
    url: &str,
    method: &str,
    keyid: &str,
    key_file: &Path,
    body: Option<String>,
) -> anyhow::Result<()> {
    let raw = STANDARD
        .decode(std::fs::read_to_string(key_file).with_context(|| format!("reading {}", key_file.display()))?.trim())
        .context("the key file isn't base64")?;
    let seed: [u8; 32] = raw.try_into().map_err(|_| anyhow!("the key file doesn't hold a 32-byte Ed25519 seed"))?;
    let key = SigningKey::from_bytes(&seed);
    let parsed = reqwest::Url::parse(url)?;
    let host = match parsed.port() {
        Some(p) => format!("{}:{p}", parsed.host_str().unwrap_or_default()),
        None => parsed.host_str().unwrap_or_default().to_string(),
    };
    let path = match parsed.query() {
        Some(q) => format!("{}?{q}", parsed.path()),
        None => parsed.path().to_string(),
    };
    let body = body.unwrap_or_default();
    let nonce = random(16);
    let req = Req { method, host: &host, path: &path, body: body.as_bytes() };
    let header = sign(&key, keyid, jiff::Timestamp::now().as_second(), &nonce, req);
    let resp = reqwest::Client::new()
        .request(method.parse()?, parsed)
        .header(SIGNATURE_HEADER, header)
        .header("content-type", "application/json")
        .body(body)
        .send()
        .await?;
    let status = resp.status();
    println!("{}", resp.text().await?);
    ensure!(status.is_success(), "{status}");
    Ok(())
}

/// A new signing key: the seed (keep it) and the public key (for the settings).
pub fn new_key() -> (String, String) {
    let mut seed = [0u8; 32];
    rand::rng().fill_bytes(&mut seed);
    let key = SigningKey::from_bytes(&seed);
    (STANDARD.encode(seed), STANDARD.encode(key.verifying_key().to_bytes()))
}

#[cfg(test)]
mod tests {
    /// The answers in `contract/provisioner/`, which the account service's fakes load, are what the provisioner answers:
    /// each state built from the Cell it describes, each error from the handler's own text.
    #[test]
    fn the_contract_examples_are_what_the_provisioner_answers() {
        let mut config = crate::config::tests::sample();
        config.releases[0].dashboard = Some("registry.example/fleetlayer/node@sha256:x".into());
        // As the hosted service runs it: HTTPS in each cell, so its own names come from the zone.
        config.tls = Some(crate::config::Tls {
            zone: "example.com".into(),
            acme_directory: "https://acme-v02.api.letsencrypt.org/directory".into(),
            entry_point: "websecure".into(),
        });
        let public = PublicUrls { hooks_url: None, dashboard_url: Some("https://{cell}.dash.example.com".into()) };
        let at = "2026-12-08T09:00:00Z";
        let running = |plane: bool| {
            let mut cell = Cell::new("acme", CellSpec { release: "0.5.0".into(), ..Default::default() });
            cell.status = Some(crate::crd::CellStatus {
                phase: Phase::Running,
                healthy: true,
                last_good: 1,
                release: "0.5.0".into(),
                last_check: Some(at.into()),
                plane_id: plane.then(|| "fp_abcdefghijklmnopqrstuvwxyz".into()),
                plane_root: plane,
                plane_waiting: !plane,
                ..Default::default()
            });
            cell
        };
        let stopped = |cell: &mut Cell| {
            let st = cell.status.as_mut().unwrap();
            st.phase = Phase::Suspended;
            st.healthy = false;
        };
        let deleted = |cell: &mut Cell, reason: &str, purge: jiff::Timestamp| {
            cell.spec.suspensions.insert(crate::crd::DELETED.into(), at.into());
            cell.spec.deletion = Some(crate::crd::Deletion {
                reason: reason.into(),
                requested_at: at.into(),
                purge_at: purge.to_string(),
            });
        };
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("contract/provisioner");
        let mut seen = 0;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let name = path.file_stem().unwrap().to_str().unwrap().to_string();
            // Support windows' examples have their own test (support.rs): the plane makes those answers.
            if name.contains("support-window") {
                continue;
            }
            let example: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let body = &example["body"];
            let expected: Value = match name.as_str() {
                "create" => {
                    let mut cell = Cell::new("acme", CellSpec { release: "0.5.0".into(), ..Default::default() });
                    cell.metadata.creation_timestamp =
                        Some(k8s_openapi::apimachinery::pkg::apis::meta::v1::Time(at.parse().unwrap()));
                    state(&cell, &config, &public)
                }
                "get-waiting-for-owner" => state(&running(false), &config, &public),
                "get-ready" => state(&running(true), &config, &public),
                "suspend-accepted" => {
                    let mut cell = running(true);
                    cell.spec.suspensions.insert("unpaid".into(), at.into());
                    state(&cell, &config, &public)
                }
                "get-suspended" => {
                    let mut cell = running(true);
                    cell.spec.suspensions.insert("unpaid".into(), at.into());
                    stopped(&mut cell);
                    state(&cell, &config, &public)
                }
                "resume-another-reason-left" => {
                    let mut cell = running(true);
                    cell.spec.suspensions.insert("support".into(), "2026-12-07T16:30:00Z".into());
                    stopped(&mut cell);
                    state(&cell, &config, &public)
                }
                "get-failed" => {
                    let mut cell = running(false);
                    let st = cell.status.as_mut().unwrap();
                    st.phase = Phase::Failed;
                    st.healthy = false;
                    st.last_good = 0;
                    st.plane_waiting = false;
                    st.message = Some(
                        "not healthy within 300s: restore: CrashLoopBackOff (back-off 5m0s restarting failed \
                         container restore)"
                            .into(),
                    );
                    state(&cell, &config, &public)
                }
                "resume-last-reason" => {
                    let mut cell = running(true);
                    stopped(&mut cell);
                    state(&cell, &config, &public)
                }
                "error-not-found" => json!({ "error": "no such cell" }),
                "error-create-name-taken" => json!({ "error": "that name is taken" }),
                "error-create-bad-name" => {
                    json!({ "error": config::check_cell_name("Acme_1").unwrap_err().to_string() })
                }
                "error-bad-reason" => {
                    json!({ "error": format!("reason is one of {}", crate::crd::SUSPEND_REASONS.join(", ")) })
                }
                "error-burst" => json!({ "error": format!(
                    "more than {} cells were suspended in the last hour: ask again later",
                    default_max_suspensions()
                ) }),
                "error-unsigned" => json!({ "error": "the request isn't signed" }),
                "setup-code" => {
                    // A made-up code, shaped like one from new_setup_code.
                    let code = body["setup_code"].as_str().unwrap();
                    assert!(code.starts_with("frs_") && new_setup_code().starts_with("frs_"), "{code}");
                    let expires = "2026-12-08T09:15:00Z".parse::<jiff::Timestamp>().unwrap();
                    let made = expires - jiff::SignedDuration::from_secs(SETUP_CODE_SECS);
                    assert_eq!(made.to_string(), at, "a code lasts SETUP_CODE_SECS");
                    setup_code_answer(code, expires)
                }
                "error-setup-code-not-found" => json!({ "error": "no such cell" }),
                "delete-accepted" => {
                    let mut cell = running(true);
                    let purge = crate::deletion::purge_at(&cell.spec, at.parse().unwrap());
                    deleted(&mut cell, "owner", purge);
                    state(&cell, &config, &public)
                }
                "delete-unpaid-accepted" => {
                    let mut cell = running(true);
                    stopped(&mut cell);
                    cell.spec.suspensions.insert("unpaid".into(), "2026-11-01T09:00:00Z".into());
                    let purge = crate::deletion::purge_at(&cell.spec, at.parse().unwrap());
                    deleted(&mut cell, "unpaid", purge);
                    state(&cell, &config, &public)
                }
                "get-purging" => {
                    let mut cell = running(true);
                    stopped(&mut cell);
                    deleted(&mut cell, "owner", "2027-01-07T09:00:00Z".parse().unwrap());
                    cell.annotations_mut().insert(crate::crd::PURGING.into(), "2027-01-07T09:00:00Z".into());
                    state(&cell, &config, &public)
                }
                "undelete" => {
                    let mut cell = running(true);
                    stopped(&mut cell);
                    state(&cell, &config, &public)
                }
                "error-undelete-purging" => json!({ "error": "the cell's purge has begun: it can't be brought back" }),
                "error-delete-bad-reason" => json!({
                    "error": format!("a deletion's reason is one of {}", crate::crd::DELETE_REASONS.join(", "))
                }),
                "error-changed" => json!({ "error": "the cell changed while this was asked: ask again" }),
                "error-delete-outside" => json!({ "error": "the cell is being deleted outside the provisioner" }),
                "error-suspend-deleted" => {
                    json!({ "error": "a cell is deleted with DELETE and brought back with undelete" })
                }
                "error-setup-code-plane-set-up" => {
                    json!({ "error": "this cell's plane is set up already: it has a root" })
                }
                other => panic!("contract/provisioner/{other}.json has no test: add it here"),
            };
            assert_eq!(body, &expected, "contract/provisioner/{name}.json");
            // Only an ID the manager would keep from a health check (fp_ and 26 letters).
            if let Some(id) = body["plane_id"].as_str() {
                let kept = crate::plan::PlaneSeen::from_health(&json!({ "plane": id })).id;
                assert_eq!(
                    kept.as_deref(),
                    Some(id),
                    "contract/provisioner/{name}.json: {id} isn't shaped like a plane ID"
                );
            }
            assert!(example["status"].is_u64() && example["request"]["path"].is_string(), "{name}");
            seen += 1;
        }
        assert_eq!(seen, 26);
        // Every error text above is the handler's own.
        let src = [include_str!("provision.rs"), include_str!("deletion.rs")].concat();
        for text in [
            "\"no such cell\"",
            "\"the request isn't signed\"",
            "reason is one of {}",
            "\"that name is taken\"",
            "\"this cell's plane is set up already: it has a root\"",
            "\"the cell's purge has begun: it can't be brought back\"",
            "a deletion's reason is one of {}",
            "\"the cell changed while this was asked: ask again\"",
            "\"the cell is being deleted outside the provisioner\"",
            "\"a cell is deleted with DELETE and brought back with undelete\"",
            "cells were suspended in the last hour: ask again later",
        ] {
            assert!(src.matches(text).count() >= 2, "{text} isn't in the handler");
        }
    }

    #[test]
    fn suspensions_past_the_hourly_limit_are_refused_and_trip_the_heartbeat() {
        let mut b = Burst::default();
        let t0 = std::time::Instant::now();
        let at = |secs: u64| t0 + Duration::from_secs(secs);
        for i in 0..5 {
            assert!(b.take(5, at(i)), "suspension {i}");
        }
        assert!(!b.tripped(at(5)));
        assert!(!b.take(5, at(10)), "the sixth in the hour");
        assert!(b.tripped(at(10)));
        assert!(b.tripped(at(10 + 3599)));
        assert!(b.take(5, at(3600)), "the first one left the hour");
        assert!(!b.take(5, at(3600)), "and only the first");
        assert!(b.tripped(at(3600 + 3599)));
        assert!(!b.tripped(at(3600 + 3600)), "an hour after the last refusal");
    }

    #[test]
    fn a_suspend_reason_is_one_the_account_service_has() {
        for ok in ["unpaid", "owner", "support", "deleted"] {
            assert!(reason_ok(ok), "{ok}");
        }
        for bad in ["", "Unpaid", "unpaid\nforged", "a b", "operator", "owner-asked"] {
            assert!(!reason_ok(bad), "{bad:?}");
        }
    }

    #[test]
    fn a_setup_code_secret_holds_its_hash_and_maybe_its_expiry() {
        let read = |s: Secret| s.string_data.unwrap()[render::SETUP_CODE_HASH_KEY].clone();
        let hash = hex::encode(Sha256::digest(b"frs_x"));
        assert_eq!(read(setup_secret("frs_x", None).unwrap()), hash);
        let at = jiff::Timestamp::from_second(1_800_000_900).unwrap();
        assert_eq!(read(setup_secret("frs_x", Some(at)).unwrap()), format!("{hash} 1800000900"));
    }

    use super::*;

    fn keys() -> (SigningKey, Vec<RequestKey>) {
        let key = SigningKey::from_bytes(&[7u8; 32]);
        let public = STANDARD.encode(key.verifying_key().to_bytes());
        (key, vec![RequestKey { id: "cloud-1".into(), public_key: public }])
    }

    const HOST: &str = "provisioner.fleetlayer-cells.svc:7701";

    #[test]
    fn one_key_for_every_cell_needs_saying_so() {
        let (_, keys) = keys();
        let mut config = crate::config::tests::sample();
        config.replica.bucket = "cells".into();
        let mut settings: Settings = yaml_serde::from_str("region: eu\nkeys: []").unwrap();
        settings.keys = keys;
        let e = settings.check(&config).unwrap_err().to_string();
        assert!(e.contains("shared_key"), "{e}");
        settings.shared_key = true;
        settings.check(&config).unwrap();
        settings.shared_key = false;
        config.replica.credentials = yaml_serde::from_str("{ kind: r2, account_id: abc }").unwrap();
        settings.check(&config).unwrap();
    }

    #[test]
    fn a_signed_request_is_accepted_once() {
        let (key, keys) = keys();
        let seen = Seen::new(0);
        let body = br#"{"name":"acme","region":"eu","plane":"p1"}"#;
        let h = sign(&key, "cloud-1", 1000, "nonce1", Req { method: "POST", host: HOST, path: "/v1/cells", body });
        assert_eq!(
            verify(&h, Req { method: "POST", host: HOST, path: "/v1/cells", body }, &keys, 1010, &seen),
            Ok("cloud-1".into())
        );
        assert_eq!(
            verify(&h, Req { method: "POST", host: HOST, path: "/v1/cells", body }, &keys, 1011, &seen),
            Err(Refused::Replayed)
        );
        // The same request again in the same second, with its own nonce, is fine.
        let h2 = sign(&key, "cloud-1", 1000, "nonce2", Req { method: "POST", host: HOST, path: "/v1/cells", body });
        assert!(verify(&h2, Req { method: "POST", host: HOST, path: "/v1/cells", body }, &keys, 1011, &seen).is_ok());
    }

    #[test]
    fn a_changed_request_is_refused() {
        let (key, keys) = keys();
        let seen = Seen::new(0);
        let body = br#"{"name":"acme","region":"eu","plane":"p1"}"#;
        let h = sign(&key, "cloud-1", 1000, "n", Req { method: "POST", host: HOST, path: "/v1/cells", body });
        let other = br#"{"name":"evil","region":"eu","plane":"p1"}"#;
        assert_eq!(
            verify(&h, Req { method: "POST", host: HOST, path: "/v1/cells", body: other }, &keys, 1000, &seen),
            Err(Refused::BadSignature)
        );
        assert_eq!(
            verify(&h, Req { method: "PUT", host: HOST, path: "/v1/cells", body }, &keys, 1000, &seen),
            Err(Refused::BadSignature)
        );
        assert_eq!(
            verify(&h, Req { method: "POST", host: "other:7701", path: "/v1/cells", body }, &keys, 1000, &seen),
            Err(Refused::BadSignature)
        );
        assert_eq!(
            verify(&h, Req { method: "POST", host: HOST, path: "/v1/cells?x=1", body }, &keys, 1000, &seen),
            Err(Refused::BadSignature)
        );
        // The host's case doesn't matter.
        assert!(
            verify(&h, Req { method: "POST", host: &HOST.to_uppercase(), path: "/v1/cells", body }, &keys, 1000, &seen)
                .is_ok()
        );
    }

    #[test]
    fn stale_unknown_and_malformed_signatures_are_refused() {
        let (key, keys) = keys();
        let seen = Seen::new(0);
        let h = sign(&key, "cloud-1", 1000, "n", Req { method: "GET", host: HOST, path: "/v1/cells/acme", body: b"" });
        assert_eq!(
            verify(&h, Req { method: "GET", host: HOST, path: "/v1/cells/acme", body: b"" }, &keys, 1301, &seen),
            Err(Refused::Stale)
        );
        assert_eq!(
            verify(&h, Req { method: "GET", host: HOST, path: "/v1/cells/acme", body: b"" }, &keys, 699, &seen),
            Err(Refused::Stale)
        );
        let stranger = SigningKey::from_bytes(&[9u8; 32]);
        let h = sign(
            &stranger,
            "cloud-1",
            1000,
            "n2",
            Req { method: "GET", host: HOST, path: "/v1/cells/acme", body: b"" },
        );
        assert_eq!(
            verify(&h, Req { method: "GET", host: HOST, path: "/v1/cells/acme", body: b"" }, &keys, 1000, &seen),
            Err(Refused::BadSignature)
        );
        let h = sign(&key, "cloud-9", 1000, "n3", Req { method: "GET", host: HOST, path: "/v1/cells/acme", body: b"" });
        assert_eq!(
            verify(&h, Req { method: "GET", host: HOST, path: "/v1/cells/acme", body: b"" }, &keys, 1000, &seen),
            Err(Refused::UnknownKey)
        );
        for bad in ["", "keyid=cloud-1", "keyid=cloud-1,keyid=x,t=1,n=a,sig=b", "keyid=cloud-1,t=x,n=a,sig=b"] {
            assert!(
                matches!(
                    verify(bad, Req { method: "GET", host: HOST, path: "/", body: b"" }, &keys, 1000, &seen),
                    Err(Refused::Malformed(_))
                ),
                "{bad}"
            );
        }
        let h = sign(&key, "cloud-1", 1000, "a/b", Req { method: "GET", host: HOST, path: "/", body: b"" });
        assert!(matches!(
            verify(&h, Req { method: "GET", host: HOST, path: "/", body: b"" }, &keys, 1000, &seen),
            Err(Refused::Malformed(_))
        ));
        // A refused request leaves no nonce behind.
        assert!(seen.0.lock().unwrap().is_empty());
        // One signed before this process started is refused: its nonce may have been used before a restart.
        let after_restart = Seen::new(1001);
        let h = sign(&key, "cloud-1", 1000, "n9", Req { method: "GET", host: HOST, path: "/", body: b"" });
        let r = Req { method: "GET", host: HOST, path: "/", body: b"" };
        assert_eq!(verify(&h, r, &keys, 1002, &after_restart), Err(Refused::Stale));
    }

    #[test]
    fn the_log_chains_each_line_to_the_one_before() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log.jsonl");
        let log = Log::open(&path).unwrap();
        log.append(json!({ "event": "a" })).unwrap();
        log.append(json!({ "event": "b" })).unwrap();
        drop(log);
        let log = Log::open(&path).unwrap();
        log.append(json!({ "event": "c" })).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3);
        for i in 1..3 {
            let v: Value = serde_json::from_str(lines[i]).unwrap();
            assert_eq!(v["prev"], hex::encode(Sha256::digest(lines[i - 1].as_bytes())));
        }
        let first: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(first["prev"], "");
    }

    #[test]
    #[allow(
        deprecated,
        reason = "age's classic X25519 keys, deprecated in favour of post-quantum ones: the test seals to a classic escrow key, as an operator's existing one"
    )]
    fn a_replica_key_is_sealed_to_the_escrow_recipients() {
        use std::io::Read;
        use std::str::FromStr;
        let id = age::x25519::Identity::generate();
        let sealed = seal(&[id.to_public().to_string()], b"the key").unwrap();
        assert!(sealed.starts_with("-----BEGIN AGE ENCRYPTED FILE-----"));
        let dec = age::Decryptor::new(age::armor::ArmoredReader::new(sealed.as_bytes())).unwrap();
        let mut out = vec![];
        dec.decrypt(std::iter::once(&id as &dyn age::Identity)).unwrap().read_to_end(&mut out).unwrap();
        assert_eq!(out, b"the key");
        assert!(recipient("not-a-key").is_err());
        let _ = age::x25519::Recipient::from_str(&id.to_public().to_string()).unwrap();
    }

    #[test]
    fn a_cells_suspensions_show_each_reason_and_the_earliest_time() {
        let config = crate::config::tests::sample();
        let mut cell = Cell::new("acme", CellSpec::default());
        let st = state(&cell, &config, &PublicUrls::default());
        assert_eq!(st["suspended_reasons"], json!([]));
        assert_eq!(st["suspended_at"], Value::Null);
        assert_eq!(st["purge_at"], Value::Null);
        cell.spec.suspensions.insert("unpaid".into(), "2026-12-07T10:00:00Z".into());
        cell.spec.suspensions.insert("support".into(), "2026-12-05T10:00:00Z".into());
        cell.spec.suspended = true;
        let st = state(&cell, &config, &PublicUrls::default());
        assert_eq!(st["suspended_reasons"], json!(["support", "unpaid", "operator"]));
        assert_eq!(st["suspended_at"], "2026-12-05T10:00:00Z");
    }

    #[test]
    fn a_cells_state_reads_from_its_status() {
        let mut config = crate::config::tests::sample();
        let none = PublicUrls::default();
        let public = PublicUrls {
            hooks_url: Some("https://hooks-{cell}.example.com".into()),
            dashboard_url: Some("https://{cell}.dash.example.com".into()),
        };
        let state = |cell: &Cell, config: &Config| state(cell, config, &none);
        let mut cell = Cell::new("acme", CellSpec::default());
        assert_eq!(state(&cell, &config)["state"], "creating");
        let st = cell.status.get_or_insert_with(Default::default);
        st.phase = Phase::Running;
        st.healthy = true;
        st.last_good = 1;
        st.release = "0.5.0".into();
        let s = state(&cell, &config);
        assert_eq!(s["state"], "ready");
        assert_eq!(s["address"], "control.cell-acme.svc:7600");
        assert_eq!(s["hooks_address"], "control.cell-acme.svc:7601");
        assert!(s["dashboard_address"].is_null() && s["hooks_url"].is_null(), "no dashboard image, no pattern");
        config.releases[0].dashboard = Some("registry.example/fleetlayer/node@sha256:x".into());
        let s = super::state(&cell, &config, &public);
        assert_eq!(s["dashboard_address"], "dashboard.cell-acme.svc:7690");
        assert_eq!(s["hooks_url"], "https://hooks-acme.example.com");
        assert_eq!(s["dashboard_url"], "https://acme.dash.example.com");
        assert!(PublicUrls { hooks_url: Some("http://hooks-{cell}.x".into()), ..none.clone() }.check().is_err());
        assert!(PublicUrls { dashboard_url: Some("https://dash.x".into()), ..none.clone() }.check().is_err());
        for bad in ["https://x.example/{cell}", "https://{cell}.x?a", "https://u@{cell}.x", "https://{cell}.x #"] {
            assert!(PublicUrls { dashboard_url: Some(bad.into()), ..none.clone() }.check().is_err(), "{bad}");
        }
        assert!(public.check().is_ok());
        cell.status.as_mut().unwrap().phase = Phase::Suspended;
        assert_eq!(state(&cell, &config)["state"], "suspended");
        assert!(state(&cell, &config)["address"].is_null());
        assert!(state(&cell, &config)["hooks_address"].is_null());
        assert!(super::state(&cell, &config, &public)["hooks_url"].is_null(), "nothing until it's ready");
    }

    #[test]
    fn with_tls_a_cells_state_names_its_own_https_addresses() {
        let mut config = crate::config::tests::sample();
        config.tls = Some(crate::config::Tls {
            zone: "cells.example.com".into(),
            acme_directory: "https://acme.example/dir".into(),
            entry_point: "websecure".into(),
        });
        let mut cell = Cell::new("acme", CellSpec::default());
        assert!(state(&cell, &config, &PublicUrls::default())["api_url"].is_null(), "nothing until it's ready");
        let st = cell.status.get_or_insert_with(Default::default);
        st.phase = Phase::Running;
        st.last_good = 1;
        st.release = "0.5.0".into();
        let s = state(&cell, &config, &PublicUrls::default());
        assert_eq!(s["address"], "control.cell-acme.svc:7443");
        assert_eq!(s["hooks_address"], "control.cell-acme.svc:7444");
        assert_eq!(s["api_url"], "https://acme.cells.example.com");
        assert_eq!(s["hooks_url"], "https://acme.hooks.cells.example.com");
    }
}
