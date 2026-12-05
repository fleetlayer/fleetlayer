//! A model of the messages a node holds for a session paused for usage (`crates/fleetlayer-node/src/hold.rs`, and
//! `release` in `deliver.rs`). The control plane pauses and un-pauses the session; while it's paused, every message to
//! it is held in `usage-holds.json`; when it carries on, the node hands it what was held, oldest first. A handover can
//! fail for certain (the session went away mid-release). The node may crash at any point, losing what was only in
//! memory; the delivery IDs it has seen are on disk (the local send model's fix), so a message handed over already is
//! never handed over again.
//!
//! Only the control plane's own usage notice passes a hold. A sender also chooses its message's subkind, and may name
//! one that starts with `usage.`, as the control plane's notices do (sc-10032).
//!
//! What must hold: each message reaches the session at most once; once everything has settled, each was delivered or
//! its loss was reported (`usage.dropped`); the session gets its messages in the order they were sent; and nothing a
//! sender sends reaches the session while it's paused.

use stateright::{Model, Property};

pub struct UsageHolds {
    /// A release takes each held message off the disk only once it's handed over, instead of taking the whole list
    /// into memory first.
    pub keep_until_delivered: bool,
    /// A message sent while a release is still handing over the held ones waits behind them, instead of going in at
    /// once ahead of them.
    pub new_wait_behind_release: bool,
    /// A held message that can't be handed over is reported as dropped, instead of only logged.
    pub report_failed: bool,
    /// What passes a hold is a mark only the control plane's notices carry, instead of any delivery whose subkind
    /// starts with `usage.`, which its sender chooses.
    pub pass_by_notice_mark: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct State {
    /// The next message the sender sends.
    pub next: u8,
    pub paused: bool,
    pub pauses: u8,
    /// Held, on disk, oldest first.
    pub held: Vec<u8>,
    /// Being released (on disk with the fix, in memory without it).
    pub draining: bool,
    /// Taken off the disk for a release that hasn't handed them over yet (only without the fix).
    pub releasing: Vec<u8>,
    /// Handed over, but not yet taken off the disk (only with the fix).
    pub in_hand: Option<u8>,
    /// What reached the session, in order.
    pub delivered: Vec<u8>,
    /// Delivery IDs the node has seen (on disk).
    pub seen: Vec<u8>,
    /// Reported as dropped.
    pub reported: Vec<u8>,
    pub crashes: u8,
    /// A sender's message reached the session while it was paused.
    pub leaked: bool,
    /// The control plane's notice reached the session while it was paused.
    pub noticed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    /// The sender sends the next message.
    Send,
    /// The sender sends the next message with a subkind starting with `usage.`.
    SendAsUsage,
    /// The control plane tells the paused session it's paused.
    Notice,
    Pause,
    /// The session carries on: its held messages are released.
    Carry,
    /// The release hands the oldest held message over.
    Hand,
    /// The release can't hand it over: the session went away.
    Fail,
    /// The release takes the message it handed over off the disk.
    Forget,
    /// The node crashes and starts again.
    Crash,
}

const MESSAGES: u8 = 3;
const MAX_PAUSES: u8 = 2;
const MAX_CRASHES: u8 = 1;

pub const AT_MOST_ONCE: &str = "each message reaches the session at most once";
pub const NOTHING_LOST_UNSAID: &str = "each message is delivered or reported dropped";
pub const IN_ORDER: &str = "the session gets its messages in the order they were sent";
pub const HOLD_KEPT: &str = "nothing a sender sends reaches the session while it's paused";

impl State {
    /// The message the release hands over next.
    fn front(&self, keep: bool) -> Option<u8> {
        if keep { self.held.first().copied() } else { self.releasing.first().copied() }
    }

    fn settled(&self) -> bool {
        self.next == MESSAGES
            && !self.paused
            && !self.draining
            && self.held.is_empty()
            && self.releasing.is_empty()
            && self.in_hand.is_none()
    }
}

impl Model for UsageHolds {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State {
            next: 0,
            paused: false,
            pauses: 0,
            held: vec![],
            draining: false,
            releasing: vec![],
            in_hand: None,
            delivered: vec![],
            seen: vec![],
            reported: vec![],
            crashes: 0,
            leaked: false,
            noticed: false,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if state.next < MESSAGES {
            actions.push(Action::Send);
        }
        if !state.paused && state.pauses < MAX_PAUSES {
            actions.push(Action::Pause);
        }
        if state.paused {
            actions.push(Action::Carry);
        }
        if state.draining && !state.paused {
            if state.in_hand.is_some() {
                actions.push(Action::Forget);
            } else if state.front(self.keep_until_delivered).is_some() {
                actions.push(Action::Hand);
                actions.push(Action::Fail);
            }
        }
        if state.crashes < MAX_CRASHES {
            actions.push(Action::Crash);
        }
        // after the others, so the shortest runs that break the other rules stay the ones drawn on the internals page
        if state.next < MESSAGES {
            actions.push(Action::SendAsUsage);
        }
        if state.paused && !state.noticed {
            actions.push(Action::Notice);
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        let mut next = state.clone();
        let keep = self.keep_until_delivered;
        match action {
            Action::Send | Action::SendAsUsage => {
                let m = state.next;
                next.next += 1;
                let behind = self.new_wait_behind_release && state.draining;
                let passes = action == Action::SendAsUsage && !self.pass_by_notice_mark;
                if (state.paused || behind) && !passes {
                    next.held.push(m);
                } else {
                    next.delivered.push(m);
                    next.seen.push(m);
                    next.leaked |= state.paused;
                }
            }
            Action::Notice => next.noticed = true,
            Action::Pause => {
                next.paused = true;
                next.pauses += 1;
            }
            Action::Carry => {
                next.paused = false;
                if !keep {
                    next.releasing.append(&mut next.held);
                }
                next.draining = true;
            }
            Action::Hand | Action::Fail => {
                let m = state.front(keep)?;
                if action == Action::Hand && !state.seen.contains(&m) {
                    next.delivered.push(m);
                    next.seen.push(m);
                }
                if action == Action::Fail && self.report_failed {
                    next.reported.push(m);
                }
                if keep && action == Action::Hand {
                    next.in_hand = Some(m);
                } else if keep {
                    next.held.remove(0);
                } else {
                    next.releasing.remove(0);
                }
            }
            Action::Forget => {
                next.held.remove(0);
                next.in_hand = None;
            }
            Action::Crash => {
                next.crashes += 1;
                next.releasing.clear();
                next.in_hand = None;
                // without the fix the release was only in memory; with it, the next pause list resumes it
                if !keep {
                    next.draining = false;
                }
            }
        }
        // a release with nothing left to hand over is done
        let left = if keep { !next.held.is_empty() } else { !next.releasing.is_empty() };
        if next.draining && !left && next.in_hand.is_none() {
            next.draining = false;
        }
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(AT_MOST_ONCE, |_, s: &State| {
                (0..MESSAGES).all(|m| s.delivered.iter().filter(|d| **d == m).count() <= 1)
            }),
            Property::always(NOTHING_LOST_UNSAID, |_, s: &State| {
                !s.settled() || (0..MESSAGES).all(|m| s.delivered.contains(&m) || s.reported.contains(&m))
            }),
            Property::always(IN_ORDER, |_, s: &State| s.delivered.windows(2).all(|w| w[0] < w[1])),
            Property::always(HOLD_KEPT, |_, s: &State| !s.leaked),
            Property::sometimes("a notice reaches the paused session", |_, s: &State| s.noticed),
            Property::sometimes("all delivered after a pause", |_, s: &State| {
                s.settled() && s.pauses > 0 && s.delivered.len() == MESSAGES as usize
            }),
        ]
    }
}

/// A run as a Mermaid sequence diagram: the sender, the node and the session.
pub fn sequence_diagram(steps: crate::Run<State, Action>) -> String {
    let mut lines = vec![
        "sequenceDiagram".to_string(),
        "    participant S as Sender".to_string(),
        "    participant N as Node".to_string(),
        "    participant A as Paused session".to_string(),
    ];
    let name = |m: u8| format!("message {}", m + 1);
    for pair in steps.windows(2) {
        let (before, after) = (&pair[0].0, &pair[1].0);
        let Some(action) = pair[0].1 else { continue };
        let line = match action {
            Action::Send if after.delivered.len() > before.delivered.len() => {
                format!("S ->> A: {} goes in at once", name(before.next))
            }
            Action::Send => format!("S ->> N: {}, held", name(before.next)),
            Action::SendAsUsage if after.leaked && !before.leaked => {
                format!("S ->> A: {}, sent as usage.paused, goes in past the hold", name(before.next))
            }
            Action::SendAsUsage if after.delivered.len() > before.delivered.len() => {
                format!("S ->> A: {}, sent as usage.paused, goes in at once", name(before.next))
            }
            Action::SendAsUsage => format!("S ->> N: {}, sent as usage.paused, held", name(before.next)),
            Action::Notice => "Note over N,A: Fleetlayer's notice that it's paused passes the hold".into(),
            Action::Pause => "Note over N,A: the session is paused for usage".into(),
            Action::Carry => "Note over N,A: the session carries on: its held messages are released".into(),
            Action::Hand if after.delivered.len() > before.delivered.len() => {
                format!("N ->> A: {} (held)", name(*after.delivered.last().expect("delivered")))
            }
            Action::Hand => "Note over N: handed over already, so skipped".into(),
            Action::Fail if after.reported.len() > before.reported.len() => {
                format!(
                    "Note over N: {} can't be handed over: reported dropped",
                    name(*after.reported.last().expect("reported"))
                )
            }
            Action::Fail => "Note over N: a held message can't be handed over: only logged".into(),
            Action::Forget => "Note over N: takes it off the disk".into(),
            Action::Crash => "Note over N: crashes and starts again".into(),
        };
        lines.push(format!("    {line}"));
    }
    if let Some((last, _)) = steps.last() {
        for m in 0..MESSAGES {
            if last.delivered.iter().filter(|d| **d == m).count() > 1 {
                lines.push(format!("    Note over S,A: the session got {} twice", name(m)));
            }
        }
        if last.leaked {
            lines.push("    Note over S,A: a paused session got a sender's message, and spends usage on it".into());
        }
        if last.delivered.windows(2).any(|w| w[0] > w[1]) {
            lines.push("    Note over S,A: the session got a newer message before an older one".into());
        }
        if last.settled() {
            for m in 0..MESSAGES {
                if !last.delivered.contains(&m) && !last.reported.contains(&m) {
                    lines.push(format!("    Note over S,A: {} was lost, and nobody was told", name(m)));
                }
            }
        }
    }
    lines.join("\n")
}

/// A message's life on the node while its session is paused, drawn from every state the fixed model reaches
/// (`crate::states`).
pub fn state_diagram() -> String {
    let parts = |s: &State| -> Vec<(u8, &'static str)> {
        (0..s.next)
            .map(|m| {
                let at = if s.reported.contains(&m) {
                    "Reported"
                } else if s.in_hand == Some(m) {
                    "Handing"
                } else if s.held.contains(&m) {
                    "Held"
                } else if s.releasing.contains(&m) {
                    "Releasing"
                } else if s.delivered.contains(&m) {
                    "Delivered"
                } else {
                    "Lost"
                };
                (m, at)
            })
            .collect()
    };
    let label = |a: &Action| match a {
        Action::Send | Action::SendAsUsage => Some("sent"),
        Action::Hand => Some("handed over, oldest first"),
        Action::Fail => Some("can't be handed over"),
        Action::Forget => Some("taken off the disk"),
        Action::Crash => Some("the node restarts"),
        _ => None,
    };
    let names = [
        ("Held", "held on disk"),
        ("Handing", "being handed over"),
        ("Delivered", "delivered"),
        ("Reported", "dropped, and reported"),
        ("Releasing", "released into memory"),
        ("Lost", "lost"),
    ];
    let model = UsageHolds {
        keep_until_delivered: true,
        new_wait_behind_release: true,
        report_failed: true,
        pass_by_notice_mark: true,
    };
    crate::states::state_machine(&[model], &crate::states::Projection { parts: &parts, label: &label, names: &names })
}
