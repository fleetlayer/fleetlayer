//! The node's heartbeat: every `every` seconds it judges its own health and reports it to a URL, the way Gatus's
//! external endpoints take results (`?success=true|false&error=…`, with a bearer token). Healthy means every enabled
//! plugin is running, no sync has been refused for over an hour (`sync.rs`), every remote MCP server it
//! shares answers with its credentials (`gate.rs`) and, when a control plane is configured, the
//! link to it is up. So the check fails when the node is up but has stopped doing its job, not only when it stops; and
//! when the node dies, the heartbeat stops and the monitor's own timeout raises the alert.

use std::sync::Arc;
use std::time::Duration;

use crate::Node;
use crate::config::HeartbeatConfig;
use crate::plugins::State;

/// None when healthy, else why not.
pub async fn health(node: &Node, has_control: bool) -> Option<String> {
    let mut problems = vec![];
    for p in &node.plugins {
        if !p.config.enabled {
            continue;
        }
        let status = p.status().await;
        match status.state {
            State::Running { .. } => {
                if let Some(problem) = status.problem {
                    problems.push(format!("plugin {} is failing ({problem})", p.name()));
                }
            }
            State::Starting => problems.push(format!("plugin {} is starting", p.name())),
            State::Restarting { reason, .. } => problems.push(format!("plugin {} is restarting ({reason})", p.name())),
            State::Broken { reason } => problems.push(format!("plugin {} is broken ({reason})", p.name())),
        }
    }
    // A sync a person must unblock (an approval, a changed key, an access rule) for over an hour.
    problems.extend(node.sync.problems(Duration::from_secs(3600)).await);
    problems.extend(node.sync.pq_problems(node).await);
    // A delivered secret redacted from what was leaving the node in the last day: rotate it.
    problems.extend(node.secrets.problems());
    // A role window that didn't close cleanly here (a hook failed, a session wouldn't close).
    problems.extend(node.windows.problems().await);
    // A switch that left its tab with no session it could find, while it tries again (`switch.rs`).
    problems.extend(node.switches.problems());
    // A remote MCP server this node shares that fails its check (down, or refusing the node's credentials).
    problems.extend(node.gate.problems().await);
    // A shared command whose program isn't there (uninstalled, moved, not on the node's PATH).
    problems.extend(crate::commands::problems(node));
    // Says to a session that keep failing for a reason nobody is expected to wait out (`says.rs`).
    problems.extend(node.says.problems());
    // One agent session running in two places at once (a resume beside a revived copy).
    problems.extend(node.registry.duplicate_problems());
    // Sessions of a harness whose plugin isn't running here: their transcripts and approvals can't reach Fleetlayer.
    problems.extend(crate::capabilities::missing_plugin_problems(&node.registry).await);
    // A clean-up of the pictures people sent that failed (`inbox.rs`).
    problems.extend(crate::inbox::problems());
    // The reader of sessions' input lines (`input.rs`) no longer finishing its rounds.
    problems.extend(crate::input::problem());
    problems.extend(crate::keeper::problem());
    // The pass that anchors every node the fleet lists, not completing (the sign-in service unreachable).
    problems.extend(crate::anchoring::problem());
    // The control plane refused as a downgrade: it agreed less than it had before (`link.rs`, docs/compatibility.md).
    problems.extend(crate::link::pin_problem());
    // The transcript index failing, stuck behind the transcripts, or grown past its size (`index.rs`).
    problems.extend(node.transcript_index.problems());
    // A shared browser whose last connection, in the past hour, went around Fleetlayer's bridge.
    problems.extend(node.tool_connections.problems(Duration::from_secs(3600)));
    // Too many files open: a leak, well before the node can't start a plugin or a tool (`fds.rs`).
    problems.extend(crate::fds::problem());
    // An update refused for its signature (`update.verify_signature`): the node stays on its version.
    problems.extend(crate::update::problem());
    // The audit log's receipts: no sign key, a control plane that doesn't take statements, or a log that didn't hold.
    problems.extend(node.audit.problems());
    // The key transparency log: a proof that didn't hold, no witnesses, or a changed key (`key_log.rs`).
    problems.extend(crate::key_log::problems());
    // The owner's key log monitor on this device: what it found, or a run overdue (`fleetlayer plane root key-log check`).
    problems.extend(fleetlayer_plane::key_log_monitor::problems(
        &node.home.join(".local/state/fleetlayer"),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64),
    ));
    // What it refused from a control plane it doesn't trust, in the past day (`hosted.rs`).
    problems.extend(crate::hosted::problems());
    // The pull request check off (gh not signed in) or failing (rate limit, sign-in) (`pr_check.rs`).
    problems.extend(crate::pr_check::problems());
    // Scheduler entries on this machine that no scheduler plugin reads, so they never fire (sc-12333).
    problems.extend(scheduler_unread(node));
    if has_control && node.link.peer().await.is_none() {
        problems.push("not linked to the control plane".into());
    }
    if let Some(g) = &node.gateway
        && let Err(e) = gateway_ok(g).await
    {
        problems.push(format!("the gateway at {g} isn't answering ({e})"));
    }
    (!problems.is_empty()).then(|| problems.join("; "))
}

/// The gateway's own `/healthz`: the check on the gateway that doesn't depend on the gateway.
async fn gateway_ok(base: &str) -> Result<(), String> {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(3)).build().map_err(|e| e.to_string())?;
    let url = format!("{}/healthz", base.trim_end_matches('/'));
    match client.get(&url).send().await {
        Ok(r) if r.status().is_success() => Ok(()),
        Ok(r) => Err(format!("{url} answered {}", r.status())),
        Err(e) => Err(e.to_string()),
    }
}

/// Where people open a plugin's services that something outside Fleetlayer routes (a server's own proxy), by name:
/// the dashboard's Services page links them when no gateway does.
fn addresses(services: &[fleetlayer_protocol::ext::ServiceListening]) -> std::collections::BTreeMap<String, String> {
    services.iter().filter_map(|s| Some((s.name.clone(), s.address.clone()?))).collect()
}

/// How often the node tells the control plane how it is (`node.status`).
const STATUS_EVERY: Duration = Duration::from_secs(60);

/// The `node.status` reading: the node's own health (the heartbeat's judgement) and each plugin's state, keyed by the
/// node's name, for the dashboard and anything else that reads the fleet. Names, versions and states only: never a
/// plugin's stderr, command line or config, which can carry paths or secrets.
pub async fn status_reading(node: &Node, has_control: bool) -> serde_json::Value {
    let problem = health(node, has_control).await;
    let mut plugins = vec![];
    for p in &node.plugins {
        let s = p.status().await;
        let (state, since, reason) = match &s.state {
            State::Starting => ("starting", None, None),
            State::Running { since } => ("running", Some(since.to_string()), None),
            State::Restarting { at, reason } => ("restarting", Some(at.to_string()), Some(reason.clone())),
            State::Broken { reason } => ("broken", None, Some(reason.clone())),
        };
        plugins.push(serde_json::json!({
            "name": s.name, "enabled": p.config.enabled, "state": state, "since": since, "reason": reason,
            "version": s.version, "roles": s.roles, "restarts": s.restarts, "problem": s.problem,
            "services": s.services.iter().map(|x| x.name.clone()).collect::<Vec<_>>(),
            "addresses": addresses(&s.services),
        }));
    }
    let projects = {
        let p = node.registry.projects();
        if p.enabled() { p.names() } else { vec![] }
    };
    serde_json::json!({
        "kind": "node.status",
        "key": node.name,
        "at": jiff::Timestamp::now(),
        "data": {
            "healthy": problem.is_none(),
            "problem": problem,
            "version": env!("CARGO_PKG_VERSION"),
            "commit": fleetlayer_protocol::build::commit(),
            "os": std::env::consts::OS,
            // Where it runs: the kind of machine, its networks and the ports it listens on (`crate::placement`).
            "placement": crate::placement::detect(&node.placement).await,
            "plugins": plugins,
            "transcriptIndex": node.transcript_index.detail(),
            // Which other nodes' sealing keys it anchored, for `fleetlayer identity status --fleet` (sc-10511).
            "anchoring": crate::anchoring::summary(node).await,
            // The projects its sessions are grouped under, in order, so lists show their headings in that order.
            "projects": projects,
        },
    })
}

/// Sends `node.status` every minute while linked (nothing is held while it isn't: the dashboard shows the node as
/// offline then, from the link itself).
pub async fn report_status(node: Arc<Node>) {
    tokio::time::sleep(Duration::from_secs(20)).await;
    loop {
        if node.link.peer().await.is_some() {
            let r = status_reading(&node, true).await;
            crate::readings::publish(&node, &r).await;
            if let Some(g) = &node.gateway
                && let Some(r) = gateway_reading(&node.name, g).await
            {
                crate::readings::publish(&node, &r).await;
            }
        }
        tokio::time::sleep(STATUS_EVERY).await;
    }
}

/// The `gateway.services` reading, keyed by the node's name: each web service its gateway routes (name, the address
/// people use, the plugin that announced it or `listed`), whether its health check passes, and the status page's
/// address, from the gateway's own `/api/status`. For the dashboard's Services page. Never a backend's address.
async fn gateway_reading(node: &str, base: &str) -> Option<serde_json::Value> {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(5)).build().ok()?;
    let url = format!("{}/api/status", base.trim_end_matches('/'));
    let status: serde_json::Value = match client.get(&url).send().await {
        Ok(r) if r.status().is_success() => r.json().await.ok()?,
        Ok(r) => {
            tracing::debug!("the gateway's {url} answered {}", r.status());
            return None;
        }
        Err(e) => {
            tracing::debug!("the gateway's {url}: {e}");
            return None;
        }
    };
    Some(gateway_services(node, &status))
}

/// The reading from a gateway's `/api/status` answer.
fn gateway_services(node: &str, status: &serde_json::Value) -> serde_json::Value {
    let check = |name: &str| {
        status["checks"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|c| c["kind"] == "service" && c["name"] == name)
            .map(|c| c["check"].clone())
    };
    let services: Vec<serde_json::Value> = status["services"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| {
            let name = s["name"].as_str()?;
            let c = check(name);
            Some(serde_json::json!({
                "name": name,
                "address": s["address"],
                "source": s["source"],
                "up": c.as_ref().map(|c| c["up"].clone()).unwrap_or(serde_json::Value::Null),
                "error": c.as_ref().map(|c| c["last_error"].clone()).unwrap_or(serde_json::Value::Null),
            }))
        })
        .collect();
    serde_json::json!({
        "kind": "gateway.services",
        "key": node,
        "at": jiff::Timestamp::now(),
        "data": {"services": services, "statusPage": status["statusPage"]},
    })
}

pub async fn run(node: Arc<Node>, cfg: HeartbeatConfig, has_control: bool) {
    // `~` means this user's home, as for the control plane's token; a token that can't be read is said once, loudly,
    // rather than heartbeats going out without it (and being refused).
    let token = cfg.token_file.as_ref().and_then(|f| {
        let f = match f.strip_prefix("~") {
            Ok(rest) => crate::config::home().join(rest),
            Err(_) => f.clone(),
        };
        match std::fs::read_to_string(&f) {
            Ok(t) => Some(t.trim().to_string()),
            Err(e) => {
                tracing::error!("heartbeat: reading the token {}: {e}; sending heartbeats without it", f.display());
                None
            }
        }
    });
    let client = match reqwest::Client::builder().timeout(Duration::from_secs(10)).build() {
        Ok(c) => c,
        Err(e) => return tracing::error!("heartbeat: {e}"),
    };
    // A minute's grace at start, so plugins and the link come up before the first report.
    tokio::time::sleep(Duration::from_secs(60)).await;
    loop {
        let problem = health(&node, has_control).await;
        let mut url = reqwest::Url::parse(&cfg.url).expect("checked when the config was read");
        url.query_pairs_mut()
            .append_pair("success", if problem.is_none() { "true" } else { "false" })
            .append_pair("error", problem.as_deref().unwrap_or(""));
        let mut req = client.post(url);
        if let Some(t) = &token {
            req = req.bearer_auth(t);
        }
        match req.send().await {
            Ok(r) if r.status().is_success() => {}
            Ok(r) => tracing::warn!("heartbeat: {} answered {}", cfg.url, r.status()),
            Err(e) => tracing::warn!("heartbeat: {e}"),
        }
        tokio::time::sleep(Duration::from_secs(cfg.every.max(10))).await;
    }
}

/// Scheduler entries no plugin reads: a settings file or drop-ins in the default place
/// (`~/.config/fleetlayer/scheduler.yaml`, `scheduler.d/`), with no enabled plugin running `fleetlayer-scheduler`. A
/// scheduler that's enabled but not running is reported as any plugin is, above.
fn scheduler_unread(node: &Node) -> Option<String> {
    let runs = node.plugins.iter().any(|p| {
        p.config.enabled
            && std::path::Path::new(&p.config.command).file_name().is_some_and(|n| n == "fleetlayer-scheduler")
    });
    if runs {
        return None;
    }
    unread_entries(&node.home.join(".config/fleetlayer"))
}

/// The problem line for scheduler files in `dir` that nothing reads, if there are any.
fn unread_entries(dir: &std::path::Path) -> Option<String> {
    let dropins = std::fs::read_dir(dir.join("scheduler.d"))
        .map_or(0, |d| d.flatten().filter(|f| f.path().extension().is_some_and(|e| e == "yaml")).count());
    let settings = dir.join("scheduler.yaml").is_file();
    if dropins == 0 && !settings {
        return None;
    }
    let files = if dropins == 1 { "file" } else { "files" };
    let what = match (settings, dropins) {
        (true, 0) => "~/.config/fleetlayer/scheduler.yaml has entries".to_string(),
        (false, n) => format!("{n} scheduler entry {files} in ~/.config/fleetlayer/scheduler.d"),
        (true, n) => format!("~/.config/fleetlayer/scheduler.yaml and {n} entry {files} in scheduler.d"),
    };
    Some(format!(
        "{what}, but no scheduler plugin runs on this node, so they never fire: add fleetlayer-scheduler to node.yaml's \
         plugins"
    ))
}

#[cfg(test)]
mod tests {
    /// Entries left where no scheduler reads them are a problem line; none, nothing (sc-12333).
    #[test]
    fn scheduler_entries_nothing_reads_are_a_problem() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(super::unread_entries(dir.path()), None);
        std::fs::create_dir_all(dir.path().join("scheduler.d")).unwrap();
        std::fs::write(dir.path().join("scheduler.d/remind.yaml"), "name: x").unwrap();
        std::fs::write(dir.path().join("scheduler.d/notes.txt"), "").unwrap();
        let p = super::unread_entries(dir.path()).unwrap();
        assert!(p.starts_with("1 scheduler entry file in") && p.contains("never fire"), "{p}");
        std::fs::write(dir.path().join("scheduler.yaml"), "entries: []").unwrap();
        assert!(super::unread_entries(dir.path()).unwrap().contains("scheduler.yaml and 1 entry file in"));
    }

    #[test]
    fn the_gateway_reading_names_each_route_its_link_and_health_but_never_a_backend() {
        let status = serde_json::json!({
            "services": [
                {"name": "pages", "address": "https://pages.fleet.example", "backend": "http://127.0.0.1:41000",
                 "source": "pages", "hosts": []},
                {"name": "control", "address": "https://control.fleet.example", "backend": "http://10.0.0.5:7600",
                 "source": "listed"}],
            "statusPage": "https://fleetlayer.fleet.example",
            "checks": [{"kind": "service", "name": "control", "check": {"up": false, "last_error": "refused"}},
                       {"kind": "heartbeat", "name": "pages", "check": {"up": true}}]});
        let r = super::gateway_services("edge", &status);
        assert_eq!((r["kind"].as_str(), r["key"].as_str()), (Some("gateway.services"), Some("edge")));
        let s = &r["data"]["services"];
        assert_eq!(s[0]["address"], "https://pages.fleet.example");
        assert_eq!(
            s[0]["up"],
            serde_json::Value::Null,
            "no service check yet (a heartbeat of the same name isn't one)"
        );
        assert_eq!(
            (s[1]["up"].clone(), s[1]["error"].clone()),
            (serde_json::json!(false), serde_json::json!("refused"))
        );
        assert_eq!(r["data"]["statusPage"], "https://fleetlayer.fleet.example");
        assert!(!r.to_string().contains("127.0.0.1") && !r.to_string().contains("10.0.0.5"), "{r}");
    }

    #[tokio::test]
    async fn the_status_reading_says_how_the_node_is_and_names_no_paths() {
        let dir = tempfile::tempdir().unwrap();
        let node = crate::Node::for_test(dir.path());
        let r = super::status_reading(&node, true).await;
        assert_eq!((r["kind"].as_str(), r["key"].as_str()), (Some("node.status"), Some("n")));
        // Not linked, with a control plane configured: unhealthy, and says why.
        assert_eq!(r["data"]["healthy"], false);
        assert!(r["data"]["problem"].as_str().unwrap().contains("not linked"), "{r}");
        assert_eq!(r["data"]["plugins"], serde_json::json!([]));
        assert!(!r.to_string().contains(&dir.path().display().to_string()));
    }

    #[test]
    fn a_service_s_own_address_is_kept_by_name() {
        let s = |name: &str, address: Option<&str>| fleetlayer_protocol::ext::ServiceListening {
            name: name.into(),
            url: "http://127.0.0.1:1".into(),
            health: None,
            hosts: vec![],
            address: address.map(str::to_string),
        };
        let a = super::addresses(&[s("ai-auth-hub", Some("https://hub.example.com")), s("pages", None)]);
        assert_eq!(a.into_iter().collect::<Vec<_>>(), [("ai-auth-hub".into(), "https://hub.example.com".into())]);
    }
}
