//! `fleetlayer-gateway demo [--listen <addr>]`: the status page `fleetlayer up` opens, for a made-up laptop, for
//! screenshots and for trying the page out. Six services (one of them down), the node and a heartbeat, on a clock
//! pinned to 1 December 2026, so two runs show the same page pixel for pixel. Its links say port 7680 whatever it
//! listens on, as the real one's do.
//!
//! Nothing real: no node is asked, nothing is checked and no alert goes out. Its services point at ports nothing
//! listens on, so opening one shows the page a service that isn't answering gets. Its state goes to a throwaway
//! folder.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use jiff::{SignedDuration, Timestamp};

use crate::config::{AlertsConfig, Config, HeartbeatConfig, ServiceConfig};
use crate::monitor::{Check, Kind, Monitor};
use crate::registry::{Announced, Registry};
use crate::{App, proxy};

/// Where the demo pins the clock: 1 December 2026, 12:00 UTC (the dashboard demo's moment).
pub const FROZEN_AT_MS: i64 = 1_796_126_400_000;

/// The demo's app, ready to serve: made-up services and checks, nothing running behind them.
///
/// `fresh`: the page right after `fleetlayer up`, before anything has answered: no check has run, no heartbeat is
/// set up, and alerts go only to the desktop.
pub async fn app(listen: SocketAddr, state_dir: PathBuf, fresh: bool) -> anyhow::Result<Arc<App>> {
    let at = Timestamp::from_millisecond(FROZEN_AT_MS)?;
    crate::status::freeze(at);
    let mut cfg = Config {
        listen,
        public_port: Some(7680),
        state_dir: Some(state_dir),
        alerts: AlertsConfig { session: (!fresh).then(|| "ops".into()), desktop: true },
        ..Config::default()
    };
    if !fresh {
        cfg.heartbeats.insert("backup".into(), HeartbeatConfig { every: 3600, token_file: None });
    }
    // A service of its own beside the plugins': the control plane, listed in gateway.yaml.
    cfg.services.insert(
        "control".into(),
        ServiceConfig { url: Some("http://127.0.0.1:7681".into()), health: Some("/healthz".into()), ..Default::default() },
    );
    let reg = Registry::new(cfg);
    // Each at a port of its own, as plugins are, so a service that's down reads "Not answering on port 7686". The demo
    // never checks them: its checks' results are set below.
    let announced = |plugin: &str, name: &str, port: u16, health: bool| Announced {
        plugin: plugin.into(),
        name: name.into(),
        url: format!("http://127.0.0.1:{port}"),
        health: health.then(|| "/healthz".into()),
        hosts: vec![],
    };
    reg.set_announced(vec![
        announced("dashboard", "dashboard", 7682, true),
        announced("pages", "pages", 7683, true),
        Announced { hosts: vec!["*--*.apps".into()], ..announced("pages", "apps", 7684, true) },
        announced("ai-auth", "ai-auth-hub", 7685, true),
        announced("signin", "signin", 7686, true),
        announced("shared-folders", "files", 7687, false),
    ])
    .await;
    let monitor = Monitor::new(reg.clone());
    if !fresh {
        *reg.node_ok.write().await = Some(Ok(()));
        let mut s = monitor.state.lock().await;
        let ago = |secs: i64| Some(at - SignedDuration::from_secs(secs));
        let up = |secs: i64| Check { up: Some(true), since: ago(86_400), last_ok: ago(secs), ..Default::default() };
        let mut put = |kind: Kind, name: &str, c: Check| {
            s.checks.insert(crate::monitor::key(&kind, name), (kind, name.to_string(), c));
        };
        put(Kind::Node, "node", up(4));
        for (name, secs) in [("dashboard", 12), ("pages", 12), ("apps", 12), ("ai-auth-hub", 13), ("control", 14)] {
            put(Kind::Service, name, up(secs));
        }
        // The sign-in service stopped answering two minutes ago.
        put(
            Kind::Service,
            "signin",
            Check {
                up: Some(false),
                since: ago(95),
                last_ok: ago(125),
                last_error: Some("Connection refused (os error 111)".into()),
                fails: 4,
                ..Default::default()
            },
        );
        put(Kind::Heartbeat, "backup", Check { last_push: ago(41 * 60), ..up(41 * 60) });
    }
    Ok(Arc::new(App {
        reg,
        monitor,
        client: proxy::client(),
        config_path: PathBuf::from("~/.config/fleetlayer/gateway.yaml"),
        listening: std::sync::Mutex::new(vec!["127.0.0.1:7680".into(), "[::1]:7680".into()]),
    }))
}

pub async fn run(listen: SocketAddr, fresh: bool) -> anyhow::Result<()> {
    anyhow::ensure!(listen.ip().is_loopback(), "the demo serves only on loopback (127.0.0.1)");
    let state = std::env::temp_dir().join(format!("fleetlayer-gateway-demo-{}", std::process::id()));
    let app = app(listen, state, fresh).await?;
    let listener = tokio::net::TcpListener::bind(listen).await?;
    println!("A made-up laptop's status page at http://fleetlayer.localhost:{}/", listen.port());
    let svc = crate::router(app).into_make_service_with_connect_info::<SocketAddr>();
    axum::serve(listener, svc).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The demo's status page: every made-up service with its state on the pinned clock, the one that's down with its
    /// error, the node and the heartbeat, in Fleetlayer's styled page.
    #[tokio::test]
    async fn the_demo_status_page_shows_made_up_services_on_a_pinned_clock() {
        let dir = tempfile::tempdir().unwrap();
        let app = app("127.0.0.1:0".parse().unwrap(), dir.path().into(), false).await.unwrap();
        let res = crate::status::page(&app, None).await;
        let body = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
        let html = String::from_utf8(body.to_vec()).unwrap();
        for want in [
            "http://dashboard.localhost:7680",
            "http://ai-auth-hub.localhost:7680",
            "12 s ago",
            "Connection refused",
            "Heartbeat backup",
            "41 min ago",
            "a message to <b>ops</b>",
            "Fleetlayer is running on this machine",
            r#"href="http://dashboard.localhost:7680/">Open the dashboard"#,
        ] {
            assert!(html.contains(want), "{want:?} isn't on the page");
        }
        // State is one word; why a check failed sits under the name, and a service with no check says so (sc-11014).
        assert!(html.contains(r#"title="Connection refused (os error 111)">Not answering on port 7686<"#), "{html}");
        assert!(html.contains("<td><span class=down>down</span></td>"), "{html}");
        assert!(html.contains("<span class=wait>not checked</span>"), "{html}");
        fleetlayer_web::check_page(&html, None).unwrap();
    }

    /// `--fresh`: right after `fleetlayer up`, nothing has answered yet. The page says it's starting and that services
    /// show up as they answer, and still offers the dashboard (sc-11014).
    #[tokio::test]
    async fn a_fresh_status_page_says_it_is_starting() {
        let dir = tempfile::tempdir().unwrap();
        let app = app("127.0.0.1:0".parse().unwrap(), dir.path().into(), true).await.unwrap();
        let res = crate::status::page(&app, None).await;
        let body = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
        let html = String::from_utf8(body.to_vec()).unwrap();
        for want in ["Fleetlayer is starting on this machine", "checking", "Open the dashboard"] {
            assert!(html.contains(want), "{want:?} isn't on the page: {html}");
        }
        assert!(
            html.contains("disabled>Open the dashboard</button>") && html.contains("opens here once it answers"),
            "{html}"
        );
        for not in ["Heartbeat", "is running on this machine", "The node", "<td>never</td>", "no health check"] {
            assert!(!html.contains(not), "{not:?} is on the page: {html}");
        }
        fleetlayer_web::check_page(&html, None).unwrap();
    }
}
