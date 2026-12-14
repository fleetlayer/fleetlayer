//! Messages held for sessions paused for usage (`docs/usage.md`, "Pausing"), and messages to be typed into a session
//! whose input box can't take them now (its person's text is there, or a menu: `act/typed.rs`, sc-12874). The control plane decides which of this
//! node's sessions are paused and sends the whole set (`link/usage_paused`); the node holds every message and event
//! to them until they carry on, then delivers what it held, oldest first. Only the control plane's own usage notices,
//! which arrive over the link marked as such (`usage_notice`), get past a hold: nothing a session or plugin here sends
//! can, and neither can a sender elsewhere, whatever subkind it names (sc-10032).
//!
//! The set and the held messages are kept in `usage-holds.json` in the node's state directory, so a node that restarts
//! keeps holding before the control plane sends the set again (which then replaces it). A session that carries on is
//! drained: each held message stays on disk until it's handed over, so a crash mid-release loses none, and a message
//! sent meanwhile waits behind them (`crates/fleetlayer-models/src/usage_holds.rs`, sc-9944).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use fleetlayer_protocol::ext::Deliver;
use fleetlayer_protocol::link::PausedSession;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

/// Held messages per session, at most; the oldest goes first.
pub const HELD_MAX: usize = 50;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Held {
    pub deliver: Deliver,
    /// A newer message with the same key replaces this one (a scheduler entry's fires, a watch's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat_key: Option<String>,
    pub at: jiff::Timestamp,
    /// It came by sealed address: handed over, its delivery ID is remembered as long as the address can be used
    /// (sc-10148).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sealed: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct State {
    /// Paused sessions by session ID.
    paused: BTreeMap<String, PausedSession>,
    held: BTreeMap<String, Vec<Held>>,
    /// How many were dropped at the cap, per session, to say on release.
    dropped: BTreeMap<String, usize>,
    /// Who sent the dropped ones, per session.
    #[serde(default)]
    dropped_from: BTreeMap<String, Vec<String>>,
    /// Sessions that carried on and still have held messages to be handed.
    #[serde(default)]
    draining: BTreeSet<String>,
    /// The message a release is handing to each session now, by delivery ID, saved before the handover: one a
    /// restart cut short may have gone in, even once its delivery ID is forgotten.
    #[serde(default)]
    handing: BTreeMap<String, String>,
    /// Sessions whose held messages wait to be typed until their input box reads empty: not the control plane's to
    /// set, so a new pause list leaves them waiting.
    #[serde(default)]
    for_box: BTreeSet<String>,
    /// The sessions a release is running for now (in this process).
    #[serde(skip)]
    running: BTreeSet<String>,
}

/// Why a message is held: the session is paused, or a release is still handing it what was held before.
#[derive(Debug, Clone, PartialEq)]
pub enum Waiting {
    Paused(PausedSession),
    Draining,
    /// Earlier messages wait for the session's input box.
    ForBox,
}

/// What a release does next for a session.
#[derive(Debug, PartialEq)]
pub enum Next {
    /// Hand this over, then call [`Holds::done`]. `again`: a release before a restart was handing it already.
    Hand { held: Box<Held>, again: bool },
    /// Paused again: the release stops, and resumes when the session carries on.
    Paused,
    /// Nothing left: the release is over.
    Done,
}

pub struct Holds {
    state: Mutex<State>,
    path: Option<PathBuf>,
}

impl Holds {
    /// The holds kept in `dir`, or none (a file that can't be read starts empty).
    pub fn new(dir: PathBuf) -> Holds {
        let path = dir.join("usage-holds.json");
        let state = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Holds { state: Mutex::new(state), path: Some(path) }
    }

    #[cfg(test)]
    pub fn in_memory() -> Holds {
        Holds { state: Mutex::default(), path: None }
    }

    fn save(&self, st: &State) {
        let Some(path) = &self.path else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("json.tmp");
        let saved = serde_json::to_vec(st).ok().is_some_and(|b| std::fs::write(&tmp, b).is_ok());
        if !saved || std::fs::rename(&tmp, path).is_err() {
            tracing::warn!("couldn't save {}", path.display());
        }
    }

    /// Why a session is paused, when it is.
    pub async fn paused(&self, session_id: &str) -> Option<PausedSession> {
        self.state.lock().await.paused.get(session_id).cloned()
    }

    /// Hold a delivery when its session is paused or still being drained, at the back of what's held for it. Answers
    /// why and how many are held for it now, or None when it isn't held (it goes in at once).
    pub async fn hold_if_waiting(
        &self,
        session_id: &str,
        deliver: Deliver,
        (repeat_key, sealed): (Option<String>, bool),
    ) -> Option<(Waiting, usize)> {
        let mut st = self.state.lock().await;
        let why = match st.paused.get(session_id) {
            Some(p) => Waiting::Paused(p.clone()),
            None if st.for_box.contains(session_id) => Waiting::ForBox,
            None if st.draining.contains(session_id) => Waiting::Draining,
            None => return None,
        };
        let n = Self::push(&mut st, session_id, deliver, (repeat_key, sealed));
        self.save(&st);
        Some((why, n))
    }

    /// Hold a delivery that couldn't be typed into its session's input box now, at the back of what's held for it, until
    /// the box reads empty ([`Holds::box_free`]). Answers how many are held for it now.
    pub async fn hold_for_box(
        &self,
        session_id: &str,
        deliver: Deliver,
        (repeat_key, sealed): (Option<String>, bool),
    ) -> usize {
        let mut st = self.state.lock().await;
        let n = Self::push(&mut st, session_id, deliver, (repeat_key, sealed));
        st.for_box.insert(session_id.to_string());
        self.save(&st);
        n
    }

    /// A release found the session's input box taken again: it stops, and what's left waits for the box, the message
    /// it was handing first.
    pub async fn wait_for_box(&self, session_id: &str) {
        let mut st = self.state.lock().await;
        st.for_box.insert(session_id.to_string());
        st.draining.remove(session_id);
        st.running.remove(session_id);
        st.handing.remove(session_id);
        self.save(&st);
    }

    /// The sessions whose held messages wait for their input box.
    pub async fn waiting_for_box(&self) -> Vec<String> {
        self.state.lock().await.for_box.iter().cloned().collect()
    }

    /// Session `session_id`'s input box reads empty: its held messages are drained, unless it's paused for usage. True
    /// when the caller should start the release.
    pub async fn box_free(&self, session_id: &str) -> bool {
        let mut st = self.state.lock().await;
        if !st.for_box.remove(session_id) {
            return false;
        }
        st.draining.insert(session_id.to_string());
        let go = !st.paused.contains_key(session_id) && !st.running.contains(session_id);
        if go {
            st.running.insert(session_id.to_string());
        }
        self.save(&st);
        go
    }

    /// Hold a delivery for a paused session: a newer one with the same repeat key replaces the older, and past the cap
    /// the oldest goes. Answers how many are held for it now.
    #[cfg(test)]
    pub async fn hold(&self, session_id: &str, deliver: Deliver, repeat_key: Option<String>) -> usize {
        let mut st = self.state.lock().await;
        let n = Self::push(&mut st, session_id, deliver, (repeat_key, false));
        self.save(&st);
        n
    }

    fn push(st: &mut State, session_id: &str, deliver: Deliver, (repeat_key, sealed): (Option<String>, bool)) -> usize {
        let list = st.held.entry(session_id.to_string()).or_default();
        if let Some(k) = &repeat_key {
            list.retain(|h| h.repeat_key.as_ref() != Some(k));
        }
        // a resend of the same message (its delivery ID) is held once, in its newest place
        list.retain(|h| h.deliver.delivery_id != deliver.delivery_id);
        list.push(Held { deliver, repeat_key, at: jiff::Timestamp::now(), sealed });
        // past the cap the oldest go, never the one a release is handing over now
        let handing = st.handing.get(session_id);
        let over = list.len().saturating_sub(HELD_MAX);
        let mut gone = vec![];
        while gone.len() < over {
            let Some(i) = list.iter().position(|h| Some(&h.deliver.delivery_id) != handing) else { break };
            gone.push(list.remove(i).deliver.from.label);
        }
        let over = gone.len();
        let n = list.len();
        if over > 0 {
            *st.dropped.entry(session_id.to_string()).or_default() += over;
            let from = st.dropped_from.entry(session_id.to_string()).or_default();
            for g in gone {
                if !from.contains(&g) {
                    from.push(g);
                }
            }
        }
        n
    }

    /// The control plane's whole set of this node's paused sessions. Answers the sessions to drain now: those that
    /// carry on, those a release was cut short for (a restart), and any with messages held while this node was away
    /// from the set. Each is marked running until its release ends.
    pub async fn set(&self, paused: Vec<PausedSession>) -> Vec<String> {
        let mut st = self.state.lock().await;
        let new: BTreeMap<String, PausedSession> = paused.into_iter().map(|p| (p.session_id.clone(), p)).collect();
        let gone: Vec<String> = st.paused.keys().filter(|k| !new.contains_key(*k)).cloned().collect();
        st.draining.extend(gone);
        st.paused = new;
        let strays: Vec<String> =
            st.held.keys().filter(|k| !st.paused.contains_key(*k) && !st.for_box.contains(*k)).cloned().collect();
        st.draining.extend(strays);
        let paused: BTreeSet<String> = st.paused.keys().cloned().collect();
        let out: Vec<String> = st
            .draining
            .iter()
            .filter(|k| !paused.contains(*k) && !st.running.contains(*k) && !st.for_box.contains(*k))
            .cloned()
            .collect();
        st.running.extend(out.iter().cloned());
        self.save(&st);
        out
    }

    /// How many held messages were dropped at the cap for `session_id`, and who sent them: told once, then forgotten.
    pub async fn take_dropped(&self, session_id: &str) -> (usize, Vec<String>) {
        let mut st = self.state.lock().await;
        let n = st.dropped.remove(session_id).unwrap_or(0);
        let from = st.dropped_from.remove(session_id).unwrap_or_default();
        if n > 0 {
            self.save(&st);
        }
        (n, from)
    }

    /// The oldest message still held for a session being drained.
    pub async fn next(&self, session_id: &str) -> Next {
        let mut st = self.state.lock().await;
        if st.paused.contains_key(session_id) || st.for_box.contains(session_id) {
            st.running.remove(session_id);
            return Next::Paused;
        }
        match st.held.get(session_id).and_then(|l| l.first()).cloned() {
            Some(h) => {
                let id = h.deliver.delivery_id.clone();
                let again = st.handing.get(session_id) == Some(&id);
                st.handing.insert(session_id.to_string(), id);
                self.save(&st);
                Next::Hand { held: Box::new(h), again }
            }
            None => {
                st.handing.remove(session_id);
                st.held.remove(session_id);
                st.draining.remove(session_id);
                st.running.remove(session_id);
                self.save(&st);
                Next::Done
            }
        }
    }

    /// Takes a held message off the disk once it's handed over (or reported dropped).
    pub async fn done(&self, session_id: &str, delivery_id: &str) {
        let mut st = self.state.lock().await;
        if let Some(l) = st.held.get_mut(session_id) {
            l.retain(|h| h.deliver.delivery_id != delivery_id);
        }
        if st.handing.get(session_id).is_some_and(|h| h == delivery_id) {
            st.handing.remove(session_id);
        }
        self.save(&st);
    }

    /// A release that stopped without finishing (its session isn't listed yet, or its task died): it isn't running
    /// any more, so the next pause list, or [`Holds::resume`], starts it again.
    pub async fn stopped(&self, session_id: &str) {
        self.state.lock().await.running.remove(session_id);
    }

    /// Marks a session's release as running again, when it's draining and no release runs for it: true when the
    /// caller should start it.
    pub async fn resume(&self, session_id: &str) -> bool {
        let mut st = self.state.lock().await;
        let go =
            st.draining.contains(session_id) && !st.paused.contains_key(session_id) && !st.running.contains(session_id);
        if go {
            st.running.insert(session_id.to_string());
        }
        go
    }

    /// Stops draining a session whose release keeps failing: new messages go in at once, and what's held stays for
    /// the next pause list to try again.
    pub async fn give_up(&self, session_id: &str) {
        let mut st = self.state.lock().await;
        st.draining.remove(session_id);
        st.running.remove(session_id);
        self.save(&st);
    }

    /// Everything still held for a session that's gone, taken off the disk: its messages, and how many more were
    /// dropped at the cap and from whom.
    pub async fn drop_all(&self, session_id: &str) -> (Vec<Held>, usize, Vec<String>) {
        let mut st = self.state.lock().await;
        let held = st.held.remove(session_id).unwrap_or_default();
        let n = st.dropped.remove(session_id).unwrap_or(0);
        let from = st.dropped_from.remove(session_id).unwrap_or_default();
        st.draining.remove(session_id);
        st.running.remove(session_id);
        st.handing.remove(session_id);
        st.for_box.remove(session_id);
        self.save(&st);
        (held, n, from)
    }

    #[cfg(test)]
    pub async fn held_for(&self, session_id: &str) -> Vec<Held> {
        self.state.lock().await.held.get(session_id).cloned().unwrap_or_default()
    }

    /// How many messages are held for each paused session, for `fleetlayer status`.
    pub async fn counts(&self) -> BTreeMap<String, usize> {
        let st = self.state.lock().await;
        st.paused.keys().map(|k| (k.clone(), st.held.get(k).map_or(0, Vec::len))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleetlayer_protocol::ext::{DeliveryKind, From};

    fn d(id: &str) -> Deliver {
        Deliver {
            session_id: "s1".into(),
            address: String::new(),
            delivery_id: id.into(),
            kind: DeliveryKind::Message,
            subkind: None,
            untrusted: false,
            from: From::default(),
            text: id.into(),
            body: Some(id.into()),
            meta: None,
        }
    }

    fn paused(id: &str) -> PausedSession {
        PausedSession { session_id: id.into(), until: None, why: "Claude usage is low".into() }
    }

    #[tokio::test]
    async fn the_same_repeat_key_replaces_and_the_cap_drops_the_oldest() {
        crate::test_watchdog::watch();
        let h = Holds::in_memory();
        h.set(vec![paused("s1")]).await;
        assert!(h.paused("s1").await.is_some());
        h.hold("s1", d("fire-1"), Some("scheduler:check".into())).await;
        h.hold("s1", d("note"), None).await;
        assert_eq!(h.hold("s1", d("fire-2"), Some("scheduler:check".into())).await, 2);
        for i in 0..HELD_MAX {
            h.hold("s1", d(&format!("m{i}")), None).await;
        }
        assert_eq!(h.set(vec![]).await, ["s1"]);
        let held = h.held_for("s1").await;
        assert_eq!(held.len(), HELD_MAX);
        assert_eq!(h.take_dropped("s1").await.0, 2, "note and fire-2 went at the cap");
        assert_eq!(held[0].deliver.delivery_id, "m0");
        assert!(h.paused("s1").await.is_none());
    }

    #[tokio::test]
    async fn a_resent_message_is_held_once() {
        crate::test_watchdog::watch();
        let h = Holds::in_memory();
        h.set(vec![paused("s1")]).await;
        h.hold("s1", d("start-1"), None).await;
        h.hold("s1", d("other"), None).await;
        assert_eq!(h.hold("s1", d("start-1"), None).await, 2, "the resend took the first one's place");
        h.set(vec![]).await;
        let held = h.held_for("s1").await;
        let ids: Vec<&str> = held.iter().map(|h| h.deliver.delivery_id.as_str()).collect();
        assert_eq!(ids, ["other", "start-1"]);
    }

    /// A release drains one message at a time, each on disk until it's handed over: a restart mid-release resumes it,
    /// and a message sent meanwhile waits behind the held ones.
    /// sc-10148: a message by sealed address keeps saying so while it's held, across a restart, so its handover
    /// remembers its delivery ID as long as its address can be used.
    #[tokio::test]
    async fn a_held_message_keeps_its_sealed_mark() {
        crate::test_watchdog::watch();
        let dir = tempfile::tempdir().unwrap();
        let h = Holds::new(dir.path().into());
        h.set(vec![paused("s1")]).await;
        h.hold_if_waiting("s1", d("sealed"), (None, true)).await;
        h.hold_if_waiting("s1", d("plain"), (None, false)).await;
        let again = Holds::new(dir.path().into());
        assert_eq!(again.set(vec![]).await, ["s1"]);
        for (want, sealed) in [("sealed", true), ("plain", false)] {
            let Next::Hand { held, .. } = again.next("s1").await else { panic!("{want} is next") };
            assert_eq!((held.deliver.delivery_id.as_str(), held.sealed), (want, sealed));
            again.done("s1", want).await;
        }
    }

    #[tokio::test]
    async fn a_release_drains_from_disk_and_new_messages_wait_behind_it() {
        crate::test_watchdog::watch();
        let dir = tempfile::tempdir().unwrap();
        let h = Holds::new(dir.path().into());
        h.set(vec![paused("s1")]).await;
        assert!(matches!(h.hold_if_waiting("s1", d("a"), (None, false)).await, Some((Waiting::Paused(_), 1))));
        h.hold_if_waiting("s1", d("b"), (None, false)).await;
        assert_eq!(h.set(vec![]).await, ["s1"]);
        assert_eq!(h.set(vec![]).await, Vec::<String>::new(), "already running");
        let Next::Hand { held: first, again } = h.next("s1").await else { panic!("a is next") };
        assert_eq!((first.deliver.delivery_id.as_str(), again), ("a", false));
        // sent while the release runs: behind the held ones
        assert_eq!(h.hold_if_waiting("s1", d("c"), (None, false)).await, Some((Waiting::Draining, 3)));
        h.done("s1", "a").await;
        let Next::Hand { .. } = h.next("s1").await else { panic!("b is next") };
        // the node restarts while b is being handed over: b and c are still there, the next set resumes the release,
        // and b is marked as one that may have gone in already
        let again = Holds::new(dir.path().into());
        assert_eq!(again.set(vec![]).await, ["s1"]);
        for (want, was) in [("b", true), ("c", false)] {
            let Next::Hand { held, again: a } = again.next("s1").await else { panic!("{want} is next") };
            assert_eq!((held.deliver.delivery_id.as_str(), a), (want, was));
            again.done("s1", want).await;
        }
        assert_eq!(again.next("s1").await, Next::Done);
        assert_eq!(again.hold_if_waiting("s1", d("e"), (None, false)).await, None, "drained: it goes in at once");
    }

    #[tokio::test]
    async fn the_cap_never_drops_the_message_being_handed_over() {
        crate::test_watchdog::watch();
        let h = Holds::in_memory();
        h.set(vec![paused("s1")]).await;
        h.hold_if_waiting("s1", d("first"), (None, false)).await;
        h.set(vec![]).await;
        let Next::Hand { .. } = h.next("s1").await else { panic!("first is next") };
        for i in 0..HELD_MAX {
            h.hold_if_waiting("s1", d(&format!("m{i}")), (None, false)).await;
        }
        let held = h.held_for("s1").await;
        assert_eq!(held[0].deliver.delivery_id, "first", "kept while it's handed over");
        assert_eq!(held[1].deliver.delivery_id, "m1", "m0 went at the cap");
        assert_eq!(h.take_dropped("s1").await.0, 1);
    }

    #[tokio::test]
    async fn a_release_stops_when_the_session_is_paused_again() {
        crate::test_watchdog::watch();
        let h = Holds::in_memory();
        h.set(vec![paused("s1")]).await;
        h.hold_if_waiting("s1", d("a"), (None, false)).await;
        h.set(vec![]).await;
        h.set(vec![paused("s1")]).await;
        assert_eq!(h.next("s1").await, Next::Paused);
        assert_eq!(h.set(vec![]).await, ["s1"], "resumed when it carries on again");
        assert!(matches!(h.next("s1").await, Next::Hand { .. }));
    }

    #[tokio::test]
    async fn kept_across_a_restart() {
        crate::test_watchdog::watch();
        let dir = tempfile::tempdir().unwrap();
        let h = Holds::new(dir.path().into());
        h.set(vec![paused("s1")]).await;
        h.hold("s1", d("m"), None).await;
        let again = Holds::new(dir.path().into());
        assert!(again.paused("s1").await.is_some(), "still holding before the control plane sends the set again");
        assert_eq!(again.counts().await["s1"], 1);
        let r = again.set(vec![paused("s1")]).await;
        assert!(r.is_empty(), "still paused: nothing released");
    }
}
