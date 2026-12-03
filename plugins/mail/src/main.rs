//! fleetlayer-mail: tells people by email what happened to their sign-in and access (`docs/plugins/mail.md`).
//!
//! It subscribes to the control plane's `security` channel, turns each event of a kind it has words for into an email
//! to the person's verified address, keeps it in an outbox until the provider (SMTP or Postmark) takes it, and reports
//! a stuck outbox as the plugin's problem, so the node's health shows it. It runs on a node of its own Unix user: it
//! holds the provider's secret and hears people's addresses, which the agents on other nodes must not.
//!
//! Grants: `event.subscribe` and `event.subscribe.security`, with a policy rule naming it (`allow: [{who:
//! plugin:mail@<node>, can: subscribe, to: channel:security}]`).
//!
//! Commands: `preview <kind>` prints an email with made-up details; `send-test --config <file> --to <address>` sends
//! one through the provider a config file names (the plugin's `config:` section as YAML).

mod config;
mod engine;
mod outbox;
mod provider;
mod templates;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use clap::{Parser, Subcommand};
use fleetlayer_plugin::{Handler, Peer, answer, params};
use fleetlayer_protocol::acp::{self, Capabilities, Implementation, InitializeRequest, InitializeResponse};
use fleetlayer_protocol::ext::{self, NodeMeta, PluginMeta, PluginStatusReport, Roles, meta_key};
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::config::{Config, Section};
use crate::engine::{Engine, Taken};
use crate::outbox::{GIVE_UP_AFTER_MS, Outbox, backoff_ms};
use crate::provider::{Fail, Provider};

/// A waiting email older than this is the plugin's problem (the provider refuses or can't be reached).
const STUCK_AFTER_MS: i64 = 15 * 60 * 1000;

#[derive(Parser, Debug)]
#[command(name = "fleetlayer-mail", version, about = "Tells people by email what happened to their sign-in and access")]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Print the email for a kind with made-up details (with --templates, as a deployer's files make it).
    Preview {
        kind: String,
        #[arg(long)]
        templates: Option<PathBuf>,
    },
    /// Send one test email through the provider a config file names (the plugin's config section, as YAML).
    SendTest {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        to: String,
    },
}

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

struct Running {
    config: Config,
    engine: Mutex<Engine>,
    suppressed: Mutex<engine::Suppressed>,
    outbox: Outbox,
    provider: Box<dyn Provider>,
    peer: Peer,
    problem: Mutex<Option<String>>,
}

impl Running {
    /// Take one event: queue its email, if it makes one. Never fails the delivery for want of an email.
    async fn take(&self, id: i64, event: &Value, source: &str) {
        if self.config.section.bounces_channel.as_deref().is_some_and(|c| event["channel"] == c) {
            if self.suppressed.lock().await.take(event) {
                let key = event["body"]["messageKey"].as_str().unwrap_or("an email").to_string();
                tracing::warn!(key, "an address bounced for good or complained: only security email goes to it now");
                self.publish_bounce_notice(event, &key).await;
            }
            return;
        }
        let taken = self.engine.lock().await.take(id, event, source, now_ms());
        match taken {
            Ok(Taken::Queue(mail)) => match self.outbox.put(&mail) {
                // Every email today is about security, which can't be turned off: it goes even to an address that
                // bounced for good, and the log says so.
                Ok(true) if self.suppressed.lock().await.has(&mail.to) => {
                    tracing::warn!(key = %mail.key, "queued a security email to an address that bounced for good")
                }
                Ok(true) => tracing::info!(key = %mail.key, kind = %mail.kind, "queued an email"),
                Ok(false) => {}
                Err(e) => tracing::error!(key = %mail.key, "queueing an email: {e}"),
            },
            Ok(Taken::NoAddress(handle)) => {
                tracing::warn!("person:{handle} has no verified address: their security emails aren't sent");
                self.publish_notice(&handle).await;
            }
            Ok(Taken::Skip(_)) => {}
            Err(e) => tracing::error!("a template failed: {e}"),
        }
    }

    async fn publish_bounce_notice(&self, event: &Value, key: &str) {
        let domain = event["body"]["domain"].as_str().unwrap_or("an unknown domain");
        let e = json!({"channel": "notices", "kind": "mail.bounced", "subject": key,
            "summary": format!("{key} bounced for good or was marked as spam (an address at {domain}): only security \
                email goes to that address now; check the person's address"),
            "body": {"messageKey": key, "domain": domain, "kind": event["kind"]}, "at": jiff::Timestamp::now()});
        let _ = self.peer.request_within::<_, Value>(ext::method::EVENT_PUBLISH, &e, Duration::from_secs(20)).await;
    }

    async fn publish_notice(&self, handle: &str) {
        let e = json!({"channel": "notices", "kind": "mail.no_address", "subject": format!("person:{handle}"),
            "summary": format!("person:{handle} has no verified email address, so their security emails aren't sent: \
                set one with fleetlayer-control person email"),
            "body": {"handle": handle}, "at": jiff::Timestamp::now()});
        let _ = self.peer.request_within::<_, Value>(ext::method::EVENT_PUBLISH, &e, Duration::from_secs(20)).await;
    }

    /// One pass over the outbox: send what's due, give up on what's been failing for a day.
    async fn round(&self) {
        let now = now_ms();
        let from = self.config.section.from.clone();
        for mut mail in self.outbox.waiting() {
            if mail.next_at > now {
                continue;
            }
            let result = self.provider.send(&from, &mail).await;
            let finished = match result {
                Ok(()) => Some("sent".to_string()),
                Err(Fail::Never(why)) => Some(format!("gave up: {why}")),
                Err(Fail::Again(why)) if now - mail.queued_at >= GIVE_UP_AFTER_MS => {
                    Some(format!("gave up after a day: {why}"))
                }
                Err(Fail::Again(why)) => {
                    mail.tries += 1;
                    mail.next_at = now + backoff_ms(mail.tries);
                    tracing::warn!(key = %mail.key, tries = mail.tries, "sending failed, trying again: {why}");
                    mail.last_error = Some(why);
                    let _ = self.outbox.update(&mail);
                    None
                }
            };
            if let Some(status) = finished {
                tracing::info!(key = %mail.key, kind = %mail.kind, provider = self.provider.name(), "{status}");
                if let Err(e) = self.outbox.finish(&mail, &status, now) {
                    tracing::error!(key = %mail.key, "finishing an email: {e}");
                }
            }
        }
        self.report().await;
    }

    /// The plugin's problem for the node's health: an email waiting too long, with the provider's last word.
    async fn report(&self) {
        let now = now_ms();
        let waiting = self.outbox.waiting();
        let stuck = waiting.iter().find(|m| now - m.queued_at >= STUCK_AFTER_MS);
        let problem = stuck.map(|m| {
            format!(
                "an email has waited {} minutes to go out through {}: {}",
                (now - m.queued_at) / 60_000,
                self.provider.name(),
                m.last_error.as_deref().unwrap_or("not tried yet")
            )
        });
        let mut last = self.problem.lock().await;
        let suppressed = self.suppressed.lock().await.hashes.len();
        let detail = json!({"waiting": waiting.len(), "lastSent": self.outbox.last_sent(), "provider": self.provider.name(),
            "suppressed": suppressed});
        if *last != problem || problem.is_some() {
            self.peer.notify(ext::method::PLUGIN_STATUS, &PluginStatusReport { problem: problem.clone(), detail });
        }
        *last = problem;
    }
}

#[derive(Default)]
struct Plugin {
    running: Mutex<Option<Arc<Running>>>,
}

struct MailHandler(Arc<Plugin>);

fn node_meta(p: Value) -> Result<NodeMeta, RpcError> {
    let req: InitializeRequest = params(p)?;
    ext::get_meta(req.client_capabilities.meta.as_ref(), meta_key::NODE)
        .map_err(RpcError::invalid_params)?
        .ok_or_else(|| RpcError::refused("fleetlayer-mail runs under a Fleetlayer node"))
}

/// Subscribe to `security`, trying again while the node isn't linked yet; then read what was missed while away.
async fn subscribe(r: Arc<Running>) {
    let mut wait = Duration::from_secs(1);
    loop {
        let sub = r
            .peer
            .request_within::<_, Value>(
                ext::method::EVENT_SUBSCRIBE,
                &json!({"channel": engine::CHANNEL}),
                Duration::from_secs(15),
            )
            .await;
        match sub {
            Ok(_) => break,
            Err(e) if e.code == fleetlayer_protocol::rpc::code::REFUSED => {
                let why = format!(
                    "can't hear the security channel ({}): grant event.subscribe.security and add a rule naming the plugin",
                    e.message
                );
                tracing::error!("{why}");
                *r.problem.lock().await = Some(why.clone());
                r.peer
                    .notify(ext::method::PLUGIN_STATUS, &PluginStatusReport { problem: Some(why), detail: json!({}) });
                return;
            }
            Err(e) => tracing::warn!("can't subscribe to security yet ({}): trying again", e.message),
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(Duration::from_secs(60));
    }
    tracing::info!("telling people of security events by email");
    if let Some(ch) = r.config.section.bounces_channel.clone() {
        match r
            .peer
            .request_within::<_, Value>(ext::method::EVENT_SUBSCRIBE, &json!({"channel": ch}), Duration::from_secs(15))
            .await
        {
            Ok(_) => tracing::info!("hearing bounces on {ch}"),
            Err(e) => tracing::error!("can't hear bounces on {ch}: {}", e.message),
        }
    }
    let missed = r
        .peer
        .request_within::<_, Value>(ext::method::EVENT_MISSED, &json!({"limit": 500}), Duration::from_secs(30))
        .await;
    if let Ok(v) = missed {
        for e in v["events"].as_array().into_iter().flatten() {
            let id = e["id"].as_i64().unwrap_or_default();
            let source = e["source"].as_str().unwrap_or_default().to_string();
            r.take(id, e, &source).await;
        }
    }
}

#[async_trait]
impl Handler for MailHandler {
    async fn request(&self, peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
        match method {
            acp::method::INITIALIZE => {
                let node = node_meta(p)?;
                let home = PathBuf::from(&node.home);
                let section: Section = serde_json::from_value(node.config.clone()).map_err(|e| {
                    RpcError::invalid_params(format!("the mail plugin's config: {e} (docs/plugins/mail.md)"))
                })?;
                let config = Config::from_section(&home, section).map_err(RpcError::invalid_params)?;
                let mut slot = self.0.running.lock().await;
                if slot.is_none() {
                    let outbox = Outbox::open(&config.state_dir).map_err(RpcError::internal)?;
                    let provider = provider::from_config(&config).map_err(RpcError::invalid_params)?;
                    let engine = Engine::open(
                        &config.state_dir,
                        config.templates_dir.clone(),
                        config.section.manage_url.clone(),
                    );
                    let suppressed = engine::Suppressed::open(&config.state_dir);
                    let r = Arc::new(Running {
                        config,
                        engine: Mutex::new(engine),
                        suppressed: Mutex::new(suppressed),
                        outbox,
                        provider,
                        peer: peer.clone(),
                        problem: Mutex::new(None),
                    });
                    *slot = Some(r.clone());
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        subscribe(r.clone()).await;
                        while !r.peer.is_closed() {
                            r.round().await;
                            tokio::time::sleep(Duration::from_secs(10)).await;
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
                        name: "fleetlayer-mail".into(),
                        title: Some("Mail".into()),
                        version: env!("CARGO_PKG_VERSION").into(),
                    }),
                    auth_methods: vec![],
                })
            }
            ext::method::PING => Ok(json!({})),
            // Answered once queued (the node waits 5 seconds); the email goes from the outbox.
            ext::method::EVENT_DELIVER => {
                if let Some(r) = self.0.running.lock().await.clone() {
                    let id = p["id"].as_i64().unwrap_or_default();
                    let source = p["source"].as_str().unwrap_or_default().to_string();
                    r.take(id, &p["event"], &source).await;
                }
                Ok(json!({}))
            }
            _ => Err(RpcError::method_not_found(method)),
        }
    }
}

fn sample(kind: &str) -> Value {
    json!({"channel": "security", "kind": kind, "at": "2026-12-03T09:12:00Z", "body": {
        "handle": "sam", "name": "Sam", "email": "sam@example.com", "device": "Safari on macOS", "ip": "203.0.113.9",
        "client": "service:dashboard", "detail": "everywhere", "node": "laptop", "by": "person:sam",
        "signFingerprint": "SHA256:3f9a…c1"}})
}

async fn send_test(file: &Path, to: &str) -> anyhow::Result<()> {
    let text = std::fs::read_to_string(file).map_err(|e| anyhow::anyhow!("{}: {e}", file.display()))?;
    let section: Section = yaml_serde::from_str(&text).map_err(|e| anyhow::anyhow!("{}: {e}", file.display()))?;
    let config = Config::from_section(&home(), section).map_err(|e| anyhow::anyhow!(e))?;
    let provider = provider::from_config(&config).map_err(|e| anyhow::anyhow!(e))?;
    let mail = outbox::Mail {
        key: format!("test-{}", now_ms()),
        kind: "test".into(),
        to: to.into(),
        subject: "Fleetlayer mail works".into(),
        text: "This is a test from fleetlayer-mail: security emails will reach you this way.".into(),
        html: "<p>This is a test from fleetlayer-mail: security emails will reach you this way.</p>".into(),
        queued_at: now_ms(),
        tries: 0,
        next_at: 0,
        last_error: None,
    };
    match provider.send(&config.section.from, &mail).await {
        Ok(()) => {
            println!("sent to {to} through {}", provider.name());
            Ok(())
        }
        Err(Fail::Again(e) | Fail::Never(e)) => anyhow::bail!("{} didn't take it: {e}", provider.name()),
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    match args.command {
        None => {
            tracing_subscriber::fmt()
                .with_writer(std::io::stderr)
                .with_env_filter(
                    tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
                )
                .init();
            fleetlayer_plugin::serve_stdio(Arc::new(MailHandler(Arc::new(Plugin::default())))).await;
            Ok(())
        }
        Some(Command::Preview { kind, templates }) => {
            let e = sample(&kind);
            let mut vars = e["body"].clone();
            vars["when"] = json!("on 3 December 2026 at 09:12 UTC");
            vars["manage_url"] = json!("https://signin.example.com/");
            match templates::render(templates.as_deref(), &kind, &vars).map_err(|e| anyhow::anyhow!(e))? {
                Some(r) => println!("Subject: {}\n\n{}", r.subject, r.text),
                None => {
                    let known: Vec<&str> = templates::kinds().collect();
                    anyhow::bail!("{kind} sends no email; these do: {}", known.join(", "))
                }
            }
            Ok(())
        }
        Some(Command::SendTest { config, to }) => send_test(&config, &to).await,
    }
}
