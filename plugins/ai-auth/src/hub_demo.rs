//! `fleetlayer-ai-auth demo [--listen <addr>]`: the hub's page with made-up accounts, for screenshots and for trying
//! the page out. Four Claude accounts in different states (one about to need signing in again, one whose sign-in
//! stopped working with a sign-in waiting for its code, an overflow account), three Codex accounts and the machines that
//! use them, on a clock pinned to 1 December 2026, so two runs show the same page pixel for pixel.
//!
//! Nothing real: the people are at example.com, the tokens are made up and never sent anywhere, the hub's folder and
//! its login key are thrown away when it stops, no Claude Code runs and no poll goes out. A browser with the cookie
//! `hub_session=demo-session` is signed in; without it, the login page shows.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

use jiff::{SignedDuration, Timestamp};
use serde_json::json;

use super::{Flow, Hub, HubAccount, HubConfig, Polled, Signin, Store};
use crate::codex::{Account as CodexAccount, Kind};
use crate::coordinator::model::{Reading, UsageWindow};

/// Where the demo pins the clock: 1 December 2026, 12:00 UTC (the dashboard demo's moment).
pub const FROZEN_AT_MS: i64 = 1_796_126_400_000;

/// The cookie value that signs a browser in to the demo.
pub const SESSION: &str = "demo-session";

const USAGE: &str = "usage: fleetlayer-ai-auth demo [--listen <addr>]";

pub async fn run(args: &[String]) -> anyhow::Result<()> {
    let listen: SocketAddr = match args.iter().position(|a| a == "--listen") {
        Some(i) => args.get(i + 1).and_then(|a| a.parse().ok()).ok_or_else(|| anyhow::anyhow!("{USAGE}"))?,
        None => SocketAddr::from(([127, 0, 0, 1], 7697)),
    };
    anyhow::ensure!(
        listen.ip().is_loopback(),
        "the demo signs anyone in with its cookie, so only on loopback (127.0.0.1)"
    );
    let at = Timestamp::from_millisecond(FROZEN_AT_MS)?;
    super::freeze(at);
    let dir = tempfile::tempdir()?;
    // A throwaway login key: the login page wants one, and nobody needs to know it.
    let login = dir.path().join("login");
    std::fs::write(&login, format!("{}{}", super::new_id(), super::new_id()))?;
    let cfg = HubConfig {
        dir: dir.path().join("hub"),
        // Never run: the demo starts no sign-in.
        claude: dir.path().join("no-claude"),
        listen,
        login_file: Some(login),
        signin: Some(Signin {
            issuer: "https://signin.example.com".into(),
            client: "hub".into(),
            secret: "demo".into(),
            base_url: format!("http://{listen}"),
        }),
        trusted_proxies: vec![],
        login_hint: Some("The login key is in your password manager, under \u{201c}AI auth hub\u{201d}.".into()),
        heartbeat: None,
        targets: ["build-1", "build-2", "laptop"].map(String::from).to_vec(),
        codex_accounts: BTreeMap::from([
            ("build-1".into(), vec![1]),
            ("build-2".into(), vec![2]),
            ("laptop".into(), vec![3]),
        ]),
        codex: "codex".into(),
    };
    let hub = Hub::open(cfg)?;
    seed(&hub, at).await?;
    hub.sessions.lock().await.insert(SESSION.into(), (Instant::now(), None));
    super::serve(hub, |bound| println!("A made-up AI auth hub at http://{bound}/ (cookie hub_session={SESSION})")).await
}

fn days(n: i64) -> SignedDuration {
    SignedDuration::from_hours(24 * n)
}

/// A setup token's shape, made up.
fn token(n: u32) -> String {
    format!("sk-ant-oat01-demo{n}{}", "x".repeat(96))
}

async fn seed(hub: &Arc<Hub>, at: Timestamp) -> anyhow::Result<()> {
    let account = |n: u32, email: &str, tier: &str, signed_in: i64, token_made: i64| HubAccount {
        email: Some(email.into()),
        account_uuid: Some(format!("00000000-0000-4000-8000-00000000000{n}")),
        signed_in_at: Some(at - days(signed_in)),
        sign_in_expires_at: Some(at - days(signed_in) + days(30)),
        token: Some(token(n)),
        token_at: Some(at - days(token_made)),
        tier: Some(tier.into()),
        org_id: Some(format!("org-demo-{n}")),
        token_org_id: Some(format!("org-demo-{n}")),
        overflow: false,
    };
    let mut store = Store::default();
    store.accounts.insert(1, account(1, "alex@example.com", "default_claude_max_20x", 6, 40));
    // Signed in 27 days ago: the sign-in runs out in three.
    store.accounts.insert(2, account(2, "sam@example.com", "default_claude_max_5x", 27, 200));
    store
        .accounts
        .insert(3, HubAccount { overflow: true, ..account(3, "robin@example.com", "default_claude_max_20x", 3, 10) });
    // Its sign-in stopped working and a new one waits for its code; its setup token runs out in a fortnight.
    store.accounts.insert(4, account(4, "jordan@example.com", "default_claude_max_5x", 12, 351));
    store.codex.insert(
        1,
        CodexAccount {
            kind: Kind::ApiKey,
            secret: format!("sk-proj-demo{}7f3a", "x".repeat(40)),
            label: Some("Team API key".into()),
            added_at: at - days(20),
            expires_at: None,
            chatgpt: None,
        },
    );
    store.codex.insert(
        2,
        CodexAccount {
            kind: Kind::AccessToken,
            secret: format!("demo-access-token-{}c91e", "x".repeat(40)),
            label: Some("robin@example.com".into()),
            added_at: at - days(80),
            expires_at: Some(at + days(10)),
            chatgpt: None,
        },
    );
    // A ChatGPT Pro sign-in the hub made, renewed yesterday.
    store.codex.insert(
        3,
        CodexAccount {
            kind: Kind::Chatgpt,
            secret: format!("demo-chatgpt-access-{}5b2d", "x".repeat(40)),
            label: Some("sam@example.com".into()),
            added_at: at - days(12),
            expires_at: Some(at + days(9)),
            chatgpt: Some(crate::chatgpt::Held {
                tokens: json!({"account_id": "demo"}),
                home: "demo".into(),
                plan: Some("pro".into()),
                email: Some("sam@example.com".into()),
                refreshed_at: Some(at - days(1)),
                refresh_error: None,
                tried_at: Some(at - days(1)),
            }),
        },
    );
    *hub.store.lock().await = store.clone();
    hub.save(&store).await?;

    let reading = |five: f64, seven: f64| Reading {
        five_hour: Some(UsageWindow { pct: five, resets_at: Some((at + SignedDuration::from_hours(2)).to_string()) }),
        seven_day: Some(UsageWindow { pct: seven, resets_at: Some((at + days(3)).to_string()) }),
        models: None,
        at: FROZEN_AT_MS,
    };
    let mut polled = hub.polled.lock().await;
    polled.insert(1, Polled { usage: Some(reading(34.0, 61.0)), sign_in_needed: None });
    polled.insert(2, Polled { usage: Some(reading(88.0, 72.0)), sign_in_needed: None });
    polled.insert(3, Polled { usage: Some(reading(0.0, 9.0)), sign_in_needed: None });
    polled.insert(4, Polled { usage: None, sign_in_needed: Some("the sign-in couldn't be refreshed".into()) });
    drop(polled);

    let reading_at = (at - SignedDuration::from_mins(4)).to_string();
    let mut seen = hub.codex_seen.lock().await;
    let mut health = hub.codex_health.lock().await;
    for (node, number) in [("build-1", 1), ("build-2", 2), ("laptop", 3)] {
        seen.insert(
            node.into(),
            json!({"optedIn": true, "managed": true, "number": number, "account": number, "at": reading_at}),
        );
        health.insert(node.into(), json!({"ok": true, "at": reading_at}));
    }
    drop((seen, health));

    // Account 4's sign-in, started and waiting for the code from its link.
    hub.flows.lock().await.insert(
        "demo-flow".into(),
        Flow {
            kind: "sign_in",
            slot: 4,
            started: Instant::now(),
            cancel: Arc::default(),
            message_at_paste: None,
            url: Arc::new(std::sync::Mutex::new(Some(
                "https://claude.ai/oauth/authorize?code=true&client_id=demo&state=demo".into(),
            ))),
            output: Arc::default(),
            input: None,
            pasted: false,
            state: Arc::new(std::sync::Mutex::new("running".into())),
        },
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The demo's page shows four accounts in their states, three Codex accounts and three machines, with days counted
    /// from the pinned moment, and its flow waits for a code.
    #[tokio::test]
    async fn the_demo_shows_made_up_accounts_on_a_pinned_clock() {
        let at = Timestamp::from_millisecond(FROZEN_AT_MS).unwrap();
        super::super::freeze(at);
        let dir = tempfile::tempdir().unwrap();
        let login = dir.path().join("login");
        std::fs::write(&login, "x".repeat(40)).unwrap();
        let hub = Hub::open(HubConfig {
            dir: dir.path().join("hub"),
            claude: dir.path().join("no-claude"),
            listen: SocketAddr::from(([127, 0, 0, 1], 0)),
            login_file: Some(login),
            signin: None,
            trusted_proxies: vec![],
            login_hint: None,
            heartbeat: None,
            targets: vec![],
            codex_accounts: BTreeMap::new(),
            codex: "codex".into(),
        })
        .unwrap();
        seed(&hub, at).await.unwrap();
        let st = hub.state_json().await;
        let accounts = st["accounts"].as_array().unwrap();
        assert_eq!(accounts.len(), 4);
        assert_eq!(accounts[1]["signInDaysLeft"], 3, "{}", accounts[1]);
        assert_eq!(accounts[1]["signInWarn"], true);
        assert_eq!(accounts[3]["tokenDaysLeft"], 14);
        assert!(accounts.iter().all(|a| a["tokenWrongAccount"] == false));
        assert_eq!(st["codex"].as_array().unwrap().len(), 3);
        assert_eq!(st["codex"][1]["daysLeft"], 10);
        assert_eq!((st["codex"][2]["plan"].as_str(), st["codex"][2]["warn"].as_bool()), (Some("pro"), Some(false)));
        assert_eq!(st["codexMachines"].as_array().unwrap().len(), 3);
        assert_eq!(st["flows"][0]["slot"], 4);
        assert_eq!(hub.flow_json("demo-flow").await.unwrap()["stage"], "link");
    }
}
