//! Talking to T3 Code: the `/mcp` endpoint its server keeps for outside agents, and what its answers mean in the
//! fleet's terms.
//!
//! T3 Code's CLI finds the running server through `<T3 home>/userdata/server-runtime.json`, which names its origin
//! (`http://127.0.0.1:3773`). The plugin signs in the way T3 Code documents for outside agents: OAuth with a one-time
//! pairing code, which it makes itself with `t3 auth pairing create` (it runs as the same Unix user as the server, as
//! the CLI does), so no browser and no person are involved. The sign-in lasts 30 days and is renewed before it ends.
//! Calls use MCP's stateless form (protocol `2026-07-28`, each request carrying its `_meta`), which T3 Code serves.
//!
//! The tool names, fields and routes come from T3 Code's source (github.com/pingdotgg/t3code, MIT, read at 0.1.16):
//! `apps/server/src/auth/McpOAuth.ts`, `packages/contracts/src/auth.ts` and `environmentHttp.ts`,
//! `apps/server/src/cli/thread.ts` and the tools' own schemas from `tools/list`. No code is copied from it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use fleetlayer_protocol::ext::Status;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// How long one call may take. T3 Code answers list and send calls in milliseconds; a launch prepares a workspace.
const CALL_TIMEOUT: Duration = Duration::from_secs(60);
/// The MCP protocol T3 Code speaks statelessly.
const PROTOCOL: &str = "2026-07-28";
/// Signed in again when the sign-in has less than this left (it lasts 30 days).
const RENEW_BEFORE: Duration = Duration::from_secs(3 * 24 * 3600);
/// What the plugin's sign-in may do: read and run threads. `full-access` adds settings and source control, which
/// T3 Code ties to that ceiling.
const SCOPES: [&str; 2] = ["orchestration:read", "orchestration:operate"];
const FULL_ACCESS_SCOPES: [&str; 2] = ["settings:write", "source-control:write"];
/// Where T3 Code sends the code after an approval. Nothing listens: the plugin reads the code from the answer.
const REDIRECT: &str = "http://127.0.0.1:9/fleetlayer";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// T3 Code's server isn't running for this user (no runtime file, or nothing answers at its origin).
    NotRunning(String),
    /// The thread asked about isn't there any more.
    NotHere(String),
    Other(String),
}

impl Failure {
    pub fn message(&self) -> &str {
        match self {
            Failure::NotRunning(m) | Failure::NotHere(m) | Failure::Other(m) => m,
        }
    }
}

/// T3 Code's home: `$T3CODE_HOME`, else `~/.t3`.
pub fn t3_home(home: &Path) -> PathBuf {
    std::env::var_os("T3CODE_HOME").filter(|p| !p.is_empty()).map(PathBuf::from).unwrap_or_else(|| home.join(".t3"))
}

/// The `t3` command: on `PATH`, else where T3 Code's installer puts it.
pub fn t3_program(home: &Path) -> PathBuf {
    let on_path = std::env::var_os("PATH")
        .and_then(|path| std::env::split_paths(&path).map(|d| d.join("t3")).find(|p| p.is_file()));
    on_path.unwrap_or_else(|| home.join(".local/bin/t3"))
}

/// `server-runtime.json`, as much of it as the plugin reads.
#[derive(Debug, Deserialize)]
struct RuntimeFile {
    origin: String,
    #[serde(default)]
    pid: Option<u32>,
}

/// The sign-in the plugin keeps, in its state folder (`token.json`, readable only by its user).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Token {
    access_token: String,
    /// When it ends, in seconds since the epoch.
    expires_at: i64,
    /// The server it's for: a token from another T3 home is no use.
    origin: String,
}

/// A connection to the T3 Code server of one home.
pub struct T3 {
    pub home: PathBuf,
    pub program: PathBuf,
    pub state: PathBuf,
    /// The ceiling of the plugin's sign-in (`full-access` by default): the broadest mode a thread it starts may run in.
    /// Threads still start in T3 Code's own default mode.
    pub access: String,
    http: reqwest::Client,
    token: tokio::sync::Mutex<Option<Token>>,
}

impl T3 {
    pub fn new(home: PathBuf, program: PathBuf, state: PathBuf, access: String) -> T3 {
        let http = reqwest::Client::builder().timeout(CALL_TIMEOUT).build().unwrap_or_default();
        T3 { home, program, state, access, http, token: tokio::sync::Mutex::new(None) }
    }

    fn token_path(&self) -> PathBuf {
        self.state.join("token.json")
    }

    /// The running server's origin, or `NotRunning`.
    pub fn origin(&self) -> Result<String, Failure> {
        let path = self.home.join("userdata/server-runtime.json");
        let bytes = std::fs::read(&path)
            .map_err(|_| Failure::NotRunning(format!("T3 Code isn't running ({} isn't there)", path.display())))?;
        let rt: RuntimeFile = serde_json::from_slice(&bytes)
            .map_err(|e| Failure::Other(format!("can't read {}: {e}", path.display())))?;
        let origin = rt.origin.trim_end_matches('/').to_string();
        if !safe_origin(&origin) {
            return Err(Failure::Other(format!(
                "T3 Code's server is at {origin}: the plugin sends its sign-in only to this machine (http on a loopback address) or over https"
            )));
        }
        Ok(origin)
    }

    /// A sign-in that's good for a while yet: the kept one, or a new one.
    async fn bearer(&self, origin: &str, fresh: bool) -> Result<String, Failure> {
        let mut held = self.token.lock().await;
        if held.is_none() {
            *held = std::fs::read(self.token_path()).ok().and_then(|b| serde_json::from_slice(&b).ok());
        }
        let now = jiff::Timestamp::now().as_second();
        let good = held
            .as_ref()
            .filter(|t| !fresh && t.origin == origin && t.expires_at - now > RENEW_BEFORE.as_secs() as i64);
        if let Some(t) = good {
            return Ok(t.access_token.clone());
        }
        let t = self.sign_in(origin).await?;
        save_private(&self.token_path(), &serde_json::to_vec(&t).unwrap_or_default())
            .map_err(|e| Failure::Other(format!("can't keep T3 Code's sign-in: {e}")))?;
        let token = t.access_token.clone();
        *held = Some(t);
        Ok(token)
    }

    /// Sign in as an outside agent: register (T3 Code's registration is stateless), make a one-time pairing code with
    /// the CLI, approve the sign-in with it, and trade the code T3 Code answers with for a token.
    async fn sign_in(&self, origin: &str) -> Result<Token, Failure> {
        let client: Value = self
            .post_json(
                origin,
                "/oauth/mcp/register",
                &json!({
                    "client_name": "Fleetlayer",
                    "redirect_uris": [REDIRECT],
                    "token_endpoint_auth_method": "none",
                }),
            )
            .await?;
        let client_id = client["client_id"].as_str().ok_or_else(|| other("T3 Code didn't register the plugin"))?;
        let verifier = random_token()?;
        let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let code = self.pairing_code().await?;
        let authorization = json!({
            "response_type": "code",
            "client_id": client_id,
            "redirect_uri": REDIRECT,
            "code_challenge": challenge,
            "code_challenge_method": "S256",
            "state": random_token()?,
            "resource": format!("{origin}/mcp"),
        });
        let decided: Value = self
            .post_json(
                origin,
                "/oauth/mcp/decision",
                &json!({
                    "authorization": authorization,
                    "decision": {"_tag": "pairing-code", "access": self.access, "code": code},
                }),
            )
            .await?;
        let to = decided["redirectTo"].as_str().ok_or_else(|| other("T3 Code didn't approve the sign-in"))?;
        let code = query_value(to, "code").ok_or_else(|| other("T3 Code's approval carried no code"))?;
        let form = form_encode(&[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", REDIRECT),
            ("client_id", client_id),
            ("code_verifier", &verifier),
            ("resource", &format!("{origin}/mcp")),
        ]);
        let r = self
            .http
            .post(format!("{origin}/oauth/mcp/token"))
            .header("content-type", "application/x-www-form-urlencoded")
            .body(form)
            .send()
            .await
            .map_err(|e| unreachable(origin, &e))?;
        let status = r.status();
        let v: Value = r.json().await.unwrap_or_default();
        let (Some(token), true) = (v["access_token"].as_str(), status.is_success()) else {
            return Err(other(&format!("T3 Code refused the plugin's sign-in: {}", v["error_description"])));
        };
        let lasts = v["expires_in"].as_i64().unwrap_or(0);
        tracing::info!(access = %self.access, days = lasts / 86_400, "signed in to T3 Code");
        Ok(Token {
            access_token: token.to_string(),
            expires_at: jiff::Timestamp::now().as_second() + lasts,
            origin: origin.to_string(),
        })
    }

    /// The `t3` command to make pairing codes with: the configured or installed one, else the running server's own
    /// program (T3 Code's desktop app and its updater keep it inside T3 Code's home, off `PATH`).
    fn program(&self) -> PathBuf {
        if self.program.is_file() {
            return self.program.clone();
        }
        let path = self.home.join("userdata/server-runtime.json");
        let pid =
            std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<RuntimeFile>(&b).ok()).and_then(|r| r.pid);
        pid.and_then(|pid| std::fs::read_link(format!("/proc/{pid}/exe")).ok())
            .filter(|exe| exe.file_name().is_some_and(|n| n == "t3"))
            .unwrap_or_else(|| self.program.clone())
    }

    /// A one-time pairing code with the scopes the sign-in asks for, made by T3 Code's own CLI, good for 5 minutes.
    async fn pairing_code(&self) -> Result<String, Failure> {
        let program = self.program();
        let mut cmd = tokio::process::Command::new(&program);
        cmd.args(["auth", "pairing", "create", "--json", "--ttl", "5m", "--label", "Fleetlayer"]);
        let full = self.access == "full-access";
        for s in SCOPES.iter().chain(FULL_ACCESS_SCOPES.iter().filter(|_| full)) {
            cmd.args(["--scope", s]);
        }
        cmd.env("T3CODE_HOME", &self.home).kill_on_drop(true);
        let out = tokio::time::timeout(CALL_TIMEOUT, cmd.output())
            .await
            .map_err(|_| other("`t3 auth pairing create` took too long"))?
            .map_err(|e| {
                other(&format!("can't run {} to sign in (set `t3` in the plugin's config): {e}", program.display()))
            })?;
        let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
        v["credential"].as_str().map(str::to_string).ok_or_else(|| {
            other(&format!(
                "`t3 auth pairing create` gave no code: {}",
                String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("")
            ))
        })
    }

    async fn post_json(&self, origin: &str, path: &str, body: &Value) -> Result<Value, Failure> {
        let r =
            self.http.post(format!("{origin}{path}")).json(body).send().await.map_err(|e| unreachable(origin, &e))?;
        let status = r.status();
        let v: Value = r.json().await.unwrap_or_default();
        if !status.is_success() {
            return Err(other(&format!(
                "T3 Code refused {path}: {}",
                v["message"].as_str().unwrap_or(status.as_str())
            )));
        }
        Ok(v)
    }

    /// One MCP request, signed in; a refused sign-in (revoked, expired early) is renewed once.
    pub async fn rpc(&self, method: &str, name: Option<&str>, params: Value) -> Result<Value, Failure> {
        let origin = self.origin()?;
        for fresh in [false, true] {
            let token = self.bearer(&origin, fresh).await?;
            let mut params = params.clone();
            params["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion": PROTOCOL,
                "io.modelcontextprotocol/clientCapabilities": {"extensions": {"io.modelcontextprotocol/events": {}}},
                "io.modelcontextprotocol/clientInfo": {"name": "fleetlayer-t3code", "version": env!("CARGO_PKG_VERSION")},
            });
            let mut req = self
                .http
                .post(format!("{origin}/mcp"))
                .bearer_auth(&token)
                .header("accept", "application/json, text/event-stream")
                .header("mcp-method", method)
                .header("mcp-protocol-version", PROTOCOL)
                .json(&json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}));
            if let Some(name) = name {
                req = req.header("mcp-name", name);
            }
            let r = req.send().await.map_err(|e| unreachable(&origin, &e))?;
            if r.status() == reqwest::StatusCode::UNAUTHORIZED && !fresh {
                continue;
            }
            let status = r.status();
            let v: Value = r.json().await.map_err(|e| other(&format!("T3 Code's answer to {method}: {e}")))?;
            if let Some(e) = v.get("error") {
                return Err(other(&format!("T3 Code refused {method}: {}", e["message"].as_str().unwrap_or("?"))));
            }
            if !status.is_success() {
                return Err(other(&format!("T3 Code answered {method} with {status}")));
            }
            return Ok(v["result"].clone());
        }
        Err(other("T3 Code refused the plugin's sign-in"))
    }

    /// Call one of T3 Code's tools: its structured answer, or what it refused with.
    pub async fn tool(&self, name: &str, arguments: Value) -> Result<Value, Failure> {
        let r = self.rpc("tools/call", Some(name), json!({"name": name, "arguments": arguments})).await?;
        tool_answer(name, &r)
    }
}

/// A tool's structured answer, or its refusal as a failure: a thread T3 Code doesn't know is `NotHere`.
pub fn tool_answer(name: &str, r: &Value) -> Result<Value, Failure> {
    let text = r["content"]
        .as_array()
        .map(|c| c.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    if r["isError"] == true {
        let lower = text.to_lowercase();
        if lower.contains("not found") || lower.contains("unknown thread") || lower.contains("no thread") {
            return Err(Failure::NotHere(format!("T3 Code: {text}")));
        }
        return Err(other(&format!("T3 Code refused {name}: {text}")));
    }
    match r.get("structuredContent") {
        Some(v) if !v.is_null() => Ok(v.clone()),
        _ => Ok(serde_json::from_str(&text).unwrap_or(Value::String(text))),
    }
}

/// Whether the sign-in may go to `origin`: https anywhere, plain http only to this machine.
fn safe_origin(origin: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(origin) else { return false };
    let host = u.host_str().unwrap_or_default().trim_start_matches('[').trim_end_matches(']');
    match u.scheme() {
        "https" => !host.is_empty(),
        "http" => host == "localhost" || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback()),
        _ => false,
    }
}

fn other(m: &str) -> Failure {
    Failure::Other(m.to_string())
}

fn unreachable(origin: &str, e: &reqwest::Error) -> Failure {
    if e.is_connect() {
        Failure::NotRunning(format!("T3 Code isn't answering at {origin}"))
    } else {
        Failure::Other(format!("T3 Code at {origin}: {e}"))
    }
}

/// 32 random bytes, URL-safe.
fn random_token() -> Result<String, Failure> {
    use std::io::Read;
    let mut b = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .map_err(|e| other(&format!("no randomness: {e}")))?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b))
}

/// Write a file only its owner can read, replacing it whole.
fn save_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    // A file left there from before would keep its own mode: start from none.
    match std::fs::remove_file(&tmp) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

fn form_encode(pairs: &[(&str, &str)]) -> String {
    let mut u = reqwest::Url::parse("http://form.invalid/").expect("a fixed URL");
    u.query_pairs_mut().extend_pairs(pairs);
    u.query().unwrap_or_default().to_string()
}

/// One value of a URL's query, decoded.
fn query_value(url: &str, key: &str) -> Option<String> {
    reqwest::Url::parse(url).ok()?.query_pairs().find(|(k, _)| k == key).map(|(_, v)| v.into_owned())
}

// ---------------------------------------------------------------- threads

/// A thread as `t3_thread_list` gives it, as much as the plugin reads.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Thread {
    pub thread_id: String,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub waiting_for_input: bool,
    #[serde(default)]
    pub provider_instance_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub settled: bool,
    #[serde(default)]
    pub link: Option<String>,
    #[serde(default)]
    pub parent_thread_id: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

/// A project as `t3_project_list` gives it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    #[serde(default)]
    pub workspace_root: String,
    #[serde(default)]
    pub title: Option<String>,
}

/// A thread's state in the fleet's words. Waiting on a person (an approval or a question) is blocked whatever the
/// run is doing; a run under way is working; anything else waits for a message.
pub fn status(t: &Thread) -> Status {
    if t.waiting_for_input {
        return Status::Blocked;
    }
    match t.status.as_str() {
        "preparing" | "queued" | "starting" | "running" => Status::Working,
        "waiting" => Status::Blocked,
        "completed" if !t.settled => Status::Done,
        "idle" | "completed" | "interrupted" | "failed" | "cancelled" | "rolled_back" => Status::Idle,
        _ => Status::Unknown,
    }
}

/// The harness behind a T3 Code provider instance, in the fleet's names: `claudeAgent` is Claude Code. A second
/// instance of one (`claudeAgent-work`) is the same harness.
pub fn harness(instance: Option<&str>) -> Option<String> {
    let i = instance?.to_lowercase();
    let name = if i.starts_with("claude") {
        "claude"
    } else if i.starts_with("codex") {
        "codex"
    } else if i.starts_with("opencode") {
        "opencode"
    } else if i.starts_with("pi") {
        "pi"
    } else if i.starts_with("cursor") {
        "cursor"
    } else {
        return Some(i);
    };
    Some(name.to_string())
}

/// The T3 Code provider instance a start names by the fleet's harness name, for the ones T3 Code ships.
pub fn instance_for(harness: &str) -> Option<&'static str> {
    match harness {
        "claude" => Some("claudeAgent"),
        "codex" => Some("codex"),
        "opencode" => Some("opencode"),
        "pi" => Some("pi"),
        "cursor" => Some("cursor"),
        _ => None,
    }
}

pub fn parse_threads(v: &Value) -> Result<(Vec<Thread>, Option<u64>), Failure> {
    let threads = serde_json::from_value(v["threads"].clone())
        .map_err(|e| other(&format!("can't read T3 Code's threads: {e}")))?;
    Ok((threads, v["nextCursor"].as_u64()))
}

pub fn parse_projects(v: &Value) -> Vec<Project> {
    let list = v.get("projects").or_else(|| v.get("items")).cloned().unwrap_or(Value::Null);
    serde_json::from_value(list).unwrap_or_default()
}

impl T3 {
    /// Every top-level thread T3 Code keeps that isn't archived, newest first.
    pub async fn threads(&self) -> Result<Vec<Thread>, Failure> {
        let mut all = Vec::new();
        let mut cursor: Option<u64> = None;
        for _ in 0..20 {
            let mut args = json!({"allProjects": true, "limit": 100});
            if let Some(c) = cursor {
                args["cursor"] = json!(c);
            }
            let (page, next) = parse_threads(&self.tool("t3_thread_list", args).await?)?;
            all.extend(page.into_iter().filter(|t| t.parent_thread_id.is_none()));
            match next {
                Some(n) if Some(n) != cursor => cursor = Some(n),
                _ => break,
            }
        }
        Ok(all)
    }

    /// The project whose workspace is `cwd`, made if T3 Code has none.
    pub async fn project_for(&self, cwd: &str) -> Result<String, Failure> {
        let projects = parse_projects(&self.tool("t3_project_list", json!({})).await?);
        let wanted = cwd.trim_end_matches('/');
        if let Some(p) = projects.iter().find(|p| p.workspace_root.trim_end_matches('/') == wanted) {
            return Ok(p.id.clone());
        }
        let title = Path::new(wanted).file_name().and_then(|n| n.to_str()).unwrap_or(wanted);
        let made = self.tool("t3_project_create", json!({"workspaceRoot": wanted, "title": title})).await?;
        made["id"].as_str().map(str::to_string).ok_or_else(|| other("T3 Code made no project"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(status: &str, waiting: bool, settled: bool) -> Thread {
        Thread {
            thread_id: "t".into(),
            project_id: None,
            title: None,
            status: status.into(),
            waiting_for_input: waiting,
            provider_instance_id: None,
            model: None,
            settled,
            link: None,
            parent_thread_id: None,
            updated_at: None,
        }
    }

    #[test]
    fn t3_states_read_in_the_fleets_words() {
        assert_eq!(status(&thread("running", true, false)), Status::Blocked, "an approval waits on a person");
        assert_eq!(status(&thread("running", false, false)), Status::Working);
        assert_eq!(status(&thread("preparing", false, false)), Status::Working);
        assert_eq!(status(&thread("completed", false, false)), Status::Done, "a turn nobody has looked at");
        assert_eq!(status(&thread("completed", false, true)), Status::Idle, "settled: done for now");
        assert_eq!(status(&thread("failed", false, false)), Status::Idle);
        assert_eq!(status(&thread("idle", false, false)), Status::Idle);
        assert_eq!(status(&thread("something-new", false, false)), Status::Unknown);
    }

    #[test]
    fn providers_read_as_the_fleets_harnesses() {
        assert_eq!(harness(Some("claudeAgent")).as_deref(), Some("claude"));
        assert_eq!(harness(Some("claudeAgent-work")).as_deref(), Some("claude"));
        assert_eq!(harness(Some("codex")).as_deref(), Some("codex"));
        assert_eq!(harness(Some("kiro")).as_deref(), Some("kiro"));
        assert_eq!(harness(None), None);
        assert_eq!(instance_for("claude"), Some("claudeAgent"));
        assert_eq!(instance_for("gemini"), None);
    }

    #[test]
    fn a_list_answer_reads_as_threads_and_skips_nothing_it_knows() {
        let v = json!({"threads": [{
            "threadId": "mcp:launch:abc", "projectId": "p1", "title": "probe one", "status": "running",
            "waitingForInput": true, "providerInstanceId": "claudeAgent", "model": "claude-haiku-5-5",
            "settled": false, "link": "https://app.t3.codes/threads/x/y", "parentThreadId": null,
            "someNewField": {"kept": "out"}
        }], "nextCursor": null, "total": 1});
        let (threads, next) = parse_threads(&v).unwrap();
        assert_eq!(next, None);
        assert_eq!(threads[0].thread_id, "mcp:launch:abc");
        assert_eq!(status(&threads[0]), Status::Blocked);
    }

    #[test]
    fn a_refused_tool_says_why_and_an_unknown_thread_is_gone() {
        let refused = json!({"isError": true, "content": [{"type": "text", "text": "capability_denied: modes"}]});
        assert!(
            matches!(tool_answer("t3_thread_send", &refused), Err(Failure::Other(m)) if m.contains("capability_denied"))
        );
        let gone = json!({"isError": true, "content": [{"type": "text", "text": "Thread not found."}]});
        assert!(matches!(tool_answer("t3_thread_send", &gone), Err(Failure::NotHere(_))));
        let ok = json!({"structuredContent": {"threadId": "a"}, "content": []});
        assert_eq!(tool_answer("x", &ok).unwrap()["threadId"], "a");
    }

    #[test]
    fn the_code_comes_back_in_the_approvals_redirect() {
        let to = "http://127.0.0.1:9/fleetlayer?code=a%2Bb%3D&state=s&iss=http%3A%2F%2F127.0.0.1%3A3773";
        assert_eq!(query_value(to, "code").as_deref(), Some("a+b="));
        assert_eq!(query_value(to, "iss").as_deref(), Some("http://127.0.0.1:3773"));
        assert_eq!(query_value(to, "nope"), None);
        assert_eq!(form_encode(&[("a b", "c/d+")]), "a+b=c%2Fd%2B");
    }

    #[test]
    fn the_sign_in_is_kept_where_only_its_user_reads_it() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state/token.json");
        save_private(&p, b"{}").unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        // A temporary file left readable by others doesn't pass its mode on.
        let tmp = p.with_extension("tmp");
        std::fs::write(&tmp, b"old").unwrap();
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644)).unwrap();
        save_private(&p, b"{}").unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn the_sign_in_goes_only_to_this_machine_or_over_https() {
        assert!(safe_origin("http://127.0.0.1:3773"));
        assert!(safe_origin("http://localhost:3773"));
        assert!(safe_origin("http://[::1]:3773"));
        assert!(safe_origin("https://t3.example.com"));
        assert!(!safe_origin("http://10.0.0.5:3773"));
        assert!(!safe_origin("http://t3.example.com"));
        assert!(!safe_origin("not a url"));
    }
}
