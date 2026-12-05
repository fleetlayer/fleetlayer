//! A model of a switch (`fleetlayer session switch`: `crates/fleetlayer-node/src/switch.rs`, through the control
//! plane's handoff in `crates/fleetlayer-control/src/handoffs.rs`). The node closes the old session, then asks the
//! control plane to hand its work to a new session in the same tab. The control plane keeps the handoff (with its note,
//! which the new session reads by the handoff's ID) and starts the new session, which this same node opens. The
//! control plane's ask can be slow to reach the node, or never reach it; the start can then succeed, fail for certain,
//! or take longer than the control plane waits and still succeed after it gave up. If the switch hears it failed, the
//! node resumes the old session. The node may restart at any point; sessions keep running in their tabs through it, and
//! a tab the session manager was opening can still show its session.
//!
//! What must hold: never two sessions in the tab; a new session can always read its handoff's note; and once
//! everything has settled, the work carries on in one of them.

use stateright::{Model, Property};

pub struct HandoffSwitch {
    /// The control plane keeps the handoff when it doesn't know whether the start succeeded, instead of deleting it
    /// on any error.
    pub keep_unsure_handoff: bool,
    /// After an answer that doesn't say for certain, the switch waits until no start of the tab is on its way or
    /// running (the control plane's ask has had its time, and the node's own start has ended) and resumes the old
    /// session only if no new one runs there, instead of resuming on any error.
    pub resume_only_when_sure: bool,
    /// The switch is kept on disk from just before it closes the old session, and a node that restarts settles it as
    /// it would an answer that didn't say.
    pub switch_survives_restart: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Old {
    Running,
    Closed,
    /// Resumed after the switch failed.
    Resumed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Start {
    NotAsked,
    /// The control plane's ask for the start is on its way to the node.
    Asked,
    /// The node is opening the new session.
    Opening,
    Started,
    Failed,
}

/// What the switch heard from the control plane.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Heard {
    Started,
    Failed,
    /// It stopped waiting: the start may still succeed.
    Unsure,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Switch {
    /// Waiting to close the old session (the switch was asked for).
    Asked,
    /// Closed the old one; the handoff isn't sent yet.
    Closed,
    /// Sent; waiting for the control plane's answer.
    Sent,
    Heard(Heard),
    Done,
    /// The node restarted and the switch was only in memory.
    Forgotten,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct State {
    pub old: Old,
    pub start: Start,
    /// New sessions running in the tab.
    pub new_sessions: u8,
    /// The control plane has the handoff (its note).
    pub handoff: bool,
    pub switch: Switch,
    /// The control plane is still waiting for the start's answer.
    pub plane_waiting: bool,
    pub restarts: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    /// The node closes the old session.
    Close,
    /// The node sends the handoff; the control plane keeps it and asks for the start.
    Send,
    /// The ask reaches the node, which starts opening the session.
    Begin,
    /// The ask never reaches the node (its time runs out on the way).
    Lose,
    /// The new session opens.
    Open,
    /// The start fails for certain: nothing opened.
    Fail,
    /// The control plane answers what the start did.
    Answer,
    /// The control plane stops waiting for the start, which goes on.
    GiveUp,
    /// The switch acts on what it heard.
    Decide,
    /// The node restarts.
    Restart,
}

const MAX_RESTARTS: u8 = 1;

pub const ONE_IN_THE_TAB: &str = "never two sessions in the tab";
pub const NOTE_READABLE: &str = "a new session can read its handoff's note";
pub const WORK_CARRIES_ON: &str = "the work carries on in one session";

impl State {
    fn running(&self) -> u8 {
        self.new_sessions + u8::from(matches!(self.old, Old::Running | Old::Resumed))
    }

    /// A start is on its way to the node or running there.
    fn in_flight(&self) -> bool {
        matches!(self.start, Start::Asked | Start::Opening)
    }

    fn settled(&self) -> bool {
        matches!(self.switch, Switch::Done | Switch::Forgotten) && !self.plane_waiting && !self.in_flight()
    }
}

impl Model for HandoffSwitch {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State {
            old: Old::Running,
            start: Start::NotAsked,
            new_sessions: 0,
            handoff: false,
            switch: Switch::Asked,
            plane_waiting: false,
            restarts: 0,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        match state.switch {
            Switch::Asked => actions.push(Action::Close),
            Switch::Closed => actions.push(Action::Send),
            Switch::Heard(h) => {
                // with the fix, an unsure switch waits for its node's start of the tab to end first
                let wait = self.resume_only_when_sure && h == Heard::Unsure && state.in_flight();
                if !wait {
                    actions.push(Action::Decide);
                }
            }
            Switch::Sent | Switch::Done | Switch::Forgotten => {}
        }
        if state.start == Start::Asked {
            actions.push(Action::Begin);
            actions.push(Action::Lose);
        }
        if state.start == Start::Opening {
            actions.push(Action::Open);
            actions.push(Action::Fail);
        }
        if state.plane_waiting {
            if !state.in_flight() {
                actions.push(Action::Answer);
            }
            actions.push(Action::GiveUp);
        }
        if state.restarts < MAX_RESTARTS {
            actions.push(Action::Restart);
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        let mut next = state.clone();
        match action {
            Action::Close => {
                next.old = Old::Closed;
                next.switch = Switch::Closed;
            }
            Action::Send => {
                next.handoff = true;
                next.start = Start::Asked;
                next.plane_waiting = true;
                next.switch = Switch::Sent;
            }
            Action::Open => {
                next.start = Start::Started;
                next.new_sessions += 1;
            }
            Action::Begin => next.start = Start::Opening,
            Action::Fail | Action::Lose => next.start = Start::Failed,
            Action::Answer => {
                next.plane_waiting = false;
                let heard = if state.start == Start::Started { Heard::Started } else { Heard::Failed };
                if heard == Heard::Failed {
                    next.handoff = false;
                }
                if state.switch == Switch::Sent {
                    next.switch = Switch::Heard(heard);
                }
            }
            Action::GiveUp => {
                next.plane_waiting = false;
                if !self.keep_unsure_handoff {
                    next.handoff = false;
                }
                if state.switch == Switch::Sent {
                    next.switch = Switch::Heard(Heard::Unsure);
                }
            }
            Action::Decide => {
                let Switch::Heard(h) = state.switch else { return None };
                let resume = match h {
                    Heard::Started => false,
                    Heard::Failed => true,
                    // with the fix it looks in the tab (its node's start has ended); without it, any error resumes
                    Heard::Unsure => !self.resume_only_when_sure || state.new_sessions == 0,
                };
                if resume {
                    next.old = Old::Resumed;
                }
                next.switch = Switch::Done;
            }
            Action::Restart => {
                next.restarts += 1;
                // A start on its way or being opened goes on: the session manager's tab outlives the node, and the
                // control plane may ask again over the new link.
                next.switch = match state.switch {
                    Switch::Done => Switch::Done,
                    // not closed yet: the old session runs on, and the switch is asked for again if it's wanted
                    Switch::Asked => Switch::Done,
                    _ if !self.switch_survives_restart => Switch::Forgotten,
                    // kept on disk: settled once the node is back, as for an answer that didn't say
                    Switch::Closed | Switch::Sent | Switch::Heard(_) => Switch::Heard(Heard::Unsure),
                    Switch::Forgotten => Switch::Forgotten,
                };
            }
        }
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(ONE_IN_THE_TAB, |_, s: &State| s.running() <= 1),
            Property::always(NOTE_READABLE, |_, s: &State| s.new_sessions == 0 || s.handoff),
            Property::always(WORK_CARRIES_ON, |_, s: &State| !s.settled() || s.running() == 1),
            Property::sometimes("switched", |_, s: &State| s.settled() && s.new_sessions == 1 && s.old == Old::Closed),
        ]
    }
}

/// A run as a Mermaid sequence diagram: the old session's node, the control plane and the tab.
pub fn sequence_diagram(steps: crate::Run<State, Action>) -> String {
    let mut lines = vec![
        "sequenceDiagram".to_string(),
        "    participant N as Node".to_string(),
        "    participant C as Control plane".to_string(),
        "    participant T as The tab".to_string(),
    ];
    for pair in steps.windows(2) {
        let (before, after) = (&pair[0].0, &pair[1].0);
        let Some(action) = pair[0].1 else { continue };
        let line = match action {
            Action::Close => "N ->> T: closes the old session".into(),
            Action::Send => "N ->> C: hand its work to a new session (the note kept)".into(),
            Action::Begin => "C ->> T: open the new session".into(),
            Action::Lose => "Note over C,T: the ask to open it never arrives".to_string(),
            Action::Open => "Note over T: the new session opens".to_string(),
            Action::Fail => "Note over C,T: the start fails: nothing opened".to_string(),
            Action::Answer => match after.switch {
                Switch::Heard(Heard::Started) => "C -->> N: started".into(),
                _ => "C -->> N: didn't start (the note deleted)".into(),
            },
            Action::GiveUp if before.handoff && !after.handoff => {
                "C -->> N: no answer in time (the note deleted)".into()
            }
            Action::GiveUp => "C -->> N: no answer in time".into(),
            Action::Decide if after.old == Old::Resumed => "N ->> T: resumes the old session".into(),
            Action::Decide => "Note over N: switched".into(),
            Action::Restart => "Note over N: restarts".into(),
        };
        lines.push(format!("    {line}"));
    }
    if let Some((last, _)) = steps.last() {
        if last.running() > 1 {
            lines.push("    Note over N,T: two sessions in the tab".into());
        }
        if last.new_sessions > 0 && !last.handoff {
            lines.push("    Note over C,T: the new session can't read its handoff note".into());
        }
        if last.settled() && last.running() == 0 {
            lines.push("    Note over N,T: no session carries on the work".into());
        }
    }
    lines.join("\n")
}

/// A switch's life, drawn from every state the fixed model reaches (`crate::states`).
pub fn state_diagram() -> String {
    let parts = |s: &State| -> Vec<(u8, &'static str)> {
        let at = match s.switch {
            Switch::Asked => "Asked",
            Switch::Closed => "Closed",
            Switch::Sent => "Sent",
            Switch::Heard(Heard::Started) => "Started",
            Switch::Heard(Heard::Failed) => "Failed",
            Switch::Heard(Heard::Unsure) => "Unsure",
            Switch::Done if s.old == Old::Resumed => "Resumed",
            Switch::Done if s.old == Old::Running => "Untouched",
            Switch::Done => "Switched",
            Switch::Forgotten => "Forgotten",
        };
        vec![(0, at)]
    };
    let label = |a: &Action| match a {
        Action::Close => Some("the old session closes"),
        Action::Send => Some("the handoff is sent"),
        Action::Answer => Some("the control plane answers"),
        Action::GiveUp => Some("no answer in time"),
        Action::Decide => Some("acts on what it heard"),
        Action::Restart => Some("the node restarts"),
        _ => None,
    };
    let names = [
        ("Asked", "waiting for the session to be idle"),
        ("Closed", "old session closed"),
        ("Sent", "handoff sent"),
        ("Started", "heard: started"),
        ("Failed", "heard: didn't start"),
        ("Unsure", "doesn't know"),
        ("Switched", "switched"),
        ("Resumed", "old session resumed"),
        ("Untouched", "old session left running"),
        ("Forgotten", "forgotten"),
    ];
    let model = HandoffSwitch { keep_unsure_handoff: true, resume_only_when_sure: true, switch_survives_restart: true };
    crate::states::state_machine(&[model], &crate::states::Projection { parts: &parts, label: &label, names: &names })
}
