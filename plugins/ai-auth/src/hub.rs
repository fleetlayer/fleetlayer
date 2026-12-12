//! The hub: one person's Claude sign-ins, on an always-on machine they control, and the web page where they do every
//! sign-in from their own browser. It never runs on the person's laptop: agents on servers depend on it.
//!
//! For each account it keeps, in its own folder (`dir`, 0700) that no session ever uses:
//! - a normal sign-in (`claude auth login --claudeai` into `<dir>/home/.claude/accounts/<slot>`), for reading usage;
//!   a refresh revokes the old access token, so nothing else may read these;
//! - a setup token (`claude setup-token`: a year long, inference only), which goes to every node, sealed.
//!
//! Signing in headless works (tested with Claude Code 2.1.332): `auth login` prints the sign-in URL and reads the code
//! the person pastes from a pipe; `setup-token` draws a terminal screen, so it runs in a pseudo-terminal, and prints
//! the token on it. The page shows the URL; the person signs in in their browser and pastes the code back.
//!
//! Sign-in URLs, codes and tokens are as sensitive as each other: never logged, never published.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, Path as UrlPath, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::sync::Mutex;

use fleetlayer_protocol::ext;

const SESSION_HOURS: i64 = 12;
const LOCKOUT_FAILURES: usize = 5;
const LOCKOUT: Duration = Duration::from_secs(15 * 60);
/// Sign-ins expire about 30 days after they're made (refreshing doesn't extend them); warn from day 25.
const SIGNIN_LIFETIME_DAYS: i64 = 30;
const SIGNIN_WARN_DAYS: i64 = 25;
/// Setup tokens last a year; warn a month ahead.
const TOKEN_LIFETIME_DAYS: i64 = 365;
const TOKEN_WARN_DAYS_LEFT: i64 = 30;
const FLOW_TIMEOUT: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubAccount {
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub account_uuid: Option<String>,
    #[serde(default)]
    pub signed_in_at: Option<Timestamp>,
    /// When the normal sign-in's refresh token expires, when the credential says.
    #[serde(default)]
    pub sign_in_expires_at: Option<Timestamp>,
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub token_at: Option<Timestamp>,
    /// The organization's rate-limit tier from the profile (`default_claude_max_20x`), for showing the plan.
    #[serde(default)]
    pub tier: Option<String>,
    /// The account's organization from the profile at sign-in: a setup token must belong to the same one.
    #[serde(default)]
    pub org_id: Option<String>,
    /// The organization the setup token answered for, when the hub could read it.
    #[serde(default)]
    pub token_org_id: Option<String>,
    /// The overflow account: used only once every other is spent (`overflow.rs`). Spends extra usage, so only the
    /// person sets it, on this page; one account at a time.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub overflow: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Store {
    #[serde(default)]
    pub accounts: BTreeMap<u32, HubAccount>,
    /// Codex accounts, numbered on their own (`codex.rs`).
    #[serde(default)]
    pub codex: BTreeMap<u32, crate::codex::Account>,
}

pub struct HubConfig {
    pub dir: PathBuf,
    pub claude: PathBuf,
    pub listen: SocketAddr,
    /// The login key's file; None when a deployment has turned the key off and signs in only with Fleetlayer.
    pub login_file: Option<PathBuf>,
    /// "Sign in with Fleetlayer": the sign-in service, this hub's client there, and the hub's own address.
    pub signin: Option<Signin>,
    pub trusted_proxies: Vec<IpAddr>,
    /// Shown under the login box: where this deployment keeps its login key (never the key or its file's path).
    pub login_hint: Option<String>,
    pub heartbeat: Option<Heartbeat>,
    /// The nodes the hub sends to: the only ones whose Codex readings it takes.
    pub targets: Vec<String>,
    /// Which Codex accounts each target may have (`codex_accounts`); a target not named may have none.
    pub codex_accounts: BTreeMap<String, Vec<u32>>,
    /// The Codex binary, for the hub's own ChatGPT sign-ins (`chatgpt.rs`).
    pub codex: String,
}

/// The hub as a client of Fleetlayer's sign-in service (`docs/plugins/signin.md`). Who may open the hub is the
/// policy's `sign_in` on `service:hub` (by default the tenant's admins), checked by the sign-in service before it
/// hands the hub anything.
#[derive(Debug, Clone)]
pub struct Signin {
    pub issuer: String,
    /// The hub's client ID there (default `hub`).
    pub client: String,
    pub secret: String,
    /// The hub's own address (`https://hub.example.com`): it comes back to `<base>/_/auth/callback`.
    pub base_url: String,
}

/// A heartbeat the hub pushes after each round (Gatus external-endpoint style: `?success=true|false&error=…`, with a
/// bearer token), so a hub that's up but no longer polling or publishing alerts.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Heartbeat {
    pub url: String,
    pub token_file: PathBuf,
}

enum Input {
    Pipe(tokio::process::ChildStdin),
    Pty(Box<dyn Write + Send>),
}

/// Stops a running flow: the flag for loops that check it, the notify for tasks that wait on the program.
#[derive(Default)]
struct Cancel {
    flag: std::sync::atomic::AtomicBool,
    notify: tokio::sync::Notify,
}

impl Cancel {
    fn cancel(&self) {
        self.flag.store(true, std::sync::atomic::Ordering::SeqCst);
        self.notify.notify_one();
    }

    fn is_cancelled(&self) -> bool {
        self.flag.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// What the last poll learned about an account, for the page: its usage and why it needs signing in again.
#[derive(Clone, Default)]
struct Polled {
    usage: Option<crate::coordinator::model::Reading>,
    sign_in_needed: Option<String>,
}

struct Flow {
    kind: &'static str,
    slot: u32,
    started: Instant,
    cancel: Arc<Cancel>,
    /// Claude Code's latest message when the latest code went in: only a newer one is about that code.
    message_at_paste: Option<String>,
    /// The sign-in URL once the program printed it.
    url: Arc<std::sync::Mutex<Option<String>>>,
    /// What it printed, the newest 64 KB (in memory only), for its latest message.
    output: Arc<std::sync::Mutex<String>>,
    input: Option<Input>,
    pasted: bool,
    /// `running`, `done`, or `failed: …`.
    state: Arc<std::sync::Mutex<String>>,
}

impl Flow {
    fn is_running(&self) -> bool {
        *self.state.lock().unwrap() == "running"
    }

    /// Stops it if it's still running: the program is killed and the flow says `cancelled`.
    fn stop(&self) {
        let mut state = self.state.lock().unwrap();
        if *state == "running" {
            *state = "cancelled".into();
            self.cancel.cancel();
        }
    }

    /// The flow for the page. `stage` is where it is: `starting` (no link yet), `link` (waiting for the code),
    /// `checking` (a code went in), `done`, `failed` or `cancelled`. `message` is what Claude Code said about the
    /// latest code: a failure's reason, or, while a sign-in still runs, why it's waiting for the code again (a code
    /// cut short).
    fn json(&self, id: &str) -> Value {
        let state = self.state.lock().unwrap().clone();
        let url = self.url.lock().unwrap().clone();
        let running = state == "running";
        // A failure's reason; else only after a code went in, and only a newer message than the one on screen then
        // (before, the latest line is the welcome text). A setup token's screen redraws as it works, so only its
        // failure says anything.
        let message = if let Some(why) = state.strip_prefix("failed: ") {
            Some(why.to_string())
        } else if !self.pasted || (running && self.kind != "sign_in") {
            None
        } else {
            latest_message(&self.output.lock().unwrap()).filter(|m| Some(m) != self.message_at_paste.as_ref())
        };
        let stage = match state.as_str() {
            "running" if url.is_none() => "starting",
            // A sign-in that said something about the code is waiting for it again.
            "running" if !self.pasted || message.is_some() => "link",
            "running" => "checking",
            "done" => "done",
            "cancelled" => "cancelled",
            _ => "failed",
        };
        json!({"id": id, "kind": self.kind, "slot": self.slot, "url": url, "state": state, "stage": stage,
            "message": message, "seconds": self.started.elapsed().as_secs()})
    }
}

pub struct Hub {
    cfg: HubConfig,
    store: Mutex<Store>,
    flows: Mutex<HashMap<String, Flow>>,
    /// Each session, and the person when it came through Fleetlayer (so signing out ends that sign-in too, and a
    /// back-channel logout from the sign-in service ends it here).
    sessions: Mutex<HashMap<String, (Instant, Option<fleetlayer_oidc::Person>)>>,
    failures: Mutex<HashMap<IpAddr, VecDeque<Instant>>>,
    polled: Mutex<HashMap<u32, Polled>>,
    /// When each account's profile (its plan's tier, its organization) was last asked, so a plan change shows within
    /// [`PROFILE_EVERY`].
    profiled: Mutex<HashMap<u32, Instant>>,
    /// Whether the overflow account is in use now (every other account spent), as last decided.
    overflow_released: Mutex<bool>,
    login: Option<String>,
    oidc: Option<fleetlayer_oidc::Oidc>,
    /// The latest `codex.account` and `codex.token_health` reading of each node, by node name.
    codex_seen: Mutex<BTreeMap<String, Value>>,
    codex_health: Mutex<BTreeMap<String, Value>>,
    /// Targets that left whose empty Codex bundle access control refused for a day, and when the hub gave up.
    codex_given_up: Mutex<BTreeMap<String, Timestamp>>,
    /// ChatGPT sign-ins started on the page, by their ID (`hub/chatgpt.rs`).
    chatgpt_logins: Mutex<HashMap<String, chatgpt::Signin>>,
}

fn new_id() -> String {
    let mut b = [0u8; 24];
    getrandom_fill(&mut b);
    hex::encode(b)
}

fn getrandom_fill(buf: &mut [u8]) {
    // /dev/urandom on Linux and macOS.
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let _ = f.read_exact(buf);
    }
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(tmp, path)
}

/// Remove terminal escape sequences, for reading what a terminal program printed.
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('[') => {
                chars.next();
                let mut param = String::new();
                for d in chars.by_ref() {
                    if d.is_ascii_alphabetic() || d == '~' {
                        // A terminal UI moves the cursor right instead of printing spaces.
                        if d == 'C' {
                            let n = param.parse::<usize>().unwrap_or(1).min(200);
                            out.extend(std::iter::repeat_n(' ', n));
                        }
                        break;
                    }
                    param.push(d);
                }
            }
            Some(']') => {
                chars.next();
                while let Some(d) = chars.next() {
                    if d == '\u{7}' {
                        break;
                    }
                    if d == '\u{1b}' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {
                chars.next();
            }
        }
    }
    out
}

/// The sign-in URL in what a program printed.
pub fn find_url(text: &str) -> Option<String> {
    // In the raw text: a terminal link (OSC 8) carries the URL inside an escape sequence.
    let i = text.find("https://claude.ai/oauth/authorize")?;
    let url: String = text[i..].chars().take_while(|c| !c.is_whitespace() && !c.is_control()).collect();
    Some(url)
}

const OUTPUT_LIMIT: usize = 64 * 1024;

fn append(output: &std::sync::Mutex<String>, text: &str) -> String {
    let mut o = output.lock().unwrap();
    o.push_str(text);
    if o.len() > OUTPUT_LIMIT {
        let mut cut = o.len() - OUTPUT_LIMIT;
        while !o.is_char_boundary(cut) {
            cut += 1;
        }
        o.drain(..cut);
    }
    o.clone()
}

/// Claude Code's latest message in what it printed (a rejected code, an error), without the URL, the prompt or a
/// terminal box's borders.
pub fn latest_message(text: &str) -> Option<String> {
    let clean = strip_ansi(text);
    clean
        .lines()
        .map(|l| {
            let l = l.trim_matches(|c: char| c.is_whitespace() || "│╭╮╰╯─".contains(c));
            l.rsplit_once("Paste code here if prompted >").map_or(l, |(_, rest)| rest).trim().to_string()
        })
        .rfind(|l| {
            // The input box echoes the pasted code masked, with its last characters shown: never a message.
            let masked = l.chars().filter(|c| *c == '*').count() * 2 > l.chars().count();
            !l.is_empty()
                && !masked
                && !l.contains("https://")
                && !l.starts_with("Paste code here")
                && !l.contains("sk-ant-")
        })
}

/// A setup token in the screen `claude setup-token` drew (read through a terminal emulator 200 columns wide, so the
/// token sits whole on one line). It ends at the first character that can't be in a token: never joined to the line
/// under it, which once glued "Store this token securely" onto every token. None until the whole token is on screen.
pub fn find_token(text: &str) -> Option<String> {
    let clean = strip_ansi(text);
    let i = clean.find(TOKEN_PREFIX)?;
    let rest = &clean[i..];
    let tok: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    // Followed by something that isn't part of it (the end of the line), and long enough to be whole.
    let ended = rest.len() > tok.len();
    (ended && plausible_token(&tok)).then_some(tok)
}

const TOKEN_PREFIX: &str = "sk-ant-oat01-";

/// The shape of a setup token: the prefix and 80 to 200 URL-safe characters (108 in all as of Claude Code 2.1.332).
pub fn plausible_token(t: &str) -> bool {
    t.strip_prefix(TOKEN_PREFIX).is_some_and(|rest| {
        (80..=200).contains(&rest.len()) && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    })
}

/// The client's address: from `X-Forwarded-For` only when the connection comes from a trusted proxy (the right-most
/// address that isn't one), else the connection's own.
pub fn client_ip(peer: IpAddr, headers: &HeaderMap, trusted: &[IpAddr]) -> IpAddr {
    if !trusted.contains(&peer) {
        return peer;
    }
    let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) else { return peer };
    xff.split(',')
        .rev()
        .filter_map(|s| s.trim().parse::<IpAddr>().ok())
        .find(|ip| !trusted.contains(ip))
        .unwrap_or(peer)
}

/// Who a sign-in is, from the profile.
struct Who {
    email: String,
    uuid: Option<String>,
    expires: Option<Timestamp>,
    tier: Option<String>,
    org: Option<String>,
}

const MESSAGES_URL: &str = "https://api.anthropic.com/v1/messages";

/// The organization a setup token belongs to: the `anthropic-organization-id` header of one tiny request made with it
/// alone (on an error answer too: the header comes with any authenticated answer). None when it couldn't be read.
async fn token_org(token: &str) -> Option<String> {
    let res = reqwest::Client::new()
        .post(MESSAGES_URL)
        .bearer_auth(token)
        .header("anthropic-beta", "oauth-2025-04-20")
        .header("anthropic-version", "2023-06-01")
        .json(&json!({"model": "claude-haiku-4-5", "max_tokens": 1, "messages": [{"role": "user", "content": "hi"}]}))
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .ok()?;
    org_header(res.headers())
}

fn org_header(h: &HeaderMap) -> Option<String> {
    h.get("anthropic-organization-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(String::from)
}

/// Why a setup token can't be kept for this account: it answered for another organization than the account's sign-in.
/// None when they match or either isn't known.
pub fn wrong_account(expected: Option<&str>, token: Option<&str>, email: Option<&str>) -> Option<String> {
    let (expected, token) = (expected?, token?);
    (expected != token).then(|| {
        let who = email.map_or("this account".to_string(), |e| e.to_string());
        format!(
            "That token is for a different Claude account. Sign in to claude.ai as {who} in your browser, then make the \
            token again."
        )
    })
}

fn days_since(t: Timestamp) -> i64 {
    now().duration_since(t).as_secs() / 86_400
}

/// A clock pinned by `demo`, so its page shows the same dates and days left on every run (for screenshots).
/// In tests it holds for the thread that set it only (each `#[tokio::test]` runs on a thread of its own), so the demo's
/// test never moves the clock under the crate's other tests.
#[cfg(not(test))]
static FROZEN: std::sync::OnceLock<Timestamp> = std::sync::OnceLock::new();
#[cfg(test)]
thread_local! {
    static FROZEN: std::cell::Cell<Option<Timestamp>> = const { std::cell::Cell::new(None) };
}

pub fn freeze(at: Timestamp) {
    #[cfg(not(test))]
    let _ = FROZEN.set(at);
    #[cfg(test)]
    FROZEN.with(|f| f.set(Some(at)));
}

#[cfg(not(test))]
fn frozen() -> Option<Timestamp> {
    FROZEN.get().copied()
}

#[cfg(test)]
fn frozen() -> Option<Timestamp> {
    FROZEN.with(|f| f.get())
}

/// The time the page's dates and days left are counted from: now, or the demo's pinned moment.
fn now() -> Timestamp {
    frozen().unwrap_or_else(Timestamp::now)
}

#[path = "hub_demo.rs"]
pub mod demo;

/// How often each signed-in account's profile is asked again for its plan's tier and its organization.
const PROFILE_EVERY: Duration = Duration::from_secs(15 * 60);

/// An account's plan tier and organization as its profile says now. True when either changed.
fn refresh_profile(a: &mut HubAccount, who: &Who) -> bool {
    let mut changed = false;
    if who.tier.is_some() && who.tier != a.tier {
        a.tier = who.tier.clone();
        changed = true;
    }
    if who.org.is_some() && who.org != a.org_id {
        a.org_id = who.org.clone();
        changed = true;
    }
    changed
}

impl Hub {
    pub fn open(cfg: HubConfig) -> anyhow::Result<Arc<Hub>> {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(cfg.dir.join("home/.claude/accounts"))?;
        std::fs::set_permissions(&cfg.dir, std::fs::Permissions::from_mode(0o700))?;
        let login = match &cfg.login_file {
            Some(f) => {
                let login = std::fs::read_to_string(f)
                    .map_err(|e| anyhow::anyhow!("reading the login file {}: {e}", f.display()))?
                    .trim()
                    .to_string();
                anyhow::ensure!(login.len() >= 32, "the hub's login value must be at least 32 characters");
                Some(login)
            }
            None => None,
        };
        let oidc = match &cfg.signin {
            Some(s) => Some(fleetlayer_oidc::Oidc::new(&s.issuer, &s.client, &s.secret, &s.base_url)?),
            None => None,
        };
        anyhow::ensure!(login.is_some() || oidc.is_some(), "the hub needs a login_file, signin, or both");
        let store: Store = match std::fs::read(cfg.dir.join("hub.json")) {
            Ok(b) => serde_json::from_slice(&b)?,
            Err(_) => Store::default(),
        };
        if !cfg.dir.join("tokens.json").exists() {
            write_private(&cfg.dir.join("tokens.json"), b"[]")?;
        }
        Ok(Arc::new(Hub {
            cfg,
            store: Mutex::new(store),
            flows: Mutex::default(),
            sessions: Mutex::default(),
            failures: Mutex::default(),
            polled: Mutex::default(),
            profiled: Mutex::default(),
            overflow_released: Mutex::default(),
            login,
            oidc,
            codex_seen: Mutex::default(),
            codex_health: Mutex::default(),
            codex_given_up: Mutex::default(),
            chatgpt_logins: Mutex::default(),
        }))
    }

    pub fn tokens_file(&self) -> PathBuf {
        self.cfg.dir.join("tokens.json")
    }

    /// What target `node`'s Codex bundle holds now (`codex::for_node`): its own account when it opted in, nothing
    /// when it didn't, None while it hasn't said (then nothing is sent).
    pub async fn codex_for(&self, node: &str) -> Option<Vec<crate::codex::Delivered>> {
        let said = self.codex_seen.lock().await.get(node).cloned();
        // Only what the hub's config allows it: a target not named in `codex_accounts` gets no Codex sign-in at all.
        let allowed = self.cfg.codex_accounts.get(node).cloned().unwrap_or_default();
        let store = self.store.lock().await;
        crate::codex::for_node(&store.codex, &allowed, said.as_ref(), Timestamp::now())
    }

    pub fn targets(&self) -> &[String] {
        &self.cfg.targets
    }

    /// A target that left, which access control wouldn't let the hub send its empty Codex bundle for a day: it keeps
    /// the hub's sign-in until it's signed out there by hand. Said in the heartbeat for a week.
    pub async fn codex_gave_up(&self, target: &str) {
        self.codex_given_up.lock().await.insert(target.to_string(), Timestamp::now());
    }

    /// Which targets the hub has sent a Codex bundle (so one that leaves the targets is sent an empty one).
    pub fn codex_targets_file(&self) -> PathBuf {
        self.cfg.dir.join("codex-targets.json")
    }

    /// A Codex account from the page: its kind, the pasted secret (checked, never echoed), a name for it and, for an
    /// access token, how many days it was made for. Answers its number: the lowest free one.
    pub async fn add_codex(
        &self,
        kind: crate::codex::Kind,
        secret: &str,
        label: Option<String>,
        days: Option<i64>,
    ) -> Result<u32, String> {
        let secret = crate::codex::check_secret(kind, secret)?;
        if days.is_some_and(|d| !(1..=3650).contains(&d)) {
            return Err("Give the days it's valid for as a number from 1 to 3650, or leave it empty.".into());
        }
        let label = label.map(|l| l.trim().chars().take(80).collect::<String>()).filter(|l| !l.is_empty());
        let now = Timestamp::now();
        let mut store = self.store.lock().await;
        if store.codex.values().any(|a| a.secret == secret) {
            return Err("That one is already here.".into());
        }
        let number = (1..).find(|n| !store.codex.contains_key(n)).unwrap_or(1);
        let expires_at = days.map(|d| now + SignedDuration::from_hours(24 * d));
        store
            .codex
            .insert(number, crate::codex::Account { kind, secret, label, added_at: now, expires_at, chatgpt: None });
        let snapshot = store.clone();
        drop(store);
        self.save(&snapshot).await.map_err(|e| e.to_string())?;
        tracing::info!(number, kind = kind.title(), "Codex account added");
        Ok(number)
    }

    /// Removes a Codex account: every machine that used it signs it out on the next publish (an access token itself is
    /// revoked at chatgpt.com, an API key at platform.openai.com; a ChatGPT sign-in here). False when there was none.
    pub async fn delete_codex(&self, number: u32) -> anyhow::Result<bool> {
        let mut store = self.store.lock().await;
        let Some(gone) = store.codex.remove(&number) else {
            return Ok(false);
        };
        let snapshot = store.clone();
        drop(store);
        self.save(&snapshot).await?;
        tracing::info!(number, "Codex account removed");
        // A ChatGPT sign-in is signed out at OpenAI too, which ends the tokens the machines hold.
        if let Some(held) = gone.chatgpt {
            crate::chatgpt::forget(&self.cfg.codex, &self.cfg.dir, &held.home).await;
        }
        Ok(true)
    }

    /// A `codex.account` or `codex.token_health` reading from one of the hub's targets (any other node's is ignored).
    pub async fn take_codex_reading(&self, r: &ext::Reading) {
        let Some(node) = r.node.clone() else { return };
        if !self.cfg.targets.contains(&node) {
            return;
        }
        let map = match r.kind.as_str() {
            crate::codex::ACCOUNT_KIND => &self.codex_seen,
            crate::codex::HEALTH_KIND => &self.codex_health,
            _ => return,
        };
        let mut data = r.data.clone();
        data["at"] = json!(r.at);
        map.lock().await.insert(node, data);
    }

    fn slot_path(&self, slot: u32) -> PathBuf {
        self.cfg.dir.join("home/.claude/accounts").join(slot.to_string())
    }

    /// The environment for a `claude` run against a slot: nothing of the hub's own Claude settings, the hub's home.
    fn env(&self, slot: Option<&Path>) -> Vec<(String, String)> {
        let mut env =
            crate::coordinator::deps::with_home(crate::coordinator::deps::clean_env(), &self.cfg.dir.join("home"));
        if let Some(s) = slot {
            env.extend(crate::claude::slot_env(&s.display().to_string()));
        }
        env
    }

    async fn save(&self, store: &Store) -> anyhow::Result<()> {
        write_private(&self.cfg.dir.join("hub.json"), &serde_json::to_vec_pretty(store)?)?;
        // The tokens bundle: every account with a setup token and a known account UUID, but never a token found to be
        // another account's (machines would use the wrong account under this one's number).
        let tokens: Vec<Value> = store
            .accounts
            .iter()
            .filter(|(_, a)| wrong_account(a.org_id.as_deref(), a.token_org_id.as_deref(), None).is_none())
            .filter_map(|(slot, a)| {
                let (token, at, uuid, email) = (a.token.as_ref()?, a.token_at?, a.account_uuid.as_ref()?, a.email.as_ref()?);
                let expires = at + SignedDuration::from_hours(24 * TOKEN_LIFETIME_DAYS);
                Some(json!({"slot": slot, "accountUuid": uuid, "email": email, "expiresAt": expires.to_string(), "token": token}))
            })
            .collect();
        write_private(&self.tokens_file(), serde_json::to_string_pretty(&tokens)?.as_bytes())?;
        Ok(())
    }

    /// Who a slot is signed in as, with its account UUID (from the profile endpoint) and the sign-in's expiry.
    async fn identify(&self, slot: u32) -> Option<Who> {
        use crate::coordinator::core::{Deps, Stored};
        let logger = crate::coordinator::deps::Logger::new(self.cfg.dir.join("hub.log"));
        let deps = crate::coordinator::deps::RealDeps::new(
            self.cfg.dir.join("home"),
            self.cfg.claude.clone(),
            self.cfg.dir.join("coordinator-state.json"),
            logger,
        );
        let path = self.slot_path(slot).display().to_string();
        let Stored::Present(Some(cred)) = deps.read_stored(&path).await else { return None };
        let who =
            crate::coordinator::model::identity_from_profile(deps.fetch_profile(&cred.access_token).await.as_ref())?;
        let expires = cred.refresh_token_expires_at.and_then(|ms| Timestamp::from_millisecond(ms).ok());
        Some(Who { email: who.email?, uuid: who.account_uuid, expires, tier: who.tier, org: who.org_id })
    }

    // ------------------------------------------------------------ flows

    /// Before a new flow for an account: stop the one already running for it (two programs signing the same account
    /// in would race), and forget finished flows nobody has looked at for a while.
    async fn begin(&self, slot: u32) {
        let mut flows = self.flows.lock().await;
        for f in flows.values().filter(|f| f.slot == slot) {
            f.stop();
        }
        flows.retain(|_, f| f.is_running() || f.started.elapsed() < FLOW_TIMEOUT + Duration::from_secs(60));
    }

    /// Stops a flow (its program is killed). False when there's no such flow; a finished flow stays as it ended.
    pub async fn cancel_flow(&self, id: &str) -> bool {
        let flows = self.flows.lock().await;
        let Some(f) = flows.get(id) else { return false };
        f.stop();
        true
    }

    async fn start_sign_in(self: &Arc<Self>, slot: u32) -> anyhow::Result<String> {
        self.begin(slot).await;
        let path = self.slot_path(slot);
        std::fs::create_dir_all(&path)?;
        let mut child = tokio::process::Command::new(&self.cfg.claude)
            .args(["auth", "login", "--claudeai"])
            .env_clear()
            .envs(self.env(Some(&path)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| anyhow::anyhow!("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| anyhow::anyhow!("no stdout"))?;
        let stderr = child.stderr.take().ok_or_else(|| anyhow::anyhow!("no stderr"))?;
        let id = new_id();
        let url = Arc::new(std::sync::Mutex::new(None));
        let output = Arc::new(std::sync::Mutex::new(String::new()));
        let state = Arc::new(std::sync::Mutex::new("running".to_string()));
        let cancel = Arc::new(Cancel::default());
        for stream in [Box::new(stdout) as Box<dyn tokio::io::AsyncRead + Send + Unpin>, Box::new(stderr)] {
            let (url, output) = (url.clone(), output.clone());
            tokio::spawn(async move {
                // Not line by line: the prompt and a rejected code's message share a line that ends only later.
                let mut r = BufReader::new(stream);
                let mut buf = vec![0u8; 4096];
                while let Ok(n) = tokio::io::AsyncReadExt::read(&mut r, &mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let o = append(&output, &String::from_utf8_lossy(&buf[..n]));
                    let mut u = url.lock().unwrap();
                    if u.is_none() {
                        *u = find_url(&o);
                    }
                }
            });
        }
        {
            let (hub, state, output, cancel) = (self.clone(), state.clone(), output.clone(), cancel.clone());
            tokio::spawn(async move {
                let result = tokio::select! {
                    r = tokio::time::timeout(FLOW_TIMEOUT, child.wait()) => Some(r),
                    _ = cancel.notify.notified() => None,
                };
                // Cancelled: stop the program; the flow already says so.
                let Some(result) = result else {
                    let _ = child.kill().await;
                    return;
                };
                if cancel.is_cancelled() {
                    return;
                }
                let ok = matches!(result, Ok(Ok(s)) if s.success());
                if !ok {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    let why = latest_message(&output.lock().unwrap())
                        .unwrap_or_else(|| "the sign-in didn't finish (wrong or expired code, or it timed out)".into());
                    *state.lock().unwrap() = format!("failed: {why}");
                    return;
                }
                match hub.identify(slot).await {
                    Some(Who { email, uuid, expires, tier, org }) => {
                        let mut store = hub.store.lock().await;
                        let a = store.accounts.entry(slot).or_default();
                        a.email = Some(email.clone());
                        if uuid.is_some() {
                            a.account_uuid = uuid;
                        }
                        a.signed_in_at = Some(Timestamp::now());
                        a.sign_in_expires_at = expires;
                        if tier.is_some() {
                            a.tier = tier;
                        }
                        if org.is_some() {
                            a.org_id = org;
                        }
                        let snapshot = store.clone();
                        drop(store);
                        let _ = hub.save(&snapshot).await;
                        // Whatever the last poll found wrong with the old sign-in, this one replaces it.
                        if let Some(p) = hub.polled.lock().await.get_mut(&slot) {
                            p.sign_in_needed = None;
                        }
                        tracing::info!(slot, email = %email, "signed in");
                        *state.lock().unwrap() = "done".into();
                    }
                    None => *state.lock().unwrap() = "failed: signed in, but the account couldn't be read".into(),
                }
            });
        }
        self.flows.lock().await.insert(
            id.clone(),
            Flow {
                kind: "sign_in",
                slot,
                started: Instant::now(),
                cancel,
                message_at_paste: None,
                url,
                output,
                input: Some(Input::Pipe(stdin)),
                pasted: false,
                state,
            },
        );
        Ok(id)
    }

    async fn start_setup_token(self: &Arc<Self>, slot: u32) -> anyhow::Result<String> {
        self.begin(slot).await;
        use portable_pty::{CommandBuilder, PtySize, native_pty_system};
        let pty = native_pty_system();
        let pair = pty.openpty(PtySize { rows: 50, cols: 200, pixel_width: 0, pixel_height: 0 })?;
        let id = new_id();
        // A throwaway config directory: setup-token signs in only to print the token. Its own per flow: a stopped
        // flow removes its folder after a new one for the same account has started.
        let scratch = self.cfg.dir.join(format!("setup-{slot}-{}", &id[..12]));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch)?;
        let mut cmd = CommandBuilder::new(&self.cfg.claude);
        cmd.arg("setup-token");
        cmd.env_clear();
        for (k, v) in self.env(None) {
            cmd.env(k, v);
        }
        cmd.env("CLAUDE_CONFIG_DIR", &scratch);
        cmd.env("TERM", "xterm");
        let mut child = pair.slave.spawn_command(cmd)?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader()?;
        let writer = pair.master.take_writer()?;
        let url = Arc::new(std::sync::Mutex::new(None));
        let output = Arc::new(std::sync::Mutex::new(String::new()));
        let state = Arc::new(std::sync::Mutex::new("running".to_string()));
        let cancel = Arc::new(Cancel::default());
        {
            let (url, output) = (url.clone(), output.clone());
            std::thread::spawn(move || {
                // The screen as a person would see it (a terminal UI positions text with escape codes), for its
                // messages and the token; the raw bytes for the URL, which a terminal link carries in an escape code.
                let size = |n: u16| std::num::NonZeroU16::new(n).unwrap_or(std::num::NonZeroU16::MIN);
                let mut screen = vt100::Parser::new(size(50), size(200), 0);
                let mut raw = String::new();
                let mut buf = [0u8; 4096];
                while let Ok(n) = reader.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    screen.process(&buf[..n]);
                    *output.lock().unwrap() = screen.screen().contents();
                    let mut u = url.lock().unwrap();
                    if u.is_none() {
                        raw.push_str(&String::from_utf8_lossy(&buf[..n]));
                        *u = find_url(&raw);
                        if raw.len() > OUTPUT_LIMIT {
                            raw.clear();
                        }
                    }
                }
            });
        }
        {
            let (hub, state, output, cancel) = (self.clone(), state.clone(), output.clone(), cancel.clone());
            let master = pair.master;
            tokio::spawn(async move {
                let started = Instant::now();
                loop {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    if cancel.is_cancelled() {
                        break;
                    }
                    let token = find_token(&output.lock().unwrap());
                    if let Some(token) = token {
                        // Kept and sent only once it works: one small request with the token alone.
                        *state.lock().unwrap() = "running".into();
                        let checked = crate::health::Claude { bin: hub.cfg.claude.display().to_string() }
                            .check_token(&token)
                            .await;
                        // An account out of usage still answers with its limit, which means Claude took the token:
                        // keep it, or a token can't be replaced until the account's limit resets.
                        let why = checked.error.clone().unwrap_or_default();
                        if !checked.ok && crate::health::usage_limit(&why) {
                            tracing::info!(slot, "the setup token works; its account is at its usage limit ({why})");
                        } else if !checked.ok {
                            tracing::warn!(slot, "the setup token Claude Code printed doesn't work: {why}");
                            *state.lock().unwrap() =
                                format!("failed: the token Claude Code printed doesn't work ({why}). Start again.");
                            break;
                        }
                        if cancel.is_cancelled() {
                            break;
                        }
                        // Whose token it is: the one the person's browser was signed in to claude.ai as, which may not
                        // be this account. Refused when its organization isn't the account's.
                        let token_org = token_org(&token).await;
                        let (expected, email) = {
                            let store = hub.store.lock().await;
                            let a = store.accounts.get(&slot);
                            (a.and_then(|a| a.org_id.clone()), a.and_then(|a| a.email.clone()))
                        };
                        if let Some(why) = wrong_account(expected.as_deref(), token_org.as_deref(), email.as_deref()) {
                            tracing::warn!(slot, "the setup token is for a different account");
                            *state.lock().unwrap() = format!("failed: {why}");
                            break;
                        }
                        if token_org.is_none() {
                            tracing::warn!(slot, "couldn't read which account the setup token is for");
                        }
                        if cancel.is_cancelled() {
                            break;
                        }
                        let mut store = hub.store.lock().await;
                        let a = store.accounts.entry(slot).or_default();
                        a.token = Some(token);
                        a.token_at = Some(Timestamp::now());
                        a.token_org_id = token_org;
                        let snapshot = store.clone();
                        drop(store);
                        let _ = hub.save(&snapshot).await;
                        tracing::info!(slot, "setup token made");
                        *state.lock().unwrap() = "done".into();
                        break;
                    }
                    let retry = latest_message(&output.lock().unwrap())
                        .is_some_and(|m| m.replace(' ', "").to_lowercase().contains("pressentertoretry"));
                    if retry {
                        *state.lock().unwrap() =
                            "failed: that code wasn't accepted (incomplete, expired or already used). \
                            Start again for a new link."
                                .into();
                        break;
                    }
                    if let Ok(Some(_)) = child.try_wait() {
                        let why = latest_message(&output.lock().unwrap())
                            .unwrap_or_else(|| "setup-token ended without a token (wrong or expired code?)".into());
                        *state.lock().unwrap() = format!("failed: {why}");
                        break;
                    }
                    if started.elapsed() > FLOW_TIMEOUT {
                        let _ = child.kill();
                        *state.lock().unwrap() = "failed: timed out".into();
                        break;
                    }
                }
                let _ = child.kill();
                drop(master);
                let _ = std::fs::remove_dir_all(&scratch);
            });
        }
        self.flows.lock().await.insert(
            id.clone(),
            Flow {
                kind: "setup_token",
                slot,
                started: Instant::now(),
                cancel,
                message_at_paste: None,
                url,
                output,
                input: Some(Input::Pty(writer)),
                pasted: false,
                state,
            },
        );
        Ok(id)
    }

    async fn paste(&self, id: &str, code: &str) -> anyhow::Result<()> {
        let code = code.trim();
        anyhow::ensure!(!code.is_empty() && code.len() < 4096 && !code.contains(['\n', '\r']), "that isn't a code");
        let mut flows = self.flows.lock().await;
        let f = flows.get_mut(id).ok_or_else(|| anyhow::anyhow!("no such sign-in"))?;
        match f.input.take() {
            Some(Input::Pipe(mut stdin)) => {
                stdin.write_all(format!("{code}\n").as_bytes()).await?;
                stdin.flush().await?;
                f.input = Some(Input::Pipe(stdin));
            }
            Some(Input::Pty(mut w)) => {
                // A terminal UI takes a burst of text as a paste and swallows an Enter inside it: send Enter on its
                // own, once the paste has landed.
                w.write_all(code.as_bytes())?;
                w.flush()?;
                tokio::time::sleep(Duration::from_millis(500)).await;
                w.write_all(b"\r")?;
                w.flush()?;
                f.input = Some(Input::Pty(w));
            }
            None => anyhow::bail!("this sign-in isn't waiting for a code"),
        }
        f.message_at_paste = latest_message(&f.output.lock().unwrap());
        f.pasted = true;
        Ok(())
    }

    async fn flow_json(&self, id: &str) -> Option<Value> {
        let flows = self.flows.lock().await;
        let f = flows.get(id)?;
        Some(f.json(id))
    }

    /// What the page shows: accounts (never their tokens), their dates and warnings, what the last poll found (usage,
    /// a sign-in it found no longer works), and the flows still running, so a reloaded page can pick them up.
    async fn state_json(&self) -> Value {
        let store = self.store.lock().await;
        let polled = self.polled.lock().await.clone();
        let accounts: Vec<Value> = store
            .accounts
            .iter()
            .map(|(slot, a)| {
                let signin_days = a.signed_in_at.map(days_since);
                let signin_left = a
                    .sign_in_expires_at
                    .map(|e| e.duration_since(now()).as_secs() / 86_400)
                    .or(signin_days.map(|d| SIGNIN_LIFETIME_DAYS - d));
                let token_left = a.token_at.map(|t| TOKEN_LIFETIME_DAYS - days_since(t));
                let signin_expires = a.sign_in_expires_at.or(a
                    .signed_in_at
                    .map(|t| t + SignedDuration::from_hours(24 * SIGNIN_LIFETIME_DAYS)));
                let token_expires = a.token_at.map(|t| t + SignedDuration::from_hours(24 * TOKEN_LIFETIME_DAYS));
                let p = polled.get(slot).cloned().unwrap_or_default();
                json!({"slot": slot, "email": a.email, "accountUuid": a.account_uuid, "tier": a.tier,
                    "signInExpiresAt": signin_expires, "tokenExpiresAt": token_expires,
                    "signInNeeded": p.sign_in_needed, "usage": p.usage,
                    "tokenWrongAccount": a.token.is_some() && wrong_account(a.org_id.as_deref(), a.token_org_id.as_deref(), None).is_some(),
                    // Not known to match: either organization unknown (never a reason to drop the token).
                    "tokenUnchecked": a.token.is_some() && (a.token_org_id.is_none() || a.org_id.is_none()),
                    "signedInAt": a.signed_in_at, "signInDaysLeft": signin_left,
                    "signInWarn": signin_days.is_some_and(|d| d >= SIGNIN_WARN_DAYS) || signin_left.is_some_and(|l| l <= SIGNIN_LIFETIME_DAYS - SIGNIN_WARN_DAYS),
                    "hasToken": a.token.is_some(), "tokenAt": a.token_at, "tokenDaysLeft": token_left,
                    "overflow": a.overflow,
                    "tokenWarn": token_left.is_some_and(|l| l <= TOKEN_WARN_DAYS_LEFT)})
            })
            .collect();
        let now = now();
        let seen = self.codex_seen.lock().await.clone();
        let health = self.codex_health.lock().await.clone();
        // Each machine the hub has heard from: whether it opted in, the account it's signed in with, its last check.
        let machines: Vec<Value> = seen
            .iter()
            .map(|(node, s)| {
                let h = health.get(node);
                let text = |v: &Value| v.as_str().map(crate::codex::clean);
                let allowed = self.cfg.codex_accounts.get(node).cloned().unwrap_or_default();
                let wants = s["account"].as_u64().and_then(|n| u32::try_from(n).ok());
                json!({"node": node, "optedIn": s["optedIn"], "managed": s["managed"], "number": s["number"],
                    "account": s["account"], "allowed": allowed,
                    "notAllowed": s["optedIn"] == true && wants.is_some_and(|w| !allowed.contains(&w)), "status": text(&s["status"]), "ok": h.map(|h| h["ok"].clone()),
                    "error": h.and_then(|h| text(&h["error"])), "at": s["at"]})
            })
            .collect();
        let codex: Vec<Value> = store
            .codex
            .iter()
            .map(|(n, a)| {
                let on: Vec<Value> = machines
                    .iter()
                    .filter(|m| m["managed"] == true && m["number"].as_u64() == Some(u64::from(*n)))
                    .cloned()
                    .collect();
                crate::codex::shown(*n, a, now, &on)
            })
            .collect();
        drop(store);
        let flows: Vec<Value> = self
            .flows
            .lock()
            .await
            .iter()
            .filter(|(_, f)| f.is_running())
            .map(|(id, f)| json!({"id": id, "kind": f.kind, "slot": f.slot}))
            .collect();
        let overflow_released = *self.overflow_released.lock().await;
        json!({"accounts": accounts, "flows": flows, "overflowReleased": overflow_released, "codex": codex,
            "codexMachines": machines})
    }

    /// The readings the hub publishes about its accounts: sign-in and setup-token ages, with warnings.
    #[cfg(test)]
    pub async fn readings(&self) -> Vec<Value> {
        self.readings_with(&HashMap::new()).await
    }

    /// The same, with why the last poll found an account needs signing in again (by account number).
    /// `claude.signin_age` also carries the account's number, the number it has on every machine, and whether it's
    /// signed in on the hub at all, so programs that list accounts (`fleetlayer-claude-accounts`) need nothing else.
    async fn readings_with(&self, sign_in_needed: &HashMap<u32, String>) -> Vec<Value> {
        let st = self.state_json().await;
        let now = Timestamp::now().to_string();
        let mut out = vec![];
        for a in st["accounts"].as_array().into_iter().flatten() {
            let Some(uuid) = a["accountUuid"].as_str() else { continue };
            let number = a["slot"].as_u64().map(|n| n as u32);
            let why = number.and_then(|n| sign_in_needed.get(&n));
            out.push(json!({"kind": "claude.signin_age", "key": uuid, "at": now, "data": {
                "email": a["email"], "daysLeft": a["signInDaysLeft"], "warn": a["signInWarn"],
                "number": number, "signedIn": !a["signedInAt"].is_null(), "signInNeeded": why, "tier": a["tier"],
                "overflow": a["overflow"] == true}}));
            if a["hasToken"] == true {
                out.push(json!({"kind": "claude.setup_token_age", "key": uuid, "at": now, "data": {
                    "email": a["email"], "daysLeft": a["tokenDaysLeft"], "warn": a["tokenWarn"]}}));
            }
        }
        out
    }

    /// Removes an account: signs its normal sign-in out (Claude Code revokes it), deletes its folder, and drops it
    /// from the tokens bundle, so every machine clears that slot on the next publish. The setup token itself can only
    /// be revoked on claude.ai. False when there was no such account.
    pub async fn delete(&self, slot: u32) -> anyhow::Result<bool> {
        use crate::coordinator::core::Deps;
        let mut store = self.store.lock().await;
        if store.accounts.remove(&slot).is_none() {
            return Ok(false);
        }
        let snapshot = store.clone();
        drop(store);
        {
            let mut flows = self.flows.lock().await;
            for f in flows.values().filter(|f| f.slot == slot) {
                f.stop();
            }
            flows.retain(|_, f| f.slot != slot);
        }
        self.polled.lock().await.remove(&slot);
        let path = self.slot_path(slot);
        if path.exists() {
            self.deps().sign_out(&path.display().to_string()).await;
            std::fs::remove_dir_all(&path)?;
        }
        self.save(&snapshot).await?;
        tracing::info!(slot, "account removed");
        Ok(true)
    }

    // ------------------------------------------------------------ polling

    fn deps(&self) -> crate::coordinator::deps::RealDeps {
        crate::coordinator::deps::RealDeps::new(
            self.cfg.dir.join("home"),
            self.cfg.claude.clone(),
            self.cfg.dir.join("coordinator-state.json"),
            crate::coordinator::deps::Logger::new(self.cfg.dir.join("hub.log")),
        )
    }

    /// One round: each signed-in account's usage (refreshing an expired access token through Claude Code first), as
    /// `claude.usage` readings with source `poll`, plus the sign-in and setup-token ages. Answers the readings and
    /// what went wrong, if anything did.
    pub async fn poll(&self) -> (Vec<ext::Reading>, Vec<String>) {
        use crate::coordinator::core::{Deps, Stored, UsageAnswer};
        let deps = self.deps();
        let accounts: Vec<(u32, HubAccount)> =
            self.store.lock().await.accounts.iter().map(|(k, v)| (*k, v.clone())).collect();
        let mut readings = vec![];
        let mut problems = vec![];
        let mut sign_in_needed = HashMap::new();
        let mut usage = HashMap::new();
        for (slot, a) in accounts {
            let (Some(uuid), Some(_)) = (a.account_uuid.clone(), a.signed_in_at) else { continue };
            let path = self.slot_path(slot).display().to_string();
            let now = Timestamp::now().as_millisecond();
            let mut cred = match deps.read_stored(&path).await {
                Stored::Present(Some(c)) => c,
                _ => {
                    problems.push(format!("account {slot}: no sign-in stored"));
                    sign_in_needed.insert(slot, "no sign-in stored".to_string());
                    continue;
                }
            };
            if cred.expires_at <= now + 60_000 {
                if !deps.refresh_token(&path).await {
                    problems.push(format!("account {slot}: the sign-in couldn't be refreshed; sign it in again"));
                    sign_in_needed.insert(slot, "the sign-in couldn't be refreshed".to_string());
                    continue;
                }
                match deps.read_stored(&path).await {
                    Stored::Present(Some(c)) => cred = c,
                    _ => continue,
                }
            }
            match deps.fetch_usage(&cred.access_token).await {
                UsageAnswer::Ok(body) => {
                    if let Some(r) = crate::coordinator::model::reading_from_usage(&body, now) {
                        usage.insert(slot, r.clone());
                        let mut data = serde_json::to_value(&r).unwrap_or_default();
                        data["source"] = json!("poll");
                        // Extra usage (an overflow account's spend), passed on as Claude answers it.
                        if let Some(x) = body.get("extra_usage").filter(|v| !v.is_null()) {
                            data["extraUsage"] = x.clone();
                        }
                        readings.push(ext::Reading {
                            kind: crate::coordinator::USAGE_KIND.into(),
                            key: uuid,
                            at: Timestamp::now(),
                            node: None,
                            data,
                        });
                    }
                }
                UsageAnswer::Rejected => {
                    problems.push(format!("account {slot}: the usage endpoint refused the sign-in; sign it in again"));
                    sign_in_needed.insert(slot, "the usage endpoint refused the sign-in".to_string());
                }
                UsageAnswer::Failed { status, .. } => {
                    problems.push(format!("account {slot}: the usage endpoint answered {status}"))
                }
            }
        }
        // Each signed-in account's plan and organization, from its profile every PROFILE_EVERY: a plan changed (an
        // upgrade) shows within that on the hub's page, its readings, the phone and the rotator.
        let due: Vec<u32> = {
            let store = self.store.lock().await;
            let profiled = self.profiled.lock().await;
            store
                .accounts
                .iter()
                .filter(|(slot, a)| {
                    a.signed_in_at.is_some()
                        && !sign_in_needed.contains_key(*slot)
                        && profiled.get(slot).is_none_or(|at| at.elapsed() >= PROFILE_EVERY)
                })
                .map(|(slot, _)| *slot)
                .collect()
        };
        for slot in due {
            // Noted before asking: an account whose profile can't be read isn't asked again every poll.
            self.profiled.lock().await.insert(slot, Instant::now());
            let Some(who) = self.identify(slot).await else { continue };
            let mut store = self.store.lock().await;
            let Some(a) = store.accounts.get_mut(&slot) else { continue };
            if !refresh_profile(a, &who) {
                continue;
            }
            tracing::info!(slot, tier = ?a.tier, "account {slot}'s plan or organization changed");
            let snapshot = store.clone();
            drop(store);
            let _ = self.save(&snapshot).await;
        }
        // Tokens made before the hub checked whose they are (or whose check couldn't be read): once each.
        let unchecked: Vec<(u32, String)> = self
            .store
            .lock()
            .await
            .accounts
            .iter()
            .filter(|(_, a)| a.token_org_id.is_none())
            .filter_map(|(slot, a)| Some((*slot, a.token.clone()?)))
            .collect();
        for (slot, a) in self.store.lock().await.accounts.iter() {
            if a.token.is_some() && wrong_account(a.org_id.as_deref(), a.token_org_id.as_deref(), None).is_some() {
                problems.push(format!("account {slot}: its setup token is for a different Claude account"));
            }
        }
        for (slot, token) in unchecked {
            let Some(org) = token_org(&token).await else { continue };
            let mut store = self.store.lock().await;
            let Some(a) = store.accounts.get_mut(&slot) else { continue };
            if a.token.as_deref() != Some(token.as_str()) {
                continue;
            }
            a.token_org_id = Some(org);
            let snapshot = store.clone();
            drop(store);
            let _ = self.save(&snapshot).await;
        }
        {
            let mut polled = self.polled.lock().await;
            polled.clear();
            for (slot, r) in usage {
                polled.entry(slot).or_default().usage = Some(r);
            }
            for (slot, why) in &sign_in_needed {
                polled.entry(*slot).or_default().sign_in_needed = Some(why.clone());
            }
        }
        for v in self.readings_with(&sign_in_needed).await {
            if let Ok(r) = serde_json::from_value::<ext::Reading>(v) {
                readings.push(r);
            }
        }
        readings.push(self.overflow_reading().await);
        // Codex: an expired account, or a machine the hub signed in whose check fails, fails the beat.
        let store = self.store.lock().await.clone();
        let seen = self.codex_seen.lock().await.clone();
        let health = self.codex_health.lock().await.clone();
        problems.extend(crate::codex::problems(&store.codex, &seen, &health, Timestamp::now()));
        let mut given_up = self.codex_given_up.lock().await;
        given_up.retain(|_, at| Timestamp::now().duration_since(*at) < SignedDuration::from_hours(24 * 7));
        for target in given_up.keys() {
            problems.push(format!(
                "{target} left the hub's targets, but access control refused its empty Codex bundle for a day: it \
                 may still be signed in with the hub's credential (run codex logout there)"
            ));
        }
        drop(given_up);
        (readings, problems)
    }

    /// The fleet's one overflow decision, from this hub's polls (`overflow.rs`): `claude.overflow` keyed `fleet`,
    /// `{account, email, released}`, with no account when none is nominated.
    async fn overflow_reading(&self) -> ext::Reading {
        let store = self.store.lock().await;
        let polled = self.polled.lock().await;
        let now = Timestamp::now().as_millisecond();
        let chosen = store.accounts.iter().find(|(_, a)| a.overflow && a.signed_in_at.is_some());
        let data = match chosen {
            Some((slot, a)) => {
                let others: Vec<Option<&crate::coordinator::model::Reading>> = store
                    .accounts
                    .iter()
                    .filter(|(s, o)| *s != slot && o.signed_in_at.is_some())
                    .map(|(s, _)| polled.get(s).and_then(|p| p.usage.as_ref()))
                    .collect();
                let mut was = self.overflow_released.lock().await;
                let now_released = crate::overflow::released(&others, *was, now);
                if now_released != *was {
                    tracing::info!(released = now_released, "the overflow account changed");
                }
                *was = now_released;
                json!({"account": a.account_uuid, "email": a.email, "released": now_released})
            }
            None => {
                *self.overflow_released.lock().await = false;
                json!({"account": null, "released": false})
            }
        };
        ext::Reading { kind: crate::overflow::KIND.into(), key: "fleet".into(), at: Timestamp::now(), node: None, data }
    }

    /// Nominate `slot` as the overflow account (`on`), or no account; one at a time. False when there's no such
    /// account.
    pub async fn set_overflow(&self, slot: u32, on: bool) -> anyhow::Result<bool> {
        let mut store = self.store.lock().await;
        if !store.accounts.contains_key(&slot) {
            return Ok(false);
        }
        for (s, a) in store.accounts.iter_mut() {
            a.overflow = on && *s == slot;
        }
        let snapshot = store.clone();
        drop(store);
        self.save(&snapshot).await?;
        Ok(true)
    }

    pub async fn beat(&self, problems: &[String]) {
        let Some(hb) = &self.cfg.heartbeat else { return };
        let Ok(token) = std::fs::read_to_string(&hb.token_file) else {
            tracing::warn!("reading the heartbeat token {}", hb.token_file.display());
            return;
        };
        let mut url =
            format!("{}{}success={}", hb.url, if hb.url.contains('?') { '&' } else { '?' }, problems.is_empty());
        if !problems.is_empty() {
            url.push_str("&error=");
            url.push_str(&form_urlencoded::byte_serialize(problems.join("; ").as_bytes()).collect::<String>());
        }
        let res =
            reqwest::Client::new().post(&url).bearer_auth(token.trim()).timeout(Duration::from_secs(20)).send().await;
        if let Err(e) = res.and_then(|r| r.error_for_status()) {
            tracing::warn!("the heartbeat: {e}");
        }
    }

    // ------------------------------------------------------------ login

    async fn locked_out(&self, ip: IpAddr) -> bool {
        let mut f = self.failures.lock().await;
        let q = f.entry(ip).or_default();
        while q.front().is_some_and(|t| t.elapsed() > LOCKOUT) {
            q.pop_front();
        }
        q.len() >= LOCKOUT_FAILURES
    }

    async fn failed(&self, ip: IpAddr) {
        self.failures.lock().await.entry(ip).or_default().push_back(Instant::now());
    }

    fn check_login(&self, given: &str) -> bool {
        let Some(login) = &self.login else { return false };
        // Compare hashes, so the comparison's time doesn't depend on where the values differ.
        let a = Sha256::digest(given.trim().as_bytes());
        let b = Sha256::digest(login.as_bytes());
        a.iter().zip(b.iter()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
    }

    async fn authed(&self, headers: &HeaderMap) -> bool {
        let Some(cookie) = headers.get(header::COOKIE).and_then(|v| v.to_str().ok()) else { return false };
        let Some(sid) = cookie.split(';').find_map(|c| c.trim().strip_prefix("hub_session=")) else { return false };
        let mut sessions = self.sessions.lock().await;
        sessions.retain(|_, (t, _)| t.elapsed() < Duration::from_secs(SESSION_HOURS as u64 * 3600));
        sessions.contains_key(sid)
    }
}

// ------------------------------------------------------------ web

type Ctx = State<Arc<Hub>>;

pub fn router(hub: Arc<Hub>) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/login", get(login_page).post(login))
        .route("/logout", post(logout))
        .route("/_/auth/start", get(signin_start))
        .route("/_/auth/callback", get(signin_callback))
        .route("/_/signed-out", get(signed_out))
        .route("/_/auth/backchannel-logout", post(backchannel_logout))
        .route("/", get(page))
        .route("/api/state", get(api_state))
        .route("/api/accounts", post(api_add))
        .route("/api/accounts/{slot}", axum::routing::delete(api_delete))
        .route("/api/accounts/{slot}/sign-in", post(api_sign_in))
        .route("/api/accounts/{slot}/setup-token", post(api_setup_token))
        .route("/api/accounts/{slot}/overflow", post(api_overflow))
        .route("/api/codex", post(api_codex_add))
        .route("/api/codex/{number}", axum::routing::delete(api_codex_delete))
        .route("/api/codex/chatgpt", post(chatgpt::api_start))
        .route("/api/codex/chatgpt/{id}", get(chatgpt::api_status))
        .route("/api/flows/{id}", get(api_flow).delete(api_cancel))
        .route("/api/flows/{id}/code", post(api_code))
        .route("/assets/{name}", get(asset))
        .layer(axum::middleware::map_response(security_headers))
        .layer(axum::middleware::from_fn(fleetlayer_web::style_errors))
        .with_state(hub)
}

/// The page's own files, built into the binary: no CDN, nothing fetched at runtime.
const ASSETS: &[(&str, &str, &str)] = &[
    // Fleetlayer's faces first (web/fonts.css, at /_/fonts/, which style_errors serves), then the hub's look.
    (
        "hub.css",
        "text/css; charset=utf-8",
        concat!(include_str!("../../../web/fonts.css"), include_str!("../web/hub.css")),
    ),
    ("app.js", "text/javascript; charset=utf-8", include_str!("../web/app.js")),
    ("icon.svg", "image/svg+xml", include_str!("../web/icon.svg")),
];

async fn asset(UrlPath(name): UrlPath<String>) -> Response {
    match ASSETS.iter().find(|(n, _, _)| *n == name) {
        Some((_, kind, body)) => {
            ([(header::CONTENT_TYPE, *kind), (header::CACHE_CONTROL, "no-cache")], *body).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Scripts and styles only from the hub itself, plus the inline styles of Fleetlayer's shared pages (the first
/// paint's background, the sign-in hop), allowed by their hashes.
static CSP: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!(
        "default-src 'none'; script-src 'self'; style-src 'self' {}; img-src 'self'; font-src 'self'; \
        connect-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
        *fleetlayer_web::STYLE_SRC
    )
});

/// On every answer: scripts and styles only from the hub itself (inline only by hash), no framing, no referrer to the
/// sign-in page it links to, and nothing cached but its own files.
async fn security_headers(mut res: Response) -> Response {
    let h = res.headers_mut();
    let set = |h: &mut HeaderMap, k: &'static str, v: &'static str| {
        h.insert(header::HeaderName::from_static(k), header::HeaderValue::from_static(v));
    };
    h.insert(header::CONTENT_SECURITY_POLICY, header::HeaderValue::from_str(&CSP).expect("a header value"));
    set(h, "x-frame-options", "DENY");
    set(h, "referrer-policy", "no-referrer");
    set(h, "x-content-type-options", "nosniff");
    if !h.contains_key(header::CACHE_CONTROL) {
        set(h, "cache-control", "no-store");
    }
    res
}

/// Serve the web page; `listening` is called with the bound address (the real port when `listen` asked for port 0).
pub async fn serve(hub: Arc<Hub>, listening: impl FnOnce(SocketAddr)) -> anyhow::Result<()> {
    let listener = bind(hub.cfg.listen, BIND_WAIT).await?;
    let bound = listener.local_addr()?;
    tracing::info!(listen = %bound, "hub web UI listening");
    listening(bound);
    axum::serve(listener, router(hub).into_make_service_with_connect_info::<SocketAddr>()).await?;
    Ok(())
}

/// How long the hub waits for its address to be free: a hub restarted or moved here may start before the process that
/// had the port has let go of it (sc-8923: a move gave up after 90 s with the hub never announcing its page).
const BIND_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Listen on `addr`, trying again while it's in use, for up to `wait`.
pub async fn bind(addr: SocketAddr, wait: std::time::Duration) -> std::io::Result<tokio::net::TcpListener> {
    let until = tokio::time::Instant::now() + wait;
    let mut said = false;
    loop {
        match tokio::net::TcpListener::bind(addr).await {
            Ok(l) => return Ok(l),
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && tokio::time::Instant::now() < until => {
                if !said {
                    tracing::warn!(%addr, "the hub's address is in use: trying again for {}s", wait.as_secs());
                    said = true;
                }
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            Err(e) => return Err(e),
        }
    }
}

async fn healthz(State(hub): Ctx) -> impl IntoResponse {
    match std::fs::metadata(&hub.cfg.dir) {
        Ok(_) => (StatusCode::OK, "ok"),
        Err(_) => (StatusCode::SERVICE_UNAVAILABLE, "can't read its state"),
    }
}

const LOGIN_HTML: &str = include_str!("../web/login.html");

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn login_html(hub: &Hub, msg: &str) -> Html<String> {
    let hint =
        hub.cfg.login_hint.as_deref().map_or(String::new(), |h| format!(r#"<p class="login-hint">{}</p>"#, esc(h)));
    let msg = if msg.is_empty() {
        String::new()
    } else {
        format!(r#"<p class="field-error" id="login-error" role="alert">{}</p>"#, esc(msg))
    };
    let invalid = if msg.is_empty() { "" } else { r#" aria-invalid="true" aria-describedby="login-error""# };
    let signin = if hub.oidc.is_some() {
        r#"<a class="btn btn-primary btn-block" href="/_/auth/start">Sign in with Fleetlayer</a>"#
    } else {
        ""
    };
    let form = if hub.login.is_some() {
        format!(
            r#"<form class="login-card" method="post" action="/login">
    <label class="label" for="login">Login key</label>
    <input class="input mono" type="password" id="login" name="login" autocomplete="current-password"{autofocus} required spellcheck="false"{invalid}>
    {msg}
    <button class="btn {kind} btn-block" type="submit">Open hub</button>
  </form>"#,
            autofocus = if hub.oidc.is_some() { "" } else { " autofocus" },
            kind = if hub.oidc.is_some() { "btn-secondary" } else { "btn-primary" },
        )
    } else {
        msg
    };
    let hint = if hub.login.is_some() { hint } else { String::new() };
    Html(
        LOGIN_HTML
            .replace("{head_style}", fleetlayer_web::HEAD_STYLE)
            .replace("{signin}", signin)
            .replace("{form}", &form)
            .replace("{hint}", &hint),
    )
}

async fn login_page(State(hub): Ctx) -> Html<String> {
    login_html(&hub, "")
}

#[derive(Deserialize)]
struct LoginForm {
    login: String,
}

async fn login(
    State(hub): Ctx,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(f): Form<LoginForm>,
) -> Response {
    let ip = client_ip(peer.ip(), &headers, &hub.cfg.trusted_proxies);
    if hub.locked_out(ip).await {
        return (StatusCode::TOO_MANY_REQUESTS, login_html(&hub, "Too many tries: wait 15 minutes.")).into_response();
    }
    if !hub.check_login(&f.login) {
        hub.failed(ip).await;
        tracing::warn!(%ip, "a failed hub login");
        return (StatusCode::UNAUTHORIZED, login_html(&hub, "That isn't the hub's login key.")).into_response();
    }
    let cookie = hub.start_session(None).await;
    ([(header::SET_COOKIE, cookie)], Redirect::to("/")).into_response()
}

impl Hub {
    /// A new session, and its cookie.
    async fn start_session(&self, person: Option<fleetlayer_oidc::Person>) -> String {
        let sid = new_id();
        self.sessions.lock().await.insert(sid.clone(), (Instant::now(), person));
        format!("hub_session={sid}; HttpOnly; Secure; SameSite=Strict; Path=/; Max-Age={}", SESSION_HOURS * 3600)
    }
}

/// The browser's half of a Fleetlayer sign-in: SameSite=Lax, since the issuer's redirect back is a cross-site
/// navigation, and only for the callback's path.
fn oidc_cookie(state: &str, max_age: u32) -> String {
    format!("hub_oidc={state}; HttpOnly; Secure; SameSite=Lax; Path=/_/auth; Max-Age={max_age}")
}

/// Off to the sign-in service, which checks `sign_in` on `service:hub` before it sends anyone back.
async fn signin_start(State(hub): Ctx) -> Response {
    let Some(oidc) = &hub.oidc else { return Redirect::to("/login").into_response() };
    match oidc.start("/").await {
        Ok((url, state)) => ([(header::SET_COOKIE, oidc_cookie(&state, 600))], Redirect::to(&url)).into_response(),
        Err(e) => {
            tracing::warn!("starting a Fleetlayer sign-in: {e:#}");
            (StatusCode::BAD_GATEWAY, login_html(&hub, "Fleetlayer's sign-in can't be reached right now."))
                .into_response()
        }
    }
}

#[derive(Deserialize)]
struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

async fn signin_callback(State(hub): Ctx, headers: HeaderMap, Query(q): Query<CallbackQuery>) -> Response {
    let Some(oidc) = &hub.oidc else { return Redirect::to("/login").into_response() };
    if q.error.is_some() {
        return (StatusCode::FORBIDDEN, login_html(&hub, "Fleetlayer didn't sign you in to the hub.")).into_response();
    }
    let (Some(code), Some(state)) = (q.code.as_deref(), q.state.as_deref()) else {
        return (StatusCode::BAD_REQUEST, login_html(&hub, "That sign-in link isn't complete. Sign in again."))
            .into_response();
    };
    let bound = headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|c| c.split(';').find_map(|c| c.trim().strip_prefix("hub_oidc=").map(str::to_string)));
    match oidc.finish(code, state, bound.as_deref()).await {
        Ok((person, _)) => {
            tracing::info!(who = %person.sub, handle = ?person.handle, tenant = %person.tenant, "signed in to the hub through Fleetlayer");
            let session = hub.start_session(Some(person)).await;
            // A page, not a redirect: the session cookie is SameSite=Strict (fleetlayer_web::continue_page).
            let mut res =
                Html(fleetlayer_web::continue_page("/", fleetlayer_web::Hop::SignIn, "AI auth hub")).into_response();
            let h = res.headers_mut();
            h.append(header::SET_COOKIE, session.parse().expect("a cookie"));
            h.append(header::SET_COOKIE, oidc_cookie("", 0).parse().expect("a cookie"));
            res
        }
        Err(e) => {
            tracing::warn!("a Fleetlayer sign-in to the hub failed: {e:#}");
            (StatusCode::FORBIDDEN, login_html(&hub, "Signing in didn't work. Sign in again.")).into_response()
        }
    }
}

#[derive(Deserialize)]
struct BackchannelForm {
    logout_token: Option<String>,
}

/// OpenID Connect back-channel logout: the sign-in service says someone signed out there, so their hub sessions end
/// too. A token that doesn't check out is refused and ends nothing.
async fn backchannel_logout(State(hub): Ctx, Form(f): Form<BackchannelForm>) -> Response {
    let no_store = [(header::CACHE_CONTROL, "no-store")];
    let Some(oidc) = &hub.oidc else { return (StatusCode::NOT_FOUND, no_store).into_response() };
    let Some(token) = f.logout_token else { return (StatusCode::BAD_REQUEST, no_store).into_response() };
    match oidc.verify_logout(&token).await {
        Ok(out) => {
            let mut sessions = hub.sessions.lock().await;
            let before = sessions.len();
            sessions.retain(|_, (_, p)| !p.as_ref().is_some_and(|p| out.ends(p)));
            tracing::info!(ended = before - sessions.len(), "signed out by the sign-in service");
            (StatusCode::OK, no_store).into_response()
        }
        Err(e) => {
            tracing::warn!("a back-channel logout was refused: {e:#}");
            (StatusCode::BAD_REQUEST, no_store).into_response()
        }
    }
}

async fn signed_out(State(hub): Ctx) -> Html<String> {
    login_html(&hub, "You're signed out.")
}

async fn logout(State(hub): Ctx, headers: HeaderMap) -> Response {
    if let Some(sid) = headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|c| c.split(';').find_map(|c| c.trim().strip_prefix("hub_session=").map(str::to_string)))
    {
        let ended = hub.sessions.lock().await.remove(&sid);
        // Signed in through Fleetlayer: sign out there too. A page, not a redirect (the form's `form-action 'self'`).
        if ended.is_some_and(|(_, p)| p.is_some())
            && let Some(oidc) = &hub.oidc
            && let Some(url) = oidc.logout_url().await
        {
            return (
                [(header::SET_COOKIE, "hub_session=; HttpOnly; Secure; SameSite=Strict; Path=/; Max-Age=0")],
                Html(fleetlayer_web::continue_page(&url, fleetlayer_web::Hop::SignOut, "AI auth hub")),
            )
                .into_response();
        }
    }
    (
        [(header::SET_COOKIE, "hub_session=; HttpOnly; Secure; SameSite=Strict; Path=/; Max-Age=0")],
        Redirect::to("/login"),
    )
        .into_response()
}

async fn page(State(hub): Ctx, headers: HeaderMap) -> Response {
    if !hub.authed(&headers).await {
        return Redirect::to("/login").into_response();
    }
    Html(PAGE_HTML.replace("{head_style}", fleetlayer_web::HEAD_STYLE)).into_response()
}

macro_rules! guard {
    ($hub:expr, $headers:expr) => {
        if !$hub.authed(&$headers).await {
            return (StatusCode::UNAUTHORIZED, Json(json!({"error": "sign in to the hub first"}))).into_response();
        }
    };
}

async fn api_state(State(hub): Ctx, headers: HeaderMap) -> Response {
    guard!(hub, headers);
    Json(hub.state_json().await).into_response()
}

async fn api_add(State(hub): Ctx, headers: HeaderMap) -> Response {
    guard!(hub, headers);
    let mut store = hub.store.lock().await;
    // The lowest free number: the hub's numbers are the account numbers on every machine (1 is each machine's
    // default sign-in).
    let slot = (1..).find(|n| !store.accounts.contains_key(n)).unwrap_or(1);
    store.accounts.insert(slot, HubAccount::default());
    let snapshot = store.clone();
    drop(store);
    let _ = hub.save(&snapshot).await;
    Json(json!({"slot": slot})).into_response()
}

async fn api_sign_in(State(hub): Ctx, headers: HeaderMap, UrlPath(slot): UrlPath<u32>) -> Response {
    guard!(hub, headers);
    if !hub.store.lock().await.accounts.contains_key(&slot) {
        return (StatusCode::NOT_FOUND, Json(json!({"error": "no such account"}))).into_response();
    }
    match hub.start_sign_in(slot).await {
        Ok(id) => Json(json!({"id": id})).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

async fn api_setup_token(State(hub): Ctx, headers: HeaderMap, UrlPath(slot): UrlPath<u32>) -> Response {
    guard!(hub, headers);
    if !hub.store.lock().await.accounts.contains_key(&slot) {
        return (StatusCode::NOT_FOUND, Json(json!({"error": "no such account"}))).into_response();
    }
    match hub.start_setup_token(slot).await {
        Ok(id) => Json(json!({"id": id})).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

#[derive(Deserialize)]
struct OverflowBody {
    on: bool,
}

/// The person nominates an account as the overflow account (it spends extra usage), or takes it back.
async fn api_overflow(
    State(hub): Ctx,
    headers: HeaderMap,
    UrlPath(slot): UrlPath<u32>,
    Json(b): Json<OverflowBody>,
) -> Response {
    guard!(hub, headers);
    match hub.set_overflow(slot, b.on).await {
        Ok(true) => Json(json!({"ok": true})).into_response(),
        Ok(false) => (StatusCode::NOT_FOUND, Json(json!({"error": "no such account"}))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

async fn api_delete(State(hub): Ctx, headers: HeaderMap, UrlPath(slot): UrlPath<u32>) -> Response {
    guard!(hub, headers);
    match hub.delete(slot).await {
        Ok(true) => Json(json!({"ok": true})).into_response(),
        Ok(false) => (StatusCode::NOT_FOUND, Json(json!({"error": "no such account"}))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

async fn api_flow(State(hub): Ctx, headers: HeaderMap, UrlPath(id): UrlPath<String>) -> Response {
    guard!(hub, headers);
    match hub.flow_json(&id).await {
        Some(v) => Json(v).into_response(),
        None => (StatusCode::NOT_FOUND, Json(json!({"error": "no such sign-in"}))).into_response(),
    }
}

async fn api_cancel(State(hub): Ctx, headers: HeaderMap, UrlPath(id): UrlPath<String>) -> Response {
    guard!(hub, headers);
    if !hub.cancel_flow(&id).await {
        return (StatusCode::NOT_FOUND, Json(json!({"error": "no such sign-in"}))).into_response();
    }
    match hub.flow_json(&id).await {
        Some(v) => Json(v).into_response(),
        None => Json(json!({"ok": true})).into_response(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CodexBody {
    kind: crate::codex::Kind,
    secret: String,
    #[serde(default)]
    label: Option<String>,
    /// For an access token: the days it was made for.
    #[serde(default)]
    days: Option<i64>,
}

async fn api_codex_add(State(hub): Ctx, headers: HeaderMap, Json(b): Json<CodexBody>) -> Response {
    guard!(hub, headers);
    match hub.add_codex(b.kind, &b.secret, b.label, b.days).await {
        Ok(number) => Json(json!({"number": number})).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
    }
}

async fn api_codex_delete(State(hub): Ctx, headers: HeaderMap, UrlPath(number): UrlPath<u32>) -> Response {
    guard!(hub, headers);
    match hub.delete_codex(number).await {
        Ok(true) => Json(json!({"ok": true})).into_response(),
        Ok(false) => (StatusCode::NOT_FOUND, Json(json!({"error": "no such Codex account"}))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

#[derive(Deserialize)]
struct CodeBody {
    code: String,
}

async fn api_code(
    State(hub): Ctx,
    headers: HeaderMap,
    UrlPath(id): UrlPath<String>,
    Json(b): Json<CodeBody>,
) -> Response {
    guard!(hub, headers);
    match hub.paste(&id, &b.code).await {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

const PAGE_HTML: &str = include_str!("../web/app.html");

/// ChatGPT sign-ins for Codex: signing in from the page, renewing, and what the page and heartbeat say of them.
mod chatgpt;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_hub_waits_for_its_address_to_be_free() {
        let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = held.local_addr().unwrap();
        let freed = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(800)).await;
            drop(held);
        });
        let l = bind(addr, std::time::Duration::from_secs(10)).await.expect("bound once it was free");
        assert_eq!(l.local_addr().unwrap(), addr);
        freed.await.unwrap();
        // Still taken at the end of the wait: the error, not a hang.
        let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let e = bind(held.local_addr().unwrap(), std::time::Duration::from_millis(600)).await.unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::AddrInUse);
    }

    /// A plan changed since sign-in (an upgrade) replaces the stored tier; nothing changed, or nothing known, leaves
    /// it.
    #[test]
    fn a_changed_plan_replaces_the_stored_tier() {
        let mut a =
            HubAccount { tier: Some("default_claude_max_5x".into()), org_id: Some("o1".into()), ..Default::default() };
        let who = |tier: Option<&str>, org: Option<&str>| Who {
            email: "n@example.com".into(),
            uuid: None,
            expires: None,
            tier: tier.map(str::to_string),
            org: org.map(str::to_string),
        };
        assert!(!refresh_profile(&mut a, &who(Some("default_claude_max_5x"), Some("o1"))));
        assert!(!refresh_profile(&mut a, &who(None, None)), "an answer without them changes nothing");
        assert!(refresh_profile(&mut a, &who(Some("default_claude_max_20x"), Some("o1"))));
        assert_eq!(a.tier.as_deref(), Some("default_claude_max_20x"));
    }

    #[test]
    fn urls_and_tokens_are_found_in_terminal_output() {
        let out = "Opening browser…\nIf the browser didn't open, visit:\n\u{1b}]8;;https://claude.ai/oauth/authorize?abc123\u{7}x\nPaste code here if prompted > ";
        assert_eq!(find_url(out).as_deref(), Some("https://claude.ai/oauth/authorize?abc123"));
        // The screen setup-token draws: the token, then a blank line and "Store this token securely".
        let body = "A".repeat(60) + "-_" + &"b".repeat(33);
        let token = format!("sk-ant-oat01-{body}");
        let screen = format!(
            "Your OAuth token (valid for 1 year):\n\n{token}\n\nStore this token securely. You won't be able to see it again.\n"
        );
        assert_eq!(find_token(&screen).as_deref(), Some(token.as_str()), "the token alone, not the line under it");
        assert_eq!(find_token(&format!("{token}\nStore")).as_deref(), Some(token.as_str()));
        assert!(find_token(&token).is_none(), "not until something follows it: it may still be arriving");
        assert!(find_token("sk-ant-oat01-short\n").is_none());
        assert!(find_token("no token here").is_none());
        let rejected = "visit:\nhttps://claude.ai/oauth/authorize?x\nPaste code here if prompted > That doesn't look like the full code.\n";
        assert_eq!(latest_message(rejected).as_deref(), Some("That doesn't look like the full code."));
        let boxed = "\u{1b}[1m│ Couldn't log in: That code wasn't accepted. │\n╰────╯\n";
        assert_eq!(latest_message(boxed).as_deref(), Some("Couldn't log in: That code wasn't accepted."));
        assert_eq!(
            latest_message("Paste code here if prompted >\n│ ****************abc123 │\n"),
            None,
            "the masked code"
        );
        assert_eq!(strip_ansi("Press\u{1b}[1CEnter\u{1b}[2Cto"), "Press Enter  to");
    }

    #[test]
    fn the_client_address_comes_from_a_trusted_proxy_only() {
        let proxy: IpAddr = "10.20.7.11".parse().unwrap();
        let mut h = HeaderMap::new();
        h.insert("x-forwarded-for", "203.0.113.9, 10.20.7.11".parse().unwrap());
        assert_eq!(client_ip(proxy, &h, &[proxy]), "203.0.113.9".parse::<IpAddr>().unwrap());
        let other: IpAddr = "10.20.7.99".parse().unwrap();
        assert_eq!(client_ip(other, &h, &[proxy]), other, "an untrusted connection's header is ignored");
        assert_eq!(client_ip(proxy, &HeaderMap::new(), &[proxy]), proxy);
    }

    #[tokio::test]
    async fn the_login_locks_an_address_out_after_five_failures() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("login"), "x".repeat(40)).unwrap();
        let hub = Hub::open(HubConfig {
            dir: d.path().join("hub"),
            claude: "claude".into(),
            listen: "127.0.0.1:0".parse().unwrap(),
            login_file: Some(d.path().join("login")),
            signin: None,
            trusted_proxies: vec![],
            heartbeat: None,
            login_hint: None,
            targets: vec!["server".into(), "laptop".into()],
            codex_accounts: BTreeMap::from([("server".into(), vec![1, 2])]),
            codex: "codex".into(),
        })
        .unwrap();
        assert!(hub.check_login(&"x".repeat(40)));
        let page = login_html(&hub, "").0;
        assert!(!page.contains("login-hint"), "no hint unless configured");
        assert!(!page.contains(&"x".repeat(40)), "never the key");
        assert!(!hub.check_login("nope"));
        let ip: IpAddr = "192.0.2.1".parse().unwrap();
        for _ in 0..5 {
            assert!(!hub.locked_out(ip).await);
            hub.failed(ip).await;
        }
        assert!(hub.locked_out(ip).await);
        assert!(!hub.locked_out("192.0.2.2".parse().unwrap()).await);
    }

    #[tokio::test]
    async fn the_tokens_file_lists_accounts_with_a_token_and_never_the_page() {
        let d = tempfile::tempdir().unwrap();
        let hub = test_hub(d.path(), "claude".into());
        let mut s = Store::default();
        s.accounts.insert(
            2,
            HubAccount {
                email: Some("a@example.com".into()),
                account_uuid: Some("u2".into()),
                signed_in_at: Some(Timestamp::now()),
                token: Some("sk-ant-oat01-secret".into()),
                token_at: Some(Timestamp::now()),
                ..Default::default()
            },
        );
        s.accounts.insert(3, HubAccount { email: Some("b@example.com".into()), ..Default::default() });
        *hub.store.lock().await = s.clone();
        hub.save(&s).await.unwrap();
        let tokens: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(hub.tokens_file()).unwrap()).unwrap();
        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0]["slot"], 2);
        let page = hub.state_json().await.to_string();
        assert!(!page.contains("sk-ant"), "the page never carries a token");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(hub.tokens_file()).unwrap().permissions().mode() & 0o777, 0o600);
        let readings = hub.readings().await;
        assert_eq!(readings.len(), 2, "sign-in age and token age for the account with a UUID");
        let signin = readings.iter().find(|r| r["kind"] == "claude.signin_age").unwrap();
        assert!(signin["data"]["number"].as_u64().is_some(), "the account's number, for account lists");
        // A token whose account's organization isn't known stays in the bundle, shown as unchecked.
        {
            let mut st = hub.store.lock().await;
            st.accounts.get_mut(&2).unwrap().token_org_id = Some("org-b".into());
            let snap = st.clone();
            drop(st);
            hub.save(&snap).await.unwrap();
        }
        let tokens: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(hub.tokens_file()).unwrap()).unwrap();
        assert_eq!(tokens.len(), 1, "one side unknown: never dropped");
        assert_eq!(hub.state_json().await["accounts"][0]["tokenUnchecked"], true);
        // A token found to be another account's leaves the bundle.
        {
            let mut st = hub.store.lock().await;
            let a = st.accounts.get_mut(&2).unwrap();
            a.org_id = Some("org-a".into());
            a.token_org_id = Some("org-b".into());
            let snap = st.clone();
            drop(st);
            hub.save(&snap).await.unwrap();
        }
        let tokens: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(hub.tokens_file()).unwrap()).unwrap();
        assert!(tokens.is_empty(), "a token for the wrong account is never sent");
        assert_eq!(hub.state_json().await["accounts"][0]["tokenUnchecked"], false);
        assert_eq!(hub.state_json().await["accounts"][0]["tokenWrongAccount"], true);
        // Deleting account 2 drops it from the tokens file.
        assert!(hub.delete(2).await.unwrap());
        assert!(!hub.delete(2).await.unwrap());
        let tokens: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(hub.tokens_file()).unwrap()).unwrap();
        assert!(tokens.is_empty());
    }

    /// Codex accounts: added from the page with their secret checked, sent in their own bundle (0600) and never shown;
    /// the machines' readings say which uses which; an expired one leaves the bundle and fails the heartbeat.
    #[tokio::test]
    async fn codex_accounts_go_in_their_own_bundle_and_the_page_shows_which_machine_uses_each() {
        use crate::codex::Kind;
        let d = tempfile::tempdir().unwrap();
        let hub = test_hub(d.path(), "claude".into());
        let key = "sk-proj-abcdefghijklmnopqrstuvwxyz1234";
        assert_eq!(hub.add_codex(Kind::ApiKey, key, Some(" Work ".into()), None).await.unwrap(), 1);
        assert!(hub.add_codex(Kind::ApiKey, key, None, None).await.unwrap_err().contains("already"));
        assert!(hub.add_codex(Kind::AccessToken, key, None, Some(30)).await.is_err(), "a key isn't a token");
        let token = "eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiJhIn0.sig0123456789abcdefghijklmnop";
        assert_eq!(hub.add_codex(Kind::AccessToken, token, None, Some(30)).await.unwrap(), 2);
        // Nothing goes to a target that hasn't said whether it opted in.
        assert_eq!(hub.codex_for("server").await, None);
        let reading = |kind: &str, node: &str, data: Value| ext::Reading {
            kind: kind.into(),
            key: node.into(),
            at: Timestamp::now(),
            node: Some(node.into()),
            data,
        };
        let account = crate::codex::ACCOUNT_KIND;
        hub.take_codex_reading(&reading(
            account,
            "server",
            json!({"optedIn": true, "account": 2, "managed": true, "number": 2, "status": "Logged in"}),
        ))
        .await;
        hub.take_codex_reading(&reading(account, "laptop", json!({"optedIn": false, "managed": false}))).await;
        // A node that isn't a target is never heard: it can't fail the heartbeat or show on the page.
        hub.take_codex_reading(&reading(account, "agents", json!({"optedIn": true, "account": 1}))).await;
        hub.take_codex_reading(&reading(crate::codex::HEALTH_KIND, "agents", json!({"ok": false, "error": "made up"})))
            .await;
        // Each target gets only its own account; one that didn't opt in gets nothing at all.
        let server = hub.codex_for("server").await.unwrap();
        assert_eq!((server.len(), server[0].number, server[0].secret.as_str()), (1, 2, token));
        assert_eq!(hub.codex_for("laptop").await, Some(vec![]));
        assert_eq!(hub.codex_for("agents").await, None);
        // The laptop opts in and asks for account 2, which the hub allows only the server: it gets nothing.
        let laptop = |data: Value| reading(account, "laptop", data);
        hub.take_codex_reading(&laptop(json!({"optedIn": true, "account": 2, "managed": false}))).await;
        assert_eq!(hub.codex_for("laptop").await, Some(vec![]));
        // Not named in codex_accounts: no Codex sign-in at all, whatever it asks for, and the page says why.
        hub.take_codex_reading(&laptop(json!({"optedIn": true, "account": 1, "managed": false}))).await;
        assert_eq!(hub.codex_for("laptop").await, Some(vec![]), "nothing by default");
        let st = hub.state_json().await;
        let row = st["codexMachines"].as_array().unwrap().iter().find(|m| m["node"] == "laptop").unwrap().clone();
        assert_eq!(row["notAllowed"], true, "{row}");
        hub.take_codex_reading(&laptop(json!({"optedIn": false, "managed": false}))).await;
        hub.take_codex_reading(&reading(
            crate::codex::HEALTH_KIND,
            "server",
            json!({"ok": false, "error": "401 Unauthorized\n\u{1b}[31mx"}),
        ))
        .await;
        let st = hub.state_json().await;
        assert!(!st.to_string().contains(key) && !st.to_string().contains(token), "never a secret on the page");
        assert_eq!(st["codex"][1]["machines"][0]["node"], "server");
        assert_eq!(st["codex"][0]["machines"].as_array().unwrap().len(), 0);
        assert_eq!(st["codexMachines"].as_array().unwrap().len(), 2);
        assert!(!st["codexMachines"][1]["error"].as_str().unwrap().contains('\n'), "{st}");
        let (_, problems) = hub.poll().await;
        assert_eq!(problems.iter().filter(|p| p.contains("Codex")).count(), 1, "{problems:?}");
        assert!(problems.iter().any(|p| p.contains("server") && p.contains("401")), "{problems:?}");
        // Expired: it leaves the bundle, and the heartbeat says so.
        {
            let mut st = hub.store.lock().await;
            st.codex.get_mut(&2).unwrap().expires_at = Some(Timestamp::now() - SignedDuration::from_hours(1));
        }
        assert_eq!(hub.codex_for("server").await, Some(vec![]));
        let (_, problems) = hub.poll().await;
        assert!(problems.iter().any(|p| p.contains("account 2") && p.contains("expired")), "{problems:?}");
        assert!(hub.delete_codex(1).await.unwrap() && !hub.delete_codex(1).await.unwrap());
        let saved = std::fs::read_to_string(d.path().join("hub/hub.json")).unwrap();
        assert!(!saved.contains(key), "a deleted account's secret is gone from the hub's file");
    }

    async fn get(hub: &Arc<Hub>, uri: &str, cookie: Option<&str>) -> (StatusCode, Vec<String>, Option<String>, String) {
        use tower::ServiceExt;
        let mut req = axum::http::Request::builder().uri(uri);
        if let Some(c) = cookie {
            req = req.header(header::COOKIE, c);
        }
        let res = router(hub.clone()).oneshot(req.body(axum::body::Body::empty()).unwrap()).await.unwrap();
        let status = res.status();
        let cookies = res
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|v| v.to_str().unwrap().split(';').next().unwrap().to_string())
            .collect();
        let location = res.headers().get(header::LOCATION).map(|v| v.to_str().unwrap().to_string());
        let body = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
        (status, cookies, location, String::from_utf8_lossy(&body).to_string())
    }

    #[tokio::test]
    async fn signing_in_with_fleetlayer_opens_the_hub_and_signing_out_ends_it_there_too() {
        use fleetlayer_oidc::testing::{FakeIssuer, good, param};
        let f = FakeIssuer::start_for("hub").await;
        let d = tempfile::tempdir().unwrap();
        let signin = Signin {
            issuer: f.url.clone(),
            client: "hub".into(),
            secret: "s3cret".into(),
            base_url: "https://hub.example".into(),
        };
        // The login key turned off: Fleetlayer only.
        let hub = Hub::open(HubConfig {
            dir: d.path().join("hub"),
            claude: PathBuf::from("/bin/false"),
            listen: "127.0.0.1:0".parse().unwrap(),
            login_file: None,
            signin: Some(signin),
            trusted_proxies: vec![],
            heartbeat: None,
            login_hint: None,
            targets: vec!["server".into(), "laptop".into()],
            codex_accounts: BTreeMap::from([("server".into(), vec![1, 2])]),
            codex: "codex".into(),
        })
        .unwrap();
        let (_, _, _, page) = get(&hub, "/login", None).await;
        assert!(page.contains("Sign in with Fleetlayer"), "{page}");
        assert!(!page.contains("Login key"), "no key to type when it's turned off");

        let (status, cookies, to, _) = get(&hub, "/_/auth/start", None).await;
        assert!(status.is_redirection());
        let to = to.unwrap();
        assert_eq!(param(&to, "client_id"), "hub");
        assert_eq!(param(&to, "redirect_uri"), "https://hub.example/_/auth/callback");
        assert_eq!(param(&to, "code_challenge_method"), "S256");
        let state = param(&to, "state");
        assert_eq!(cookies[0], format!("hub_oidc={state}"));
        *f.token.lock().unwrap() = Some(good(&f, f.claims(&param(&to, "nonce"))));

        // Back from the sign-in service in another browser: refused.
        let cb = format!("/_/auth/callback?code=c&state={state}");
        let (status, _, _, _) = get(&hub, &cb, Some("hub_oidc=someone-else")).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        // A fresh sign-in, back in the same browser: a session, through a page (the Strict cookie).
        let (_, _, to, _) = get(&hub, "/_/auth/start", None).await;
        let to = to.unwrap();
        let state = param(&to, "state");
        *f.token.lock().unwrap() = Some(good(&f, f.claims(&param(&to, "nonce"))));
        let (status, cookies, _, body) =
            get(&hub, &format!("/_/auth/callback?code=c&state={state}"), Some(&format!("hub_oidc={state}"))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains("http-equiv=\"refresh\""));
        let session = cookies.iter().find(|c| c.starts_with("hub_session=")).unwrap().clone();
        let (status, _, _, _) = get(&hub, "/", Some(&session)).await;
        assert_eq!(status, StatusCode::OK, "the hub opens");
        assert!(!hub.check_login(""), "and no login key works");

        // Signing out ends the Fleetlayer sign-in too.
        use tower::ServiceExt;
        let req = axum::http::Request::builder()
            .method("POST")
            .uri("/logout")
            .header(header::COOKIE, &session)
            .body(axum::body::Body::empty())
            .unwrap();
        let res = router(hub.clone()).oneshot(req).await.unwrap();
        let body = String::from_utf8_lossy(&axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap()).to_string();
        assert!(body.contains(&format!("{}/logout", f.url)), "{body}");
        let (status, _, _, _) = get(&hub, "/", Some(&session)).await;
        assert!(status.is_redirection(), "the session is gone");

        // Signing out at the sign-in service (from another service, or everywhere) ends it here too.
        let (_, _, to, _) = get(&hub, "/_/auth/start", None).await;
        let to = to.unwrap();
        let state = param(&to, "state");
        let mut claims = f.claims(&param(&to, "nonce"));
        claims["sid"] = serde_json::json!("s2");
        *f.token.lock().unwrap() = Some(good(&f, claims));
        let (_, cookies, _, _) =
            get(&hub, &format!("/_/auth/callback?code=c&state={state}"), Some(&format!("hub_oidc={state}"))).await;
        let session = cookies.iter().find(|c| c.starts_with("hub_session=")).unwrap().clone();
        let backchannel = |token: String| {
            let req = axum::http::Request::builder()
                .method("POST")
                .uri("/_/auth/backchannel-logout")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(axum::body::Body::from(format!("logout_token={token}")))
                .unwrap();
            let r = router(hub.clone());
            async move { r.oneshot(req).await.unwrap().status() }
        };
        use fleetlayer_oidc::testing::{logout_claims, logout_token};
        let mut wrong = logout_claims(&f, "s2");
        wrong["aud"] = serde_json::json!("pages");
        assert_eq!(backchannel(logout_token(&f, wrong)).await, StatusCode::BAD_REQUEST);
        assert_eq!(get(&hub, "/", Some(&session)).await.0, StatusCode::OK, "a refused token ends nothing");
        assert_eq!(backchannel(logout_token(&f, logout_claims(&f, "s2"))).await, StatusCode::OK);
        assert!(get(&hub, "/", Some(&session)).await.0.is_redirection(), "signed out by the sign-in service");
    }

    #[tokio::test]
    async fn with_only_the_login_key_the_hub_works_as_before() {
        use tower::ServiceExt;
        let d = tempfile::tempdir().unwrap();
        let hub = test_hub(d.path(), PathBuf::from("/bin/false"));
        let (_, _, _, page) = get(&hub, "/login", None).await;
        assert!(page.contains("Login key") && page.contains("autofocus"), "{page}");
        assert!(!page.contains("Sign in with Fleetlayer"));
        let (_, _, to, _) = get(&hub, "/_/auth/start", None).await;
        assert_eq!(to.as_deref(), Some("/login"), "no Fleetlayer sign-in without signin");
        let mut req = axum::http::Request::builder()
            .method("POST")
            .uri("/login")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(axum::body::Body::from(format!("login={}", "z".repeat(40))))
            .unwrap();
        req.extensions_mut().insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
        let res = router(hub.clone()).oneshot(req).await.unwrap();
        assert!(res.status().is_redirection());
        let session =
            res.headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
        let (status, _, _, _) = get(&hub, "/", Some(&session)).await;
        assert_eq!(status, StatusCode::OK);
    }

    /// A hub with a login key, two targets, and Codex accounts 1 and 2 allowed on `server`.
    pub(super) fn test_hub(d: &Path, claude: PathBuf) -> Arc<Hub> {
        std::fs::write(d.join("login"), "z".repeat(40)).unwrap();
        Hub::open(HubConfig {
            dir: d.join("hub"),
            claude,
            listen: "127.0.0.1:0".parse().unwrap(),
            login_file: Some(d.join("login")),
            signin: None,
            trusted_proxies: vec![],
            heartbeat: None,
            login_hint: None,
            targets: vec!["server".into(), "laptop".into()],
            codex_accounts: BTreeMap::from([("server".into(), vec![1, 2])]),
            codex: "codex".into(),
        })
        .unwrap()
    }

    /// A stand-in for `claude auth login`: prints a sign-in URL, says a code without a `#` is cut short and waits
    /// for another, refuses any other code; writes its process ID so a test can see it stopped.
    fn fake_claude(d: &Path) -> PathBuf {
        let bin = d.join("claude");
        let src = d.join("claude.src");
        let script = format!(
            "#!/bin/sh\necho $$ > {pid}\necho 'Visit: https://claude.ai/oauth/authorize?fake=1'\n\
            printf 'Paste code here if prompted > '\nwhile read code; do\n  case \"$code\" in\n    \
            *'#'*) echo \"Couldn't log in: that code wasn't accepted.\"; exit 1;;\n    \
            *) printf \"That doesn't look like the full code.\\nPaste code here if prompted > \";;\n  esac\ndone\n",
            pid = d.join("pid").display()
        );
        std::fs::write(&src, script).unwrap();
        // Installed by a child process, as `codex::tests::fake_codex` is: a test thread forking while this process held
        // the file open for writing would leave that descriptor in its child, and running it fails with ETXTBSY.
        let ok = std::process::Command::new("install").arg("-m").arg("755").arg(&src).arg(&bin).status().unwrap();
        assert!(ok.success());
        bin
    }

    async fn flow_until(hub: &Hub, id: &str, stage: &str) -> Value {
        for _ in 0..100 {
            let f = hub.flow_json(id).await.unwrap();
            if f["stage"] == stage {
                return f;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the flow never reached {stage}: {}", hub.flow_json(id).await.unwrap());
    }

    fn alive(pid_file: &Path) -> bool {
        let pid = std::fs::read_to_string(pid_file).unwrap().trim().to_string();
        std::process::Command::new("kill").args(["-0", &pid]).stderr(Stdio::null()).status().unwrap().success()
    }

    #[tokio::test]
    async fn a_sign_in_shows_its_stages_and_claude_codes_messages_and_cancel_stops_it() {
        let d = tempfile::tempdir().unwrap();
        let hub = test_hub(d.path(), fake_claude(d.path()));
        hub.store.lock().await.accounts.insert(1, HubAccount::default());

        let id = hub.start_sign_in(1).await.unwrap();
        let f = flow_until(&hub, &id, "link").await;
        assert_eq!(f["url"], "https://claude.ai/oauth/authorize?fake=1");
        assert!(f["message"].is_null(), "nothing said about a code before one went in");
        let st = hub.state_json().await;
        assert_eq!(st["flows"][0]["id"], id.as_str(), "a running flow is listed, for a reloaded page");

        // A code cut short: Claude Code says so and waits for the code again.
        hub.paste(&id, "abc").await.unwrap();
        let f = flow_until(&hub, &id, "link").await;
        let f = if f["message"].is_null() {
            tokio::time::sleep(Duration::from_millis(300)).await;
            hub.flow_json(&id).await.unwrap()
        } else {
            f
        };
        assert_eq!(f["message"], "That doesn't look like the full code.");
        // A refused code ends it, with Claude Code's reason.
        hub.paste(&id, "abc#def").await.unwrap();
        let f = flow_until(&hub, &id, "failed").await;
        assert_eq!(f["message"], "Couldn't log in: that code wasn't accepted.");
        assert!(hub.state_json().await["flows"].as_array().unwrap().is_empty());

        // Cancel kills the program.
        let id = hub.start_sign_in(1).await.unwrap();
        flow_until(&hub, &id, "link").await;
        assert!(alive(&d.path().join("pid")));
        assert!(hub.cancel_flow(&id).await);
        assert_eq!(hub.flow_json(&id).await.unwrap()["stage"], "cancelled");
        let mut stopped = false;
        for _ in 0..40 {
            if !alive(&d.path().join("pid")) {
                stopped = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(stopped, "the cancelled sign-in's program is stopped");
        assert!(!hub.cancel_flow("nope").await);

        // A new flow for the same account stops the one already running.
        let first = hub.start_sign_in(1).await.unwrap();
        flow_until(&hub, &first, "link").await;
        let second = hub.start_sign_in(1).await.unwrap();
        assert_eq!(hub.flow_json(&first).await.unwrap()["stage"], "cancelled");
        flow_until(&hub, &second, "link").await;
        // Deleting the account stops its flow too.
        assert!(hub.delete(1).await.unwrap());
        assert!(hub.flow_json(&second).await.is_none());
    }

    /// Nothing a browser lands on paints unstyled or white in dark mode (sc-9172): the login page, the hub's page, a
    /// 404 opened in a browser.
    #[tokio::test]
    async fn every_page_a_browser_lands_on_is_styled() {
        let d = tempfile::tempdir().unwrap();
        let hub = test_hub(d.path(), "claude".into());
        fleetlayer_web::check_page(
            &PAGE_HTML.replace("{head_style}", fleetlayer_web::HEAD_STYLE),
            Some("/assets/hub.css"),
        )
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, router(hub).into_make_service_with_connect_info::<SocketAddr>()).await.unwrap();
        });
        let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
        for (path, css) in [("/login", Some("/assets/hub.css")), ("/nowhere", None)] {
            let r = client
                .get(format!("http://{addr}{path}"))
                .header("sec-fetch-mode", "navigate")
                .header("accept", "text/html")
                .send()
                .await
                .unwrap();
            let csp = r.headers()["content-security-policy"].to_str().unwrap().to_string();
            assert!(csp.contains(fleetlayer_web::STYLE_SRC.as_str()), "{path}: {csp}");
            assert!(csp.contains("font-src 'self'"), "{path}: {csp}");
            let b = r.text().await.unwrap();
            fleetlayer_web::check_page(&b, css).unwrap_or_else(|e| panic!("{path}: {e}\n{b}"));
        }
        // In Fleetlayer's faces, served by the hub itself, never the system's.
        let sheet = client.get(format!("http://{addr}/assets/hub.css")).send().await.unwrap().text().await.unwrap();
        assert!(sheet.starts_with(fleetlayer_web::FONT_FACES) && fleetlayer_web::system_font_in(&sheet).is_none());
        let font = client.get(format!("http://{addr}/_/fonts/inter.woff2")).send().await.unwrap();
        assert_eq!(font.headers()["content-type"], "font/woff2");
    }

    #[tokio::test]
    async fn every_answer_carries_the_security_headers_and_the_api_needs_the_login() {
        let d = tempfile::tempdir().unwrap();
        let hub = test_hub(d.path(), "claude".into());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, router(hub).into_make_service_with_connect_info::<SocketAddr>()).await.unwrap();
        });
        let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
        let base = format!("http://{addr}");
        for path in ["/login", "/", "/api/state", "/assets/hub.css", "/healthz"] {
            let r = client.get(format!("{base}{path}")).send().await.unwrap();
            let h = r.headers();
            let csp = h["content-security-policy"].to_str().unwrap();
            assert!(csp.contains("script-src 'self'") && !csp.contains("unsafe-inline"), "{path}: {csp}");
            assert!(csp.contains("frame-ancestors 'none'"), "{path}");
            assert_eq!(h["x-frame-options"], "DENY", "{path}");
            assert_eq!(h["referrer-policy"], "no-referrer", "{path}");
        }
        let r = client.get(format!("{base}/api/state")).send().await.unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
        let r = client.delete(format!("{base}/api/flows/x")).send().await.unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED, "cancel needs the login too");
        let r = client.get(format!("{base}/")).send().await.unwrap();
        assert_eq!(r.status(), StatusCode::SEE_OTHER);
        let r = client.get(format!("{base}/assets/app.js")).send().await.unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert!(r.headers()["content-type"].to_str().unwrap().starts_with("text/javascript"));
        assert_eq!(client.get(format!("{base}/assets/nope")).send().await.unwrap().status(), StatusCode::NOT_FOUND);
        let page = client.get(format!("{base}/login")).send().await.unwrap().text().await.unwrap();
        assert!(!page.contains("<script>") && !page.contains("onclick"), "no inline script");
        for (_, _, body) in ASSETS {
            assert!(!body.contains("localStorage"), "nothing kept in the browser");
        }
    }

    #[test]
    fn a_setup_token_for_another_account_is_refused() {
        assert!(wrong_account(Some("org-a"), Some("org-a"), Some("a@example.com")).is_none());
        let why = wrong_account(Some("org-a"), Some("org-b"), Some("a@example.com")).unwrap();
        assert!(why.contains("different Claude account") && why.contains("a@example.com"), "{why}");
        assert!(wrong_account(None, Some("org-b"), None).is_none(), "no sign-in yet: nothing to compare with");
        assert!(wrong_account(Some("org-a"), None, None).is_none(), "the token's organization unread");
        let mut h = HeaderMap::new();
        h.insert("anthropic-organization-id", " org-b ".parse().unwrap());
        assert_eq!(org_header(&h).as_deref(), Some("org-b"));
        assert_eq!(org_header(&HeaderMap::new()), None);
    }
}
