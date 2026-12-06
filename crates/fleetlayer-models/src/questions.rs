//! A model of questions that don't block (`plugins/questions`, sc-10149): an agent asks its person something through
//! Fleetlayer, carries on, and the answer comes back as a message.
//!
//! The questions plugin on the asking session's node keeps each question: open, then answered, withdrawn or replaced.
//! People answer from any of their devices, each showing the version of the question it last loaded (a phone offline
//! for a while shows an old one), and the control plane may pass the same answer on twice (a retry). The plugin takes
//! the first answer to the version that's open, tells every other device who answered, and sends the answer to the
//! session as a message. It can restart at any step, keeping only what it wrote to disk.
//!
//! The model has one question, two devices, an agent that may replace the question once or withdraw it, and a plugin
//! that may restart once.

use stateright::{Model, Property};

pub struct Questions {
    /// An answer is taken only for the version of the question that's open now.
    pub answers_name_their_version: bool,
    /// The plugin writes an answer it takes to disk before it tells the device "taken".
    pub written_before_taken: bool,
    /// The answer's message carries the question's ID as its delivery ID, so the node hands it over once.
    pub delivery_id_is_the_question: bool,
}

/// Where the question stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    Open,
    /// Answered from device `by`, to version `version`.
    Answered {
        by: u8,
        version: u8,
    },
    Withdrawn,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct State {
    /// The question's version: 1, or 2 once the agent replaced it.
    pub version: u8,
    /// What the plugin holds in memory, and what's on disk.
    pub status: Status,
    pub disk: Status,
    /// The answer still to be sent to the session (in memory, and on disk).
    pub to_send: bool,
    pub to_send_disk: bool,
    /// The version each device shows.
    pub shown: [u8; 2],
    /// Each device was told its answer was taken.
    pub taken: [bool; 2],
    /// Messages with the answer the session received.
    pub received: u8,
    /// The node already handed over a message with the question's ID.
    pub node_has_id: bool,
    /// An answer was taken for a version other than the one open.
    pub wrong_version: bool,
    pub restarted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    /// The agent replaces the question with a new version.
    Replace,
    /// The agent withdraws it.
    Withdraw,
    /// Device `d` loads the question as it stands.
    Load(u8),
    /// Device `d` sends its answer (again, when the control plane retries).
    Answer(u8),
    /// The plugin sends the answer to the session.
    Send,
    /// The plugin notes on disk that it was sent.
    Sent,
    /// The plugin restarts, with what's on disk.
    Restart,
}

pub const ONE_ANSWER: &str = "at most one device is told its answer was taken";
pub const TAKEN_STAYS_TAKEN: &str = "a question a device was told it answered never opens again";
pub const RIGHT_VERSION: &str = "an answer is taken only for the version of the question it answers";
pub const ONCE: &str = "the session receives the answer at most once";

impl Model for Questions {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State {
            version: 1,
            status: Status::Open,
            disk: Status::Open,
            to_send: false,
            to_send_disk: false,
            shown: [1, 1],
            taken: [false; 2],
            received: 0,
            node_has_id: false,
            wrong_version: false,
            restarted: false,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if state.status == Status::Open {
            if state.version == 1 {
                actions.push(Action::Replace);
            }
            actions.push(Action::Withdraw);
        }
        for d in 0..2 {
            if state.shown[usize::from(d)] != state.version {
                actions.push(Action::Load(d));
            }
            actions.push(Action::Answer(d));
        }
        if state.to_send {
            actions.push(Action::Send);
        }
        if state.to_send_disk && !state.to_send {
            actions.push(Action::Sent);
        }
        if !state.restarted {
            actions.push(Action::Restart);
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        let mut next = state.clone();
        match action {
            // The agent's own changes are written as they're made.
            Action::Replace => next.version = 2,
            Action::Withdraw => (next.status, next.disk) = (Status::Withdrawn, Status::Withdrawn),
            Action::Load(d) => next.shown[usize::from(d)] = state.version,
            Action::Answer(d) => {
                let version = state.shown[usize::from(d)];
                let open = state.status == Status::Open;
                if !open || (self.answers_name_their_version && version != state.version) {
                    return Some(next); // refused, saying who answered (or that it changed)
                }
                next.status = Status::Answered { by: d, version };
                next.to_send = true;
                next.wrong_version |= version != state.version;
                if self.written_before_taken {
                    (next.disk, next.to_send_disk) = (next.status, true);
                }
                next.taken[usize::from(d)] = true;
            }
            Action::Send => {
                if !(self.delivery_id_is_the_question && state.node_has_id) {
                    next.received += 1;
                }
                next.node_has_id = true;
                next.to_send = false;
            }
            Action::Sent => next.to_send_disk = false,
            Action::Restart => {
                next.restarted = true;
                (next.status, next.to_send) = (state.disk, state.to_send_disk);
            }
        }
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(ONE_ANSWER, |_, s: &State| s.taken.iter().filter(|t| **t).count() <= 1),
            Property::always(TAKEN_STAYS_TAKEN, |_, s: &State| {
                !(s.status == Status::Open && s.taken.iter().any(|t| *t))
            }),
            Property::always(RIGHT_VERSION, |_, s: &State| !s.wrong_version),
            Property::always(ONCE, |_, s: &State| s.received <= 1),
            Property::sometimes("the session receives the answer", |_, s: &State| s.received == 1),
        ]
    }
}

/// A question's life in the plugin, drawn from every state the fixed model reaches (`crate::states`).
pub fn state_diagram() -> String {
    let parts = |s: &State| -> Vec<(u8, &'static str)> {
        let at = match (s.status, s.to_send) {
            (Status::Open, _) => "Open",
            (Status::Answered { .. }, true) => "Answered",
            (Status::Answered { .. }, false) => "Sent",
            (Status::Withdrawn, _) => "Withdrawn",
        };
        vec![(0, at)]
    };
    let label = |a: &Action| match a {
        Action::Replace => Some("the agent replaces it"),
        Action::Withdraw => Some("the agent withdraws it"),
        Action::Answer(_) => Some("the first answer to the open version, written to disk"),
        Action::Send => Some("sent to the session, its ID the delivery ID"),
        Action::Restart => Some("the plugin restarts"),
        _ => None,
    };
    let names = [
        ("Open", "open"),
        ("Answered", "answered, not sent yet"),
        ("Sent", "answered and sent"),
        ("Withdrawn", "withdrawn"),
    ];
    let model =
        Questions { answers_name_their_version: true, written_before_taken: true, delivery_id_is_the_question: true };
    crate::states::state_machine(&[model], &crate::states::Projection { parts: &parts, label: &label, names: &names })
}

/// A run as a Mermaid sequence diagram: the agent, the devices, the plugin and the session.
pub fn sequence_diagram(steps: crate::Run<State, Action>) -> String {
    let mut lines = vec![
        "sequenceDiagram".to_string(),
        "    participant A as Agent".to_string(),
        "    participant P as Questions plugin".to_string(),
        "    participant D0 as Phone".to_string(),
        "    participant D1 as Laptop".to_string(),
    ];
    for pair in steps.windows(2) {
        let (before, after) = (&pair[0].0, &pair[1].0);
        let Some(action) = pair[0].1 else { continue };
        let line = match action {
            Action::Replace => "A ->> P: replaces the question (version 2)".to_string(),
            Action::Withdraw => "A ->> P: withdraws the question".into(),
            Action::Load(d) => format!("P ->> D{d}: version {}", after.version),
            Action::Answer(d) if after.taken != before.taken => {
                format!("D{d} ->> P: answers version {}: taken", before.shown[usize::from(d)])
            }
            Action::Answer(d) => format!("D{d} ->> P: answers version {}: refused", before.shown[usize::from(d)]),
            Action::Send if after.received > before.received => "P ->> A: the answer, as a message".into(),
            Action::Send => "P ->> A: the answer again: the node has handed it over already".into(),
            Action::Sent => "Note over P: notes on disk that it was sent".into(),
            Action::Restart => "Note over P: restarts, with what's on disk".into(),
        };
        lines.push(format!("    {line}"));
    }
    lines.join("\n")
}
