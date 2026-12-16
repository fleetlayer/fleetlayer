//! The leases themselves, with no I/O: who holds what, who waits, and when each ends. Every method takes the time,
//! so tests can drive it. The runner (`runner.rs`) saves the state after each change and acts on the [`Change`]s.
//!
//! A lease goes through up to three phases: `asking` (the access policy is deciding its payload, maybe asking the
//! person), `waiting` (in the kind's queue for a slot, first come first served) and `held`. It ends when its holder
//! releases it, at its TTL, or when its holder dies:
//! - tied to a **session** (`<tab>@<node>`): the session stops running, its node goes offline, or a held lease's
//!   session stays idle (or blocked on the person) past the lease's idle limit. A session-long lease (its kind's
//!   `ttl: session`) has no TTL and no idle limit: it ends when its session has been blocked on the person past the
//!   kind's `stalled_after`;
//! - tied to a **process** (a script outside a session): no connection keeps it (the CLI's keeper, which watches the
//!   process, or a waiting `--wait`) for [`PROCESS_GRACE`].
//!
//! A lease waiting in line only while its caller waits (`bound`) leaves the line when nobody has waited on it for
//! [`WAIT_GRACE`] (at once, for a session's request without a request key). An acquire carries a request key the CLI
//! keeps across its own retries: asking again with the same key gets the same lease, still in its place in line.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::settings::{Kind, Settings, payload_key};

/// How long a process-tied lease outlives its last connection: a keeper reconnecting after a network blip, or after
/// the authority restarted, keeps its lease.
pub const PROCESS_GRACE: SignedDuration = SignedDuration::from_mins(2);
/// How long a request waiting in line stays there with nobody waiting on it: long enough for the CLI to come back
/// after its connection dropped (asking again with the same request key), short enough that a caller that was
/// killed doesn't hold up the line for long.
pub const WAIT_GRACE: SignedDuration = SignedDuration::from_secs(60);
/// How long a waiting caller may be away (reconnecting) before a free slot passes it over for one who's there.
pub const AWAY_PASSED_OVER: SignedDuration = SignedDuration::from_secs(15);
/// The longest request key an acquire may carry.
const MAX_REQUEST_KEY: usize = 100;
/// How long a session-tied lease outlives its session not being listed (a restart, a session manager hiccup).
pub const SESSION_GRACE: SignedDuration = SignedDuration::from_mins(2);
/// How long a session-tied lease outlives its node being offline.
pub const NODE_GRACE: SignedDuration = SignedDuration::from_mins(5);
/// The longest a lease waits for the person's approval.
pub const ASK_LIMIT: SignedDuration = SignedDuration::from_hours(24);
/// How long an ended lease stays in the list.
const ENDED_KEEP: SignedDuration = SignedDuration::from_hours(24);
const ENDED_MAX: usize = 200;
/// How long finished waits are kept, for queue figures.
const WAITS_KEEP: SignedDuration = SignedDuration::from_hours(24 * 7);
/// Enough for a week's percentiles, small enough that the state file (rewritten on every change) stays small.
const WAITS_MAX: usize = 2_000;

/// One wait that ended with the lease starting: how long, and whether its caller was blocked on it (waiting on the
/// call with `--wait`) rather than getting on with other work.
/// Short keys: up to [`WAITS_MAX`] of these are saved with the leases on every change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Wait {
    #[serde(rename = "l")]
    pub lease: u64,
    #[serde(rename = "k")]
    pub kind: String,
    #[serde(rename = "r")]
    pub requested_at: Timestamp,
    #[serde(rename = "s")]
    pub started_at: Timestamp,
    #[serde(rename = "b")]
    pub blocked: bool,
    /// It waited while a holder of its kind sat idle: room a finished holder could have given back, not missing room.
    #[serde(rename = "i", default)]
    pub behind_idle: bool,
}

/// Queue figures for one kind over a window: how many waits finished, how long they took, and the hours callers spent
/// blocked on them.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitStats {
    pub count: usize,
    pub p50_secs: i64,
    pub p95_secs: i64,
    pub longest_secs: i64,
    pub agent_hours_lost: f64,
}
const MAX_REASON: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Asking,
    Waiting,
    Held,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Tie {
    Session,
    Process { pid: u32 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Lease {
    pub id: u64,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_key: Option<String>,
    /// For a kind that counts slots `per` a payload field: that field's value. Its slots and its queue are this
    /// group's, not the whole kind's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub reason: String,
    /// `<tab>@<node>`, or `-@<node>` for a script.
    pub holder: String,
    pub tie: Tie,
    pub phase: Phase,
    pub requested_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<Timestamp>,
    pub ttl_secs: i64,
    pub idle_secs: i64,
    /// Lasts while its session works, with no TTL or idle limit (its kind's `ttl: session`, taken without `--ttl`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub session_long: bool,
    /// The idle the request asked for when it was more than its kind allows (`idle_secs` is the kind's then).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_asked_secs: Option<i64>,
    /// While asking: what the access policy said last (the approval request it waits on).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<String>,
    /// It waits only while its caller waits for it (`--wait` on a kind without approval): a session's waiting
    /// lease whose caller stopped waiting leaves the queue.
    #[serde(default)]
    pub bound: bool,
    /// The key its caller's acquire carried (the CLI's, kept across its retries): an acquire from the same holder
    /// with the same key and kind gets this lease instead of a new one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_key: Option<String>,
    /// Asked for a priority place in line: it waits ahead of everyone who didn't.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub priority: bool,
    /// When the kind's applier reported it applied (`lease applied`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_at: Option<Timestamp>,
    /// Live connections keeping it: a `--wait` caller, a keeper. Not saved: none survive a restart.
    #[serde(skip)]
    pub attached: u32,
    /// A process-tied lease, or a keyed request waiting in line, with no connection since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detached_since: Option<Timestamp>,
    /// The channel its start and end events go to, fixed when it starts (the kind's `events:` then).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<String>,
    /// A session-tied lease whose session or node wasn't seen since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing_since: Option<Timestamp>,
    /// Held while its session rested (idle, or waiting on the person): seconds before `resting_since`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rested_secs: i64,
    /// Held and its session resting since then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resting_since: Option<Timestamp>,
    /// Waiting while a holder of its kind rested.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub behind_idle: bool,
    /// Taken from a pool: its name. The lease's `kind` is the member it waits in (and, once held, the one it got).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    /// Its fencing number, given when it starts (sc-9592): higher than any this authority gave before, so a write
    /// that carries it can be refused once a later holder's number has been seen (a holder whose lease ended while
    /// it was paused can't finish a write it started). `fleetlayer lease check` says whether it still holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fence: Option<u64>,
}

/// The values a kind's applier takes for one payload field (`lease values`), with who said so and when.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Accepted {
    pub values: Vec<String>,
    pub by: String,
    pub at: Timestamp,
}

/// The most values an applier may name for one field, and the longest each may be.
pub const MAX_ACCEPTED: usize = 50;
const MAX_ACCEPTED_LEN: usize = 100;

/// A kind someone has marked down (`fleetlayer lease kind down`): it starts nothing until it's up again.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Down {
    pub since: Timestamp,
    pub by: String,
    pub reason: String,
}

impl Lease {
    pub fn holder_node(&self) -> &str {
        self.holder.rsplit_once('@').map(|(_, n)| n).unwrap_or("")
    }
    fn holder_tab(&self) -> &str {
        self.holder.rsplit_once('@').map(|(t, _)| t).unwrap_or("")
    }
    fn same_claim(&self, other: &Lease) -> bool {
        self.kind == other.kind && self.payload_key.is_some() && self.payload_key == other.payload_key
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndReason {
    Released,
    Expired,
    Idle,
    /// A session-long lease's session was blocked on the person past its kind's `stalled_after`.
    Stalled,
    SessionGone,
    NodeGone,
    ProcessGone,
    Refused,
    NotApproved,
    Cancelled,
    KindRemoved,
    /// The service that applies the kind's leases reported that it couldn't apply this one.
    NotApplied,
    /// A person ended it (the dashboard's Release or Cancel): its holder's owner, or an admin (sc-10266).
    EndedByPerson,
}

impl EndReason {
    pub fn words(self) -> &'static str {
        match self {
            EndReason::Released => "released",
            EndReason::Expired => "expired at its TTL",
            EndReason::Idle => "its session was idle past the lease's idle limit",
            EndReason::Stalled => "its session was blocked on the person for too long",
            EndReason::SessionGone => "its session stopped running",
            EndReason::NodeGone => "its holder's node went offline",
            EndReason::ProcessGone => "the process holding it went away",
            EndReason::Refused => "the access policy refused it",
            EndReason::NotApproved => "nobody approved it within a day",
            EndReason::Cancelled => "its caller stopped waiting",
            EndReason::KindRemoved => "its kind was removed from the settings",
            EndReason::NotApplied => "the service that applies it couldn't",
            EndReason::EndedByPerson => "a person ended it",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ended {
    #[serde(flatten)]
    pub lease: Lease,
    pub ended_at: Timestamp,
    pub why: EndReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Whoever ended it, when it was released.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

/// What happened, for the runner to act on: events, messages, answers to callers waiting.
#[derive(Debug, Clone)]
pub enum Change {
    /// `in_call`: it started within its own `acquire`, whose answer tells the caller.
    Started {
        lease: Lease,
        first_of_key: bool,
        in_call: bool,
    },
    Ended {
        ended: Ended,
        was_held: bool,
        last_of_key: bool,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    /// Machines whose heavy builds take turns (`turns.rs`), each a one-slot kind of its name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub turns: BTreeMap<String, Turns>,
    /// Random per state file, in event dedupe keys: a state file started afresh numbers leases from 1 again, and its
    /// events mustn't be taken for repeats of the old ones.
    #[serde(default)]
    pub epoch: String,
    pub next_id: u64,
    pub leases: BTreeMap<u64, Lease>,
    #[serde(default)]
    pub ended: VecDeque<Ended>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<Timestamp>,
    /// Start and end events the control plane hasn't taken yet, oldest first: saved with the leases, so a service
    /// that removes a filter when its lease ends hears about it even if the node was unlinked at that moment.
    #[serde(default, skip_serializing_if = "VecDeque::is_empty")]
    pub outbox: VecDeque<fleetlayer_protocol::ext::Event>,
    /// Finished waits of the last week, oldest first.
    #[serde(default, skip_serializing_if = "VecDeque::is_empty")]
    pub waits: VecDeque<Wait>,
    /// The kinds whose `alert` has fired and not yet cleared (a `lease.slow` went out; `lease.ok` will).
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub alerted: std::collections::BTreeSet<String>,
    /// The kinds whose `lease.queue` has tripped and not yet cleared.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub queue_alerted: std::collections::BTreeSet<String>,
    /// When each kind's `lease.queue` last went out: said again every REMIND while tripped, and neither cleared nor
    /// tripped again within QUEUE_HOLD of the last one.
    #[serde(default)]
    pub queue_alerted_at: BTreeMap<String, Timestamp>,
    /// The kinds the authority has seen in its settings, for `start_down` (None until the first look, which takes
    /// every kind as seen, so an upgrade marks nothing down).
    #[serde(default)]
    pub known_kinds: Option<std::collections::BTreeSet<String>>,
    /// The kinds whose `lease.idle` has tripped and not yet cleared.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub idled: std::collections::BTreeSet<String>,
    /// Per kind with `idle_after`: when it last had a holder, or anyone waiting or asking. Saved, so a restart doesn't
    /// start the idle time again.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub busy_at: BTreeMap<String, Timestamp>,
    /// Kinds marked down, with who did it and why.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub down: BTreeMap<String, Down>,
    /// Kinds marked down with `up_when_node_back` whose node has been offline for [`NODE_OFF_FOR`] since the mark:
    /// the box is off, so its node coming online again means someone started it.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub down_quiet: std::collections::BTreeSet<String>,
    /// Per kind marked down with `up_when_node_back`: since when its node has been offline, until it's been off for
    /// [`NODE_OFF_FOR`] and the kind joins `down_quiet`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub down_offline_since: BTreeMap<String, Timestamp>,
    /// The last fencing number given ([`Lease::fence`]).
    #[serde(default)]
    pub last_fence: u64,
    /// Per kind, per payload field: the values its applier takes. A request naming another is refused before anyone
    /// is asked to approve it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub accepts: BTreeMap<String, BTreeMap<String, Accepted>>,
}

/// What a caller asks for.
#[derive(Debug, Clone, Default)]
pub struct Request {
    pub kind: String,
    pub payload: Option<Value>,
    pub reason: String,
    pub holder: String,
    pub tie: Option<Tie>,
    /// Used when the holder turns out not to be a session (`-@<node>`).
    pub fallback_pid: Option<u32>,
    pub ttl: Option<SignedDuration>,
    /// With no `ttl`: the kind's `max_ttl`, not its `ttl` (`lease run`, sc-13055). Its lease is tied to the process
    /// it runs, so it ends when the command does; the limit only cuts off a command still running.
    pub ttl_max: bool,
    pub idle: Option<SignedDuration>,
    pub wait: bool,
    /// The caller's key for this request, the same across its retries.
    pub request_key: Option<String>,
    /// Go ahead of everyone waiting (never ahead of a holder): only for callers the settings' `priority:` names.
    pub priority: bool,
    /// Taken from this pool.
    pub pool: Option<String>,
}

/// Why a request wasn't taken.
#[derive(Debug, Clone, PartialEq)]
pub enum Refusal {
    /// Every slot is held and the caller won't wait: who holds and who waits.
    Busy {
        holders: Vec<String>,
        waiting: usize,
        /// Why a kind that admits by headroom starts nobody now, when that's what holds it up.
        no_room: Option<String>,
    },
    Invalid(String),
    /// Asked for by name, the kind is down and nothing starts it on request (it has no `alert_wait_after`): why, and
    /// what to ask for instead.
    Down(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::Busy { no_room: Some(why), waiting, .. } => {
                write!(f, "no room to start it now: {why}")?;
                if *waiting > 0 {
                    write!(f, ", {waiting} waiting")?;
                }
                write!(f, ": add --wait to wait for room")
            }
            Refusal::Busy { holders, waiting, .. } => {
                write!(f, "every slot is held ({})", holders.join("; "))?;
                if *waiting > 0 {
                    write!(f, ", {waiting} waiting")?;
                }
                write!(f, ": add --wait to wait your turn")
            }
            Refusal::Invalid(s) | Refusal::Down(s) => f.write_str(s),
        }
    }
}

/// The fleet as the control plane lists it, reduced to what liveness needs.
/// A machine whose heavy builds take turns: who asked for it and when (sc-11020).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Turns {
    pub by: String,
    pub since: Timestamp,
}

#[derive(Debug, Clone, Default)]
pub struct FleetView {
    pub online: HashSet<String>,
    /// Running sessions by (node, tab): their status and when it last changed.
    pub sessions: HashMap<(String, String), SessionInfo>,
}

#[derive(Debug, Clone, Default)]
pub struct SessionInfo {
    /// Idle, done (a turn nobody looked at) or blocked on the person: not working.
    pub resting: bool,
    /// Blocked on the person (a permission prompt or a question): stalled until someone answers.
    pub blocked: bool,
    pub since: Option<Timestamp>,
}

pub struct Engine {
    pub state: State,
    /// Kinds that admit by headroom and have no room now, with why (`admit.rs`), set by the runner each round. Not
    /// saved: after a restart, no kind with `admit` starts anything until the first round has read the machines.
    pub no_room: BTreeMap<String, String>,
    /// The kinds the runner has decided on, with the machine each verdict was for.
    room_checked: BTreeMap<String, String>,
    /// Per pool: since when every member that's up has refused for room (`note_room`). Not saved: a restart waits
    /// ROOM_HOLD again.
    room_short_since: BTreeMap<String, Timestamp>,
}

/// How long every member of a pool that's up must have refused for room, and the oldest request waited, before the
/// lowest member that's down is woken without waiting `overflow_after`. A minute: two or more capacity readings agree,
/// so a machine flickering between strained and fine doesn't wake a box, yet a waiter pays a minute, not five.
pub const ROOM_HOLD: SignedDuration = SignedDuration::from_secs(60);

/// How long a down kind's node must stay offline before its coming back marks the kind up (`up_when_node_back`).
/// A node that drops for a moment while its box is being paused, or a fleet view that misses it for a round, isn't
/// a box someone started again: on 16 Dec 2026 a pause's brief reconnect marked a build box's kinds up while its
/// server was being deleted.
pub const NODE_OFF_FOR: SignedDuration = SignedDuration::from_mins(10);

impl Engine {
    pub fn new(mut state: State, now: Timestamp) -> Engine {
        // No connection survived the restart: a process-tied lease's keeper has the grace to come back.
        for l in state.leases.values_mut() {
            l.attached = 0;
            if matches!(l.tie, Tie::Process { .. }) {
                l.detached_since = Some(now);
            }
        }
        if state.next_id == 0 {
            state.next_id = 1;
        }
        if state.epoch.is_empty() {
            state.epoch = new_epoch(now);
        }
        // A waiting lease that only waited while its caller did lost its caller with the restart: it leaves the
        // queue, or it would take a slot nobody waits for. One with a request key keeps its place for the wait grace:
        // its caller asks again with the same key and gets it back.
        for l in state.leases.values_mut() {
            if l.bound && l.phase == Phase::Waiting && l.request_key.is_some() {
                l.detached_since = Some(now);
            }
        }
        let orphans: Vec<u64> = state
            .leases
            .values()
            .filter(|l| l.bound && l.phase == Phase::Waiting && l.request_key.is_none())
            .map(|l| l.id)
            .collect();
        for id in orphans {
            if let Some(lease) = state.leases.remove(&id) {
                state.ended.push_back(Ended {
                    lease,
                    ended_at: now,
                    why: EndReason::Cancelled,
                    detail: Some("the authority restarted while it waited".into()),
                    by: None,
                });
            }
        }
        Engine {
            state,
            no_room: BTreeMap::new(),
            room_checked: Default::default(),
            room_short_since: Default::default(),
        }
    }

    /// A kind's finished waits since `since`, and the callers waiting on the call now.
    /// Seconds a kind's leases were held while their sessions rested, in the window from `since`: the ones held now
    /// and the ones that ended in it.
    pub fn held_idle_secs(&self, kind: &str, since: Timestamp, now: Timestamp) -> i64 {
        let of =
            |l: &Lease| l.rested_secs + l.resting_since.map(|r| now.duration_since(r).as_secs().max(0)).unwrap_or(0);
        let held: i64 = self.state.leases.values().filter(|l| l.kind == kind && l.phase == Phase::Held).map(of).sum();
        let ended: i64 =
            self.state.ended.iter().filter(|e| e.lease.kind == kind && e.ended_at >= since).map(|e| of(&e.lease)).sum();
        held + ended
    }

    /// A kind's real waits from `since` (not behind a resting holder) of `at_least` or longer, the ones still waiting
    /// included: what says more room is needed.
    pub fn real_waits(
        &self,
        kind: &str,
        since: Timestamp,
        at_least: SignedDuration,
        now: Timestamp,
    ) -> Vec<(String, i64)> {
        let mut out: Vec<(String, i64)> = self
            .state
            .waits
            .iter()
            .filter(|w| w.kind == kind && w.started_at >= since && !w.behind_idle)
            .filter_map(|w| {
                let secs = w.started_at.duration_since(w.requested_at);
                let holder = self
                    .ended(w.lease)
                    .map(|e| e.lease.holder.clone())
                    .or_else(|| self.state.leases.get(&w.lease).map(|l| l.holder.clone()));
                (secs >= at_least).then(|| (holder.unwrap_or_default(), secs.as_secs()))
            })
            .collect();
        for l in self.state.leases.values().filter(|l| l.kind == kind && l.phase == Phase::Waiting && !l.behind_idle) {
            let secs = now.duration_since(l.requested_at);
            if secs >= at_least {
                out.push((l.holder.clone(), secs.as_secs()));
            }
        }
        out
    }

    pub fn wait_stats(&self, kind: &str, since: Timestamp, now: Timestamp) -> WaitStats {
        let mut secs: Vec<i64> = vec![];
        let mut lost = 0i64;
        for w in self.state.waits.iter().filter(|w| w.kind == kind && w.started_at >= since) {
            secs.push(w.started_at.duration_since(w.requested_at).as_secs().max(0));
            if w.blocked {
                // Only the part inside the window: an hour's figure can't hold a wait's earlier hours.
                lost += w.started_at.duration_since(w.requested_at.max(since)).as_secs().max(0);
            }
        }
        // Waiting now counts too: those hours are being lost as we speak.
        for l in self.state.leases.values().filter(|l| l.kind == kind && l.phase == Phase::Waiting && l.bound) {
            lost += now.duration_since(l.requested_at.max(since)).as_secs().max(0);
        }
        secs.sort_unstable();
        let pick = |q: f64| -> i64 {
            if secs.is_empty() { 0 } else { secs[((secs.len() as f64 * q).ceil() as usize).clamp(1, secs.len()) - 1] }
        };
        WaitStats {
            count: secs.len(),
            p50_secs: pick(0.5),
            p95_secs: pick(0.95),
            longest_secs: secs.last().copied().unwrap_or(0),
            agent_hours_lost: (lost as f64 / 3600.0 * 100.0).round() / 100.0,
        }
    }

    /// Whether a kind may start leases now: one without `admit` always may; one with it only when the runner's last
    /// verdict was for the same machine and found room (a kind it hasn't looked at yet has none).
    pub fn has_room(&self, kind: &Kind) -> bool {
        if self.state.down.contains_key(&kind.name) {
            return false;
        }
        match &kind.admit {
            None => true,
            Some(a) => self.room_checked.get(&kind.name) == Some(&a.machine) && !self.no_room.contains_key(&kind.name),
        }
    }

    /// The runner's verdict for every kind with `admit`: the machine it looked at, and None for room or why not.
    /// Why a kind starts nothing now: it's down, or its machine has no room (None: it may start, as far as room goes).
    pub fn why_no_room(&self, kind: &str) -> Option<String> {
        if let Some(d) = self.state.down.get(kind) {
            return Some(format!("{kind} is down since {} ({})", short(d.since), d.reason));
        }
        self.no_room.get(kind).cloned()
    }

    /// Whether a waiting lease may start in its kind now, as far as its pool goes: a pool request takes any free slot
    /// among its members that are up, at once, the lowest tier first (Nathan, 3 Dec 2026: "builds don't wait for
    /// anything, they use available slots immediately"). So a place in a higher tier yields only while a lower-tier
    /// member that's up, and that the same request waits in, has room. Tiers and `overflow_after` decide when to start a box that's down (`lease.queue`),
    /// never whether a running one may be used.
    pub fn eligible(&self, settings: &Settings, l: &Lease, _now: Timestamp) -> bool {
        let Some(pool) = l.pool.as_deref().and_then(|p| settings.pools.get(p)) else { return true };
        let Some(tier) = settings.tier_in(&pool.name, &l.kind) else { return true };
        // Only a member this request has a place in: one it left out (`--exclude`) can't take it, however free.
        let placed = |kind: &str| {
            self.state.leases.values().any(|o| {
                o.phase == Phase::Waiting
                    && o.kind == kind
                    && o.holder == l.holder
                    && o.pool == l.pool
                    && o.request_key == l.request_key
            })
        };
        !pool.members.iter().any(|m| m.tier < tier && placed(&m.kind) && self.free(settings, &m.kind))
    }

    /// The kind is up, has room as far as its admission goes, and has a free slot now.
    fn free(&self, settings: &Settings, kind: &str) -> bool {
        let Some(k) = settings.kinds.get(kind) else { return false };
        if !self.has_room(k) {
            return false;
        }
        let held = self.state.leases.values().filter(|l| l.kind == kind && l.phase == Phase::Held).count();
        k.slots.is_none_or(|s| held < s as usize)
    }

    /// A member that's up but whose admission refuses it now (its machine strained, its room unknown), however
    /// many slots it has free.
    fn refusing(&self, settings: &Settings, kind: &str) -> bool {
        !self.state.down.contains_key(kind) && settings.kinds.get(kind).is_some_and(|k| !self.has_room(k))
    }

    /// Once a round: note, per pool, since when every member that's up has refused for room (none up counts too).
    pub fn note_room(&mut self, settings: &Settings, now: Timestamp) {
        for p in settings.pools.values() {
            let short = p
                .members
                .iter()
                .filter(|m| !self.state.down.contains_key(&m.kind))
                .all(|m| self.refusing(settings, &m.kind));
            if !short {
                self.room_short_since.remove(&p.name);
            } else {
                self.room_short_since.entry(p.name.clone()).or_insert(now);
            }
        }
    }

    /// When a pool's member that's down gets its `lease.queue`: how long the pool's requests must have waited, and
    /// whether it may be woken at all now. Only the lowest-tier member that's down (a higher one once every lower
    /// one is up), and only while every member that's up is unusable. A member with `wakeable: false` is passed over:
    /// waking can't bring it back (sc-10880: a memory gate held docspring-dev down for hours, and the paused box a
    /// tier above it was never woken). Members full of holders free a slot soon, so the
    /// wait is `overflow_after`; when every member that's up has refused for room for ROOM_HOLD, nothing will free,
    /// so the wait is ROOM_HOLD. None: the kind isn't a down pool member.
    pub fn wake_rule(&self, settings: &Settings, kind: &str, now: Timestamp) -> Option<(SignedDuration, bool)> {
        let wakeable = |k: &str| settings.kinds.get(k).is_none_or(|k| k.wakeable);
        if !self.state.down.contains_key(kind) || !wakeable(kind) {
            return None;
        }
        let p = settings.pools.values().find(|p| p.members.iter().any(|m| m.kind == kind))?;
        let tier = settings.tier_in(&p.name, kind).unwrap_or(0);
        let down = |k: &str| self.state.down.contains_key(k);
        let lower_down = p.members.iter().any(|m| m.tier < tier && down(&m.kind) && wakeable(&m.kind));
        let up_full = p.members.iter().filter(|m| !down(&m.kind)).all(|m| !self.free(settings, &m.kind));
        let short = self.room_short_since.get(&p.name).is_some_and(|t| now.duration_since(*t) >= ROOM_HOLD);
        let after = if short { ROOM_HOLD.min(p.overflow_after) } else { p.overflow_after };
        Some((after, !lower_down && up_full))
    }

    /// Kinds marked down with `up_when_node_back` whose node is online again after being offline for
    /// [`NODE_OFF_FOR`] since the mark: marked up here, and returned with their node so the runner can say so. Online
    /// is the control plane's word, from the node's own connection, so nothing else can claim it. A mark made while
    /// the node is online (a running box taken out by hand) stays until the node has been offline that long; a node
    /// back sooner starts the wait again.
    pub fn nodes_back(&mut self, settings: &Settings, fleet: &FleetView, now: Timestamp) -> Vec<(String, String)> {
        let mut back = vec![];
        for k in settings.kinds.values() {
            let (Some(node), true) = (&k.up_when_node_back, self.state.down.contains_key(&k.name)) else {
                self.state.down_quiet.remove(&k.name);
                self.state.down_offline_since.remove(&k.name);
                continue;
            };
            if !fleet.online.contains(node) {
                let since = *self.state.down_offline_since.entry(k.name.clone()).or_insert(now);
                if now.duration_since(since) >= NODE_OFF_FOR {
                    self.state.down_quiet.insert(k.name.clone());
                }
            } else {
                self.state.down_offline_since.remove(&k.name);
                if self.state.down_quiet.remove(&k.name) {
                    self.state.down.remove(&k.name);
                    back.push((k.name.clone(), node.clone()));
                }
            }
        }
        back
    }

    pub fn set_room(&mut self, verdicts: BTreeMap<String, (String, Option<String>)>) {
        self.room_checked = verdicts.iter().map(|(k, (m, _))| (k.clone(), m.clone())).collect();
        self.no_room = verdicts.into_iter().filter_map(|(k, (_, why))| why.map(|w| (k, w))).collect();
    }

    pub fn get(&self, id: u64) -> Option<&Lease> {
        self.state.leases.get(&id)
    }

    /// Whether lease `id` with fencing number `fence` still holds, at `now`, and if not, why not, in words.
    pub fn check(&self, id: u64, fence: u64, now: Timestamp) -> Result<(), String> {
        let Some(l) = self.state.leases.get(&id) else {
            return Err(match self.ended(id) {
                Some(_) => format!("lease #{id} has ended"),
                None => format!("no lease #{id}"),
            });
        };
        match (l.phase, l.fence, l.expires_at) {
            (Phase::Held, Some(f), _) if f != fence => Err(format!("lease #{id}'s fencing number is {f}, not {fence}")),
            (Phase::Held, Some(_), Some(e)) if e <= now => Err(format!("lease #{id} ran out at {e}")),
            (Phase::Held, Some(_), _) => Ok(()),
            (Phase::Held, None, _) => Err(format!("lease #{id} started before fencing numbers: it has none")),
            _ => Err(format!("lease #{id} isn't held")),
        }
    }

    pub fn ended(&self, id: u64) -> Option<&Ended> {
        self.state.ended.iter().rev().find(|e| e.lease.id == id)
    }

    /// Take a request: a new lease asking, waiting or held, or the holder's own live lease on the same claim.
    pub fn acquire(
        &mut self,
        settings: &Settings,
        req: Request,
        now: Timestamp,
    ) -> Result<(u64, Vec<Change>), Refusal> {
        let invalid = |s: String| Refusal::Invalid(s);
        let kind = settings.kinds.get(&req.kind).ok_or_else(|| {
            let known: Vec<&str> = settings.kinds.keys().map(String::as_str).collect();
            invalid(if known.is_empty() {
                format!("no kind of lease is called '{}': this authority has none set up", req.kind)
            } else {
                format!("no kind of lease is called '{}' (kinds: {})", req.kind, known.join(", "))
            })
        })?;
        let reason = req.reason.trim().to_string();
        if reason.chars().count() < 4 || reason.chars().count() > MAX_REASON || reason.chars().any(char::is_control) {
            return Err(invalid(format!("give a reason: one line of 4 to {MAX_REASON} characters")));
        }
        if !req.holder.contains('@') {
            return Err(invalid("the caller isn't <tab>@<node>".into()));
        }
        if req.priority && !settings.may_jump(&req.holder) {
            return Err(invalid(format!(
                "{} may not ask for priority: the leases settings' `priority:` list doesn't name it. Ask without \
                 --priority to wait in line",
                req.holder
            )));
        }
        let payload = kind.check_payload(req.payload.as_ref()).map_err(invalid)?;
        if let (Some(p), Some(fields)) = (payload.as_ref(), self.state.accepts.get(&kind.name)) {
            for (field, a) in fields {
                let Some(v) = p.get(field).and_then(Value::as_str) else { continue };
                if !a.values.iter().any(|x| x == v) {
                    let takes =
                        if a.values.is_empty() { "none at the moment".to_string() } else { a.values.join(", ") };
                    return Err(invalid(format!(
                        "{} can't apply {field} '{v}': it takes {takes} (`fleetlayer lease list --kind {}` shows them)",
                        kind.name, kind.name
                    )));
                }
            }
        }
        let key = payload.as_ref().map(payload_key);
        let ttl = match req.ttl {
            Some(t) if t > kind.max_ttl => {
                return Err(invalid(format!(
                    "--ttl {} is longer than {}'s limit ({})",
                    words(t),
                    kind.name,
                    words(kind.max_ttl)
                )));
            }
            Some(t) => t,
            None if req.ttl_max => kind.max_ttl,
            None => kind.ttl,
        };
        // A kind's idle is a cap: a request can ask for less, never more (#4901 held docspring-dev's only heavy slot
        // for two idle hours against its half-hour, with five waiting).
        let (idle, idle_asked_secs) = match req.idle {
            Some(i) if i > kind.idle => (kind.idle, Some(i.as_secs())),
            Some(i) => (i, None),
            None => (kind.idle, None),
        };
        let is_script = req.holder.starts_with("-@");
        let tie = match (req.tie, req.fallback_pid) {
            (Some(Tie::Session), Some(pid)) if is_script => Tie::Process { pid },
            (Some(Tie::Session), None) if is_script => {
                return Err(invalid(
                    "this caller isn't in a session its node knows: give the process with --pid".into(),
                ));
            }
            (Some(t), _) => t,
            (None, Some(pid)) if is_script => Tie::Process { pid },
            (None, _) if is_script => {
                return Err(invalid(
                    "this caller isn't in a session its node knows: give the process with --pid".into(),
                ));
            }
            (None, _) => Tie::Session,
        };
        // Under `ttl: session`, a session's lease lasts while the session works; a script's keeps its TTL, and so does a
        // session's that asked for one.
        let session_long = kind.session_long && matches!(tie, Tie::Session) && req.ttl.is_none() && !req.ttl_max;
        let request_key = match req.request_key.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(k) if k.chars().count() > MAX_REQUEST_KEY || k.chars().any(char::is_control) => {
                return Err(invalid(format!("a request key is one line of at most {MAX_REQUEST_KEY} characters")));
            }
            Some(k) => Some(k.to_string()),
        };
        // Asking again with the same request key (the caller's retry after its connection dropped) gets the same
        // lease, in its place in line or held if it started meanwhile.
        if let Some(rk) = &request_key
            && let Some(l) = self.state.leases.values().find(|l| {
                l.holder == req.holder && l.kind == kind.name && l.request_key.as_deref() == Some(rk.as_str())
            })
        {
            return Ok((l.id, vec![]));
        }
        // Asking twice for the same claim gets the lease you have, unless it's tied to a process: a lease tied to a
        // process is that process's, so another process of the same session waits its turn (two merge scripts in one
        // session each held main-merge at once, 3 Dec 2026).
        let same_owner = |l: &Lease| match (&tie, &l.tie) {
            (Tie::Process { pid: a }, Tie::Process { pid: b }) => a == b,
            (Tie::Process { .. }, _) | (_, Tie::Process { .. }) => false,
            _ => true,
        };
        if key.is_some()
            && let Some(l) = self
                .state
                .leases
                .values()
                .find(|l| l.holder == req.holder && l.kind == kind.name && l.payload_key == key && same_owner(l))
        {
            return Ok((l.id, vec![]));
        }
        // A kind marked down starts nothing until it's marked up. Asked for by name, a request waits only when the
        // kind's lease.queue tells someone to start it (`alert_wait_after`); otherwise it would wait for nothing, so
        // it's refused now with what to ask for instead (sc-9071: a request for a paused box waited until its caller
        // gave up). A pool's place waits, as the pool's overflow starts its members.
        if req.pool.is_none()
            && kind.alert_wait_after.is_none()
            && let Some(d) = self.state.down.get(&kind.name)
        {
            let instead = match settings.pools.values().find(|p| p.members.iter().any(|m| m.kind == kind.name)) {
                Some(p) => format!("ask for its pool instead (`{}`), which takes whichever member is up", p.name),
                None => format!(
                    "nothing starts it on request: wait until it's marked up (`fleetlayer lease kind up {}`)",
                    kind.name
                ),
            };
            return Err(Refusal::Down(format!(
                "{} is down since {} ({}): {instead}",
                kind.name,
                short(d.since),
                d.reason
            )));
        }
        if let Some(max) = kind.max_per_holder {
            let n = self.state.leases.values().filter(|l| l.holder == req.holder && l.kind == kind.name).count();
            if n >= max as usize {
                return Err(invalid(format!("{} holds {n} {} leases already, the most it may", req.holder, kind.name)));
            }
        }
        let id = self.state.next_id;
        self.state.next_id += 1;
        let lease = Lease {
            id,
            kind: kind.name.clone(),
            group: kind.group_of(payload.as_ref()),
            payload,
            payload_key: key,
            reason,
            holder: req.holder.clone(),
            detached_since: matches!(tie, Tie::Process { .. }).then_some(now),
            tie,
            phase: if kind.approval { Phase::Asking } else { Phase::Waiting },
            requested_at: now,
            started_at: None,
            expires_at: None,
            ttl_secs: ttl.as_secs(),
            idle_secs: idle.as_secs(),
            session_long,
            idle_asked_secs,
            approval: None,
            request_key,
            priority: req.priority,
            bound: req.wait && !kind.approval,
            attached: 0,
            missing_since: None,
            rested_secs: 0,
            resting_since: None,
            behind_idle: false,
            events: None,
            pool: req.pool.clone(),
            fence: None,
            applied_at: None,
        };
        self.state.leases.insert(id, lease);
        let mut changes = self.promote(settings, now);
        for c in &mut changes {
            if let Change::Started { lease, in_call, .. } = c
                && lease.id == id
            {
                *in_call = true;
            }
        }
        let l = &self.state.leases[&id];
        if l.phase == Phase::Waiting && !req.wait {
            let group = l.group.clone();
            let holders = self.holders_in(&kind.name, group.as_deref(), Some(&req.holder));
            let waiting = self.waiting_in(&kind.name, group.as_deref()).len().saturating_sub(1);
            self.state.leases.remove(&id);
            let no_room = (!self.has_room(kind)).then(|| {
                self.why_no_room(&kind.name).unwrap_or_else(|| "its machine's room hasn't been read yet".into())
            });
            return Err(Refusal::Busy { holders, waiting, no_room });
        }
        Ok((id, changes))
    }

    /// The holders a lease waits for: of its whole kind, or of its group (the value of the kind's `per` field).
    /// As its own holder may read them: with the reasons of holders on its machine.
    pub fn holders_for(&self, id: u64) -> Vec<String> {
        let Some(l) = self.state.leases.get(&id) else { return vec![] };
        self.holders_in(&l.kind, l.group.as_deref(), Some(&l.holder))
    }

    /// `<holder> since <time>` for each held lease of a kind, or of one group of it, with `: <reason>` for holders on
    /// the same machine as `reader` (sc-10309): a lease's reason is its holder's, and these lines reach other people's
    /// agents (a refusal, a waiting line, the plugin's status). None: no reasons at all.
    fn holders_in(&self, kind: &str, group: Option<&str>, reader: Option<&str>) -> Vec<String> {
        let node_of = |who: &str| who.rsplit_once('@').map(|(_, n)| n.to_string());
        let near = |holder: &str| reader.is_some_and(|r| node_of(r).is_some() && node_of(r) == node_of(holder));
        self.state
            .leases
            .values()
            .filter(|l| l.kind == kind && l.phase == Phase::Held && in_group(l, group))
            .map(|l| {
                // Never another lease's ID: a script reading a waiting line for its own lease's ID could take it.
                let since = format!("{} since {}", l.holder, short(l.started_at.unwrap_or(l.requested_at)));
                if near(&l.holder) { format!("{since}: {}", l.reason) } else { since }
            })
            .collect()
    }

    /// When the latest of a kind's (or group's) current holders took its slot.
    fn last_handover(&self, kind: &str, group: Option<&str>) -> Option<Timestamp> {
        self.state
            .leases
            .values()
            .filter(|l| l.kind == kind && l.phase == Phase::Held && in_group(l, group))
            .filter_map(|l| l.started_at)
            .max()
    }

    /// A kind's waiting leases, first in line first.
    pub fn waiting(&self, kind: &str) -> Vec<&Lease> {
        self.waiting_in(kind, None)
    }

    /// The leases waiting for `kind` (in `group`), in turn: priority requests first, then first come first.
    fn waiting_in(&self, kind: &str, group: Option<&str>) -> Vec<&Lease> {
        let mut w: Vec<&Lease> = self
            .state
            .leases
            .values()
            .filter(|l| l.kind == kind && l.phase == Phase::Waiting && in_group(l, group))
            .collect();
        w.sort_by_key(|l| (!l.priority, l.id));
        w
    }

    /// Where a waiting lease is in its queue (1: next): its kind's, or its group's when the kind counts `per` a field.
    pub fn position(&self, id: u64) -> Option<usize> {
        let l = self.state.leases.get(&id)?;
        if l.phase != Phase::Waiting {
            return None;
        }
        self.waiting_in(&l.kind, l.group.as_deref()).iter().position(|w| w.id == id).map(|p| p + 1)
    }

    /// The access policy allowed an asking lease: it joins the queue.
    pub fn approved(&mut self, settings: &Settings, id: u64, now: Timestamp) -> Vec<Change> {
        if let Some(l) = self.state.leases.get_mut(&id)
            && l.phase == Phase::Asking
        {
            l.phase = Phase::Waiting;
            l.approval = None;
            // It waits in the queue now, ahead of anyone who asked after it.
            return self.promote(settings, now);
        }
        vec![]
    }

    /// The access policy refused an asking lease, or it's still waiting for the person (`pending`).
    pub fn asked(&mut self, id: u64, pending: Option<String>, refused: Option<String>, now: Timestamp) -> Vec<Change> {
        match refused {
            Some(why) => self.end(id, EndReason::Refused, Some(why), None, now).into_iter().collect(),
            None => {
                if let Some(l) = self.state.leases.get_mut(&id) {
                    l.approval = pending;
                }
                vec![]
            }
        }
    }

    /// End a lease the caller no longer needs (another of its `--or` kinds started, or it stopped waiting):
    /// cancelled while it waited, or released if it had started. `detail` says why.
    pub fn withdraw(&mut self, settings: &Settings, id: u64, detail: &str, now: Timestamp) -> Vec<Change> {
        let Some(l) = self.state.leases.get(&id) else { return vec![] };
        let why = if l.phase == Phase::Held { EndReason::Released } else { EndReason::Cancelled };
        // One that started in the same moment as the caller's other choice: its wait was the same wait.
        if l.phase == Phase::Held {
            self.state.waits.retain(|w| w.lease != id);
        }
        let mut changes: Vec<Change> = self.end(id, why, Some(detail.to_string()), None, now).into_iter().collect();
        changes.extend(self.promote(settings, now));
        changes
    }

    /// End a lease for a person the access policy lets close its holder's session (`by`, `person:<handle>`), held or
    /// waiting: the authority has checked that. Its holder is told who.
    pub fn end_for_person(
        &mut self,
        settings: &Settings,
        id: u64,
        by: &str,
        now: Timestamp,
    ) -> Result<Vec<Change>, String> {
        if !self.state.leases.contains_key(&id) {
            return Err(match self.ended(id) {
                Some(_) => format!("lease #{id} has already ended"),
                None => format!("no lease #{id}"),
            });
        }
        let who = by.strip_prefix("person:").unwrap_or(by);
        let detail = format!("by {who}");
        let mut changes: Vec<Change> =
            self.end(id, EndReason::EndedByPerson, Some(detail), Some(by.to_string()), now).into_iter().collect();
        changes.extend(self.promote(settings, now));
        Ok(changes)
    }

    /// End a lease on its holder's (or the authority's admin's) request. `caller` must be on the holder's node, or
    /// `None` for the admin.
    pub fn release(
        &mut self,
        settings: &Settings,
        id: u64,
        caller: Option<&str>,
        now: Timestamp,
    ) -> Result<Vec<Change>, String> {
        // Only its holder may release a lease (a script on its node counts as the holder `-@<node>`); the node's own
        // admin (no caller) may release any.
        let mine = |holder: &str| {
            caller.is_none_or(|c| {
                c == holder
                    || (holder.starts_with("-@")
                        && c.rsplit_once('@').map(|(_, n)| n) == holder.rsplit_once('@').map(|(_, n)| n))
            })
        };
        let Some(l) = self.state.leases.get(&id) else {
            // Releasing your own lease that already ended is fine: your work is done either way.
            return match self.ended(id) {
                Some(e) if mine(&e.lease.holder) => Ok(vec![]),
                Some(e) => Err(format!("lease #{id} was {}'s, not yours (it has ended)", e.lease.holder)),
                None => Err(format!("no lease #{id}")),
            };
        };
        if !mine(&l.holder) {
            return Err(format!("lease #{id} is {}'s: only its holder may release it", l.holder));
        }
        let mut changes: Vec<Change> =
            self.end(id, EndReason::Released, None, caller.map(str::to_string), now).into_iter().collect();
        changes.extend(self.promote(settings, now));
        Ok(changes)
    }

    /// A connection now keeps this lease (a `--wait` caller, a keeper). False if there's no such live lease.
    pub fn attach(&mut self, id: u64) -> bool {
        match self.state.leases.get_mut(&id) {
            Some(l) => {
                l.attached += 1;
                l.detached_since = None;
                true
            }
            None => false,
        }
    }

    /// A connection that kept this lease closed.
    pub fn detach(&mut self, settings: &Settings, id: u64, now: Timestamp) -> Vec<Change> {
        let Some(l) = self.state.leases.get_mut(&id) else { return vec![] };
        l.attached = l.attached.saturating_sub(1);
        if l.attached > 0 {
            return vec![];
        }
        // A process-tied lease, or a keyed request in line, keeps its place for a grace: its caller may come back.
        if matches!(l.tie, Tie::Process { .. }) || (l.phase == Phase::Waiting && l.request_key.is_some()) {
            l.detached_since = Some(now);
            return vec![];
        }
        if l.phase == Phase::Waiting && l.bound {
            let mut changes: Vec<Change> = self.end(id, EndReason::Cancelled, None, None, now).into_iter().collect();
            changes.extend(self.promote(settings, now));
            return changes;
        }
        vec![]
    }

    /// Every check that depends on time and on the fleet: TTLs, holders that died, approvals nobody gave, and the
    /// queue moving up. `fleet` is None when it couldn't be read: sessions are then left alone.
    pub fn tick(&mut self, settings: &Settings, fleet: Option<&FleetView>, now: Timestamp) -> Vec<Change> {
        let mut ending: Vec<(u64, EndReason)> = vec![];
        for l in self.state.leases.values_mut() {
            if !settings.kinds.contains_key(&l.kind) && l.phase != Phase::Held {
                ending.push((l.id, EndReason::KindRemoved));
                continue;
            }
            // Its kind no longer says `ttl: session`: it gets the kind's TTL from now.
            if l.session_long
                && let Some(k) = settings.kinds.get(&l.kind)
                && !k.session_long
            {
                l.session_long = false;
                l.ttl_secs = k.ttl.as_secs();
                if l.phase == Phase::Held {
                    l.expires_at = Some(now + k.ttl);
                }
            }
            if l.phase == Phase::Held && l.expires_at.is_some_and(|e| e <= now) {
                ending.push((l.id, EndReason::Expired));
                continue;
            }
            if l.phase == Phase::Asking && l.requested_at + ASK_LIMIT <= now {
                ending.push((l.id, EndReason::NotApproved));
                continue;
            }
            // In line only while its caller waits, and nobody has waited on it for the grace: the caller was killed
            // (or gave up), and its place mustn't hold up the line or take a slot nobody uses.
            if l.phase == Phase::Waiting
                && l.bound
                && l.attached == 0
                && l.detached_since.is_some_and(|d| d + WAIT_GRACE <= now)
            {
                ending.push((l.id, EndReason::Cancelled));
                continue;
            }
            match l.tie {
                Tie::Process { .. } => {
                    if l.attached == 0 && l.detached_since.is_some_and(|d| d + PROCESS_GRACE <= now) {
                        ending.push((l.id, EndReason::ProcessGone));
                    }
                }
                Tie::Session => {
                    let Some(f) = fleet else { continue };
                    let node = l.holder_node().to_string();
                    let tab = l.holder_tab().to_string();
                    let (gone, grace) = if !f.online.contains(&node) {
                        (Some(EndReason::NodeGone), NODE_GRACE)
                    } else if !f.sessions.contains_key(&(node.clone(), tab.clone())) {
                        (Some(EndReason::SessionGone), SESSION_GRACE)
                    } else {
                        (None, SignedDuration::ZERO)
                    };
                    match gone {
                        Some(why) => {
                            let since = *l.missing_since.get_or_insert(now);
                            if since + grace <= now {
                                ending.push((l.id, why));
                            }
                        }
                        None => {
                            l.missing_since = None;
                            let s = &f.sessions[&(node, tab)];
                            // Held-but-idle time: held while its session rests, which is room nobody uses.
                            // (Not for a session-long lease: resting between events is what its session does.)
                            if l.phase == Phase::Held && !l.session_long {
                                match (s.resting, l.resting_since) {
                                    (true, None) => {
                                        let from = s.since.unwrap_or(now).max(l.started_at.unwrap_or(now));
                                        l.resting_since = Some(from);
                                    }
                                    (false, Some(from)) => {
                                        l.rested_secs += now.duration_since(from).as_secs().max(0);
                                        l.resting_since = None;
                                    }
                                    _ => {}
                                }
                            }
                            // A session-long lease outlasts rests (its session waits for events between turns) and
                            // ends only when its session is stalled on the person.
                            let (rested, limit, why) = if l.session_long {
                                let stalled = settings
                                    .kinds
                                    .get(&l.kind)
                                    .map_or(crate::settings::DEFAULT_STALLED_AFTER, |k| k.stalled_after);
                                (s.blocked, stalled, EndReason::Stalled)
                            } else {
                                (s.resting, SignedDuration::from_secs(l.idle_secs), EndReason::Idle)
                            };
                            if l.phase == Phase::Held
                                && rested
                                && let Some(since) = s.since
                            {
                                let from = since.max(l.started_at.unwrap_or(since));
                                if from + limit <= now {
                                    ending.push((l.id, why));
                                }
                            }
                        }
                    }
                }
            }
        }
        // A wait behind a resting holder isn't one more room would have saved.
        let resting_kinds: std::collections::HashSet<String> = self
            .state
            .leases
            .values()
            .filter(|l| l.phase == Phase::Held && l.resting_since.is_some())
            .map(|l| l.kind.clone())
            .collect();
        for l in self.state.leases.values_mut().filter(|l| l.phase == Phase::Waiting) {
            if resting_kinds.contains(&l.kind) {
                l.behind_idle = true;
            }
        }
        let mut changes: Vec<Change> = vec![];
        for (id, why) in ending {
            changes.extend(self.end(id, why, None, None, now));
        }
        changes.extend(self.promote(settings, now));
        let keep = now - WAITS_KEEP;
        while self.state.waits.front().is_some_and(|w| w.started_at < keep) || self.state.waits.len() > WAITS_MAX {
            self.state.waits.pop_front();
        }
        let cutoff = now - ENDED_KEEP;
        while self.state.ended.front().is_some_and(|e| e.ended_at < cutoff) || self.state.ended.len() > ENDED_MAX {
            self.state.ended.pop_front();
        }
        changes
    }

    /// Start waiting leases while their kind has room, first in line first; a full kind starts nobody behind its
    /// first.
    fn promote(&mut self, settings: &Settings, now: Timestamp) -> Vec<Change> {
        let mut changes = vec![];
        // Each lease's group from the settings now, so a kind that starts counting `per` a field (or renames it)
        // counts the leases it already has.
        for l in self.state.leases.values_mut() {
            if let Some(kind) = settings.kinds.get(&l.kind) {
                l.group = kind.group_of(l.payload.as_ref());
            }
        }
        for kind in settings.kinds.values() {
            // A kind that admits by headroom starts nobody while its machine has no room: held leases run on.
            if !self.has_room(kind) {
                continue;
            }
            // First in line first, within each group (the whole kind, unless it counts slots `per` a field): one that
            // can't start keeps everyone behind it in its group waiting, and other groups go ahead.
            let waiting: Vec<(u64, Option<String>)> =
                self.waiting(&kind.name).iter().map(|l| (l.id, l.group.clone())).collect();
            let mut full: Vec<Option<String>> = vec![];
            for (id, group) in waiting {
                if full.contains(&group) {
                    continue;
                }
                // A pool's place in a higher tier that can't start here yet: it doesn't hold up those behind it.
                if self.state.leases.get(&id).is_some_and(|l| !self.eligible(settings, l, now)) {
                    continue;
                }
                // Its caller stopped waiting on it a while ago (it died, or is still reconnecting after a restart): it
                // keeps its place, and the slot goes to someone who's there. Back within the grace, it's next again.
                if self.state.leases.get(&id).is_some_and(|l| {
                    l.bound && l.attached == 0 && l.detached_since.is_some_and(|d| d + AWAY_PASSED_OVER <= now)
                }) {
                    continue;
                }
                let held = self
                    .state
                    .leases
                    .values()
                    .filter(|l| l.kind == kind.name && l.phase == Phase::Held && in_group(l, group.as_deref()))
                    .count();
                if kind.slots.is_some_and(|s| held >= s as usize) {
                    full.push(group);
                    continue;
                }
                changes.push(self.start(kind, id, now));
            }
        }
        changes
    }

    fn start(&mut self, kind: &Kind, id: u64, now: Timestamp) -> Change {
        let first_of_key = {
            let l = &self.state.leases[&id];
            !self.state.leases.values().any(|o| o.id != id && o.phase == Phase::Held && o.same_claim(l))
        };
        // Never one given before, even by a state file that was lost or started afresh: at least the time in
        // milliseconds, so the numbers keep rising across a new state file as long as the clock does.
        let fence = self.state.last_fence.saturating_add(1).max(u64::try_from(now.as_millisecond()).unwrap_or(0));
        self.state.last_fence = fence;
        let l = self.state.leases.get_mut(&id).expect("listed as waiting");
        l.fence = Some(fence);
        // Only real waits for a slot count: not a lease that started at once, nor one that waited for a person's
        // approval (that's time waiting on someone, not on capacity). Blocked: its caller waited on the call.
        if !kind.approval && now > l.requested_at {
            self.state.waits.push_back(Wait {
                lease: l.id,
                kind: l.kind.clone(),
                requested_at: l.requested_at,
                started_at: now,
                blocked: l.bound,
                behind_idle: l.behind_idle,
            });
        }
        l.phase = Phase::Held;
        l.started_at = Some(now);
        l.expires_at = (!l.session_long).then(|| now + SignedDuration::from_secs(l.ttl_secs));
        l.events = kind.events.clone();
        Change::Started { lease: l.clone(), first_of_key, in_call: false }
    }

    /// The kind's applier says which values it takes for a payload field: a request naming another is refused from
    /// now on. True if that changed anything.
    pub fn accept(
        &mut self,
        settings: &Settings,
        caller: &str,
        (kind, field): (&str, &str),
        values: Vec<String>,
        now: Timestamp,
    ) -> Result<bool, String> {
        let k = settings.kinds.get(kind).ok_or_else(|| format!("no kind of lease is called '{kind}'"))?;
        if !k.applied_by(caller) {
            return Err(format!("{caller} doesn't apply {kind} leases (the kind's `applier:` in the leases settings)"));
        }
        let rule = k.payload.as_ref().ok_or_else(|| format!("{kind} takes no payload"))?;
        let Some(re) = rule.fields.get(field) else {
            return Err(format!("{kind}'s payload has no field '{field}' with a pattern"));
        };
        if values.len() > MAX_ACCEPTED {
            return Err(format!("at most {MAX_ACCEPTED} values"));
        }
        let mut values = values;
        for v in &values {
            if v.is_empty() || v.chars().count() > MAX_ACCEPTED_LEN || !re.is_match(v) {
                return Err(format!("'{v}' isn't a value {kind}'s {field} may take (it must match {})", re.as_str()));
            }
        }
        values.sort();
        values.dedup();
        let fields = self.state.accepts.entry(kind.to_string()).or_default();
        if fields.get(field).is_some_and(|a| a.values == values && a.by == caller) {
            return Ok(false);
        }
        fields.insert(field.to_string(), Accepted { values, by: caller.to_string(), at: now });
        Ok(true)
    }

    /// The kind's applier reports whether it applied a held lease: one it couldn't ends, with its reason, and its
    /// holder is told; one it did is marked applied.
    pub fn applied(
        &mut self,
        settings: &Settings,
        caller: &str,
        id: u64,
        failure: Option<&str>,
        now: Timestamp,
    ) -> Result<Vec<Change>, String> {
        let l = self.state.leases.get(&id).ok_or_else(|| match self.ended(id) {
            Some(e) => format!("lease #{id} has ended ({})", e.why.words()),
            None => format!("no lease #{id}"),
        })?;
        if !settings.kinds.get(&l.kind).is_some_and(|k| k.applied_by(caller)) {
            return Err(format!("{caller} doesn't apply {} leases (the kind's `applier:`)", l.kind));
        }
        if l.phase != Phase::Held {
            return Err(format!("lease #{id} isn't held yet: there's nothing to apply"));
        }
        match failure {
            None => {
                if let Some(l) = self.state.leases.get_mut(&id) {
                    l.applied_at.get_or_insert(now);
                }
                Ok(vec![])
            }
            Some(why) => {
                let why: String = why.trim().chars().filter(|c| !c.is_control()).take(300).collect();
                if why.chars().count() < 4 {
                    return Err("say why it couldn't be applied, in one line".into());
                }
                let mut changes: Vec<Change> =
                    self.end(id, EndReason::NotApplied, Some(why), Some(caller.to_string()), now).into_iter().collect();
                changes.extend(self.promote(settings, now));
                Ok(changes)
            }
        }
    }

    fn end(
        &mut self,
        id: u64,
        why: EndReason,
        detail: Option<String>,
        by: Option<String>,
        now: Timestamp,
    ) -> Option<Change> {
        let mut lease = self.state.leases.remove(&id)?;
        // Its held-but-idle time stops with it.
        if let Some(from) = lease.resting_since.take() {
            lease.rested_secs += now.duration_since(from).as_secs().max(0);
        }
        let was_held = lease.phase == Phase::Held;
        let last_of_key = !self.state.leases.values().any(|o| o.phase == Phase::Held && o.same_claim(&lease));
        let ended = Ended { lease, ended_at: now, why, detail, by };
        self.state.ended.push_back(ended.clone());
        Some(Change::Ended { ended, was_held, last_of_key })
    }

    /// Kinds whose first waiting lease has waited past the kind's `stuck_after`.
    /// Each line that's stuck: its kind (and group, for a kind that counts `per` a field), since when its first has
    /// waited, and who holds what it waits for.
    /// Queues whose first in line has waited past `stuck_after`: the kind, what to call the queue (the kind, or the kind
    /// and its group), since when, and who holds it up.
    pub fn stuck(&self, settings: &Settings, now: Timestamp) -> Vec<(String, String, Timestamp, Vec<String>)> {
        let mut out = vec![];
        for k in settings.kinds.values() {
            let mut seen: Vec<Option<String>> = vec![];
            for l in self.waiting(&k.name) {
                if seen.contains(&l.group) {
                    continue;
                }
                seen.push(l.group.clone());
                // A long queue that keeps moving isn't stuck: count from when the first in line joined or from the
                // last handover of what it waits for, whichever is later.
                let handover = self.last_handover(&k.name, l.group.as_deref());
                let since = handover.map_or(l.requested_at, |h| h.max(l.requested_at));
                if since + k.stuck_after <= now {
                    let what = match &l.group {
                        Some(g) => format!("{} {g}", k.name),
                        None => k.name.clone(),
                    };
                    // The plugin's status reaches whoever may read its machine: no reasons.
                    out.push((k.name.clone(), what, since, self.holders_in(&k.name, l.group.as_deref(), None)));
                }
            }
        }
        out
    }
}

/// Whether a lease counts in a group: every lease when the group is None (a whole kind), and a lease with no group of
/// its own (taken before the kind counted `per` a field, or without that field since a rename) in every group.
fn in_group(l: &Lease, group: Option<&str>) -> bool {
    group.is_none() || l.group.is_none() || l.group.as_deref() == group
}

/// Eight hex digits from the time and the process: unique enough to tell one state file's leases from another's.
fn new_epoch(now: Timestamp) -> String {
    use sha2::Digest;
    let seed = format!("{}:{}:{:?}", now.as_nanosecond(), std::process::id(), std::thread::current().id());
    hex::encode(sha2::Sha256::digest(seed.as_bytes()))[..8].to_string()
}

/// A time to the second, for people.
pub fn short(t: Timestamp) -> String {
    t.round(jiff::Unit::Second).map(|t| t.to_string()).unwrap_or_else(|_| t.to_string())
}

/// `2h`, `1h30m`, `45m`.
pub fn words(d: SignedDuration) -> String {
    let s = d.as_secs();
    let (h, m) = (s / 3600, (s % 3600) / 60);
    match (h, m) {
        (0, m) => format!("{m}m"),
        (h, 0) => format!("{h}h"),
        (h, m) => format!("{h}h{m}m"),
    }
}

/// Kinds seen for the first time with `start_down` are marked down. The first look takes every kind as seen.
pub(crate) fn start_down(engine: &mut Engine, settings: &Settings, now: Timestamp) {
    let Some(known) = engine.state.known_kinds.as_mut() else {
        engine.state.known_kinds = Some(settings.kinds.keys().cloned().collect());
        return;
    };
    for k in settings.kinds.values() {
        if known.insert(k.name.clone())
            && let Some(reason) = &k.start_down
        {
            engine.state.down.entry(k.name.clone()).or_insert_with(|| Down {
                since: now,
                by: "leases.yaml (start_down)".into(),
                reason: reason.clone(),
            });
            tracing::info!(kind = %k.name, "a new kind starts down: {reason}");
        }
    }
}
