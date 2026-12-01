//! Codex sign-ins, beside Claude's: the hub keeps each Codex account's credential and sends it, sealed, to the nodes
//! that opted in; each of those signs Codex in with it.
//!
//! Two kinds of credential, both long-lived and safe to use on many machines at once, with nothing to refresh:
//! - an OpenAI Platform **API key** (`sk-…`), billed per token;
//! - a **Codex access token** (ChatGPT Business and Enterprise workspaces, made at chatgpt.com/admin/access-tokens,
//!   valid for the days its maker chose), which runs as its maker.
//!
//! A ChatGPT sign-in (Plus or Pro) isn't one of them: its refresh token works once, so whichever machine refreshes it
//! first signs the others out. Each machine signs in to that by hand.
//!
//! A node applies a sign-in only with `codex: true` in its own config, so a hub can never take over a machine's own
//! sign-in without that machine saying so. It signs in through Codex's own command (`codex login --with-api-key` or
//! `--with-access-token`, the secret on stdin), so the credential lands wherever Codex keeps it (its `auth.json` or the
//! keyring), and remembers in `codex-managed.json` (no secret: a digest of it) which sign-in it made, so it signs out
//! only that one. Codex's daemon reads its sign-in once, when it starts, so the node then touches
//! [`signal_file`]: the harness plugin restarts the daemon once no thread is working.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

pub const BUNDLE: &str = "claude-auth-manager/codex";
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
}

impl Kind {
    /// `codex login`'s flag that reads this kind from stdin.
    fn login_flag(self) -> &'static str {
        match self {
            Kind::ApiKey => "--with-api-key",
            Kind::AccessToken => "--with-access-token",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Kind::ApiKey => "API key",
            Kind::AccessToken => "access token",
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
    /// When an access token stops working, as its maker chose; None when not given (API keys don't expire).
    #[serde(default)]
    pub expires_at: Option<Timestamp>,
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
}

/// The secret as pasted, checked: one line of printable characters, of a plausible length, and an API key that looks
/// like one (Platform keys start `sk-`). Never echoes the secret in its errors.
pub fn check_secret(kind: Kind, pasted: &str) -> Result<String, String> {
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

/// The bundle's accounts: every one that hasn't expired.
pub fn bundle(accounts: &BTreeMap<u32, Account>, now: Timestamp) -> Vec<Delivered> {
    accounts
        .iter()
        .filter(|(_, a)| a.expires_at.is_none_or(|e| e > now))
        .map(|(n, a)| Delivered {
            number: *n,
            kind: a.kind,
            secret: a.secret.clone(),
            label: a.label.clone(),
            expires_at: a.expires_at,
        })
        .collect()
}

/// An account as the page shows it: never its secret, only its last four characters.
pub fn shown(number: u32, a: &Account, now: Timestamp, machines: &[Value]) -> Value {
    let left = days_left(a.expires_at, now);
    json!({"number": number, "kind": a.kind, "label": a.label, "last4": last4(&a.secret), "addedAt": a.added_at,
        "expiresAt": a.expires_at, "daysLeft": left, "expired": left.is_some_and(|d| d < 0),
        "warn": left.is_some_and(|d| d < WARN_DAYS), "machines": machines})
}

/// What's wrong with the hub's Codex accounts and the machines' sign-ins, for its heartbeat: an expired account, and
/// a machine whose last check failed. (One that expires soon is only warned about, on the page.)
pub fn problems(accounts: &BTreeMap<u32, Account>, health: &BTreeMap<String, Value>, now: Timestamp) -> Vec<String> {
    let mut out = vec![];
    for (n, a) in accounts {
        if a.expires_at.is_some_and(|e| e <= now) {
            out.push(format!("Codex account {n}'s {} has expired", a.kind.title()));
        }
    }
    for (node, h) in health {
        if h["ok"] == false {
            let why = h["error"].as_str().unwrap_or("no reason given");
            out.push(format!("Codex on {node} doesn't work with its sign-in: {why}"));
        }
    }
    out
}

// ------------------------------------------------------------------ the node half

/// A node's Codex settings, from its claude-auth-manager config.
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
}

/// What applying a bundle did.
#[derive(Debug, Clone, PartialEq)]
pub enum Applied {
    /// The machine didn't opt in (`codex: true`): nothing was touched.
    NotOptedIn,
    /// Signed in with account `n`.
    SignedIn(u32),
    /// Already signed in with that very credential.
    Unchanged(u32),
    /// Its account left the bundle: the sign-in the hub made was signed out.
    SignedOut,
    /// Its account isn't in the bundle, and the hub never signed it in: left as it is.
    Missing,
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

/// Apply a delivered bundle on this node: sign Codex in with this machine's account, or sign out the sign-in the hub
/// made when its account left the bundle.
pub async fn apply(cfg: &NodeCfg, delivered: &[Delivered]) -> Result<Applied, String> {
    if !cfg.enabled {
        return Ok(Applied::NotOptedIn);
    }
    let had = managed(cfg);
    let Some(item) = delivered.iter().find(|d| d.number == cfg.account) else {
        if had.is_none() {
            return Ok(Applied::Missing);
        }
        run(&cfg.bin, &["logout"], None, None).await?;
        let _ = std::fs::remove_file(managed_path(cfg));
        touch_signal(cfg);
        return Ok(Applied::SignedOut);
    };
    let fp = fingerprint(&item.secret);
    if had.as_ref().is_some_and(|m| m.fingerprint == fp && m.number == item.number) {
        return Ok(Applied::Unchanged(item.number));
    }
    run(&cfg.bin, &["login", item.kind.login_flag()], Some(&format!("{}\n", item.secret)), None).await?;
    let m = Managed {
        number: item.number,
        kind: item.kind,
        fingerprint: fp,
        last4: last4(&item.secret),
        expires_at: item.expires_at,
        applied_at: Timestamp::now(),
    };
    std::fs::create_dir_all(&cfg.state).map_err(|e| e.to_string())?;
    std::fs::write(managed_path(cfg), serde_json::to_vec_pretty(&m).unwrap_or_default()).map_err(|e| e.to_string())?;
    touch_signal(cfg);
    Ok(Applied::SignedIn(item.number))
}

/// The node's window for these secrets ended (`sync/forget`): sign out the sign-in the hub made, and only that one.
pub async fn forget(cfg: &NodeCfg) -> Result<bool, String> {
    if managed(cfg).is_none() {
        return Ok(false);
    }
    run(&cfg.bin, &["logout"], None, None).await?;
    let _ = std::fs::remove_file(managed_path(cfg));
    touch_signal(cfg);
    Ok(true)
}

/// The `codex.account` reading for this node: whether it opted in, the account the hub signed it in with (its number,
/// kind, last four characters) and Codex's own word on its sign-in (`codex login status`).
pub async fn account_reading(cfg: &NodeCfg, node: &str) -> Value {
    let status = match run(&cfg.bin, &["login", "status"], None, None).await {
        // Codex writes it all to stderr, sometimes after a warning about its own setup.
        Ok(t) | Err(t) => t
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with("WARNING"))
            .unwrap_or_default()
            .to_string(),
    };
    let m = managed(cfg);
    json!({"kind": ACCOUNT_KIND, "key": node, "at": Timestamp::now().to_string(), "data": {
        "optedIn": cfg.enabled, "managed": m.is_some(), "number": m.as_ref().map(|m| m.number),
        "credential": m.as_ref().map(|m| m.kind), "last4": m.as_ref().map(|m| m.last4.clone()),
        "expiresAt": m.as_ref().and_then(|m| m.expires_at), "status": status}})
}

/// Whether Codex works with the sign-in the hub made: one tiny `codex exec` in an empty folder, nothing kept. The
/// `codex.token_health` reading, or None when the hub made no sign-in here.
pub async fn check(cfg: &NodeCfg, node: &str) -> Option<Value> {
    let m = managed(cfg)?;
    let dir = std::env::temp_dir().join(format!("fleetlayer-codex-check-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let r = run(
        &cfg.bin,
        &["exec", "--skip-git-repo-check", "--ephemeral", "--sandbox", "read-only", "Reply with the word OK."],
        None,
        Some(&dir),
    )
    .await;
    let _ = std::fs::remove_dir_all(&dir);
    let version = run(&cfg.bin, &["--version"], None, None).await.unwrap_or_default().trim().to_string();
    let (ok, error) = match r {
        Ok(_) => (true, None),
        Err(e) => (false, Some(e)),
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
        };
        accounts.insert(1, a(Kind::ApiKey, KEY, None));
        accounts.insert(2, a(Kind::AccessToken, TOKEN, Some(10)));
        accounts.insert(3, a(Kind::AccessToken, "eyJh.eyJz.expiredaaaaaaaaaaaaaaaaaaaaa", Some(-1)));
        let b = bundle(&accounts, now);
        assert_eq!(b.iter().map(|d| d.number).collect::<Vec<_>>(), [1, 2]);
        let page = shown(2, &accounts[&2], now, &[]);
        assert!(!page.to_string().contains(TOKEN));
        assert_eq!((page["last4"].as_str(), page["warn"].as_bool()), (Some("mnop"), Some(true)));
        let p = problems(&accounts, &BTreeMap::from([("server".into(), json!({"ok": false, "error": "401"}))]), now);
        assert_eq!(p.len(), 2, "{p:?}");
        assert!(p[0].contains("account 3") && p[1].contains("server"));
    }

    /// A fake `codex` that records each run's arguments and stdin, and fails a login when told to.
    fn fake_codex(dir: &Path) -> String {
        use std::os::unix::fs::PermissionsExt;
        let bin = dir.join("codex");
        let log = dir.join("runs.log");
        std::fs::write(
            &bin,
            format!(
                "#!/bin/sh\necho \"$*\" >> {log}\nif [ \"$1\" = login ] && [ \"$2\" != status ]; then read s; echo \"stdin=$s\" >> {log}; \
                 [ -f {dir}/refuse ] && {{ echo 'Error: invalid key' >&2; exit 1; }}; fi\n\
                 [ \"$1\" = login ] && [ \"$2\" = status ] && {{ echo 'WARNING: proceeding' >&2; echo 'Logged in using an API key' >&2; }}\nexit 0\n",
                log = log.display(),
                dir = dir.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        bin.display().to_string()
    }

    fn runs(dir: &Path) -> String {
        std::fs::read_to_string(dir.join("runs.log")).unwrap_or_default()
    }

    fn delivered(number: u32, kind: Kind, secret: &str) -> Delivered {
        Delivered { number, kind, secret: secret.into(), label: None, expires_at: None }
    }

    #[tokio::test]
    async fn a_node_signs_codex_in_only_when_it_opted_in_and_signs_out_only_what_the_hub_signed_in() {
        let d = tempfile::tempdir().unwrap();
        let cfg = |enabled| NodeCfg {
            enabled,
            account: 2,
            bin: fake_codex(d.path()),
            state: d.path().join("state"),
            signal: d.path().join("signal"),
        };
        let bundle = vec![delivered(1, Kind::ApiKey, KEY), delivered(2, Kind::AccessToken, TOKEN)];
        // Not opted in: nothing runs, nothing is kept.
        assert_eq!(apply(&cfg(false), &bundle).await.unwrap(), Applied::NotOptedIn);
        assert_eq!(runs(d.path()), "");
        // Opted in: its own account, the secret on stdin and never in the arguments.
        assert_eq!(apply(&cfg(true), &bundle).await.unwrap(), Applied::SignedIn(2));
        let r = runs(d.path());
        assert!(r.contains("login --with-access-token\n") && r.contains(&format!("stdin={TOKEN}")), "{r}");
        let m = managed(&cfg(true)).unwrap();
        assert_eq!((m.number, m.kind, m.last4.as_str()), (2, Kind::AccessToken, "mnop"));
        assert!(!std::fs::read_to_string(d.path().join("state/codex-managed.json")).unwrap().contains(TOKEN));
        assert!(d.path().join("signal").exists(), "the harness plugin is told");
        // The same again: nothing runs.
        std::fs::remove_file(d.path().join("runs.log")).unwrap();
        assert_eq!(apply(&cfg(true), &bundle).await.unwrap(), Applied::Unchanged(2));
        assert_eq!(runs(d.path()), "");
        // Its account leaves the bundle: the hub's sign-in is signed out, once.
        assert_eq!(apply(&cfg(true), &bundle[..1]).await.unwrap(), Applied::SignedOut);
        assert_eq!(runs(d.path()), "logout\n");
        assert_eq!(apply(&cfg(true), &bundle[..1]).await.unwrap(), Applied::Missing);
        assert!(!forget(&cfg(true)).await.unwrap(), "nothing of the hub's to forget");
        assert_eq!(runs(d.path()), "logout\n", "a sign-in the hub didn't make is never signed out");
    }

    #[tokio::test]
    async fn a_refused_login_is_reported_and_nothing_is_remembered() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("refuse"), "").unwrap();
        let cfg = NodeCfg {
            enabled: true,
            account: 1,
            bin: fake_codex(d.path()),
            state: d.path().join("state"),
            signal: d.path().join("signal"),
        };
        let e = apply(&cfg, &[delivered(1, Kind::ApiKey, KEY)]).await.unwrap_err();
        assert!(e.contains("invalid key") && !e.contains(KEY), "{e}");
        assert!(managed(&cfg).is_none() && !d.path().join("signal").exists());
        // Forget after a sign-in signs out.
        std::fs::remove_file(d.path().join("refuse")).unwrap();
        apply(&cfg, &[delivered(1, Kind::ApiKey, KEY)]).await.unwrap();
        assert!(forget(&cfg).await.unwrap());
        assert!(runs(d.path()).ends_with("logout\n") && managed(&cfg).is_none());
        let reading = account_reading(&cfg, "laptop").await;
        assert_eq!(
            (reading["data"]["managed"].as_bool(), reading["data"]["status"].as_str()),
            (Some(false), Some("Logged in using an API key"))
        );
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
