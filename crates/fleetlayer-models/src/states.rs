//! A model's state machine, drawn from its state graph: every state the model can reach is folded onto the part a
//! reader cares about (a lease's holder, a delivery ID's record, a held message), and each step that changes that part
//! becomes an edge, labelled by what caused it. Being computed, never drawn, a diagram can't drift from its model: the
//! internals page's test compares them.

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::hash::Hash;

use stateright::Model;

/// The most states one diagram walks: the models' setups are small, so more means a model grew unnoticed.
const MAX_STATES: usize = 2_000_000;

/// The start and end of a part's life, as Mermaid draws them.
const ENDS: &str = "[*]";

/// How a model's states fold onto the part a diagram shows.
pub struct Projection<'a, S, A> {
    /// Each part of a state (several: one per lease holder, delivery ID or message) with the name of the state it's in.
    /// A part missing from a state hasn't begun or has ended.
    pub parts: &'a dyn Fn(&S) -> Vec<(u8, &'static str)>,
    /// What an action is called on an edge; none leaves it unlabelled.
    pub label: &'a dyn Fn(&A) -> Option<&'static str>,
    /// What each state is called, by its name in `parts`: a short phrase.
    pub names: &'a [(&'static str, &'static str)],
}

/// The state machine of `parts` over every state `models` can reach, as a Mermaid state diagram.
pub fn state_machine<M>(models: &[M], p: &Projection<M::State, M::Action>) -> String
where
    M: Model,
    M::State: Hash + Eq + Clone,
    M::Action: Clone,
{
    let mut edges: BTreeMap<(&'static str, &'static str), BTreeSet<&'static str>> = BTreeMap::new();
    for model in models {
        let mut seen = HashSet::new();
        let mut queue = VecDeque::new();
        for state in model.init_states() {
            for (_, at) in (p.parts)(&state) {
                edges.entry((ENDS, at)).or_default();
            }
            if seen.insert(state.clone()) {
                queue.push_back(state);
            }
        }
        while let Some(state) = queue.pop_front() {
            assert!(seen.len() <= MAX_STATES, "a state diagram's model reaches over {MAX_STATES} states");
            let before: BTreeMap<u8, &'static str> = (p.parts)(&state).into_iter().collect();
            let mut actions = vec![];
            model.actions(&state, &mut actions);
            for action in actions {
                let Some(next) = model.next_state(&state, action.clone()) else { continue };
                let after: BTreeMap<u8, &'static str> = (p.parts)(&next).into_iter().collect();
                for key in before.keys().chain(after.keys()).collect::<BTreeSet<_>>() {
                    let from = before.get(key).copied().unwrap_or(ENDS);
                    let to = after.get(key).copied().unwrap_or(ENDS);
                    if from != to {
                        let labels = edges.entry((from, to)).or_default();
                        labels.extend((p.label)(&action));
                    }
                }
                if seen.insert(next.clone()) {
                    queue.push_back(next);
                }
            }
        }
    }
    let mut lines = vec!["stateDiagram-v2".to_string()];
    let used: BTreeSet<&str> = edges.keys().flat_map(|(a, b)| [*a, *b]).filter(|s| *s != ENDS).collect();
    for (id, name) in p.names {
        if used.contains(id) {
            lines.push(format!("    state \"{name}\" as {id}"));
        }
    }
    for ((from, to), labels) in edges {
        let labels: Vec<&str> = labels.into_iter().collect();
        match labels.is_empty() {
            true => lines.push(format!("    {from} --> {to}")),
            false => lines.push(format!("    {from} --> {to}: {}", labels.join(" / "))),
        }
    }
    lines.join("\n")
}
