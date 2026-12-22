//! Reading cookies from the person's running, signed-in Chrome through Fleetlayer for Chrome, the extension the shared
//! browser tool uses: no cookie file, no Keychain, no privacy grant. Playwright MCP's `browser_cookie_list` tool
//! (behind `--caps=storage`) returns HttpOnly cookies too.
//!
//! The Playwright MCP process here is this plugin's own: started for one read, with `--caps=storage`, and stopped right
//! after, its one blank tab closed. It's never shared or offered as a tool. The agent-facing browser tool must never
//! have storage capabilities, or every agent allowed the browser could read every cookie (the node refuses to share a
//! tool configured with them).
//!
//! Playwright MCP's connect page names its own extension's ID. Like the shared browser tool, the read goes through the
//! node's browser bridge (`fleetlayer-node browser-bridge`, run by Fleetlayer's Chrome opener), which sends the page to
//! Fleetlayer for Chrome's ID instead: the Chrome Web Store's copy unless `extension:` names another (sc-13382).
//!
//! `browser_cookie_list` answers `name=value (domain: d, path: p)` lines: no expiry or flags, so a cookie read this
//! way has `expires: None`. Every cookie of the share's domains reaches this plugin's process on this machine (it asks
//! Chrome for each domain's cookies); the plugin keeps only the share's names, and only those leave the machine,
//! sealed.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::chrome::{Cookie, in_domains};

/// How to start Playwright MCP: the same install and extension token as the shared browser tool
/// (`docs/guides/browser.md`), with the defaults that guide uses.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Playwright {
    /// The `node` program (default `/opt/homebrew/bin/node` when it's there, else `node` on the PATH).
    #[serde(default)]
    pub node: Option<PathBuf>,
    /// Playwright MCP's `cli.js` (default `~/.local/share/browser-mcp/node_modules/@playwright/mcp/cli.js`).
    #[serde(default)]
    pub cli: Option<PathBuf>,
    /// Fleetlayer for Chrome's browser tool token (default `~/.config/fleetlayer/browser-token`, else the older
    /// `~/.config/browser-mcp/extension-token` when only that one is there).
    #[serde(default)]
    pub token_file: Option<PathBuf>,
    /// Chrome's executable. On macOS the default is Fleetlayer's Chrome opener
    /// (`~/.local/state/fleetlayer/open-chrome`, written when it's missing), which hands the connect page to the Chrome
    /// that's running so macOS doesn't ask about access to other apps' data at every read; it opens in the profile last
    /// used. Name Chrome's own binary here to open a set profile, at the price of that question each time.
    #[serde(default)]
    pub chrome: Option<PathBuf>,
    /// Fleetlayer for Chrome's extension ID: the Chrome Web Store's copy by default. Name the ID on the extension's card
    /// in `chrome://extensions` for a copy loaded from a folder, as the browser tool's `FLEETLAYER_CHROME_EXTENSION`.
    #[serde(default)]
    pub extension: Option<String>,
    /// The node's binary, whose browser bridge opens the connect page (default: the `fleetlayer-node` next to this
    /// plugin).
    #[serde(default)]
    pub bridge: Option<PathBuf>,
    /// Fleetlayer's Chrome opener and the bridge's log, filled in by [`Playwright::resolved`].
    #[serde(skip)]
    opener: Option<PathBuf>,
    #[serde(skip)]
    log: Option<PathBuf>,
}

/// Whether `id` is a Chrome extension's ID: 32 letters from a to p.
fn extension_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| (b'a'..=b'p').contains(&b))
}

impl Playwright {
    /// The settings with `~` expanded and the defaults filled in.
    pub fn resolved(&self, home: &Path) -> Playwright {
        let exp = |p: &Path| crate::expand(home, p);
        Playwright {
            node: Some(self.node.as_deref().map(exp).unwrap_or_else(|| {
                let brew = PathBuf::from("/opt/homebrew/bin/node");
                if brew.exists() { brew } else { PathBuf::from("node") }
            })),
            cli: Some(
                self.cli
                    .as_deref()
                    .map(exp)
                    .unwrap_or_else(|| home.join(".local/share/browser-mcp/node_modules/@playwright/mcp/cli.js")),
            ),
            token_file: Some(self.token_file.as_deref().map(exp).unwrap_or_else(|| {
                let new = home.join(".config/fleetlayer/browser-token");
                let old = home.join(".config/browser-mcp/extension-token");
                if !new.exists() && old.exists() { old } else { new }
            })),
            chrome: self
                .chrome
                .as_deref()
                .map(exp)
                .or_else(|| cfg!(target_os = "macos").then(|| fleetlayer_protocol::local::open_chrome_path(home))),
            extension: Some(
                self.extension
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| extension_id(id))
                    .unwrap_or(fleetlayer_protocol::local::CHROME_STORE_EXTENSION_ID)
                    .to_string(),
            ),
            bridge: self
                .bridge
                .as_deref()
                .map(exp)
                .or_else(|| std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join("fleetlayer-node")))),
            opener: Some(fleetlayer_protocol::local::open_chrome_path(home)),
            log: Some(home.join(".local/state/fleetlayer/cookies/bridge.log")),
        }
    }
}

/// The cookies in a `browser_cookie_list` answer. Lines that aren't cookies (headings, the code it ran) are skipped.
pub fn parse_list(text: &str) -> Vec<Cookie> {
    let mut out = vec![];
    for line in text.lines() {
        let Some(rest) = line.strip_suffix(')') else { continue };
        let Some((pair, attrs)) = rest.rsplit_once(" (domain: ") else { continue };
        let Some((domain, path)) = attrs.rsplit_once(", path: ") else { continue };
        let Some((name, value)) = pair.split_once('=') else { continue };
        if name.is_empty() || domain.is_empty() {
            continue;
        }
        out.push(Cookie {
            domain: domain.to_string(),
            name: name.to_string(),
            value: value.to_string(),
            path: path.to_string(),
            expires: None,
            secure: false,
            http_only: false,
            same_site: None,
        });
    }
    out
}

/// One MCP conversation with a Playwright MCP child over stdio.
struct Mcp {
    child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    stdout: tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    next: i64,
}

impl Mcp {
    async fn send(&mut self, method: &str, params: Value, notify: bool) -> Result<Value, String> {
        let mut msg = json!({"jsonrpc": "2.0", "method": method, "params": params});
        if !notify {
            self.next += 1;
            msg["id"] = json!(self.next);
        }
        let mut line = msg.to_string();
        line.push('\n');
        self.stdin.write_all(line.as_bytes()).await.map_err(|e| format!("talking to Playwright MCP: {e}"))?;
        if notify {
            return Ok(Value::Null);
        }
        loop {
            let line = self
                .stdout
                .next_line()
                .await
                .map_err(|e| format!("reading Playwright MCP: {e}"))?
                .ok_or("Playwright MCP stopped (is Fleetlayer for Chrome installed and on in Chrome?)")?;
            let Ok(m) = serde_json::from_str::<Value>(&line) else { continue };
            if m["id"] != json!(self.next) {
                continue;
            }
            if let Some(e) = m.get("error") {
                return Err(format!("Playwright MCP: {}", e["message"].as_str().unwrap_or("an error")));
            }
            return Ok(m["result"].clone());
        }
    }

    /// A tool's text answer; a tool error is an Err with its text.
    async fn call(&mut self, tool: &str, args: Value) -> Result<String, String> {
        let r = self.send("tools/call", json!({"name": tool, "arguments": args}), false).await?;
        let text: Vec<&str> =
            r["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect();
        let text = text.join("\n");
        if r["isError"] == true {
            // The text of an error names what went wrong, never cookie values (none were listed).
            return Err(format!(
                "{tool}: {}",
                text.lines().find(|l| !l.trim().is_empty() && !l.starts_with('#')).unwrap_or("failed")
            ));
        }
        Ok(text)
    }
}

/// The cookies of `domains` (each with its subdomains) in the signed-in Chrome's `profile`, through a Playwright MCP
/// process started for this read and stopped after it.
pub async fn read(pw: &Playwright, profile: &str, domains: &[String]) -> Result<Vec<Cookie>, String> {
    let token_file = pw.token_file.clone().unwrap_or_default();
    let token = std::fs::read_to_string(&token_file).map_err(|e| {
        format!("reading the browser tool token {}: {e} (docs/guides/browser.md)", token_file.display())
    })?;
    // A file pasted from the extension's old Copy button holds `PLAYWRIGHT_MCP_EXTENSION_TOKEN=<token>`.
    let token = token.trim();
    let token = token.strip_prefix("PLAYWRIGHT_MCP_EXTENSION_TOKEN=").unwrap_or(token);
    let cli = pw.cli.clone().unwrap_or_default();
    if !cli.exists() {
        return Err(format!("Playwright MCP isn't installed at {} (docs/guides/browser.md)", cli.display()));
    }
    let cwd = tempfile::tempdir().map_err(|e| e.to_string())?;
    let mut cmd = tokio::process::Command::new(pw.node.clone().unwrap_or_else(|| PathBuf::from("node")));
    cmd.arg(&cli)
        .args(["--extension", "--caps=storage", "--profile-dir-name", profile, "--session-name", "fleetlayer cookies"])
        .arg("--ignore-roots")
        .current_dir(cwd.path())
        .env("PLAYWRIGHT_MCP_EXTENSION_TOKEN", token.trim())
        .env_remove("PLAYWRIGHT_MCP_CAPS")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    launch(pw, &mut cmd)?;
    let mut child = cmd.spawn().map_err(|e| format!("starting Playwright MCP: {e}"))?;
    let stdin = child.stdin.take().ok_or("no stdin")?;
    let stdout = BufReader::new(child.stdout.take().ok_or("no stdout")?).lines();
    let mut mcp = Mcp { child, stdin, stdout, next: 0 };
    let result = tokio::time::timeout(Duration::from_secs(90), list(&mut mcp, domains)).await.unwrap_or_else(|_| {
        Err(format!(
            "Chrome didn't answer within 90 seconds (is it running, with Fleetlayer for Chrome ({}) on?)",
            pw.extension.as_deref().unwrap_or(fleetlayer_protocol::local::CHROME_STORE_EXTENSION_ID)
        ))
    });
    // Close the one blank tab this connection opened, then stop the process.
    let _ =
        tokio::time::timeout(Duration::from_secs(10), mcp.call("browser_tabs", json!({"action": "close", "index": 0})))
            .await;
    drop(mcp.stdin);
    if tokio::time::timeout(Duration::from_secs(10), mcp.child.wait()).await.is_err() {
        let _ = mcp.child.kill().await;
    }
    result
}

/// The bridge's settings it mustn't take from the node's environment: they belong to the shared browser tool's own
/// connections (its focus key, its files, its refused pages, how it treats tabs and password managers).
const NOT_OURS: [&str; 9] = [
    "FLEETLAYER_BROWSER_FOCUS_KEY",
    "FLEETLAYER_BROWSER_BRIDGE_READY",
    "FLEETLAYER_BROWSER_BRIDGE_EVENTS",
    "FLEETLAYER_BROWSER_BRIDGE_VIEW",
    "FLEETLAYER_BROWSER_SESSION",
    "FLEETLAYER_BROWSER_REFUSED_ORIGINS",
    "FLEETLAYER_BROWSER_CLOSE_IDLE_TABS",
    "FLEETLAYER_BROWSER_HIDE_PASSWORD_MANAGERS",
    "FLEETLAYER_BROWSER_FILL",
];

/// Whether `path` is a program this user may run: the opener runs the bridge only then.
fn runnable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// How Playwright MCP opens its connect page. With the node's bridge, through Fleetlayer's Chrome opener, which runs
/// the bridge, which sends the page to Fleetlayer for Chrome's ID. Without it, only when the extension is the one
/// Playwright's page names already; otherwise nothing is opened, since Chrome would only show a blocked page.
fn launch(pw: &Playwright, cmd: &mut tokio::process::Command) -> Result<(), String> {
    let extension = pw.extension.as_deref().unwrap_or(fleetlayer_protocol::local::CHROME_STORE_EXTENSION_ID);
    let opener = pw.opener.as_deref();
    let is_opener = |p: &Path| opener.is_some_and(|o| o == p);
    match (pw.bridge.as_deref().filter(|b| runnable(b)), opener) {
        (Some(bridge), Some(opener)) => {
            fleetlayer_protocol::local::ensure_open_chrome(opener)
                .map_err(|e| format!("writing Fleetlayer's Chrome opener {}: {e}", opener.display()))?;
            cmd.env("PLAYWRIGHT_MCP_EXECUTABLE_PATH", opener)
                .env("FLEETLAYER_BROWSER_BRIDGE", bridge)
                .env("FLEETLAYER_CHROME_EXTENSION", extension);
            for k in NOT_OURS {
                cmd.env_remove(k);
            }
            if let Some(log) = &pw.log {
                if let Some(dir) = log.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                cmd.env("FLEETLAYER_BROWSER_BRIDGE_LOG", log);
            }
            // The browser the bridge opens the page in: a Chrome named here, otherwise the bridge's default.
            match pw.chrome.as_deref().filter(|c| !is_opener(c)) {
                Some(chrome) => cmd.env("FLEETLAYER_CHROME", chrome),
                None => cmd.env_remove("FLEETLAYER_CHROME"),
            };
            Ok(())
        }
        _ if extension == fleetlayer_protocol::local::CHROME_EXTENSION_ID => {
            if let Some(chrome) = &pw.chrome {
                if is_opener(chrome) {
                    fleetlayer_protocol::local::ensure_open_chrome(chrome)
                        .map_err(|e| format!("writing Fleetlayer's Chrome opener {}: {e}", chrome.display()))?;
                }
                cmd.env("PLAYWRIGHT_MCP_EXECUTABLE_PATH", chrome);
            }
            Ok(())
        }
        _ => Err(format!(
            "Fleetlayer's browser bridge isn't at {}, and without it Chrome can't reach Fleetlayer for Chrome \
             ({extension}); name the node's binary in the share's playwright bridge:",
            pw.bridge.as_deref().unwrap_or(Path::new("fleetlayer-node")).display()
        )),
    }
}

async fn list(mcp: &mut Mcp, domains: &[String]) -> Result<Vec<Cookie>, String> {
    mcp.send(
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "fleetlayer-cookies", "version": env!("CARGO_PKG_VERSION")}}),
        false,
    )
    .await?;
    mcp.send("notifications/initialized", json!({}), true).await?;
    let tools = mcp.send("tools/list", json!({}), false).await?;
    let offered = tools["tools"].as_array().into_iter().flatten().any(|t| t["name"] == "browser_cookie_list");
    if !offered {
        return Err("this Playwright MCP has no browser_cookie_list (it needs 0.0.86 or later)".into());
    }
    let mut out: Vec<Cookie> = vec![];
    for d in domains {
        let text = mcp.call("browser_cookie_list", json!({"domain": d})).await?;
        for c in parse_list(&text) {
            if in_domains(&c.domain, domains)
                && !out.iter().any(|o| o.domain == c.domain && o.name == c.name && o.path == c.path)
            {
                out.push(c);
            }
        }
    }
    out.sort();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cookie_list_answer_parses_and_skips_everything_else() {
        let text = "### Result\nauth_token=abc123 (domain: .x.com, path: /)\nct0=a=b (c) (domain: .x.com, path: /)\n\
                    lang=en (domain: upload.x.com, path: /i)\n### Ran Playwright code\n```js\nawait page.context().cookies();\n```";
        let got = parse_list(text);
        let got: Vec<_> =
            got.iter().map(|c| (c.name.as_str(), c.value.as_str(), c.domain.as_str(), c.path.as_str())).collect();
        assert_eq!(
            got,
            [
                ("auth_token", "abc123", ".x.com", "/"),
                ("ct0", "a=b (c)", ".x.com", "/"),
                ("lang", "en", "upload.x.com", "/i")
            ]
        );
        assert!(parse_list("### Result\nNo cookies found").is_empty());
    }

    #[test]
    fn defaults_follow_the_browser_guide() {
        let pw = Playwright::default().resolved(Path::new("/home/a"));
        assert_eq!(pw.cli.unwrap(), Path::new("/home/a/.local/share/browser-mcp/node_modules/@playwright/mcp/cli.js"));
        assert_eq!(pw.token_file.unwrap(), Path::new("/home/a/.config/fleetlayer/browser-token"));
    }

    /// A stand-in for Playwright MCP that logs how it's started and answers like it, in a folder of its own.
    fn fake(d: &Path) -> (Playwright, PathBuf) {
        let log = d.join("log");
        let fake = d.join("cli.js");
        let script = include_str!("../tests/fake-playwright-mcp.sh").replace("LOG", &log.display().to_string());
        std::fs::write(&fake, script).unwrap();
        let token = d.join("token");
        std::fs::write(&token, "PLAYWRIGHT_MCP_EXTENSION_TOKEN=tok\n").unwrap();
        let pw = Playwright {
            node: Some("/bin/sh".into()),
            cli: Some(fake),
            token_file: Some(token),
            opener: Some(d.join("state/open-chrome")),
            log: Some(d.join("state/bridge.log")),
            ..Default::default()
        };
        (pw, log)
    }

    #[tokio::test]
    async fn a_read_starts_its_own_playwright_with_storage_lists_the_domains_and_closes_its_tab() {
        let d = tempfile::tempdir().unwrap();
        let (mut pw, log) = fake(d.path());
        // Without the bridge, only the extension Playwright's page names already.
        pw.extension = Some(fleetlayer_protocol::local::CHROME_EXTENSION_ID.into());
        let got = read(&pw, "Default", &["x.com".into()]).await.unwrap();
        assert_eq!(
            got.iter().map(|c| (c.name.as_str(), c.value.as_str())).collect::<Vec<_>>(),
            [("auth_token", "abc")]
        );
        let log = std::fs::read_to_string(&log).unwrap();
        assert!(log.contains("--extension --caps=storage --profile-dir-name Default"), "{log}");
        assert!(log.contains("token: tok\n"), "{log}");
        assert!(log.contains(r#""arguments":{"domain":"x.com"}"#), "{log}");
        assert!(log.contains(r#""arguments":{"action":"close","index":0}"#), "its tab is closed: {log}");
    }

    /// sc-13382: the connect page goes to Fleetlayer for Chrome from the store, through the node's bridge, as the shared
    /// browser tool's does, never to Playwright's own extension ID.
    #[tokio::test]
    async fn a_read_goes_through_the_bridge_to_the_store_extension() {
        let d = tempfile::tempdir().unwrap();
        let (pw, log) = fake(d.path());
        let bridge = d.path().join("fleetlayer-node");
        std::fs::write(&bridge, "").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&bridge, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let pw = Playwright { bridge: Some(bridge.clone()), ..pw }.resolved(d.path());
        let pw = Playwright { opener: Some(d.path().join("state/open-chrome")), ..pw };
        read(&pw, "Default", &["x.com".into()]).await.unwrap();
        let log = std::fs::read_to_string(&log).unwrap();
        let opener = d.path().join("state/open-chrome");
        assert!(
            log.contains(&format!(
                "browser: {} bridge: {} extension: {} key: \n",
                opener.display(),
                bridge.display(),
                fleetlayer_protocol::local::CHROME_STORE_EXTENSION_ID
            )),
            "{log}"
        );
        assert_eq!(std::fs::read_to_string(&opener).unwrap(), fleetlayer_protocol::local::OPEN_CHROME_SCRIPT);
    }

    /// Without the bridge, a read for the store's extension opens nothing: Chrome would only show a blocked page.
    #[tokio::test]
    async fn without_the_bridge_a_read_for_the_store_extension_opens_nothing() {
        let d = tempfile::tempdir().unwrap();
        let (pw, log) = fake(d.path());
        // A file the opener can't run counts as no bridge.
        let plain = d.path().join("fleetlayer-node");
        std::fs::write(&plain, "").unwrap();
        let pw = Playwright { bridge: Some(plain), ..pw };
        let e = read(&pw, "Default", &["x.com".into()]).await.unwrap_err();
        assert!(e.contains("browser bridge isn't at") && e.contains("lamdjhdobhfnkjjnodkjlibipgeeafig"), "{e}");
        assert!(!log.exists(), "Playwright MCP wasn't started");
    }

    #[test]
    fn the_extension_setting_defaults_to_the_store_copy() {
        let id = |set: Option<&str>| {
            Playwright { extension: set.map(Into::into), ..Default::default() }
                .resolved(Path::new("/h"))
                .extension
                .unwrap()
        };
        assert_eq!(id(None), fleetlayer_protocol::local::CHROME_STORE_EXTENSION_ID);
        assert_eq!(id(Some(" mmlmfjhmonkocbjadbfplnigmagldckm\n")), fleetlayer_protocol::local::CHROME_EXTENSION_ID);
        assert_eq!(id(Some("not an id")), fleetlayer_protocol::local::CHROME_STORE_EXTENSION_ID);
    }
}
