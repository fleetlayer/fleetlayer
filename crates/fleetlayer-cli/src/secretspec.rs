//! Fleetlayer as a secretspec provider (`fleetlayer://`): `fleetlayer provider` speaks secretspec's Secret Provider
//! Protocol, version 1 (secretspec 0.21 and later; github.com/cachix/secretspec, Apache-2.0, implemented here from its
//! published specification, `docs/.../reference/provider-protocol.mdx` and `ipc-wire.mdx`), on stdin and stdout.
//!
//! It's read-only and answers from what this node's role is granted: a delivered secret at once, an 'ask each time'
//! one after the person approves it (Fleetlayer's usual approval, with secretspec's session reason as the `--why`).
//! A value a run got by asking is handed to the node to redact from what it sends for a day, as `fleetlayer secrets
//! run` does.
//!
//! Addresses:
//! - a native address whose `item` is a whole reference (`op://vault/item/field`) is that reference;
//! - `vault`, `item`, optional `section`, and `field` make `op://vault/item[/section]/field`;
//! - a convention address `{project, profile, key}` is `op://<vault>/<project>/<profile>/<key>`, with the vault from
//!   the provider URI `fleetlayer://op/<vault>` (plain `fleetlayer://` takes native addresses only).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

use crate::secrets::Revealed;

pub const SCHEME: &str = "fleetlayer";
const PROTOCOL: &str = "secretspec.provider";
const MAX_FRAME: usize = 1_048_576;
const MAX_IN_FLIGHT: usize = 4;
/// A request's deadline is clamped to this far ahead (the protocol's horizon).
const HORIZON_MS: u64 = 300_000;
/// How often an ask is tried again while the person hasn't answered.
const ASK_EVERY: Duration = Duration::from_secs(3);
/// Room left before the deadline to answer in.
const ANSWER_MARGIN: Duration = Duration::from_millis(500);
const REFERENCE_SCHEMES: [&str; 3] = ["op://", "cookie://", "claude://"];

/// Where the values come from: the node's delivered registry and its 1Password sources.
#[async_trait]
pub trait Backend: Send + Sync + 'static {
    /// Every delivered secret, by reference.
    fn delivered(&self) -> BTreeMap<String, String>;
    /// Which source grants this node each 'ask each time' reference.
    async fn ask_sources(&self) -> anyhow::Result<BTreeMap<String, String>>;
    /// Ask a source once for references; the person approves.
    async fn reveal(&self, source: &str, refs: &[String], why: &str, cwd: Option<String>) -> anyhow::Result<Revealed>;
    /// Have the node redact values got by asking.
    async fn remember(&self, values: &BTreeMap<String, String>);
}

/// The real backend: this node.
pub struct Node {
    pub socket: PathBuf,
}

#[async_trait]
impl Backend for Node {
    fn delivered(&self) -> BTreeMap<String, String> {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
        let (secrets, _) = fleetlayer_secrets::registry::load(&home);
        secrets.into_iter().map(|s| (s.reference, s.value)).collect()
    }
    async fn ask_sources(&self) -> anyhow::Result<BTreeMap<String, String>> {
        let (peer, _task) = crate::secrets::node_peer(&self.socket, "asking for a secret").await?;
        Ok(crate::secrets::ask_grants(&peer).await?.1)
    }
    async fn reveal(&self, source: &str, refs: &[String], why: &str, cwd: Option<String>) -> anyhow::Result<Revealed> {
        let (peer, _task) = crate::secrets::node_peer(&self.socket, "asking for a secret").await?;
        let command = vec!["secretspec".to_string()];
        crate::secrets::reveal_once(&peer, &self.socket, source, refs, why, &command, cwd).await
    }
    async fn remember(&self, values: &BTreeMap<String, String>) {
        if let Ok((peer, _task)) = crate::secrets::node_peer(&self.socket, "redacting").await {
            crate::secrets::remember(&peer, values).await;
        }
    }
}

/// A protocol error: its stable kind (never backend text), and for an approval in progress, its reference.
#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    pub kind: &'static str,
    pub interaction: Option<String>,
}

impl Failure {
    fn of(kind: &'static str) -> Self {
        Failure { kind, interaction: None }
    }
    fn code(&self) -> i64 {
        match self.kind {
            "parse_error" => -32700,
            "invalid_request" => -32600,
            "method_not_found" => -32601,
            "invalid_params" => -32602,
            "unsupported_version" => -32000,
            "capability_required" => -32001,
            "deadline_exceeded" => -32002,
            "cancelled" => -32003,
            "unavailable" => -32004,
            "permission_denied" => -32005,
            "interaction_required" => -32006,
            "operation_failed" => -32008,
            _ => -32603,
        }
    }
    fn message(&self) -> &'static str {
        match self.kind {
            "invalid_params" => "invalid params",
            "permission_denied" => "permission denied",
            "interaction_required" => "interaction required",
            "deadline_exceeded" => "deadline exceeded",
            "cancelled" => "cancelled",
            "unavailable" => "unavailable",
            "unsupported_version" => "unsupported version",
            "method_not_found" => "method not found",
            "invalid_request" => "invalid request",
            "parse_error" => "parse error",
            "capability_required" => "capability required",
            _ => "operation failed",
        }
    }
    fn response(&self, id: Value) -> Value {
        let mut data = json!({"kind": self.kind, "retryable": self.kind == "unavailable"});
        if let Some(i) = &self.interaction {
            data["interaction"] = json!({"kind": "authorization", "id": i, "expires_at_unix_ms": null});
        }
        json!({"jsonrpc": "2.0", "id": id, "error": {"code": self.code(), "message": self.message(), "data": data}})
    }
}

/// What the provider URI configures.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Config {
    /// The 1Password vault convention addresses live in.
    pub vault: Option<String>,
}

/// `fleetlayer://` or `fleetlayer://op/<vault>`.
pub fn parse_uri(uri: &str) -> Option<Config> {
    let rest = uri.strip_prefix("fleetlayer:")?;
    let rest = rest.strip_prefix("//").unwrap_or(rest).trim_end_matches('/');
    if rest.is_empty() {
        return Some(Config::default());
    }
    let vault = rest.strip_prefix("op/")?;
    let vault = percent_decode(vault)?;
    (!vault.is_empty() && !vault.contains('/')).then_some(Config { vault: Some(vault) })
}

fn percent_decode(s: &str) -> Option<String> {
    let mut out = vec![];
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The reference an address names, or why it's invalid.
pub fn reference(address: &Value, config: &Config) -> Result<String, Failure> {
    let bad = || Failure::of("invalid_params");
    let obj = address.as_object().ok_or_else(bad)?;
    let s = |v: &Value| v.as_str().map(str::to_string);
    match obj.get("kind").and_then(Value::as_str) {
        Some("convention") => {
            only(obj, &["kind", "project", "profile", "key"])?;
            let (project, profile, key) = (
                obj.get("project").and_then(s).ok_or_else(bad)?,
                obj.get("profile").and_then(s).ok_or_else(bad)?,
                obj.get("key").and_then(s).ok_or_else(bad)?,
            );
            let vault = config.vault.as_deref().ok_or_else(bad)?;
            for part in [&project, &profile, &key] {
                if part.is_empty() || part.contains('/') {
                    return Err(bad());
                }
            }
            Ok(format!("op://{vault}/{project}/{profile}/{key}"))
        }
        Some("native") => {
            only(obj, &["kind", "coordinates"])?;
            let c = obj.get("coordinates").and_then(Value::as_object).ok_or_else(bad)?;
            only(c, &["item", "field", "vault", "section", "version"])?;
            let get = |k: &str| -> Result<Option<String>, Failure> {
                match c.get(k) {
                    None | Some(Value::Null) => Ok(None),
                    Some(Value::String(v)) if v.len() <= 4096 => Ok(Some(v.clone())),
                    _ => Err(bad()),
                }
            };
            let item = get("item")?.filter(|i| !i.is_empty()).ok_or_else(bad)?;
            let (field, vault, section) = (get("field")?, get("vault")?, get("section")?);
            if get("version")?.is_some() {
                return Err(bad());
            }
            if item.contains("://") {
                // A whole reference: nothing else may qualify it.
                if field.is_some() || vault.is_some() || section.is_some() {
                    return Err(bad());
                }
                if !REFERENCE_SCHEMES.iter().any(|p| item.starts_with(p)) || item.contains(char::is_whitespace) {
                    return Err(bad());
                }
                return Ok(item);
            }
            let vault = vault.or_else(|| config.vault.clone()).ok_or_else(bad)?;
            let field = field.ok_or_else(bad)?;
            let parts: Vec<&str> =
                [Some(vault.as_str()), Some(item.as_str()), section.as_deref(), Some(field.as_str())]
                    .into_iter()
                    .flatten()
                    .collect();
            if parts.iter().any(|p| p.is_empty() || p.contains('/')) {
                return Err(bad());
            }
            Ok(format!("op://{}", parts.join("/")))
        }
        _ => Err(bad()),
    }
}

/// Only these members.
fn only(obj: &serde_json::Map<String, Value>, allowed: &[&str]) -> Result<(), Failure> {
    if obj.keys().all(|k| allowed.contains(&k.as_str())) { Ok(()) } else { Err(Failure::of("invalid_params")) }
}

/// One session's state after initialization.
#[derive(Clone)]
struct Session {
    config: Config,
    reason: Option<String>,
    cwd: Option<String>,
    in_flight: usize,
}

/// The endpoint: one session over a reader and a writer.
pub struct Endpoint<B: Backend> {
    backend: Arc<B>,
}

type Running = Arc<Mutex<HashMap<u64, tokio::task::AbortHandle>>>;

impl<B: Backend> Endpoint<B> {
    pub fn new(backend: B) -> Self {
        Endpoint { backend: Arc::new(backend) }
    }

    /// Serve until EOF or `rpc.shutdown`.
    pub async fn serve(
        &self,
        input: impl tokio::io::AsyncRead + Unpin,
        output: impl tokio::io::AsyncWrite + Unpin + Send + 'static,
    ) -> anyhow::Result<()> {
        let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
        let writer = tokio::spawn(async move {
            let mut out = output;
            while let Some(v) = rx.recv().await {
                let mut line = v.to_string().into_bytes();
                line.push(b'\n');
                if out.write_all(&line).await.is_err() || out.flush().await.is_err() {
                    break;
                }
            }
        });
        let running: Running = Arc::new(Mutex::new(HashMap::new()));
        let mut session: Option<Session> = None;
        let mut last_id: u64 = 0;
        let mut lines = tokio::io::BufReader::new(input);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            let n = lines.read_until(b'\n', &mut buf).await?;
            if n == 0 || buf.len() > MAX_FRAME + 1 {
                break;
            }
            if buf.last() != Some(&b'\n') {
                // Over the frame limit, or EOF in the middle of a frame: the transport is done.
                break;
            }
            buf.pop();
            let Ok(text) = std::str::from_utf8(&buf) else { break };
            if text.is_empty() || text.contains('\r') {
                break;
            }
            let Ok(Value::Object(msg)) = serde_json::from_str::<Value>(text) else {
                let _ = tx.send(Failure::of("parse_error").response(Value::Null));
                break;
            };
            if msg.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
                let _ = tx.send(Failure::of("invalid_request").response(Value::Null));
                break;
            }
            let method = msg.get("method").and_then(Value::as_str).unwrap_or_default().to_string();
            let params = msg.get("params").cloned().unwrap_or(Value::Null);
            // A notification: only rpc.cancel means anything.
            let Some(id_v) = msg.get("id") else {
                if method == "rpc.cancel"
                    && let Some(id) = params["id"].as_u64()
                    && let Some(h) = running.lock().ok().and_then(|mut r| r.remove(&id))
                {
                    h.abort();
                    let _ = tx.send(Failure::of("cancelled").response(json!(id)));
                }
                continue;
            };
            let id = match id_v.as_u64() {
                Some(id) if id > last_id && id <= 9_007_199_254_740_991 => id,
                _ => {
                    let _ = tx.send(Failure::of("invalid_request").response(Value::Null));
                    break;
                }
            };
            last_id = id;
            let reply = |r: Result<Value, Failure>| match r {
                Ok(v) => json!({"jsonrpc": "2.0", "id": id, "result": v}),
                Err(f) => f.response(json!(id)),
            };
            if msg.keys().any(|k| !["jsonrpc", "id", "method", "params", "_meta"].contains(&k.as_str()))
                || !params.is_object()
            {
                let _ = tx.send(Failure::of("invalid_request").response(json!(id)));
                if session.is_none() {
                    break;
                }
                continue;
            }
            let deadline = msg.get("_meta").and_then(|m| m["deadline_unix_ms"].as_u64());
            let Some(deadline) = deadline else {
                let _ = tx.send(Failure::of("invalid_request").response(json!(id)));
                if session.is_none() {
                    break;
                }
                continue;
            };
            let now = now_ms();
            if deadline <= now {
                let _ = tx.send(Failure::of("deadline_exceeded").response(json!(id)));
                continue;
            }
            let remaining = Duration::from_millis((deadline - now).min(HORIZON_MS));
            match (method.as_str(), &mut session) {
                ("rpc.discover", _) => {
                    let _ = tx.send(reply(Ok(discovery())));
                }
                ("rpc.initialize", None) => match initialize(&params) {
                    Ok((s, result)) => {
                        session = Some(s);
                        let _ = tx.send(reply(Ok(result)));
                    }
                    Err(f) => {
                        let _ = tx.send(reply(Err(f)));
                        break;
                    }
                },
                (_, None) | ("rpc.initialize", Some(_)) => {
                    let _ = tx.send(Failure::of("invalid_request").response(json!(id)));
                    break;
                }
                ("rpc.shutdown", Some(_)) => {
                    // Wait for what's running, up to the deadline, then answer and end.
                    let until = tokio::time::Instant::now() + remaining;
                    while running.lock().is_ok_and(|r| !r.is_empty()) && tokio::time::Instant::now() < until {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    for (_, h) in running.lock().map(|mut r| std::mem::take(&mut *r)).unwrap_or_default() {
                        h.abort();
                    }
                    let _ = tx.send(reply(Ok(json!({}))));
                    break;
                }
                (m, Some(s)) => {
                    if !["provider.resolve_address", "provider.get", "provider.exists"].contains(&m) {
                        let _ = tx.send(reply(Err(Failure::of("method_not_found"))));
                        continue;
                    }
                    if running.lock().is_ok_and(|r| r.len() >= s.in_flight) {
                        let _ = tx.send(reply(Err(Failure::of("unavailable"))));
                        continue;
                    }
                    let (backend, s, m, tx2, running2) =
                        (self.backend.clone(), s.clone(), m.to_string(), tx.clone(), running.clone());
                    // Registered before it can finish, so a quick handler and a cancel can't both answer.
                    let mut guard = running.lock().unwrap_or_else(|e| e.into_inner());
                    let task = tokio::spawn(async move {
                        let until = tokio::time::Instant::now() + remaining;
                        let r = match tokio::time::timeout(remaining, handle(&*backend, &s, &m, &params, until)).await {
                            Ok(r) => r,
                            Err(_) => Err(Failure::of("deadline_exceeded")),
                        };
                        // Only the first to take it off the list answers (a cancel may have).
                        if running2.lock().ok().and_then(|mut r| r.remove(&id)).is_some() {
                            let _ = tx2.send(match r {
                                Ok(v) => json!({"jsonrpc": "2.0", "id": id, "result": v}),
                                Err(f) => f.response(json!(id)),
                            });
                        }
                    });
                    guard.insert(id, task.abort_handle());
                }
            }
        }
        for (_, h) in running.lock().map(|mut r| std::mem::take(&mut *r)).unwrap_or_default() {
            h.abort();
        }
        drop(tx);
        let _ = writer.await;
        Ok(())
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

const METHODS: [&str; 3] = ["provider.resolve_address", "provider.get", "provider.exists"];

fn discovery() -> Value {
    let method = |name: &str| {
        json!({"name": name, "params": [{"name": "params", "required": true, "schema": {"type": "object"}}],
               "result": {"name": "result", "schema": {"type": "object"}}})
    };
    let mut methods: Vec<Value> = ["rpc.discover", "rpc.initialize", "rpc.shutdown"].map(method).to_vec();
    methods.extend(METHODS.map(method));
    json!({
        "openrpc": "1.3.2",
        "info": {"title": "Fleetlayer secretspec provider", "version": "1"},
        "methods": methods,
        "components": {"schemas": {}},
        "x-secretspec": {
            "protocol": PROTOCOL,
            "versions": [1],
            "server": {"name": "fleetlayer", "version": env!("CARGO_PKG_VERSION")},
            "methods": METHODS,
            "absolute_max_frame_bytes": MAX_FRAME,
        }
    })
}

/// `rpc.initialize`: the session and its answer.
fn initialize(p: &Value) -> Result<(Session, Value), Failure> {
    let bad = || Failure::of("invalid_params");
    let obj = p.as_object().ok_or_else(bad)?;
    only(obj, &["protocol", "versions", "client", "limits", "client_methods", "application"])?;
    if p["protocol"] != PROTOCOL {
        return Err(Failure::of("unsupported_version"));
    }
    let versions: Vec<u64> = p["versions"].as_array().ok_or_else(bad)?.iter().filter_map(Value::as_u64).collect();
    if !versions.contains(&1) {
        return Err(Failure::of("unsupported_version"));
    }
    let max_frame = p["limits"]["max_frame_bytes"].as_u64().filter(|n| (4096..=MAX_FRAME as u64).contains(n));
    let max_in_flight = p["limits"]["max_in_flight"].as_u64().filter(|n| (1..=32).contains(n));
    let (Some(max_frame), Some(max_in_flight)) = (max_frame, max_in_flight) else { return Err(bad()) };
    let app = p["application"].as_object().ok_or_else(bad)?;
    only(app, &["scheme", "uri", "context"])?;
    if app.get("scheme").and_then(Value::as_str) != Some(SCHEME) {
        return Err(bad());
    }
    let uri = app.get("uri").and_then(Value::as_str).ok_or_else(bad)?;
    let config = parse_uri(uri).ok_or_else(bad)?;
    let context = app.get("context").and_then(Value::as_object).ok_or_else(bad)?;
    only(context, &["project", "profile", "base_dir", "reason", "requested_authorization_duration_ms"])?;
    let reason = context.get("reason").and_then(Value::as_str).map(str::trim).filter(|r| !r.is_empty());
    let cwd = context.get("base_dir").and_then(Value::as_str).map(str::to_string);
    let in_flight = (max_in_flight as usize).min(MAX_IN_FLIGHT);
    let display = match &config.vault {
        Some(v) => format!("fleetlayer://op/{v}"),
        None => "fleetlayer://".into(),
    };
    let result = json!({
        "protocol": PROTOCOL,
        "version": 1,
        "server": {"name": "fleetlayer", "version": env!("CARGO_PKG_VERSION")},
        "methods": METHODS,
        "capabilities": {},
        "limits": {"max_frame_bytes": max_frame.min(MAX_FRAME as u64), "max_in_flight": in_flight},
        "application": {"provider": {
            "name": SCHEME,
            "display_uri": display,
            "supported_coordinates": ["field", "vault", "section"],
            "generated_value_persistence": "ephemeral",
            "prompted_value_persistence": "ephemeral",
            "storage_identity": display,
            "entry_container_identity": display,
            "physical_store_path": null,
        }},
    });
    Ok((Session { config, reason: reason.map(str::to_string), cwd, in_flight }, result))
}

/// One provider operation.
async fn handle<B: Backend + ?Sized>(
    backend: &B,
    s: &Session,
    method: &str,
    p: &Value,
    until: tokio::time::Instant,
) -> Result<Value, Failure> {
    let obj = p.as_object().ok_or_else(|| Failure::of("invalid_params"))?;
    only(obj, &["address"])?;
    let r = reference(obj.get("address").ok_or_else(|| Failure::of("invalid_params"))?, &s.config)?;
    match method {
        "provider.resolve_address" => Ok(json!({"coordinates": {"item": r}})),
        "provider.exists" => {
            if backend.delivered().contains_key(&r) {
                return Ok(json!({"exists": true}));
            }
            let sources = backend.ask_sources().await.map_err(|_| Failure::of("unavailable"))?;
            if sources.contains_key(&r) { Ok(json!({"exists": true})) } else { Err(Failure::of("permission_denied")) }
        }
        _ => {
            if let Some(v) = backend.delivered().get(&r) {
                return Ok(json!({"status": "found", "value": v, "expires_at_unix_ms": null}));
            }
            let sources = backend.ask_sources().await.map_err(|_| Failure::of("unavailable"))?;
            // Not granted to this role at all: a refusal, never a miss.
            let Some(source) = sources.get(&r) else { return Err(Failure::of("permission_denied")) };
            // 'Ask each time' needs a reason the person reads (secretspec's session reason).
            let Some(why) = &s.reason else { return Err(Failure::of("permission_denied")) };
            let refs = vec![r.clone()];
            let mut waiting: Option<String> = None;
            loop {
                match backend.reveal(source, &refs, why, s.cwd.clone()).await {
                    Ok(Revealed::Values(v)) => {
                        backend.remember(&v).await;
                        let value = v.get(&r).cloned().ok_or_else(|| Failure::of("operation_failed"))?;
                        return Ok(json!({"status": "found", "value": value, "expires_at_unix_ms": null}));
                    }
                    Ok(Revealed::Waiting(id)) => waiting = Some(id),
                    Err(_) if waiting.is_some() => {}
                    Err(_) => return Err(Failure::of("permission_denied")),
                }
                // Not answered before the caller's deadline: say so with the request, which the person can still
                // approve; the caller asks again then.
                if tokio::time::Instant::now() + ASK_EVERY + ANSWER_MARGIN >= until {
                    return Err(match &waiting {
                        Some(id) => Failure { kind: "interaction_required", interaction: Some(safe_id(id)) },
                        None => Failure::of("deadline_exceeded"),
                    });
                }
                tokio::time::sleep(ASK_EVERY).await;
            }
        }
    }
}

/// An interaction reference: the approval request's ID, as the protocol allows (letters, digits, `-`, `_`).
fn safe_id(id: &str) -> String {
    id.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).take(128).collect()
}

/// `fleetlayer provider`: serve secretspec on stdin and stdout.
pub async fn provider(socket: PathBuf) -> anyhow::Result<i32> {
    let endpoint = Endpoint::new(Node { socket });
    endpoint.serve(tokio::io::stdin(), tokio::io::stdout()).await?;
    Ok(0)
}

/// Where secretspec looks for a user's provider claims.
pub fn claims_dir(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        return home.join("Library/Application Support/SecretSpec/providers.d");
    }
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".config"))
        .join("secretspec/providers.d")
}

/// The claim that makes `fleetlayer://` this binary: `<dir>/fleetlayer.secretspec.json`.
pub fn claim(executable: &Path) -> Value {
    json!({"executable": executable.display().to_string(), "environment": ["FLEETLAYER_SOCKET"]})
}

/// `fleetlayer secrets secretspec-install`.
pub fn install() -> anyhow::Result<i32> {
    let home = std::env::var_os("HOME").map(PathBuf::from).ok_or_else(|| anyhow::anyhow!("HOME isn't set"))?;
    let exe = std::env::current_exe()?.canonicalize()?;
    let dir = claims_dir(&home);
    std::fs::create_dir_all(&dir)?;
    // secretspec refuses a claim (or a folder above it) that others could change.
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755))?;
    let path = dir.join(format!("{SCHEME}.secretspec.json"));
    std::fs::write(&path, serde_json::to_string_pretty(&claim(&exe))? + "\n")?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))?;
    println!("secretspec now runs {} for fleetlayer:// ({})", exe.display(), path.display());
    let open = writable_by_others(&exe);
    if !open.is_empty() {
        eprintln!(
            "fleetlayer: secretspec will refuse it: others can write to {}. Remove group and world write \
             (`chmod go-w <path>`), or install Fleetlayer somewhere only you or root can change.",
            open.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")
        );
        return Ok(1);
    }
    Ok(0)
}

/// The path and the folders above it that someone else could replace a part of (group or world write, and not a
/// sticky world-writable folder such as /tmp): what secretspec checks before it runs a provider.
pub fn writable_by_others(path: &Path) -> Vec<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    path.ancestors()
        .filter_map(|p| {
            let mode = std::fs::metadata(p).ok()?.permissions().mode();
            let sticky_shared = mode & 0o1000 != 0 && mode & 0o002 != 0;
            (mode & 0o022 != 0 && !sticky_shared).then(|| p.to_path_buf())
        })
        .collect()
}

/// One declared secret that Fleetlayer would be asked for, and what it resolves to here.
#[derive(Debug, Clone, PartialEq)]
pub struct Declared {
    pub name: String,
    /// The reference it names, or why it has none.
    pub reference: Result<String, String>,
}

/// The secrets of a profile whose provider route includes a `fleetlayer://` provider, in name order: secretspec's
/// selection (the secret's `providers`, then `[profiles.<p>.defaults]`, then `[defaults]`), with a profile inheriting
/// `default`'s secrets.
pub fn declared(manifest: &str, profile: &str) -> anyhow::Result<Vec<Declared>> {
    let doc: toml::Table = toml::from_str(manifest)?;
    let table = |v: Option<&toml::Value>| v.and_then(toml::Value::as_table).cloned().unwrap_or_default();
    let aliases = table(doc.get("providers"));
    let profiles = table(doc.get("profiles"));
    let project = doc.get("project").and_then(|p| p.get("name")).and_then(toml::Value::as_str).unwrap_or("");
    let list = |v: Option<&toml::Value>| -> Option<Vec<String>> {
        v.and_then(toml::Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
    };
    let project_default = list(doc.get("defaults").and_then(|d| d.get("providers")));
    // The active profile's defaults apply to every secret it has, inherited from `default` or its own.
    let active = table(profiles.get(profile));
    let profile_default = list(active.get("defaults").and_then(|d| d.get("providers")));
    let mut secrets: BTreeMap<String, toml::Table> = BTreeMap::new();
    for p in if profile == "default" { vec!["default"] } else { vec!["default", profile] } {
        for (name, v) in table(profiles.get(p)) {
            if name == "defaults" {
                continue;
            }
            if let Some(s) = v.as_table() {
                secrets.insert(name, s.clone());
            }
        }
    }
    let mut out = vec![];
    for (name, s) in secrets {
        let route = list(s.get("providers"))
            .or_else(|| profile_default.clone())
            .or_else(|| project_default.clone())
            .unwrap_or_default();
        // The first fleetlayer:// provider in the route, through aliases.
        let uri = route
            .iter()
            .map(|p| aliases.get(p).and_then(toml::Value::as_str).unwrap_or(p.as_str()))
            .find(|u| u.split_once(':').map_or(*u, |(s, _)| s) == SCHEME);
        let Some(uri) = uri else { continue };
        let Some(config) = parse_uri(if uri.contains(':') { uri } else { "fleetlayer://" }) else {
            out.push(Declared { name, reference: Err(format!("{uri} isn't a fleetlayer:// URI this version reads")) });
            continue;
        };
        let address = match s.get("ref").and_then(toml::Value::as_table) {
            Some(r) => {
                let coordinates: serde_json::Map<String, Value> = r
                    .iter()
                    .filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), Value::String(v.to_string()))))
                    .collect();
                json!({"kind": "native", "coordinates": coordinates})
            }
            None => json!({"kind": "convention", "project": project, "profile": profile, "key": name}),
        };
        let reference = reference(&address, &config).map_err(|_| match s.get("ref") {
            Some(_) => {
                "its ref isn't one Fleetlayer reads (a whole reference as item, or vault, item and field)".into()
            }
            None => "no ref, and its provider names no vault (fleetlayer://op/<vault>) for the convention".into(),
        });
        out.push(Declared { name, reference });
    }
    Ok(out)
}

/// The nearest secretspec.toml from here up.
fn find_manifest() -> Option<PathBuf> {
    let mut dir = std::env::current_dir().ok()?;
    loop {
        let f = dir.join("secretspec.toml");
        if f.is_file() {
            return Some(f);
        }
        if !dir.pop() {
            return None;
        }
    }
}

/// `fleetlayer secrets check`.
pub async fn check(socket: &Path, file: Option<PathBuf>, profile: Option<String>) -> anyhow::Result<i32> {
    let file = file.or_else(find_manifest).ok_or_else(|| anyhow::anyhow!("no secretspec.toml here or above"))?;
    let profile = profile.unwrap_or_else(|| "default".into());
    let manifest = std::fs::read_to_string(&file).map_err(|e| anyhow::anyhow!("{}: {e}", file.display()))?;
    let declared = declared(&manifest, &profile).map_err(|e| anyhow::anyhow!("{}: {e}", file.display()))?;
    if declared.is_empty() {
        println!(
            "{} ({profile}) asks Fleetlayer for nothing: no secret's providers include fleetlayer://.",
            file.display()
        );
        return Ok(0);
    }
    let backend = Node { socket: socket.to_path_buf() };
    let delivered = backend.delivered();
    let (peer, _task) = crate::secrets::node_peer(socket, "checking the grants").await?;
    let (node, asks) = crate::secrets::ask_grants(&peer).await?;
    let grants: Value = peer.request("node/readings", &json!({"kinds": ["secrets.grants"]})).await?;
    let mut missing = 0;
    println!("{} ({profile}), for {node}:", file.display());
    for d in declared {
        let line = match &d.reference {
            Err(why) => {
                missing += 1;
                format!("✗ {why}")
            }
            Ok(r) if delivered.contains_key(r) => format!("✓ {r}: delivered"),
            Ok(r) if asks.contains_key(r) => format!("? {r}: asks each time (secretspec's --reason is the why)"),
            Ok(r) => {
                missing += 1;
                let others = granted_to(&grants["readings"], r);
                if others.is_empty() {
                    format!("✗ {r}: not granted to any role; ask the person to grant it to {node}")
                } else {
                    format!("✗ {r}: granted to {} but not {node}; ask the person to add it", others.join(", "))
                }
            }
        };
        println!("  {}  {line}", d.name);
    }
    Ok(if missing > 0 { 1 } else { 0 })
}

/// The nodes a reference is granted to, from the `secrets.grants` readings.
fn granted_to(readings: &Value, reference: &str) -> Vec<String> {
    let mut out: Vec<String> = readings
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["data"]["items"].as_array().is_some_and(|i| i.iter().any(|i| i["ref"] == reference)))
        .flat_map(|r| r["data"]["nodes"].as_array().cloned().unwrap_or_default())
        .filter_map(|n| n.as_str().map(str::to_string))
        .collect();
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        delivered: BTreeMap<String, String>,
        asks: BTreeMap<String, String>,
        /// How many asks answer "waiting" before the person approves (None: never).
        waits: Mutex<Option<usize>>,
        remembered: Mutex<Vec<String>>,
        whys: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl Backend for Arc<Fake> {
        fn delivered(&self) -> BTreeMap<String, String> {
            self.delivered.clone()
        }
        async fn ask_sources(&self) -> anyhow::Result<BTreeMap<String, String>> {
            Ok(self.asks.clone())
        }
        async fn reveal(&self, _: &str, refs: &[String], why: &str, _: Option<String>) -> anyhow::Result<Revealed> {
            self.whys.lock().unwrap().push(why.into());
            let mut w = self.waits.lock().unwrap();
            match w.as_mut() {
                Some(0) => Ok(Revealed::Values(refs.iter().map(|r| (r.clone(), format!("value of {r}"))).collect())),
                Some(n) => {
                    *n -= 1;
                    Ok(Revealed::Waiting("ap_42".into()))
                }
                None => Ok(Revealed::Waiting("ap_42".into())),
            }
        }
        async fn remember(&self, values: &BTreeMap<String, String>) {
            self.remembered.lock().unwrap().extend(values.keys().cloned());
        }
    }

    fn native(c: Value) -> Value {
        json!({"kind": "native", "coordinates": c})
    }

    #[test]
    fn addresses_become_references() {
        let plain = Config::default();
        let vault = parse_uri("fleetlayer://op/Agents%20Vault").unwrap();
        assert_eq!(vault.vault.as_deref(), Some("Agents Vault"));
        assert_eq!(reference(&native(json!({"item": "op://v/i/f"})), &plain), Ok("op://v/i/f".into()));
        assert_eq!(
            reference(&native(json!({"item": "db", "vault": "Prod", "field": "password"})), &plain),
            Ok("op://Prod/db/password".into())
        );
        assert_eq!(
            reference(&native(json!({"item": "db", "section": "s", "field": "p"})), &vault),
            Ok("op://Agents Vault/db/s/p".into())
        );
        let conv = json!({"kind": "convention", "project": "app", "profile": "prod", "key": "TOKEN"});
        assert_eq!(reference(&conv, &vault), Ok("op://Agents Vault/app/prod/TOKEN".into()));
        let bad = |a: Value, c: &Config| reference(&a, c).unwrap_err().kind;
        assert_eq!(bad(conv.clone(), &plain), "invalid_params", "a convention needs a vault");
        assert_eq!(bad(native(json!({"item": "op://v/i/f", "field": "x"})), &plain), "invalid_params");
        assert_eq!(bad(native(json!({"item": "https://x"})), &plain), "invalid_params");
        assert_eq!(bad(native(json!({"item": "db", "vault": "v"})), &plain), "invalid_params", "a field is needed");
        assert_eq!(
            bad(native(json!({"item": "db", "vault": "v", "field": "f", "version": "2"})), &plain),
            "invalid_params"
        );
        assert_eq!(bad(native(json!({"item": "a/b", "vault": "v", "field": "f"})), &plain), "invalid_params");
        assert_eq!(bad(native(json!({"item": "db", "other": 1})), &plain), "invalid_params");
        assert!(parse_uri("fleetlayer://bao/x").is_none() && parse_uri("other://").is_none());
    }

    async fn session(fake: Arc<Fake>, reason: Option<&str>) -> (tokio::io::DuplexStream, tokio::task::JoinHandle<()>) {
        let (client, server) = tokio::io::duplex(1 << 20);
        let (r, w) = tokio::io::split(server);
        let task = tokio::spawn(async move { Endpoint::new(fake).serve(r, w).await.unwrap() });
        let mut c = client;
        let init = json!({"jsonrpc": "2.0", "id": 1, "method": "rpc.initialize", "_meta": {"deadline_unix_ms": now_ms() + 5000},
            "params": {"protocol": PROTOCOL, "versions": [1], "client": {"name": "test", "version": "1"},
                "limits": {"max_frame_bytes": 1048576, "max_in_flight": 8},
                "application": {"scheme": "fleetlayer", "uri": "fleetlayer://op/Agents",
                    "context": {"project": "app", "profile": "default", "base_dir": "/tmp", "reason": reason}}}});
        send(&mut c, init).await;
        let r = recv(&mut c).await;
        assert_eq!(r["result"]["version"], 1, "{r}");
        assert_eq!(r["result"]["application"]["provider"]["name"], "fleetlayer");
        assert_eq!(r["result"]["limits"]["max_in_flight"], MAX_IN_FLIGHT);
        (c, task)
    }

    async fn send(c: &mut tokio::io::DuplexStream, v: Value) {
        c.write_all((v.to_string() + "\n").as_bytes()).await.unwrap();
    }

    async fn recv(c: &mut tokio::io::DuplexStream) -> Value {
        let mut line = vec![];
        let mut byte = [0u8; 1];
        loop {
            tokio::io::AsyncReadExt::read_exact(c, &mut byte).await.unwrap();
            if byte[0] == b'\n' {
                break;
            }
            line.push(byte[0]);
        }
        serde_json::from_slice(&line).unwrap()
    }

    fn get(id: u64, address: Value, ms: u64) -> Value {
        json!({"jsonrpc": "2.0", "id": id, "method": "provider.get", "_meta": {"deadline_unix_ms": now_ms() + ms},
               "params": {"address": address}})
    }

    #[tokio::test]
    async fn delivered_secrets_are_found_and_others_refused_never_missing() {
        let fake = Arc::new(Fake {
            delivered: [("op://Agents/app/default/TOKEN".to_string(), "s3cret-value".to_string())].into(),
            ..Default::default()
        });
        let (mut c, task) = session(fake.clone(), None).await;
        let conv = json!({"kind": "convention", "project": "app", "profile": "default", "key": "TOKEN"});
        send(&mut c, get(2, conv.clone(), 5000)).await;
        let r = recv(&mut c).await;
        assert_eq!(r["result"], json!({"status": "found", "value": "s3cret-value", "expires_at_unix_ms": null}));
        let resolve = json!({"jsonrpc": "2.0", "id": 3, "method": "provider.resolve_address",
            "_meta": {"deadline_unix_ms": now_ms() + 5000}, "params": {"address": conv}});
        send(&mut c, resolve).await;
        assert_eq!(recv(&mut c).await["result"]["coordinates"], json!({"item": "op://Agents/app/default/TOKEN"}));
        send(&mut c, get(4, native(json!({"item": "op://Agents/other/x"})), 5000)).await;
        let r = recv(&mut c).await;
        assert_eq!(r["error"]["data"], json!({"kind": "permission_denied", "retryable": false}), "{r}");
        assert_eq!(r["error"]["code"], -32005);
        // Writes aren't offered.
        let set = json!({"jsonrpc": "2.0", "id": 5, "method": "provider.set", "_meta": {"deadline_unix_ms": now_ms() + 5000},
            "params": {"address": native(json!({"item": "op://v/i/f"})), "value": "x"}});
        send(&mut c, set).await;
        assert_eq!(recv(&mut c).await["error"]["data"]["kind"], "method_not_found");
        // A request ID that doesn't increase ends the session.
        send(&mut c, get(5, native(json!({"item": "op://v/i/f"})), 5000)).await;
        assert_eq!(recv(&mut c).await["error"]["data"]["kind"], "invalid_request");
        task.await.unwrap();
    }

    #[tokio::test]
    async fn ask_each_time_waits_for_the_person_then_says_interaction_required() {
        let r = "op://Agents/hetzner/token".to_string();
        let fake = Arc::new(Fake { asks: [(r.clone(), "server".to_string())].into(), ..Default::default() });
        // No reason: the person would have nothing to read, so it's refused.
        let (mut c, _t) = session(fake.clone(), None).await;
        send(&mut c, get(2, native(json!({"item": r})), 5000)).await;
        assert_eq!(recv(&mut c).await["error"]["data"]["kind"], "permission_denied");
        // With one, it asks (the reason is the why), and when the person hasn't answered by the deadline, it says so
        // with the request.
        let (mut c, _t) = session(fake.clone(), Some("deploy the api")).await;
        send(&mut c, get(2, native(json!({"item": r})), 1500)).await;
        let e = recv(&mut c).await;
        assert_eq!(e["error"]["data"]["kind"], "interaction_required", "{e}");
        assert_eq!(
            e["error"]["data"]["interaction"],
            json!({"kind": "authorization", "id": "ap_42", "expires_at_unix_ms": null})
        );
        assert_eq!(fake.whys.lock().unwrap()[0], "deploy the api");
        // Approved on the second look: found, and handed to the node to redact.
        *fake.waits.lock().unwrap() = Some(1);
        send(&mut c, get(3, native(json!({"item": r})), 20_000)).await;
        let ok = recv(&mut c).await;
        assert_eq!(ok["result"]["value"], format!("value of {r}"), "{ok}");
        assert_eq!(*fake.remembered.lock().unwrap(), vec![r.clone()]);
    }

    #[tokio::test]
    async fn a_cancelled_request_gets_one_answer_and_shutdown_ends_the_session() {
        let r = "op://Agents/hetzner/token".to_string();
        let fake = Arc::new(Fake { asks: [(r.clone(), "server".to_string())].into(), ..Default::default() });
        let (mut c, task) = session(fake, Some("why")).await;
        send(&mut c, get(2, native(json!({"item": r})), 60_000)).await;
        send(&mut c, json!({"jsonrpc": "2.0", "method": "rpc.cancel", "params": {"id": 2}})).await;
        let e = recv(&mut c).await;
        assert_eq!((e["id"].as_u64(), e["error"]["data"]["kind"].as_str()), (Some(2), Some("cancelled")));
        send(&mut c, json!({"jsonrpc": "2.0", "id": 3, "method": "rpc.shutdown", "_meta": {"deadline_unix_ms": now_ms() + 2000}, "params": {}})).await;
        assert_eq!(recv(&mut c).await, json!({"jsonrpc": "2.0", "id": 3, "result": {}}));
        task.await.unwrap();
    }

    #[test]
    fn the_manifest_names_what_fleetlayer_is_asked_for() {
        let toml = r#"
[project]
name = "app"
[providers]
agents = "fleetlayer://op/Agents"
[defaults]
providers = ["keyring"]
[profiles.default]
LOCAL_ONLY = { description = "x" }
TOKEN = { description = "x", providers = ["agents"] }
DB = { description = "x", providers = ["fleetlayer://"], ref = { item = "db", vault = "Prod", field = "password" } }
WHOLE = { description = "x", providers = ["agents"], ref = { item = "op://Agents/whole/f" } }
BAD = { description = "x", providers = ["fleetlayer://"] }
[profiles.production.defaults]
providers = ["agents"]
[profiles.production]
ONLY_PROD = { description = "x" }
"#;
        let d = declared(toml, "default").unwrap();
        let names: Vec<(&str, Result<&str, ()>)> =
            d.iter().map(|d| (d.name.as_str(), d.reference.as_deref().map_err(|_| ()))).collect();
        assert_eq!(
            names,
            [
                ("BAD", Err(())),
                ("DB", Ok("op://Prod/db/password")),
                ("TOKEN", Ok("op://Agents/app/default/TOKEN")),
                ("WHOLE", Ok("op://Agents/whole/f")),
            ]
        );
        // A profile inherits default's secrets and its own defaults route.
        let prod: Vec<String> = declared(toml, "production").unwrap().into_iter().map(|d| d.name).collect();
        assert!(prod.contains(&"ONLY_PROD".to_string()) && prod.contains(&"TOKEN".to_string()), "{prod:?}");
        assert!(prod.contains(&"LOCAL_ONLY".to_string()), "production's defaults route it to fleetlayer: {prod:?}");
    }

    #[test]
    fn folders_others_can_write_to_are_named() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let open = dir.path().join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o775)).unwrap();
        let exe = open.join("fleetlayer");
        std::fs::write(&exe, "").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(writable_by_others(&exe).contains(&open), "{:?}", writable_by_others(&exe));
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!writable_by_others(&exe).contains(&open));
    }

    #[test]
    fn the_claim_names_this_binary_and_the_socket_variable() {
        let c = claim(Path::new("/opt/fleetlayer/fleetlayer"));
        assert_eq!(c, json!({"executable": "/opt/fleetlayer/fleetlayer", "environment": ["FLEETLAYER_SOCKET"]}));
    }
}
