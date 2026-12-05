//! fleetlayer-spend: this month's spend and where it's heading, for each cloud and AI account, tagged by purpose
//! (`agents`, `ci`, `production`...), published as `spend.month` readings, with `spend.budget` readings for each
//! purpose's budget (`docs/plugins/spend.md`). The dashboard's Capacity tab shows them to people allowed to read this
//! node.
//!
//! Run it on a node of its own Unix user (a `billing` user): its credentials are read-only billing keys, and its
//! readings are money, so the access policy lets only the admins read that node. Its config section in `node.yaml`
//! (all optional): `settings` (default `~/.config/fleetlayer/spend.yaml`). Grant: `reading.publish`.
//!
//! Commands: `check [file]` reads the settings and says what it found; `probe <account>` asks one account now and
//! prints the answer (to test a key).

mod providers;
mod settings;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use clap::{Parser, Subcommand};
use fleetlayer_plugin::{Handler, Peer, answer, params};
use fleetlayer_protocol::acp::{self, Capabilities, Implementation, InitializeRequest, InitializeResponse};
use fleetlayer_protocol::ext::{self, NodeMeta, PluginMeta, PluginStatusReport, Reading, Roles, meta_key};
use fleetlayer_protocol::rpc::RpcError;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::settings::{Account, Settings};

pub const KIND: &str = "spend.month";
/// The accounts and budgets there are now (`{accounts: [keys], budgets: [{tag, monthly, currency}]}`).
pub const INDEX_KIND: &str = "spend.index";
/// How often it looks at the settings and at which accounts are due.
const ROUND: Duration = Duration::from_secs(60);
/// It republishes every reading this often, so a reader can tell a stale figure from a live one.
const REPUBLISH: jiff::SignedDuration = jiff::SignedDuration::from_hours(1);
/// Failed asks in a row before an account is a problem.
const FAILS_BEFORE_PROBLEM: u32 = 3;
/// How long an account's credentials file may be missing or unreadable before it's a problem: on a new node the
/// 1Password plugin writes the files a minute or two after the plugin starts.
const CREDENTIALS_GRACE: jiff::SignedDuration = jiff::SignedDuration::from_mins(10);

#[derive(Parser, Debug)]
#[command(name = "fleetlayer-spend", version = fleetlayer_protocol::build::VERSION_LINE, about = "This month's spend for each cloud and AI account, as readings")]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Read a settings file (default ~/.config/fleetlayer/spend.yaml) and print its accounts and budgets.
    Check { file: Option<PathBuf> },
    /// Ask one account now and print what it answers.
    Probe {
        account: String,
        #[arg(long)]
        file: Option<PathBuf>,
    },
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    settings: Option<PathBuf>,
    /// Where it keeps when each account was last read (default ~/.local/state/fleetlayer/spend).
    state_dir: Option<PathBuf>,
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

fn expand(home: &Path, p: PathBuf) -> PathBuf {
    match p.strip_prefix("~") {
        Ok(rest) => home.join(rest),
        Err(_) => p,
    }
}

fn default_settings(home: &Path) -> PathBuf {
    home.join(".config/fleetlayer/spend.yaml")
}

fn load(path: &Path, home: &Path) -> Result<Settings, String> {
    match std::fs::read_to_string(path) {
        Ok(t) => settings::parse(&t, home).map_err(|e| format!("{}:\n{e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// The account's credentials, from its file. A file others may read is refused: it holds a billing key. The file is
/// opened once and its mode read from the open file, so it can't be swapped between the check and the read.
fn credentials(a: &Account) -> Result<HashMap<String, String>, String> {
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;
    let Some(path) = &a.credentials else { return Ok(HashMap::new()) };
    let mut f = std::fs::File::open(path).map_err(|e| format!("its credentials file {}: {e}", path.display()))?;
    let meta = f.metadata().map_err(|e| format!("its credentials file {}: {e}", path.display()))?;
    if meta.mode() & 0o077 != 0 {
        return Err(format!("its credentials file {} can be read by others: make it mode 0600", path.display()));
    }
    let mut text = String::new();
    f.read_to_string(&mut text).map_err(|e| format!("its credentials file {}: {e}", path.display()))?;
    Ok(settings::read_env(&text))
}

/// HTTPS only, and no redirects: a key must never follow one to another host (reqwest keeps headers such as
/// `x-api-key` across a redirect).
fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("fleetlayer-spend/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("an HTTP client")
}

/// The reading for one account's answer.
fn reading(a: &Account, s: &providers::Spend, now: Timestamp) -> Reading {
    let (first, next) = providers::month(now);
    let mut data = json!({
        "provider": a.provider.word(), "account": a.name, "label": a.label, "category": a.category, "tags": a.tags,
        "currency": s.currency, "spent": s.spent, "forecast": s.forecast, "source": s.source,
        "periodStart": providers::start_of(first), "periodEnd": providers::start_of(next),
        "every": a.every.as_secs(),
    });
    if let Some(b) = a.budget {
        data["budget"] = json!(b);
    }
    Reading { kind: KIND.into(), key: key(a), at: now, node: None, data }
}

fn key(a: &Account) -> String {
    format!("{}/{}", a.provider.word(), a.name)
}

/// The accounts and budgets there are now, so a reader counts only these (readings are never deleted: an account
/// taken out of the settings would otherwise be counted for ever).
fn index(s: &Settings, now: Timestamp) -> Reading {
    let budgets: Vec<Value> =
        s.budgets.iter().map(|b| json!({"tag": b.tag, "monthly": b.monthly, "currency": b.currency})).collect();
    Reading {
        kind: INDEX_KIND.into(),
        key: "index".into(),
        at: now,
        node: None,
        data: json!({"accounts": s.accounts.iter().map(key).collect::<Vec<_>>(), "budgets": budgets}),
    }
}

/// What each account last did, kept in the state directory: a restart mustn't ask every account again at once (each
/// AWS Cost Explorer request costs money).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct State {
    last_try: Option<Timestamp>,
    last_ok: Option<(Timestamp, providers::Spend)>,
    #[serde(skip)]
    published: Option<Timestamp>,
    fails: u32,
    /// For the status: short, never a provider's whole answer.
    error: Option<String>,
    /// Since when its credentials file has been missing or unreadable. The provider isn't asked meanwhile, and
    /// the file is looked at again every round, so a file that arrives late costs no interval.
    #[serde(skip)]
    no_credentials_since: Option<Timestamp>,
}

struct Runner {
    peer: Peer,
    settings_path: PathBuf,
    state_file: PathBuf,
    home: PathBuf,
    http: reqwest::Client,
    states: Mutex<HashMap<String, State>>,
    index: Mutex<Option<(Timestamp, Value)>>,
}

/// Whether an account is due: its interval has passed since the last try, or the last try was in an earlier month
/// (the new month starts afresh once, not on every round while it fails).
fn due(st: &State, every: jiff::SignedDuration, now: Timestamp) -> bool {
    match st.last_try {
        None => true,
        Some(t) => now.duration_since(t) >= every || providers::month(t).0 != providers::month(now).0,
    }
}

/// Whether an account has gone too long without a good read: twice its interval and an hour.
fn overdue(st: &State, every: jiff::SignedDuration, now: Timestamp) -> bool {
    let Some(tried) = st.last_try else { return false };
    let limit = every * 2 + jiff::SignedDuration::from_hours(1);
    match &st.last_ok {
        Some((t, _)) => now.duration_since(*t) > limit,
        None => now.duration_since(tried) > limit || st.fails >= FAILS_BEFORE_PROBLEM,
    }
}

/// Whether its credentials file has been missing or unreadable for longer than the grace.
fn no_credentials(st: &State, now: Timestamp) -> bool {
    st.no_credentials_since.is_some_and(|t| now.duration_since(t) > CREDENTIALS_GRACE)
}

impl Runner {
    fn load_states(path: &Path) -> HashMap<String, State> {
        std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    async fn save_states(&self) {
        let states = self.states.lock().await.clone();
        let Ok(bytes) = serde_json::to_vec(&states) else { return };
        let path = &self.state_file;
        let res = (|| -> std::io::Result<()> {
            if let Some(d) = path.parent() {
                std::fs::create_dir_all(d)?;
            }
            let tmp = path.with_extension("json.tmp");
            std::fs::write(&tmp, &bytes)?;
            std::fs::rename(tmp, path)
        })();
        if let Err(e) = res {
            tracing::warn!("saving the spend state: {e}");
        }
    }

    async fn round(&self) {
        let now = Timestamp::now();
        let missing = !self.settings_path.exists();
        let s = match load(&self.settings_path, &self.home) {
            Ok(s) => s,
            Err(e) => {
                self.peer.notify(
                    ext::method::PLUGIN_STATUS,
                    &PluginStatusReport {
                        problem: Some(format!("its settings can't be read: {e}")),
                        detail: json!({}),
                    },
                );
                return;
            }
        };
        let mut readings = vec![];
        let mut asked = false;
        for a in &s.accounts {
            let mut st = self.states.lock().await.get(&a.name).cloned().unwrap_or_default();
            if due(&st, a.every, now) {
                let creds = match credentials(a) {
                    Ok(c) => {
                        st.no_credentials_since = None;
                        c
                    }
                    Err(e) => {
                        st.no_credentials_since.get_or_insert(now);
                        st.error = Some(e);
                        self.states.lock().await.insert(a.name.clone(), st);
                        continue;
                    }
                };
                st.last_try = Some(now);
                asked = true;
                // Saved before asking, so a crash in the middle doesn't ask again at once on restart.
                self.states.lock().await.insert(a.name.clone(), st.clone());
                self.save_states().await;
                let answer = providers::fetch(&self.http, a, &creds, now).await;
                match answer {
                    Ok(spend) => {
                        st.fails = 0;
                        st.error = None;
                        st.last_ok = Some((now, spend));
                        st.published = None;
                    }
                    Err(e) => {
                        tracing::warn!(account = %a.name, "asking for spend: {e}");
                        st.fails += 1;
                        st.error = Some(e);
                    }
                }
            }
            if let Some((at, spend)) = &st.last_ok
                && st.published.is_none_or(|p| now.duration_since(p) >= REPUBLISH)
            {
                // Published with the time it was read, so the figure's age shows.
                readings.push(reading(a, spend, *at));
                st.published = Some(now);
            }
            self.states.lock().await.insert(a.name.clone(), st);
        }
        // The index on change, and hourly.
        let idx = index(&s, now);
        {
            let mut last = self.index.lock().await;
            if last.as_ref().is_none_or(|(t, d)| *d != idx.data || now.duration_since(*t) >= REPUBLISH) {
                *last = Some((now, idx.data.clone()));
                readings.push(idx);
            }
        }
        if !readings.is_empty() {
            self.peer.notify(ext::method::READING_PUBLISH, &json!({"readings": readings}));
        }
        // Forget accounts taken out of the settings.
        self.states.lock().await.retain(|k, _| s.accounts.iter().any(|a| &a.name == k));
        if asked {
            self.save_states().await;
        }
        self.status(&s, missing, now).await;
    }

    async fn status(&self, s: &Settings, missing: bool, now: Timestamp) {
        let states = self.states.lock().await;
        let failing: Vec<String> = s
            .accounts
            .iter()
            .filter_map(|a| {
                let st = states.get(&a.name)?;
                (st.fails >= FAILS_BEFORE_PROBLEM || overdue(st, a.every, now) || no_credentials(st, now)).then(|| {
                    format!("{}: {}", a.name, st.error.clone().unwrap_or_else(|| "no good read lately".into()))
                })
            })
            .collect();
        let problem = if missing {
            Some(format!("no settings file at {}: add the accounts to read", self.settings_path.display()))
        } else {
            (!failing.is_empty()).then(|| format!("can't read spend for {}", failing.join("; ")))
        };
        let detail: Value = s
            .accounts
            .iter()
            .map(|a| {
                let st = states.get(&a.name);
                (a.name.clone(), json!({"lastOk": st.and_then(|s| s.last_ok.as_ref().map(|(t, _)| *t)), "fails": st.map_or(0, |s| s.fails)}))
            })
            .collect::<serde_json::Map<_, _>>()
            .into();
        self.peer.notify(ext::method::PLUGIN_STATUS, &PluginStatusReport { problem, detail });
    }
}

#[derive(Default)]
struct Plugin {
    started: Mutex<bool>,
}

struct SpendHandler(Arc<Plugin>);

#[async_trait]
impl Handler for SpendHandler {
    async fn request(&self, peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
        match method {
            acp::method::INITIALIZE => {
                let req: InitializeRequest = params(p)?;
                let node: NodeMeta = ext::get_meta(req.client_capabilities.meta.as_ref(), meta_key::NODE)
                    .map_err(RpcError::invalid_params)?
                    .ok_or_else(|| RpcError::refused("fleetlayer-spend runs under a Fleetlayer node"))?;
                let config: Config = match &node.config {
                    Value::Null => Config::default(),
                    c => serde_json::from_value(c.clone()).map_err(|e| {
                        RpcError::invalid_params(format!("spend's config takes settings and state_dir ({e})"))
                    })?,
                };
                let home = PathBuf::from(&node.home);
                let settings_path = config.settings.map_or_else(|| default_settings(&home), |p| expand(&home, p));
                let state_file = config
                    .state_dir
                    .map_or_else(|| home.join(".local/state/fleetlayer/spend"), |p| expand(&home, p))
                    .join("state.json");
                let mut started = self.0.started.lock().await;
                if !*started {
                    *started = true;
                    let r = Arc::new(Runner {
                        peer: peer.clone(),
                        settings_path,
                        states: Mutex::new(Runner::load_states(&state_file)),
                        state_file,
                        home,
                        http: http(),
                        index: Mutex::default(),
                    });
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        while !r.peer.is_closed() {
                            r.round().await;
                            tokio::time::sleep(ROUND).await;
                        }
                    });
                }
                let meta = PluginMeta { protocol: fleetlayer_protocol::PROTOCOL, roles: Roles::default() };
                answer(&InitializeResponse {
                    protocol_version: fleetlayer_protocol::ACP_PROTOCOL,
                    agent_capabilities: Capabilities {
                        meta: Some(ext::meta_with(meta_key::PLUGIN, &meta)),
                        ..Default::default()
                    },
                    agent_info: Some(Implementation {
                        name: "fleetlayer-spend".into(),
                        title: Some("Spend".into()),
                        version: env!("CARGO_PKG_VERSION").into(),
                    }),
                    auth_methods: vec![],
                })
            }
            ext::method::PING => Ok(json!({})),
            _ => Err(RpcError::method_not_found(method)),
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let home = home();
    match args.command {
        None => {
            tracing_subscriber::fmt()
                .with_writer(std::io::stderr)
                .with_ansi(false)
                .with_env_filter(
                    tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
                )
                .init();
            fleetlayer_plugin::serve_stdio(Arc::new(SpendHandler(Arc::new(Plugin::default())))).await;
            Ok(())
        }
        Some(Command::Check { file }) => {
            let path = file.unwrap_or_else(|| default_settings(&home));
            let s = load(&path, &home).map_err(|e| anyhow::anyhow!(e))?;
            println!("{}: {} accounts, {} budgets", path.display(), s.accounts.len(), s.budgets.len());
            for a in &s.accounts {
                let creds = match (&a.credentials, credentials(a)) {
                    (None, _) => "no key needed".to_string(),
                    (Some(_), Ok(c)) => {
                        let missing: Vec<&str> =
                            a.provider.needs().iter().copied().filter(|k| !c.contains_key(*k)).collect();
                        if missing.is_empty() {
                            "key file ok".into()
                        } else {
                            format!("key file lacks {}", missing.join(", "))
                        }
                    }
                    (Some(_), Err(e)) => e,
                };
                println!(
                    "  {} ({}): {}, tags [{}], every {}, {creds}",
                    a.name,
                    a.provider.word(),
                    a.label,
                    a.tags.join(", "),
                    a.every
                );
            }
            for b in &s.budgets {
                println!("  budget {}: {} {} a month", b.tag, b.monthly, b.currency);
            }
            Ok(())
        }
        Some(Command::Probe { account, file }) => {
            let path = file.unwrap_or_else(|| default_settings(&home));
            let s = load(&path, &home).map_err(|e| anyhow::anyhow!(e))?;
            let a = s
                .accounts
                .iter()
                .find(|a| a.name == account)
                .ok_or_else(|| anyhow::anyhow!("no account called {account} in {}", path.display()))?;
            let c = credentials(a).map_err(|e| anyhow::anyhow!(e))?;
            let spend = providers::fetch(&http(), a, &c, Timestamp::now()).await.map_err(|e| anyhow::anyhow!(e))?;
            println!(
                "{}: {:.2} {} so far this month ({}), forecast {}",
                a.name,
                spend.spent,
                spend.currency,
                spend.source,
                spend.forecast.map(|f| format!("{f:.2} {}", spend.currency)).unwrap_or_else(|| "none yet".into())
            );
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reading_carries_tags_and_the_period() {
        let s = settings::parse(
            "accounts:\n  - { name: chatgpt, provider: fixed, monthly: 200, currency: USD, tags: [agents], budget: 250 }\n",
            Path::new("/"),
        )
        .unwrap();
        let a = &s.accounts[0];
        let now: Timestamp = "2026-11-16T00:00:00Z".parse().unwrap();
        let spend =
            providers::Spend { spent: 200.0, forecast: Some(200.0), currency: "USD".into(), source: "fixed".into() };
        let r = reading(a, &spend, now);
        assert_eq!(r.key, "fixed/chatgpt");
        assert_eq!(r.data["tags"], json!(["agents"]));
        assert_eq!((r.data["budget"].as_f64(), r.data["category"].as_str()), (Some(250.0), Some("other")));
        assert_eq!(r.data["periodStart"], json!("2026-11-01T00:00:00Z"));
    }

    #[test]
    fn an_account_is_asked_on_its_interval_and_once_a_new_month_however_often_it_fails() {
        let every = jiff::SignedDuration::from_hours(6);
        let t: Timestamp = "2026-11-30T23:00:00Z".parse().unwrap();
        let mut st = State::default();
        assert!(due(&st, every, t));
        st.last_try = Some(t);
        assert!(!due(&st, every, t + jiff::SignedDuration::from_mins(30)));
        // Past midnight it's a new month: due once...
        let dec = t + jiff::SignedDuration::from_hours(2);
        assert!(due(&st, every, dec));
        // ...and after a failed try in December, not again until its interval has passed.
        st.last_try = Some(dec);
        st.fails = 1;
        assert!(!due(&st, every, dec + jiff::SignedDuration::from_mins(1)));
        assert!(due(&st, every, dec + every));
    }

    #[test]
    fn an_account_without_a_good_read_for_long_is_overdue() {
        let every = jiff::SignedDuration::from_hours(1);
        let t: Timestamp = "2026-11-16T00:00:00Z".parse().unwrap();
        let spend = providers::Spend { spent: 1.0, forecast: None, currency: "USD".into(), source: "api".into() };
        let st = State { last_try: Some(t), last_ok: Some((t, spend)), ..Default::default() };
        assert!(!overdue(&st, every, t + jiff::SignedDuration::from_hours(2)));
        assert!(overdue(&st, every, t + jiff::SignedDuration::from_hours(4)));
        assert!(!overdue(&State::default(), every, t));
        // The state survives a restart.
        let saved: HashMap<String, State> =
            serde_json::from_str(&serde_json::to_string(&HashMap::from([("a".to_string(), st)])).unwrap()).unwrap();
        assert_eq!(saved["a"].last_try, Some(t));
    }

    #[test]
    fn a_missing_credentials_file_is_a_problem_only_after_the_grace() {
        let t: Timestamp = "2026-11-16T00:00:00Z".parse().unwrap();
        let st = State { no_credentials_since: Some(t), ..Default::default() };
        assert!(!no_credentials(&st, t + jiff::SignedDuration::from_mins(5)));
        assert!(no_credentials(&st, t + jiff::SignedDuration::from_mins(11)));
        assert!(!no_credentials(&State::default(), t));
    }

    #[test]
    fn a_credentials_file_others_can_read_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("do.env");
        std::fs::write(&f, "DIGITALOCEAN_TOKEN=x\n").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
        let text = format!("accounts:\n  - {{ name: do, provider: digitalocean, credentials: {} }}\n", f.display());
        let s = settings::parse(&text, Path::new("/")).unwrap();
        assert!(credentials(&s.accounts[0]).unwrap_err().contains("mode 0600"));
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(credentials(&s.accounts[0]).unwrap()["DIGITALOCEAN_TOKEN"], "x");
    }
}
