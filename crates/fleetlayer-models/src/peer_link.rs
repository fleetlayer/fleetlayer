//! A model of how a connected fleet's link pins its peer's key history (`crates/fleetlayer-control/src/peer_link.rs`,
//! sc-8088).
//!
//! Each plane pins the key history of each peer it's connected to, and takes a card from that peer only if its
//! history extends the pinned one: so someone holding an old key of the peer can't present a history of their own (a
//! fork) once the real one has moved past it. A card arrives in a handshake (`peer/prove`, `peer/hello`'s answer) and
//! over a live link when the peer refreshes it (`peer/card`). Each is checked against the peer's row as read when the
//! handshake or the link started, then kept (`keep_card`) once the link's proof passes.
//!
//! Two handshakes can run at once, and a link lives for up to an hour, so the pinned history can move between the
//! check and the keep. The checker shows that keeping a card whose history is merely longer than the pinned one
//! (the first `keep_card`) pins a fork, and that checking it against the pinned history in the same step as the
//! write doesn't.

use stateright::{Model, Property};

/// A key history: each entry an event the peer signed. The genuine history goes `A, B`; someone holding the key
/// from `A` can sign a fork `A, C, D`.
pub type History = &'static [char];

/// The cards the peer (or someone holding one of its keys) can present.
pub const CARDS: [History; 4] = [&['A'], &['A', 'B'], &['A', 'C'], &['A', 'C', 'D']];

/// `plane::extends`: `new` starts with all of `pinned`.
pub fn extends(pinned: History, new: History) -> bool {
    new.len() >= pinned.len() && new[..pinned.len()] == *pinned
}

pub struct PeerLink {
    /// `keep_card` checks the card's history extends the pinned one as it writes (in one transaction), instead of
    /// only that it's longer.
    pub keep_checks_pinned: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Session {
    /// No handshake or link.
    Closed,
    /// A handshake started, or a link is up: the peer's row as read then.
    Open { snapshot: History },
    /// A card checked against the snapshot, not yet kept.
    Checked { snapshot: History, card: History },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct State {
    /// The history pinned in the peer's row.
    pub pinned: History,
    pub sessions: [Session; 2],
    /// A keep replaced the pinned history with one that doesn't extend it.
    pub forked: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    /// A handshake starts (or a link comes up) and reads the peer's row.
    Open(usize),
    /// A card arrives (`peer/prove` in a handshake, `peer/card` on a live link) and is checked against the snapshot.
    Present(usize, usize),
    /// The checked card is kept.
    Keep(usize),
    Close(usize),
}

pub const NO_FORK_PINNED: &str = "the pinned history only ever grows";

impl Model for PeerLink {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State { pinned: CARDS[0], sessions: [Session::Closed; 2], forked: false }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        for (s, session) in state.sessions.iter().enumerate() {
            match session {
                Session::Closed => actions.push(Action::Open(s)),
                Session::Open { .. } => {
                    actions.extend((0..CARDS.len()).map(|card| Action::Present(s, card)));
                    actions.push(Action::Close(s));
                }
                Session::Checked { .. } => actions.push(Action::Keep(s)),
            }
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        let mut next = state.clone();
        match action {
            Action::Open(s) => next.sessions[s] = Session::Open { snapshot: state.pinned },
            Action::Present(s, card) => {
                let Session::Open { snapshot } = state.sessions[s] else { return None };
                let card = CARDS[card];
                // `check_peer_card`: a card that doesn't extend the snapshot closes the link
                next.sessions[s] =
                    if extends(snapshot, card) { Session::Checked { snapshot, card } } else { Session::Closed };
            }
            Action::Keep(s) => {
                let Session::Checked { snapshot, card } = state.sessions[s] else { return None };
                if self.keep_checks_pinned && !extends(state.pinned, card) {
                    next.sessions[s] = Session::Closed;
                } else {
                    // the first `keep_card`: a longer history replaces the pinned one
                    if card.len() > state.pinned.len() {
                        next.forked |= !extends(state.pinned, card);
                        next.pinned = card;
                    }
                    // the link is up, still with the row as it read it
                    next.sessions[s] = Session::Open { snapshot };
                }
            }
            Action::Close(s) => next.sessions[s] = Session::Closed,
        }
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(NO_FORK_PINNED, |_, state: &State| !state.forked),
            Property::sometimes("the genuine history is pinned", |_, state: &State| state.pinned == CARDS[1]),
        ]
    }
}

/// A run as a Mermaid sequence diagram: the peer (or whoever holds its old key) and this plane's link.
pub fn sequence_diagram(steps: crate::Run<State, Action>) -> String {
    let show = |history: History| history.iter().map(char::to_string).collect::<Vec<_>>().join(", ");
    let mut lines = vec![
        "sequenceDiagram".to_string(),
        "    participant P as The peer, or a holder of its old key".to_string(),
        "    participant L as This control plane's link".to_string(),
        "    participant R as The peer's row".to_string(),
    ];
    for pair in steps.windows(2) {
        let (before, after) = (&pair[0].0, &pair[1].0);
        let Some(action) = pair[0].1 else { continue };
        let which = |s: usize| if s == 0 { "link 1" } else { "link 2" };
        let line = match action {
            Action::Open(s) => format!("L ->> R: {} reads the pinned history [{}]", which(s), show(before.pinned)),
            Action::Present(s, card) => match after.sessions[s] {
                Session::Checked { snapshot, .. } => format!(
                    "P ->> L: card [{}] on {}: extends [{}], checks out",
                    show(CARDS[card]),
                    which(s),
                    show(snapshot)
                ),
                _ => format!("P ->> L: card [{}] on {}: refused", show(CARDS[card]), which(s)),
            },
            Action::Keep(s) if after.pinned != before.pinned => {
                format!("L ->> R: {} pins [{}]", which(s), show(after.pinned))
            }
            Action::Keep(s) if after.sessions[s] == Session::Closed => format!("L -x R: {} refused at keep", which(s)),
            Action::Keep(_) => continue,
            Action::Close(s) => format!("Note over L: {} closes", which(s)),
        };
        lines.push(format!("    {line}"));
    }
    if steps.last().is_some_and(|(state, _)| state.forked) {
        lines.push("    Note over P,R: a fork replaced the pinned history".into());
    }
    lines.join("\n")
}

/// One handshake or link's life, drawn from every state the fixed model reaches (`crate::states`).
pub fn state_diagram() -> String {
    let parts = |s: &State| -> Vec<(u8, &'static str)> {
        let name = |x: &Session| match x {
            Session::Closed => "Closed",
            Session::Open { .. } => "Open",
            Session::Checked { .. } => "Checked",
        };
        s.sessions.iter().enumerate().map(|(i, x)| (i as u8, name(x))).collect()
    };
    let label = |a: &Action| match a {
        Action::Open(_) => Some("a handshake starts and reads the peer's pinned history"),
        Action::Present(..) => {
            Some("a card arrives and is checked against it; one that doesn't extend it ends the link")
        }
        Action::Keep(_) => Some("kept if it still extends what's pinned now; refused otherwise, ending the link"),
        Action::Close(_) => Some("ends"),
    };
    let names = [
        ("Closed", "no handshake or link"),
        ("Open", "handshake or link up"),
        ("Checked", "card checked, not yet kept"),
    ];
    let model = PeerLink { keep_checks_pinned: true };
    crate::states::state_machine(&[model], &crate::states::Projection { parts: &parts, label: &label, names: &names })
}
