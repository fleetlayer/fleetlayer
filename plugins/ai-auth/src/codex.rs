//! Codex sign-ins, beside Claude's: the hub keeps each Codex account's credential and sends it, sealed, to the nodes
//! that opted in; each of those signs Codex in with it.
//!
//! Three kinds of credential:
//! - an OpenAI Platform **API key** (`sk-…`), billed per token;
//! - a **Codex access token** (ChatGPT Business and Enterprise workspaces, made at chatgpt.com/admin/access-tokens,
//!   valid for the days its maker chose), which runs as its maker;
//! - a **ChatGPT sign-in** (Plus or Pro), which the hub makes itself with Codex's device code (`chatgpt.rs`). Its
//!   refresh token works once, so whichever machine refreshes it first signs the others out: it never leaves the
//!   hub's own Codex folder, and only the hub refreshes. Machines get its access token (about ten days) with no
//!   refresh token, and a fresh one each time the hub refreshes. Codex runs on that and never tries to refresh it.
//!
//! A node applies a sign-in only with `codex: true` in its own config, so a hub can never take over a machine's own
//! sign-in without that machine saying so. It signs in through Codex's own command (`codex login --with-api-key` or
//! `--with-access-token`, the secret on stdin), so the credential lands wherever Codex keeps it (its `auth.json` or the
//! keyring). A ChatGPT sign-in has no such command, so the node writes Codex's `auth.json` itself, and needs Codex to
//! keep its sign-in in that file (Codex's default). It remembers in `codex-managed.json` (no secret: a digest of it)
//! which sign-in it made, so it signs out only that one. Codex's daemon reads its sign-in once, when it starts, so the
//! node then touches [`signal_file`]: the harness plugin restarts the daemon once no thread is working. (A fresh token
//! for the same ChatGPT sign-in needs no restart: the old one still works, and Codex reads the file again on a 401.)

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

pub const BUNDLE: &str = "ai-auth/codex";
/// The bundle's one item.
pub const ITEM: &str = "codex.json";
/// Per node: whether it opted in, which account it uses and how Codex reports its sign-in. Never a secret.
pub const ACCOUNT_KIND: &str = "codex.account";
/// Per node: whether Codex works with the delivered sign-in.
pub const HEALTH_KIND: &str = "codex.token_health";
/// An access token's expiry is warned about this many days ahead.
pub const WARN_DAYS: i64 = 14;
const TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    ApiKey,
    AccessToken,
    /// A ChatGPT sign-in the hub made itself (`chatgpt.rs`): never pasted.
    Chatgpt,
}

impl Kind {
    /// `codex login`'s flag that reads this kind from stdin; None for a ChatGPT sign-in, which is written to
    /// `auth.json`.
    fn login_flag(self) -> Option<&'static str> {
        match self {
            Kind::ApiKey => Some("--with-api-key"),
            Kind::AccessToken => Some("--with-access-token"),
            Kind::Chatgpt => None,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Kind::ApiKey => "API key",
            Kind::AccessToken => "access token",
            Kind::Chatgpt => "ChatGPT sign-in",
        }
    }
}

/// A Codex account as the hub keeps it (in `hub.json`, 0600 in its 0700 folder).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub kind: Kind,
    pub secret: String,
    /// The person's name for it ("Work", "nathan@…"): the secret says nothing about whose it is.
    #[serde(default)]
    pub label: Option<String>,
    pub added_at: Timestamp,
    /// When an access token stops working, as its maker chose; None when not given (API keys don't expire). For a
    /// ChatGPT sign-in, when its current access token does.
    #[serde(default)]
    pub expires_at: Option<Timestamp>,
    /// A ChatGPT sign-in only: what the hub knows of it, beside the access token in `secret`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chatgpt: Option<crate::chatgpt::Held>,
}

/// One account in the bundle.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Delivered {
    pub number: u32,
    pub kind: Kind,
    pub secret: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub expires_at: Option<Timestamp>,
    /// A ChatGPT sign-in only: Codex's `tokens` for `auth.json`, with the access token in `secret` and no refresh
    /// token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<Value>,
}

/// The secret as pasted, checked: one line of printable characters, of a plausible length, and an API key that looks
/// like one (Platform keys start `sk-`). Never echoes the secret in its errors.
pub fn check_secret(kind: Kind, pasted: &str) -> Result<String, String> {
    if kind == Kind::Chatgpt {
        return Err("A ChatGPT sign-in isn't pasted: the hub signs in itself, with a code you enter at OpenAI.".into());
    }
    let s = pasted.trim();
    if s.is_empty() {
        return Err(format!("Paste the {}.", kind.title()));
    }
    if !(20..=4096).contains(&s.len()) || s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!("That doesn't look like a whole {}: paste it again, on one line.", kind.title()));
    }
    match kind {
        Kind::ApiKey if !s.starts_with("sk-") => {
            Err("An OpenAI API key starts with sk-. A Codex access token is the other kind.".into())
        }
        // A key pasted as an access token would sign Codex in as the wrong kind.
        Kind::AccessToken if s.starts_with("sk-") => {
            Err("That's an OpenAI API key (it starts with sk-), not a Codex access token.".into())
        }
        // Codex reads an access token as a JWT: three parts joined by dots.
        Kind::AccessToken if s.split('.').count() != 3 || s.split('.').any(str::is_empty) => {
            Err("A Codex access token has three parts joined by dots: copy the whole token from the page that made it."
                .into())
        }
        _ => Ok(s.to_string()),
    }
}

/// The last four characters, for telling keys apart on the page.
pub fn last4(secret: &str) -> String {
    let chars: Vec<char> = secret.chars().collect();
    chars[chars.len().saturating_sub(4)..].iter().collect()
}

/// A short digest of a secret: what a node remembers instead of the secret itself.
pub fn fingerprint(secret: &str) -> String {
    hex::encode(Sha256::digest(secret.as_bytes()))[..16].to_string()
}

/// Days left before `expires_at`, rounded down; None when it doesn't expire.
pub fn days_left(expires_at: Option<Timestamp>, now: Timestamp) -> Option<i64> {
    expires_at.map(|e| e.duration_since(now).as_secs().div_euclid(86_400))
}

/// What one node's bundle holds, from what it last said of itself (its `codex.account` reading): only the account it
/// uses, and only when it opted in, the hub allows that node that account (`allowed`, from the hub's config) and it
/// hasn't expired; nothing at all for a node that didn't opt in, so no machine ever holds another's credential. None
/// when the node hasn't said yet: nothing is sent to it.
pub fn for_node(
    accounts: &BTreeMap<u32, Account>,
    allowed: &[u32],
    said: Option<&Value>,
    now: Timestamp,
) -> Option<Vec<Delivered>> {
    let said = said?;
    if said["optedIn"] != true {
        return Some(vec![]);
    }
    let wants = said["account"].as_u64().and_then(|n| u32::try_from(n).ok())?;
    if !allowed.contains(&wants) {
        return Some(vec![]);
    }
    Some(
        accounts
            .get(&wants)
            .filter(|a| a.expires_at.is_none_or(|e| e > now))
            .map(|a| Delivered {
                number: wants,
                kind: a.kind,
                secret: a.secret.clone(),
                label: a.label.clone(),
                expires_at: a.expires_at,
                tokens: a.chatgpt.as_ref().map(|c| c.tokens.clone()),
            })
            .into_iter()
            .collect(),
    )
}

/// How long a machine's `codex.token_health` counts after its last check (they come daily).
const HEALTH_FRESH_HOURS: i64 = 72;

/// A machine's words, fit for the hub's page and heartbeat: one line, no control characters, at most 200 characters.
pub fn clean(text: &str) -> String {
    text.chars().map(|c| if c.is_control() { ' ' } else { c }).take(200).collect::<String>().trim().to_string()
}

/// An account as the page shows it: never its secret, only its last four characters.
pub fn shown(number: u32, a: &Account, now: Timestamp, machines: &[Value]) -> Value {
    let left = days_left(a.expires_at, now);
    // A ChatGPT sign-in's token is renewed by the hub every few days: only a failed renewal is warned about.
    let renewed = a.chatgpt.is_some();
    json!({"number": number, "kind": a.kind, "label": a.label, "last4": last4(&a.secret), "addedAt": a.added_at,
        "expiresAt": a.expires_at, "daysLeft": left, "expired": left.is_some_and(|d| d < 0),
        "warn": !renewed && left.is_some_and(|d| d < WARN_DAYS), "machines": machines,
        "plan": a.chatgpt.as_ref().and_then(|c| c.plan.clone()),
        "refreshedAt": a.chatgpt.as_ref().and_then(|c| c.refreshed_at),
        "refreshError": a.chatgpt.as_ref().and_then(|c| c.refresh_error.clone())})
}

/// What's wrong with the hub's Codex accounts and the machines' sign-ins, for its heartbeat: an expired account, and
/// a machine signed in by the hub whose last check, within the last three days, failed. (One that expires soon is
/// only warned about, on the page.) `seen` and `health` hold only the hub's targets.
pub fn problems(
    accounts: &BTreeMap<u32, Account>,
    seen: &BTreeMap<String, Value>,
    health: &BTreeMap<String, Value>,
    now: Timestamp,
) -> Vec<String> {
    let mut out = vec![];
    for (n, a) in accounts {
        if a.expires_at.is_some_and(|e| e <= now) {
            out.push(format!("Codex account {n}'s {} has expired", a.kind.title()));
        } else if let Some(c) = &a.chatgpt
            && days_left(a.expires_at, now).is_some_and(|d| d < crate::chatgpt::ALERT_DAYS)
        {
            // Renewed a week ahead, so fewer days left means renewals fail or don't run.
            let why = c.refresh_error.as_deref().map_or_else(|| "the hub hasn't tried".to_string(), clean);
            out.push(format!("Codex account {n}'s ChatGPT sign-in hasn't been renewed: {why}"));
        }
    }
    for (node, h) in health {
        let managed = seen.get(node).is_some_and(|s| s["optedIn"] == true && s["managed"] == true);
        let fresh = h["at"]
            .as_str()
            .and_then(|t| t.parse::<Timestamp>().ok())
            .is_some_and(|t| now.duration_since(t) < SignedDuration::from_hours(HEALTH_FRESH_HOURS));
        // An account out of usage ("You've hit your usage limit … try again at …") still has a working sign-in:
        // it's a quota that ends by itself, so it doesn't fail the heartbeat for days.
        let why = clean(h["error"].as_str().unwrap_or("no reason given"));
        if managed && fresh && h["ok"] == false && !crate::health::usage_limit(&why) {
            out.push(format!("Codex on {node} doesn't work with its sign-in: {why}"));
        }
    }
    out
}

// ------------------------------------------------------------------ the node half

/// A node's Codex settings, from its ai-auth config.
#[derive(Debug, Clone)]
pub struct NodeCfg {
    /// `codex: true`: the hub may sign this machine's Codex in.
    pub enabled: bool,
    /// The hub's account number this machine uses (`codex_account`, default 1).
    pub account: u32,
    /// The Codex binary.
    pub bin: String,
    /// Where the node keeps what it signed in (`codex-managed.json`).
    pub state: PathBuf,
    /// The file it touches after a change, for the harness plugin ([`signal_file`]).
    pub signal: PathBuf,
    /// Codex's own folder (`$CODEX_HOME`, else `~/.codex`), where it keeps `auth.json`.
    pub codex_home: PathBuf,
}

/// What a node signed Codex in with (no secret).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Managed {
    pub number: u32,
    pub kind: Kind,
    pub fingerprint: String,
    pub last4: String,
    #[serde(default)]
    pub expires_at: Option<Timestamp>,
    pub applied_at: Timestamp,
    /// Set when the node couldn't tell whose sign-in Codex has now (it should have signed out): kept, with this
    /// reason, rather than guess either way.
    #[serde(default)]
    pub undecided: Option<String>,
}

/// What applying a bundle did.
#[derive(Debug, Clone, PartialEq)]
pub enum Applied {
    /// The machine didn't opt in (`codex: true`): nothing was signed in (a sign-in the hub made before is let go).
    NotOptedIn(Left),
    /// Signed in with account `n`.
    SignedIn(u32),
    /// Already signed in with that very credential.
    Unchanged(u32),
    /// Its account left the bundle: the hub's sign-in was let go.
    Released(Left),
    /// Its account isn't in the bundle, and the hub never signed it in: left as it is.
    Missing,
}

/// What letting go of the hub's sign-in did.
#[derive(Debug, Clone, PartialEq)]
pub enum Left {
    /// The hub had signed nothing in here.
    Nothing,
    /// It was still the hub's: signed out.
    SignedOut,
    /// Codex is signed in with something else now (or nothing): left as it is, and no longer the hub's.
    Theirs,
    /// Whose sign-in it is couldn't be told: kept as the hub's (still redacted), and said in `codex.account`.
    Undecided,
}

/// Whose sign-in Codex has now.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Whose {
    Ours,
    NotOurs,
    Unknown,
}

/// Every string in a JSON value.
fn strings<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
    match v {
        Value::String(s) => out.push(s),
        Value::Array(a) => a.iter().for_each(|x| strings(x, out)),
        Value::Object(o) => o.values().for_each(|x| strings(x, out)),
        _ => {}
    }
}

/// Where a node's Codex sign-in changes are announced: `~/.local/state/fleetlayer/codex-signin-changed`, whose time
/// the harness plugin watches. Shared by the two plugins, so it's outside both their folders.
pub fn signal_file(home: &Path) -> PathBuf {
    home.join(".local/state/fleetlayer/codex-signin-changed")
}

fn managed_path(cfg: &NodeCfg) -> PathBuf {
    cfg.state.join("codex-managed.json")
}

pub fn managed(cfg: &NodeCfg) -> Option<Managed> {
    serde_json::from_slice(&std::fs::read(managed_path(cfg)).ok()?).ok()
}

fn touch_signal(cfg: &NodeCfg) {
    if let Some(dir) = cfg.signal.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(&cfg.signal, Timestamp::now().to_string()) {
        tracing::warn!("telling the harness plugin Codex's sign-in changed: {e}");
    }
}

/// Run `codex` with `args`, `stdin` written to it, within [`TIMEOUT`]. Answers its output, or what went wrong.
async fn run(bin: &str, args: &[&str], stdin: Option<&str>, cwd: Option<&Path>) -> Result<String, String> {
    let mut c = tokio::process::Command::new(bin);
    c.args(args)
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    let mut child = c.spawn().map_err(|e| format!("couldn't run {bin}: {e}"))?;
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        pipe.write_all(text.as_bytes()).await.map_err(|e| format!("couldn't pass the credential to Codex: {e}"))?;
        drop(pipe);
    }
    let out = tokio::time::timeout(TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| format!("Codex didn't finish within {} seconds", TIMEOUT.as_secs()))?
        .map_err(|e| e.to_string())?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    if out.status.success() {
        Ok(text)
    } else {
        let last = text.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or("no reason given");
        Err(format!("codex {} failed: {last}", args.first().copied().unwrap_or_default()))
    }
}

/// `codex login status`'s answer: its first line that isn't a warning about Codex's own setup (it writes to stderr).
async fn login_status(bin: &str) -> String {
    match run(bin, &["login", "status"], None, None).await {
        Ok(t) | Err(t) => t
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with("WARNING"))
            .unwrap_or_default()
            .to_string(),
    }
}

/// Whether Codex is set to keep sign-ins in the keyring, or to choose for itself (`auto`): then an `auth.json` beside
/// it may be left over, and says nothing, and one written there isn't what Codex uses. (Its default is `file`.)
fn keyring(cfg: &NodeCfg) -> bool {
    let config = std::fs::read_to_string(cfg.codex_home.join("config.toml")).unwrap_or_default();
    config.lines().any(|l| {
        let l = l.split('#').next().unwrap_or_default().replace(' ', "");
        l == "cli_auth_credentials_store=\"keyring\"" || l == "cli_auth_credentials_store=\"auto\""
    })
}

/// Whose sign-in Codex has now, by what's known for sure: the hub's credential found in `auth.json` (any value whose
/// digest matches) is ours, as is a ChatGPT sign-in whose access token is the hub's; another API key or ChatGPT
/// sign-in there, or no sign-in at all, is not; anything else (a credential in the keyring, a form not recognised) is unknown. Never guessed
/// from `codex login status`'s wording, which changes between versions.
async fn whose(cfg: &NodeCfg, m: &Managed) -> Whose {
    let auth: Option<Value> = if keyring(cfg) {
        None
    } else {
        std::fs::read(cfg.codex_home.join("auth.json")).ok().and_then(|b| serde_json::from_slice(&b).ok())
    };
    if let Some(a) = &auth {
        let key = a["OPENAI_API_KEY"].as_str().filter(|k| !k.is_empty());
        let access = a["tokens"]["access_token"].as_str().filter(|t| !t.is_empty());
        let chatgpt =
            if access.is_some_and(|t| fingerprint(t) == m.fingerprint) { Whose::Ours } else { Whose::NotOurs };
        // The field Codex signs in with, by its mode: never a stale value elsewhere in the file.
        match a["auth_mode"].as_str() {
            Some("apikey") => {
                return if key.is_some_and(|k| fingerprint(k) == m.fingerprint) { Whose::Ours } else { Whose::NotOurs };
            }
            // A ChatGPT sign-in: the hub's when its access token is.
            Some(mode) if mode.starts_with("chatgpt") => return chatgpt,
            _ if access.is_some() => return chatgpt,
            None if key.is_some() => {
                return if key.is_some_and(|k| fingerprint(k) == m.fingerprint) { Whose::Ours } else { Whose::NotOurs };
            }
            // Another mode (an access token's agent identity, whose field isn't documented): the hub's credential
            // in it is ours; anything else can't be told.
            _ => {
                let mut all = vec![];
                strings(a, &mut all);
                if all.iter().any(|s| fingerprint(s) == m.fingerprint) {
                    return Whose::Ours;
                }
            }
        }
    }
    if login_status(&cfg.bin).await.starts_with("Not logged in") {
        return Whose::NotOurs;
    }
    Whose::Unknown
}

/// Let go of what the hub signed in: sign it out while it's still the hub's; drop the claim (and so its redaction)
/// once it's signed out or found to be someone else's; keep it, saying why, when that can't be told.
async fn release(cfg: &NodeCfg) -> Result<Left, String> {
    let Some(mut m) = managed(cfg) else { return Ok(Left::Nothing) };
    let left = match whose(cfg, &m).await {
        // Never `codex logout` for a ChatGPT sign-in: it revokes the access token, which every machine shares.
        Whose::Ours if m.kind == Kind::Chatgpt => {
            remove_auth_file(cfg)?;
            Left::SignedOut
        }
        Whose::Ours => {
            run(&cfg.bin, &["logout"], None, None).await?;
            Left::SignedOut
        }
        Whose::NotOurs => {
            tracing::warn!("Codex is signed in with something other than the hub's credential now: left as it is");
            Left::Theirs
        }
        Whose::Unknown => {
            let why = "can't tell whose sign-in Codex has now, so it was neither signed out nor let go: sign out \
                       by hand (codex logout) if it's the hub's";
            if m.undecided.as_deref() != Some(why) {
                m.undecided = Some(why.into());
                std::fs::write(managed_path(cfg), serde_json::to_vec_pretty(&m).unwrap_or_default())
                    .map_err(|e| e.to_string())?;
            }
            return Ok(Left::Undecided);
        }
    };
    let _ = std::fs::remove_file(managed_path(cfg));
    touch_signal(cfg);
    Ok(left)
}

/// Apply a delivered bundle on this node: sign Codex in with this machine's account, or sign out the sign-in the hub
/// made when its account left the bundle.
pub async fn apply(cfg: &NodeCfg, delivered: &[Delivered]) -> Result<Applied, String> {
    if !cfg.enabled {
        // Turned off after the hub signed it in: that sign-in goes too (unless the person replaced it).
        return Ok(Applied::NotOptedIn(release(cfg).await?));
    }
    let had = managed(cfg);
    let Some(item) = delivered.iter().find(|d| d.number == cfg.account) else {
        if had.is_none() {
            return Ok(Applied::Missing);
        }
        return Ok(Applied::Released(release(cfg).await?));
    };
    let fp = fingerprint(&item.secret);
    if had.as_ref().is_some_and(|m| m.fingerprint == fp && m.number == item.number) {
        return Ok(Applied::Unchanged(item.number));
    }
    match item.kind.login_flag() {
        Some(flag) => {
            run(&cfg.bin, &["login", flag], Some(&format!("{}\n", item.secret)), None).await?;
        }
        None => write_chatgpt(cfg, item)?,
    }
    // The same ChatGPT sign-in with a fresh token: the daemon carries on with the old one, still good, and reads the
    // file again on a 401. Anything else is a new sign-in, which it reads only when it starts.
    let renewed =
        item.kind == Kind::Chatgpt && had.as_ref().is_some_and(|m| m.kind == Kind::Chatgpt && m.number == item.number);
    let m = Managed {
        number: item.number,
        kind: item.kind,
        fingerprint: fp,
        last4: last4(&item.secret),
        expires_at: item.expires_at,
        applied_at: Timestamp::now(),
        undecided: None,
    };
    std::fs::create_dir_all(&cfg.state).map_err(|e| e.to_string())?;
    std::fs::write(managed_path(cfg), serde_json::to_vec_pretty(&m).unwrap_or_default()).map_err(|e| e.to_string())?;
    if !renewed {
        touch_signal(cfg);
    }
    Ok(Applied::SignedIn(item.number))
}

/// Sign Codex in with a ChatGPT sign-in from the hub: its tokens in `auth.json` (0600), with no refresh token, so Codex
/// never refreshes it and nothing here can sign the other machines out.
fn write_chatgpt(cfg: &NodeCfg, item: &Delivered) -> Result<(), String> {
    if keyring(cfg) {
        return Err(
            "Codex keeps its sign-in in the keyring here (cli_auth_credentials_store in its config.toml), and \
                    a ChatGPT sign-in from the hub goes in its auth.json: set it to \"file\""
                .into(),
        );
    }
    let mut tokens =
        item.tokens.clone().filter(Value::is_object).ok_or("the bundle's ChatGPT sign-in has no tokens")?;
    tokens["access_token"] = json!(item.secret);
    tokens["refresh_token"] = json!("");
    let auth = json!({"auth_mode": "chatgpt", "OPENAI_API_KEY": null, "tokens": tokens,
        "last_refresh": Timestamp::now().to_string()});
    std::fs::create_dir_all(&cfg.codex_home).map_err(|e| format!("making Codex's folder: {e}"))?;
    let path = cfg.codex_home.join("auth.json");
    let tmp = cfg.codex_home.join(format!(".auth.json.fleetlayer-{}", std::process::id()));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let written = opts.open(&tmp).and_then(|mut f| {
        std::io::Write::write_all(&mut f, serde_json::to_string_pretty(&auth).unwrap_or_default().as_bytes())?;
        f.sync_all()
    });
    written.and_then(|()| std::fs::rename(&tmp, &path)).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("writing Codex's auth.json: {e}")
    })
}

/// Sign out a ChatGPT sign-in the hub made: its `auth.json` goes, and nothing is revoked.
fn remove_auth_file(cfg: &NodeCfg) -> Result<(), String> {
    match std::fs::remove_file(cfg.codex_home.join("auth.json")) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("removing Codex's auth.json: {e}")),
        _ => Ok(()),
    }
}

/// The node's window for these secrets ended (`sync/forget`): sign out the sign-in the hub made, and only that one.
pub async fn forget(cfg: &NodeCfg) -> Result<Left, String> {
    release(cfg).await
}

/// With `codex: true` turned off: let go of what the hub signed in, as [`forget`] does. Run on start and with each
/// bundle, so the credential never stays signed in after the machine opted out.
pub async fn opted_out(cfg: &NodeCfg) -> Result<Left, String> {
    if cfg.enabled { Ok(Left::Nothing) } else { release(cfg).await }
}

/// The `codex.account` reading for this node: whether it opted in, the account the hub signed it in with (its number,
/// kind, last four characters) and Codex's own word on its sign-in (`codex login status`).
pub async fn account_reading(cfg: &NodeCfg, node: &str) -> Value {
    let status = login_status(&cfg.bin).await;
    let m = managed(cfg);
    json!({"kind": ACCOUNT_KIND, "key": node, "at": Timestamp::now().to_string(), "data": {
        "optedIn": cfg.enabled, "account": cfg.enabled.then_some(cfg.account), "managed": m.is_some(), "number": m.as_ref().map(|m| m.number),
        "credential": m.as_ref().map(|m| m.kind), "last4": m.as_ref().map(|m| m.last4.clone()),
        "expiresAt": m.as_ref().and_then(|m| m.expires_at), "undecided": m.as_ref().and_then(|m| m.undecided.clone()),
        "status": status}})
}

/// Whether Codex works with the sign-in the hub made: one tiny `codex exec` in an empty folder, nothing kept. The
/// `codex.token_health` reading, or None when the hub made no sign-in here.
pub async fn check(cfg: &NodeCfg, node: &str) -> Option<Value> {
    let m = managed(cfg)?;
    // A folder of its own, made fresh and private (0700, a random name): nobody else can put instructions there.
    let dir = match tempfile::Builder::new().prefix("fleetlayer-codex-check-").tempdir() {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!("making a folder for the Codex check: {e}");
            return None;
        }
    };
    let r = run(
        &cfg.bin,
        &["exec", "--skip-git-repo-check", "--ephemeral", "--sandbox", "read-only", "Reply with the word OK."],
        None,
        Some(dir.path()),
    )
    .await;
    drop(dir);
    let version = run(&cfg.bin, &["--version"], None, None).await.unwrap_or_default().trim().to_string();
    let (ok, error) = match r {
        Ok(_) => (true, None),
        Err(e) => (false, Some(clean(&e))),
    };
    Some(json!({"kind": HEALTH_KIND, "key": node, "at": Timestamp::now().to_string(), "data": {
        "ok": ok, "error": error, "number": m.number, "credential": m.kind, "codexVersion": version}}))
}

/// When this node's Codex sign-in is next due a check: a day after the last, an hour after a failed one.
pub fn check_due(last: Option<(Timestamp, bool, String)>, fingerprint: Option<&str>, now: Timestamp) -> bool {
    match (last, fingerprint) {
        (_, None) => false,
        (None, Some(_)) => true,
        (Some((at, ok, fp)), Some(now_fp)) => {
            fp != now_fp || now.duration_since(at) >= SignedDuration::from_hours(if ok { 24 } else { 1 })
        }
    }
}

/// Codex: the configured path, else `codex` on PATH, else where its installers put it.
pub fn find_codex(home: &Path, configured: Option<&str>) -> String {
    if let Some(c) = configured {
        return match c.strip_prefix("~/") {
            Some(rest) => home.join(rest).display().to_string(),
            None => c.to_string(),
        };
    }
    let on_path = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).map(|d| d.join("codex")).find(|f| f.is_file()))
        .unwrap_or_default();
    let known = [home.join(".local/bin/codex"), "/opt/homebrew/bin/codex".into(), "/usr/local/bin/codex".into()];
    on_path
        .or_else(|| known.into_iter().find(|f| f.is_file()))
        .map_or_else(|| "codex".into(), |f| f.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "sk-proj-abcdefghijklmnopqrstuvwxyz1234";
    const TOKEN: &str = "eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiJhIn0.sig0123456789abcdefghijklmnop";

    #[test]
    fn a_pasted_secret_is_checked_for_its_kind_and_never_echoed() {
        assert_eq!(check_secret(Kind::ApiKey, &format!("  {KEY}\n")).unwrap(), KEY);
        assert_eq!(check_secret(Kind::AccessToken, TOKEN).unwrap(), TOKEN);
        for (kind, bad) in [
            (Kind::ApiKey, ""),
            (Kind::ApiKey, TOKEN),
            (Kind::AccessToken, KEY),
            (Kind::ApiKey, "sk-short"),
            (Kind::ApiKey, "sk-proj-abcdefghij klmnopqrstuvwxyz"),
            (Kind::AccessToken, "notajwtbutlongenough0123456789"),
        ] {
            let e = check_secret(kind, bad).unwrap_err();
            assert!(bad.len() < 4 || !e.contains(&bad[3..]), "{e}");
        }
        assert_eq!(last4(KEY), "1234");
    }

    #[test]
    fn the_bundle_leaves_expired_accounts_out_and_the_page_never_shows_a_secret() {
        let now = Timestamp::now();
        let mut accounts = BTreeMap::new();
        let a = |kind, secret: &str, days: Option<i64>| Account {
            kind,
            secret: secret.into(),
            label: Some("Work".into()),
            added_at: now,
            expires_at: days.map(|d| now + SignedDuration::from_hours(24 * d)),
            chatgpt: None,
        };
        accounts.insert(1, a(Kind::ApiKey, KEY, None));
        accounts.insert(2, a(Kind::AccessToken, TOKEN, Some(10)));
        accounts.insert(3, a(Kind::AccessToken, "eyJh.eyJz.expiredaaaaaaaaaaaaaaaaaaaaa", Some(-1)));
        // Each node only its own account, when it opted in and it hasn't expired; nothing before it has said.
        let allowed = [1, 2, 3];
        let mine = |said: Value| {
            for_node(&accounts, &allowed, Some(&said), now).map(|b| b.iter().map(|d| d.number).collect::<Vec<_>>())
        };
        assert_eq!(mine(json!({"optedIn": true, "account": 2})), Some(vec![2]));
        assert_eq!(mine(json!({"optedIn": true, "account": 3})), Some(vec![]), "expired");
        assert_eq!(mine(json!({"optedIn": false, "account": 1})), Some(vec![]), "not opted in: nothing");
        assert_eq!(for_node(&accounts, &allowed, None, now), None);
        // Asking for an account the hub doesn't allow this node gets nothing.
        assert_eq!(for_node(&accounts, &[1], Some(&json!({"optedIn": true, "account": 2})), now), Some(vec![]));
        let page = shown(2, &accounts[&2], now, &[]);
        assert!(!page.to_string().contains(TOKEN));
        assert_eq!((page["last4"].as_str(), page["warn"].as_bool()), (Some("mnop"), Some(true)));
        let at = now.to_string();
        let seen = BTreeMap::from([
            ("server".to_string(), json!({"optedIn": true, "managed": true})),
            ("laptop".to_string(), json!({"optedIn": false, "managed": false})),
        ]);
        let health = BTreeMap::from([
            ("server".to_string(), json!({"ok": false, "error": "401\nmore", "at": at})),
            // Not signed in by the hub: its checks don't count.
            ("laptop".to_string(), json!({"ok": false, "error": "anything", "at": at})),
        ]);
        let p = problems(&accounts, &seen, &health, now);
        assert_eq!(p.len(), 2, "{p:?}");
        assert!(p[0].contains("account 3") && p[1].contains("server") && !p[1].contains('\n'));
        // A check from days ago no longer counts.
        let old = BTreeMap::from([(
            "server".to_string(),
            json!({"ok": false, "at": (now - SignedDuration::from_hours(80)).to_string()}),
        )]);
        assert_eq!(problems(&BTreeMap::new(), &seen, &old, now).len(), 0);
        // Out of usage isn't a broken sign-in.
        let limited = BTreeMap::from([(
            "server".to_string(),
            json!({"ok": false, "at": at, "error": "codex exec failed: ERROR: You've hit your usage limit. Visit \
                https://chatgpt.com/settings/usage to purchase more credits or try again at Dec 19th, 2026 5:01 PM."}),
        )]);
        assert_eq!(problems(&BTreeMap::new(), &seen, &limited, now).len(), 0);
    }

    /// A fake `codex` that records each run's arguments and stdin, and fails a login when told to.
    fn fake_codex(dir: &Path) -> String {
        let bin = dir.join("codex");
        let src = dir.join("codex.src");
        let log = dir.join("runs.log");
        std::fs::write(
            &src,
            format!(
                "#!/bin/sh\necho \"$*\" >> {log}\nif [ \"$1\" = login ] && [ \"$2\" != status ]; then read s; echo \"stdin=$s\" >> {log}; \
                 [ -f {dir}/refuse ] && {{ echo 'Error: invalid key' >&2; exit 1; }}; fi\n\
                 [ \"$1\" = login ] && [ \"$2\" = status ] && {{ echo 'WARNING: proceeding' >&2; echo 'Logged in using an API key' >&2; }}\nexit 0\n",
                log = log.display(),
                dir = dir.display()
            ),
        )
        .unwrap();
        // Installed by a child process, never written by this one: a test thread forking while this process held the
        // file open for writing would leave that descriptor in its child, and running it fails with ETXTBSY.
        let ok = std::process::Command::new("install").arg("-m").arg("755").arg(&src).arg(&bin).status().unwrap();
        assert!(ok.success());
        bin.display().to_string()
    }

    fn runs(dir: &Path) -> String {
        std::fs::read_to_string(dir.join("runs.log")).unwrap_or_default()
    }

    fn delivered(number: u32, kind: Kind, secret: &str) -> Delivered {
        Delivered { number, kind, secret: secret.into(), label: None, expires_at: None, tokens: None }
    }

    fn node(d: &Path, enabled: bool, account: u32) -> NodeCfg {
        let home = d.join("codex-home");
        std::fs::create_dir_all(&home).unwrap();
        NodeCfg {
            enabled,
            account,
            bin: fake_codex(d),
            state: d.join("state"),
            signal: d.join("signal"),
            codex_home: home,
        }
    }

    /// Codex's `auth.json` as `codex login` leaves it.
    fn auth(d: &Path, v: Value) {
        std::fs::write(d.join("codex-home/auth.json"), v.to_string()).unwrap();
    }

    #[tokio::test]
    async fn a_node_signs_codex_in_only_when_it_opted_in_and_signs_out_only_what_the_hub_signed_in() {
        let d = tempfile::tempdir().unwrap();
        let bundle = vec![delivered(2, Kind::AccessToken, TOKEN)];
        // Not opted in: nothing runs, nothing is kept.
        assert_eq!(apply(&node(d.path(), false, 2), &bundle).await.unwrap(), Applied::NotOptedIn(Left::Nothing));
        assert_eq!(runs(d.path()), "");
        // Opted in: its own account, the secret on stdin and never in the arguments.
        let cfg = node(d.path(), true, 2);
        assert_eq!(apply(&cfg, &bundle).await.unwrap(), Applied::SignedIn(2));
        let r = runs(d.path());
        assert!(r.contains("login --with-access-token\n") && r.contains(&format!("stdin={TOKEN}")), "{r}");
        let m = managed(&cfg).unwrap();
        assert_eq!((m.number, m.kind, m.last4.as_str()), (2, Kind::AccessToken, "mnop"));
        assert!(!std::fs::read_to_string(d.path().join("state/codex-managed.json")).unwrap().contains(TOKEN));
        assert!(d.path().join("signal").exists(), "the harness plugin is told");
        // The same again: nothing runs.
        std::fs::remove_file(d.path().join("runs.log")).unwrap();
        assert_eq!(apply(&cfg, &bundle).await.unwrap(), Applied::Unchanged(2));
        assert_eq!(runs(d.path()), "");
        // Its account leaves the bundle while auth.json holds the hub's token (in whatever field): signed out, once.
        auth(d.path(), json!({"auth_mode": "agent_identity", "agent": {"token": TOKEN}}));
        assert_eq!(apply(&cfg, &[]).await.unwrap(), Applied::Released(Left::SignedOut));
        assert_eq!(runs(d.path()), "logout\n");
        assert_eq!(apply(&cfg, &[]).await.unwrap(), Applied::Missing);
        assert_eq!(forget(&cfg).await.unwrap(), Left::Nothing);
        assert_eq!(runs(d.path()), "logout\n", "a sign-in the hub didn't make is never signed out");
    }

    /// A ChatGPT sign-in is written to Codex's auth.json with no refresh token; a fresh token for it changes the file
    /// without restarting the daemon; and it's signed out by removing the file, never with `codex logout`, which
    /// would revoke the token every machine shares.
    #[tokio::test]
    async fn a_chatgpt_sign_in_is_written_with_no_refresh_token_and_never_signed_out_with_codex_logout() {
        let d = tempfile::tempdir().unwrap();
        let on = node(d.path(), true, 3);
        let chatgpt = |access: &str| Delivered {
            tokens: Some(json!({"id_token": "id.jwt.x", "access_token": "stale", "account_id": "acct-1"})),
            ..delivered(3, Kind::Chatgpt, access)
        };
        assert_eq!(apply(&on, &[chatgpt("eyJa.eyJb.first")]).await, Ok(Applied::SignedIn(3)));
        let file = d.path().join("codex-home/auth.json");
        let written: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(written["auth_mode"], "chatgpt");
        assert_eq!(written["tokens"]["access_token"], "eyJa.eyJb.first");
        assert_eq!(
            (written["tokens"]["refresh_token"].as_str(), written["tokens"]["account_id"].as_str()),
            (Some(""), Some("acct-1"))
        );
        assert!(written["last_refresh"].as_str().is_some_and(|t| t.parse::<Timestamp>().is_ok()), "{written}");
        #[cfg(unix)]
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&file).unwrap().permissions()) & 0o777,
            0o600
        );
        assert!(d.path().join("signal").exists(), "a new sign-in restarts the daemon");
        std::fs::remove_file(d.path().join("signal")).unwrap();
        assert_eq!(account_reading(&on, "n").await["data"]["credential"], "chatgpt");
        // The hub renewed it: the new token is written, and the daemon carries on.
        assert_eq!(apply(&on, &[chatgpt("eyJa.eyJb.second")]).await, Ok(Applied::SignedIn(3)));
        assert!(std::fs::read_to_string(&file).unwrap().contains("eyJa.eyJb.second"));
        assert!(!d.path().join("signal").exists());
        // Gone from the bundle: the file goes, and Codex never ran at all.
        assert_eq!(apply(&on, &[]).await, Ok(Applied::Released(Left::SignedOut)));
        assert!(!file.exists());
        assert!(!runs(d.path()).contains("logout") && !runs(d.path()).contains("login --"), "{}", runs(d.path()));
        // A ChatGPT sign-in of the person's own is never the hub's to remove.
        assert_eq!(apply(&on, &[chatgpt("eyJa.eyJb.third")]).await, Ok(Applied::SignedIn(3)));
        auth(d.path(), json!({"auth_mode": "chatgpt", "tokens": {"access_token": "theirs", "refresh_token": "r"}}));
        assert_eq!(apply(&on, &[]).await, Ok(Applied::Released(Left::Theirs)));
        assert!(file.exists());
        // Codex set to keep its sign-in in the keyring: refused, saying how to fix it.
        std::fs::write(d.path().join("codex-home/config.toml"), "cli_auth_credentials_store = \"keyring\"\n").unwrap();
        let refused = apply(&on, &[chatgpt("eyJa.eyJb.fourth")]).await.unwrap_err();
        assert!(refused.contains("keyring") && refused.contains("file"), "{refused}");
        assert!(check_secret(Kind::Chatgpt, "anything-at-all-long-enough").is_err(), "never pasted");
    }

    #[tokio::test]
    async fn a_refused_login_is_reported_and_nothing_is_remembered() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("refuse"), "").unwrap();
        let cfg = node(d.path(), true, 1);
        let e = apply(&cfg, &[delivered(1, Kind::ApiKey, KEY)]).await.unwrap_err();
        assert!(e.contains("invalid key") && !e.contains(KEY), "{e}");
        assert!(managed(&cfg).is_none() && !d.path().join("signal").exists());
        // Forget after a sign-in signs out.
        std::fs::remove_file(d.path().join("refuse")).unwrap();
        apply(&cfg, &[delivered(1, Kind::ApiKey, KEY)]).await.unwrap();
        auth(d.path(), json!({"auth_mode": "apikey", "OPENAI_API_KEY": KEY}));
        assert_eq!(forget(&cfg).await.unwrap(), Left::SignedOut);
        assert!(runs(d.path()).ends_with("logout\n") && managed(&cfg).is_none());
        let reading = account_reading(&cfg, "laptop").await;
        assert_eq!(
            (reading["data"]["managed"].as_bool(), reading["data"]["status"].as_str()),
            (Some(false), Some("Logged in using an API key")),
            "{reading}"
        );
    }

    /// The person signs Codex in by hand after the hub did: an account leaving the bundle, a forget, or opting out
    /// drops the hub's claim and leaves their sign-in alone. When whose it is can't be told, nothing is signed out and
    /// the claim (and its redaction) stays, saying so.
    #[tokio::test]
    async fn a_sign_in_made_by_hand_afterwards_is_never_signed_out() {
        let d = tempfile::tempdir().unwrap();
        let on = node(d.path(), true, 1);
        let off = node(d.path(), false, 1);
        apply(&on, &[delivered(1, Kind::ApiKey, KEY)]).await.unwrap();
        auth(d.path(), json!({"OPENAI_API_KEY": KEY}));
        // Still the hub's: opting out signs it out.
        assert_eq!(apply(&off, &[]).await.unwrap(), Applied::NotOptedIn(Left::SignedOut));
        assert!(runs(d.path()).ends_with("logout\n") && managed(&on).is_none());
        // Signed in by the hub again, then by hand with another key, or with ChatGPT: nothing signs those out.
        for theirs in [
            json!({"OPENAI_API_KEY": "sk-proj-the-persons-own-key-000000000"}),
            json!({"tokens": {"access_token": "chatgpt"}}),
        ] {
            apply(&on, &[delivered(1, Kind::ApiKey, KEY)]).await.unwrap();
            auth(d.path(), theirs);
            std::fs::remove_file(d.path().join("runs.log")).unwrap();
            assert_eq!(apply(&on, &[]).await.unwrap(), Applied::Released(Left::Theirs));
            assert!(!runs(d.path()).contains("logout"), "{}", runs(d.path()));
            assert!(managed(&on).is_none(), "the hub no longer claims it");
        }
        // The hub's key left over in the file, beside a ChatGPT sign-in made by hand: Codex uses the ChatGPT one.
        apply(&on, &[delivered(1, Kind::ApiKey, KEY)]).await.unwrap();
        auth(d.path(), json!({"auth_mode": "chatgpt", "OPENAI_API_KEY": KEY, "tokens": {"access_token": "chatgpt"}}));
        assert_eq!(forget(&on).await.unwrap(), Left::Theirs);
        // Codex keeps sign-ins in the keyring: auth.json, even holding the hub's key, says nothing.
        apply(&on, &[delivered(1, Kind::ApiKey, KEY)]).await.unwrap();
        auth(d.path(), json!({"auth_mode": "apikey", "OPENAI_API_KEY": KEY}));
        std::fs::write(d.path().join("codex-home/config.toml"), "cli_auth_credentials_store = \"keyring\"\n").unwrap();
        assert_eq!(forget(&on).await.unwrap(), Left::Undecided);
        std::fs::write(d.path().join("codex-home/config.toml"), "cli_auth_credentials_store = \"auto\"\n").unwrap();
        assert_eq!(forget(&on).await.unwrap(), Left::Undecided, "auto: can't tell either");
        std::fs::remove_file(d.path().join("codex-home/config.toml")).unwrap();
        // Can't tell (no auth.json: the keyring), and Codex says it's signed in: kept, and said.
        apply(&on, &[delivered(1, Kind::ApiKey, KEY)]).await.unwrap();
        std::fs::remove_file(d.path().join("codex-home/auth.json")).unwrap();
        std::fs::remove_file(d.path().join("runs.log")).unwrap();
        assert_eq!(forget(&on).await.unwrap(), Left::Undecided);
        assert!(!runs(d.path()).contains("logout"));
        let m = managed(&on).expect("still claimed, so still redacted");
        assert!(m.undecided.unwrap().contains("can't tell"));
        assert!(account_reading(&on, "laptop").await["data"]["undecided"].as_str().is_some());
    }

    #[test]
    fn a_check_is_due_for_a_new_credential_then_daily_and_hourly_after_a_failure() {
        let now = Timestamp::now();
        let ago = |h: i64| now - SignedDuration::from_hours(h);
        assert!(!check_due(None, None, now), "nothing signed in by the hub");
        assert!(check_due(None, Some("a"), now));
        assert!(check_due(Some((ago(1), true, "a".into())), Some("b"), now), "a new credential");
        assert!(!check_due(Some((ago(23), true, "a".into())), Some("a"), now));
        assert!(check_due(Some((ago(24), true, "a".into())), Some("a"), now));
        assert!(check_due(Some((ago(1), false, "a".into())), Some("a"), now));
    }
}
