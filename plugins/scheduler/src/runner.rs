//! The engine's surroundings: the settings file and its drop-in folder (read again when they change), the state file (saved before every
//! send and after), fire-now requests from the CLI, and status reports to the node.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use fleetlayer_protocol::rpc::RpcError;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Mutex;

use crate::engine::{self, Engine, Outcome, State};
use crate::schedule::Schedule;
use crate::settings::{self, Entry, Settings};

/// How the runner reaches the node: the real one sends `_fleetlayer.dev/message/send` and `plugin/status`.
#[async_trait]
pub trait Node: Send + Sync {
    /// Send a fire of entry `name`: held for a session paused for usage, a later fire of the same entry replaces it.
    async fn send(&self, name: &str, to: &str, text: &str) -> Result<Value, RpcError>;
    fn status(&self, problem: Option<String>, detail: Value);
}

#[derive(Debug, Clone)]
pub struct Paths {
    pub settings: PathBuf,
    pub state_dir: PathBuf,
}

impl Paths {
    pub fn state_file(&self) -> PathBuf {
        self.state_dir.join("state.json")
    }
    pub fn fire_dir(&self) -> PathBuf {
        self.state_dir.join("fire")
    }
    pub fn dropins(&self) -> PathBuf {
        settings::dropin_dir(&self.settings)
    }
}

/// What was read: the files' texts last time (compared by content, not modification time, so two edits within one
/// timestamp tick are both seen), and the last good entries of the settings file and of each drop-in.
#[derive(Default)]
struct Loaded {
    seen: Option<Snapshot>,
    main: Settings,
    dropins: BTreeMap<PathBuf, Vec<Entry>>,
}

/// The settings file's text (None: it doesn't exist) and each drop-in's.
type Snapshot = (Option<String>, Vec<(PathBuf, Result<String, String>)>);

/// A fire-now request the CLI leaves in `<state>/fire/<id>.json`.
#[derive(Debug, Serialize, Deserialize)]
pub struct FireRequest {
    pub id: String,
    pub name: String,
    /// Not a fire: forget the entry's state (`remove`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub forget: bool,
}

pub struct Runner {
    pub paths: Paths,
    pub engine: Mutex<Engine>,
    tz: TimeZone,
    loaded: Mutex<Loaded>,
    reported: Mutex<Option<(Option<String>, Timestamp)>>,
}

impl Runner {
    pub fn open(paths: Paths, tz: TimeZone) -> anyhow::Result<Runner> {
        std::fs::create_dir_all(paths.fire_dir())?;
        let state: State = match std::fs::read(paths.state_file()) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| anyhow::anyhow!("reading {}: {e}", paths.state_file().display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => State::default(),
            Err(e) => return Err(e.into()),
        };
        let mut engine = Engine::new(state, settings::Settings::default());
        engine.state.settings_file = Some(paths.settings.display().to_string());
        Ok(Runner { paths, engine: Mutex::new(engine), tz, loaded: Mutex::default(), reported: Mutex::new(None) })
    }

    /// Read the settings file and the drop-ins again if any changed. A file that can't be read leaves its last good
    /// entries running, and the problem in the status; so does a name two files use (the later entry is left out). No
    /// file means no entries.
    pub async fn reload(&self) {
        let main = match std::fs::read_to_string(&self.paths.settings) {
            Ok(t) => Some(t),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                self.engine.lock().await.settings_problem = Some(format!("{}: {e}", self.paths.settings.display()));
                self.loaded.lock().await.seen = None;
                return;
            }
        };
        let snapshot: Snapshot = (main, settings::read_dropins(&self.paths.dropins()));
        let mut loaded = self.loaded.lock().await;
        if loaded.seen.as_ref() == Some(&snapshot) {
            return;
        }
        let mut problems = vec![];
        match settings::parse(snapshot.0.as_deref().unwrap_or_default(), &self.tz) {
            Ok(s) => loaded.main = s,
            Err(e) => problems.push(format!("{}: {e}", self.paths.settings.display())),
        }
        loaded.dropins.retain(|p, _| snapshot.1.iter().any(|(f, _)| f == p));
        for (file, text) in &snapshot.1 {
            match text.clone().and_then(|t| settings::parse_dropin(&t, file, &self.tz)) {
                Ok(list) => {
                    loaded.dropins.insert(file.clone(), list);
                }
                Err(e) => problems.push(format!("{}: {e}", file.display())),
            }
        }
        let (merged, clashes) = settings::merge(&loaded.main, &loaded.dropins);
        problems.extend(clashes);
        loaded.seen = Some(snapshot);
        drop(loaded);
        for p in &problems {
            tracing::warn!("{p}");
        }
        tracing::info!(entries = merged.entries.len(), "read {}", self.paths.settings.display());
        let mut engine = self.engine.lock().await;
        engine.set_settings(merged);
        engine.settings_problem = (!problems.is_empty()).then(|| problems.join("\n"));
    }

    /// A one-off (`at`) from a drop-in file that has fired, or whose moment has passed, with nothing left to try
    /// again: its file goes when that entry is all it holds, so finished reminders don't pile up. Its last result
    /// stays in the log.
    async fn remove_spent(&self) {
        let spent: Vec<(String, PathBuf)> = {
            let engine = self.engine.lock().await;
            engine
                .settings
                .entries
                .iter()
                .filter_map(|e| {
                    let Schedule::At(at) = e.schedule else { return None };
                    let st = engine.state.entries.get(&e.name)?;
                    let done = st.base >= at && st.pending.is_none() && st.in_flight.is_none();
                    done.then(|| Some((e.name.clone(), e.file.clone()?))).flatten()
                })
                .collect()
        };
        let loaded = self.loaded.lock().await;
        for (name, file) in spent {
            if loaded.dropins.get(&file).is_some_and(|l| l.len() == 1) {
                match std::fs::remove_file(&file) {
                    Ok(()) => tracing::info!(entry = name, "removed {}: the one-off has fired", file.display()),
                    Err(e) => tracing::warn!(entry = name, "removing {}: {e}", file.display()),
                }
            }
        }
    }

    /// One round: read the settings if they changed, take fire-now requests, send what's due, save, report.
    pub async fn step(&self, now: Timestamp, node: &dyn Node) {
        self.reload().await;
        let (forgets, fires): (Vec<FireRequest>, Vec<FireRequest>) =
            self.take_requests().into_iter().partition(|r| r.forget);
        let mut sends = {
            let mut engine = self.engine.lock().await;
            for r in &forgets {
                engine.forget(&r.name);
            }
            engine.tick(now)
        };
        for req in fires {
            let engine = self.engine.lock().await;
            match engine.fire_now(&req.name, &req.id, now) {
                Ok(s) => sends.push(s),
                Err(e) => {
                    drop(engine);
                    let mut engine = self.engine.lock().await;
                    engine.state.manual.push(engine::ManualResult {
                        id: req.id,
                        name: req.name,
                        at: now,
                        result: Outcome::Refused,
                        error: Some(e),
                    });
                }
            }
        }
        // Saved before sending, with each fire marked in flight: a stop mid-send never sends it twice.
        self.save(now).await;
        for s in &sends {
            let result = node.send(&s.name, &s.to, &s.text).await;
            let (outcome, error) = engine::classify(&result);
            match &error {
                Some(e) => tracing::warn!(entry = s.name, to = s.to, "{}: {e}", outcome.words()),
                None => tracing::info!(entry = s.name, to = s.to, "sent"),
            }
            self.engine.lock().await.record(s, outcome, error, now);
        }
        self.engine.lock().await.last_tick = Some(now);
        self.save(now).await;
        self.remove_spent().await;
        self.report(now, node, false).await;
    }

    /// Tell the node how it's doing: on every change, and at least once a minute (`force`).
    pub async fn report(&self, now: Timestamp, node: &dyn Node, force: bool) {
        let (problem, detail) = {
            let engine = self.engine.lock().await;
            (engine.problem(now), engine.detail())
        };
        let mut reported = self.reported.lock().await;
        let due = match &*reported {
            Some((p, at)) => *p != problem || force || now.duration_since(*at).as_secs() >= 60,
            None => true,
        };
        if due {
            node.status(problem.clone(), detail);
            *reported = Some((problem, now));
        }
    }

    async fn save(&self, now: Timestamp) {
        let json = {
            let mut engine = self.engine.lock().await;
            engine.refresh(now);
            serde_json::to_vec_pretty(&engine.state)
        };
        let Ok(json) = json else { return };
        if let Err(e) = write_atomic(&self.paths.state_file(), &json) {
            tracing::error!("saving {}: {e}", self.paths.state_file().display());
        }
    }

    fn take_requests(&self) -> Vec<FireRequest> {
        let Ok(dir) = std::fs::read_dir(self.paths.fire_dir()) else { return vec![] };
        let mut out = vec![];
        for f in dir.flatten() {
            let path = f.path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let read = std::fs::read(&path);
            let _ = std::fs::remove_file(&path);
            match read.ok().and_then(|b| serde_json::from_slice::<FireRequest>(&b).ok()) {
                Some(r) => out.push(r),
                None => tracing::warn!("ignoring a fire request that can't be read: {}", path.display()),
            }
        }
        out
    }
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

/// Run until the node goes away: a round every five seconds, and a status report every minute from a separate task,
/// so a round that hangs still turns the status bad ("stuck since").
pub async fn run(runner: Arc<Runner>, node: Arc<dyn Node>, closed: impl Fn() -> bool + Send + 'static) {
    let (r2, n2) = (runner.clone(), node.clone());
    tokio::spawn(async move {
        let mut every = tokio::time::interval(std::time::Duration::from_secs(60));
        loop {
            every.tick().await;
            r2.report(Timestamp::now(), &*n2, true).await;
        }
    });
    let mut every = tokio::time::interval(std::time::Duration::from_secs(5));
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    while !closed() {
        every.tick().await;
        runner.step(Timestamp::now(), &*node).await;
    }
}
