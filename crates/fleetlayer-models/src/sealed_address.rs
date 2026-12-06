//! A model of sealed session addresses (`crates/fleetlayer-node/src/sealed_names.rs` and the delivery IDs in
//! `deliver.rs`, sc-9581): a message to a session on another node names it by an address only that node can open.
//!
//! The sending node seals the target's name (its tab) to the target node, with the sending session and the message's
//! delivery ID inside. The control plane can't read it: it asks the target node which session it names, and delivers
//! the message there. A hostile plane could deliver it to another session, as another message, or again; so the target
//! node opens the address, refuses it once it's ten minutes old (by the sealer's clock, up to a minute ahead), checks it
//! was sealed for this sending session and this delivery ID and names the session the plane delivered to, and hands the
//! message over once per delivery ID, as every delivery is.
//!
//! The model has two sessions on the target node, one of which may take the other's name; one sealed message; and a
//! plane that delivers it to either session, under either delivery ID, from either sending session, as often as it
//! likes. It can also send deliveries of its own to push the message's ID out of the node's memory, and the address and
//! the remembered ID each run out, in either order.

use stateright::{Model, Property};

pub struct SealedAddress {
    /// The node checks the address names the session the plane delivered to.
    pub names_the_target: bool,
    /// The node checks the address was sealed for this sending session and this delivery ID.
    pub sealed_for_the_message: bool,
    /// The node remembers a sealed message's delivery ID until its address can't be fresh any more, never letting other
    /// deliveries push it out.
    pub id_kept_while_fresh: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct State {
    /// Session 1 now has the name the address names (session 0 had it).
    pub renamed: bool,
    /// The address is over ten minutes old.
    pub stale: bool,
    /// The node remembers the message's delivery ID.
    pub remembered: bool,
    /// Deliveries of the message, to each session.
    pub delivered: [u8; 2],
    /// It went to a session the sender didn't name.
    pub misdelivered: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    /// The other session takes the name (the first one was renamed or closed).
    Rename,
    /// The plane delivers the address to `session`, as the message it was sealed for, or not.
    Deliver { session: usize, as_sealed: bool },
    /// The plane sends deliveries of its own, enough to push the oldest IDs out of the node's memory.
    Flood,
    /// The remembered ID runs out (ten minutes after it was claimed).
    Forget,
    /// The address turns ten minutes old.
    Age,
}

pub const ONCE: &str = "a sealed message is delivered at most once";
pub const ONLY_NAMED: &str = "a sealed message reaches only the session it names";

impl Model for SealedAddress {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State { renamed: false, stale: false, remembered: false, delivered: [0; 2], misdelivered: false }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if !state.renamed {
            actions.push(Action::Rename);
        }
        for session in 0..2 {
            for as_sealed in [true, false] {
                actions.push(Action::Deliver { session, as_sealed });
            }
        }
        if state.remembered {
            actions.push(Action::Flood);
            // Remembered from its claim, by this node's clock; the address's age counts from the sealer's, up to a
            // minute ahead: so the ID can run out first.
            actions.push(Action::Forget);
        }
        if !state.stale {
            actions.push(Action::Age);
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        let mut next = state.clone();
        let named = usize::from(state.renamed);
        match action {
            Action::Rename => next.renamed = true,
            Action::Deliver { session, as_sealed } => {
                let refused = state.stale
                    || (self.sealed_for_the_message && !as_sealed)
                    || (self.names_the_target && session != named)
                    || (as_sealed && state.remembered);
                if refused {
                    return Some(next);
                }
                if as_sealed {
                    next.remembered = true;
                }
                // A delivery not as sealed is under another delivery ID: counted as this message all the same.
                next.delivered[session] += 1;
                next.misdelivered |= session != named;
            }
            Action::Flood | Action::Forget => {
                if !self.id_kept_while_fresh || state.stale {
                    next.remembered = false;
                }
            }
            Action::Age => next.stale = true,
        }
        Some(next)
    }

    fn within_boundary(&self, state: &State) -> bool {
        state.delivered.iter().all(|&n| n <= 2)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(ONCE, |_, s: &State| s.delivered.iter().sum::<u8>() <= 1),
            Property::always(ONLY_NAMED, |_, s: &State| !s.misdelivered),
            Property::sometimes("the message is delivered", |_, s: &State| s.delivered.iter().sum::<u8>() == 1),
        ]
    }
}

/// The address's life on the target node, drawn from every state the fixed model reaches (`crate::states`).
pub fn state_diagram() -> String {
    let parts = |s: &State| -> Vec<(u8, &'static str)> {
        let at = match (s.stale, s.delivered.iter().sum::<u8>() > 0, s.remembered) {
            (true, _, _) => "Stale",
            (false, false, _) => "Fresh",
            (false, true, true) => "Delivered",
            (false, true, false) => "Forgotten",
        };
        vec![(0, at)]
    };
    let label = |a: &Action| match a {
        Action::Deliver { .. } => Some("delivered to the session it names, as the message it was sealed for"),
        Action::Age => Some("ten minutes old: refused from now on"),
        Action::Flood => Some("other deliveries"),
        Action::Forget => Some("the ID runs out"),
        _ => None,
    };
    let names = [
        ("Fresh", "fresh, not delivered"),
        ("Delivered", "delivered: its ID remembered"),
        ("Forgotten", "delivered, its ID forgotten"),
        ("Stale", "over ten minutes old"),
    ];
    let model = SealedAddress { names_the_target: true, sealed_for_the_message: true, id_kept_while_fresh: true };
    crate::states::state_machine(&[model], &crate::states::Projection { parts: &parts, label: &label, names: &names })
}

/// A run as a Mermaid sequence diagram: the plane and the target node.
pub fn sequence_diagram(steps: crate::Run<State, Action>) -> String {
    let mut lines = vec![
        "sequenceDiagram".to_string(),
        "    participant P as Control plane".to_string(),
        "    participant N as Target node".to_string(),
    ];
    for pair in steps.windows(2) {
        let (before, after) = (&pair[0].0, &pair[1].0);
        let Some(action) = pair[0].1 else { continue };
        let line = match action {
            Action::Rename => "Note over N: another session takes the name".to_string(),
            Action::Deliver { session, as_sealed } => {
                let how = if as_sealed { "the sealed message" } else { "the address, as another message" };
                let went = after.delivered != before.delivered;
                format!("P ->> N: {how}, to session {session}: {}", if went { "delivered" } else { "refused" })
            }
            Action::Flood if after.remembered => "P ->> N: deliveries of its own (the ID is kept)".into(),
            Action::Flood => "P ->> N: deliveries of its own: the message's ID is pushed out".into(),
            Action::Forget if after.remembered => "Note over N: ten minutes since its claim (the ID is kept)".into(),
            Action::Forget => "Note over N: ten minutes since its claim: the ID is forgotten".into(),
            Action::Age => "Note over N: the address is ten minutes old".into(),
        };
        lines.push(format!("    {line}"));
    }
    lines.join("\n")
}
