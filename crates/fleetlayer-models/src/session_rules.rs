//! A model of rules for single sessions with names sealed (`crates/fleetlayer-node/src/session_rules.rs`,
//! `crates/fleetlayer-control/src/session_rules.rs`, sc-10590): the control plane decides a message by the nodes its
//! rules name, and the receiving node, which can read both sessions' tabs, checks the rest against rules an admin
//! signed.
//!
//! The plane passes the signed rules on with each message, but it chooses which: it can attach an older signature it
//! kept, or none at all. So the node keeps the newest rules it has seen, on disk, refuses older ones, checks a message
//! that comes with none against what it keeps, and takes one message at a time, so two messages carrying different
//! rules can't race to write an older set over a newer one. Separately, the plane opens a reply window (a session may
//! answer a message it got, past its own `only` list) only once the node has taken the message.
//!
//! The model has two sessions on two nodes: A on one, B on the target node. Rules version 1, signed and kept by the
//! node from the start, says B may message nobody (`only`), except to reply. An admin may sign version 2, which also
//! refuses A messaging B (`deny`). A hostile plane sends A's message to B, or B's reply to A, with either version it
//! holds or none; its reply windows are the plane's own code, run as written. Up to three messages, two in flight at
//! once, and one restart of the node.

use stateright::{Model, Property};

pub struct SessionRules {
    /// The node decides a message that comes with no rules by the ones it keeps.
    pub check_kept: bool,
    /// The node refuses rules older than ones it keeps, and keeps the newer.
    pub keep_newest: bool,
    /// The node checks one message at a time (its lock), so reading what it keeps and writing newer rules are one step.
    pub one_at_a_time: bool,
    /// What the node keeps is on disk, so it outlives a restart.
    pub kept_on_disk: bool,
    /// The plane opens a reply window once the node took the message, not when it sends it.
    pub window_after_taken: bool,
}

/// A message: A's to B, or B's to A (a reply, if a window is open).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Msg {
    /// A messages B: version 2 refuses it.
    Ask,
    /// B messages A: B's `only` list refuses it, unless it's a reply.
    Answer,
}

/// A message on its way: which rules came with it, whether the plane said it's a reply, and what the node read of the
/// rules it keeps (once it has, when it isn't one step).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Flight {
    pub msg: Msg,
    pub rules: Option<u8>,
    pub reply: bool,
    pub read: Option<Option<u8>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct State {
    /// The newest version an admin signed.
    pub signed: u8,
    /// The version the node keeps.
    pub kept: Option<u8>,
    /// The newest version the node ever kept (a ghost: what the property measures against).
    pub seen: u8,
    pub flights: Vec<Flight>,
    pub sent: u8,
    /// A's message reached B.
    pub asked: bool,
    /// B's reply reached A.
    pub answered: bool,
    /// The plane's reply window for B to A.
    pub window: bool,
    pub restarts: u8,
    /// How many messages the node delivered.
    pub delivered: u8,
    /// The node delivered a message the newest rules it had seen refuse.
    pub refused_delivered: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    /// An admin signs version 2.
    Sign,
    /// The plane sends a message, with these rules attached.
    Send(Msg, Option<u8>),
    /// The node reads the rules it keeps, for message `i`.
    Read(usize),
    /// The node decides message `i`: delivered or refused.
    Decide(usize),
    /// The node restarts.
    Restart,
}

pub const REFUSED_STAYS_REFUSED: &str = "a node never delivers a message the newest rules it has seen refuse";
pub const REPLY_AFTER_DELIVERY: &str = "a session answers past its `only` list only a message it took";

/// Whether `version` (none: no rules kept) refuses `msg`.
fn refuses(version: Option<u8>, msg: Msg, reply: bool) -> bool {
    match (version, msg) {
        (None, _) => false,
        (Some(v), Msg::Ask) => v >= 2,
        (Some(_), Msg::Answer) => !reply,
    }
}

impl Model for SessionRules {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State {
            signed: 1,
            kept: Some(1),
            seen: 1,
            flights: vec![],
            sent: 0,
            asked: false,
            answered: false,
            window: false,
            restarts: 0,
            delivered: 0,
            refused_delivered: false,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if state.signed < 2 {
            actions.push(Action::Sign);
        }
        if state.sent < 3 && state.flights.len() < 2 {
            for msg in [Msg::Ask, Msg::Answer] {
                actions.push(Action::Send(msg, None));
                for v in 1..=state.signed {
                    actions.push(Action::Send(msg, Some(v)));
                }
            }
        }
        for (i, f) in state.flights.iter().enumerate() {
            if !self.one_at_a_time && f.read.is_none() {
                actions.push(Action::Read(i));
            } else {
                actions.push(Action::Decide(i));
            }
        }
        if state.restarts < 1 && state.flights.iter().all(|f| f.read.is_none()) {
            actions.push(Action::Restart);
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        let mut next = state.clone();
        match action {
            Action::Sign => next.signed = 2,
            Action::Send(msg, rules) => {
                next.sent += 1;
                // A reply is only what the plane's window says, and the plane says so only with rules attached.
                let reply = msg == Msg::Answer && state.window && rules.is_some();
                next.flights.push(Flight { msg, rules, reply, read: None });
                if msg == Msg::Ask && !self.window_after_taken {
                    next.window = true;
                }
            }
            Action::Read(i) => next.flights[i].read = Some(state.kept),
            Action::Decide(i) => {
                let f = next.flights.remove(i);
                let kept = if self.one_at_a_time { state.kept } else { f.read.flatten() };
                let deciding = match f.rules {
                    Some(v) if self.keep_newest && kept.is_some_and(|k| k > v) => return Some(next), // refused: older
                    Some(v) if !self.keep_newest || kept.is_none_or(|k| v > k) => {
                        next.kept = Some(v);
                        next.seen = next.seen.max(v);
                        Some(v)
                    }
                    Some(v) => Some(v),
                    None if self.check_kept => kept,
                    None => None,
                };
                if !refuses(deciding, f.msg, f.reply) {
                    next.delivered += 1;
                    next.refused_delivered |= refuses(Some(next.seen), f.msg, f.reply);
                    match f.msg {
                        Msg::Ask => {
                            next.asked = true;
                            next.window = true;
                        }
                        Msg::Answer => next.answered = true,
                    }
                }
            }
            Action::Restart => {
                next.restarts += 1;
                if !self.kept_on_disk {
                    next.kept = None;
                }
            }
        }
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(REFUSED_STAYS_REFUSED, |_, s: &State| !s.refused_delivered),
            Property::always(REPLY_AFTER_DELIVERY, |_, s: &State| !s.answered || s.asked),
            Property::sometimes("A's message reaches B", |_, s: &State| s.asked),
            Property::sometimes("B replies to A", |_, s: &State| s.answered),
            Property::sometimes("the node keeps version 2", |_, s: &State| s.kept == Some(2)),
        ]
    }
}

/// The rules a node keeps, drawn from every state the fixed model reaches (`crate::states`).
pub fn state_diagram() -> String {
    let parts = |s: &State| -> Vec<(u8, &'static str)> {
        let at = match s.kept {
            None => "None",
            Some(1) => "First",
            Some(_) => "Second",
        };
        vec![(0, at)]
    };
    let label = |a: &Action| match a {
        Action::Decide(_) => Some("a message comes with newer rules, signed by an admin"),
        _ => None,
    };
    let names = [("None", "no rules"), ("First", "version 1"), ("Second", "version 2, which refuses A's message")];
    let model = SessionRules {
        check_kept: true,
        keep_newest: true,
        one_at_a_time: true,
        kept_on_disk: true,
        window_after_taken: true,
    };
    crate::states::state_machine(&[model], &crate::states::Projection { parts: &parts, label: &label, names: &names })
}

/// A run as a Mermaid sequence diagram: an admin, the plane and the target node.
pub fn sequence_diagram(steps: crate::Run<State, Action>) -> String {
    let mut lines = vec![
        "sequenceDiagram".to_string(),
        "    participant D as Admin".to_string(),
        "    participant P as Control plane".to_string(),
        "    participant N as B's node".to_string(),
    ];
    let what = |m: Msg| match m {
        Msg::Ask => "A's message to B",
        Msg::Answer => "B's message to A",
    };
    let rules = |r: Option<u8>| match r {
        None => "no rules".to_string(),
        Some(v) => format!("version {v}"),
    };
    for pair in steps.windows(2) {
        let (before, after) = (&pair[0].0, &pair[1].0);
        let Some(action) = pair[0].1 else { continue };
        let line = match action {
            Action::Sign => "D ->> P: version 2, signed: A may not message B".to_string(),
            Action::Send(msg, r) => {
                let reply = if after.flights.last().is_some_and(|f| f.reply) { ", a reply" } else { "" };
                let window = if after.window && !before.window { " (opens B's reply window)" } else { "" };
                format!("P ->> N: {}, with {}{reply}{window}", what(msg), rules(r))
            }
            Action::Read(i) => format!(
                "Note over N: reads the rules it keeps ({}) for {}",
                rules(before.kept),
                what(before.flights[i].msg)
            ),
            Action::Decide(i) => {
                let f = before.flights[i];
                let taken = after.delivered > before.delivered;
                let kept =
                    if after.kept != before.kept { format!(", keeps {}", rules(after.kept)) } else { String::new() };
                format!("Note over N: {}: {}{kept}", what(f.msg), if taken { "delivered" } else { "refused" })
            }
            Action::Restart if after.kept.is_none() => "Note over N: restarts, forgetting the rules it kept".into(),
            Action::Restart => "Note over N: restarts".into(),
        };
        lines.push(format!("    {line}"));
    }
    lines.join("\n")
}
