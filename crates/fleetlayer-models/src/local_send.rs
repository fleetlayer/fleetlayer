//! A model of a message sent to a session of the same fleet (`fleetlayer msg send`, the MCP `msg_send` tool:
//! `crates/fleetlayer-node/src/deliver.rs`, through `crates/fleetlayer-control/src/route.rs` between nodes).
//!
//! Each send carries a delivery ID; the target's node remembers the IDs it has seen and doesn't deliver one twice. It
//! hands the message to the session's harness, which takes it, refuses it for certain (no channel, the session has
//! gone), or doesn't answer in time although the message went in. The sender may stop waiting at any point (a timeout
//! on the way) unless each hop answers within the time its sender still waits. The agent sending may send the same
//! text again when it didn't hear "delivered" (a resend), and may later send the same text as a new message (a second
//! "yes"). The target's node may restart at any point, closing the connections of the sends it holds.
//!
//! What must hold: each message reaches the session at most once, and when the sending ends, what the sender was told
//! last of each message is true: "delivered" only if it was, "not delivered" only if it wasn't.

use stateright::{Model, Property};

/// Which delivery ID a send of the same text takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ids {
    /// A new one for each send.
    Fresh,
    /// The first send's, for every send of the same text within ten minutes.
    Sticky,
    /// The last send's while what the sender heard of it was "it may still arrive"; otherwise a new one.
    WhileUnsure,
}

pub struct LocalSend {
    pub ids: Ids,
    /// The node claims an ID before handing the message over and forgets it again when the handover failed for
    /// certain, instead of recording it as delivered before trying.
    pub claim_then_settle: bool,
    /// A sender that stops waiting is told the message may still arrive, instead of an error that reads as "failed".
    pub timeout_may_arrive: bool,
    /// The IDs a node has seen survive its restart.
    pub seen_survives_restart: bool,
    /// Each send carries how long its sender still waits, and each hop answers within it: a send whose sender has
    /// stopped waiting is never handed over, and a harness that's slow is answered for ("it may still arrive") before
    /// the sender gives up. Without it a hop can wait longer than the one before it (a link waited for through a
    /// control plane restart, a tab waited for through a session's restart).
    pub deadline: bool,
    /// A resend refused on the way, before the target's node looked at its ID (the session paused, the link down, too
    /// little time left), still says the message may arrive: the send before it may have. Without it the sender hears
    /// "not delivered" and its next send, with a new ID, can deliver it again.
    pub refused_resend_may_arrive: bool,
}

/// What the sender hears.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Heard {
    Delivered,
    NotDelivered,
    /// No answer in time, or "still being delivered": it may still arrive.
    MayArrive,
}

/// The node's record of an ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Seen {
    /// Being handed over now.
    Pending,
    /// Handed over.
    Delivered,
    /// Handed over, or maybe: the harness didn't answer in time.
    Unsure,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Task {
    /// On its way to the target's node.
    InFlight,
    /// The node is handing it to the harness.
    Handing,
    /// The answer is on its way back.
    Answering(Heard),
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Attempt {
    /// Which message (the first or the second with the same text).
    pub message: u8,
    pub id: u8,
    /// It took an earlier send's ID.
    pub resend: bool,
    pub task: Task,
    pub heard: Option<Heard>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct State {
    pub attempts: Vec<Attempt>,
    pub seen: Vec<(u8, Seen)>,
    /// How many times each message reached the session.
    pub received: [u8; 2],
    pub restarts: u8,
    /// The next new delivery ID.
    pub next_id: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    /// The sender sends the message again, not having heard "delivered".
    Resend,
    /// The sender sends the same text as a new message (the first, or a second "yes" after the first was delivered).
    SendNew,
    /// The send reaches the target's node, which checks its ID.
    Arrive(usize),
    /// The send is refused on the way, for certain, before the target's node looks at its ID.
    RefuseEarly(usize),
    /// The harness takes it.
    Take(usize),
    /// The harness refuses it for certain: nothing went in.
    Refuse(usize),
    /// The harness doesn't answer in time, although the message went in.
    Slow(usize),
    /// The answer reaches the sender.
    Answer(usize),
    /// The sender stops waiting.
    TimeOut(usize),
    /// The target's node restarts; a handover it cut short went in, or didn't.
    Restart { went_in: bool },
}

const MAX_ATTEMPTS: usize = 3;
const MAX_RESTARTS: u8 = 1;

pub const RECEIVED_AT_MOST_ONCE: &str = "each message reaches the session at most once";
pub const LAST_WORD_TRUE: &str = "what the sender heard last of each message is true";

impl State {
    fn seen(&self, id: u8) -> Option<Seen> {
        self.seen.iter().find(|(s, _)| *s == id).map(|(_, seen)| *seen)
    }

    fn set_seen(&mut self, id: u8, seen: Option<Seen>) {
        self.seen.retain(|(s, _)| *s != id);
        if let Some(seen) = seen {
            self.seen.push((id, seen));
            self.seen.sort_by_key(|(s, seen)| (*s, *seen as u8));
        }
    }

    fn messages(&self) -> u8 {
        self.attempts.last().map_or(0, |a| a.message + 1)
    }

    fn last_heard(&self) -> Option<Heard> {
        self.attempts.last().and_then(|a| a.heard)
    }

    fn heard_back(&self) -> bool {
        self.attempts.iter().all(|a| a.heard.is_some())
    }

    fn may_resend(&self) -> bool {
        self.attempts.len() < MAX_ATTEMPTS
            && self.messages() > 0
            && self.heard_back()
            && self.last_heard() != Some(Heard::Delivered)
    }

    fn may_send_new(&self) -> bool {
        self.attempts.len() < MAX_ATTEMPTS
            && self.heard_back()
            && (self.messages() == 0 || (self.messages() == 1 && self.last_heard() == Some(Heard::Delivered)))
    }

    /// Nothing is on its way and the sender won't send again.
    fn settled(&self) -> bool {
        self.attempts.iter().all(|a| a.task == Task::Done && a.heard.is_some())
            && !self.may_resend()
            && !self.may_send_new()
    }

    /// What the sender heard last of each message it sent.
    fn last_words(&self) -> impl Iterator<Item = (u8, Heard)> + '_ {
        (0..self.messages())
            .filter_map(|m| self.attempts.iter().rev().find(|a| a.message == m).and_then(|a| a.heard).map(|h| (m, h)))
    }
}

impl Model for LocalSend {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State { attempts: vec![], seen: vec![], received: [0, 0], restarts: 0, next_id: 0 }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if state.may_resend() {
            actions.push(Action::Resend);
        }
        if state.may_send_new() {
            actions.push(Action::SendNew);
        }
        for (i, attempt) in state.attempts.iter().enumerate() {
            // with a deadline the node answers for a slow harness itself, before the sender gives up
            let waiting = match attempt.task {
                Task::InFlight | Task::Answering(_) => true,
                Task::Handing => !self.deadline,
                Task::Done => false,
            };
            if attempt.heard.is_none() && waiting {
                actions.push(Action::TimeOut(i));
            }
            match attempt.task {
                Task::InFlight => {
                    actions.push(Action::Arrive(i));
                    actions.push(Action::RefuseEarly(i));
                }
                Task::Handing => {
                    actions.push(Action::Take(i));
                    actions.push(Action::Refuse(i));
                    actions.push(Action::Slow(i));
                }
                Task::Answering(_) => actions.push(Action::Answer(i)),
                Task::Done => {}
            }
        }
        if state.restarts < MAX_RESTARTS {
            actions.push(Action::Restart { went_in: false });
            if state.attempts.iter().any(|a| a.task == Task::Handing) {
                actions.push(Action::Restart { went_in: true });
            }
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        let mut next = state.clone();
        let may_arrive = if self.timeout_may_arrive { Heard::MayArrive } else { Heard::NotDelivered };
        match action {
            Action::Resend | Action::SendNew => {
                let message = if action == Action::Resend { state.messages() - 1 } else { state.messages() };
                let (id, resend) = match (self.ids, state.attempts.first(), state.attempts.last()) {
                    (Ids::Sticky, Some(first), _) => (first.id, true),
                    (Ids::WhileUnsure, _, Some(last)) if last.heard == Some(Heard::MayArrive) => (last.id, true),
                    _ => {
                        next.next_id += 1;
                        (state.next_id, false)
                    }
                };
                next.attempts.push(Attempt { message, id, resend, task: Task::InFlight, heard: None });
            }
            Action::Arrive(i) => {
                let id = state.attempts[i].id;
                next.attempts[i].task = match state.seen(id) {
                    None => {
                        let claim = if self.claim_then_settle { Seen::Pending } else { Seen::Delivered };
                        next.set_seen(id, Some(claim));
                        Task::Handing
                    }
                    // before, a seen ID was answered "already delivered", whatever became of it
                    Some(_) if !self.claim_then_settle => Task::Answering(Heard::Delivered),
                    Some(Seen::Delivered) => Task::Answering(Heard::Delivered),
                    Some(Seen::Pending | Seen::Unsure) => Task::Answering(Heard::MayArrive),
                };
            }
            Action::RefuseEarly(i) => {
                let maybe = self.refused_resend_may_arrive && state.attempts[i].resend;
                next.attempts[i].task = Task::Answering(if maybe { Heard::MayArrive } else { Heard::NotDelivered });
            }
            Action::Take(i) => {
                next.received[state.attempts[i].message as usize] += 1;
                next.set_seen(state.attempts[i].id, Some(Seen::Delivered));
                next.attempts[i].task = Task::Answering(Heard::Delivered);
            }
            Action::Refuse(i) => {
                if self.claim_then_settle {
                    next.set_seen(state.attempts[i].id, None);
                }
                next.attempts[i].task = Task::Answering(Heard::NotDelivered);
            }
            Action::Slow(i) => {
                next.received[state.attempts[i].message as usize] += 1;
                if self.claim_then_settle {
                    next.set_seen(state.attempts[i].id, Some(Seen::Unsure));
                }
                next.attempts[i].task = Task::Answering(may_arrive);
            }
            Action::Answer(i) => {
                let Task::Answering(heard) = state.attempts[i].task else { return None };
                next.attempts[i].task = Task::Done;
                // after the sender stopped waiting, the answer goes nowhere
                next.attempts[i].heard.get_or_insert(heard);
            }
            Action::TimeOut(i) => {
                next.attempts[i].heard = Some(may_arrive);
                // past its deadline, a send that hasn't reached the node is never handed over
                if self.deadline && state.attempts[i].task == Task::InFlight {
                    next.attempts[i].task = Task::Done;
                }
            }
            Action::Restart { went_in } => {
                next.restarts += 1;
                if went_in {
                    for a in state.attempts.iter().filter(|a| a.task == Task::Handing) {
                        next.received[a.message as usize] += 1;
                    }
                }
                if self.seen_survives_restart {
                    // a handover the restart cut short may have gone in
                    for (_, seen) in &mut next.seen {
                        if *seen == Seen::Pending {
                            *seen = Seen::Unsure;
                        }
                    }
                } else {
                    next.seen.clear();
                }
                // the sends it held close: the sender hears the connection closed
                for attempt in &mut next.attempts {
                    if matches!(attempt.task, Task::InFlight | Task::Handing) {
                        attempt.task = Task::Done;
                        attempt.heard.get_or_insert(may_arrive);
                    }
                }
            }
        }
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(RECEIVED_AT_MOST_ONCE, |_, s: &State| s.received.iter().all(|r| *r <= 1)),
            Property::always(LAST_WORD_TRUE, |_, s: &State| {
                !s.settled()
                    || s.last_words().all(|(m, heard)| match heard {
                        Heard::Delivered => s.received[m as usize] == 1,
                        Heard::NotDelivered => s.received[m as usize] == 0,
                        Heard::MayArrive => true,
                    })
            }),
            Property::sometimes("both delivered", |_, s: &State| s.received == [1, 1] && s.settled()),
        ]
    }
}

/// A run as a Mermaid sequence diagram: the sender, the target's node and the session's harness.
pub fn sequence_diagram(steps: crate::Run<State, Action>) -> String {
    let mut lines = vec![
        "sequenceDiagram".to_string(),
        "    participant S as Sender".to_string(),
        "    participant N as Target's node".to_string(),
        "    participant H as Session's harness".to_string(),
    ];
    let heard = |h: Heard| match h {
        Heard::Delivered => "delivered",
        Heard::NotDelivered => "not delivered",
        Heard::MayArrive => "it may still arrive",
    };
    for pair in steps.windows(2) {
        let (before, after) = (&pair[0].0, &pair[1].0);
        let Some(action) = pair[0].1 else { continue };
        let id = |i: usize| after.attempts.get(i).map_or(0, |a| a.id) + 1;
        let line = match action {
            Action::Resend | Action::SendNew => {
                let i = after.attempts.len() - 1;
                let what = match (action, after.attempts[i].message) {
                    (Action::Resend, _) => "again",
                    (_, 0) => "\"yes\"",
                    _ => "\"yes\", a new message",
                };
                format!("S ->> N: {what}, ID {} (send {})", id(i), i + 1)
            }
            Action::Arrive(i) => match after.attempts[i].task {
                Task::Handing => format!("N ->> H: hands over send {}", i + 1),
                _ => format!("Note over N: ID {} was seen already", id(i)),
            },
            Action::Take(i) => format!("H -->> N: took send {}", i + 1),
            Action::Refuse(i) => format!("H -->> N: refused send {}: nothing went in", i + 1),
            Action::Slow(i) => format!("Note over N,H: send {} went in, but the harness didn't answer in time", i + 1),
            Action::Answer(i) if before.attempts[i].heard.is_some() => continue,
            Action::Answer(i) => {
                format!("N -->> S: {} (send {})", heard(after.attempts[i].heard.expect("answered")), i + 1)
            }
            Action::TimeOut(i) => {
                format!(
                    "Note over S: stops waiting for send {}: {}",
                    i + 1,
                    heard(after.attempts[i].heard.expect("set"))
                )
            }
            Action::RefuseEarly(i) => {
                format!(
                    "Note over S,N: send {} refused on the way: {}",
                    i + 1,
                    match after.attempts[i].task {
                        Task::Answering(h) => heard(h),
                        _ => "",
                    }
                )
            }
            Action::Restart { went_in } => {
                let what = if went_in {
                    "Note over N,H: restarts, after the handover went in"
                } else {
                    "Note over N: restarts"
                };
                let mut line = what.to_string();
                for (i, a) in after.attempts.iter().enumerate() {
                    if let (None, Some(h)) = (before.attempts[i].heard, a.heard) {
                        line.push_str(&format!("\n    N -->> S: connection closed: {} (send {})", heard(h), i + 1));
                    }
                }
                line
            }
        };
        lines.push(format!("    {line}"));
    }
    if let Some((last, _)) = steps.last() {
        let which = |m: u8| if last.messages() > 1 { if m == 0 { " the first" } else { " the second" } } else { "" };
        for m in 0..last.messages() {
            if last.received[m as usize] > 1 {
                lines.push(format!("    Note over S,H: the session got{} message twice", which(m)));
            }
        }
        for (m, h) in last.last_words() {
            let (r, which) = (last.received[m as usize], which(m));
            if h == Heard::NotDelivered && r == 1 {
                lines.push(format!("    Note over S,H: told{which} message wasn't delivered, but it was"));
            } else if h == Heard::Delivered && r == 0 {
                lines.push(format!("    Note over S,H: told{which} message was delivered, but it wasn't"));
            }
        }
    }
    lines.join("\n")
}

/// A delivery ID's record on the target's node, drawn from every state the fixed model reaches (`crate::states`).
pub fn state_diagram() -> String {
    let parts = |s: &State| -> Vec<(u8, &'static str)> {
        let name = |x: &Seen| match x {
            Seen::Pending => "Pending",
            Seen::Delivered => "Delivered",
            Seen::Unsure => "Unsure",
        };
        s.seen.iter().map(|(id, x)| (*id, name(x))).collect()
    };
    let label = |a: &Action| match a {
        Action::Arrive(_) => Some("a send claims it"),
        Action::Take(_) => Some("the agent took it"),
        Action::Refuse(_) => Some("refused for certain: forgotten"),
        Action::Slow(_) => Some("no answer in time"),
        Action::Restart { .. } => Some("the node restarts"),
        _ => None,
    };
    let names = [
        ("Pending", "being handed over"),
        ("Delivered", "delivered: a resend is a no-op"),
        ("Unsure", "may have gone in: a resend is a no-op"),
    ];
    let model = LocalSend {
        ids: Ids::WhileUnsure,
        claim_then_settle: true,
        timeout_may_arrive: true,
        seen_survives_restart: true,
        deadline: true,
        refused_resend_may_arrive: true,
    };
    crate::states::state_machine(&[model], &crate::states::Projection { parts: &parts, label: &label, names: &names })
}
