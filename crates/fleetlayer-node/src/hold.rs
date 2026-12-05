//! Messages held for sessions paused for usage (`docs/usage.md`, "Pausing"). The control plane decides which of this
//! node's sessions are paused and sends the whole set (`link/usage_paused`); the node holds every message and event
//! to them until they carry on, then delivers what it held, oldest first. Only the control plane's own usage notices,
//! which arrive over the link, get past a hold: nothing a session or plugin here sends can.
//!
//! The set and the held messages are kept in `usage-holds.json` in the node's state directory, so a node that restarts
//! keeps holding before the control plane sends the set again (which then replaces it).

use std::collections::BTreeMap;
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
}

/// What a session gets when it carries on: its held messages, oldest first, and how many were dropped.
#[derive(Debug, PartialEq)]
pub struct Released {
    pub session_id: String,
    pub held: Vec<Held>,
    pub dropped: usize,
    /// Who sent the dropped ones.
    pub dropped_from: Vec<String>,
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

    /// Hold a delivery for a paused session: a newer one with the same repeat key replaces the older, and past the cap
    /// the oldest goes. Answers how many are held for it now.
    pub async fn hold(&self, session_id: &str, deliver: Deliver, repeat_key: Option<String>) -> usize {
        let mut st = self.state.lock().await;
        let list = st.held.entry(session_id.to_string()).or_default();
        if let Some(k) = &repeat_key {
            list.retain(|h| h.repeat_key.as_ref() != Some(k));
        }
        // a resend of the same message (its delivery ID) is held once, in its newest place
        list.retain(|h| h.deliver.delivery_id != deliver.delivery_id);
        list.push(Held { deliver, repeat_key, at: jiff::Timestamp::now() });
        let over = list.len().saturating_sub(HELD_MAX);
        let gone: Vec<String> = list.drain(..over).map(|h| h.deliver.from.label).collect();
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
        self.save(&st);
        n
    }

    /// The control plane's whole set of this node's paused sessions. Answers the sessions that carry on, with what
    /// was held for them; held messages of a session that's neither paused nor carrying on are kept no longer.
    pub async fn set(&self, paused: Vec<PausedSession>) -> Vec<Released> {
        let mut st = self.state.lock().await;
        let new: BTreeMap<String, PausedSession> = paused.into_iter().map(|p| (p.session_id.clone(), p)).collect();
        let gone: Vec<String> = st.paused.keys().filter(|k| !new.contains_key(*k)).cloned().collect();
        let mut out = vec![];
        for id in gone {
            let held = st.held.remove(&id).unwrap_or_default();
            let dropped = st.dropped.remove(&id).unwrap_or(0);
            let dropped_from = st.dropped_from.remove(&id).unwrap_or_default();
            out.push(Released { session_id: id, held, dropped, dropped_from });
        }
        st.paused = new;
        // Held for a session that was never in the set (it was un-paused while this node was away): delivered too.
        let strays: Vec<String> = st.held.keys().filter(|k| !st.paused.contains_key(*k)).cloned().collect();
        for id in strays {
            let held = st.held.remove(&id).unwrap_or_default();
            let dropped = st.dropped.remove(&id).unwrap_or(0);
            let dropped_from = st.dropped_from.remove(&id).unwrap_or_default();
            out.push(Released { session_id: id, held, dropped, dropped_from });
        }
        self.save(&st);
        out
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
        let r = h.set(vec![]).await;
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].held.len(), HELD_MAX);
        assert_eq!(r[0].dropped, 2, "note and fire-2 went at the cap");
        assert_eq!(r[0].held[0].deliver.delivery_id, "m0");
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
        let r = h.set(vec![]).await;
        let ids: Vec<&str> = r[0].held.iter().map(|h| h.deliver.delivery_id.as_str()).collect();
        assert_eq!(ids, ["other", "start-1"]);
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
