//! Models of Fleetlayer's protocols where the order of steps, crashes or lost messages can cause bugs, each checked
//! by [stateright], which tries every ordering of the steps for a small setup and reports the shortest run that
//! breaks a rule. The tests run the checker, so a model can't drift unnoticed: change the code it describes and the
//! model with it.

pub mod browser_keys;
pub mod leases;
pub mod local_send;
pub mod peer_link;
pub mod peer_send;
pub mod questions;
pub mod sealed_address;
pub mod sealed_directory;
pub mod sealed_wire;
pub mod session_rules;
pub mod states;
pub mod sync_folder;

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;

use stateright::{Expectation, Model};

/// A run: each state with the action taken from it (none from the last).
pub type Run<S, A> = Vec<(S, Option<A>)>;

/// Each state reached, with the state and action it was first reached from.
type CameFrom<S, A> = HashMap<S, Option<(S, A)>>;

/// The shortest run that breaks the `always` property `name`, if any. stateright's checker reports a run, not always
/// the shortest (its search takes the newest state first), and a diagram on the internals page should show the
/// shortest: so a plain breadth-first search here.
pub fn shortest<M>(model: &M, name: &str) -> Option<Run<M::State, M::Action>>
where
    M: Model,
    M::State: Hash + Eq + Clone,
    M::Action: Clone,
{
    let property = model.properties().into_iter().find(|p| p.name == name && p.expectation == Expectation::Always)?;
    let mut came_from: CameFrom<M::State, M::Action> = HashMap::new();
    let mut queue = VecDeque::new();
    for state in model.init_states() {
        if came_from.insert(state.clone(), None).is_none() {
            queue.push_back(state);
        }
    }
    while let Some(state) = queue.pop_front() {
        if !(property.condition)(model, &state) {
            let mut run = vec![(state.clone(), None)];
            let mut at = state;
            while let Some(Some((before, action))) = came_from.get(&at).cloned() {
                run.push((before.clone(), Some(action)));
                at = before;
            }
            run.reverse();
            return Some(run);
        }
        let mut actions = vec![];
        model.actions(&state, &mut actions);
        for action in actions {
            let Some(next) = model.next_state(&state, action.clone()) else { continue };
            if !came_from.contains_key(&next) {
                came_from.insert(next.clone(), Some((state.clone(), action)));
                queue.push_back(next);
            }
        }
    }
    None
}
pub mod handoff_switch;
pub mod usage_holds;
