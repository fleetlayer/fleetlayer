//! The sealed directory (sc-9581, step 2b; docs/envelopes.md): with session names sealed, a node puts each session's
//! names (its tab, title and folder) in its session reports as an envelope (kind `session.directory`, subject
//! `<node> <session id>`) sealed to the same readers as summaries ([`crate::sealed::readers`]): itself, the nodes it
//! anchored that have its owner, its owner's own devices when a person owns it, and the admins' devices on the admins'
//! machines (sc-10403). A reader's node opens them in the fleet it lists (`fleetlayer fleet`, the MCP `fleet` tool, the apps through it).
//! The control plane passes them on unread. The clear fields aren't sent while names are sealed (step 2b-ii C3), nor
//! the ones that can carry a name or a folder (`openUrl`, `resumeCommand`); a reader whose own node seals names shows
//! no name for a session whose entry doesn't open, never one the plane put in the clear.
//!
//! - **Believed only from the node it names:** the sender must be that node (by the sign key its anchor names), and
//!   the subject must be that node and that session.
//! - **Rollback:** an entry older than one already opened for the same session isn't shown, and a node never seals a
//!   session's entries with a lower sequence than its last (even when its clock steps back). What's been opened is
//!   remembered in memory only: after the reader restarts, the plane could show it an older entry the node once
//!   signed (an earlier name of that session) until a newer one comes.

use std::collections::HashMap;

use fleetlayer_plane::envelope::{self, Envelope, Letter, Reader};
use serde_json::{Value, json};

use crate::Node;

pub const KIND: &str = "session.directory";

/// The largest sealed entry opened: three short names sealed to every reader.
const MAX_SEALED: usize = 64 * 1024;

/// How many sessions the caches remember before they start again.
const MAX_REMEMBERED: usize = 20_000;

/// What a directory entry holds.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Names {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The session manager's workspace (herdr's), a name its person chose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// The project it's grouped under (`meta.project`): the person's name for it, matched from its folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

/// What a session report carries that names a session, its folder or who last spoke to it: left out while names are
/// sealed. A sender's label (`review (laptop)`) is a tab too.
const CLEAR_META: [&str; 6] = ["tab", "workspace", "openUrl", "resumeCommand", "project", "chosenProject"];
const CLEAR_TOP: [&str; 2] = ["title", "cwd"];

/// Take the names out of a session as reported: what [`CLEAR_META`] and [`CLEAR_TOP`] list, and the senders its turn
/// and its refused messages name.
fn strip(s: &mut Value) {
    if let Some(meta) = s.get_mut("meta").and_then(Value::as_object_mut) {
        for k in CLEAR_META {
            meta.remove(k);
        }
        if let Some(turn) = meta.get_mut("turn").and_then(Value::as_object_mut) {
            turn.remove("from");
        }
        if let Some(r) = meta.get_mut("refusedWhileBlocked").and_then(Value::as_object_mut) {
            r.insert("lastFrom".into(), json!(""));
        }
    }
    if let Some(o) = s.as_object_mut() {
        for k in CLEAR_TOP {
            o.remove(k);
        }
    }
}

pub fn subject(node: &str, session_id: &str) -> String {
    format!("{node} {session_id}")
}

/// What a session's last entry was sealed from and to, its sequence and the entry: sealed again only when the names or
/// the readers change, always with a higher sequence than the last, so no reader ever sees a session's entries go
/// backwards.
struct Last {
    names: Names,
    readers: Vec<String>,
    seq: u64,
    entry: Value,
}

static SEALED: std::sync::Mutex<Option<HashMap<String, Last>>> = std::sync::Mutex::new(None);

/// The highest sequence opened for each session (rollback).
static SEEN: std::sync::Mutex<Option<HashMap<String, u64>>> = std::sync::Mutex::new(None);

fn names_of(s: &Value) -> Names {
    let text = |v: &Value| v.as_str().filter(|t| !t.is_empty()).map(str::to_string);
    Names {
        tab: text(&s["meta"]["tab"]),
        title: text(&s["title"]),
        cwd: text(&s["cwd"]),
        workspace: text(&s["meta"]["workspace"]),
        project: text(&s["meta"]["project"]),
    }
}

/// While this node seals names: add each session's sealed entry to a session report (`link/sessions`), and take its
/// names out of what goes in the clear. One that can't be sealed (no sign key, no readers) goes with no name at all.
pub async fn add_entries(node: &Node, sessions: &mut [Value]) {
    if !crate::sealed_names::on(node) {
        return;
    }
    seal_entries(node, sessions).await;
    for s in sessions.iter_mut() {
        strip(s);
    }
}

pub(crate) async fn seal_entries(node: &Node, sessions: &mut [Value]) {
    let Some(signer) = node.audit.envelope_signer() else { return };
    // The same readers as its summaries: its owner's machines and devices, and the admins' devices on theirs.
    let readers = match crate::sealed::readers(node).await {
        Ok(r) => r,
        Err(e) => return tracing::warn!("session names can't be sealed: {e}"),
    };
    let keys: Vec<String> = readers.iter().map(|r| r.kid().to_string()).collect();
    let mut cache = SEALED.lock().unwrap_or_else(|e| e.into_inner());
    let cache = cache.get_or_insert_with(HashMap::new);
    if cache.len() > MAX_REMEMBERED {
        cache.clear();
    }
    for s in sessions.iter_mut() {
        let Some(id) = s["sessionId"].as_str().filter(|i| !i.is_empty()).map(str::to_string) else { continue };
        let names = names_of(s);
        let last = cache.get(&id);
        if let Some(l) = last
            && l.names == names
            && l.readers == keys
        {
            s["directory"] = l.entry.clone();
            continue;
        }
        // Higher than the last, even when the clock stepped back.
        let now = u64::try_from(jiff::Timestamp::now().as_millisecond()).unwrap_or(0);
        let seq = now.max(last.map_or(0, |l| l.seq + 1));
        match seal(&signer, &node.name, &id, &names, &readers, seq) {
            Ok(entry) => {
                // One post-quantum stanza per reader, about 1.6 KB each: past what a reader opens, nobody would see it.
                if entry.to_string().len() > MAX_SEALED {
                    tracing::warn!(session = %id, readers = readers.len(), "a session's sealed names are too large to open");
                }
                s["directory"] = entry.clone();
                cache.insert(id, Last { names, readers: keys.clone(), seq, entry });
            }
            Err(e) => tracing::warn!(session = %id, "sealing a session's directory entry: {e}"),
        }
    }
}

fn seal(
    signer: &dyn envelope::Signer,
    node: &str,
    session_id: &str,
    names: &Names,
    readers: &[Reader],
    seq: u64,
) -> Result<Value, String> {
    let body = serde_json::to_vec(names).map_err(|e| e.to_string())?;
    let now = jiff::Timestamp::now();
    let subject = subject(node, session_id);
    let letter = Letter { kind: KIND, subject: &subject, seq, at: now.as_second(), body: &body };
    let env = envelope::seal(signer, &letter, readers)?;
    serde_json::to_value(env).map_err(|e| e.to_string())
}

/// This node's sealing key ID, which `link/fleet` takes as `reader`: the plane then sends only the directory entries
/// sealed to it, and none to a caller that names no reader (sc-10475).
pub fn reader_kid(node: &Node) -> Option<String> {
    fleetlayer_plane::envelope::Reader::trusted(&node.pq_public_key).ok().map(|r| r.kid().to_string())
}

/// Open the directory entries in a fleet answer (`link/fleet`): each session whose entry opens, from the node it names,
/// gets its tab, title, folder and workspace from it. An entry that doesn't open is dropped. While this node seals
/// names, every session's clear names are dropped first, so one whose entry doesn't open shows none: the plane can't
/// put a name of its own choosing beside a session.
pub async fn open_in(node: &Node, answer: &mut Value) {
    if crate::sealed_names::on(node) {
        for s in answer.get_mut("sessions").and_then(Value::as_array_mut).into_iter().flatten() {
            strip(s);
        }
    }
    let any = answer["sessions"].as_array().is_some_and(|l| l.iter().any(|s| s.get("directory").is_some()));
    if !any {
        return;
    }
    let senders = crate::sealed::owners_senders(node).await;
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let seen = seen.get_or_insert_with(HashMap::new);
    if seen.len() > MAX_REMEMBERED {
        seen.clear();
    }
    for s in answer.get_mut("sessions").and_then(Value::as_array_mut).into_iter().flatten() {
        let Some(raw) = s.as_object_mut().and_then(|o| o.remove("directory")) else { continue };
        let (Some(at), Some(id)) = (s["node"].as_str(), s["sessionId"].as_str()) else { continue };
        match open_one(&node.pq_identity, &senders, at, id, &raw, seen) {
            Ok(n) => apply(s, &n),
            Err(why) => tracing::debug!(node = %at, session = %id, "a session directory entry didn't open: {why}"),
        }
    }
}

fn open_one(
    me: &age::pq::Identity,
    senders: &HashMap<String, (String, fleetlayer_plane::root::Admin)>,
    at: &str,
    session_id: &str,
    raw: &Value,
    seen: &mut HashMap<String, u64>,
) -> Result<Names, String> {
    if raw.to_string().len() > MAX_SEALED {
        return Err("too large".into());
    }
    let env: Envelope = serde_json::from_value(raw.clone()).map_err(|_| "not an envelope")?;
    let from = senders.get(&env.from).map(|(n, _)| n.as_str()).ok_or("not sealed by a node this one trusts")?;
    if from != at {
        return Err(format!("sealed by {from}, not the node it names"));
    }
    let subject = subject(at, session_id);
    let trusted = |kid: &str| senders.get(kid).map(|(_, a)| a.clone());
    let opened = envelope::open(&env, me, &trusted, (KIND, &subject))?;
    let key = format!("{at}\n{session_id}");
    if seen.get(&key).is_some_and(|s| *s > opened.seq) {
        return Err("older than one already opened".into());
    }
    seen.insert(key, opened.seq);
    serde_json::from_slice(&opened.body).map_err(|_| "its inside isn't a directory entry".into())
}

fn apply(s: &mut Value, n: &Names) {
    if !s["meta"].is_object() {
        s["meta"] = json!({});
    }
    // A tab that would read as a person or a plugin (`person:…`) isn't shown as one, whoever sealed it.
    let tab = n.tab.as_deref().filter(|t| !fleetlayer_protocol::ext::reserved_tab(t));
    s["meta"]["tab"] = json!(tab);
    for (k, v) in [("workspace", &n.workspace), ("project", &n.project)] {
        if let Some(v) = v {
            s["meta"][k] = json!(v);
        }
    }
    s["title"] = json!(n.title);
    s["cwd"] = json!(n.cwd);
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleetlayer_plane::envelope::{EdSigner, Signer};

    #[test]
    fn a_report_sealed_names_carries_no_name_or_folder_in_the_clear() {
        let mut s = json!({
            "sessionId": "s1", "title": "Fix CI", "cwd": "/srv/app",
            "meta": {"tab": "review", "workspace": "work", "openUrl": "herdr://review", "resumeCommand": "cd /srv/app && claude -r s1",
                     "project": "api", "chosenProject": "api", "turn": {"cause": "message", "from": "ci (laptop)"},
                     "refusedWhileBlocked": {"count": 1, "lastFrom": "ci (laptop)"},
                     "address": "w1-p3", "status": "idle", "running": true},
        });
        let before = names_of(&s);
        assert_eq!(before.workspace.as_deref(), Some("work"), "the workspace is sealed with the names");
        strip(&mut s);
        assert_eq!(
            s,
            json!({"sessionId": "s1", "meta": {"address": "w1-p3", "status": "idle", "running": true,
                "turn": {"cause": "message"}, "refusedWhileBlocked": {"count": 1, "lastFrom": ""}}}),
            "only what names nothing is left"
        );
        // An entry opened puts them back for the reader.
        apply(&mut s, &before);
        assert_eq!((s["meta"]["tab"].as_str(), s["meta"]["workspace"].as_str()), (Some("review"), Some("work")));
        assert_eq!(s["meta"]["project"].as_str(), Some("api"));
        // A sealed tab that reads as a person isn't shown as one.
        apply(&mut s, &Names { tab: Some("person:nathan".into()), ..before });
        assert!(s["meta"]["tab"].is_null());
    }

    /// Prints an entry sealed to the phone app's age test key (`AgePqTests`), signed by seed `[1; 32]`, for the phone's
    /// fixture (`SealedDirectoryTests.aRustSealedEntryOpens`): `cargo test -p fleetlayer-node fixture_for_the_phone --
    /// --ignored --nocapture`. Age sealing is random, so each run prints a different entry that opens the same.
    #[test]
    #[ignore = "prints a fixture for the phone app's tests"]
    fn fixture_for_the_phone() {
        const PHONE: &str = include_str!("../tests/fixtures/phone-age-recipient.txt");
        let home = EdSigner::new(fleetlayer_plane::Key::from_seed(&[1; 32]));
        let readers = vec![Reader::trusted(PHONE.trim()).unwrap()];
        let names = Names {
            tab: Some("review".into()),
            title: Some("Fix CI".into()),
            cwd: Some("/srv/app".into()),
            workspace: Some("work".into()),
            project: None,
        };
        println!("{}", seal(&home, "home", "s1", &names, &readers, 42).unwrap());
    }

    #[test]
    fn an_entry_opens_only_from_the_node_it_names_and_never_rolls_back() {
        let home = EdSigner::new(fleetlayer_plane::Key::from_seed(&[1; 32]));
        let other = EdSigner::new(fleetlayer_plane::Key::from_seed(&[2; 32]));
        let me = age::pq::Identity::generate();
        let readers = vec![Reader::trusted(&me.to_public().to_string()).unwrap()];
        let mut senders = HashMap::new();
        senders.insert(home.admin().kid.clone(), ("home".to_string(), home.admin().clone()));
        senders.insert(other.admin().kid.clone(), ("other".to_string(), other.admin().clone()));
        let names = Names {
            tab: Some("review".into()),
            title: Some("Fix CI".into()),
            cwd: Some("/srv/app".into()),
            workspace: None,
            project: None,
        };
        let env = seal(&home, "home", "s1", &names, &readers, 100).unwrap();
        let mut seen = HashMap::new();
        assert_eq!(open_one(&me, &senders, "home", "s1", &env, &mut seen).unwrap(), names);
        // Another node's session, or another session of the same node: not this entry.
        assert!(open_one(&me, &senders, "other", "s1", &env, &mut seen).is_err());
        assert!(open_one(&me, &senders, "home", "s2", &env, &mut seen).is_err());
        // Another node sealing an entry for home's session isn't believed.
        let forged = seal(&other, "home", "s1", &names, &readers, 150).unwrap();
        assert!(open_one(&me, &senders, "home", "s1", &forged, &mut seen).unwrap_err().contains("not the node"));
        // An older entry after a newer one is refused.
        let newer = Names { tab: Some("review-2".into()), ..names.clone() };
        let env2 = seal(&home, "home", "s1", &newer, &readers, 200).unwrap();
        assert_eq!(open_one(&me, &senders, "home", "s1", &env2, &mut seen).unwrap(), newer);
        assert!(open_one(&me, &senders, "home", "s1", &env, &mut seen).unwrap_err().contains("older"));
        let mut s = json!({"node": "home", "sessionId": "s1", "meta": {"tab": "clear"}});
        apply(&mut s, &newer);
        assert_eq!((s["meta"]["tab"].as_str(), s["cwd"].as_str()), (Some("review-2"), Some("/srv/app")));
    }
}
