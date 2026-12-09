//! A model of questions that don't block (`plugins/questions`, sc-10149): an agent asks its person something through
//! Fleetlayer, carries on, and the answer comes back as a message.
//!
//! The questions plugin on the asking session's node keeps each question: open, then answered, withdrawn or replaced.
//! People answer from any of their devices, each showing the version of the question it last loaded (a phone offline
//! for a while shows an old one), and the control plane may pass the same answer on twice (a retry). The plugin takes
//! the first answer to the version that's open, tells every other device who answered, and sends the answer to the
//! session as a message. It can restart at any step, keeping only what it wrote to disk.
//!
//! A question outlives its session (Nathan, 8 Dec 2026): the session may end (closed, its agent exited) and its node
//! may restart and not list it yet, and the question stays open. Only the agent withdrawing it or a person dismissing
//! it ends it unanswered. An answer to a session that has ended resumes the session, the answer its first prompt.
//!
//! The model has one question, two devices (each may answer or dismiss), an agent that may replace the question once
//! or withdraw it, a session that may end, a node that may restart, and a plugin that may restart once.

use stateright::{Model, Property};

pub struct Questions {
    /// An answer is taken only for the version of the question that's open now.
    pub answers_name_their_version: bool,
    /// The plugin writes an answer it takes to disk before it tells the device "taken".
    pub written_before_taken: bool,
    /// The answer's message carries the question's ID as its delivery ID, so the node hands it over once.
    pub delivery_id_is_the_question: bool,
    /// Nothing ends a question because its session ended or its node didn't list it (before 8 Dec 2026 the plugin
    /// withdrew those: q_13 and q_14 went in a deploy, q_24 with its closed session).
    pub questions_outlive_sessions: bool,
    /// An answer to a session that has ended resumes it, the answer its first prompt (before, it was dropped).
    pub answer_resumes_ended: bool,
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
    /// Dismissed from device `by`.
    Dismissed {
        by: u8,
    },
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
    /// Each device was told its dismissal was taken.
    pub dismissed: [bool; 2],
    /// The session has ended (and not been resumed since).
    pub ended: bool,
    /// The node restarted and hasn't listed its sessions since.
    pub unlisted: bool,
    pub node_restarted: bool,
    /// The question ended without its agent or a person ending it.
    pub swept: bool,
    /// An answer taken was dropped before the session received it.
    pub dropped: bool,
    /// On disk: a send of the answer started (noted before it's asked), so after a restart it may have arrived.
    pub attempted_disk: bool,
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
    /// Device `d` dismisses the question.
    Dismiss(u8),
    /// The session ends (its tab closed, its agent exited).
    End,
    /// The node restarts: it doesn't list its sessions until its session managers do.
    NodeRestart,
    /// The node's session managers list their sessions.
    Listed,
    /// The plugin ends the open question of a session the node doesn't run (only without
    /// `questions_outlive_sessions`).
    Sweep,
}

pub const ONE_ANSWER: &str = "at most one device is told its answer was taken";
pub const TAKEN_STAYS_TAKEN: &str = "a question a device was told it answered never opens again";
pub const RIGHT_VERSION: &str = "an answer is taken only for the version of the question it answers";
pub const ONCE: &str = "the session receives the answer at most once";
pub const ONLY_ASKER_OR_PERSON: &str =
    "a question ends unanswered only when its agent withdraws it or a person dismisses it";
pub const NEVER_DROPPED: &str = "an answer taken is never dropped before its session receives it";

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
            dismissed: [false; 2],
            ended: false,
            unlisted: false,
            node_restarted: false,
            swept: false,
            dropped: false,
            attempted_disk: false,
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
            actions.push(Action::Dismiss(d));
        }
        if !state.ended {
            actions.push(Action::End);
        }
        if !state.node_restarted {
            actions.push(Action::NodeRestart);
        }
        if state.unlisted {
            actions.push(Action::Listed);
        }
        if !self.questions_outlive_sessions && state.status == Status::Open && (state.ended || state.unlisted) {
            actions.push(Action::Sweep);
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
            Action::Dismiss(d) => {
                if state.status != Status::Open {
                    return Some(next); // refused, saying who answered or dismissed it
                }
                // Written before the device is told, like an answer; the agent is told it was dismissed.
                (next.status, next.disk) = (Status::Dismissed { by: d }, Status::Dismissed { by: d });
                (next.to_send, next.to_send_disk) = (true, true);
                next.dismissed[usize::from(d)] = true;
            }
            Action::End => next.ended = true,
            Action::NodeRestart => (next.node_restarted, next.unlisted) = (true, true),
            Action::Listed => next.unlisted = false,
            Action::Sweep => {
                (next.status, next.disk, next.swept) = (Status::Withdrawn, Status::Withdrawn, true);
            }
            Action::Send if state.ended => {
                let answer = matches!(state.status, Status::Answered { .. });
                if answer && state.attempted_disk {
                    // A send before the restart may have handed it over: never resumed with it again.
                } else if answer && self.answer_resumes_ended {
                    // Noted on disk as sent before the resume is asked (at most once), the answer its first prompt.
                    (next.received, next.ended) = (state.received + 1, false);
                } else if answer {
                    next.dropped |= state.received == 0;
                }
                (next.to_send, next.to_send_disk) = (false, false);
            }
            Action::Send => {
                next.attempted_disk = true;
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
                !(s.status == Status::Open && s.taken.iter().chain(&s.dismissed).any(|t| *t))
            }),
            Property::always(RIGHT_VERSION, |_, s: &State| !s.wrong_version),
            Property::always(ONCE, |_, s: &State| s.received <= 1),
            Property::always(ONLY_ASKER_OR_PERSON, |_, s: &State| !s.swept),
            Property::always(NEVER_DROPPED, |_, s: &State| !s.dropped),
            Property::sometimes("the session receives the answer", |_, s: &State| s.received == 1),
            Property::sometimes("an ended session is resumed with its answer", |_, s: &State| {
                s.received == 1 && s.node_restarted && matches!(s.status, Status::Answered { .. }) && !s.ended
            }),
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
            (Status::Dismissed { .. }, _) => "Dismissed",
        };
        vec![(0, at)]
    };
    let label = |a: &Action| match a {
        Action::Replace => Some("the agent replaces it"),
        Action::Withdraw => Some("the agent withdraws it"),
        Action::Answer(_) => Some("the first answer to the open version, written to disk"),
        Action::Send => Some("sent to the session, its ID the delivery ID"),
        Action::Restart => Some("the plugin restarts"),
        Action::Dismiss(_) => Some("a person dismisses it, written to disk"),
        Action::End => Some("its session ends"),
        Action::NodeRestart => Some("the node restarts"),
        _ => None,
    };
    let names = [
        ("Open", "open"),
        ("Answered", "answered, not sent yet"),
        ("Sent", "answered and sent"),
        ("Withdrawn", "withdrawn"),
        ("Dismissed", "dismissed, the agent told"),
    ];
    let model = Questions {
        answers_name_their_version: true,
        written_before_taken: true,
        delivery_id_is_the_question: true,
        questions_outlive_sessions: true,
        answer_resumes_ended: true,
    };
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
            Action::Send if before.ended && after.received > before.received => {
                "P ->> A: resumes the ended session, the answer its first prompt".into()
            }
            Action::Send if before.ended => "Note over P: the session has ended: the answer is dropped".into(),
            Action::Send if after.received > before.received => "P ->> A: the answer, as a message".into(),
            Action::Send => "P ->> A: the answer again: the node has handed it over already".into(),
            Action::Sent => "Note over P: notes on disk that it was sent".into(),
            Action::Restart => "Note over P: restarts, with what's on disk".into(),
            Action::Dismiss(d) if after.status != before.status => format!("D{d} ->> P: dismisses it: taken"),
            Action::Dismiss(d) => format!("D{d} ->> P: dismisses it: refused"),
            Action::End => "Note over A: the session ends".into(),
            Action::NodeRestart => "Note over A: the node restarts and doesn't list it yet".into(),
            Action::Listed => "Note over A: the node lists its sessions".into(),
            Action::Sweep => "Note over P: withdraws the question: its session isn't listed".into(),
        };
        lines.push(format!("    {line}"));
    }
    lines.join("\n")
}
