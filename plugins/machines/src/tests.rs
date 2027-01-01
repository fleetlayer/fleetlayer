//! The provisioner end to end with the `local` provider (servers are folders, commands run in them) and a fake node:
//! create, pause, resume and destroy, and the refusals before anything is rented.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use fleetlayer_protocol::ext::{Event, Reading};
use fleetlayer_protocol::link::{NodeProvision, NodeProvisioned};
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};

use crate::engine::{self, Authority, Paths, World};
use crate::provider::Provider;
use crate::settings;
use crate::transport::Transport;

#[derive(Default)]
struct FakeNode {
    provisions: Mutex<Vec<NodeProvision>>,
    suspended: Mutex<Vec<String>>,
    removed: Mutex<Vec<String>>,
    events: Mutex<Vec<Event>>,
    sessions: Mutex<Vec<Value>>,
    status: Mutex<Option<Option<String>>>,
    refuse: Mutex<Option<String>>,
    drains: Mutex<Vec<(String, bool)>>,
    suspend_fails: Mutex<bool>,
    /// Nodes the fleet shows as not linked.
    offline: Mutex<Vec<String>>,
    /// Lease kinds marked: (kind, Some(reason) for down, None for up).
    kinds: Mutex<Vec<(String, Option<String>)>>,
    /// Leases held per kind.
    held: Mutex<HashMap<String, usize>>,
    /// Wakes asked for: (profile, machine to resume, kind).
    wakes: Mutex<Vec<(String, Option<String>, String)>>,
    /// Why a wake fails, if it should.
    wake_fails: Mutex<Option<String>>,
    /// Messages sent: (to, text, untrusted).
    sent: Mutex<Vec<(String, String, bool)>>,
}

#[async_trait]
impl engine::Node for FakeNode {
    async fn provision(&self, req: &NodeProvision) -> Result<NodeProvisioned, String> {
        if let Some(e) = self.refuse.lock().unwrap().clone() {
            return Err(e);
        }
        self.provisions.lock().unwrap().push(req.clone());
        Ok(NodeProvisioned {
            node: req.name.clone(),
            owner: "team:infra".into(),
            requested_by: Some("ci@agents".into()),
            join_token: req.join_token.then(|| "flj_test".to_string()),
            expires_at: None,
        })
    }

    async fn suspend(&self, name: &str) -> Result<(), String> {
        if *self.suspend_fails.lock().unwrap() {
            return Err("the control plane isn't answering".into());
        }
        self.suspended.lock().unwrap().push(name.into());
        Ok(())
    }

    async fn deprovision(&self, name: &str) -> Result<(), String> {
        self.removed.lock().unwrap().push(name.into());
        Ok(())
    }

    async fn drain(&self, name: &str, undo: bool, _wait_secs: u64, _why: &str) -> Result<Value, String> {
        self.drains.lock().unwrap().push((name.to_string(), undo));
        // Sessions that won't move stay; the rest have gone.
        let still: Vec<Value> = self
            .sessions
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s["node"] == name)
            .map(|s| json!({"tab": s["meta"]["tab"], "outcome": "still there"}))
            .collect();
        Ok(json!({"node": name, "drained": !undo, "sessions": if undo { vec![] } else { still }}))
    }

    async fn fleet(&self) -> Result<Value, String> {
        let nodes: Vec<Value> = self
            .provisions
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.join_token)
            .map(|p| json!({"name": p.name, "online": !self.offline.lock().unwrap().contains(&p.name)}))
            .collect();
        Ok(json!({"nodes": nodes, "sessions": *self.sessions.lock().unwrap()}))
    }

    async fn lease_kind(&self, _at: Option<&str>, kind: &str, down: Option<&str>) -> Result<(), String> {
        self.kinds.lock().unwrap().push((kind.into(), down.map(str::to_string)));
        Ok(())
    }

    async fn wake(&self, profile: &str, name: Option<&str>, kind: &str, _reason: &str) -> Result<(), String> {
        self.wakes.lock().unwrap().push((profile.into(), name.map(str::to_string), kind.into()));
        match self.wake_fails.lock().unwrap().clone() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    async fn lease_authority(&self, at: Option<&str>) -> Result<String, String> {
        Ok(at.map_or("leases@prov".into(), |a| if a.contains('@') { a.into() } else { format!("leases@{a}") }))
    }

    async fn lease_held(&self, _at: Option<&str>, kind: &str) -> Result<usize, String> {
        Ok(self.held.lock().unwrap().get(kind).copied().unwrap_or(0))
    }

    async fn latest(&self, _kinds: &[&str]) -> Result<Vec<Value>, String> {
        Ok(vec![])
    }

    async fn publish(&self, event: Event) -> Result<(), String> {
        self.events.lock().unwrap().push(event);
        Ok(())
    }

    async fn send(&self, to: &str, text: &str, untrusted: bool) -> Result<(), String> {
        self.sent.lock().unwrap().push((to.into(), text.into(), untrusted));
        Ok(())
    }

    fn readings(&self, _readings: Vec<Reading>) {}

    fn status(&self, problem: Option<String>, _detail: Value) {
        *self.status.lock().unwrap() = Some(problem);
    }
}

struct LocalWorld;

impl World for LocalWorld {
    fn provider(&self, a: &settings::Account) -> Result<Arc<dyn Provider>, String> {
        Ok(Arc::new(crate::local::LocalProvider::new(a.root.clone().ok_or("no root")?)))
    }

    fn transport(&self, _a: &settings::Account) -> Arc<dyn Transport> {
        Arc::new(crate::transport::Local)
    }

    fn hold(&self, _a: &settings::Account) -> Arc<dyn crate::tunnel::Hold> {
        Arc::new(crate::tunnel::LocalHold)
    }
}

struct Setup {
    dir: tempfile::TempDir,
    node: Arc<FakeNode>,
    a: Arc<Authority>,
}

impl Setup {
    fn root(&self) -> PathBuf {
        self.dir.path().join("root")
    }

    /// The folders of the servers there are now.
    fn servers(&self) -> Vec<PathBuf> {
        dirs(&self.root().join("servers"))
    }

    fn images(&self) -> Vec<PathBuf> {
        dirs(&self.root().join("images"))
    }
}

fn dirs(d: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(d).map(|e| e.flatten().map(|e| e.path()).collect()).unwrap_or_default()
}

/// A release tarball with a stand-in node (it waits a little and leaves) and CLI (every check passes).
fn tarball(dir: &Path) -> (PathBuf, String) {
    let v = dir.join("rel/v0.0.0-test");
    std::fs::create_dir_all(&v).unwrap();
    for (name, body) in [("fleetlayer-node", "#!/bin/sh\nsleep 3\n"), ("fleetlayer", "#!/bin/sh\nexit 0\n")] {
        let f = v.join(name);
        std::fs::write(&f, body).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let out = dir.join("rel.tgz");
    let ok = std::process::Command::new("tar")
        .arg("-czf")
        .arg(&out)
        .arg("-C")
        .arg(dir.join("rel"))
        .arg("v0.0.0-test")
        .status()
        .unwrap();
    assert!(ok.success());
    use sha2::Digest;
    let sum = hex::encode(sha2::Sha256::digest(std::fs::read(&out).unwrap()));
    (out, sum)
}

fn setup(extra: &str, limit: f64) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let (tgz, sum) = tarball(dir.path());
    std::fs::write(
        dir.path().join("node.yaml"),
        "control:\n  url: wss://control.example/v1/link\n  token_file: ~/.config/fleetlayer/node-token\nplugins: []\n",
    )
    .unwrap();
    let settings = format!(
        "accounts:\n  here: {{ provider: local, root: {root} }}\nprofiles:\n  build:\n    account: here\n    type: small\n    \
         location: here\n    node: {{ name: \"build-{{n}}\", team: infra, template: {tpl} }}\n    max: 2\n    \
         install: {{ tarball: {tgz}, sha256: {sum} }}\n{extra}limits:\n  month: {{ limit: {limit} }}\n",
        root = dir.path().join("root").display(),
        tpl = dir.path().join("node.yaml").display(),
        tgz = tgz.display(),
    );
    std::fs::write(dir.path().join("machines.yaml"), settings).unwrap();
    let node = Arc::new(FakeNode::default());
    let paths = Paths {
        settings: dir.path().join("machines.yaml"),
        state_dir: dir.path().join("state"),
        home: dir.path().to_path_buf(),
    };
    let a = Authority::open(
        paths,
        "plugin:machines@prov".into(),
        "prov".into(),
        node.clone(),
        Arc::new(LocalWorld),
        "ssh-ed25519 AAAAtest prov".into(),
    )
    .unwrap();
    a.retry_ms.store(20, std::sync::atomic::Ordering::Relaxed);
    Setup { dir, node, a }
}

/// Wait until the machine reaches `state` (or fails, which fails the test).
async fn until(a: &Arc<Authority>, name: &str, state: &str) -> Value {
    for _ in 0..600 {
        match a.show(name).await {
            Ok(v) if v["state"] == state && v["busy"] == false => return v,
            Ok(v) if v["state"] == "failed" => panic!("{name} failed: {v:#}"),
            Err(e) if state == "destroyed" && e.contains("no machine") => return json!({}),
            _ => {}
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{name} never became {state}: {:#?}", a.show(name).await)
}

fn read(p: PathBuf) -> String {
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

#[tokio::test]
async fn a_machine_is_made_paused_resumed_and_destroyed() {
    let t = setup("", 50.0);
    let v = t.a.create("build", Some("ci@agents"), Some("gc_create"), "the test suite", None).await.unwrap();
    assert_eq!(v["name"], "build-1");
    let v = until(&t.a, "build-1", "ready").await;
    assert_eq!(v["requestedBy"], "ci@agents");

    // The node was reserved citing the call, then given a join token bound to the key placed on the box.
    let p = t.node.provisions.lock().unwrap().clone();
    assert_eq!((p[0].call.as_deref(), p[0].join_token), (Some("gc_create"), false));
    assert!(p[1].join_token && p[1].call.is_none());
    let public = p[1].public_key.clone().unwrap();
    let servers = t.servers();
    assert_eq!(servers.len(), 1);
    let home = servers[0].join("home");
    let key = read(home.join(".config/fleetlayer/node-key"));
    assert!(key.contains(&public) && key.contains("AGE-SECRET-KEY-"));
    assert_eq!(read(home.join(".config/fleetlayer/node-token")).trim(), "flj_test");
    let yaml = read(home.join(".config/fleetlayer/node.yaml"));
    assert!(yaml.contains("name: build-1") && yaml.contains("wss://control.example/v1/link"), "{yaml}");
    assert!(!read(servers[0].join("user-data")).contains("AllowTcpForwarding remote"), "no tunnel: no forwarding");
    assert!(!read(servers[0].join("user-data")).contains("flj_"), "no credential in the user data");
    assert!(t.node.events.lock().unwrap().iter().any(|e| e.kind == "machine.created"));

    // The keys the node makes itself when it starts: post-quantum and sign (sc-10329: the plane pins both).
    std::fs::write(home.join(".config/fleetlayer/node-pq-key"), "AGE-PLUGIN-PQ-test\n").unwrap();
    std::fs::write(home.join(".config/fleetlayer/node-sign-key"), "c2lnbi1rZXktdGVzdA==").unwrap();

    // Paused: a snapshot without the node's keys or token, and no server.
    t.a.pause("build-1", false, false, "the test").await.unwrap();
    until(&t.a, "build-1", "paused").await;
    assert!(t.servers().is_empty());
    let images = t.images();
    assert_eq!(images.len(), 1);
    let ihome = images[0].join("home/.config/fleetlayer");
    assert!(
        ["node-key", "node-pq-key", "node-sign-key", "node-token"].iter().all(|f| !ihome.join(f).exists()),
        "the keys came off before the snapshot"
    );
    assert!(ihome.join("node.yaml").exists());
    assert_eq!(*t.node.suspended.lock().unwrap(), ["build-1"]);
    assert_eq!(*t.node.drains.lock().unwrap(), [("build-1".to_string(), false)], "drained before the pause");

    // Resumed as the same node: the same key back, a join citing the resume's call, the old snapshot gone.
    t.a.resume("build-1", Some("ci@agents"), Some("gc_resume"), "more tests", None).await.unwrap();
    until(&t.a, "build-1", "ready").await;
    let p = t.node.provisions.lock().unwrap().clone();
    assert_eq!((p[2].call.as_deref(), p[2].public_key.as_deref()), (Some("gc_resume"), Some(public.as_str())));
    let servers = t.servers();
    assert_eq!(read(servers[0].join("home/.config/fleetlayer/node-key")), key);
    assert_eq!(read(servers[0].join("home/.config/fleetlayer/node-pq-key")), "AGE-PLUGIN-PQ-test\n");
    assert_eq!(
        read(servers[0].join("home/.config/fleetlayer/node-sign-key")),
        "c2lnbi1rZXktdGVzdA==",
        "its sign key back, so the control plane's pin still holds (sc-10329)"
    );
    assert!(t.images().is_empty(), "the snapshot it came from is deleted once it's ready");
    assert_eq!(t.node.drains.lock().unwrap().last().cloned(), Some(("build-1".to_string(), true)), "undrained");

    // Destroyed: no server, no snapshot, no node, no kept key.
    t.a.destroy("build-1", false, false).await.unwrap();
    until(&t.a, "build-1", "destroyed").await;
    assert!(t.servers().is_empty() && t.images().is_empty());
    assert_eq!(*t.node.removed.lock().unwrap(), ["build-1"]);
    assert!(dirs(&t.dir.path().join("state/keys")).is_empty());
    assert!(t.a.list().await.unwrap()["machines"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn refusals_come_before_anything_is_rented() {
    let t = setup("", 50.0);
    let e = t.a.create("build", Some("ci@agents"), None, "x", None).await.unwrap_err();
    assert!(e.contains("machines tool"), "{e}");
    let e = t.a.create("nope", Some("ci@agents"), Some("gc"), "x", None).await.unwrap_err();
    assert!(e.contains("no profile nope"), "{e}");
    let e = t.a.create("build", Some("ci@agents"), Some("gc"), " ", None).await.unwrap_err();
    assert!(e.contains("--reason"), "{e}");

    // The control plane refusing the node leaves no record and no server.
    *t.node.refuse.lock().unwrap() = Some("that call was already used".into());
    let e = t.a.create("build", Some("ci@agents"), Some("gc"), "x", None).await.unwrap_err();
    assert!(e.contains("already used"), "{e}");
    assert!(t.servers().is_empty());
    assert!(t.a.list().await.unwrap()["machines"].as_array().unwrap().is_empty());

    // The month's limit: 12 started hours at 0.01 is past 0.05.
    let t = setup("", 0.05);
    let e = t.a.create("build", Some("ci@agents"), Some("gc"), "x", None).await.unwrap_err();
    assert!(e.contains("limit"), "{e}");
    assert!(t.node.provisions.lock().unwrap().is_empty() && t.servers().is_empty());
}

#[tokio::test]
async fn a_profile_stops_at_its_max_and_a_busy_machine_wont_pause() {
    let t = setup("", 50.0);
    for _ in 0..2 {
        let v = t.a.create("build", Some("ci@agents"), Some("gc"), "x", None).await.unwrap();
        until(&t.a, v["name"].as_str().unwrap(), "ready").await;
    }
    let e = t.a.create("build", Some("ci@agents"), Some("gc"), "x", None).await.unwrap_err();
    assert!(e.contains("most machines"), "{e}");

    // A session that won't move stops the pause after the drain, and the machine runs on.
    *t.node.sessions.lock().unwrap() = vec![json!({"node": "build-2", "meta": {"tab": "worker"}})];
    t.a.pause("build-2", false, false, "x").await.unwrap();
    let v = until(&t.a, "build-2", "ready").await;
    assert!(v["problem"].as_str().unwrap().contains("worker"), "{v:#}");
    assert_eq!(t.servers().len(), 2);
    assert_eq!(t.node.drains.lock().unwrap().last().cloned(), Some(("build-2".to_string(), false)));

    // An extension stops at the profile's most.
    let v = t.a.extend("build-1", "100h").await.unwrap();
    assert_eq!(v["capped"], true);
    assert!(t.a.extend("build-1", "1h").await.unwrap_err().contains("max_lifetime"));
}

#[tokio::test]
async fn the_round_reports_unknown_servers_and_problems() {
    let t = setup("", 50.0);
    // A server labelled as this fleet's, with no record here: reported, left alone.
    let p = crate::local::LocalProvider::new(t.root());
    let spec = crate::provider::ServerSpec {
        name: "stray".into(),
        server_type: "small".into(),
        location: "here".into(),
        image: "debian-13".into(),
        labels: crate::provider::machine_labels("prov", "m-gone", "build"),
        user_data: None,
        ssh_key: None,
        firewall: None,
        ipv4: true,
        ipv6: false,
    };
    p.create(&spec).await.unwrap();
    t.a.round().await;
    assert!(t.node.events.lock().unwrap().iter().any(|e| e.kind == "machine.unknown"));
    assert_eq!(t.servers().len(), 1, "an unknown server is never deleted");
    let problem = t.node.status.lock().unwrap().clone().flatten().unwrap_or_default();
    assert!(problem.contains("owned by no machine") && problem.contains("stray"), "{problem}");

    // Sessions on the provisioner's own node are a problem: agents beside it could read the token.
    *t.node.sessions.lock().unwrap() = vec![json!({"node": "prov", "meta": {"tab": "oops"}})];
    t.a.round().await;
    let problem = t.node.status.lock().unwrap().clone().flatten().unwrap();
    assert!(problem.contains("hosts agent sessions"), "{problem}");

    // Settings that don't load are a problem too.
    std::fs::write(t.dir.path().join("machines.yaml"), "profiles: [").unwrap();
    t.a.round().await;
    assert!(t.node.status.lock().unwrap().clone().flatten().is_some());
}

#[test]
fn a_token_file_others_can_read_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("t");
    std::fs::write(&f, "# hetzner\nHCLOUD_TOKEN=\"abc123\"\n").unwrap();
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(engine::read_token(&f).unwrap_err().contains("chmod 600"));
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(engine::read_token(&f).unwrap(), "abc123");
}

/// A setup script that fails while `fail` exists beside it.
fn flaky_setup(dir: &Path) -> (String, PathBuf) {
    let script = dir.join("setup.sh");
    let fail = dir.join("fail");
    std::fs::write(&script, format!("#!/bin/sh\nif [ -e '{}' ]; then echo broken >&2; exit 3; fi\n", fail.display()))
        .unwrap();
    (format!("    setup: [{}]\n", script.display()), fail)
}

/// Wait until a machine is in `state` (failed included), never panicking on failed.
async fn until_state(a: &Arc<Authority>, name: &str, state: &str) -> Value {
    for _ in 0..600 {
        if let Ok(v) = a.show(name).await
            && v["state"] == state
            && v["busy"] == false
        {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{name} never became {state}: {:#?}", a.show(name).await)
}

#[tokio::test]
async fn a_failed_create_is_destroyed_once_its_time_is_up() {
    let dir = tempfile::tempdir().unwrap();
    let (extra, fail) = flaky_setup(dir.path());
    std::fs::write(&fail, "").unwrap();
    let t = setup(&extra, 50.0);
    t.a.create("build", Some("ci@agents"), Some("gc"), "x", Some("1s")).await.unwrap();
    let v = until_state(&t.a, "build-1", "failed").await;
    assert!(v["problem"].as_str().unwrap().contains("setup"), "{v:#}");
    assert_eq!(t.servers().len(), 1, "a failed machine still has its server");
    // Once its lifetime is over, the round destroys it, server and node.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    t.a.round().await;
    until(&t.a, "build-1", "destroyed").await;
    assert!(t.servers().is_empty());
    assert_eq!(*t.node.removed.lock().unwrap(), ["build-1"]);
}

#[tokio::test]
async fn a_failed_resume_goes_back_to_paused() {
    let dir = tempfile::tempdir().unwrap();
    let (extra, fail) = flaky_setup(dir.path());
    let t = setup(&extra, 50.0);
    t.a.create("build", Some("ci@agents"), Some("gc"), "x", None).await.unwrap();
    until(&t.a, "build-1", "ready").await;
    t.a.pause("build-1", false, false, "x").await.unwrap();
    until(&t.a, "build-1", "paused").await;
    std::fs::write(&fail, "").unwrap();
    t.a.resume("build-1", Some("ci@agents"), Some("gc2"), "again", Some("1s")).await.unwrap();
    until_state(&t.a, "build-1", "failed").await;
    assert_eq!(t.servers().len(), 1);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    t.a.round().await;
    let v = until_state(&t.a, "build-1", "paused").await;
    assert!(v["problem"].as_str().unwrap().contains("setup"), "{v:#}");
    assert!(t.servers().is_empty(), "the resumed server is gone");
    assert_eq!(t.images().len(), 1, "its snapshot is kept");
    assert!(t.node.events.lock().unwrap().iter().any(|e| e.kind == "machine.recovered"));
    // And it resumes once the problem is fixed.
    std::fs::remove_file(&fail).unwrap();
    t.a.resume("build-1", Some("ci@agents"), Some("gc3"), "again", None).await.unwrap();
    until(&t.a, "build-1", "ready").await;
}

#[tokio::test]
async fn destroy_finds_servers_by_label_and_gone_is_checked() {
    let t = setup("", 50.0);
    t.a.create("build", Some("ci@agents"), Some("gc"), "x", None).await.unwrap();
    let v = until(&t.a, "build-1", "ready").await;
    let id = v["id"].as_str().unwrap().to_string();

    // Its server's labels changed by hand: missing from the labelled list, but not gone.
    let server = t.servers()[0].clone();
    let meta_path = server.join("meta.json");
    let mut meta: Value = serde_json::from_str(&read(meta_path.clone())).unwrap();
    let labels = meta["labels"].clone();
    meta["labels"] = json!({});
    std::fs::write(&meta_path, meta.to_string()).unwrap();
    let s = t.a.settings().unwrap();
    t.a.reconcile(&s).await;
    assert_eq!(t.a.show("build-1").await.unwrap()["state"], "ready");
    meta["labels"] = labels;
    std::fs::write(&meta_path, meta.to_string()).unwrap();

    // A second server with its label that the record never heard of goes with it.
    let p = crate::local::LocalProvider::new(t.root());
    let spec = crate::provider::ServerSpec {
        name: "build-1".into(),
        server_type: "small".into(),
        location: "here".into(),
        image: "debian-13".into(),
        labels: crate::provider::machine_labels("prov", &id, "build"),
        user_data: None,
        ssh_key: None,
        firewall: None,
        ipv4: true,
        ipv6: false,
    };
    p.create(&spec).await.unwrap();
    assert_eq!(t.servers().len(), 2);
    t.a.destroy("build-1", false, false).await.unwrap();
    until(&t.a, "build-1", "destroyed").await;
    assert!(t.servers().is_empty());
}

#[tokio::test]
async fn a_machine_being_made_counts_against_the_month() {
    // One machine's 12 hours (0.12) fit under 0.20; a second one, asked at once, doesn't. The month has days left:
    // with under 10 hours of the real month left, each machine would count under 0.10 and two would fit (sc-13502).
    let t = setup("", 0.20);
    let now = Timestamp::now();
    *t.a.month_is.lock().unwrap() =
        Some((now - SignedDuration::from_hours(24), now + SignedDuration::from_hours(29 * 24)));
    t.a.create("build", Some("ci@agents"), Some("gc"), "x", None).await.unwrap();
    let e = t.a.create("build", Some("ci@agents"), Some("gc2"), "x", None).await.unwrap_err();
    assert!(e.contains("limit"), "{e}");
    until(&t.a, "build-1", "ready").await;
    // Extending counts too: 12 more hours would pass the limit.
    assert!(t.a.extend("build-1", "12h").await.unwrap_err().contains("limit"));
}

#[tokio::test]
async fn a_machine_counts_only_until_the_month_ends() {
    // Five hours left in the month: each machine's 12 hours count as 5 (0.05), so two fit under 0.20.
    let t = setup("", 0.20);
    let now = Timestamp::now();
    *t.a.month_is.lock().unwrap() = Some((now - SignedDuration::from_hours(24), now + SignedDuration::from_hours(5)));
    t.a.create("build", Some("ci@agents"), Some("gc"), "x", None).await.unwrap();
    t.a.create("build", Some("ci@agents"), Some("gc2"), "x", None).await.unwrap();
}

#[tokio::test]
async fn a_pause_that_fails_part_way_is_tried_again_never_destroyed() {
    let t = setup("", 50.0);
    t.a.create("build", Some("ci@agents"), Some("gc"), "x", Some("2s")).await.unwrap();
    until(&t.a, "build-1", "ready").await;
    // Its lifetime ends; the pause fails at suspend (the control plane away), after its keys came off the box.
    *t.node.suspend_fails.lock().unwrap() = true;
    tokio::time::sleep(Duration::from_millis(2100)).await;
    t.a.round().await;
    let v = until_state(&t.a, "build-1", "failed").await;
    assert!(v["problem"].as_str().unwrap().contains("suspend"), "{v:#}");
    assert_eq!(t.servers().len(), 1, "its disk is kept");
    // Still failing: tried again, still kept.
    t.a.round().await;
    until_state(&t.a, "build-1", "failed").await;
    assert_eq!(t.servers().len(), 1);
    assert!(t.node.removed.lock().unwrap().is_empty(), "never destroyed");
    // The control plane is back: the pause carries on from where it stopped.
    *t.node.suspend_fails.lock().unwrap() = false;
    t.a.round().await;
    until(&t.a, "build-1", "paused").await;
    assert!(t.servers().is_empty());
    assert_eq!(t.images().len(), 1);
    assert!(t.node.events.lock().unwrap().iter().any(|e| e.kind == "machine.recovered"));
}

#[tokio::test]
async fn a_tunnelled_machine_links_through_the_listener_until_it_pauses() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let t = setup("    reach: tunnel\n", 50.0);
    t.a.create("build", Some("ci@agents"), Some("gc_create"), "the test suite", None).await.unwrap();
    until(&t.a, "build-1", "ready").await;
    let server = t.servers().remove(0);
    let yaml = read(server.join("home/.config/fleetlayer/node.yaml"));
    let url = yaml.lines().find_map(|l| l.trim().strip_prefix("url: ")).unwrap().trim_matches('"').to_string();
    let port: u16 = url
        .strip_prefix("ws://127.0.0.1:")
        .and_then(|r| r.strip_suffix("/v1/link"))
        .unwrap_or_else(|| panic!("the node links through the tunnel: {yaml}"))
        .parse()
        .unwrap();
    assert!(read(server.join("user-data")).contains("AllowTcpForwarding remote"), "the box allows the forward");

    // The listener answers, and passes on nothing but the link and the join.
    let mut c = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.expect("the listener is up");
    c.write_all(b"GET /v1/admin HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
    let mut out = String::new();
    c.read_to_string(&mut out).await.unwrap();
    assert!(out.starts_with("HTTP/1.1 404"), "{out}");

    // Paused: the tunnel closes once the node stops.
    t.a.pause("build-1", false, false, "the test").await.unwrap();
    until(&t.a, "build-1", "paused").await;
    t.a.round().await;
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_err(), "the listener is gone");
}

#[test]
fn an_idle_machine_pauses_just_before_its_next_billed_hour() {
    let t = |s: &str| s.parse::<Timestamp>().unwrap();
    let from = t("2026-12-04T10:00:00Z");
    // Idle at 10:05: paused at 10:50, ten minutes before the second hour starts.
    assert_eq!(
        crate::engine::idle_due(t("2026-12-04T10:05:00Z"), Some(from), t("2026-12-04T10:06:00Z")),
        t("2026-12-04T10:50:00Z")
    );
    // Idle at 11:55, inside the margin: at once.
    assert_eq!(
        crate::engine::idle_due(t("2026-12-04T11:55:00Z"), Some(from), t("2026-12-04T11:56:00Z")),
        t("2026-12-04T11:55:00Z")
    );
    // Not billed by the hour: at once.
    assert_eq!(
        crate::engine::idle_due(t("2026-12-04T10:05:00Z"), None, t("2026-12-04T10:06:00Z")),
        t("2026-12-04T10:05:00Z")
    );
}

fn idle_event(node: &str, state: &str) -> fleetlayer_protocol::ext::Event {
    fleetlayer_protocol::ext::Event {
        channel: "capacity".into(),
        kind: "node.idle".into(),
        subject: Some(node.into()),
        at: Timestamp::now(),
        dedupe_key: None,
        summary: format!("{node} {state}"),
        body: json!({"node": node, "state": state, "since": Timestamp::now().to_string()}),
    }
}

#[tokio::test]
async fn an_idle_machine_is_paused_unless_its_node_gets_busy_again() {
    let t = setup("    idle: { pause_after: node.idle }\n", 50.0);
    std::fs::write(
        t.dir.path().join("node.yaml"),
        "control:\n  url: wss://control.example/v1/link\n  token_file: ~/.config/fleetlayer/node-token\ncapacity:\n  idle_after: 30m\nplugins: []\n",
    )
    .unwrap();
    t.a.create("build", Some("ci@agents"), Some("gc_create"), "the test suite", None).await.unwrap();
    until(&t.a, "build-1", "ready").await;

    // Idle, then busy again before the round: it runs on.
    t.a.on_event(&idle_event("build-1", "idle"), engine::PLANE_CAPACITY).await;
    t.a.on_event(&idle_event("build-1", "busy"), engine::PLANE_CAPACITY).await;
    t.a.round().await;
    assert_eq!(t.a.show("build-1").await.unwrap()["state"], "ready");

    // Another node's idleness, or another channel's event, changes nothing.
    t.a.on_event(&idle_event("other-1", "idle"), engine::PLANE_CAPACITY).await;
    t.a.round().await;
    assert_eq!(t.a.show("build-1").await.unwrap()["state"], "ready");

    // Idle and left so: the round pauses it (the local provider doesn't bill by the hour, so at once).
    t.a.on_event(&idle_event("build-1", "idle"), engine::PLANE_CAPACITY).await;
    t.a.round().await;
    until(&t.a, "build-1", "paused").await;
    assert_eq!(*t.node.drains.lock().unwrap(), [("build-1".to_string(), false)], "drained first");
}

#[tokio::test]
async fn a_machine_whose_node_stays_unlinked_is_paused_like_an_idle_one() {
    let t = setup("", 50.0);
    t.a.create("build", Some("ci@agents"), Some("gc_create"), "the test suite", None).await.unwrap();
    until(&t.a, "build-1", "ready").await;

    // Its node drops off: noted, not yet reported or paused.
    t.node.offline.lock().unwrap().push("build-1".into());
    t.a.round().await;
    assert_eq!(t.a.show("build-1").await.unwrap()["state"], "ready");
    assert!(!t.node.events.lock().unwrap().iter().any(|e| e.kind == "machine.orphaned"));

    // Back within the grace: forgotten.
    t.node.offline.lock().unwrap().clear();
    t.a.round().await;
    t.node.offline.lock().unwrap().push("build-1".into());
    t.a.round().await;

    // Unlinked for 20 minutes: reported, and a problem in the status, still running.
    t.a.age_mark("build-1", "unlinked", jiff::SignedDuration::from_mins(20)).await;
    t.a.round().await;
    assert!(t.node.events.lock().unwrap().iter().any(|e| e.kind == "machine.orphaned"));
    let status = t.node.status.lock().unwrap().clone().flatten().unwrap_or_default();
    assert!(status.contains("build-1"), "{status}");
    assert_eq!(t.a.show("build-1").await.unwrap()["state"], "ready");

    // Unlinked for half an hour: idle, and paused (at once: the local provider doesn't bill by the hour).
    t.a.age_mark("build-1", "unlinked", jiff::SignedDuration::from_mins(15)).await;
    t.a.round().await;
    until(&t.a, "build-1", "paused").await;
}

#[tokio::test]
async fn a_machine_with_a_lease_kind_marks_it_up_and_down_and_never_pauses_under_a_lease() {
    let t = setup("    lease: { kinds: [rented-build-1, rented-build-2] }\n", 50.0);
    t.a.create("build", Some("ci@agents"), Some("gc"), "x", None).await.unwrap();
    until(&t.a, "build-1", "ready").await;
    assert_eq!(*t.node.kinds.lock().unwrap(), [("rented-build-1".to_string(), None)], "up once it's ready");

    // A lease held: the pause marks it down, then stops and marks it up again; the machine runs on.
    t.node.held.lock().unwrap().insert("rented-build-1".into(), 1);
    t.a.pause("build-1", false, false, "x").await.unwrap();
    let v = until(&t.a, "build-1", "ready").await;
    assert!(v["problem"].as_str().unwrap().contains("held"), "{v:#}");
    let marks: Vec<Option<bool>> = t.node.kinds.lock().unwrap().iter().map(|(_, d)| Some(d.is_some())).collect();
    assert_eq!(marks, [Some(false), Some(true), Some(false)]);
    assert!(t.node.drains.lock().unwrap().is_empty(), "never drained under a lease");

    // None held: down, and paused.
    t.node.held.lock().unwrap().clear();
    t.a.pause("build-1", false, false, "x").await.unwrap();
    until(&t.a, "build-1", "paused").await;
    assert!(t.node.kinds.lock().unwrap().last().unwrap().1.is_some());

    // Resumed: up again. Destroyed: down.
    t.a.resume("build-1", Some("ci@agents"), Some("gc"), "x", None).await.unwrap();
    until(&t.a, "build-1", "ready").await;
    assert_eq!(t.node.kinds.lock().unwrap().last().cloned(), Some(("rented-build-1".to_string(), None)));
    t.a.destroy("build-1", false, true).await.unwrap();
    until(&t.a, "build-1", "destroyed").await;
    assert!(t.node.kinds.lock().unwrap().last().unwrap().1.as_deref().unwrap().contains("destroyed"));
}

#[tokio::test]
async fn a_lease_kind_left_idle_pauses_its_machine() {
    let t =
        setup("    lease: { kinds: [rented-build-1, rented-build-2] }\n    idle: { pause_after: lease.idle }\n", 50.0);
    t.a.create("build", Some("ci@agents"), Some("gc"), "x", None).await.unwrap();
    until(&t.a, "build-1", "ready").await;
    let lease_idle = |kind: &str, state: &str| fleetlayer_protocol::ext::Event {
        channel: "capacity".into(),
        kind: "lease.idle".into(),
        subject: Some(kind.into()),
        at: Timestamp::now(),
        dedupe_key: None,
        summary: format!("{kind} {state}"),
        body: json!({"kind": kind, "state": state}),
    };
    // Another kind's idleness, or a node.idle, changes nothing; tripped then cleared runs on.
    t.a.on_event(&lease_idle("rented-build-2", "tripped"), "leases on prov").await;
    t.a.on_event(&idle_event("build-1", "idle"), engine::PLANE_CAPACITY).await;
    t.a.on_event(&lease_idle("rented-build-1", "tripped"), "leases on prov").await;
    t.a.on_event(&lease_idle("rented-build-1", "cleared"), "leases on prov").await;
    t.a.round().await;
    assert_eq!(t.a.show("build-1").await.unwrap()["state"], "ready");

    t.a.on_event(&lease_idle("rented-build-1", "tripped"), "leases on prov").await;
    t.a.round().await;
    until(&t.a, "build-1", "paused").await;
}

#[tokio::test]
async fn a_machine_that_doesnt_keep_its_key_comes_back_with_a_fresh_one() {
    let t = setup("    pause: { keep_key: false }\n", 50.0);
    t.a.create("build", Some("ci@agents"), Some("gc_create"), "x", None).await.unwrap();
    until(&t.a, "build-1", "ready").await;
    let first = t.node.provisions.lock().unwrap()[1].public_key.clone().unwrap();
    let kept = || std::fs::read_dir(t.dir.path().join("state/keys")).map_or(0, |d| d.count());
    assert_eq!(kept(), 1, "sealed here while it runs");

    // Paused: the key is neither on the box nor kept here.
    t.a.pause("build-1", false, false, "x").await.unwrap();
    until(&t.a, "build-1", "paused").await;
    assert_eq!(kept(), 0, "no key kept for a machine that gets a fresh one");

    // Resumed: a join bound to a new key, placed on the box.
    t.a.resume("build-1", Some("ci@agents"), Some("gc_resume"), "x", None).await.unwrap();
    until(&t.a, "build-1", "ready").await;
    let p = t.node.provisions.lock().unwrap().clone();
    let fresh = p.last().unwrap().public_key.clone().unwrap();
    assert_ne!(fresh, first);
    assert!(read(t.servers()[0].join("home/.config/fleetlayer/node-key")).contains(&fresh));
    assert_eq!(kept(), 1);
}

fn queue_event(kind: &str, state: &str, waited_secs: i64) -> fleetlayer_protocol::ext::Event {
    fleetlayer_protocol::ext::Event {
        channel: "capacity".into(),
        kind: "lease.queue".into(),
        subject: Some(kind.into()),
        at: Timestamp::now(),
        dedupe_key: None,
        summary: format!("{kind} {state}"),
        body: json!({"kind": kind, "state": state, "waiting": 1, "oldestWaitSecs": waited_secs}),
    }
}

const WAKE: &str = "    lease: { kinds: [rented-build-1, rented-build-2, rented-build-3] }\n    wake: { on: lease.queue, after: 5m }\n";

#[tokio::test]
async fn no_machine_is_started_for_a_queue_unless_the_profile_asks() {
    let t = setup("    lease: { kinds: [rented-build-1, rented-build-2] }\n", 50.0);
    t.a.on_event(&queue_event("rented-build-1", "tripped", 3600), "leases on prov").await;
    t.a.round().await;
    assert!(t.node.wakes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_machine_is_started_once_leases_have_waited_long_enough_and_only_within_its_max() {
    let t = setup(WAKE, 50.0);
    // A short wait starts nothing; a kind past the profile's max (2) never does.
    t.a.on_event(&queue_event("rented-build-2", "tripped", 120), "leases on prov").await;
    t.a.on_event(&queue_event("rented-build-3", "tripped", 3600), "leases on prov").await;
    t.a.round().await;
    assert!(t.node.wakes.lock().unwrap().is_empty());
    // Cleared: forgotten, even once it would have been long enough.
    t.a.on_event(&queue_event("rented-build-2", "cleared", 0), "leases on prov").await;
    t.a.on_event(&queue_event("rented-build-1", "tripped", 400), "leases on prov").await;
    t.a.round().await;
    assert_eq!(*t.node.wakes.lock().unwrap(), [("build".to_string(), None, "rented-build-1".to_string())]);
    let ev = t.node.events.lock().unwrap().iter().find(|e| e.kind == "machine.wake").cloned().unwrap();
    assert_eq!(
        (ev.channel.as_str(), ev.body["machine"].as_str(), ev.body["ok"].as_bool()),
        ("capacity", Some("build-1"), Some(true))
    );
    assert!(ev.summary.contains("waited"), "{}", ev.summary);
    // Not again on the next round while it's on its way.
    t.a.round().await;
    assert_eq!(t.node.wakes.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_start_that_fails_backs_off_and_shows_in_the_status() {
    let t = setup(WAKE, 50.0);
    *t.node.wake_fails.lock().unwrap() = Some("refused: the policy doesn't allow it".into());
    t.a.on_event(&queue_event("rented-build-1", "tripped", 600), "leases on prov").await;
    t.a.round().await;
    t.a.round().await;
    assert_eq!(t.node.wakes.lock().unwrap().len(), 1, "tried once, then waits out its back-off");
    let ev = t.node.events.lock().unwrap().iter().find(|e| e.kind == "machine.wake").cloned().unwrap();
    assert_eq!(ev.body["ok"], false);
    assert!(ev.body["nextTry"].is_string());
    let status = t.node.status.lock().unwrap().clone().flatten().unwrap_or_default();
    assert!(status.contains("rented-build-1") && status.contains("policy"), "{status}");
}

#[tokio::test]
async fn a_paused_machine_is_resumed_for_its_queue_and_a_running_one_left_alone() {
    let t = setup(WAKE, 50.0);
    t.a.create("build", Some("ci@agents"), Some("gc"), "x", None).await.unwrap();
    until(&t.a, "build-1", "ready").await;
    t.a.on_event(&queue_event("rented-build-1", "tripped", 600), "leases on prov").await;
    t.a.round().await;
    assert!(t.node.wakes.lock().unwrap().is_empty(), "running: nothing to start");
    t.a.pause("build-1", false, false, "x").await.unwrap();
    until(&t.a, "build-1", "paused").await;
    t.a.round().await;
    assert_eq!(
        *t.node.wakes.lock().unwrap(),
        [("build".to_string(), Some("build-1".to_string()), "rented-build-1".to_string())]
    );
}

#[tokio::test]
async fn only_the_provisioner_may_call_wake_and_it_makes_its_kinds_machine() {
    let t = setup(WAKE, 50.0);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let ask = |caller: &str| {
        json!({"op": "wake", "caller": caller, "call": "gc_wake",
            "args": {"profile": "build", "kind": "rented-build-2", "reason": "leases waited"}})
        .to_string()
    };
    let e = t.a.clone().handle(&ask("ci@agents"), tx.clone()).await.unwrap_err();
    assert!(e.contains("provisioner's own"), "{e}");
    let v = t.a.clone().handle(&ask("-@prov"), tx.clone()).await.unwrap();
    assert_eq!(v["name"], "build-2", "the kind's own machine, not the lowest free number");
    until(&t.a, "build-2", "ready").await;
    assert_eq!(t.node.provisions.lock().unwrap()[0].call.as_deref(), Some("gc_wake"));
}

#[tokio::test]
async fn capacity_events_count_only_from_who_may_publish_them() {
    // Any node may publish on the capacity channel, a rented box included: only the control plane's node.idle and
    // the leases authority's lease events count.
    let t = setup(
        "    lease: { kinds: [rented-build-1, rented-build-2] }\n    idle: { pause_after: lease.idle }\n    wake: { on: lease.queue }\n",
        50.0,
    );
    t.a.on_event(&queue_event("rented-build-1", "tripped", 3600), "node build-2").await;
    t.a.on_event(&queue_event("rented-build-1", "tripped", 3600), "leases on build-2").await;
    t.a.round().await;
    assert!(t.node.wakes.lock().unwrap().is_empty(), "a forged lease.queue spends nothing");

    t.a.create("build", Some("ci@agents"), Some("gc"), "x", None).await.unwrap();
    until(&t.a, "build-1", "ready").await;
    let lease_idle = |state: &str| fleetlayer_protocol::ext::Event {
        channel: "capacity".into(),
        kind: "lease.idle".into(),
        subject: Some("rented-build-1".into()),
        at: Timestamp::now(),
        dedupe_key: None,
        summary: state.into(),
        body: json!({"kind": "rented-build-1", "state": state}),
    };
    t.a.on_event(&lease_idle("tripped"), "node build-1").await;
    t.a.round().await;
    assert_eq!(t.a.show("build-1").await.unwrap()["state"], "ready", "a forged lease.idle pauses nothing");

    // A forged clear can't keep it running either: the real idle pauses it.
    t.a.on_event(&lease_idle("tripped"), "leases on prov").await;
    t.a.on_event(&lease_idle("cleared"), "matrix on build-1").await;
    t.a.round().await;
    until(&t.a, "build-1", "paused").await;
}

#[tokio::test]
async fn a_node_idle_counts_only_from_the_control_plane() {
    let t = setup("    idle: { pause_after: node.idle }\n", 50.0);
    std::fs::write(
        t.dir.path().join("node.yaml"),
        "control:\n  url: wss://control.example/v1/link\n  token_file: ~/.config/fleetlayer/node-token\ncapacity:\n  idle_after: 30m\nplugins: []\n",
    )
    .unwrap();
    t.a.create("build", Some("ci@agents"), Some("gc"), "x", None).await.unwrap();
    until(&t.a, "build-1", "ready").await;
    // The box itself, or a plugin, saying it's idle: ignored.
    t.a.on_event(&idle_event("build-1", "idle"), "node build-1").await;
    t.a.on_event(&idle_event("build-1", "idle"), "capacity on build-1").await;
    t.a.round().await;
    assert_eq!(t.a.show("build-1").await.unwrap()["state"], "ready");
    // A forged busy doesn't undo the plane's idle.
    t.a.on_event(&idle_event("build-1", "idle"), engine::PLANE_CAPACITY).await;
    t.a.on_event(&idle_event("build-1", "busy"), "node build-1").await;
    t.a.round().await;
    until(&t.a, "build-1", "paused").await;
}

#[tokio::test]
async fn a_forced_pause_the_box_keeps_breaking_goes_on_without_it() {
    let t = setup("", 50.0);
    t.a.create("build", Some("ci@agents"), Some("gc"), "x", Some("2s")).await.unwrap();
    until(&t.a, "build-1", "ready").await;
    // Something on the box makes its keys impossible to wipe (here the token file is a folder).
    let token = t.servers()[0].join("home/.config/fleetlayer/node-token");
    std::fs::remove_file(&token).unwrap();
    std::fs::create_dir_all(token.join("x")).unwrap();
    // The node's post-quantum key, which the skipped wipe will leave in the snapshot.
    std::fs::write(t.servers()[0].join("home/.config/fleetlayer/node-pq-key"), "old-pq").unwrap();
    // Its lifetime ends: the forced pause fails at the wipe, and once more when it's tried again.
    tokio::time::sleep(Duration::from_millis(2100)).await;
    t.a.round().await;
    let v = until_state(&t.a, "build-1", "failed").await;
    assert!(v["problem"].as_str().unwrap().contains("wip"), "{v:#}");
    t.a.round().await;
    until_state(&t.a, "build-1", "failed").await;
    assert_eq!(t.servers().len(), 1);
    // Then it goes on without the box's steps: suspended, snapshotted and deleted, with the snapshot marked.
    t.a.round().await;
    let v = until(&t.a, "build-1", "paused").await;
    assert!(t.servers().is_empty(), "no server left billing");
    assert_eq!(v["keysInSnapshot"], true, "{v:#}");
    assert_eq!(*t.node.suspended.lock().unwrap(), ["build-1"], "its node's token stopped working first");
    let old = t.node.provisions.lock().unwrap()[1].public_key.clone().unwrap();
    let kept = || std::fs::read_dir(t.dir.path().join("state/keys")).map_or(0, |d| d.count());
    assert_eq!(kept(), 0, "its keys count as exposed: none kept");

    // Resumed: a new key, though the profile keeps keys, and a join bound to it.
    t.a.resume("build-1", Some("ci@agents"), Some("gc_resume"), "x", None).await.unwrap();
    until(&t.a, "build-1", "ready").await;
    let fresh = t.node.provisions.lock().unwrap().last().unwrap().public_key.clone().unwrap();
    assert_ne!(fresh, old);
    assert!(read(t.servers()[0].join("home/.config/fleetlayer/node-key")).contains(&fresh));
    // The snapshot's old post-quantum key is gone too, so the node makes a new one (sc-9362).
    assert!(
        !t.servers()[0].join("home/.config/fleetlayer/node-pq-key").exists(),
        "the old post-quantum key is removed"
    );
    assert_eq!(t.a.show("build-1").await.unwrap()["keysInSnapshot"], false);
}

#[tokio::test]
async fn a_pause_nobody_forced_never_skips_the_box() {
    let t = setup("", 50.0);
    t.a.create("build", Some("ci@agents"), Some("gc"), "x", None).await.unwrap();
    until(&t.a, "build-1", "ready").await;
    let token = t.servers()[0].join("home/.config/fleetlayer/node-token");
    std::fs::remove_file(&token).unwrap();
    std::fs::create_dir_all(token.join("x")).unwrap();
    t.a.pause("build-1", false, false, "x").await.unwrap();
    until_state(&t.a, "build-1", "failed").await;
    for _ in 0..3 {
        t.a.force_recover("build-1").await;
        until_state(&t.a, "build-1", "failed").await;
    }
    assert_eq!(t.servers().len(), 1, "its disk is kept: nobody forced it");
    assert_eq!(t.a.show("build-1").await.unwrap()["keysInSnapshot"], false);
}

#[tokio::test]
async fn a_reservation_a_crash_left_is_given_back() {
    let t = setup("", 50.0);
    t.a.create("build", Some("ci@agents"), Some("gc"), "x", None).await.unwrap();
    until(&t.a, "build-1", "ready").await;
    t.a.leave_reserving("build-1").await;
    t.a.round().await;
    assert_eq!(*t.node.removed.lock().unwrap(), ["build-1"], "given back to the control plane");
    assert!(t.a.show("build-1").await.is_err(), "and the record gone");
}

#[tokio::test]
async fn a_machine_paused_by_force_isnt_woken_again_at_once() {
    let t = setup(WAKE, 50.0);
    t.a.create("build", Some("ci@agents"), Some("gc"), "x", None).await.unwrap();
    until(&t.a, "build-1", "ready").await;
    // Its lifetime is up (a forced pause), while builds still wait for it.
    t.a.pause("build-1", true, false, "its lifetime ended").await.unwrap();
    until(&t.a, "build-1", "paused").await;
    t.a.on_event(&queue_event("rented-build-1", "tripped", 3600), "leases on prov").await;
    t.a.round().await;
    assert!(t.node.wakes.lock().unwrap().is_empty(), "not straight back up");
    let status = t.node.status.lock().unwrap().clone().flatten().unwrap_or_default();
    assert!(status.contains("forced"), "{status}");
}

#[tokio::test]
async fn what_the_box_said_reaches_the_requester_as_untrusted() {
    let t = setup("", 50.0);
    t.a.create("build", Some("ci@agents"), Some("gc"), "x", None).await.unwrap();
    until(&t.a, "build-1", "ready").await;
    let token = t.servers()[0].join("home/.config/fleetlayer/node-token");
    std::fs::remove_file(&token).unwrap();
    std::fs::create_dir_all(token.join("x")).unwrap();
    t.a.pause("build-1", false, false, "x").await.unwrap();
    until_state(&t.a, "build-1", "failed").await;
    let sent = t.node.sent.lock().unwrap().clone();
    let failure = sent.iter().find(|(_, text, _)| text.contains("failed at")).expect("told");
    assert_eq!(failure.0, "ci@agents");
    assert!(failure.2, "its failure carries the box's output: untrusted");
}

fn stray_spec(name: &str) -> crate::provider::ServerSpec {
    crate::provider::ServerSpec {
        name: name.into(),
        server_type: "small".into(),
        location: "here".into(),
        image: "debian-13".into(),
        labels: crate::provider::machine_labels("prov", &format!("m-{name}"), "build"),
        user_data: None,
        ssh_key: None,
        firewall: None,
        ipv4: true,
        ipv6: false,
    }
}

async fn reconcile_now(a: &Arc<Authority>) {
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    a.clone().handle(&json!({"op": "reconcile"}).to_string(), tx).await.unwrap();
}

#[tokio::test]
async fn a_server_no_machine_owns_counts_against_the_limits() {
    let t = setup("", 50.0);
    let yaml = std::fs::read_to_string(t.dir.path().join("machines.yaml")).unwrap();
    std::fs::write(t.dir.path().join("machines.yaml"), yaml.replace("limits:\n", "limits:\n  machines: 1\n")).unwrap();
    crate::local::LocalProvider::new(t.root()).create(&stray_spec("stray")).await.unwrap();
    reconcile_now(&t.a).await;
    let e = t.a.create("build", Some("ci@agents"), Some("gc"), "x", None).await.unwrap_err();
    assert!(e.contains("no machine owns"), "{e}");
}

#[tokio::test]
async fn unknown_delete_deletes_strays_found_twice() {
    let t = setup("", 50.0);
    let yaml = std::fs::read_to_string(t.dir.path().join("machines.yaml")).unwrap();
    std::fs::write(t.dir.path().join("machines.yaml"), format!("{yaml}unknown: delete\n")).unwrap();
    crate::local::LocalProvider::new(t.root()).create(&stray_spec("stray")).await.unwrap();
    reconcile_now(&t.a).await;
    assert_eq!(t.servers().len(), 1, "never on the reconcile that first finds it");
    reconcile_now(&t.a).await;
    assert!(t.servers().is_empty(), "deleted once found twice");
    assert!(t.node.events.lock().unwrap().iter().any(|e| e.kind == "machine.unknown_deleted"));
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if src.is_dir() {
            copy_dir(&src, &dst)
        } else {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

#[tokio::test]
async fn the_provisioner_moves_to_a_node_of_another_name_with_its_state() {
    let t = setup("", 50.0);
    t.a.create("build", Some("ci@agents"), Some("gc"), "x", None).await.unwrap();
    until(&t.a, "build-1", "ready").await;
    t.a.pause("build-1", false, false, "moving").await.unwrap();
    until(&t.a, "build-1", "paused").await;
    // The move: stop it, copy its state directory (records, sealed keys, the fleet's label), start it elsewhere.
    let moved = t.dir.path().join("moved-state");
    copy_dir(&t.dir.path().join("state"), &moved);
    let node = Arc::new(FakeNode::default());
    let paths =
        Paths { settings: t.dir.path().join("machines.yaml"), state_dir: moved, home: t.dir.path().to_path_buf() };
    let b = Authority::open(
        paths,
        "plugin:machines@other".into(),
        "other".into(),
        node.clone(),
        Arc::new(LocalWorld),
        "ssh-ed25519 AAAAtest other".into(),
    )
    .unwrap();
    b.retry_ms.store(20, std::sync::atomic::Ordering::Relaxed);
    reconcile_now(&b).await;
    let st = b.status().await.unwrap();
    assert_eq!(st["fleet"], "prov", "its servers and snapshots' label moved with it, not the new node's name");
    let l = b.list().await.unwrap();
    assert!(l["unknown"].as_array().unwrap().is_empty() && l["leftovers"].as_array().unwrap().is_empty(), "{l:#}");
    // Resumed from there as the same node, with its kept key.
    b.resume("build-1", Some("ci@agents"), Some("gc_resume"), "moved", None).await.unwrap();
    until(&b, "build-1", "ready").await;
    let first = t.node.provisions.lock().unwrap()[1].public_key.clone();
    assert_eq!(node.provisions.lock().unwrap().last().unwrap().public_key, first, "the node keeps its key");
}
