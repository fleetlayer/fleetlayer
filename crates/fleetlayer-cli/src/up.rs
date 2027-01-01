//! `fleetlayer up`, `down` and `services`: everything on one machine with one command.
//!
//! `up` creates what's missing (never overwriting a file that exists), then runs each piece as a user service
//! (launchd on macOS, systemd --user on Linux), which restarts it when it crashes:
//!
//! - the control plane (`dev.fleetlayer.control`), unless `--join` names one elsewhere: state in
//!   `~/.local/state/fleetlayer/control/`;
//! - the node (`fleetlayer-node install`), with the AI auth hub, pages and (with the control plane here) the
//!   dashboard as its plugins: `node.yaml`;
//! - the gateway (`dev.fleetlayer.gateway`): `<name>.localhost:7680` for every service and the status page:
//!   `gateway.yaml`.
//!
//! Every port binds to 127.0.0.1. `down` stops the three services and leaves every file.

use fleetlayer_protocol::yaml_text;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(clap::Args, Debug)]
pub struct UpArgs {
    /// Join a fleet that runs elsewhere. Give its link address (`wss://control.example/v1/link`); its control plane
    /// doesn't run here. Needs --token-file: the node token from `fleetlayer admin node add <name>` on
    /// that machine.
    #[arg(long, requires = "token_file", value_name = "LINK")]
    pub join: Option<String>,
    /// The node's token for --join (a file, mode 0600).
    #[arg(long, value_name = "FILE")]
    pub token_file: Option<PathBuf>,
    /// Don't trust the joined fleet to decide here (one someone else runs, such as a hosted one). Writes
    /// `untrusted: true` in node.yaml's control block (docs/access-control.md).
    #[arg(long, requires = "join")]
    pub untrusted: bool,
    /// The fleet key to trust when joining, by its ID (`fr_…`) as its owner gave it. It's pinned without asking
    /// (sc-11112).
    #[arg(long, requires = "join")]
    pub root: Option<String>,
    /// The control plane's ID to check when joining (`fk_…` or `fp_…`), as its owner gave it. Up stops if the address
    /// serves another control plane; a hosted control plane (`fk_…`) is then pinned on its kit proof without asking.
    #[arg(long, requires = "join")]
    pub plane: Option<String>,
    /// Don't run the AI auth hub here.
    #[arg(long)]
    pub no_hub: bool,
    /// Don't run pages here.
    #[arg(long)]
    pub no_pages: bool,
    /// Don't run the dashboard here (it runs only where the control plane does).
    #[arg(long)]
    pub no_dashboard: bool,
    /// Also summarise this machine's sessions (it runs Claude Code for each summary, so it spends tokens).
    #[arg(long)]
    pub summaries: bool,
    /// Don't use Tailscale for the fleet's address. The fleet isn't served on this machine's Tailscale name. With
    /// Tailscale installed, the relay stays off too, so your phone can't reach the fleet until you give it another
    /// address.
    #[arg(long)]
    pub no_tailscale: bool,
    /// Don't use Fleetlayer's relay. Without Tailscale, your phone then has no way to reach the fleet (docs/relay.md).
    /// `up` remembers this choice.
    #[arg(long)]
    pub no_relay: bool,
    /// The session to tell when anything goes down (`tab` or `tab@node`).
    #[arg(long, value_name = "SESSION")]
    pub alerts_to: Option<String>,
    /// Add a gateway to a machine set up without one. A fresh setup always has one; on a machine already set
    /// up, `up` runs only what node.yaml names, and this adds the `gateway:` line, gateway.yaml and its service.
    #[arg(long)]
    pub gateway: bool,
    /// Add a session plugin this machine can run (orca, herdr, tmux, claude-code…) to a node.yaml written before it
    /// was here: `up` names the ones it finds missing. Repeat it for several.
    #[arg(long = "add", value_name = "PLUGIN")]
    pub add: Vec<String>,
    /// The gateway's port. Default 7680, or 7690 for a second instance (`$FLEETLAYER_INSTANCE`).
    #[arg(long = "port", value_name = "PORT")]
    pub port_arg: Option<u16>,
    /// The control plane's port, when it runs here; its hooks listen on the next one. Default 7600, or 7700 for a
    /// second instance.
    #[arg(long = "control-port", value_name = "PORT")]
    pub control_port_arg: Option<u16>,
    #[arg(skip)]
    pub port: u16,
    #[arg(skip)]
    pub control_port: u16,
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

pub fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".config")).join("fleetlayer")
}

pub fn state_dir() -> PathBuf {
    home().join(".local/state/fleetlayer")
}

fn macos() -> bool {
    cfg!(target_os = "macos")
}

/// A binary on PATH, or next to this one.
pub fn find_bin(name: &str) -> anyhow::Result<PathBuf> {
    if let Ok(me) = std::env::current_exe()
        && let Some(dir) = me.parent()
        && dir.join(name).is_file()
    {
        // Prefer the PATH symlink when it is the same file, so upgrades that swap symlinks reach the service.
        let path = std::env::var_os("PATH").unwrap_or_default();
        for d in std::env::split_paths(&path) {
            let c = d.join(name);
            if c.canonicalize().ok() == dir.join(name).canonicalize().ok() && c.is_file() {
                return Ok(c);
            }
        }
        return Ok(dir.join(name));
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    for d in std::env::split_paths(&path) {
        let c = d.join(name);
        if c.is_file() {
            return Ok(c);
        }
    }
    anyhow::bail!(
        "{name} isn't installed (not on PATH or next to fleetlayer). Install Fleetlayer with install.sh first."
    )
}

pub fn random_hex(bytes: usize) -> anyhow::Result<String> {
    let mut buf = vec![0u8; bytes];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, &mut buf)?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

/// Write `text` to `path` (mode `mode`) unless it exists. True when written.
pub fn create(path: &Path, text: &str, mode: u32) -> anyhow::Result<bool> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    match std::fs::OpenOptions::new().write(true).create_new(true).mode(mode).open(path) {
        Ok(mut f) => {
            f.write_all(text.as_bytes())?;
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(anyhow::anyhow!("writing {}: {e}", path.display())),
    }
}

pub fn private_dir(path: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    Ok(())
}

pub fn run(cmd: &mut Command) -> anyhow::Result<String> {
    let out = cmd.output().map_err(|e| anyhow::anyhow!("{cmd:?}: {e}"))?;
    if !out.status.success() {
        anyhow::bail!("{cmd:?}: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn yaml_str(s: &str) -> String {
    serde_json::to_string(s).expect("a string serialises")
}

// ------------------------------------------------------------------ user services

pub struct Unit {
    /// `control` → `dev.fleetlayer.control` / `fleetlayer-control.service`.
    pub name: &'static str,
    pub description: &'static str,
    pub args: Vec<String>,
}

impl Unit {
    /// `dev.fleetlayer.control`, or `dev.fleetlayer.<instance>.control` for a second instance.
    pub fn label(&self) -> String {
        fleetlayer_protocol::local::launchd_label(self.name, fleetlayer_protocol::local::instance().as_deref())
    }

    /// `fleetlayer-control.service`, or `fleetlayer-<instance>-control.service`.
    fn unit(&self) -> String {
        fleetlayer_protocol::local::systemd_unit(self.name, fleetlayer_protocol::local::instance().as_deref())
    }

    /// What a second instance adds to the environment: its own HOME (the service manager would set the account's)
    /// and its name.
    fn extra_env() -> Vec<(String, String)> {
        match fleetlayer_protocol::local::instance() {
            Some(i) => vec![("HOME".into(), home().display().to_string()), ("FLEETLAYER_INSTANCE".into(), i)],
            None => vec![],
        }
    }

    fn file(&self) -> PathBuf {
        if macos() {
            home().join("Library/LaunchAgents").join(format!("{}.plist", self.label()))
        } else {
            home().join(".config/systemd/user").join(self.unit())
        }
    }

    fn log(&self) -> PathBuf {
        home().join(format!("Library/Logs/fleetlayer-{}.log", self.name))
    }

    pub fn render(&self, path_env: &str) -> String {
        if macos() {
            let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
            let args: String = self.args.iter().map(|a| format!("    <string>{}</string>\n", esc(a))).collect();
            let env: String = Self::extra_env()
                .iter()
                .map(|(k, v)| format!("    <key>{k}</key>\n    <string>{}</string>\n", esc(v)))
                .collect();
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!-- {desc}, written by `fleetlayer up`. `fleetlayer down` removes it. -->
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{label}</string>
  <key>ProgramArguments</key>
  <array>
{args}  </array>
  <key>EnvironmentVariables</key>
  <dict>
{env}    <key>PATH</key>
    <string>{path}</string>
  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>ThrottleInterval</key>
  <integer>10</integer>
  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
</dict>
</plist>
"#,
                desc = self.description,
                label = self.label(),
                path = esc(path_env),
                log = esc(&self.log().display().to_string()),
            )
        } else {
            let quote = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%"));
            let exec: Vec<String> = self.args.iter().map(|a| quote(a)).collect();
            let env: String = Self::extra_env()
                .iter()
                .map(|(k, v)| format!("Environment={}\n", quote(&format!("{k}={v}"))))
                .collect();
            format!(
                "# {desc}, written by `fleetlayer up`. `fleetlayer down` removes it.\n[Unit]\nDescription={desc}\n\n[Service]\nExecStart={exec}\n{env}Environment={path}\nRestart=always\nRestartSec=10\n\n[Install]\nWantedBy=default.target\n",
                desc = self.description,
                exec = exec.join(" "),
                path = quote(&format!("PATH={path_env}")),
            )
        }
    }

    /// Write the file and (re)start the service.
    pub fn install(&self) -> anyhow::Result<()> {
        let path_env = service_path_env();
        let file = self.file();
        std::fs::create_dir_all(file.parent().expect("a unit file has a directory"))?;
        std::fs::write(&file, self.render(&path_env))?;
        if macos() {
            let domain = format!("gui/{}", uid());
            let service = format!("{domain}/{}", self.label());
            let _ = Command::new("launchctl").args(["bootout", &service]).output();
            // bootout returns before launchd has unloaded it; bootstrapping too soon fails with "5: Input/output error".
            for _ in 0..20 {
                if !Command::new("launchctl").args(["print", &service]).output().is_ok_and(|o| o.status.success()) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            if run(Command::new("launchctl").args(["bootstrap", &domain]).arg(&file)).is_err() {
                std::thread::sleep(Duration::from_secs(3));
                run(Command::new("launchctl").args(["bootstrap", &domain]).arg(&file))?;
            }
        } else {
            let unit = self.unit();
            // systemd reads user units only from the account's own folders, so a second instance's file, under its
            // own HOME, is linked in.
            if fleetlayer_protocol::local::instance().is_some() {
                run(Command::new("systemctl").args(["--user", "link", "--force"]).arg(&file))?;
            }
            run(Command::new("systemctl").args(["--user", "daemon-reload"]))?;
            run(Command::new("systemctl").args(["--user", "enable", &unit]))?;
            run(Command::new("systemctl").args(["--user", "restart", &unit]))?;
        }
        Ok(())
    }

    /// Stop the service and remove its file. True when it was installed.
    pub fn uninstall(&self) -> anyhow::Result<bool> {
        if macos() {
            let _ = Command::new("launchctl").args(["bootout", &format!("gui/{}/{}", uid(), self.label())]).output();
        } else {
            let unit = self.unit();
            let _ = Command::new("systemctl").args(["--user", "disable", "--now", &unit]).output();
        }
        match std::fs::remove_file(self.file()) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    fn where_logs(&self) -> String {
        if macos() { self.log().display().to_string() } else { format!("journalctl --user -u {}", self.unit()) }
    }
}

pub fn uid() -> String {
    run(Command::new("id").arg("-u")).map(|s| s.trim().to_string()).unwrap_or_else(|_| "501".into())
}

// ------------------------------------------------------------------ the pieces' files

pub struct Layout {
    pub config: PathBuf,
    pub state: PathBuf,
}

impl Layout {
    pub fn node_yaml(&self) -> PathBuf {
        std::env::var_os("FLEETLAYER_CONFIG").map(PathBuf::from).unwrap_or_else(|| self.config.join("node.yaml"))
    }
    pub fn gateway_yaml(&self) -> PathBuf {
        self.config.join("gateway.yaml")
    }
    pub fn node_token(&self) -> PathBuf {
        self.config.join("node-token")
    }
    pub fn control(&self) -> PathBuf {
        self.state.join("control")
    }
    pub fn control_yaml(&self) -> PathBuf {
        self.config.join("control.yaml")
    }
}

/// The control plane's settings file: everything `serve` takes, so it moves as one file with its state folder.
pub fn control_yaml_text(dir: &Path, port: u16) -> String {
    format!(
        "# Written by `fleetlayer up`. Yours to edit: `fleetlayer up` never overwrites it.\ndb: {}\nlisten: 127.0.0.1:{port}\n# Webhooks only: the one listener to expose to the internet.\nhooks_listen: 127.0.0.1:{}\nadmin_token_file: {}\naudit_key_file: {}\n# policy_files: [~/fleet/policy.yaml]\n",
        yaml_str(&dir.join("control.db").display().to_string()),
        port.saturating_add(1),
        yaml_str(&dir.join("admin-token").display().to_string()),
        yaml_str(&dir.join("audit-key").display().to_string()),
    )
}

/// The control plane's user service: `fleetlayer-control --config control.yaml serve`.
pub fn control_unit(control_bin: &Path, control_yaml: &Path) -> Unit {
    Unit {
        name: "control",
        description: "Fleetlayer control plane",
        args: vec![
            control_bin.display().to_string(),
            "--config".into(),
            control_yaml.display().to_string(),
            "serve".into(),
        ],
    }
}

/// The gateway's user service.
pub fn gateway_unit(gateway_bin: &Path, gateway_yaml: &Path) -> Unit {
    Unit {
        name: "gateway",
        description: "Fleetlayer gateway",
        args: vec![
            gateway_bin.display().to_string(),
            "--config".into(),
            gateway_yaml.display().to_string(),
            "serve".into(),
        ],
    }
}

/// The node.yaml `up` writes for a machine that has none.
/// The session plugins `up` adds: herdr's when herdr is installed, Rex's when Rex is, tmux's when tmux is, Claude
/// Code's when Claude Code is, summaries when asked for. herdr, Rex, tmux and summaries carry the absolute path of the
/// program they run (herdr, rex, tmux, claude), so a service PATH that differs from the shell's can't hide it.
/// `harnesses`: the other agents installed here that `fleetlayer-harness` speaks for (pi, opencode, gemini, cursor),
/// each with its program.
#[derive(Debug, Clone, Default)]
pub struct SessionPlugins {
    pub herdr: Option<PathBuf>,
    pub rex: Option<PathBuf>,
    pub tmux: Option<PathBuf>,
    /// herdr-core (`hc`) is installed for this user, or has run here (its state folder exists).
    pub herdr_core: bool,
    /// Orca, the agent IDE, has run here for this user (its profile folder holds Electron's `Local State`, or its
    /// runtime file while it runs).
    pub orca: bool,
    /// T3 Code, the agent GUI, has run here for this user (its home holds its `userdata` folder).
    pub t3code: bool,
    pub claude_code: bool,
    pub harnesses: Vec<(&'static str, PathBuf)>,
    pub summaries: Option<PathBuf>,
}

/// The harnesses `fleetlayer-harness` speaks for: its name for each, the programs that run it, and a line for node.yaml.
const HARNESSES: &[(&str, &[&str], &str)] = &[
    ("pi", &["pi"], "pi: messages through pi's own API, its transcripts and dialogs"),
    ("codex", &["codex"], "Codex: through its app-server daemon, its status, approvals, messages and transcripts"),
    ("opencode", &["opencode"], "OpenCode: messages through its own API, its transcripts, permissions and questions"),
    ("agy", &["agy"], "Antigravity CLI: its status, transcripts and messages while it works, from its hooks"),
    (
        "gemini",
        &["gemini"],
        "Gemini CLI (replaced by the Antigravity CLI): its transcripts and permission prompts, from its hooks",
    ),
    ("cursor", &["cursor-agent", "agent"], "Cursor's CLI: its transcripts, from its hooks"),
];

/// The dashboard's files, for `node_yaml_text`.
pub struct DashboardFiles<'a> {
    pub login: &'a Path,
    pub control_token: &'a Path,
    pub port: u16,
    pub control_port: u16,
}

/// Set `untrusted: true` in node.yaml's control block.
fn mark_untrusted(node_yaml: &Path) -> anyhow::Result<()> {
    let text = std::fs::read_to_string(node_yaml)?;
    let out =
        fleetlayer_protocol::yaml_text::set_raw_in_section(&text, "control", "untrusted", "true").ok_or_else(|| {
            anyhow::anyhow!(
                "{} has no control: block laid out as expected: add `untrusted: true` to it by hand",
                node_yaml.display()
            )
        })?;
    if out != text {
        fleetlayer_protocol::local::write_atomic(node_yaml, &out, 0o600)?;
    }
    Ok(())
}

pub fn node_yaml_text(
    control_url: &str,
    token_file: &Path,
    gateway: &str,
    hub: Option<&Path>,
    pages: Option<(&Path, &Path, u16)>,
    dashboard: Option<&DashboardFiles>,
    sessions: &SessionPlugins,
) -> String {
    let mut y = format!(
        "# Written by `fleetlayer up`. Yours to edit: `fleetlayer up` never overwrites it.\ncontrol:\n  url: {}\n  token_file: {}\n# The gateway's own health is part of this node's (`fleetlayer status`).\ngateway: {}\nplugins:\n",
        yaml_str(control_url),
        yaml_str(&token_file.display().to_string()),
        yaml_str(gateway),
    );
    if let Some(login) = hub {
        y.push_str(&format!(
            r#"  # The AI auth hub: sign your Claude and Codex accounts in once, at http://ai-auth-hub.localhost (see the status page).
  # It only collects sign-ins; add this machine's node name to targets to use them here.
  - name: ai-auth
    command: fleetlayer-ai-auth
    grants: [sync.publish, reading.publish, reading.subscribe]
    config:
      role: hub
      targets: []
      hub:
        listen: 127.0.0.1:0
        login_file: {}
        trusted_proxies: [127.0.0.1]
"#,
            yaml_str(&login.display().to_string())
        ));
    }
    if let Some((login, space, port)) = pages {
        let base =
            if port == 80 { "http://pages.localhost".to_string() } else { format!("http://pages.localhost:{port}") };
        y.push_str(&format!(
            r#"  # Pages: any folder in a space is a page at http://pages.localhost/<space>/<folder>/.
  - name: pages
    command: fleetlayer-pages
    config:
      listen: 127.0.0.1:0
      base_url: {}
      apps_domain: apps.localhost
      login_file: {}
      trusted_proxies: [127.0.0.1]
      spaces:
        personal: {{ dir: {}, apps: {} }}
"#,
            yaml_str(&base),
            yaml_str(&login.display().to_string()),
            yaml_str(&space.join("pages").display().to_string()),
            yaml_str(&space.join("apps").display().to_string()),
        ));
    }
    if let Some(d) = dashboard {
        let base = if d.port == 80 {
            "http://dashboard.localhost".to_string()
        } else {
            format!("http://dashboard.localhost:{}", d.port)
        };
        y.push_str(&format!(
            r#"  # The dashboard: every machine, session, event and approval, live, at http://dashboard.localhost.
  - name: dashboard
    command: fleetlayer-dashboard
    grants: [access.check]
    config:
      listen: 127.0.0.1:0
      base_url: {}
      control:
        url: {}
        token_file: {}
      login_file: {}
      trusted_proxies: [127.0.0.1]
"#,
            yaml_str(&base),
            yaml_str(&format!("http://127.0.0.1:{}", d.control_port)),
            yaml_str(&d.control_token.display().to_string()),
            yaml_str(&d.login.display().to_string()),
        ));
    }
    for (_, block) in session_blocks(sessions) {
        y.push_str(&block);
    }
    let hint = if sessions.claude_code {
        "# Flags for every session `fleetlayer session start` opens here (left out: Claude Code's default mode).\n# harnesses:\n#   claude: { args: [--permission-mode, auto] }\n"
    } else {
        ""
    };
    y.push_str(hint);
    y
}

/// The node.yaml item of each session plugin this machine can run, by its name, in the order a fresh node.yaml lists
/// them: what `up` writes on a fresh setup and what `up --add <name>` adds to one written before.
fn session_blocks(sessions: &SessionPlugins) -> Vec<(&'static str, String)> {
    let mut out = vec![];
    if let Some(herdr) = &sessions.herdr {
        out.push(("herdr", format!(
            "  # Your herdr tabs, so the fleet sees and reaches every session in them.\n  - name: herdr\n    command: fleetlayer-herdr\n    config:\n      program: {}\n",
            yaml_str(&herdr.display().to_string())
        )));
    }
    if let Some(rex) = &sessions.rex {
        out.push(("rex", format!(
            "  # Your Rex sessions, so the fleet sees and reaches the agents in them.\n  - name: rex\n    command: fleetlayer-rex\n    config:\n      program: {}\n",
            yaml_str(&rex.display().to_string())
        )));
    }
    if let Some(tmux) = &sessions.tmux {
        out.push(("tmux", format!(
            "  # Your tmux panes, so the fleet sees and reaches the agents running in them.\n  - name: tmux\n    command: fleetlayer-tmux\n    config:\n      program: {}\n",
            yaml_str(&tmux.display().to_string())
        )));
    }
    if sessions.herdr_core {
        out.push(("herdr-core", "  # Your herdr-core terminals (hc), so the fleet sees and reaches the agents running in them.\n  - name: herdr-core\n    command: fleetlayer-herdr-core\n".into()));
    }
    if sessions.orca {
        out.push(("orca", "  # Your Orca agents, so the fleet sees and reaches the agents in Orca's terminals.\n  - name: orca\n    command: fleetlayer-orca\n".into()));
    }
    if sessions.t3code {
        out.push(("t3code", "  # Your T3 Code threads, so the fleet sees and reaches the agents T3 Code runs.\n  - name: t3code\n    command: fleetlayer-t3code\n".into()));
    }
    if sessions.claude_code {
        out.push(("claude-code", "  # Claude Code's own view of each session (status, transcript), and starting sessions.\n  - name: claude-code\n    command: fleetlayer-claude-code\n".into()));
    }
    for (name, program) in &sessions.harnesses {
        let about = HARNESSES.iter().find(|h| h.0 == *name).map_or("", |h| h.2);
        let mut b = format!(
            "  # {about} (docs/harnesses.md).\n  - name: {name}\n    command: fleetlayer-harness\n    args: [{name}]\n"
        );
        // pi's and Codex's plugins publish their accounts' usage (`pi.tokens`, `codex.usage`, `codex.tokens`).
        if matches!(*name, "pi" | "codex") {
            b.push_str("    grants: [reading.publish]\n");
        }
        if matches!(*name, "opencode" | "codex") {
            b.push_str(&format!("    config:\n      program: {}\n", yaml_str(&program.display().to_string())));
        }
        out.push((name, b));
    }
    if let Some(claude) = &sessions.summaries {
        out.push(("summaries", format!(
            "  # A short summary of each session as it goes (runs Claude Code, so it spends tokens).\n  - name: summaries\n    command: fleetlayer-summaries\n    grants: [sessions.watch, summary.publish, message.send]\n    config:\n      claude: {}\n",
            yaml_str(&claude.display().to_string())
        )));
    }
    out
}

/// `up --add`: each named session plugin's item added to `text`, an existing node.yaml, with a line for each to print.
/// A name this machine can't run says why; one already there is left alone. An unknown name is an error.
fn add_session_plugins(
    text: &str,
    add: &[String],
    blocks: &[(&'static str, String)],
    skipped: &[String],
) -> anyhow::Result<(String, Vec<String>)> {
    let known: Vec<&str> = ["herdr", "rex", "tmux", "herdr-core", "orca", "t3code", "claude-code", "summaries"]
        .into_iter()
        .chain(HARNESSES.iter().map(|h| h.0))
        .collect();
    let mut text = text.to_string();
    let mut lines = vec![];
    for name in add {
        if !known.contains(&name.as_str()) {
            anyhow::bail!("--add takes a session plugin: {}", known.join(", "));
        }
        if yaml_text::plugin_text(&text, name).is_some() {
            lines.push(format!("{name} is already in node.yaml."));
            continue;
        }
        let Some((_, block)) = blocks.iter().find(|(n, _)| n == name) else {
            let why = skipped.iter().find(|s| s.starts_with(&format!("{name}:"))).map_or_else(
                || format!("{name} doesn't run here, so `up` didn't add it."),
                |s| format!("Didn't add {s}."),
            );
            lines.push(why);
            continue;
        };
        match yaml_text::add_plugin(&text, name, block) {
            Some(out) => {
                text = out;
                lines.push(format!("Added {name} to node.yaml."));
            }
            None => lines.push(format!(
                "Didn't add {name}: node.yaml's plugins: isn't a list `up` can add to. Add it by hand (docs/guides/laptop.md)."
            )),
        }
    }
    Ok((text, lines))
}

/// The account's own home: where the shell's `~` pointed when it found its tools, even for a second instance whose
/// `HOME` is elsewhere.
fn account_home() -> PathBuf {
    nix::unistd::User::from_uid(nix::unistd::getuid()).ok().flatten().map(|u| u.dir).unwrap_or_else(home)
}

/// The PATH the user services get (see `service_path`).
fn service_path_env() -> String {
    fleetlayer_protocol::local::service_path(
        &std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".into()),
        &account_home(),
    )
}

/// A program as the services will find it: an absolute path on their PATH.
fn on_path(name: &str) -> Option<PathBuf> {
    fleetlayer_protocol::local::find_on(&service_path_env(), name)
}

/// Which session plugins this machine can run, and a line for each one left out.
fn detect_sessions(want_summaries: bool) -> (SessionPlugins, Vec<String>) {
    let mut skipped = vec![];
    let herdr_bin = on_path("herdr");
    let herdr = herdr_bin.clone().filter(|_| find_bin("fleetlayer-herdr").is_ok());
    if herdr.is_none() {
        skipped.push(if herdr_bin.is_some() {
            "herdr: fleetlayer-herdr isn't installed next to fleetlayer".to_string()
        } else {
            "herdr: not installed (https://herdr.dev), so the fleet sees no herdr tabs".to_string()
        });
    }
    // Rex (https://www.superlogical.com/rex/docs): most machines don't have it, so its absence isn't reported.
    // Rex.app on a Mac puts no `rex` on PATH: its CLI is only inside the server bundle it installs.
    let rex_bin = on_path("rex")
        .filter(|p| is_superlogical_rex(p))
        .or_else(|| Some(rex_app_cli(&account_home())).filter(|p| cfg!(target_os = "macos") && is_superlogical_rex(p)));
    let rex = rex_bin.clone().filter(|_| find_bin("fleetlayer-rex").is_ok());
    if rex_bin.is_some() && rex.is_none() {
        skipped.push("rex: fleetlayer-rex isn't installed next to fleetlayer".to_string());
    }
    // tmux: on many machines, and its absence isn't worth a line either.
    let tmux_bin = on_path("tmux");
    let tmux = tmux_bin.clone().filter(|_| find_bin("fleetlayer-tmux").is_ok());
    if tmux_bin.is_some() && tmux.is_none() {
        skipped.push("tmux: fleetlayer-tmux isn't installed next to fleetlayer".to_string());
    }
    // herdr-core: its absence isn't worth a line either.
    let herdr_core_here = on_path("herdr-core").is_some() || herdr_core_has_run(&account_home());
    let herdr_core = herdr_core_here && find_bin("fleetlayer-herdr-core").is_ok();
    if herdr_core_here && !herdr_core {
        skipped.push("herdr-core: fleetlayer-herdr-core isn't installed next to fleetlayer".to_string());
    }
    // Orca: its absence isn't worth a line either. GNOME's screen reader, also named orca, keeps no such folder.
    let orca_here = orca_has_run(&account_home());
    let orca = orca_here && find_bin("fleetlayer-orca").is_ok();
    if orca_here && !orca {
        skipped.push("orca: fleetlayer-orca isn't installed next to fleetlayer".to_string());
    }
    let t3code_here = t3code_has_run(&account_home());
    let t3code = t3code_here && find_bin("fleetlayer-t3code").is_ok();
    if t3code_here && !t3code {
        skipped.push("t3code: fleetlayer-t3code isn't installed next to fleetlayer".to_string());
    }
    let claude_bin = on_path("claude").or_else(|| {
        let local = account_home().join(".claude/local/claude");
        local.is_file().then_some(local)
    });
    let claude = claude_bin.is_some();
    let claude_code = claude && find_bin("fleetlayer-claude-code").is_ok();
    if !claude_code {
        skipped.push(if claude {
            "claude-code: fleetlayer-claude-code isn't installed next to fleetlayer".to_string()
        } else {
            "claude-code: Claude Code isn't installed".to_string()
        });
    }
    let summaries = claude_bin.clone().filter(|_| want_summaries && find_bin("fleetlayer-summaries").is_ok());
    if want_summaries && summaries.is_none() {
        skipped.push("summaries: needs Claude Code and fleetlayer-summaries".into());
    }
    // pi, Codex, OpenCode, Gemini CLI, Cursor: added when installed; their absence isn't worth a line.
    let harness_bin = find_bin("fleetlayer-harness").is_ok();
    let mut harnesses = vec![];
    for (name, programs, _) in HARNESSES {
        // Cursor's `agent` is a common name: only Cursor's when `cursor-agent` sits beside it.
        let found = programs
            .iter()
            .find_map(|p| on_path(p))
            .filter(|p| *name != "cursor" || p.with_file_name("cursor-agent").exists());
        match found {
            Some(program) if harness_bin => harnesses.push((*name, program)),
            Some(_) => skipped.push(format!("{name}: fleetlayer-harness isn't installed next to fleetlayer")),
            None => {}
        }
    }
    (SessionPlugins { herdr, rex, tmux, herdr_core, orca, t3code, claude_code, harnesses, summaries }, skipped)
}

/// The closing line for a machine with no agent to start (sc-12514): the skip line above the pairing code is easy
/// to miss, and without an agent New Session has nothing to offer on this machine.
fn no_agent_note(sessions: &SessionPlugins) -> Option<String> {
    (!sessions.claude_code && sessions.harnesses.is_empty()).then(|| {
        "No agent is installed here, so no session can start on this machine yet. Install Claude Code (https://claude.ai/install.sh) or Codex, then run `fleetlayer up --add claude-code` (or `--add codex`).".to_string()
    })
}

/// Whether herdr-core has run for this user: its state folder (`$XDG_STATE_HOME`, else `~/.local/state`, then
/// `herdr-core`) exists. Its `hc` command is too short a name to look for on PATH; its installer also puts `herdr-core`
/// there, which `detect_sessions` checks first.
fn herdr_core_has_run(home: &Path) -> bool {
    let state = match std::env::var_os("XDG_STATE_HOME").filter(|d| !d.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => home.join(".local/state"),
    };
    state.join("herdr-core").is_dir()
}

/// Whether Orca has run for this user: its profile folder (`$ORCA_USER_DATA_PATH`, else Orca's own place on this
/// system, as in plugins/orca) holds its runtime file or Electron's `Local State`.
fn orca_has_run(home: &Path) -> bool {
    let profile = match std::env::var_os("ORCA_USER_DATA_PATH").filter(|p| !p.is_empty()) {
        Some(p) => PathBuf::from(p),
        None if cfg!(target_os = "macos") => home.join("Library/Application Support/orca"),
        None => match std::env::var_os("XDG_CONFIG_HOME").filter(|d| !d.is_empty()) {
            Some(d) => PathBuf::from(d).join("orca"),
            None => home.join(".config/orca"),
        },
    };
    profile.join("orca-runtime.json").is_file() || profile.join("Local State").is_file()
}

/// Whether T3 Code has run for this user: its home (`$T3CODE_HOME`, else `~/.t3`, as in plugins/t3code) holds the
/// `userdata` folder its server makes.
fn t3code_has_run(home: &Path) -> bool {
    let t3 = std::env::var_os("T3CODE_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".t3"));
    t3.join("userdata").is_dir()
}

/// Where Rex.app keeps its CLI: inside the Rex server bundle it installs (and updates) in the user's Application
/// Support. `Versions/Current` follows Rex's own updates, so node.yaml can name it once.
fn rex_app_cli(home: &Path) -> PathBuf {
    home.join(
        "Library/Application Support/com.superlogical.rex/RexServer/Versions/Current/Rex Server.app/Contents/MacOS/rex",
    )
}

/// Whether a `rex` on PATH is Superlogical's: Debian, Ubuntu and Fedora have an unrelated Perl tool named rex.
fn is_superlogical_rex(p: &Path) -> bool {
    std::process::Command::new(p)
        .arg("version")
        .output()
        .is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).contains("api: revision"))
}

/// `local_control`: the port of a control plane running here, if one does.
pub fn gateway_yaml_text(port: u16, local_control: Option<u16>, alerts_to: Option<&str>) -> String {
    let mut y = format!(
        "# Written by `fleetlayer up`. Yours to edit: `fleetlayer up` never overwrites it.\n# Services are http://<name>.localhost:{port}; the status page is http://fleetlayer.localhost:{port}.\nlisten: 127.0.0.1:{port}\n"
    );
    y.push_str("services:\n");
    if let Some(c) = local_control {
        y.push_str(&format!("  control: {{ url: \"http://127.0.0.1:{c}\", health: /healthz }}\n"));
    } else {
        y.push_str("  {}\n");
    }
    y.push_str("alerts:\n");
    match alerts_to {
        Some(s) => y.push_str(&format!("  session: {}\n", yaml_str(s))),
        None => y.push_str("  # session: planning      # a session that hears about anything going down\n"),
    }
    // The node is checked through its socket; heartbeats are for jobs that run on a schedule, pushed the way they
    // push to Gatus on a server.
    y.push_str(
        "heartbeats: {}\n  # backup: { every: 3600, token_file: ~/.config/fleetlayer/backup-heartbeat-token }\n",
    );
    y
}

/// `control.url` in an existing node.yaml.
fn existing_control_url(node_yaml: &Path) -> Option<String> {
    let text = std::fs::read_to_string(node_yaml).ok()?;
    let v: serde_json::Value = yaml_serde::from_str(&text).ok()?;
    v["control"]["url"].as_str().map(String::from)
}

/// A control plane on this machine: a `ws://` address on loopback.
fn is_local_control(url: &str, control_port: u16) -> bool {
    let Some(rest) = url.strip_prefix("ws://") else { return false };
    let authority = rest.split(['/', '?']).next().unwrap_or("");
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !p.contains(']') => (h, p.parse::<u16>().ok()),
        _ => (authority, Some(80)),
    };
    // A loopback address alone isn't enough: a node joined through a tunnel (ssh -L) links to 127.0.0.1 too. Ours is
    // on this instance's control port (a tunnel on that port couldn't run beside a control plane here anyway).
    matches!(host, "127.0.0.1" | "localhost" | "[::1]") && port == Some(control_port)
}

/// The machine's name, as the node works it out (it may have a name in node.yaml already).
fn node_name(node_bin: &Path) -> anyhow::Result<String> {
    let out = run(Command::new(node_bin).arg("config"))?;
    out.lines()
        .find_map(|l| l.strip_prefix("name: "))
        .map(|s| s.trim().to_string())
        .ok_or_else(|| anyhow::anyhow!("fleetlayer-node config printed no name"))
}

/// A GET over plain TCP to 127.0.0.1, without pulling an HTTP client into the CLI. The body, if it answered 2xx.
pub async fn local_get(port: u16, host: &str, path: &str) -> Option<String> {
    let mut s = tokio::time::timeout(Duration::from_secs(2), tokio::net::TcpStream::connect(("127.0.0.1", port)))
        .await
        .ok()?
        .ok()?;
    s.write_all(format!("GET {path} HTTP/1.0\r\nHost: {host}\r\n\r\n").as_bytes()).await.ok()?;
    let mut out = vec![];
    tokio::time::timeout(Duration::from_secs(3), s.read_to_end(&mut out)).await.ok()?.ok()?;
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, body) = text.split_once("\r\n\r\n")?;
    head.split(' ').nth(1).filter(|c| c.starts_with('2'))?;
    Some(body.to_string())
}

pub async fn up(mut a: UpArgs) -> anyhow::Result<()> {
    // A second instance moves off the first one's ports unless told otherwise.
    let second = fleetlayer_protocol::local::instance().is_some();
    a.port = a.port_arg.unwrap_or(if second { 7690 } else { 7680 });
    a.control_port = a.control_port_arg.unwrap_or(if second { 7700 } else { 7600 });
    let l = Layout { config: config_dir(), state: state_dir() };
    let node_bin = find_bin("fleetlayer-node")?;
    // A node.yaml that already links elsewhere means this machine joined a fleet: no control plane here.
    let existing_control = existing_control_url(&l.node_yaml());
    let joined = a.join.is_some() || existing_control.as_deref().is_some_and(|u| !is_local_control(u, a.control_port));
    // A machine already set up runs only what its files name (sc-12042): a node.yaml without a control: section and no
    // control plane's files here is a node on its own, not one waiting for a control plane.
    let existing_yaml = match std::fs::read_to_string(l.node_yaml()) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => anyhow::bail!("reading {}: {e}", l.node_yaml().display()),
    };
    let control_here = !joined && control_plan(existing_yaml.as_deref(), l.control_yaml().exists());
    let control_bin = if control_here { Some(find_bin("fleetlayer-control")?) } else { None };
    let gateway = gateway_plan(existing_yaml.as_deref(), l.gateway_yaml().exists(), a.gateway);
    let gateway_bin = if gateway == Gateway::Leave { None } else { Some(find_bin("fleetlayer-gateway")?) };
    if !a.no_hub {
        find_bin("fleetlayer-ai-auth")?;
    }
    if !a.no_pages {
        find_bin("fleetlayer-pages")?;
    }
    // The dashboard needs a token from the control plane, so it runs where the control plane does.
    let dashboard = !a.no_dashboard && control_here;
    if dashboard {
        find_bin("fleetlayer-dashboard")?;
    }
    private_dir(&l.config)?;
    private_dir(&l.state)?;
    let gateway_url = format!("http://127.0.0.1:{}", a.port);
    let mut notes: Vec<String> = vec![];
    // The plane's root, pinned before node.yaml is written: one that fails a check stops here (sc-11112).
    if let Some(link) = &a.join {
        let given = crate::join_pin::Given { plane: a.plane.as_deref(), root: a.root.as_deref() };
        let joined = crate::join_pin::pin_on_join(&l.config, link, given, None).await?;
        notes.push(crate::join_pin::note(link, &joined));
    }
    let mut relay_addr: Option<String> = None;

    // The node's file first: its name decides the control plane's enrolment.
    let node_yaml = l.node_yaml();
    let fresh_node_yaml = !node_yaml.exists();
    let control_url = a.join.clone().unwrap_or_else(|| format!("ws://127.0.0.1:{}/v1/link", a.control_port));
    let token_file = match &a.token_file {
        Some(t) => {
            let dest = l.node_token();
            if t != &dest {
                let token = std::fs::read_to_string(t).map_err(|e| anyhow::anyhow!("reading {}: {e}", t.display()))?;
                if !create(&dest, token.trim(), 0o600)? && std::fs::read_to_string(&dest)?.trim() != token.trim() {
                    anyhow::bail!(
                        "{} already holds another token; remove it first if you mean to replace it",
                        dest.display()
                    );
                }
            }
            dest
        }
        None => l.node_token(),
    };
    if fresh_node_yaml {
        let hub_login = (!a.no_hub).then(|| l.state.join("ai-auth-hub-login"));
        let pages_login = l.state.join("pages/login");
        let space = home().join("Fleetlayer/personal");
        if let Some(login) = &hub_login {
            create(login, &random_hex(24)?, 0o600)?;
        }
        if !a.no_pages {
            private_dir(&l.state.join("pages"))?;
            create(&pages_login, &random_hex(24)?, 0o600)?;
            for d in ["pages", "apps"] {
                std::fs::create_dir_all(space.join(d))?;
            }
            for d in ["pages", "apps"] {
                create(&space.join(d).join(".fleetlayer-space"), "", 0o644)?;
            }
        }
        let pages = (!a.no_pages).then_some((pages_login.as_path(), space.as_path(), a.port));
        let dashboard_login = l.state.join("dashboard/login");
        let dashboard_token = l.state.join("dashboard/control-token");
        if dashboard {
            private_dir(&l.state.join("dashboard"))?;
            create(&dashboard_login, &random_hex(24)?, 0o600)?;
        }
        let dash = dashboard.then(|| DashboardFiles {
            login: &dashboard_login,
            control_token: &dashboard_token,
            port: a.port,
            control_port: a.control_port,
        });
        let (sessions, skipped) = detect_sessions(a.summaries);
        create(
            &node_yaml,
            &node_yaml_text(
                &control_url,
                &token_file,
                &gateway_url,
                hub_login.as_deref(),
                pages,
                dash.as_ref(),
                &sessions,
            ),
            0o600,
        )?;
        println!("Wrote {}.", node_yaml.display());
        let added: Vec<&str> = [
            ("herdr", sessions.herdr.is_some()),
            ("rex", sessions.rex.is_some()),
            ("tmux", sessions.tmux.is_some()),
            ("orca", sessions.orca),
            ("t3code", sessions.t3code),
            ("claude-code", sessions.claude_code),
            ("summaries", sessions.summaries.is_some()),
        ]
        .into_iter()
        .filter_map(|(n, on)| on.then_some(n))
        .chain(sessions.harnesses.iter().map(|(n, _)| *n))
        .collect();
        if !added.is_empty() {
            println!("Session plugins: {}.", added.join(", "));
        }
        for s in skipped {
            println!("Skipped {s}.");
        }
        notes.extend(no_agent_note(&sessions));
        if !a.summaries && sessions.claude_code {
            notes.push("Session summaries are off (they spend tokens): `fleetlayer up --summaries` on a fresh setup, or add the summaries plugin to node.yaml (docs/plugins/summaries.md).".into());
        }
    } else {
        let text = std::fs::read_to_string(&node_yaml)?;
        if gateway == Gateway::Add {
            let mut f = std::fs::OpenOptions::new().append(true).open(&node_yaml)?;
            std::io::Write::write_all(
                &mut f,
                format!(
                    "\n# Added by `fleetlayer up`: the gateway's health is part of this node's.\ngateway: {}\n",
                    yaml_str(&gateway_url)
                )
                .as_bytes(),
            )?;
            println!("Added gateway: to {}.", node_yaml.display());
        }
        if gateway == Gateway::Leave {
            notes.push(format!(
                "{} names no gateway, so `up` left it out{}. `fleetlayer up --gateway` adds one.",
                node_yaml.display(),
                if a.alerts_to.is_some() { ", and --alerts-to with it (alerts are the gateway's)" } else { "" }
            ));
        }
        if !text.lines().any(|l| l.starts_with("control:")) && control_here {
            notes.push(format!(
                "{} has no control: section, so this node runs on its own. To link it to the control plane here, add:\n  control:\n    url: {control_url}\n    token_file: {}",
                node_yaml.display(),
                token_file.display()
            ));
        } else if !text.lines().any(|l| l.starts_with("control:")) {
            notes.push(format!(
                "{} has no control: section, so this node runs on its own. To link it to a fleet, add:\n  control:\n    url: <the control plane's link address, wss://…/v1/link>\n    token_file: <the node's token, from `fleetlayer admin node add <name>` there>",
                node_yaml.display()
            ));
        }
        let (sessions, skipped) = detect_sessions(a.summaries);
        let blocks = session_blocks(&sessions);
        // Read again: --gateway may have added its line since.
        let current = std::fs::read_to_string(&node_yaml)?;
        let (text, lines) = add_session_plugins(&current, &a.add, &blocks, &skipped)?;
        if text != current {
            fleetlayer_protocol::local::write_atomic(&node_yaml, &text, 0o600)?;
        }
        for l in lines {
            println!("{l}");
        }
        for (plugin, flag) in [("ai-auth", a.no_hub), ("pages", a.no_pages), ("dashboard", !dashboard)] {
            if !flag && !text.contains(&format!("name: {plugin}")) {
                notes.push(format!(
                    "{} existed, so `up` left its plugins alone: {plugin} isn't in it. See docs/guides/laptop.md for the section to add.",
                    node_yaml.display()
                ));
            }
        }
        for (plugin, _) in &blocks {
            if yaml_text::plugin_text(&text, plugin).is_none() {
                notes.push(format!(
                    "{plugin} runs here but isn't in {}, written before it was: `fleetlayer up --add {plugin}` adds it.",
                    node_yaml.display()
                ));
            }
        }
    }

    // The control plane, here.
    let mut units = vec![];
    if let Some(control_bin) = &control_bin {
        let dir = l.control();
        private_dir(&dir)?;
        let db = dir.join("control.db");
        create(&dir.join("admin-token"), &random_hex(32)?, 0o600)?;
        create(&dir.join("audit-key"), &random_hex(32)?, 0o600)?;
        if !token_file.exists() {
            let name = node_name(&node_bin)?;
            let token = run(Command::new(control_bin).arg("--db").arg(&db).args(["node", "add", &name]))
                .map_err(|e| anyhow::anyhow!("enrolling node {name}: {e}"))?;
            create(&token_file, token.trim(), 0o600)?;
            println!("Enrolled this machine as node {name} in the control plane.");
        }
        // The dashboard's token: admin, so the person can approve requests and close windows there. Whoever has its
        // login key is the person this machine belongs to.
        let dashboard_token = l.state.join("dashboard/control-token");
        if dashboard && fresh_node_yaml && !dashboard_token.exists() {
            let token = run(Command::new(control_bin).arg("--db").arg(&db).args([
                "token",
                "add",
                "dashboard",
                "--scope",
                "admin",
            ]))
            .map_err(|e| anyhow::anyhow!("a token for the dashboard: {e}"))?;
            create(&dashboard_token, token.trim(), 0o600)?;
        }
        let control_yaml = l.control_yaml();
        if create(&control_yaml, &control_yaml_text(&dir, a.control_port), 0o600)? {
            println!("Wrote {}.", control_yaml.display());
        }
        // No Tailscale: the relay gives the control plane its address, before the control plane (re)starts below.
        // Only where Tailscale isn't installed: one that's stopped or signed out means a plane meant for the tailnet,
        // which mustn't end up on the internet. --no-relay is remembered.
        if a.no_relay && crate::phone::relay_address(&std::fs::read_to_string(&control_yaml)?).is_none() {
            let choice = crate::phone::relay_choice(&l.config);
            if !choice.exists() {
                std::fs::write(&choice, "off\n")?;
            }
        }
        if !a.no_relay && matches!(crate::tailnet::detect(), Err(crate::tailnet::NotHere::Missing)) {
            match crate::phone::use_relay(control_bin, &db, &control_yaml, a.control_port) {
                Ok(addr) => relay_addr = addr,
                Err(e) => notes.push(format!("The relay couldn't give this computer an address for your phone: {e}")),
            }
        }
        units.push(control_unit(control_bin, &control_yaml));
    } else if a.join.is_some() && !token_file.exists() {
        anyhow::bail!("--join needs the node's token: --token-file <file>");
    } else if let Some(u) = existing_control.filter(|_| a.join.is_none()) {
        println!("This node already links to the control plane at {u}, so none runs here.");
    }

    // A plane someone else runs: marked in node.yaml, which only the person changes (sc-10787).
    if a.untrusted {
        mark_untrusted(&node_yaml)?;
        println!(
            "Marked the control plane as one this node doesn't trust (control.untrusted in {}).",
            node_yaml.display()
        );
    }

    // The gateway, unless this machine is set up already and names none.
    if let Some(gateway_bin) = &gateway_bin {
        let gateway_yaml = l.gateway_yaml();
        if create(
            &gateway_yaml,
            &gateway_yaml_text(a.port, control_bin.is_some().then_some(a.control_port), a.alerts_to.as_deref()),
            0o600,
        )? {
            println!("Wrote {}.", gateway_yaml.display());
        } else if a.alerts_to.is_some() {
            notes.push(format!(
                "{} existed, so --alerts-to wasn't written: set alerts.session there.",
                gateway_yaml.display()
            ));
        }
        units.push(gateway_unit(gateway_bin, &gateway_yaml));
    }

    for u in &units {
        u.install()?;
        println!("Started {} ({}). Logs: {}", u.description, u.label(), u.where_logs());
    }
    let out = Command::new(&node_bin).arg("install").output()?;
    if !out.status.success() {
        anyhow::bail!("fleetlayer-node install: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    println!("Started the node.");
    let lingering = || {
        let user = std::env::var("USER").unwrap_or_default();
        run(Command::new("loginctl").args(["show-user", &user, "-p", "Linger"])).is_ok_and(|o| o.trim() == "Linger=yes")
    };
    if !macos() && !lingering() {
        notes.push("To keep everything running while you're logged out: loginctl enable-linger \"$USER\"".into());
    }

    // Wait until the gateway answers and the plugins have announced themselves.
    let mut want: Vec<&str> = vec![];
    if control_bin.is_some() {
        want.push("control");
    }
    if !a.no_hub && fresh_node_yaml {
        want.push("ai-auth-hub");
    }
    if !a.no_pages && fresh_node_yaml {
        want.push("pages");
    }
    if dashboard && fresh_node_yaml {
        want.push("dashboard");
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(if gateway == Gateway::Leave { 0 } else { 45 });
    let mut status = None;
    while std::time::Instant::now() < deadline {
        if let Some(body) = local_get(a.port, "fleetlayer.localhost", "/api/status").await
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(&body)
        {
            let names: Vec<String> = v["services"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| s["name"].as_str().map(String::from))
                .collect();
            let done = want.iter().all(|w| names.iter().any(|n| n == w));
            status = Some(v);
            if done {
                break;
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    match &status {
        None if gateway == Gateway::Leave => {}
        None => println!(
            "\nThe gateway isn't answering yet on 127.0.0.1:{}. Logs: {}",
            a.port,
            units.last().map(|u| u.where_logs()).unwrap_or_default()
        ),
        Some(v) => {
            let names: Vec<&str> =
                v["services"].as_array().into_iter().flatten().filter_map(|s| s["name"].as_str()).collect();
            for w in want.iter().filter(|w| !names.contains(w)) {
                println!("\n{w} isn't up yet: fleetlayer status shows why.");
            }
        }
    }
    for n in notes {
        println!("\n{n}");
    }
    // Last, so it's what's on the screen: how the phone gets in (the addresses and login keys are in `status`).
    println!();
    match &control_bin {
        Some(control_bin) => {
            let reach = if let Some(addr) = &relay_addr {
                crate::phone::wait_for_relay(a.control_port, addr).await
            } else if a.no_tailscale {
                crate::phone::Reach::Not("Tailscale is off for this fleet (--no-tailscale).".into())
            } else {
                crate::phone::reach(a.control_port, true)
            };
            let code = match &reach {
                crate::phone::Reach::Tailnet(..) | crate::phone::Reach::Relay(..) => {
                    Some(crate::phone::pair_code(control_bin, &l.control().join("control.db"))?)
                }
                crate::phone::Reach::Not(_) => None,
            };
            crate::phone::print(&crate::phone::machine_name(), &reach, code.as_deref())?;
        }
        None => {
            println!("Fleetlayer is running on {}. See what's running: fleetlayer status", crate::phone::machine_name())
        }
    }
    Ok(())
}

/// What `up` does about the gateway (sc-12042). A fresh setup (no node.yaml) runs one; a machine already set up runs
/// the one its node.yaml names, or whose gateway.yaml is there from before node.yaml named it, and adds one only when
/// asked (`--gateway`). Otherwise `up` leaves it out: it never adds a piece to a machine set up some other way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gateway {
    /// Write gateway.yaml if it's missing, and run it.
    Run,
    /// Add `gateway:` to node.yaml, then run it.
    Add,
    /// None here.
    Leave,
}

fn gateway_plan(node_yaml: Option<&str>, gateway_yaml_exists: bool, asked: bool) -> Gateway {
    match node_yaml {
        None => Gateway::Run,
        Some(t) if t.lines().any(|l| l.starts_with("gateway:")) => Gateway::Run,
        Some(_) if asked => Gateway::Add,
        Some(_) if gateway_yaml_exists => Gateway::Run,
        Some(_) => Gateway::Leave,
    }
}

/// Whether `up` runs a control plane here, for a machine that hasn't joined one elsewhere (sc-12042): on a fresh
/// setup, and on one whose node.yaml links to a control plane here or whose control plane's settings are here. A
/// node.yaml without a `control:` section and no control.yaml is a node on its own.
fn control_plan(node_yaml: Option<&str>, control_yaml_exists: bool) -> bool {
    match node_yaml {
        None => true,
        Some(t) => control_yaml_exists || t.lines().any(|l| l.starts_with("control:")),
    }
}

/// The addresses `up` serves and the login keys it made, for `fleetlayer status` (they were the end of `up`'s output
/// before the phone's code took that place).
pub async fn print_addresses() {
    let port = if fleetlayer_protocol::local::instance().is_some() { 7690 } else { 7680 };
    let Some(body) = local_get(port, "fleetlayer.localhost", "/api/status").await else { return };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) else { return };
    println!("addresses (status page: http://fleetlayer.localhost:{port})");
    for s in v["services"].as_array().into_iter().flatten() {
        println!("  {:<16} {}", s["name"].as_str().unwrap_or(""), s["address"].as_str().unwrap_or(""));
    }
    let state = state_dir();
    for (what, file) in [("hub", "ai-auth-hub-login"), ("pages", "pages/login"), ("dashboard", "dashboard/login")] {
        let path = state.join(file);
        if path.exists() {
            println!("  {what} login key: {}", path.display());
        }
    }
}

pub fn down() -> anyhow::Result<()> {
    for u in [
        Unit { name: "gateway", description: "Fleetlayer gateway", args: vec![] },
        Unit { name: "control", description: "Fleetlayer control plane", args: vec![] },
    ] {
        if u.uninstall()? {
            println!("Stopped {}.", u.description);
        }
    }
    match find_bin("fleetlayer-node") {
        Ok(node) => {
            let out = Command::new(node).arg("uninstall").output()?;
            print!("{}", String::from_utf8_lossy(&out.stdout));
        }
        Err(e) => eprintln!("{e}"),
    }
    println!("Every file is still there: `fleetlayer up` starts it all again.");
    Ok(())
}

pub fn services(rest: &[String]) -> anyhow::Result<()> {
    let status = Command::new(find_bin("fleetlayer-gateway")?).arg("services").args(rest).status()?;
    if !status.success() {
        std::process::exit(status.code().unwrap_or(1));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_machine_without_an_agent_is_told_how_to_add_one() {
        let none = SessionPlugins {
            herdr: None,
            rex: None,
            tmux: None,
            herdr_core: false,
            orca: false,
            t3code: false,
            claude_code: false,
            harnesses: vec![],
            summaries: None,
        };
        assert!(no_agent_note(&none).is_some_and(|n| n.contains("fleetlayer up --add claude-code")));
        let codex = SessionPlugins { harnesses: vec![("codex", PathBuf::from("/bin/codex"))], ..none.clone() };
        assert!(no_agent_note(&codex).is_none());
        assert!(no_agent_note(&SessionPlugins { claude_code: true, ..none }).is_none());
    }

    #[test]
    fn herdr_core_gets_its_plugin_and_is_found_by_its_state_folder() {
        let blocks = session_blocks(&SessionPlugins { herdr_core: true, ..Default::default() });
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].0, "herdr-core");
        assert!(blocks[0].1.contains("command: fleetlayer-herdr-core"), "{}", blocks[0].1);
        if std::env::var_os("XDG_STATE_HOME").is_some() {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        assert!(!herdr_core_has_run(home.path()));
        std::fs::create_dir_all(home.path().join(".local/state/herdr-core/default")).unwrap();
        assert!(herdr_core_has_run(home.path()));
    }

    #[test]
    fn t3code_is_found_by_its_home() {
        let home = tempfile::tempdir().unwrap();
        if std::env::var_os("T3CODE_HOME").is_some() {
            return;
        }
        assert!(!t3code_has_run(home.path()));
        std::fs::create_dir_all(home.path().join(".t3/userdata")).unwrap();
        assert!(t3code_has_run(home.path()));
    }

    #[test]
    fn orca_is_found_by_its_profile_folder() {
        if std::env::var_os("ORCA_USER_DATA_PATH").is_some() || std::env::var_os("XDG_CONFIG_HOME").is_some() {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let profile = if cfg!(target_os = "macos") {
            home.path().join("Library/Application Support/orca")
        } else {
            home.path().join(".config/orca")
        };
        assert!(!orca_has_run(home.path()));
        std::fs::create_dir_all(&profile).unwrap();
        assert!(!orca_has_run(home.path()), "an empty folder (another program's) isn't Orca");
        std::fs::write(profile.join("Local State"), "{}").unwrap();
        assert!(orca_has_run(home.path()));
    }

    /// `up --add` on a node.yaml written before Orca (sc-12206 item 6): the item a fresh setup would write, at the end
    /// of plugins:, before anything after it; a plugin already there, one this machine can't run and a name that isn't
    /// a session plugin each say so.
    #[test]
    fn up_add_puts_a_missing_session_plugin_into_an_existing_node_yaml() {
        let before = "name: laptop\nplugins:\n  # Mine.\n  - name: herdr\n    command: fleetlayer-herdr\ngateway: \"http://127.0.0.1:7680\"\n";
        let sessions = SessionPlugins {
            herdr: Some("/h/.local/bin/herdr".into()),
            rex: None,
            tmux: None,
            herdr_core: false,
            orca: true,
            t3code: false,
            claude_code: false,
            harnesses: vec![],
            summaries: None,
        };
        let blocks = session_blocks(&sessions);
        let skipped = vec!["tmux: fleetlayer-tmux isn't installed next to fleetlayer".to_string()];
        let add = |names: &[&str]| {
            add_session_plugins(before, &names.iter().map(|n| n.to_string()).collect::<Vec<_>>(), &blocks, &skipped)
        };
        let (out, lines) = add(&["orca"]).unwrap();
        assert_eq!(lines, ["Added orca to node.yaml."]);
        let v: serde_json::Value = yaml_serde_from(&out);
        assert_eq!(v["plugins"][1]["name"], "orca");
        assert_eq!(v["plugins"][1]["command"], "fleetlayer-orca");
        assert_eq!(v["gateway"], "http://127.0.0.1:7680", "what came after plugins: stays");
        assert!(out.starts_with("name: laptop\nplugins:\n  # Mine.\n  - name: herdr\n"), "{out}");
        assert_eq!(
            yaml_text::plugin_text(&out, "orca"),
            yaml_text::plugin_text(&node_yaml_with(&sessions), "orca"),
            "the same item a fresh setup writes"
        );

        let (out, lines) = add(&["herdr", "tmux", "rex"]).unwrap();
        assert_eq!(out, before, "nothing added");
        assert_eq!(
            lines,
            [
                "herdr is already in node.yaml.",
                "Didn't add tmux: fleetlayer-tmux isn't installed next to fleetlayer.",
                "rex doesn't run here, so `up` didn't add it.",
            ]
        );
        assert!(
            add(&["pages"])
                .unwrap_err()
                .to_string()
                .contains("--add takes a session plugin: herdr, rex, tmux, herdr-core, orca")
        );
    }

    /// A fresh node.yaml with these session plugins and nothing else of note.
    fn node_yaml_with(sessions: &SessionPlugins) -> String {
        node_yaml_text("ws://x/v1/link", Path::new("/t"), "http://g", None, None, None, sessions)
    }

    #[test]
    fn written_files_parse_and_name_what_they_should() {
        let y = node_yaml_text(
            "ws://127.0.0.1:7600/v1/link",
            Path::new("/h/.config/fleetlayer/node-token"),
            "http://127.0.0.1:7680",
            Some(Path::new("/h/.local/state/fleetlayer/ai-auth-hub-login")),
            Some((Path::new("/h/.local/state/fleetlayer/pages/login"), Path::new("/h/Fleetlayer/personal"), 7680)),
            None,
            &SessionPlugins {
                herdr: Some("/h/.local/bin/herdr".into()),
                rex: Some(rex_app_cli(Path::new("/h"))),
                tmux: Some("/usr/bin/tmux".into()),
                herdr_core: false,
                orca: true,
                t3code: false,
                claude_code: true,
                harnesses: vec![("pi", "/h/.npm/bin/pi".into()), ("opencode", "/h/.npm/bin/opencode".into())],
                summaries: None,
            },
        );
        let v: serde_json::Value = yaml_serde_from(&y);
        assert_eq!(v["gateway"], "http://127.0.0.1:7680");
        assert_eq!(v["plugins"][0]["config"]["hub"]["listen"], "127.0.0.1:0");
        assert_eq!(
            v["plugins"][0]["grants"],
            serde_json::json!(["sync.publish", "reading.publish", "reading.subscribe"]),
            "the hub hears the machines' Codex readings (sc-12520)"
        );
        assert_eq!(v["plugins"][1]["config"]["base_url"], "http://pages.localhost:7680");
        assert_eq!(v["plugins"][1]["config"]["spaces"]["personal"]["dir"], "/h/Fleetlayer/personal/pages");
        assert_eq!(v["plugins"][2]["name"], "herdr");
        assert_eq!(v["plugins"][2]["config"]["program"], "/h/.local/bin/herdr");
        assert_eq!(v["plugins"][3]["name"], "rex");
        assert_eq!(
            v["plugins"][3]["config"]["program"],
            "/h/Library/Application Support/com.superlogical.rex/RexServer/Versions/Current/Rex Server.app/Contents/MacOS/rex",
            "Rex.app's CLI, its spaces quoted"
        );
        assert_eq!(v["plugins"][4]["name"], "tmux");
        assert_eq!(v["plugins"][4]["config"]["program"], "/usr/bin/tmux");
        assert_eq!(
            (v["plugins"][5]["name"].as_str(), v["plugins"][5]["command"].as_str()),
            (Some("orca"), Some("fleetlayer-orca"))
        );
        assert_eq!(v["plugins"][6]["command"], "fleetlayer-claude-code");
        assert_eq!((v["plugins"][7]["name"].as_str(), v["plugins"][7]["args"][0].as_str()), (Some("pi"), Some("pi")));
        assert_eq!(v["plugins"][7]["grants"][0], "reading.publish", "pi publishes its accounts' token counts");
        assert!(v["plugins"][8].get("grants").is_none(), "OpenCode publishes none");
        assert_eq!(v["plugins"][8]["command"], "fleetlayer-harness");
        assert_eq!(v["plugins"][8]["config"]["program"], "/h/.npm/bin/opencode");
        assert!(v["plugins"].get(9).is_none(), "summaries only when asked for");
        assert!(y.contains("# harnesses:") && v.get("harnesses").is_none(), "a commented hint only");
        let y = node_yaml_text(
            "ws://x/v1/link",
            Path::new("/t"),
            "http://g",
            None,
            None,
            None,
            &SessionPlugins { summaries: Some("/h/.local/bin/claude".into()), ..Default::default() },
        );
        let v: serde_json::Value = yaml_serde_from(&y);
        assert_eq!(v["plugins"][0]["name"], "summaries");
        assert_eq!(v["plugins"][0]["grants"][1], "summary.publish");
        assert_eq!(v["plugins"][0]["config"]["claude"], "/h/.local/bin/claude");
        let y = node_yaml_text(
            "ws://x/v1/link",
            Path::new("/t"),
            "http://g",
            None,
            None,
            Some(&DashboardFiles {
                login: Path::new("/s/dashboard/login"),
                control_token: Path::new("/s/dashboard/control-token"),
                port: 7690,
                control_port: 7700,
            }),
            &SessionPlugins::default(),
        );
        let v: serde_json::Value = yaml_serde_from(&y);
        assert_eq!(v["plugins"][0]["name"], "dashboard");
        assert_eq!(v["plugins"][0]["grants"][0], "access.check");
        assert_eq!(v["plugins"][0]["config"]["base_url"], "http://dashboard.localhost:7690");
        assert_eq!(v["plugins"][0]["config"]["control"]["url"], "http://127.0.0.1:7700");
        assert_eq!(v["plugins"][0]["config"]["control"]["token_file"], "/s/dashboard/control-token");
        let g: serde_json::Value = yaml_serde_from(&gateway_yaml_text(7680, Some(7600), Some("planning")));
        assert_eq!(g["listen"], "127.0.0.1:7680");
        assert_eq!(g["services"]["control"]["url"], "http://127.0.0.1:7600");
        assert_eq!(g["alerts"]["session"], "planning");
        let g: serde_json::Value = yaml_serde_from(&gateway_yaml_text(7680, None, None));
        assert!(g["services"].as_object().unwrap().is_empty());
    }

    fn yaml_serde_from(s: &str) -> serde_json::Value {
        yaml_serde::from_str(s).unwrap_or_else(|e| panic!("{e}\n{s}"))
    }

    #[test]
    fn untrusted_is_marked_in_the_control_block() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("node.yaml");
        let text = node_yaml_text(
            "wss://plane.acme.example/v1/link",
            Path::new("/t"),
            "http://127.0.0.1:7680",
            None,
            None,
            None,
            &SessionPlugins::default(),
        );
        std::fs::write(&f, &text).unwrap();
        mark_untrusted(&f).unwrap();
        mark_untrusted(&f).unwrap();
        let out = std::fs::read_to_string(&f).unwrap();
        assert_eq!(out.matches("untrusted: true").count(), 1, "{out}");
        let v = yaml_serde_from(&out);
        assert_eq!(v["control"]["untrusted"], true);
        assert_eq!(v["control"]["url"], "wss://plane.acme.example/v1/link");
        std::fs::write(&f, "name: laptop\n").unwrap();
        assert!(mark_untrusted(&f).unwrap_err().to_string().contains("by hand"));
    }

    #[test]
    fn an_existing_control_plane_is_kept() {
        let d = std::env::temp_dir().join(format!("fl-up-test-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("node.yaml");
        std::fs::write(&f, "name: laptop\ncontrol:\n  url: wss://control.example/v1/link\n  token_file: /x\n").unwrap();
        assert_eq!(existing_control_url(&f).as_deref(), Some("wss://control.example/v1/link"));
        assert!(!is_local_control("wss://control.example/v1/link", 7600));
        assert!(is_local_control("ws://127.0.0.1:7600/v1/link", 7600));
        assert!(is_local_control("ws://localhost:7700/v1/link", 7700));
        assert!(is_local_control("ws://[::1]:7600/v1/link", 7600));
        assert!(!is_local_control("ws://10.0.0.5:7600/v1/link", 7600));
        // Joined through a tunnel: a loopback address, but not this machine's control plane.
        assert!(!is_local_control("ws://127.0.0.1:7610/v1/link", 7600), "another port");
        // A first `up` that stopped after writing node.yaml, before the control plane's files: still ours on a rerun.
        assert!(is_local_control("ws://127.0.0.1:7600/v1/link", 7600));
        assert!(!is_local_control("ws://localhost/v1/link", 7600), "no port is port 80");
        std::fs::write(&f, "name: laptop\n").unwrap();
        assert_eq!(existing_control_url(&f), None);
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// A machine set up some other way (its node.yaml written by config management) keeps exactly what it names: no
    /// gateway or control plane is added unasked (sc-12042). A fresh setup gets both.
    #[test]
    fn an_existing_setup_runs_only_what_it_names() {
        let joined = "control:\n  url: wss://plane.example/v1/link\n  token_file: /x/node-token\nplugins: []\n";
        let on_its_own = "plugins: []\n";
        let named = "control:\n  url: ws://127.0.0.1:7600/v1/link\ngateway: http://127.0.0.1:7680\n";
        assert_eq!(gateway_plan(None, false, false), Gateway::Run, "a fresh setup");
        assert_eq!(gateway_plan(Some(joined), false, false), Gateway::Leave, "names none: left out");
        assert_eq!(gateway_plan(Some(joined), false, true), Gateway::Add, "--gateway");
        assert_eq!(gateway_plan(Some(joined), true, false), Gateway::Run, "its gateway.yaml from before");
        assert_eq!(gateway_plan(Some(named), false, false), Gateway::Run);
        assert_eq!(gateway_plan(Some("# gateway: off\n"), false, false), Gateway::Leave, "a comment isn't a setting");
        assert!(control_plan(None, false), "a fresh setup");
        assert!(!control_plan(Some(on_its_own), false), "a node on its own stays on its own");
        assert!(control_plan(Some(on_its_own), true), "its control plane's settings are here");
        assert!(control_plan(Some(named), false));
    }

    #[test]
    fn units_carry_their_arguments() {
        let u = Unit {
            name: "gateway",
            description: "Fleetlayer gateway",
            args: vec!["/x/fleetlayer-gateway".into(), "serve".into()],
        };
        let text = u.render("/usr/bin:/bin");
        assert!(text.contains("fleetlayer-gateway"));
        assert!(text.contains("/usr/bin:/bin"));
        if !macos() {
            assert!(text.contains("ExecStart=\"/x/fleetlayer-gateway\" \"serve\""), "{text}");
        }
    }
}
