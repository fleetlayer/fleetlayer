//! The hub's ChatGPT sign-ins for Codex (Plus or Pro). The hub signs in itself, through Codex's own app-server and
//! its device code: the person opens OpenAI's page, enters the code the hub shows, and Codex keeps the sign-in in a
//! folder of the hub's own (`<hub>/codex-chatgpt/<name>`, `CODEX_HOME`). Its refresh token works once, so it never
//! leaves that folder, and only the hub refreshes, through Codex again (`account/read` with `refreshToken`). Machines
//! get the access token (it lasts about ten days) with no refresh token (`codex.rs`): Codex runs on that and never
//! tries to refresh it, and a refresh here doesn't cancel the tokens handed out before.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use base64::Engine;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

/// The hub renews a sign-in's access token once it has fewer days left than this (each lasts about ten), so the
/// machines always hold one with days to spare.
pub const RENEW_DAYS: i64 = 7;
/// A sign-in the hub couldn't renew is a problem in its heartbeat once its token has fewer days left than this.
pub const ALERT_DAYS: i64 = 5;
/// A failed renewal is tried again after this long; a machine's failed check asks for one no sooner either.
pub const RETRY: SignedDuration = SignedDuration::from_hours(1);
/// How long the person has to enter the code.
pub const SIGNIN_WITHIN: Duration = Duration::from_secs(15 * 60);
const CALL_WITHIN: Duration = Duration::from_secs(60);

/// What the hub keeps of a ChatGPT sign-in, beside its access token (the account's `secret`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Held {
    /// Codex's `tokens` from its `auth.json`, without the refresh token (which stays in `home`).
    pub tokens: Value,
    /// Its Codex folder's name under `<hub>/codex-chatgpt/`.
    pub home: String,
    /// The ChatGPT plan, as Codex reads it (`plus`, `pro`).
    #[serde(default)]
    pub plan: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub refreshed_at: Option<Timestamp>,
    /// The last renewal that failed, and why; cleared by one that works.
    #[serde(default)]
    pub refresh_error: Option<String>,
    #[serde(default)]
    pub tried_at: Option<Timestamp>,
}

/// A sign-in as Codex holds it now.
#[derive(Debug, Clone, PartialEq)]
pub struct SignedIn {
    pub access: String,
    pub tokens: Value,
    pub expires_at: Option<Timestamp>,
    pub plan: Option<String>,
    pub email: Option<String>,
}

/// The folder all of the hub's ChatGPT sign-ins live in.
pub fn root(hub_dir: &Path) -> PathBuf {
    hub_dir.join("codex-chatgpt")
}

/// A new folder for one sign-in (0700), with Codex set to keep the sign-in in its `auth.json` there, never the
/// system keyring the hub's other sign-ins might share. Answers its name.
pub fn new_home(hub_dir: &Path) -> std::io::Result<String> {
    let name = format!("{}-{:08x}", Timestamp::now().as_second(), rand_u32());
    let dir = root(hub_dir).join(&name);
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(root(hub_dir), std::fs::Permissions::from_mode(0o700))?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    }
    std::fs::write(dir.join("config.toml"), "cli_auth_credentials_store = \"file\"\n")?;
    Ok(name)
}

fn rand_u32() -> u32 {
    let mut b = [0u8; 4];
    // A name, not a secret: the clock's nanoseconds do if the system's randomness can't be read.
    if std::fs::File::open("/dev/urandom").and_then(|mut f| std::io::Read::read_exact(&mut f, &mut b)).is_err() {
        return Timestamp::now().subsec_nanosecond().unsigned_abs();
    }
    u32::from_le_bytes(b)
}

/// When a JWT stops working (its `exp`), when it says.
pub fn jwt_expiry(token: &str) -> Option<Timestamp> {
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    let claims: Value = serde_json::from_slice(&bytes).ok()?;
    Timestamp::from_second(claims["exp"].as_i64()?).ok()
}

/// The sign-in Codex keeps in `home`: its access token, and its tokens without the refresh token.
pub fn read(home: &Path) -> Result<(String, Value, Option<Timestamp>), String> {
    let bytes = std::fs::read(home.join("auth.json")).map_err(|e| format!("reading Codex's sign-in: {e}"))?;
    let auth: Value = serde_json::from_slice(&bytes).map_err(|e| format!("reading Codex's sign-in: {e}"))?;
    let mut tokens = auth["tokens"].clone();
    let access = tokens["access_token"]
        .as_str()
        .filter(|t| !t.is_empty())
        .ok_or("Codex has no ChatGPT sign-in there")?
        .to_string();
    if let Some(t) = tokens.as_object_mut() {
        t.remove("refresh_token");
    }
    let expires = jwt_expiry(&access);
    Ok((access, tokens, expires))
}

/// Whether a sign-in is due a renewal: its token has fewer than [`RENEW_DAYS`] left (or its expiry can't be read), or
/// a machine's check failed with it since it was last renewed; never within [`RETRY`] of the last try.
pub fn due(held: &Held, expires_at: Option<Timestamp>, machine_failed_at: Option<Timestamp>, now: Timestamp) -> bool {
    if held.tried_at.is_some_and(|t| now.duration_since(t) < RETRY) {
        return false;
    }
    let short = expires_at.is_none_or(|e| e.duration_since(now) < SignedDuration::from_hours(24 * RENEW_DAYS));
    let failed = machine_failed_at.is_some_and(|f| held.refreshed_at.is_none_or(|r| f > r));
    short || failed
}

/// One `codex app-server` on stdio: requests and their answers, and the notifications that come between.
pub struct AppServer<R, W> {
    lines: tokio::io::Lines<BufReader<R>>,
    out: W,
    next: u64,
    notes: VecDeque<Value>,
    _child: Option<tokio::process::Child>,
}

/// Start `codex app-server` for the sign-in in `home`, with nothing of the hub's own Codex settings.
pub async fn start(
    bin: &str,
    home: &Path,
) -> Result<AppServer<tokio::process::ChildStdout, tokio::process::ChildStdin>, String> {
    let mut child = tokio::process::Command::new(bin)
        .arg("app-server")
        .env("CODEX_HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("couldn't run {bin}: {e}"))?;
    let (Some(out), Some(input)) = (child.stdin.take(), child.stdout.take()) else {
        return Err("couldn't talk to Codex".into());
    };
    let mut s = AppServer::new(input, out);
    s._child = Some(child);
    s.initialize().await?;
    Ok(s)
}

impl<R: AsyncRead + Unpin, W: AsyncWrite + Unpin> AppServer<R, W> {
    pub fn new(input: R, out: W) -> Self {
        Self { lines: BufReader::new(input).lines(), out, next: 1, notes: VecDeque::new(), _child: None }
    }

    async fn send(&mut self, v: Value) -> Result<(), String> {
        let line = format!("{v}\n");
        self.out.write_all(line.as_bytes()).await.map_err(|e| format!("Codex closed: {e}"))?;
        self.out.flush().await.map_err(|e| format!("Codex closed: {e}"))
    }

    /// The next message from Codex. A request it makes of the hub is refused: the hub offers nothing.
    async fn message(&mut self) -> Result<Value, String> {
        loop {
            let line = self.lines.next_line().await.map_err(|e| e.to_string())?.ok_or("Codex stopped")?;
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            if v.get("method").is_some() && v.get("id").is_some() {
                let no = json!({"jsonrpc": "2.0", "id": v["id"], "error": {"code": -32601, "message": "not here"}});
                self.send(no).await?;
                continue;
            }
            return Ok(v);
        }
    }

    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next;
        self.next += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).await?;
        let answer = tokio::time::timeout(CALL_WITHIN, async {
            loop {
                let v = self.message().await?;
                if v["id"] == id {
                    return Ok::<_, String>(v);
                }
                if v.get("method").is_some() {
                    self.notes.push_back(v);
                }
            }
        })
        .await
        .map_err(|_| format!("Codex didn't answer {method} within a minute"))??;
        match answer.get("error") {
            Some(e) => Err(format!("Codex refused {method}: {}", e["message"].as_str().unwrap_or("no reason given"))),
            None => Ok(answer["result"].clone()),
        }
    }

    /// The next `method` notification, within `within`.
    pub async fn wait_for(&mut self, method: &str, within: Duration) -> Result<Value, String> {
        if let Some(i) = self.notes.iter().position(|n| n["method"] == method) {
            return Ok(self.notes.remove(i).map(|n| n["params"].clone()).unwrap_or_default());
        }
        tokio::time::timeout(within, async {
            loop {
                let v = self.message().await?;
                if v["method"] == method {
                    return Ok::<_, String>(v["params"].clone());
                }
            }
        })
        .await
        .map_err(|_| "the code wasn't entered in time".to_string())?
    }

    async fn initialize(&mut self) -> Result<(), String> {
        let info = json!({"name": "fleetlayer-hub", "title": "Fleetlayer AI auth hub",
            "version": env!("CARGO_PKG_VERSION")});
        self.call("initialize", json!({"clientInfo": info})).await?;
        self.send(json!({"jsonrpc": "2.0", "method": "initialized", "params": {}})).await
    }

    /// Start a device-code sign-in: the page to open and the code to enter there.
    pub async fn begin(&mut self) -> Result<(String, String, String), String> {
        let r = self.call("account/login/start", json!({"type": "chatgptDeviceCode"})).await?;
        let text = |k: &str| r[k].as_str().filter(|s| !s.is_empty()).map(str::to_string);
        match (text("verificationUrl"), text("userCode"), text("loginId")) {
            (Some(url), Some(code), Some(id)) => Ok((url, code, id)),
            _ => Err("Codex didn't give a code to enter: is it older than 0.172?".into()),
        }
    }

    /// Wait for the person to enter the code; Err with Codex's reason when the sign-in failed.
    pub async fn finish(&mut self, login_id: &str, within: Duration) -> Result<(), String> {
        let deadline = tokio::time::Instant::now() + within;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let done = self.wait_for("account/login/completed", left).await?;
            if done["loginId"].as_str().is_some_and(|id| id != login_id) {
                continue;
            }
            return if done["success"] == true {
                Ok(())
            } else {
                Err(done["error"].as_str().unwrap_or("the sign-in didn't complete").to_string())
            };
        }
    }

    /// The account Codex is signed in to (its plan and email), renewing its token first when `renew`.
    pub async fn account(&mut self, renew: bool) -> Result<(Option<String>, Option<String>), String> {
        let r = self.call("account/read", if renew { json!({"refreshToken": true}) } else { json!({}) }).await?;
        let a = &r["account"];
        if a["type"] != "chatgpt" {
            return Err("Codex isn't signed in to ChatGPT there".into());
        }
        Ok((a["planType"].as_str().map(str::to_string), a["email"].as_str().map(str::to_string)))
    }
}

/// The sign-in in `home`, held while it's renewed or signed out: its refresh token works once, so two renewals at
/// once (two hubs on one folder) would use it twice, and OpenAI may take that as reuse and end the sign-in. None while
/// another holds it.
pub fn lock(home: &Path) -> Option<std::fs::File> {
    let f = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(home.join(".fleetlayer-lock"))
        .ok()?;
    f.try_lock().ok()?;
    Some(f)
}

/// [`lock`], waiting up to a second for it. A free lock can look held for a moment: a process another thread is
/// starting holds a copy of every open file, the lock's included, until it runs its program (where spawning forks, as
/// on macOS). The hub starts Codex for several sign-ins at once, so without the wait a renewal could be skipped for
/// nothing.
pub async fn lock_soon(home: &Path) -> Option<std::fs::File> {
    for _ in 0..20 {
        if let Some(f) = lock(home) {
            return Some(f);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    lock(home)
}

/// Renew the sign-in in `home` through Codex: Err unless Codex holds a new access token afterwards.
pub async fn renew(bin: &str, home: &Path) -> Result<SignedIn, String> {
    let _held = lock_soon(home).await.ok_or("another renewal of this sign-in is running")?;
    let (before, _, _) = read(home)?;
    let mut s = start(bin, home).await?;
    let (plan, email) = s.account(true).await?;
    drop(s);
    let (access, tokens, expires_at) = read(home)?;
    if access == before {
        return Err("Codex didn't renew the sign-in".into());
    }
    Ok(SignedIn { access, tokens, expires_at, plan, email })
}

/// The sign-in's usage as Codex reads it (`account/read` and `account/rateLimits/read`), and the sign-in itself when
/// Codex renewed it while answering (its token was near its end). Held like a renewal, since Codex may spend the
/// refresh token; Err while a renewal or another read holds it.
pub async fn usage(bin: &str, home: &Path) -> Result<(Value, Value, Option<SignedIn>), String> {
    let _held = lock_soon(home).await.ok_or("a renewal of this sign-in is running")?;
    let (before, _, _) = read(home)?;
    let mut s = start(bin, home).await?;
    let account = s.call("account/read", json!({})).await?;
    let limits = s.call("account/rateLimits/read", json!({})).await?;
    drop(s);
    let (access, tokens, expires_at) = read(home)?;
    let a = &account["account"];
    let renewed = (access != before).then(|| SignedIn {
        access,
        tokens,
        expires_at,
        plan: a["planType"].as_str().map(str::to_string),
        email: a["email"].as_str().map(str::to_string),
    });
    Ok((account, limits, renewed))
}

/// What Codex holds in `home` after a sign-in, with its plan and email.
pub fn signed_in(home: &Path, plan: Option<String>, email: Option<String>) -> Result<SignedIn, String> {
    let (access, tokens, expires_at) = read(home)?;
    Ok(SignedIn { access, tokens, expires_at, plan, email })
}

/// Sign the hub out of a ChatGPT sign-in for good: Codex revokes it at OpenAI (so every token the machines hold stops
/// working too), and its folder goes.
pub async fn forget(bin: &str, hub_dir: &Path, name: &str) {
    let home = root(hub_dir).join(name);
    // Never while a renewal holds it: wait for that to finish (it takes seconds).
    let mut held = None;
    for _ in 0..60 {
        held = lock(&home);
        if held.is_some() || !home.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let out = tokio::time::timeout(
        CALL_WITHIN,
        tokio::process::Command::new(bin)
            .arg("logout")
            .env("CODEX_HOME", &home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .status(),
    )
    .await;
    if !matches!(out, Ok(Ok(s)) if s.success()) {
        tracing::warn!("codex logout for a removed ChatGPT sign-in didn't finish: its folder goes anyway");
    }
    // Only a name the hub made (no path in it), under its own folder.
    drop(held);
    if !name.is_empty() && !name.contains(['/', '\\']) && name != ".." && name != "." {
        let _ = std::fs::remove_dir_all(home);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jwt(claims: Value) -> String {
        let b = |v: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v);
        format!("{}.{}.{}", b(br#"{"alg":"none"}"#), b(claims.to_string().as_bytes()), b(b"signature"))
    }

    #[test]
    fn the_sign_in_is_read_without_its_refresh_token_and_with_its_expiry() {
        let dir = tempfile::tempdir().unwrap();
        let access = jwt(json!({"exp": 1_800_000_000}));
        let auth = json!({"auth_mode": "chatgpt", "tokens": {"id_token": jwt(json!({"exp": 1})), "access_token": access,
            "refresh_token": "never-leaves-the-hub", "account_id": "acct"}, "last_refresh": "2026-12-10T00:00:00Z"});
        std::fs::write(dir.path().join("auth.json"), auth.to_string()).unwrap();
        let (a, tokens, exp) = read(dir.path()).unwrap();
        assert_eq!(a, access);
        assert!(tokens.get("refresh_token").is_none(), "{tokens}");
        assert_eq!(tokens["account_id"], "acct");
        assert_eq!(exp, Some(Timestamp::from_second(1_800_000_000).unwrap()));
        std::fs::write(dir.path().join("auth.json"), json!({"OPENAI_API_KEY": "sk-x"}).to_string()).unwrap();
        assert!(read(dir.path()).is_err(), "an API key isn't a ChatGPT sign-in");
        assert_eq!(jwt_expiry("not.a-jwt.at-all"), None);
    }

    #[test]
    fn one_renewal_at_a_time_holds_the_sign_in() {
        let dir = tempfile::tempdir().unwrap();
        let first = lock(dir.path()).expect("free");
        assert!(lock(dir.path()).is_none(), "held");
        drop(first);
        // Another test may be starting a process right now, which holds a copy of the lock's file until it runs its
        // program (see lock_soon), so give it the same second the hub does.
        let again = (0..20).find_map(|_| {
            lock(dir.path()).or_else(|| {
                std::thread::sleep(Duration::from_millis(50));
                None
            })
        });
        assert!(again.is_some(), "free again");
    }

    #[test]
    fn a_sign_in_is_renewed_a_week_before_its_token_ends_or_when_a_machine_fails_with_it() {
        let now = Timestamp::now();
        let h = |hours: i64| now + SignedDuration::from_hours(hours);
        let held = Held {
            tokens: json!({}),
            home: "x".into(),
            plan: None,
            email: None,
            refreshed_at: Some(h(-24)),
            refresh_error: None,
            tried_at: Some(h(-24)),
        };
        assert!(!due(&held, Some(h(9 * 24)), None, now), "nine days left");
        assert!(due(&held, Some(h(6 * 24)), None, now), "six days left");
        assert!(due(&held, None, None, now), "an expiry it can't read");
        assert!(due(&held, Some(h(9 * 24)), Some(h(-1)), now), "a machine failed since the last renewal");
        assert!(!due(&held, Some(h(9 * 24)), Some(h(-48)), now), "a failure from before it");
        let just_tried = Held { tried_at: Some(h(0) - SignedDuration::from_mins(10)), ..held };
        assert!(!due(&just_tried, Some(h(1)), Some(h(0)), now), "not within the hour after a try");
    }

    #[tokio::test]
    async fn the_device_code_sign_in_shows_its_code_and_waits_for_codex_to_say_it_completed() {
        let (hub_end, codex_end) = tokio::io::duplex(64 * 1024);
        let (from_codex, to_codex) = tokio::io::split(hub_end);
        let fake = tokio::spawn(async move {
            let (input, mut out) = tokio::io::split(codex_end);
            let mut lines = BufReader::new(input).lines();
            let mut said = vec![];
            while let Ok(Some(line)) = lines.next_line().await {
                let v: Value = serde_json::from_str(&line).unwrap();
                said.push(v["method"].as_str().unwrap_or_default().to_string());
                let reply = |result: Value| format!("{}\n", json!({"id": v["id"], "result": result}));
                let text = match v["method"].as_str() {
                    Some("initialize") => reply(json!({"userAgent": "codex"})),
                    Some("account/login/start") => {
                        assert_eq!(v["params"]["type"], "chatgptDeviceCode");
                        // A request of the hub's comes first, and another sign-in's completion.
                        let ask = json!({"id": 9, "method": "item/tool/call", "params": {}});
                        let other = json!({"method": "account/login/completed", "params": {"loginId": "other", "success": false}});
                        let done =
                            json!({"method": "account/login/completed", "params": {"loginId": "l1", "success": true}});
                        format!(
                            "{ask}\n{}{other}\n{done}\n",
                            reply(json!({"type": "chatgptDeviceCode", "loginId": "l1",
                            "verificationUrl": "https://auth.openai.com/codex/device", "userCode": "ABCD-1234"}))
                        )
                    }
                    Some("account/read") => reply(json!({"account": {"type": "chatgpt", "email": "robin@example.com",
                        "planType": "pro"}, "requiresOpenaiAuth": true})),
                    _ => continue,
                };
                out.write_all(text.as_bytes()).await.unwrap();
            }
            said
        });
        let mut s = AppServer::new(from_codex, to_codex);
        s.initialize().await.unwrap();
        let (url, code, id) = s.begin().await.unwrap();
        assert_eq!(
            (url.as_str(), code.as_str(), id.as_str()),
            ("https://auth.openai.com/codex/device", "ABCD-1234", "l1")
        );
        s.finish(&id, Duration::from_secs(5)).await.unwrap();
        assert_eq!(s.account(false).await.unwrap(), (Some("pro".into()), Some("robin@example.com".into())));
        drop(s);
        let said = fake.await.unwrap();
        assert_eq!(
            said,
            ["initialize", "initialized", "account/login/start", "", "account/read"],
            "the request refused"
        );
    }

    /// A fake `codex app-server`: answers each request by its method, and on `account/read` takes `renewed.json` as its
    /// sign-in when there is one, as Codex does when it renews a token while answering.
    fn fake_app_server(dir: &Path) -> String {
        let src = dir.join("codex.src");
        let bin = dir.join("codex");
        let script = "#!/bin/sh\nwhile IFS= read -r line; do\n  id=$(printf '%s' \"$line\" | sed -n 's/.*\"id\":\\([0-9]*\\).*/\\1/p')\n  \
            [ -z \"$id\" ] && continue\n  case \"$line\" in\n    \
            *'\"account/rateLimits/read\"'*) printf '{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":{\"accountId\":\"acct-1\",\
            \"rateLimits\":{\"primary\":{\"usedPercent\":30,\"windowDurationMins\":10080}}}}\\n' \"$id\";;\n    \
            *'\"account/read\"'*) [ -f \"$CODEX_HOME/renewed.json\" ] && mv \"$CODEX_HOME/renewed.json\" \"$CODEX_HOME/auth.json\"\n      \
            printf '{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":{\"account\":{\"type\":\"chatgpt\",\"email\":\"robin@example.com\",\
            \"planType\":\"pro\"}}}\\n' \"$id\";;\n    \
            *) printf '{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":{}}\\n' \"$id\";;\n  esac\ndone\n";
        std::fs::write(&src, script).unwrap();
        // Installed by a child process (as the other fakes are), so no test thread's fork holds it open for writing.
        let ok = std::process::Command::new("install").arg("-m").arg("755").arg(&src).arg(&bin).status().unwrap();
        assert!(ok.success());
        bin.display().to_string()
    }

    #[tokio::test]
    async fn a_sign_ins_usage_is_read_under_its_lock_and_a_token_codex_renewed_meanwhile_is_kept() {
        let d = tempfile::tempdir().unwrap();
        let bin = fake_app_server(d.path());
        let home = d.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let auth =
            |access: &str| json!({"tokens": {"access_token": access, "refresh_token": "r", "account_id": "acct-1"}});
        let first = jwt(json!({"exp": 1_800_000_000}));
        std::fs::write(home.join("auth.json"), auth(&first).to_string()).unwrap();

        let (account, limits, renewed) = usage(&bin, &home).await.unwrap();
        assert!(renewed.is_none(), "Codex kept the same token");
        let r = fleetlayer_plugin::codex_usage::reading(&account, &limits, "poll").unwrap();
        assert_eq!((r.kind.as_str(), r.key.as_str()), ("codex.usage", "acct-1"));
        assert_eq!((r.data["source"].as_str(), r.data["tier"].as_str()), (Some("poll"), Some("pro")));
        assert_eq!(r.data["sevenDay"]["pct"], 30.0);

        // Codex renewed the token while answering: the new one comes back, without its refresh token.
        let second = jwt(json!({"exp": 1_900_000_000}));
        std::fs::write(home.join("renewed.json"), auth(&second).to_string()).unwrap();
        let (_, _, renewed) = usage(&bin, &home).await.unwrap();
        let s = renewed.expect("the renewed sign-in");
        assert_eq!(s.access, second);
        assert!(s.tokens.get("refresh_token").is_none());
        assert_eq!((s.plan.as_deref(), s.email.as_deref()), (Some("pro"), Some("robin@example.com")));

        // A renewal holds the sign-in: the read waits for the next round instead of starting Codex beside it.
        let held = lock_soon(&home).await.unwrap();
        assert!(usage(&bin, &home).await.is_err());
        drop(held);
    }
}
