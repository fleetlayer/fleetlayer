//! The authority around the engine: the settings file (read again when it changes), the state file (saved after
//! every change), the local socket the `serve` shim and the admin commands talk to, approvals, the fleet's sessions
//! for liveness, and what goes out (events, messages to holders, readings, the plugin's status).
//!
//! The socket (`<state_dir>/leases.sock`, mode 0600) takes one JSON request per connection:
//! `{"op": "acquire"|"release"|"list"|"show"|"check"|"hold"|"wait", "caller": "<tab>@<node>"|null, "args": {...}}` and answers
//! with progress lines `{"progress": "…", "leases": [{"id", "kind", "phase", "position"}]}` (where the requests a wait
//! waits on stand) and then one `{"result": …}` or `{"error": "…"}`. `caller` null is the
//! authority's own admin (`fleetlayer-leases release` on its machine). A connection that keeps a lease (`hold`, a
//! `wait`) keeps it until it closes.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use fleetlayer_protocol::ext::{Event, Reading};
use fleetlayer_protocol::link::AccessDecision;
use fleetlayer_protocol::rpc::RpcError;
use jiff::{SignedDuration, Timestamp};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{Mutex, watch};

use crate::admit::NoRoom;
pub(crate) use crate::engine::start_down;
use crate::engine::{Change, EndReason, Engine, FleetView, Phase, Refusal, Request, SessionInfo, State, Tie, short};
use crate::settings::{self, Settings};

#[path = "people.rs"]
mod people;
#[path = "turns.rs"]
mod turns;
pub use people::METHODS as PERSON_METHODS;

/// How the authority reaches its node. The real one is `ToNode` in `main.rs`; tests use a fake.
#[async_trait]
pub trait Node: Send + Sync {
    /// The fleet (`_fleetlayer.dev/fleet/query`).
    async fn fleet(&self) -> Result<Value, RpcError>;
    /// `_fleetlayer.dev/access/check` in the node's own tenant.
    async fn access(&self, who: &str, to: &str, why: &str, peek: bool) -> Result<AccessDecision, RpcError>;
    /// Whether `who` may read the session `whose` (`_fleetlayer.dev/access/check`, `read`, only looked at): whether
    /// it sees that holder's leases whole (sc-10309).
    async fn may_read(&self, who: &str, whose: &str) -> Result<bool, RpcError>;
    /// Whether `who` may close the session `whose` (`_fleetlayer.dev/access/check`, `close`, only looked at): whether a
    /// person may end that holder's lease (sc-10266).
    async fn may_close(&self, who: &str, whose: &str) -> Result<bool, RpcError>;
    async fn publish(&self, event: Event) -> Result<(), RpcError>;
    async fn send(&self, to: &str, text: &str) -> Result<(), RpcError>;
    fn readings(&self, readings: Vec<Reading>);
    fn status(&self, problem: Option<String>, detail: Value);
    /// The newest readings of `kinds` from every node this one may read (`_fleetlayer.dev/reading/subscribe`), as
    /// `{kind, key, node, at, data}`: what admission by headroom decides from.
    async fn latest(&self, kinds: &[&str]) -> Result<Vec<Value>, RpcError>;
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
    pub fn socket(&self) -> PathBuf {
        self.state_dir.join("leases.sock")
    }
    pub fn log(&self) -> PathBuf {
        self.state_dir.join("log.jsonl")
    }
}

/// The log of every start and end is cut to its newest half when it passes this size.
const LOG_MAX: u64 = 8 << 20;
/// How often the authority checks TTLs, the fleet and approvals.
pub const ROUND: Duration = Duration::from_secs(15);
/// How long the fleet may be unreadable before it's a problem (session-tied leases then can't end with their
/// sessions).
const FLEET_PROBLEM_AFTER: SignedDuration = SignedDuration::from_mins(5);
/// The longest justification the control plane takes, and so the most of a payload the person can be shown.
const MAX_WHY: usize = 1000;
/// The most leases, and the most ended in the last day, one kind's reading lists for the Leases page.
const LISTED: usize = 50;
/// How long an event may wait in the outbox before it's a problem.
const OUTBOX_PROBLEM_AFTER: SignedDuration = SignedDuration::from_mins(5);
/// How long the readings admission needs may be unreadable before it's a problem.
const ROOM_PROBLEM_AFTER: SignedDuration = SignedDuration::from_mins(5);
/// Room must hold this long before a holder who was told it had gone can be told again: a machine hovering around a
/// threshold doesn't message anyone every round.
const ROOM_SETTLED: SignedDuration = SignedDuration::from_mins(5);
/// How long an answer about who may read a holder's session is kept (sc-10309).
const READ_CACHED: SignedDuration = SignedDuration::from_mins(1);
/// A check that keeps failing is logged this often at most.
const READ_LOG_EVERY: SignedDuration = SignedDuration::from_mins(10);

pub struct Authority {
    pub paths: Paths,
    /// `plugin:<name>@<node>`: who asks the access policy about payloads.
    pub me: String,
    pub engine: Mutex<Engine>,
    pub settings: Mutex<Settings>,
    settings_problem: Mutex<Option<String>>,
    seen: Mutex<Option<Option<String>>>,
    /// The kinds the settings file names itself: a machine's turns never take one of their names.
    file_kinds: std::sync::Mutex<BTreeSet<String>>,
    /// Bumped after every change: callers waiting look again.
    version: watch::Sender<u64>,
    asking: Mutex<HashSet<u64>>,
    fleet_ok_at: Mutex<Option<Timestamp>>,
    fleet_error: Mutex<Option<(Timestamp, String)>>,
    pub last_round: Mutex<Option<Timestamp>>,
    reported: Mutex<Option<(Option<String>, Timestamp)>>,
    /// One flush of the outbox at a time, so events go out in order.
    flushing: Mutex<()>,
    outbox_error: Mutex<Option<String>>,
    /// Leases whose holders were told their machine is short of room: each is told once, until room has held for
    /// [`ROOM_SETTLED`].
    told: Mutex<HashSet<u64>>,
    /// Since when each kind with `admit` has had room, without a break.
    room_since: Mutex<BTreeMap<String, Timestamp>>,
    /// Since when, and why, the readings admission needs can't be read, for the status.
    room_error: Mutex<Option<(Timestamp, String)>>,
    /// The access policy's answers to whether a caller may read a holder's session, for [`READ_CACHED`]: `list` is
    /// asked many times a minute, the answer changes only with the policy.
    reads: Mutex<BTreeMap<(String, String), (bool, Timestamp)>>,
    /// When a failed check was last logged: once per [`READ_LOG_EVERY`], not once per holder per call.
    read_logged: Mutex<Option<Timestamp>>,
    node: Arc<dyn Node>,
}

impl Authority {
    pub fn open(paths: Paths, me: String, node: Arc<dyn Node>) -> anyhow::Result<Arc<Authority>> {
        std::fs::create_dir_all(&paths.state_dir)?;
        let state = read_state(&paths)?;
        let a = Arc::new(Authority {
            paths,
            me,
            engine: Mutex::new(Engine::new(state, Timestamp::now())),
            settings: Mutex::new(Settings::default()),
            settings_problem: Mutex::new(None),
            seen: Mutex::new(None),
            file_kinds: std::sync::Mutex::new(BTreeSet::new()),
            version: watch::channel(0).0,
            asking: Mutex::new(HashSet::new()),
            fleet_ok_at: Mutex::new(None),
            fleet_error: Mutex::new(None),
            last_round: Mutex::new(None),
            reported: Mutex::new(None),
            flushing: Mutex::new(()),
            outbox_error: Mutex::new(None),
            told: Mutex::new(HashSet::new()),
            room_since: Mutex::new(BTreeMap::new()),
            room_error: Mutex::new(None),
            reads: Mutex::new(BTreeMap::new()),
            read_logged: Mutex::new(None),
            node,
        });
        Ok(a)
    }

    /// Read the settings file again if it changed. A file that can't be read keeps the last good kinds, and the
    /// problem in the status. No file means no kinds.
    pub async fn reload(&self) {
        let read = match std::fs::read_to_string(&self.paths.settings) {
            Ok(t) => Some(t),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                *self.settings_problem.lock().await = Some(format!("{}: {e}", self.paths.settings.display()));
                *self.seen.lock().await = None;
                return;
            }
        };
        let mut seen = self.seen.lock().await;
        if seen.as_ref() == Some(&read) {
            return;
        }
        match settings::parse(read.as_deref().unwrap_or("")) {
            Ok(s) => {
                tracing::info!(kinds = s.kinds.len(), "read the settings");
                *self.file_kinds.lock().unwrap_or_else(|e| e.into_inner()) = s.kinds.keys().cloned().collect();
                let s = turns::merge(s, &self.engine.lock().await.state.turns);
                *self.settings.lock().await = s;
                *self.settings_problem.lock().await = None;
            }
            Err(e) => {
                tracing::warn!("the settings file has problems; keeping the last good kinds:\n{e}");
                *self.settings_problem.lock().await =
                    Some(format!("{}: {}", self.paths.settings.display(), e.replace('\n', "; ")));
            }
        }
        *seen = Some(read);
    }

    async fn save(&self, engine: &mut Engine) {
        engine.state.updated_at = Some(Timestamp::now());
        match serde_json::to_vec_pretty(&engine.state) {
            Ok(bytes) => {
                // The last good state stays beside it, for a state file a disk fault leaves unreadable.
                let (file, backup) = (self.paths.state_file(), self.paths.state_file().with_extension("json.bak"));
                if file.exists() {
                    let _ = std::fs::copy(&file, &backup);
                }
                if let Err(e) = write_atomic(&file, &bytes) {
                    tracing::error!("saving {}: {e}", self.paths.state_file().display());
                }
            }
            Err(e) => tracing::error!("serialising the state: {e}"),
        }
    }

    /// After a change: save, wake waiting callers, and tell whoever needs telling.
    async fn changed(self: &Arc<Self>, engine: &mut Engine, changes: Vec<Change>) {
        self.save(engine).await;
        self.version.send_modify(|v| *v += 1);
        if changes.is_empty() {
            return;
        }
        let settings = self.settings.lock().await.clone();
        let mut queued = false;
        for c in &changes {
            self.log(c);
            let epoch = engine.state.epoch.clone();
            if let Some(e) = self.event_for(&epoch, c) {
                engine.state.outbox.push_back(e);
                queued = true;
            }
            if let Some(e) = self.expired_event(&epoch, c, &settings) {
                engine.state.outbox.push_back(e);
                queued = true;
            }
        }
        if queued {
            // Saved before it's sent: the event survives a restart or an unlinked node.
            self.save(engine).await;
            let me = self.clone();
            tokio::spawn(async move { me.flush().await });
        }
        for c in changes {
            let me = self.clone();
            tokio::spawn(async move { me.tell_holder(&c).await });
        }
        let readings = self.readings_now(engine, &settings);
        self.node.readings(readings);
    }

    /// Send the outbox in order, removing each event the control plane takes. Stops at the first that fails (not
    /// linked, refused by the policy) and tries again next round; an event the node calls malformed is dropped, as a
    /// retry can't fix it. The dedupe keys make a repeat harmless.
    pub async fn flush(&self) {
        let _one = self.flushing.lock().await;
        loop {
            let Some(e) = self.engine.lock().await.state.outbox.front().cloned() else { return };
            let result = self.node.publish(e.clone()).await;
            let mut engine = self.engine.lock().await;
            match result {
                Ok(()) => {}
                Err(err) if err.code == fleetlayer_protocol::rpc::code::INVALID_PARAMS => {
                    tracing::error!(event = ?e.dedupe_key, "the node won't take this lease event; dropping it: {}", err.message);
                }
                Err(err) => {
                    let mut last = self.outbox_error.lock().await;
                    if last.as_deref() != Some(err.message.as_str()) {
                        tracing::warn!(event = ?e.dedupe_key, "publishing a lease event (kept, tried again each round): {}", err.message);
                    }
                    *last = Some(err.message);
                    return;
                }
            }
            if engine.state.outbox.front().is_some_and(|f| f.dedupe_key == e.dedupe_key) {
                engine.state.outbox.pop_front();
            }
            *self.outbox_error.lock().await = None;
            self.save(&mut engine).await;
        }
    }

    fn log(&self, c: &Change) {
        let line = match c {
            Change::Started { lease, .. } => json!({"at": Timestamp::now(), "change": "started", "lease": lease}),
            Change::Ended { ended, .. } => json!({"at": Timestamp::now(), "change": "ended", "lease": ended}),
        };
        let path = self.paths.log();
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > LOG_MAX)
            && let Ok(text) = std::fs::read_to_string(&path)
        {
            let keep = &text[text.len() / 2..];
            let keep = keep.split_once('\n').map(|(_, rest)| rest).unwrap_or("");
            let _ = write_atomic(&path, keep.as_bytes());
        }
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            let _ = writeln!(f, "{line}");
        }
    }

    /// The event a change publishes on its kind's channel, if the kind has one. A lease that never started has no
    /// ended event: there was nothing to undo.
    fn event_for(&self, epoch: &str, c: &Change) -> Option<Event> {
        // The channel the lease got when it started: a kind removed or changed since still ends with an event.
        Some(match c {
            Change::Started { lease, first_of_key, .. } => Event {
                channel: lease.events.clone()?,
                kind: "lease.started".into(),
                subject: Some(lease.kind.clone()),
                at: Timestamp::now(),
                dedupe_key: Some(format!("lease:{}:{epoch}:{}:started", self.me, lease.id)),
                // Without what it claims or why (sc-10318): the channel's subscribers may be another person's agents.
                // The service that applies it reads that with `lease list` or `lease show`, as the kind's applier.
                summary: format!("{} lease #{} started for {}", lease.kind, lease.id, lease.holder),
                body: json!({"lease": public(&json!(lease)), "seq": 1, "firstOfKey": first_of_key, "authority": self.me}),
            },
            Change::Ended { ended, was_held, last_of_key } => {
                if !was_held {
                    return None;
                }
                Event {
                    channel: ended.lease.events.clone()?,
                    kind: "lease.ended".into(),
                    subject: Some(ended.lease.kind.clone()),
                    at: Timestamp::now(),
                    dedupe_key: Some(format!("lease:{}:{epoch}:{}:ended", self.me, ended.lease.id)),
                    summary: format!(
                        "{} lease #{} of {} ended: {}",
                        ended.lease.kind,
                        ended.lease.id,
                        ended.lease.holder,
                        ended.why.words()
                    ),
                    body: json!({"lease": public(&json!(ended)), "seq": 2, "lastOfKey": last_of_key, "authority": self.me}),
                }
            }
        })
    }

    /// A held lease that ran into its TTL, as a `lease.expired` event on its kind's signals channel (`capacity`, or
    /// the kind's `signals`; `capacity` for a kind removed since): whoever watches capacity hears that work outlived
    /// its lease. Its holder is told as well (`tell_holder`); the node's health isn't touched, since nothing is wrong
    /// with the authority.
    fn expired_event(&self, epoch: &str, c: &Change, settings: &Settings) -> Option<Event> {
        let Change::Ended { ended, was_held: true, .. } = c else { return None };
        if ended.why != EndReason::Expired {
            return None;
        }
        let lease = &ended.lease;
        let held = lease.started_at.map(|s| ended.ended_at.duration_since(s).as_secs().max(0)).unwrap_or(0);
        Some(Event {
            channel: settings.kinds.get(&lease.kind).map_or_else(|| "capacity".to_string(), |k| k.signals.clone()),
            kind: "lease.expired".into(),
            subject: Some(lease.kind.clone()),
            at: Timestamp::now(),
            dedupe_key: Some(format!("lease:{}:{epoch}:{}:expired", self.me, lease.id)),
            summary: format!(
                "{} lease #{} of {} ran into its TTL of {} without being released",
                lease.kind,
                lease.id,
                lease.holder,
                crate::engine::words(SignedDuration::from_secs(lease.ttl_secs)),
            ),
            body: json!({"lease": public(&json!(ended)), "ttlSecs": lease.ttl_secs, "heldSecs": held, "authority": self.me}),
        })
    }

    async fn tell_holder(&self, c: &Change) {
        let (lease, text) = match c {
            // A caller waiting on the call hears it there.
            Change::Started { lease, in_call: false, .. } if lease.attached == 0 => (lease, started_text(lease)),
            Change::Ended { ended, .. } if ended.why == EndReason::Expired && ended.lease.attached == 0 => {
                (&ended.lease, expired_text(ended))
            }
            Change::Ended { ended, .. }
                if !matches!(ended.why, EndReason::Released | EndReason::Cancelled) && ended.lease.attached == 0 =>
            {
                let detail = ended.detail.as_deref().map(|d| format!(" ({d})")).unwrap_or_default();
                (
                    &ended.lease,
                    format!(
                        "Your {} lease #{} ({}) has ended: {}{detail}.",
                        ended.lease.kind,
                        ended.lease.id,
                        ended.lease.reason,
                        ended.why.words()
                    ),
                )
            }
            _ => return,
        };
        if lease.tie != Tie::Session {
            return;
        }
        if let Err(e) = self.node.send(&lease.holder, &text).await {
            tracing::info!(lease = lease.id, to = %lease.holder, "telling the holder: {}", e.message);
        }
    }

    /// Each kind with `admit`: the machine it looked at, and room or why not. Asks for the readings only when a kind
    /// needs them; readings that can't be read leave room unknown for every such kind.
    async fn room(&self, settings: &Settings) -> BTreeMap<String, (String, Result<(), NoRoom>)> {
        let kinds: Vec<&settings::Kind> = settings.kinds.values().filter(|k| k.admit.is_some()).collect();
        if kinds.is_empty() {
            *self.room_error.lock().await = None;
            return BTreeMap::new();
        }
        let now = Timestamp::now();
        let machine = |k: &settings::Kind| k.admit.as_ref().map(|a| a.machine.clone()).unwrap_or_default();
        match self.node.latest(&[crate::admit::CAPACITY_KIND, crate::admit::PRESENCE_KIND]).await {
            Ok(readings) => {
                *self.room_error.lock().await = None;
                kinds
                    .iter()
                    .map(|k| {
                        let a = k.admit.as_ref().expect("filtered on admit");
                        (k.name.clone(), (machine(k), crate::admit::room(a, &readings, now)))
                    })
                    .collect()
            }
            Err(e) => {
                let hint = if e.code == fleetlayer_protocol::rpc::code::REFUSED {
                    " (give the leases plugin the reading.subscribe grant)"
                } else {
                    ""
                };
                let why = format!("can't read machines' capacity: {}{hint}", e.message);
                let mut err = self.room_error.lock().await;
                let since = err.as_ref().map_or(now, |(t, _)| *t);
                *err = Some((since, why.clone()));
                kinds.iter().map(|k| (k.name.clone(), (machine(k), Err(NoRoom::Unknown(why.clone()))))).collect()
            }
        }
    }

    /// The messages to send this round: each session holder of a kind whose machine is short of room, once per lease
    /// until room has held for [`ROOM_SETTLED`]. Room that's unknown (a reading missing or late) tells nobody.
    async fn holders_to_tell(
        &self,
        engine: &Engine,
        verdicts: &BTreeMap<String, (String, Result<(), NoRoom>)>,
    ) -> Vec<(String, String)> {
        let now = Timestamp::now();
        let mut told = self.told.lock().await;
        let mut since = self.room_since.lock().await;
        told.retain(|id| engine.state.leases.contains_key(id));
        since.retain(|k, _| verdicts.contains_key(k));
        let mut out = vec![];
        for (kind, (_, verdict)) in verdicts {
            match verdict {
                Ok(()) => {
                    let from = *since.entry(kind.clone()).or_insert(now);
                    if from + ROOM_SETTLED <= now {
                        told.retain(|id| engine.state.leases.get(id).is_none_or(|l| &l.kind != kind));
                    }
                }
                Err(NoRoom::Unknown(_)) => {
                    since.remove(kind);
                }
                Err(NoRoom::Short(why)) => {
                    since.remove(kind);
                    for l in engine.state.leases.values() {
                        if &l.kind == kind && l.phase == Phase::Held && l.tie == Tie::Session && told.insert(l.id) {
                            out.push((
                                l.holder.clone(),
                                format!(
                                    "No room for more {kind} work now: {why}. Finish what you're running under lease \
                                     #{id}, then release it (`fleetlayer lease release {id}`); don't start more there \
                                     until it has room again.",
                                    id = l.id
                                ),
                            ));
                        }
                    }
                }
            }
        }
        out
    }

    /// Each kind with an `alert`: when its real waits pass it (waits behind a resting holder don't count), one
    /// `lease.slow` event on the `capacity` channel with the numbers, then `lease.ok` once they're back under it.
    async fn alerts(self: &Arc<Self>, engine: &mut Engine, settings: &Settings) {
        let now = Timestamp::now();
        let mut queued = false;
        for k in settings.kinds.values() {
            let Some(a) = &k.alert else {
                engine.state.alerted.remove(&k.name);
                continue;
            };
            let waits = engine.real_waits(&k.name, now - a.within, a.wait, now);
            let slow = waits.len() >= a.count as usize;
            let was = engine.state.alerted.contains(&k.name);
            if slow == was {
                continue;
            }
            let waiting =
                engine.state.leases.values().filter(|l| l.kind == k.name && l.phase == Phase::Waiting).count();
            let idle = engine.held_idle_secs(&k.name, now - a.within, now);
            let who: Vec<&str> = {
                let mut w: Vec<&str> = waits.iter().map(|(h, _)| h.as_str()).collect();
                w.sort_unstable();
                w.dedup();
                w
            };
            // Held for a whole session rather than a command: on a busy kind, `lease run` gives the slot back as soon
            // as the build ends.
            let session_holds: Vec<String> = engine
                .state
                .leases
                .values()
                .filter(|l| l.kind == k.name && l.phase == Phase::Held && matches!(l.tie, crate::engine::Tie::Session))
                .map(|l| format!("#{} {}", l.id, l.holder))
                .collect();
            let (kind, summary) = if slow {
                engine.state.alerted.insert(k.name.clone());
                let longest = waits.iter().map(|(_, s)| *s).max().unwrap_or(0);
                let held_by = if session_holds.is_empty() {
                    String::new()
                } else {
                    format!(
                        "; held for a whole session by {} (lease run frees it when the command ends)",
                        session_holds.join(", ")
                    )
                };
                (
                    "lease.slow",
                    format!(
                        "{}: {} waits of {}+ minutes in the last {} (longest {} min, {} in line now); held-but-idle {} min{held_by}",
                        k.name,
                        waits.len(),
                        a.wait.as_secs() / 60,
                        crate::engine::words(a.within),
                        longest / 60,
                        waiting,
                        idle / 60
                    ),
                )
            } else {
                engine.state.alerted.remove(&k.name);
                ("lease.ok", format!("{}: waits are back under its alert", k.name))
            };
            engine.state.outbox.push_back(Event {
                channel: "capacity".into(),
                kind: kind.into(),
                subject: Some(k.name.clone()),
                at: now,
                dedupe_key: Some(format!(
                    "lease:{}:{}:{}:{kind}:{}",
                    self.me,
                    engine.state.epoch,
                    k.name,
                    now.as_second()
                )),
                summary,
                body: json!({
                    "kind": k.name,
                    "waits": waits.iter().map(|(h, s)| json!({"holder": h, "secs": s})).collect::<Vec<_>>(),
                    "waiting": waiting,
                    "waited": who,
                    "heldIdleSecs": idle,
                    "sessionHolds": session_holds,
                    "alert": {"waitSecs": a.wait.as_secs(), "count": a.count, "withinSecs": a.within.as_secs()},
                    "slots": k.slots,
                    "authority": self.me,
                }),
            });
            queued = true;
        }
        if queued {
            self.save(engine).await;
            let me = self.clone();
            tokio::spawn(async move { me.flush().await });
        }
    }

    /// Each kind with `alert_wait_after` or `idle_after`: `lease.queue` when someone has waited that long for a slot
    /// and again when no one has, `lease.idle` when it has had nobody that long and again when someone comes. One event
    /// each way, never repeated; the state is saved with the leases.
    async fn signals(self: &Arc<Self>, engine: &mut Engine, settings: &Settings) {
        let now = Timestamp::now();
        let mut queued = false;
        start_down(engine, settings, now);
        engine.note_room(settings, now);
        for k in settings.kinds.values() {
            let of = |p: Phase| engine.state.leases.values().filter(move |l| l.kind == k.name && l.phase == p);
            let waiting = of(Phase::Waiting).count();
            let oldest = of(Phase::Waiting).map(|l| l.requested_at).min();
            let down = engine.state.down.contains_key(&k.name);
            let busy = of(Phase::Held).count() + waiting + of(Phase::Asking).count() > 0;
            let mut out = vec![];
            // A pool's member that's down is started by its lease.queue (`Engine::wake_rule`): the lowest down first,
            // after overflow_after with every member that's up full, or ROOM_HOLD when they all refuse for room. Its
            // own alert_wait_after doesn't apply then.
            let wake = engine.wake_rule(settings, &k.name, now);
            // Asked for by name while it's down (not as a pool's place): its own alert_wait_after counts from that
            // request, whatever the pool's other members are doing, so whatever starts the box hears someone wants
            // this one (sc-9071). A request like that is refused unless the kind has alert_wait_after.
            let by_name = of(Phase::Waiting).filter(|l| l.pool.is_none()).map(|l| l.requested_at).min();
            let (rule, oldest) = match (wake, k.alert_wait_after, by_name) {
                // Whichever trips: the by-name request's wait, or the pool's overflow.
                (Some(_), Some(a), Some(o)) if now.duration_since(o) >= a => (Some((a, true)), Some(o)),
                (Some((after, ready)), ..) => (Some((after, ready)), oldest),
                (None, a, _) => (a.map(|a| (a, true)), oldest),
            };
            match rule {
                None => drop(engine.state.queue_alerted.remove(&k.name)),
                Some((after, ready)) => {
                    let waited = oldest.map(|o| now.duration_since(o)).unwrap_or(SignedDuration::ZERO);
                    // A margin, so a pool running right at its threshold doesn't flap (agents-build-4 tripped and
                    // cleared about every minute, 5 Dec 2026): once tripped, it clears only when the oldest wait is
                    // under half the threshold and the last event is QUEUE_HOLD old; once cleared, it trips again
                    // only QUEUE_HOLD after the clear (a down pool member whose pool frees and fills cleared and
                    // tripped a minute apart, 5 Dec 2026).
                    let was = engine.state.queue_alerted.contains(&k.name);
                    let held = engine
                        .state
                        .queue_alerted_at
                        .get(&k.name)
                        .is_none_or(|at| now.duration_since(*at) >= QUEUE_HOLD);
                    let tripped =
                        if was { !(held && (!ready || waited < after / 2)) } else { held && ready && waited >= after };
                    // Still waiting long after it said so: once more every REMIND, in case that event was missed.
                    let remind = tripped
                        && engine.state.queue_alerted.contains(&k.name)
                        && engine
                            .state
                            .queue_alerted_at
                            .get(&k.name)
                            .is_none_or(|at| now.duration_since(*at) >= QUEUE_REMIND.max(after));
                    if remind || tripped != engine.state.queue_alerted.contains(&k.name) {
                        let summary = if tripped {
                            engine.state.queue_alerted.insert(k.name.clone());
                            engine.state.queue_alerted_at.insert(k.name.clone(), now);
                            format!(
                                "{}: {waiting} waiting for a slot, the first for {} min",
                                k.name,
                                waited.as_secs() / 60
                            )
                        } else {
                            engine.state.queue_alerted.remove(&k.name);
                            engine.state.queue_alerted_at.insert(k.name.clone(), now);
                            format!("{}: no one has waited {} for a slot now", k.name, crate::engine::words(after))
                        };
                        let summary = if remind { format!("{summary} (still)") } else { summary };
                        out.push((
                            "lease.queue",
                            tripped,
                            summary,
                            json!({
                                "waiting": waiting,
                                "oldestWaitSecs": waited.as_secs(),
                                "since": oldest,
                                "alertWaitAfterSecs": after.as_secs(),
                                "down": down,
                                "reminder": remind,
                            }),
                        ));
                    }
                }
            }
            match k.idle_after {
                None => {
                    engine.state.idled.remove(&k.name);
                    engine.state.busy_at.remove(&k.name);
                }
                Some(after) => {
                    // A kind seen for the first time counts from now: idle time starts when the authority does.
                    // A kind marked down isn't idle (nobody can use it, so there's nothing to pause): its clock
                    // starts again when it's marked up, and nothing trips or clears while it's down.
                    let last = *engine.state.busy_at.entry(k.name.clone()).or_insert(now);
                    let last = if busy || down { now } else { last };
                    engine.state.busy_at.insert(k.name.clone(), last);
                    let idle_for = now.duration_since(last);
                    let tripped = !busy && idle_for >= after;
                    if !down && tripped != engine.state.idled.contains(&k.name) {
                        let summary = if tripped {
                            engine.state.idled.insert(k.name.clone());
                            format!(
                                "{}: no one has held or waited for a slot for {} min",
                                k.name,
                                idle_for.as_secs() / 60
                            )
                        } else {
                            engine.state.idled.remove(&k.name);
                            format!("{}: in use again ({waiting} waiting)", k.name)
                        };
                        out.push((
                            "lease.idle",
                            tripped,
                            summary,
                            json!({
                                "since": if tripped { Some(last) } else { None },
                                "idleSecs": if tripped { idle_for.as_secs() } else { 0 },
                                "waiting": waiting,
                                "idleAfterSecs": after.as_secs(),
                            }),
                        ));
                    }
                }
            }
            for (kind, tripped, summary, extra) in out {
                let state = if tripped { "tripped" } else { "cleared" };
                // A tripped queue is trouble: someone is waiting for a box nobody has started. Marked, the control
                // plane takes it to the fleet's trouble fallback when nobody subscribes to the kind (sc-9602), and its
                // all-clear after it. An idle box is no trouble.
                let severity = if tripped && kind == "lease.queue" { "warning" } else { "info" };
                let mut body = json!({"kind": k.name, "state": state, "slots": k.slots, "authority": self.me,
                    "severity": severity});
                if let (Some(b), Some(x)) = (body.as_object_mut(), extra.as_object()) {
                    b.extend(x.clone());
                }
                engine.state.outbox.push_back(Event {
                    channel: k.signals.clone(),
                    kind: kind.into(),
                    subject: Some(k.name.clone()),
                    at: now,
                    dedupe_key: Some(format!(
                        "lease:{}:{}:{}:{kind}:{state}:{}",
                        self.me,
                        engine.state.epoch,
                        k.name,
                        now.as_second()
                    )),
                    summary,
                    body,
                });
                queued = true;
            }
        }
        if queued {
            self.save(engine).await;
            let me = self.clone();
            tokio::spawn(async move { me.flush().await });
        }
    }

    /// One reading per kind: how many hold, wait and ask, and since when; each lease, and the last day's that ended.
    fn readings_now(&self, engine: &Engine, settings: &Settings) -> Vec<Reading> {
        let file_kinds = self.file_kinds.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let now = Timestamp::now();
        // One per pool: its members by tier, each one's slots, holders, waiting and whether it's down.
        let pools = settings.pools.values().map(|p| {
            let members: Vec<Value> = p
                .members
                .iter()
                .map(|m| {
                    let of = |ph: Phase| {
                        engine.state.leases.values().filter(|l| l.kind == m.kind && l.phase == ph).count()
                    };
                    json!({"kind": m.kind, "tier": m.tier, "slots": settings.kinds.get(&m.kind).and_then(|k| k.slots),
                           "held": of(Phase::Held), "waiting": of(Phase::Waiting),
                           "down": engine.state.down.get(&m.kind)})
                })
                .collect();
            // Requests waiting for the pool (each has a place in several members' lines).
            let waiting: HashSet<(&str, Timestamp)> = engine
                .state
                .leases
                .values()
                .filter(|l| l.pool.as_deref() == Some(p.name.as_str()) && l.phase == Phase::Waiting)
                .map(|l| (l.holder.as_str(), l.requested_at))
                .collect();
            Reading {
                kind: "lease.pool".into(),
                key: p.name.clone(),
                at: now,
                node: None,
                data: json!({"members": members, "waiting": waiting.len(), "overflowAfterSecs": p.overflow_after.as_secs(),
                             "description": p.description}),
            }
        });
        let pools: Vec<Reading> = pools.collect();
        let mut kinds: Vec<Reading> = settings
            .kinds
            .values()
            .map(|k| {
                let of = |p: Phase| engine.state.leases.values().filter(move |l| l.kind == k.name && l.phase == p);
                let oldest = |p: Phase| of(p).map(|l| l.started_at.unwrap_or(l.requested_at)).min();
                let holders: Vec<Value> = of(Phase::Held)
                    .take(10)
                    .map(|l| json!({"id": l.id, "holder": l.holder, "since": l.started_at}))
                    .collect();
                // Every lease of the kind for the dashboard's Leases page (sc-10266): held, then waiting in turn, then
                // asking; and the ones that ended in the last day, newest first. Capped, so one busy kind can't make
                // the reading huge. Never what a lease claims or why, nor how it ended (sc-10318): whoever may read this
                // node reads the reading, another person included; the page asks `list` as its viewer for those (sc-10266).
                let row = |l: &crate::engine::Lease| {
                    json!({"id": l.id, "phase": l.phase, "holder": l.holder,
                           "requestedAt": l.requested_at, "startedAt": l.started_at,
                           "expiresAt": l.expires_at, "priority": l.priority,
                           // The approval request an asking lease waits on: its ID only, for the page's link.
                           "approval": l.approval,
                           // When the service that applies the claim reported it in place (sc-10264).
                           "appliedAt": l.applied_at})
                };
                let mut live: Vec<Value> = of(Phase::Held).map(row).collect();
                live.extend(engine.waiting(&k.name).into_iter().map(row));
                live.extend(of(Phase::Asking).map(row));
                live.truncate(LISTED);
                let day = now - SignedDuration::from_hours(24);
                let ended: Vec<Value> = engine
                    .state
                    .ended
                    .iter()
                    .rev()
                    .filter(|e| e.lease.kind == k.name && e.ended_at >= day)
                    .take(LISTED)
                    .map(|e| {
                        let mut r = row(&e.lease);
                        r["endedAt"] = json!(e.ended_at);
                        r["why"] = json!(e.why);
                        r["whyWords"] = json!(e.why.words());
                        r["by"] = json!(e.by);
                        r
                    })
                    .collect();
                Reading {
                    kind: "lease.kind".into(),
                    key: k.name.clone(),
                    at: now,
                    node: None,
                    data: json!({
                        // The plugin's name on its node: where the dashboard sends a person's call (sc-10266).
                        "plugin": self.me.strip_prefix("plugin:").and_then(|m| m.rsplit_once('@')).map(|(n, _)| n),
                        "slots": k.slots,
                        "description": k.description,
                        "approval": k.approval,
                        // A service applies this kind's claims (its `applier`): the page says whether each is in place.
                        "applier": !k.applier.is_empty(),
                        "leases": live,
                        "ended": ended,
                        "held": of(Phase::Held).count(),
                        "waiting": of(Phase::Waiting).count(),
                        "asking": of(Phase::Asking).count(),
                        "oldestHeldSince": oldest(Phase::Held),
                        "oldestWaitingSince": of(Phase::Waiting).map(|l| l.requested_at).min(),
                        "holders": holders,
                        "room": k.admit.as_ref().map(|_| engine.no_room.get(&k.name).cloned()),
                        "waits": {
                            "hour": engine.wait_stats(&k.name, now - SignedDuration::from_hours(1), now),
                            "day": engine.wait_stats(&k.name, now - SignedDuration::from_hours(24), now),
                            "blockedNow": of(Phase::Waiting).filter(|l| l.bound).count(),
                            // Waits more room would have saved: not the ones behind a holder that sat idle.
                            "realHour": engine.real_waits(&k.name, now - SignedDuration::from_hours(1), SignedDuration::ZERO, now).len(),
                        },
                        // Held while the holder's session rested: room nobody used, which more slots wouldn't fix.
                        "heldIdle": {
                            "now": of(Phase::Held).filter(|l| l.resting_since.is_some()).count(),
                            "hourSecs": engine.held_idle_secs(&k.name, now - SignedDuration::from_hours(1), now),
                            "daySecs": engine.held_idle_secs(&k.name, now - SignedDuration::from_hours(24), now),
                        },
                        "alerting": engine.state.alerted.contains(&k.name),
                        "queueAlert": k.alert_wait_after.map(|_| engine.state.queue_alerted.contains(&k.name)),
                        // Since when nobody has held, waited for or asked for a slot (kinds with idle_after).
                        "idleSince": k.idle_after.and_then(|_| {
                            let busy = engine.state.leases.values().any(|l| l.kind == k.name);
                            if busy { None } else { engine.state.busy_at.get(&k.name) }
                        }),
                        "idle": k.idle_after.map(|_| engine.state.idled.contains(&k.name)),
                        "extraCapacity": k.extra_capacity,
                        "down": engine.state.down.get(&k.name),
                        "pools": settings.pools.values().filter_map(|p| settings.tier_in(&p.name, &k.name).map(|t| json!({"pool": p.name, "tier": t}))).collect::<Vec<_>>(),
                        "machine": k.admit.as_ref().map(|a| a.machine.clone()),
                        // A machine's turns (sc-11020): the dashboard offers to stop them where it offered them.
                        "turns": engine.state.turns.contains_key(&k.name) && !file_kinds.contains(&k.name),
                    }),
                }
            })
            .collect();
        kinds.extend(pools);
        kinds
    }

    /// One round: settings, the fleet, every time-based check, approvals, readings and the status.
    pub async fn round(self: &Arc<Self>) {
        self.reload().await;
        let fleet = match self.node.fleet().await {
            Ok(v) => {
                *self.fleet_ok_at.lock().await = Some(Timestamp::now());
                *self.fleet_error.lock().await = None;
                Some(parse_fleet(&v))
            }
            Err(e) => {
                let mut err = self.fleet_error.lock().await;
                if err.is_none() {
                    tracing::warn!("can't read the fleet, so session holders can't be checked: {}", e.message);
                    *err = Some((Timestamp::now(), e.message));
                }
                None
            }
        };
        let settings = self.settings.lock().await.clone();
        let verdicts = self.room(&settings).await;
        let (tell, asking): (Vec<(String, String)>, Vec<u64>) = {
            let mut engine = self.engine.lock().await;
            engine.set_room(
                verdicts
                    .iter()
                    .map(|(k, (m, v))| (k.clone(), (m.clone(), v.as_ref().err().map(|n| n.words().to_string()))))
                    .collect(),
            );
            let tell = self.holders_to_tell(&engine, &verdicts).await;
            self.nodes_back(&mut engine, &settings, fleet.as_ref(), Timestamp::now()).await;
            let changes = engine.tick(&settings, fleet.as_ref(), Timestamp::now());
            self.changed(&mut engine, changes).await;
            self.alerts(&mut engine, &settings).await;
            self.signals(&mut engine, &settings).await;
            let readings = self.readings_now(&engine, &settings);
            self.node.readings(readings);
            (tell, engine.state.leases.values().filter(|l| l.phase == Phase::Asking).map(|l| l.id).collect())
        };
        // Sent with no lock held: a slow node mustn't hold up acquires and releases.
        for (holder, text) in tell {
            if let Err(e) = self.node.send(&holder, &text).await {
                tracing::info!(to = %holder, "telling a holder its machine is short of room: {}", e.message);
            }
        }
        for id in asking {
            self.ask(id).await;
        }
        self.flush().await;
        *self.last_round.lock().await = Some(Timestamp::now());
        self.report().await;
    }

    /// Ask the access policy about an asking lease's payload, once at a time per lease: `write` on
    /// `service:leases/<kind>/<key>`, as this plugin, with the holder and reason as the justification. The first ask
    /// files the approval request; later ones only look, until the person decides.
    pub async fn ask(self: &Arc<Self>, id: u64) {
        if !self.asking.lock().await.insert(id) {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            me.ask_once(id).await;
            me.asking.lock().await.remove(&id);
        });
    }

    async fn ask_once(self: &Arc<Self>, id: u64) {
        let Some((target, why, filed)) = ({
            let engine = self.engine.lock().await;
            engine.get(id).filter(|l| l.phase == Phase::Asking).map(|l| {
                let target = format!("service:leases/{}/{}", l.kind, l.payload_key.clone().unwrap_or_default());
                let payload = l.payload.as_ref().map(Value::to_string).unwrap_or_default();
                let why = format!("lease #{} for {}: {} — {} {payload}", l.id, l.holder, l.reason, l.kind);
                // Filed once the policy said it waits for the person: later asks only look.
                let filed = l.approval.as_deref().is_some_and(|a| a.contains("waiting for the person"));
                (target, why, filed)
            })
        }) else {
            return;
        };
        // The person must see the whole payload to approve it: one too long to show isn't put to them.
        if why.chars().count() > MAX_WHY {
            let mut engine = self.engine.lock().await;
            let changes = engine.asked(
                id,
                None,
                Some(format!(
                    "its reason and payload are too long to show the person whole (over {MAX_WHY} characters)"
                )),
                Timestamp::now(),
            );
            self.changed(&mut engine, changes).await;
            return;
        }
        let decision = self.node.access(&self.me, &target, &why, filed).await;
        let settings = self.settings.lock().await.clone();
        let mut engine = self.engine.lock().await;
        let now = Timestamp::now();
        let changes = match decision {
            Ok(d) if d.allowed => {
                if filed {
                    // Record the use: the looks before it left no audit entry.
                    let _ = self.node.access(&self.me, &target, &why, false).await;
                }
                engine.approved(&settings, id, now)
            }
            Ok(d) => match decided(&d) {
                Decided::Pending(request) => {
                    engine.asked(id, Some(format!("waiting for the person to approve request {request}")), None, now)
                }
                // The request it waited on is gone (it expired unanswered): file a new one next round.
                Decided::NotAsked => engine.asked(id, Some("asking the access policy again".into()), None, now),
                Decided::Refused => engine.asked(id, None, Some(d.reason), now),
            },
            Err(e) => {
                // Can't ask now (not linked, access.check not granted): it keeps asking, and says why. The control
                // plane's refusals come back as answers, above.
                tracing::warn!(lease = id, "asking the access policy: {}", e.message);
                engine.asked(id, Some(format!("can't ask the access policy now: {}", e.message)), None, now)
            }
        };
        self.changed(&mut engine, changes).await;
    }

    async fn report(&self) {
        let now = Timestamp::now();
        let settings = self.settings.lock().await.clone();
        let engine = self.engine.lock().await;
        let mut problems = vec![];
        if let Some(p) = self.settings_problem.lock().await.clone() {
            problems.push(p);
        }
        if let Some((since, e)) = self.room_error.lock().await.clone()
            && since + ROOM_PROBLEM_AFTER <= now
        {
            problems.push(format!("{e}, since {}: kinds that admit by headroom start nothing", short(since)));
        }
        for (kind, queue, since, holders) in engine.stuck(&settings, now) {
            // A queue that waits for its machine to have room does what it's set up to do (the laptop while the
            // person works on it); the capacity plugin reports a machine that stays short of room.
            if engine.no_room.contains_key(&kind) || engine.state.down.contains_key(&kind) {
                continue;
            }
            problems.push(format!(
                "the {queue} queue is stuck: its first in line has waited, with no slot changing hands, since {} ({})",
                short(since),
                if holders.is_empty() { "nobody holds a slot".to_string() } else { holders.join("; ") }
            ));
        }
        if let Some(first) = engine.state.outbox.front()
            && first.at + OUTBOX_PROBLEM_AFTER <= now
        {
            problems.push(format!(
                "{} lease event(s) haven't reached the control plane since {} ({}), so the services acting on them \
                 don't know",
                engine.state.outbox.len(),
                short(first.at),
                self.outbox_error.lock().await.clone().unwrap_or_else(|| "not sent yet".into())
            ));
        }
        if let Some((since, e)) = self.fleet_error.lock().await.clone()
            && since + FLEET_PROBLEM_AFTER <= now
        {
            problems.push(format!(
                "can't read the fleet since {}, so leases can't end with their sessions: {e}",
                short(since)
            ));
        }
        let problem = (!problems.is_empty()).then(|| problems.join("; "));
        let detail = json!({
            "kinds": settings.kinds.len(),
            "held": engine.state.leases.values().filter(|l| l.phase == Phase::Held).count(),
            "waiting": engine.state.leases.values().filter(|l| l.phase == Phase::Waiting).count(),
            "asking": engine.state.leases.values().filter(|l| l.phase == Phase::Asking).count(),
            "outbox": engine.state.outbox.len(),
            "lastRound": now,
            "fleetReadAt": *self.fleet_ok_at.lock().await,
        });
        drop(engine);
        let mut reported = self.reported.lock().await;
        let due = match &*reported {
            Some((p, at)) => *p != problem || now.duration_since(*at).as_secs() >= 55,
            None => true,
        };
        if due {
            self.node.status(problem.clone(), detail);
            *reported = Some((problem, now));
        }
    }

    /// Report a stuck loop: called from a separate task when no round finished for three minutes.
    pub fn stuck(&self, since: Timestamp) {
        self.node.status(Some(format!("its loop is stuck since {}", short(since))), json!({}));
    }

    // ------------------------------------------------------------ requests from the socket

    pub async fn serve(self: Arc<Self>, listener: tokio::net::UnixListener) {
        loop {
            let Ok((stream, _)) = listener.accept().await else { continue };
            let me = self.clone();
            tokio::spawn(async move { me.connection(stream).await });
        }
    }

    async fn connection(self: Arc<Self>, stream: UnixStream) {
        let (r, mut w) = stream.into_split();
        let mut r = BufReader::new(r);
        let mut line = String::new();
        if r.read_line(&mut line).await.unwrap_or(0) == 0 {
            return;
        }
        // The connection closing ends what it keeps; anything more it sends is ignored.
        let (closed_tx, closed) = watch::channel(false);
        tokio::spawn(async move {
            let mut sink = [0u8; 256];
            while r.read(&mut sink).await.is_ok_and(|n| n > 0) {}
            let _ = closed_tx.send(true);
        });
        let (progress_tx, mut progress_rx) = tokio::sync::mpsc::unbounded_channel::<Progress>();
        let me = self.clone();
        let work = tokio::spawn(async move { me.handle(&line, progress_tx, closed).await });
        tokio::pin!(work);
        let answer = loop {
            tokio::select! {
                Some((p, leases)) = progress_rx.recv() => {
                    let l = json!({"progress": p, "leases": leases}).to_string() + "\n";
                    if w.write_all(l.as_bytes()).await.is_err() {
                        // Still let the work notice the close and clean up.
                    }
                }
                res = &mut work => break res.unwrap_or_else(|e| Err(format!("internal error: {e}"))),
            }
        };
        let l = match answer {
            Ok(v) => json!({"result": v}),
            Err(e) => json!({"error": e}),
        };
        let _ = w.write_all((l.to_string() + "\n").as_bytes()).await;
    }

    async fn handle(
        self: Arc<Self>,
        line: &str,
        progress: tokio::sync::mpsc::UnboundedSender<Progress>,
        closed: watch::Receiver<bool>,
    ) -> Result<Value, String> {
        #[derive(Deserialize)]
        struct Req {
            op: String,
            caller: Option<String>,
            #[serde(default)]
            args: Value,
        }
        let req: Req = serde_json::from_str(line).map_err(|e| format!("unreadable request: {e}"))?;
        let id = || req.args["id"].as_u64().ok_or_else(|| "give the lease's id".to_string());
        match req.op.as_str() {
            "acquire" => {
                let caller = req.caller.clone().ok_or("acquire needs a caller")?;
                self.acquire(&caller, &req.args, progress, closed).await
            }
            "release" => {
                let id = id()?;
                let settings = self.settings.lock().await.clone();
                let mut engine = self.engine.lock().await;
                let changes = engine.release(&settings, id, req.caller.as_deref(), Timestamp::now())?;
                self.changed(&mut engine, changes).await;
                Ok(json!({"released": id}))
            }
            "list" => {
                let mut v = self.list(req.args["kind"].as_str(), req.args["all"].as_bool().unwrap_or(false)).await;
                self.hide_others(req.caller.as_deref(), &mut v).await;
                Ok(v)
            }
            "show" => {
                let id = id()?;
                let mut v = {
                    let engine = self.engine.lock().await;
                    match (engine.get(id), engine.ended(id)) {
                        (Some(l), _) => json!({"lease": l, "position": engine.position(id)}),
                        (None, Some(e)) => json!({"ended": e}),
                        (None, None) => return Err(format!("no lease #{id}")),
                    }
                };
                self.hide_others(req.caller.as_deref(), &mut v).await;
                Ok(v)
            }
            // Whether a fencing number still holds its lease: `{"current": true}`, or false with why.
            "check" => {
                let id = id()?;
                let fence = req.args["fence"].as_u64().ok_or("give the lease's fencing number")?;
                let engine = self.engine.lock().await;
                Ok(match engine.check(id, fence, Timestamp::now()) {
                    Ok(()) => json!({"current": true, "id": id, "fence": fence}),
                    Err(why) => json!({"current": false, "id": id, "fence": fence, "why": why}),
                })
            }
            "hold" | "wait" => {
                let id = id()?;
                {
                    let engine = self.engine.lock().await;
                    // How an ended lease ended (its detail) only to its own node (sc-10309).
                    let node_of = |who: &str| who.rsplit_once('@').map(|(_, n)| n.to_string());
                    let l = engine.get(id).ok_or_else(|| match (engine.ended(id), &req.caller) {
                        (Some(e), Some(c)) if node_of(c).as_deref() != Some(e.lease.holder_node()) => {
                            format!("lease #{id} has ended")
                        }
                        _ => ended_words(&engine, id),
                    })?;
                    if let Some(c) = &req.caller
                        && c.rsplit_once('@').map(|(_, n)| n) != Some(l.holder_node())
                    {
                        return Err(format!("lease #{id} is {}'s: only its own node may keep it", l.holder));
                    }
                }
                if req.op == "hold" { self.hold(id, closed).await } else { self.wait_for(id, progress, closed).await }
            }
            // The kind's applier: the values it takes for a payload field, and whether it applied a lease.
            "values" => {
                let caller = req.caller.clone().ok_or("values needs a caller")?;
                let kind = req.args["kind"].as_str().ok_or("give the kind")?;
                let field = req.args["field"].as_str().ok_or("give the payload field")?;
                let values: Vec<String> = req.args["values"]
                    .as_array()
                    .ok_or("give the values, a list")?
                    .iter()
                    .map(|v| v.as_str().map(str::to_string).ok_or("each value is a string"))
                    .collect::<Result<_, _>>()?;
                let settings = self.settings.lock().await.clone();
                let mut engine = self.engine.lock().await;
                let changed = engine.accept(&settings, &caller, (kind, field), values, Timestamp::now())?;
                if changed {
                    tracing::info!(kind, field, by = %caller, "values taken: {:?}", engine.state.accepts[kind][field].values);
                    self.changed(&mut engine, vec![]).await;
                }
                Ok(
                    json!({"kind": kind, "field": field, "values": engine.state.accepts[kind][field].values, "changed": changed}),
                )
            }
            "applied" => {
                let caller = req.caller.clone().ok_or("applied needs a caller")?;
                let id = id()?;
                let failure = match (req.args["ok"].as_bool(), req.args["reason"].as_str()) {
                    (Some(true), _) => None,
                    (Some(false), Some(r)) => Some(r),
                    (Some(false), None) => return Err("say why it couldn't be applied (reason)".into()),
                    (None, _) => return Err("say ok: true or false".into()),
                };
                let settings = self.settings.lock().await.clone();
                let mut engine = self.engine.lock().await;
                let changes = engine.applied(&settings, &caller, id, failure, Timestamp::now())?;
                self.changed(&mut engine, changes).await;
                Ok(json!({"id": id, "applied": failure.is_none()}))
            }
            "kind" => {
                let caller = req.caller.clone().ok_or("marking a kind down or up needs a caller")?;
                let kind = req.args["kind"].as_str().ok_or("give the kind")?.to_string();
                let down = req.args["down"].as_bool().ok_or("say down: true or false")?;
                let reason = req.args["reason"].as_str().unwrap_or("").trim().to_string();
                self.set_down(&caller, &kind, down, &reason).await
            }
            "turns" => {
                let caller = req.caller.clone().ok_or("starting or stopping turns needs a caller")?;
                let machine = req.args["machine"].as_str().ok_or("give the machine")?.to_string();
                let on = req.args["on"].as_bool().ok_or("say on: true or false")?;
                self.set_turns(&caller, &machine, on).await
            }
            other => Err(format!("unknown op {other}")),
        }
    }

    async fn acquire(
        self: &Arc<Self>,
        caller: &str,
        args: &Value,
        progress: tokio::sync::mpsc::UnboundedSender<Progress>,
        closed: watch::Receiver<bool>,
    ) -> Result<Value, String> {
        let dur = |k: &str| -> Result<Option<SignedDuration>, String> {
            match args[k].as_str() {
                Some(s) => settings::parse_duration(s).map(Some).map_err(|e| format!("{k}: {e}")),
                None => Ok(None),
            }
        };
        let pid = args["pid"].as_u64().and_then(|p| u32::try_from(p).ok()).filter(|p| *p > 1);
        let tie = match args["tie"].as_str() {
            Some("process") => Some(Tie::Process { pid: pid.ok_or("a process tie needs its pid")? }),
            Some("session") => Some(Tie::Session),
            None => None,
            Some(other) => return Err(format!("tie: session or process, not {other}")),
        };
        let wait = args["wait"].as_bool().unwrap_or(false);
        let alternatives: Vec<String> =
            args["or"].as_array().into_iter().flatten().filter_map(|k| k.as_str().map(str::to_string)).collect();
        let req = Request {
            kind: args["kind"].as_str().unwrap_or("").to_string(),
            payload: args.get("payload").filter(|p| !p.is_null()).cloned(),
            reason: args["reason"].as_str().unwrap_or("").to_string(),
            holder: caller.to_string(),
            tie,
            fallback_pid: pid,
            ttl: dur("ttl")?,
            ttl_max: args["ttlMax"].as_bool().unwrap_or(false),
            idle: dur("idle")?,
            wait,
            request_key: args["requestKey"].as_str().map(str::to_string),
            priority: args["priority"].as_bool().unwrap_or(false),
            pool: None,
        };
        let settings = self.settings.lock().await.clone();
        // A pool, as the kind or one of the --or: a place in each member's line, the first free one that's up
        // starting it, the lowest tier first (`Engine::eligible`). The caller's own kinds come first, in the order
        // given, then the pool's members (sc-9946: this machine's own kind if it's free, else any member).
        let names: Vec<String> = std::iter::once(req.kind.clone()).chain(alternatives).collect();
        let pools: Vec<&settings::Pool> = names.iter().filter_map(|n| settings.pools.get(n)).collect();
        if names.len() > 1 || !pools.is_empty() {
            if let [a, b, ..] = pools.as_slice() {
                return Err(format!("--or takes one pool at most, and {} and {} are both pools", a.name, b.name));
            }
            let mut own: Vec<String> = vec![];
            for n in names.iter().filter(|n| !settings.pools.contains_key(*n)) {
                if !own.contains(n) {
                    own.push(n.clone());
                }
            }
            // Five for a caller's own kinds; a pool's members are the operator's, up to its MAX_POOL.
            if own.len() > 5 {
                return Err("--or: at most five kinds in all (a pool counts as one, whatever its members)".into());
            }
            let mut places: Vec<(String, Option<String>)> = own.iter().map(|k| (k.clone(), None)).collect();
            if let Some(pool) = pools.first() {
                if let Some(k) = own.iter().find(|k| pool.members.iter().any(|m| &m.kind == *k)) {
                    return Err(format!(
                        "{k} is a member of the {} pool: name the pool or the kind, not both",
                        pool.name
                    ));
                }
                let exclude: Vec<&str> =
                    args["exclude"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                // A name that isn't a member is left out of nothing: one list can serve a heavy pool and its light
                // twin.
                let members: Vec<(String, Option<String>)> = pool
                    .members
                    .iter()
                    .filter(|m| !exclude.contains(&m.kind.as_str()))
                    .map(|m| (m.kind.clone(), Some(pool.name.clone())))
                    .collect();
                if members.is_empty() {
                    return Err(format!("every member of the {} pool is left out", pool.name));
                }
                places.extend(members);
            }
            return self.acquire_any(req, places, progress, closed).await;
        }
        let id = {
            let mut engine = self.engine.lock().await;
            let (id, changes) = engine.acquire(&settings, req, Timestamp::now()).map_err(|e| match e {
                Refusal::Busy { .. } => format!("busy: {e}"),
                Refusal::Invalid(s) | Refusal::Down(s) => s,
            })?;
            self.changed(&mut engine, changes).await;
            id
        };
        let phase = self.engine.lock().await.get(id).map(|l| l.phase);
        if phase == Some(Phase::Asking) {
            self.ask(id).await;
        }
        if wait && phase != Some(Phase::Held) {
            return self.wait_for(id, progress, closed).await;
        }
        let engine = self.engine.lock().await;
        let l = engine.get(id).ok_or_else(|| ended_words(&engine, id))?;
        Ok(json!({"lease": l, "position": engine.position(id)}))
    }

    /// Mark a kind down (it starts nothing: its machine is paused) or up again, if the access policy lets the caller
    /// write `service:leases/kind/<kind>`. Held leases run on either way.
    pub(crate) async fn set_down(
        self: &Arc<Self>,
        caller: &str,
        kind: &str,
        down: bool,
        reason: &str,
    ) -> Result<Value, String> {
        let settings = self.settings.lock().await.clone();
        if !settings.kinds.contains_key(kind) {
            return Err(format!("no kind of lease is called '{kind}'"));
        }
        if down && (reason.chars().count() < 4 || reason.chars().count() > 200 || reason.chars().any(char::is_control))
        {
            return Err("give a reason: one line of 4 to 200 characters".into());
        }
        let target = format!("service:leases/kind/{kind}");
        let why = if down { format!("mark {kind} down: {reason}") } else { format!("mark {kind} up") };
        let remote = self.may_write(caller, &target, &why).await?;
        let now = Timestamp::now();
        {
            let mut engine = self.engine.lock().await;
            let was = engine.state.down.get(kind).cloned();
            engine.state.down_quiet.remove(kind);
            engine.state.down_offline_since.remove(kind);
            if down {
                engine.state.down.insert(
                    kind.to_string(),
                    crate::engine::Down {
                        since: was.map_or(now, |w| w.since),
                        by: caller.into(),
                        reason: reason.into(),
                    },
                );
            } else if engine.state.down.remove(kind).is_none() {
                return Ok(json!({"kind": kind, "down": false, "changed": false}));
            }
            tracing::info!(kind, down, by = caller, "{why}");
            self.kind_event(&mut engine, &settings, kind, down, caller, down.then_some(reason), remote, now);
            self.save(&mut engine).await;
        }
        let me = self.clone();
        tokio::spawn(async move { me.flush().await });
        // Up again: waiting leases may start now, not at the next round.
        let me = self.clone();
        tokio::spawn(async move { me.round().await });
        Ok(json!({"kind": kind, "down": down, "changed": true}))
    }

    /// A mark as an event on the kind's signals channel, so the control plane records it whichever node made it (a
    /// look at the policy leaves no audit entry of its own) and the owner can subscribe.
    fn kind_event(
        &self,
        engine: &mut Engine,
        settings: &Settings,
        kind: &str,
        down: bool,
        by: &str,
        reason: Option<&str>,
        peek: bool,
        now: Timestamp,
    ) {
        let event = if down { "lease.kind_down" } else { "lease.kind_up" };
        let summary = match (down, reason) {
            (true, r) => format!("{kind} marked down by {by}: {}", r.unwrap_or_default()),
            (false, Some(r)) => format!("{kind} marked up by {by}: {r}"),
            (false, None) => format!("{kind} marked up by {by}"),
        };
        engine.state.outbox.push_back(Event {
            channel: settings.kinds[kind].signals.clone(),
            kind: event.into(),
            subject: Some(kind.to_string()),
            at: now,
            dedupe_key: Some(format!(
                "lease:{}:{}:{kind}:{event}:{}",
                self.me,
                engine.state.epoch,
                now.as_millisecond()
            )),
            summary,
            body: json!({"kind": kind, "down": down, "by": by, "reason": reason, "peek": peek, "authority": self.me}),
        });
    }

    /// Kinds with `up_when_node_back` that are down: marks up each whose node was offline and is online again
    /// (someone started the box without `lease kind up`; on 7 Dec 2026 a build box sat idle like that while builds
    /// queued). With no fleet view this round, nothing changes.
    async fn nodes_back(&self, engine: &mut Engine, settings: &Settings, fleet: Option<&FleetView>, now: Timestamp) {
        let Some(fleet) = fleet else { return };
        let quiet = (engine.state.down_quiet.clone(), engine.state.down_offline_since.clone());
        for (kind, node) in engine.nodes_back(settings, fleet, now) {
            tracing::info!(kind, node, "marked up: its node is online again");
            let why = format!("{node} is online again");
            self.kind_event(engine, settings, &kind, false, "leases (up_when_node_back)", Some(&why), false, now);
        }
        if quiet != (engine.state.down_quiet.clone(), engine.state.down_offline_since.clone()) {
            self.save(engine).await;
        }
    }

    /// Keep the lease attached while the caller waits for it to start; answers once it's held, or why it ended.
    async fn wait_for(
        self: &Arc<Self>,
        id: u64,
        progress: tokio::sync::mpsc::UnboundedSender<Progress>,
        closed: watch::Receiver<bool>,
    ) -> Result<Value, String> {
        {
            let mut engine = self.engine.lock().await;
            if !engine.attach(id) {
                return Err(ended_words(&engine, id));
            }
        }
        self.wait_attached(&[id], &HashSet::new(), progress, closed).await
    }

    /// Wait until one of `ids` (attached to this call already) is held. For `--or`, `own` are the leases this call
    /// made: once one is held, the others of them are withdrawn under the same lock (so two never hold at once for
    /// longer than one change), and if the caller hangs up, its places in the queues go with it. Leases it didn't
    /// make (the same claim the holder already had) are only detached. Says where each stands as it changes.
    async fn wait_attached(
        self: &Arc<Self>,
        ids: &[u64],
        own: &HashSet<u64>,
        progress: tokio::sync::mpsc::UnboundedSender<Progress>,
        mut closed: watch::Receiver<bool>,
    ) -> Result<Value, String> {
        let settings = self.settings.lock().await.clone();
        let mut version = self.version.subscribe();
        let mut said = String::new();
        loop {
            {
                let mut engine = self.engine.lock().await;
                let held = ids.iter().copied().find(|id| engine.get(*id).is_some_and(|l| l.phase == Phase::Held));
                if let Some(won) = held {
                    let now = Timestamp::now();
                    for id in ids {
                        let changes = if *id == won || !own.contains(id) {
                            // Started: the caller's wait no longer keeps it (a keeper or the session does).
                            engine.detach(&settings, *id, now)
                        } else {
                            engine.withdraw(&settings, *id, "another kind it asked for started first", now)
                        };
                        self.changed(&mut engine, changes).await;
                    }
                    let l = engine.get(won).ok_or_else(|| ended_words(&engine, won))?;
                    return Ok(json!({"lease": l}));
                }
                let live: Vec<&crate::engine::Lease> = ids.iter().filter_map(|id| engine.get(*id)).collect();
                if live.is_empty() {
                    return Err(ended_words(&engine, ids[0]));
                }
                let lines: Vec<String> = live
                    .iter()
                    .map(|l| match l.phase {
                        Phase::Asking => format!(
                            "waiting for approval: {}",
                            l.approval.as_deref().unwrap_or("asking the access policy")
                        ),
                        _ => {
                            let pos = engine.position(l.id).unwrap_or(0);
                            let holders = engine.holders_for(l.id);
                            let what = match &l.group {
                                Some(g) => format!("{} {g}", l.kind),
                                None => l.kind.clone(),
                            };
                            match engine.why_no_room(&l.kind) {
                                Some(why) => {
                                    format!("waiting: number {pos} in line for {what}, which has no room now ({why})")
                                }
                                None => {
                                    format!("waiting: number {pos} in line for {what} (held: {})", holders.join("; "))
                                }
                            }
                        }
                    })
                    .collect();
                let now = if lines.len() == 1 {
                    lines[0].clone()
                } else {
                    format!("waiting for whichever starts first: {}", lines.join(" | "))
                };
                if now != said {
                    // Where each request stands, for a caller that follows it by its ID (`acquire --wait --json`).
                    let leases: Vec<Value> = live
                        .iter()
                        .map(|l| json!({"id": l.id, "kind": l.kind, "phase": l.phase, "position": engine.position(l.id)}))
                        .collect();
                    let _ = progress.send((now.clone(), leases));
                    said = now;
                }
            }
            tokio::select! {
                r = version.changed() => if r.is_err() { return Err("the authority is stopping".into()) },
                _ = hung_up(&mut closed) => {
                    let mut engine = self.engine.lock().await;
                    let now = Timestamp::now();
                    for id in ids {
                        // A place this --or call made in a queue goes now, unless its caller may come back for it
                        // (a request key): otherwise nobody could release it if it started.
                        let changes = if own.contains(id)
                            && engine.get(*id).is_some_and(|l| l.phase == Phase::Waiting && l.request_key.is_none())
                        {
                            engine.withdraw(&settings, *id, "the caller stopped waiting", now)
                        } else {
                            engine.detach(&settings, *id, now)
                        };
                        self.changed(&mut engine, changes).await;
                    }
                    return Err("the caller stopped waiting".into());
                }
            }
        }
    }

    /// `acquire` with `--or`: the first of the kinds that can start now; with `--wait`, a place in each kind's queue
    /// and whichever starts first.
    /// A place in each kind's line, `(kind, pool)`: the pool the place is taken for, if any, so the pool's tiers
    /// decide when it may start.
    async fn acquire_any(
        self: &Arc<Self>,
        req: Request,
        places: Vec<(String, Option<String>)>,
        progress: tokio::sync::mpsc::UnboundedSender<Progress>,
        closed: watch::Receiver<bool>,
    ) -> Result<Value, String> {
        let settings = self.settings.lock().await.clone();
        let mut kinds: Vec<String> = vec![];
        let mut pool_of: std::collections::HashMap<String, Option<String>> = std::collections::HashMap::new();
        for (k, pool) in places {
            if !kinds.contains(&k) {
                pool_of.insert(k.clone(), pool);
                kinds.push(k);
            }
        }
        for k in &kinds {
            if settings.kinds.get(k).is_some_and(|k| k.approval) {
                return Err(format!("--or takes kinds without approval, and {k} needs it"));
            }
        }
        let wait = req.wait;
        let mut ids = vec![];
        // The leases this call made (not a claim the holder already had): only these may be withdrawn.
        let mut own: HashSet<u64> = HashSet::new();
        {
            let mut engine = self.engine.lock().await;
            for k in &kinds {
                let r = Request { kind: k.clone(), pool: pool_of.get(k).cloned().flatten(), ..req.clone() };
                let next = engine.state.next_id;
                match engine.acquire(&settings, r, Timestamp::now()) {
                    Ok((id, changes)) => {
                        self.changed(&mut engine, changes).await;
                        ids.push(id);
                        // Made by this call, or by this caller's earlier try at the same request.
                        let same_request = req.request_key.is_some()
                            && engine.get(id).is_some_and(|l| l.request_key == req.request_key);
                        if id >= next || same_request {
                            own.insert(id);
                        }
                        if engine.get(id).is_some_and(|l| l.phase == Phase::Held) {
                            break;
                        }
                    }
                    // Without --wait a kind that can't start leaves nothing queued: try the next.
                    // A down kind nothing starts on request is passed over like a busy one: the others may start.
                    Err(Refusal::Busy { .. } | Refusal::Down(_)) => {}
                    Err(Refusal::Invalid(e)) => {
                        let now = Timestamp::now();
                        for id in ids.iter().filter(|id| own.contains(id)) {
                            let changes = engine.withdraw(&settings, *id, "the rest of the request was refused", now);
                            self.changed(&mut engine, changes).await;
                        }
                        return Err(format!("{k}: {e}"));
                    }
                }
            }
            // One started at once: the places it took before it go, under this same lock.
            if let Some(won) = ids.iter().copied().find(|id| engine.get(*id).is_some_and(|l| l.phase == Phase::Held)) {
                let now = Timestamp::now();
                for id in ids.iter().filter(|id| **id != won && own.contains(id)) {
                    let changes = engine.withdraw(&settings, *id, "another kind it asked for started first", now);
                    self.changed(&mut engine, changes).await;
                }
                let l = engine.get(won).ok_or_else(|| ended_words(&engine, won))?;
                return Ok(json!({"lease": l}));
            }
            if !wait || ids.is_empty() {
                let why: Vec<String> = kinds
                    .iter()
                    .map(|k| match settings.kinds.get(k) {
                        Some(kind) if !engine.has_room(kind) => format!(
                            "{k} has no room ({})",
                            engine.why_no_room(k).unwrap_or_else(|| "its machine's room hasn't been read yet".into())
                        ),
                        _ => format!("{k} is full"),
                    })
                    .collect();
                return Err(format!("busy: {}: add --wait to wait for whichever starts first", why.join("; ")));
            }
            // Attached before the lock goes, so a place that starts in the meantime isn't announced to the holder
            // as a lease of its own.
            ids.retain(|id| engine.attach(*id));
        }
        self.wait_attached(&ids, &own, progress, closed).await
    }

    /// Keep a lease while this connection is open (the CLI's keeper of a process-tied lease); answers when the lease
    /// ends.
    async fn hold(self: &Arc<Self>, id: u64, mut closed: watch::Receiver<bool>) -> Result<Value, String> {
        if !self.engine.lock().await.attach(id) {
            let engine = self.engine.lock().await;
            return Err(ended_words(&engine, id));
        }
        let mut version = self.version.subscribe();
        loop {
            {
                let engine = self.engine.lock().await;
                if engine.get(id).is_none() {
                    let e = engine.ended(id);
                    return Ok(json!({"ended": e}));
                }
            }
            tokio::select! {
                r = version.changed() => if r.is_err() { return Err("the authority is stopping".into()) },
                _ = hung_up(&mut closed) => {
                    let settings = self.settings.lock().await.clone();
                    let mut engine = self.engine.lock().await;
                    let changes = engine.detach(&settings, id, Timestamp::now());
                    self.changed(&mut engine, changes).await;
                    return Err("closed".into());
                }
            }
        }
    }

    /// Hide what another person's leases claim from `caller` (sc-10309): on a plane with several people, everyone's
    /// agents see the queue (who holds a kind, who waits), but a lease's payload, reason and how it ended only its
    /// holder, its own node, the kind's applier, and a caller the access policy lets read the holder's session (the
    /// same person's agents, or anyone on a plane with one person). A caller of none (the node itself) sees it all.
    /// Asked once per holder, only looked at, and kept for [`READ_CACHED`]; a check that fails hides it (and isn't
    /// kept, so it's asked again next time).
    async fn hide_others(&self, caller: Option<&str>, v: &mut Value) {
        let Some(caller) = caller else { return };
        let settings = self.settings.lock().await.clone();
        let node_of = |who: &str| who.rsplit_once('@').map(|(_, n)| n.to_string()).unwrap_or_default();
        let own = |l: &Value| {
            let holder = l["holder"].as_str().unwrap_or("");
            holder == caller
                || node_of(holder) == node_of(caller)
                || l["kind"].as_str().and_then(|k| settings.kinds.get(k)).is_some_and(|k| k.applied_by(caller))
        };
        let mut holders: BTreeSet<String> = BTreeSet::new();
        for l in lease_slots(v) {
            if !own(l)
                && let Some(h) = l["holder"].as_str()
            {
                holders.insert(h.to_string());
            }
        }
        let mut hidden = HashSet::new();
        for h in holders {
            let now = Timestamp::now();
            let key = (caller.to_string(), h.clone());
            let cached = self
                .reads
                .lock()
                .await
                .get(&key)
                .filter(|(_, at)| now.duration_since(*at) < READ_CACHED)
                .map(|(r, _)| *r);
            let readable = match cached {
                Some(r) => r,
                None => match self.node.may_read(caller, &h).await {
                    Ok(r) => {
                        let mut reads = self.reads.lock().await;
                        reads.retain(|_, (_, at)| now.duration_since(*at) < READ_CACHED);
                        reads.insert(key, (r, now));
                        r
                    }
                    Err(e) => {
                        let mut logged = self.read_logged.lock().await;
                        if logged.is_none_or(|at| now.duration_since(at) >= READ_LOG_EVERY) {
                            *logged = Some(now);
                            tracing::warn!(
                                caller,
                                holder = %h,
                                "couldn't ask whether a caller sees a lease whole, so it's hidden (said once every \
                                 10 minutes): {e}"
                            );
                        }
                        false
                    }
                },
            };
            if !readable {
                hidden.insert(h);
            }
        }
        if hidden.is_empty() {
            return;
        }
        for l in lease_slots(v) {
            if l["holder"].as_str().is_some_and(|h| hidden.contains(h)) && !own(l) {
                hide(l);
                // A person sees whose machine it's on, never the session's name, which their fleet view hides from
                // them too (sc-10266); agents keep it for the queue.
                if caller.starts_with("person:") {
                    let node = node_of(l["holder"].as_str().unwrap_or_default());
                    l["holder"] = json!(format!("another person's session@{node}"));
                }
            }
        }
    }

    pub async fn list(&self, kind: Option<&str>, all: bool) -> Value {
        let settings = self.settings.lock().await.clone();
        let engine = self.engine.lock().await;
        let kinds: Vec<Value> = settings
            .kinds
            .values()
            .filter(|k| kind.is_none_or(|n| n == k.name))
            .map(|k| {
                let of = |p: Phase| -> Vec<&crate::engine::Lease> {
                    engine.state.leases.values().filter(|l| l.kind == k.name && l.phase == p).collect()
                };
                json!({
                    "name": k.name,
                    "description": k.description,
                    "slots": k.slots,
                    "approval": k.approval,
                    "ttl": if k.session_long { "session".to_string() } else { crate::engine::words(k.ttl) },
                    "idle": crate::engine::words(k.idle),
                    "held": of(Phase::Held),
                    // In turn: priority requests first.
                    "waiting": engine.waiting(&k.name),
                    "asking": of(Phase::Asking),
                    "admit": k.admit.as_ref().map(|a| json!({
                        "machine": a.machine,
                        "room": !engine.no_room.contains_key(&k.name) && engine.has_room(k),
                        "why": engine.no_room.get(&k.name),
                    })),
                    "down": engine.state.down.get(&k.name),
                    // What its applier takes, per payload field: a request naming another is refused.
                    "accepts": engine.state.accepts.get(&k.name)
                        .map(|f| f.iter().map(|(field, a)| (field.clone(), json!(a.values))).collect::<serde_json::Map<_, _>>()),
                })
            })
            .collect();
        let pools: Vec<Value> = settings
            .pools
            .values()
            .filter(|p| kind.is_none_or(|n| n == p.name || p.members.iter().any(|m| m.kind == n)))
            .map(|p| {
                json!({"name": p.name, "description": p.description,
                       "overflowAfter": crate::engine::words(p.overflow_after),
                       "members": p.members.iter().map(|m| json!({"kind": m.kind, "tier": m.tier,
                           "down": engine.state.down.contains_key(&m.kind)})).collect::<Vec<_>>()})
            })
            .collect();
        let ended: Vec<&crate::engine::Ended> = engine
            .state
            .ended
            .iter()
            .rev()
            .filter(|e| kind.is_none_or(|n| n == e.lease.kind))
            .take(if all { usize::MAX } else { 10 })
            .collect();
        // Leases of kinds no longer in the settings (still held until they end).
        let orphans: Vec<&crate::engine::Lease> =
            engine.state.leases.values().filter(|l| !settings.kinds.contains_key(&l.kind)).collect();
        json!({"kinds": kinds, "pools": pools, "ended": ended, "unlisted": orphans, "authority": self.me})
    }
}

/// The leases in a `list` or `show` answer: each kind's held, waiting and asking ones, the ended ones and those of kinds
/// no longer set up; or the one shown.
fn lease_slots(v: &mut Value) -> Vec<&mut Value> {
    let mut out: Vec<&mut Value> = vec![];
    let Some(o) = v.as_object_mut() else { return out };
    for (key, val) in o.iter_mut() {
        match (key.as_str(), val) {
            ("kinds", Value::Array(kinds)) => {
                for k in kinds {
                    if let Some(k) = k.as_object_mut() {
                        for (phase, ls) in k.iter_mut() {
                            if let ("held" | "waiting" | "asking", Value::Array(ls)) = (phase.as_str(), ls) {
                                out.extend(ls.iter_mut());
                            }
                        }
                    }
                }
            }
            ("ended" | "unlisted", Value::Array(ls)) => out.extend(ls.iter_mut()),
            ("lease" | "ended", l @ Value::Object(_)) => out.push(l),
            _ => {}
        }
    }
    out
}

/// Take out what a lease claims and why: its payload and everything drawn from it, its reason, how it ended.
pub fn hide(l: &mut Value) {
    if let Some(o) = l.as_object_mut() {
        o.retain(|k, _| SHOWN.contains(&k.as_str()));
        o.insert("reason".into(), json!("(another person's)"));
        o.insert("hidden".into(), json!(true));
    }
}

/// What anyone may see of a lease: where it is in the queue and when, never anything drawn from what it claims or why
/// (an allow-list, so a field added later stays out until it's put here).
const SHOWN: &[&str] = &[
    "id",
    "kind",
    "holder",
    "phase",
    "requestedAt",
    "startedAt",
    "expiresAt",
    "sessionLong",
    "priority",
    "appliedAt",
    "endedAt",
    "why",
    "by",
];

/// A lease (or an ended one) as events carry it: only what anyone may see (sc-10318).
pub fn public(l: &Value) -> Value {
    let mut out = l.clone();
    if let Some(o) = out.as_object_mut() {
        o.retain(|k, _| SHOWN.contains(&k.as_str()));
    }
    out
}

/// What a refused access decision means for an asking lease.
#[derive(Debug, PartialEq)]
pub enum Decided {
    /// Waiting for the person, on this request.
    Pending(String),
    /// Only looked, and no request is filed (it expired): file one.
    NotAsked,
    Refused,
}

/// Read a decision that isn't `allowed`, from its fields.
pub fn decided(d: &AccessDecision) -> Decided {
    if let Some(r) = &d.pending {
        return Decided::Pending(r.clone());
    }
    if d.refused.is_some() {
        return Decided::Refused;
    }
    if d.not_asked {
        return Decided::NotAsked;
    }
    Decided::Refused
}

/// A progress line: what to say, and where each request the call waits on stands.
pub type Progress = (String, Vec<Value>);

/// Resolves when the caller's connection closes (the watch's guard isn't held across awaits: it isn't `Send`).
async fn hung_up(closed: &mut watch::Receiver<bool>) {
    let _ = closed.wait_for(|c| *c).await;
}

fn ended_words(engine: &Engine, id: u64) -> String {
    match engine.ended(id) {
        Some(e) => {
            let detail = e.detail.as_deref().map(|d| format!(": {d}")).unwrap_or_default();
            format!("lease #{id} has ended ({}{detail})", e.why.words())
        }
        None => format!("no lease #{id}"),
    }
}

/// The fleet listing reduced to what liveness needs: online nodes and running sessions by tab.
pub fn parse_fleet(v: &Value) -> FleetView {
    let mut f = FleetView::default();
    for n in v["nodes"].as_array().into_iter().flatten() {
        if n["online"].as_bool() == Some(true)
            && let Some(name) = n["name"].as_str()
        {
            f.online.insert(name.to_string());
        }
    }
    for s in v["sessions"].as_array().into_iter().flatten() {
        let running = s["ended"].is_null() && s["meta"]["running"].as_bool().unwrap_or(true);
        let (Some(node), Some(tab)) = (s["node"].as_str(), s["meta"]["tab"].as_str()) else { continue };
        if !running {
            continue;
        }
        let status = s["meta"]["status"].as_str().unwrap_or("unknown");
        let info = SessionInfo {
            resting: matches!(status, "idle" | "done" | "blocked"),
            blocked: status == "blocked",
            since: s["meta"]["statusChangedAt"].as_str().and_then(|t| t.parse().ok()),
        };
        // Two sessions in tabs of one name: the one at work counts.
        let key = (node.to_string(), tab.to_string());
        match f.sessions.get(&key) {
            Some(existing) if !existing.resting => {}
            _ => {
                f.sessions.insert(key, info);
            }
        }
    }
    f
}

/// Replace a file so that a crash or a power cut leaves the old or the new one whole: write a temporary file, flush
/// it to disk, rename it over, and flush the directory.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)?;
    if let Some(dir) = path.parent()
        && let Ok(d) = std::fs::File::open(dir)
    {
        let _ = d.sync_all();
    }
    Ok(())
}

/// The state file, or its backup (the state before the last save) when the file itself can't be read.
fn read_state(paths: &Paths) -> anyhow::Result<State> {
    let read = |p: &Path| -> anyhow::Result<Option<State>> {
        match std::fs::read(p) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes).map_err(|e| anyhow::anyhow!("{}: {e}", p.display()))?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(anyhow::anyhow!("{}: {e}", p.display())),
        }
    };
    let backup = paths.state_file().with_extension("json.bak");
    match read(&paths.state_file()) {
        Ok(Some(s)) => Ok(s),
        Ok(None) => Ok(read(&backup).unwrap_or(None).unwrap_or_default()),
        Err(e) => match read(&backup) {
            Ok(Some(s)) => {
                tracing::error!("{e}; starting from the backup {} instead", backup.display());
                Ok(s)
            }
            _ => Err(anyhow::anyhow!("{e} (and no readable backup at {}): fix or remove it", backup.display())),
        },
    }
}

/// How often a `lease.queue` that stays tripped is said again (at least its own wait).
const QUEUE_REMIND: SignedDuration = SignedDuration::from_mins(15);
/// How long a tripped `lease.queue` stays tripped before it may clear, so a queue at its threshold doesn't flap.
const QUEUE_HOLD: SignedDuration = SignedDuration::from_secs(5 * 60);

/// What a holder hears when its lease ran into its TTL: how long it was held, that it's gone, and what to do next time.
/// What a lease's holder is told when it starts. A lease with no end time (one that lasts while its session works)
/// says so rather than an empty "until"; the reason keeps one full stop (sc-12445).
pub fn started_text(lease: &crate::engine::Lease) -> String {
    let until = match lease.expires_at {
        Some(t) => format!("until {} at the latest", short(t)),
        None => "while your session works".to_string(),
    };
    let reason = lease.reason.trim().trim_end_matches(['.', '!', '?']);
    format!(
        "Your {} lease #{} has started ({until}): {reason}. Release it with `fleetlayer lease release {}` when you're \
         done.",
        lease.kind, lease.id, lease.id
    )
}

pub fn expired_text(ended: &crate::engine::Ended) -> String {
    let lease = &ended.lease;
    let held = lease
        .started_at
        .map(|s| format!(" after {}", crate::engine::words(ended.ended_at.duration_since(s))))
        .unwrap_or_default();
    format!(
        "Your {} lease #{} ({}) ran into its TTL of {}{held} and is released: anything it guarded may now be someone \
         else's. If the work goes on, take a new lease; next time pass a longer --ttl (up to the kind's max_ttl), and \
         release it when you're done. A lease you keep for as long as your session works (a mail filter while you watch \
         CI) belongs in a kind with `ttl: session`, which has no TTL: ask whoever runs the leases authority.",
        lease.kind,
        lease.id,
        lease.reason,
        crate::engine::words(SignedDuration::from_secs(lease.ttl_secs))
    )
}
