//! A model of how a node stops naming sessions to a control plane that seals names (`crates/fleetlayer-node/src/link.rs`,
//! `sealed_names.rs`, `sessions.rs`; sc-9581, sc-10036).
//!
//! With names sealed, a node names a session to the control plane by its session ID, never its tab. It learns that the
//! plane seals from the plane's welcome, and from then on seals for good (it records it in a file). A request works out
//! the name it sends, then waits for the link if it's down, and a plane can be restarted with sealing switched on while
//! the link is down: so a name worked out before the node knew could reach a plane that seals. The node's link counts
//! the times the node began sealing (bumped by the welcome before the new link is published), and a request that waited
//! while that count changed is refused, to be asked again, sealed.
//!
//! The model has one node, two of its requests and its session reports, a plane that may restart once with sealing on,
//! and a link that goes down and comes back.

use stateright::{Model, Property};

/// The node's requests.
pub const REQUESTS: usize = 2;

pub struct SealedWire {
    /// A request that waited while the node began sealing is refused (sc-10036).
    pub refuse_after_sealing: bool,
    /// The count a request is checked against is taken when it works out its name, not when it starts waiting.
    pub count_from_naming: bool,
    /// The node seals on its own (`names: {sealed: true}` in node.yaml), from its start.
    pub node_seals_itself: bool,
}

/// A request, step by step.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Request {
    Idle,
    /// Its name worked out: clear (the session's tab) or not (its ID), with the count taken then.
    Named {
        clear: bool,
        count: u8,
    },
    /// Waiting for the link, checked against `count`.
    Waiting {
        clear: bool,
        count: u8,
    },
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct State {
    /// The plane seals names.
    pub plane_seals: bool,
    pub restarted: bool,
    pub link_up: bool,
    pub link_drops: u8,
    /// The node knows names are sealed (heard in a welcome, or recorded in its file, or sealing itself).
    pub node_seals: bool,
    /// How many times the node began sealing.
    pub sealing_count: u8,
    pub requests: [Request; REQUESTS],
    /// The node has sent its session report on this link.
    pub reported: bool,
    /// The plane received a clear name while it sealed.
    pub leaked: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    /// The plane restarts with sealing on: the link drops.
    Restart,
    /// The link drops (a network fault).
    Drop,
    /// The node links: the welcome says whether the plane seals, and the node begins sealing first.
    Link,
    /// The node sends its session report.
    Report,
    /// A request works out the name it sends.
    Name(usize),
    /// It asks for the link (`peer_within`), waiting if it's down.
    Wait(usize),
    /// The link is up: it goes, or is refused.
    Send(usize),
}

pub const NO_CLEAR_NAME: &str = "a control plane that seals never receives a clear name";

impl Model for SealedWire {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State {
            plane_seals: false,
            restarted: false,
            link_up: true,
            link_drops: 0,
            node_seals: self.node_seals_itself,
            sealing_count: 0,
            requests: [Request::Idle; REQUESTS],
            reported: true,
            leaked: false,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if !state.restarted {
            actions.push(Action::Restart);
        }
        if state.link_up && state.link_drops < 1 {
            actions.push(Action::Drop);
        }
        if !state.link_up {
            actions.push(Action::Link);
        }
        if state.link_up && !state.reported {
            actions.push(Action::Report);
        }
        for (r, request) in state.requests.iter().enumerate() {
            match request {
                Request::Idle => actions.push(Action::Name(r)),
                Request::Named { .. } => actions.push(Action::Wait(r)),
                Request::Waiting { .. } if state.link_up => actions.push(Action::Send(r)),
                _ => {}
            }
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        let mut next = state.clone();
        let receive = |next: &mut State, clear: bool| next.leaked |= clear && next.plane_seals;
        match action {
            Action::Restart => {
                next.plane_seals = true;
                next.restarted = true;
                next.link_up = false;
            }
            Action::Drop => {
                next.link_up = false;
                next.link_drops += 1;
            }
            Action::Link => {
                if state.plane_seals && !state.node_seals {
                    next.node_seals = true;
                    next.sealing_count += 1;
                }
                next.link_up = true;
                next.reported = false;
            }
            Action::Report => {
                next.reported = true;
                receive(&mut next, !state.node_seals);
            }
            Action::Name(r) => {
                next.requests[r] = Request::Named { clear: !state.node_seals, count: state.sealing_count };
            }
            Action::Wait(r) => {
                let Request::Named { clear, count } = state.requests[r] else { return None };
                let count = if self.count_from_naming { count } else { state.sealing_count };
                next.requests[r] = Request::Waiting { clear, count };
            }
            Action::Send(r) => {
                let Request::Waiting { clear, count } = state.requests[r] else { return None };
                next.requests[r] = Request::Done;
                if !(self.refuse_after_sealing && count != state.sealing_count) {
                    receive(&mut next, clear);
                }
            }
        }
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(NO_CLEAR_NAME, |_, s: &State| !s.leaked),
            Property::sometimes("a request reaches a control plane that seals", |_, s: &State| {
                s.plane_seals && s.requests.iter().all(|r| *r == Request::Done)
            }),
        ]
    }
}

/// A request's life, drawn from every state the fixed model reaches (`crate::states`).
pub fn state_diagram() -> String {
    let parts = |s: &State| -> Vec<(u8, &'static str)> {
        let name = |r: &Request| match r {
            Request::Idle => "Idle",
            Request::Named { clear: true, .. } => "NamedClear",
            Request::Named { clear: false, .. } => "NamedSealed",
            Request::Waiting { clear: true, .. } => "WaitingClear",
            Request::Waiting { clear: false, .. } => "WaitingSealed",
            Request::Done => "Done",
        };
        s.requests.iter().enumerate().map(|(r, x)| (r as u8, name(x))).collect()
    };
    let label = |a: &Action| match a {
        Action::Name(_) => Some("works out its name"),
        Action::Wait(_) => Some("asks for the link, noting the sealing count"),
        Action::Send(_) => Some("sent, or refused if the node began sealing since"),
        _ => None,
    };
    let names = [
        ("Idle", "not asked"),
        ("NamedClear", "named by its tab (sealing not heard of)"),
        ("NamedSealed", "named by its session ID"),
        ("WaitingClear", "waiting for the link, named by its tab"),
        ("WaitingSealed", "waiting for the link, named by its ID"),
        ("Done", "sent or refused"),
    ];
    let model = SealedWire { refuse_after_sealing: true, count_from_naming: true, node_seals_itself: false };
    crate::states::state_machine(&[model], &crate::states::Projection { parts: &parts, label: &label, names: &names })
}

/// A run as a Mermaid sequence diagram: the node's requests, its link and the plane.
pub fn sequence_diagram(steps: crate::Run<State, Action>) -> String {
    let mut lines = vec![
        "sequenceDiagram".to_string(),
        "    participant N as Node".to_string(),
        "    participant P as Control plane".to_string(),
    ];
    let named = |clear: bool| if clear { "its tab" } else { "its session ID" };
    for pair in steps.windows(2) {
        let (before, after) = (&pair[0].0, &pair[1].0);
        let Some(action) = pair[0].1 else { continue };
        let line = match action {
            Action::Restart => "Note over P: restarts, sealing names: the link drops".to_string(),
            Action::Drop => "Note over N,P: the link drops".into(),
            Action::Link if after.sealing_count > before.sealing_count => {
                "P ->> N: welcome: names are sealed (the node begins sealing, count goes up)".into()
            }
            Action::Link => "P ->> N: welcome".into(),
            Action::Report => {
                format!("N ->> P: session report, names {}", if before.node_seals { "sealed" } else { "clear" })
            }
            Action::Name(r) => match after.requests[r] {
                Request::Named { clear, count } => {
                    format!("Note over N: request {r} names a session by {}, count {count}", named(clear))
                }
                _ => continue,
            },
            Action::Wait(r) => match after.requests[r] {
                Request::Waiting { count, .. } if before.link_up => {
                    format!("Note over N: request {r} finds the link up, count {count}")
                }
                Request::Waiting { count, .. } => format!("Note over N: request {r} waits for the link, count {count}"),
                _ => continue,
            },
            Action::Send(r) => match before.requests[r] {
                Request::Waiting { count, .. } if !after.leaked && count != before.sealing_count => {
                    format!("Note over N: request {r} refused: names became sealed while it waited")
                }
                Request::Waiting { clear, .. } => format!("N ->> P: request {r}, naming a session by {}", named(clear)),
                _ => continue,
            },
        };
        lines.push(format!("    {line}"));
    }
    lines.join("\n")
}
