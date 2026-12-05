//! A model of a lock from the leases plugin (`plugins/leases`, a kind with one slot) and the fencing numbers that
//! keep a holder whose lease ended from finishing a write (sc-9592).
//!
//! Two holders each take the lock once, check or carry its fencing number, write the thing it guards, and release
//! it. The authority starts the first in line when the lock is free, gives it a fencing number (`max(last + 1, the
//! time in milliseconds)`, as `Engine::start` does), saves its state, and only then tells the holder. Anything may
//! happen between those steps: a lease runs out while its holder is paused and doesn't know (TTL, idle limit, a
//! process that looks gone), a save fails (the runner logs it and goes on), the authority restarts from its state
//! file, or from nothing when the file is lost, and the clock moves on.
//!
//! The thing written either takes any write after a check (`fleetlayer lease check` just before it), or stores the
//! highest fencing number it has seen and refuses a write carrying a lower one. The checker shows the first lets a
//! write from a lease that ended land after the next holder's, and the second never does, as long as a restart that
//! loses some of its state (a failed save, a lost file) comes after the clock has passed every number given before
//! it, which a restart taking longer than a millisecond per lease started just before it ensures.

use stateright::{Model, Property};

/// How the thing the lock guards takes a write.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Guard {
    /// The holder runs `fleetlayer lease check` just before the write; the thing takes any write.
    Check,
    /// The thing stores the highest fencing number it has seen and refuses a lower one.
    Fence,
}

pub struct Leases {
    pub guard: Guard,
    /// The authority may restart before the clock has passed the numbers it gave (a clock that stepped back, or
    /// many leases started in the millisecond before the restart), after losing some of them: a save that failed,
    /// a state file that was lost.
    pub clock_may_lag: bool,
}

/// A held lease, as the authority knows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Held {
    pub holder: usize,
    pub fence: u64,
    /// Which start this was, counted across restarts (not the authority's: the model's, for the properties).
    pub nth: u8,
}

/// What the authority keeps, in memory and in its state file.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct Authority {
    pub held: Option<Held>,
    pub waiting: Vec<usize>,
    pub last_fence: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Holder {
    /// Hasn't asked yet.
    Idle,
    /// Asked, and waits to be told it holds the lock.
    Asked,
    /// Told it holds the lock with this number. It may have ended since without the holder knowing.
    Holding(Held),
    /// Its check passed: the write is on its way.
    Checked(Held),
    /// Wrote, or stopped (a check that failed, a refused write): it releases the lock if it still has it.
    Wrote(Held),
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct State {
    pub clock: u64,
    pub authority: Authority,
    /// The state file: `None` before the first save.
    pub saved: Option<Authority>,
    /// A change not saved yet: the authority tells nobody until it has tried.
    pub unsaved: bool,
    pub holders: Vec<Holder>,
    /// The highest number the thing has stored (with [`Guard::Fence`]).
    pub stored_fence: u64,
    /// The latest start whose write the thing took.
    pub last_write: Option<u8>,
    pub starts: u8,
    pub restarts: u8,
    /// The model's record: every number given, in order.
    pub given: Vec<u64>,
    /// A write from an earlier lease landed after a later lease's write.
    pub stale_write: bool,
    /// The thing refused a write for its number.
    pub refused: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    Ask(usize),
    Start,
    Save,
    SaveFails,
    Tell(usize),
    Check(usize),
    Write(usize),
    Release(usize),
    /// The held lease ends without its holder knowing (TTL, idle limit, its process looked gone).
    RunsOut,
    Tick,
    /// The authority restarts from its state file, or from nothing (`lost`).
    Restart {
        lost: bool,
    },
}

const HOLDERS: usize = 2;
const MAX_CLOCK: u64 = 3;
const MAX_STARTS: u8 = 3;
const MAX_RESTARTS: u8 = 1;

pub const NO_STALE_WRITE: &str = "no write from an ended lease lands after the next holder's";
pub const FENCES_RISE: &str = "each fencing number is higher than every one before it";

impl Model for Leases {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State {
            clock: 0,
            authority: Authority::default(),
            saved: None,
            unsaved: false,
            holders: vec![Holder::Idle; HOLDERS],
            stored_fence: 0,
            last_write: None,
            starts: 0,
            restarts: 0,
            given: vec![],
            stale_write: false,
            refused: false,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        let a = &state.authority;
        for h in 0..HOLDERS {
            match state.holders[h] {
                // asking again after a restart lost the request (the CLI retries with its request key)
                Holder::Idle | Holder::Asked
                    if !a.waiting.contains(&h) && a.held.is_none_or(|held| held.holder != h) =>
                {
                    actions.push(Action::Ask(h))
                }
                _ => {}
            }
            match state.holders[h] {
                Holder::Asked if !state.unsaved && a.held.is_some_and(|held| held.holder == h) => {
                    actions.push(Action::Tell(h))
                }
                Holder::Holding(_) if self.guard == Guard::Check => actions.push(Action::Check(h)),
                Holder::Holding(_) | Holder::Checked(_) => actions.push(Action::Write(h)),
                Holder::Wrote(_) => actions.push(Action::Release(h)),
                _ => {}
            }
        }
        if a.held.is_none() && !a.waiting.is_empty() && state.starts < MAX_STARTS {
            actions.push(Action::Start);
        }
        if state.unsaved {
            actions.push(Action::Save);
            actions.push(Action::SaveFails);
        }
        if a.held.is_some() {
            actions.push(Action::RunsOut);
        }
        if state.clock < MAX_CLOCK {
            actions.push(Action::Tick);
        }
        // A restart can lose numbers given since the last good save (a failed save, a lost file), so the next is
        // new only if the clock has passed them: it has, unless it lags.
        let past = state.given.iter().all(|fence| state.clock > *fence);
        if state.restarts < MAX_RESTARTS && (past || self.clock_may_lag) {
            actions.push(Action::Restart { lost: false });
            actions.push(Action::Restart { lost: true });
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        let mut s = state.clone();
        match action {
            Action::Ask(h) => {
                s.holders[h] = Holder::Asked;
                s.authority.waiting.push(h);
                s.unsaved = true;
            }
            Action::Start => {
                let holder = s.authority.waiting.remove(0);
                let fence = (s.authority.last_fence + 1).max(s.clock);
                s.authority.last_fence = fence;
                s.authority.held = Some(Held { holder, fence, nth: s.starts });
                s.starts += 1;
                s.given.push(fence);
                s.unsaved = true;
            }
            Action::Save => {
                s.saved = Some(s.authority.clone());
                s.unsaved = false;
            }
            Action::SaveFails => s.unsaved = false,
            Action::Tell(h) => s.holders[h] = Holder::Holding(s.authority.held?),
            Action::Check(h) => {
                let Holder::Holding(held) = s.holders[h] else { return None };
                // `Engine::check`: the lease is held, with this number
                s.holders[h] = if s.authority.held == Some(held) { Holder::Checked(held) } else { Holder::Wrote(held) };
            }
            Action::Write(h) => {
                let (Holder::Holding(held) | Holder::Checked(held)) = s.holders[h] else { return None };
                s.holders[h] = Holder::Wrote(held);
                if self.guard == Guard::Fence && held.fence < s.stored_fence {
                    s.refused = true;
                } else {
                    s.stored_fence = s.stored_fence.max(held.fence);
                    if s.last_write.is_some_and(|last| last > held.nth) {
                        s.stale_write = true;
                    }
                    s.last_write = Some(s.last_write.map_or(held.nth, |last| last.max(held.nth)));
                }
            }
            Action::Release(h) => {
                let Holder::Wrote(held) = s.holders[h] else { return None };
                s.holders[h] = Holder::Done;
                if s.authority.held == Some(held) {
                    s.authority.held = None;
                    s.unsaved = true;
                }
            }
            Action::RunsOut => {
                s.authority.held = None;
                s.unsaved = true;
            }
            Action::Tick => s.clock += 1,
            Action::Restart { lost } => {
                s.authority = if lost { Authority::default() } else { s.saved.clone().unwrap_or_default() };
                s.unsaved = false;
                s.restarts += 1;
            }
        }
        Some(s)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(NO_STALE_WRITE, |_, s: &State| !s.stale_write),
            Property::always(FENCES_RISE, |_, s: &State| s.given.windows(2).all(|pair| pair[0] < pair[1])),
            Property::sometimes("two holders think they hold the lock", |_, s: &State| {
                s.holders.iter().filter(|h| matches!(h, Holder::Holding(_) | Holder::Checked(_))).count() == 2
            }),
            Property::sometimes("both holders finish", |_, s: &State| s.holders.iter().all(|h| *h == Holder::Done)),
        ]
    }
}

/// The holders as they appear in diagrams.
const NAMES: [&str; HOLDERS] = ["A", "B"];

/// A run as a Mermaid sequence diagram: the two holders, the authority and the thing the lock guards.
pub fn sequence_diagram(steps: crate::Run<State, Action>) -> String {
    let mut lines = vec![
        "sequenceDiagram".to_string(),
        "    participant A as Holder A".to_string(),
        "    participant L as Leases".to_string(),
        "    participant T as The thing written".to_string(),
        "    participant B as Holder B".to_string(),
    ];
    for pair in steps.windows(2) {
        let (before, after) = (&pair[0].0, &pair[1].0);
        let Some(action) = pair[0].1 else { continue };
        let line = match action {
            Action::Ask(h) => format!("{} ->> L: acquire", NAMES[h]),
            Action::Start => {
                let held = after.authority.held.expect("started");
                format!("Note over L: starts {}'s lease, fencing number {}", NAMES[held.holder], held.fence)
            }
            Action::Tell(h) => format!("L -->> {}: held, fencing number {}", NAMES[h], fence_of(after.holders[h])),
            Action::Check(h) => match after.holders[h] {
                Holder::Checked(_) => format!("{} ->> L: lease check: holds", NAMES[h]),
                _ => format!("{} ->> L: lease check: ended", NAMES[h]),
            },
            Action::Write(h) if after.refused && !before.refused => {
                format!("{} -x T: write with {}: refused", NAMES[h], fence_of(after.holders[h]))
            }
            Action::Write(h) => format!("{} ->> T: write with {}", NAMES[h], fence_of(after.holders[h])),
            Action::Release(h) => format!("{} ->> L: release", NAMES[h]),
            Action::RunsOut => {
                let held = before.authority.held.expect("held");
                format!("Note over L: {}'s lease runs out ({} is paused)", NAMES[held.holder], NAMES[held.holder])
            }
            Action::Restart { lost: false } => "Note over L: restarts from its state file".into(),
            Action::Restart { lost: true } => "Note over L: restarts without its state file".into(),
            Action::SaveFails => "Note over L: saving fails".into(),
            Action::Save | Action::Tick => continue,
        };
        lines.push(format!("    {line}"));
    }
    if steps.last().is_some_and(|(state, _)| state.stale_write) {
        lines.push("    Note over A,B: an ended lease's write landed after the next holder's".into());
    }
    lines.join("\n")
}

fn fence_of(holder: Holder) -> u64 {
    match holder {
        Holder::Holding(held) | Holder::Checked(held) | Holder::Wrote(held) => held.fence,
        _ => 0,
    }
}

/// A lock holder's life, drawn from every state the fixed model reaches (`crate::states`).
pub fn state_diagram() -> String {
    let parts = |s: &State| -> Vec<(u8, &'static str)> {
        let name = |h: &Holder| match h {
            Holder::Idle => "Idle",
            Holder::Asked => "Asked",
            Holder::Holding(_) => "Holding",
            Holder::Checked(_) => "Checked",
            Holder::Wrote(_) => "Wrote",
            Holder::Done => "Done",
        };
        s.holders.iter().enumerate().map(|(i, h)| (i as u8, name(h))).collect()
    };
    let label = |a: &Action| match a {
        Action::Ask(_) => Some("asks for the lock"),
        Action::Tell(_) => Some("told it holds it, with a fencing number"),
        Action::Check(_) => Some("checks it still holds it"),
        Action::Write(_) => Some("writes, with its number"),
        Action::Release(_) => Some("releases it"),
        _ => None,
    };
    let names = [
        ("Idle", "hasn't asked"),
        ("Asked", "waiting for the lock"),
        ("Holding", "holds the lock (it may have run out)"),
        ("Checked", "check passed, writing"),
        ("Wrote", "wrote, or stopped"),
        ("Done", "done"),
    ];
    let model = Leases { guard: Guard::Fence, clock_may_lag: false };
    crate::states::state_machine(&[model], &crate::states::Projection { parts: &parts, label: &label, names: &names })
}
