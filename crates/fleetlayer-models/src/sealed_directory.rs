//! A model of sealed directory entries (`crates/fleetlayer-node/src/sealed_directory.rs`, sc-9581): how a node shows
//! another node's session names that only the two of them can read.
//!
//! With names sealed, node B puts each session's names in its reports as an entry sealed to the nodes it anchored, with
//! a sequence number that only grows. The control plane passes the entries on unread, and node C opens them in the
//! fleet it lists. The plane can't read them, but it can still pass on an old one again, drop one, or put a name of its
//! own beside a session; and another node of the fleet can seal an entry naming one of B's sessions. So C believes an
//! entry only from the node it names, keeps the highest sequence it has opened for each session, and drops every clear
//! name before opening entries.
//!
//! The model has B's one session, renamed once; another node X that can seal an entry for it; a plane that answers C
//! with any entry it has seen, a name of its own, or nothing; and C, which may restart.

use stateright::{Model, Property};

pub struct SealedDirectory {
    /// C believes an entry only when the node that sealed it is the node it names.
    pub sender_is_named_node: bool,
    /// C keeps the highest sequence it has opened for the session, and refuses a lower one.
    pub keep_highest: bool,
    /// C drops the plane's clear names before opening entries.
    pub drop_clear_names: bool,
    /// C can restart, forgetting the sequences it opened (they're kept in memory only).
    pub reader_restarts: bool,
}

/// An entry: who sealed it, the name inside and its sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Entry {
    /// Sealed by B (or by X).
    pub by_b: bool,
    /// B's first name for the session is 1, its second 2; X's is 0.
    pub name: u8,
    pub seq: u8,
}

/// What C shows for the session: a name B sealed (its number), or one it shouldn't.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Shown {
    Nothing,
    /// A name B sealed for the session.
    Sealed(u8),
    /// A name from anyone else: the plane's own, or X's.
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct State {
    /// B's current name for the session.
    pub name: u8,
    /// The entries sealed so far: the plane has seen every one.
    pub entries: Vec<Entry>,
    /// The highest sequence C has opened for the session.
    pub seen: Option<u8>,
    pub shown: Shown,
    /// The newest of B's names C has shown (a person looking at it remembers across C's restart).
    pub newest_shown: u8,
    /// C showed one of B's names older than one it had shown.
    pub rolled_back: bool,
    pub restarts: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    /// B renames the session.
    Rename,
    /// B seals an entry for its current name.
    Seal,
    /// X seals an entry naming B's session.
    Forge,
    /// The plane answers C with entry `i`.
    Pass(usize),
    /// The plane answers C with a clear name of its own.
    Clear,
    /// C restarts.
    Restart,
}

pub const ONLY_SEALED_NAMES: &str = "a reader shows only a name the session's node sealed for it";
pub const NO_ROLLBACK: &str = "a reader never shows an older name after a newer one";

impl Model for SealedDirectory {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State {
            name: 1,
            entries: vec![],
            seen: None,
            shown: Shown::Nothing,
            newest_shown: 0,
            rolled_back: false,
            restarts: 0,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if state.name == 1 {
            actions.push(Action::Rename);
        }
        let sealed = |name| state.entries.iter().any(|e| e.by_b && e.name == name);
        if !sealed(state.name) {
            actions.push(Action::Seal);
        }
        if !state.entries.iter().any(|e| !e.by_b) {
            actions.push(Action::Forge);
        }
        actions.extend((0..state.entries.len()).map(Action::Pass));
        actions.push(Action::Clear);
        if self.reader_restarts && state.restarts < 1 {
            actions.push(Action::Restart);
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        let mut next = state.clone();
        let next_seq = state.entries.iter().map(|e| e.seq).max().unwrap_or(0) + 1;
        let show = |next: &mut State, shown: Shown| {
            if let Shown::Sealed(n) = shown {
                next.rolled_back |= n < next.newest_shown;
                next.newest_shown = next.newest_shown.max(n);
            }
            next.shown = shown;
        };
        match action {
            Action::Rename => next.name = 2,
            Action::Seal => next.entries.push(Entry { by_b: true, name: state.name, seq: next_seq }),
            // X's entry can carry any sequence: the highest, to outrank B's
            Action::Forge => next.entries.push(Entry { by_b: false, name: 0, seq: 9 }),
            Action::Pass(i) => {
                let e = state.entries[i];
                if self.sender_is_named_node && !e.by_b {
                    return Some(next);
                }
                if self.keep_highest && state.seen.is_some_and(|s| s > e.seq) {
                    return Some(next);
                }
                next.seen = Some(state.seen.map_or(e.seq, |s| s.max(e.seq)));
                show(&mut next, if e.by_b { Shown::Sealed(e.name) } else { Shown::Other });
            }
            Action::Clear => {
                if !self.drop_clear_names {
                    show(&mut next, Shown::Other);
                }
            }
            Action::Restart => {
                next.seen = None;
                next.restarts += 1;
                next.shown = Shown::Nothing;
            }
        }
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(ONLY_SEALED_NAMES, |_, s: &State| s.shown != Shown::Other),
            Property::always(NO_ROLLBACK, |_, s: &State| !s.rolled_back),
            Property::sometimes("the reader shows the session's new name", |_, s: &State| s.shown == Shown::Sealed(2)),
        ]
    }
}

/// What a reader shows for the session, drawn from every state the fixed model reaches (`crate::states`).
pub fn state_diagram() -> String {
    let parts = |s: &State| -> Vec<(u8, &'static str)> {
        let at = match s.shown {
            Shown::Nothing => "Nothing",
            Shown::Sealed(1) => "First",
            Shown::Sealed(_) => "Second",
            Shown::Other => "Other",
        };
        vec![(0, at)]
    };
    let label = |a: &Action| match a {
        Action::Pass(_) => Some("an entry from the session's node, no older than one opened"),
        Action::Restart => Some("the reader restarts"),
        _ => None,
    };
    let names = [
        ("Nothing", "no name"),
        ("First", "the session's first name"),
        ("Second", "its new name"),
        ("Other", "a name its node didn't seal"),
    ];
    let model = SealedDirectory {
        sender_is_named_node: true,
        keep_highest: true,
        drop_clear_names: true,
        reader_restarts: false,
    };
    crate::states::state_machine(&[model], &crate::states::Projection { parts: &parts, label: &label, names: &names })
}

/// A run as a Mermaid sequence diagram: the session's node, the plane and the reader.
pub fn sequence_diagram(steps: crate::Run<State, Action>) -> String {
    let mut lines = vec![
        "sequenceDiagram".to_string(),
        "    participant B as The session's node".to_string(),
        "    participant P as Control plane".to_string(),
        "    participant C as Reader".to_string(),
    ];
    let name = |n: u8| if n == 1 { "the first name" } else { "the new name" };
    for pair in steps.windows(2) {
        let (before, after) = (&pair[0].0, &pair[1].0);
        let Some(action) = pair[0].1 else { continue };
        let line = match action {
            Action::Rename => "Note over B: the session is renamed".to_string(),
            Action::Seal => format!("B ->> P: entry {}: {}, sealed", after.entries.len(), name(before.name)),
            Action::Forge => "Note over P: another node seals an entry naming the session".into(),
            Action::Pass(i) => {
                let e = before.entries[i];
                let what = if e.by_b { name(e.name) } else { "another node's name" };
                if after.shown != before.shown || after.seen != before.seen {
                    format!("P ->> C: entry {}: shows {what}", i + 1)
                } else {
                    format!("P ->> C: entry {}: refused", i + 1)
                }
            }
            Action::Clear if after.shown == Shown::Other => "P ->> C: a name of the control plane's own: shown".into(),
            Action::Clear => "P ->> C: a name of the control plane's own: dropped".into(),
            Action::Restart => "Note over C: restarts, forgetting what it opened".into(),
        };
        lines.push(format!("    {line}"));
    }
    lines.join("\n")
}
