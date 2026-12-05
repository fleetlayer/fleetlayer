//! A model of a message sent to a connected fleet (`peer/send`, `crates/fleetlayer-control/src/peer_msgs.rs`).
//!
//! The sender gives each message a federation ID (`fx`) and the receiver claims it before deciding (`peer_fx`): a
//! second request with the same ID is answered from the record instead of being delivered again. The receiver
//! answers each request in a task of its own, so two requests for the same message can be decided at once. Requests
//! and answers can be lost (a link that drops: the sender is told "no answer, it may still arrive"), the receiver may
//! refuse a message (no pair, a limit: the same each time it decides it, seconds apart), its own delivery to the session
//! may go in without its answer coming back (a timeout on its side), and the person or agent sending may send the same
//! text again. Time passes.
//!
//! What must hold: a message is delivered at most once, and when the sending ends, what the sender was told last is
//! true: "delivered" if it was, "not delivered" only if it wasn't.

use stateright::{Model, Property};

pub struct PeerSend {
    /// The ID stays the one of the first send of the same text for ten minutes, instead of changing with each
    /// ten-minute window of the clock.
    pub fx_from_first_send: bool,
    /// A request whose ID is still being decided is answered "pending" (the sender says it may still arrive), not
    /// "not delivered".
    pub pending_answered_as_pending: bool,
    /// A delivery on the receiving side that may have gone in (its answer timed out) is kept as such and answered
    /// "pending", instead of "not delivered" with the ID forgotten.
    pub unsure_kept: bool,
}

/// The receiver's answer, as the sender hears it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Heard {
    Delivered,
    NotDelivered,
    /// No answer in time, or "pending": it may still arrive.
    MayArrive,
}

/// The receiver's record for an ID (`peer_fx.result`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Record {
    Pending,
    Delivered,
    /// Its delivery may have gone in.
    Unsure,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Task {
    /// The request is on its way.
    InFlight,
    /// Claimed the ID; deciding.
    Deciding,
    /// The answer is on its way back.
    Answering(Heard),
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Attempt {
    pub fx: u8,
    pub task: Task,
    /// What the sender heard for this attempt, once it has.
    pub heard: Option<Heard>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct State {
    /// Ten-minute windows passed.
    pub window: u8,
    pub attempts: Vec<Attempt>,
    /// The receiver's records, by ID.
    pub records: Vec<(u8, Record)>,
    pub deliveries: u8,
    /// The receiver refuses this message (no pair, a limit): the same answer each time it decides it, seconds apart.
    pub refused: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    /// The sender sends the text (again).
    Send,
    /// The request reaches the receiver, which claims its ID or answers from the record.
    Arrive(usize),
    /// The request or its answer is lost.
    Lost(usize),
    /// The sender stops waiting (ten seconds): it may still arrive. The receiver may still be deciding.
    TimeOut(usize),
    Deliver(usize),
    /// The receiver's delivery goes in, but its answer to the receiver doesn't come in time.
    DeliverUnsure(usize),
    Refuse(usize),
    /// The answer reaches the sender.
    Answer(usize),
    /// Ten minutes pass.
    Tick,
}

const MAX_ATTEMPTS: usize = 2;
const MAX_WINDOWS: u8 = 1;

pub const DELIVERED_AT_MOST_ONCE: &str = "a message is delivered at most once";
pub const LAST_WORD_TRUE: &str = "what the sender heard last is true";

impl State {
    fn record(&self, fx: u8) -> Option<Record> {
        self.records.iter().find(|(id, _)| *id == fx).map(|(_, record)| *record)
    }

    fn set_record(&mut self, fx: u8, record: Option<Record>) {
        self.records.retain(|(id, _)| *id != fx);
        if let Some(record) = record {
            self.records.push((fx, record));
            self.records.sort_by_key(|(id, record)| (*id, *record as u8));
        }
    }

    /// Nothing is on its way and the sender won't send again.
    fn settled(&self) -> bool {
        self.attempts.iter().all(|a| a.task == Task::Done && a.heard.is_some())
            && (self.attempts.len() == MAX_ATTEMPTS
                || self.attempts.last().is_some_and(|a| a.heard == Some(Heard::Delivered)))
    }

    fn last_heard(&self) -> Option<Heard> {
        self.attempts.last().and_then(|a| a.heard)
    }
}

impl Model for PeerSend {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        [false, true]
            .into_iter()
            .map(|refused| State { window: 0, attempts: vec![], records: vec![], deliveries: 0, refused })
            .collect()
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        // the sender sends again only once it heard back from the last send, and not after "delivered"
        let heard_back = state.attempts.iter().all(|a| a.heard.is_some());
        if state.attempts.len() < MAX_ATTEMPTS && heard_back && state.last_heard() != Some(Heard::Delivered) {
            actions.push(Action::Send);
        }
        for (i, attempt) in state.attempts.iter().enumerate() {
            if attempt.heard.is_none() {
                actions.push(Action::TimeOut(i));
            }
            match attempt.task {
                Task::InFlight => {
                    actions.push(Action::Arrive(i));
                    actions.push(Action::Lost(i));
                }
                Task::Deciding if state.refused => actions.push(Action::Refuse(i)),
                Task::Deciding => {
                    actions.push(Action::Deliver(i));
                    actions.push(Action::DeliverUnsure(i));
                }
                Task::Answering(_) => {
                    actions.push(Action::Answer(i));
                    actions.push(Action::Lost(i));
                }
                Task::Done => {}
            }
        }
        if state.window < MAX_WINDOWS {
            actions.push(Action::Tick);
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        let mut next = state.clone();
        match action {
            Action::Send => {
                let fx = match state.attempts.first() {
                    Some(first) if self.fx_from_first_send => first.fx,
                    _ => state.window,
                };
                next.attempts.push(Attempt { fx, task: Task::InFlight, heard: None });
            }
            Action::Arrive(i) => {
                let fx = state.attempts[i].fx;
                next.attempts[i].task = match state.record(fx) {
                    None => {
                        next.set_record(fx, Some(Record::Pending));
                        Task::Deciding
                    }
                    Some(Record::Delivered) => Task::Answering(Heard::Delivered),
                    Some(Record::Unsure) => Task::Answering(Heard::MayArrive),
                    Some(Record::Pending) if self.pending_answered_as_pending => Task::Answering(Heard::MayArrive),
                    Some(Record::Pending) => Task::Answering(Heard::NotDelivered),
                };
            }
            // a lost request is never decided; a lost answer was, but the sender doesn't hear it
            Action::Lost(i) => next.attempts[i].task = Task::Done,
            Action::TimeOut(i) => next.attempts[i].heard = Some(Heard::MayArrive),
            Action::Deliver(i) => {
                next.deliveries += 1;
                next.set_record(state.attempts[i].fx, Some(Record::Delivered));
                next.attempts[i].task = Task::Answering(Heard::Delivered);
            }
            Action::DeliverUnsure(i) => {
                next.deliveries += 1;
                let (record, heard) =
                    if self.unsure_kept { (Some(Record::Unsure), Heard::MayArrive) } else { (None, Heard::NotDelivered) };
                next.set_record(state.attempts[i].fx, record);
                next.attempts[i].task = Task::Answering(heard);
            }
            Action::Refuse(i) => {
                // a refused one is decided afresh if it comes again
                next.set_record(state.attempts[i].fx, None);
                next.attempts[i].task = Task::Answering(Heard::NotDelivered);
            }
            Action::Answer(i) => {
                let Task::Answering(heard) = state.attempts[i].task else { return None };
                next.attempts[i].task = Task::Done;
                // after the sender stopped waiting, the answer goes nowhere
                next.attempts[i].heard.get_or_insert(heard);
            }
            Action::Tick => next.window += 1,
        }
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(DELIVERED_AT_MOST_ONCE, |_, s: &State| s.deliveries <= 1),
            Property::always(LAST_WORD_TRUE, |_, s: &State| {
                !s.settled()
                    || match s.last_heard() {
                        Some(Heard::Delivered) => s.deliveries == 1,
                        Some(Heard::NotDelivered) => s.deliveries == 0,
                        _ => true,
                    }
            }),
            Property::sometimes("delivered", |_, s: &State| s.deliveries == 1 && s.settled()),
        ]
    }
}

/// A run as a Mermaid sequence diagram: the sender's plane and the receiver's.
pub fn sequence_diagram(steps: crate::Run<State, Action>) -> String {
    let mut lines = vec![
        "sequenceDiagram".to_string(),
        "    participant S as Sending fleet".to_string(),
        "    participant R as Receiving fleet".to_string(),
    ];
    let heard = |h: Heard| match h {
        Heard::Delivered => "delivered",
        Heard::NotDelivered => "not delivered",
        Heard::MayArrive => "pending: it may still arrive",
    };
    for pair in steps.windows(2) {
        let (before, after) = (&pair[0].0, &pair[1].0);
        let Some(action) = pair[0].1 else { continue };
        let fx = |i: usize| after.attempts.get(i).map_or(0, |a| a.fx) + 1;
        let line = match action {
            Action::Send => {
                let i = after.attempts.len() - 1;
                format!("S ->> R: peer/send, ID {} (send {})", fx(i), i + 1)
            }
            Action::Arrive(i) => match after.attempts[i].task {
                Task::Deciding => format!("Note over R: claims ID {}", fx(i)),
                _ => format!("Note over R: ID {} is already recorded", fx(i)),
            },
            Action::Lost(i) => match before.attempts[i].task {
                Task::InFlight => format!("Note over S,R: send {}'s request is lost", i + 1),
                _ => format!("Note over S,R: send {}'s answer is lost", i + 1),
            },
            Action::TimeOut(i) => format!("Note over S: no answer to send {} in time: it may still arrive", i + 1),
            Action::Deliver(i) => format!("Note over R: delivers send {}", i + 1),
            Action::DeliverUnsure(i) => {
                format!("Note over R: delivers send {}, but its session's answer doesn't come in time", i + 1)
            }
            Action::Refuse(i) => format!("Note over R: refuses send {}", i + 1),
            Action::Answer(i) if before.attempts[i].heard.is_some() => continue,
            Action::Answer(i) => {
                format!("R -->> S: {} (send {})", heard(after.attempts[i].heard.expect("answered")), i + 1)
            }
            Action::Tick => "Note over S: ten minutes pass".into(),
        };
        lines.push(format!("    {line}"));
    }
    if let Some((last, _)) = steps.last() {
        if last.deliveries > 1 {
            lines.push("    Note over S,R: delivered twice".into());
        } else if last.last_heard() == Some(Heard::NotDelivered) && last.deliveries == 1 {
            lines.push("    Note over S,R: told not delivered, but it was".into());
        }
    }
    lines.join("\n")
}

/// A federation ID's record on the receiving plane, drawn from every state the fixed model reaches
/// (`crate::states`).
pub fn state_diagram() -> String {
    let parts = |s: &State| -> Vec<(u8, &'static str)> {
        let name = |r: &Record| match r {
            Record::Pending => "Pending",
            Record::Delivered => "Delivered",
            Record::Unsure => "Unsure",
        };
        s.records.iter().map(|(fx, r)| (*fx, name(r))).collect()
    };
    let label = |a: &Action| match a {
        Action::Arrive(_) => Some("a request claims it"),
        Action::Deliver(_) => Some("delivered"),
        Action::DeliverUnsure(_) => Some("its session's answer doesn't come"),
        Action::Refuse(_) => Some("refused: decided afresh next time"),
        _ => None,
    };
    let names = [
        ("Pending", "being decided"),
        ("Delivered", "delivered: a resend is told so"),
        ("Unsure", "may have been delivered: a resend is told pending"),
    ];
    let model = PeerSend { fx_from_first_send: true, pending_answered_as_pending: true, unsure_kept: true };
    crate::states::state_machine(&[model], &crate::states::Projection { parts: &parts, label: &label, names: &names })
}
