//! The sealed directory (sc-9581, step 2b; docs/envelopes.md): with session names sealed, a node puts each session's
//! names (its tab, title and folder) in its session reports as an envelope (kind `session.directory`, subject
//! `<node> <session id>`) sealed to the same readers as summaries ([`crate::sealed`]): itself and the nodes it anchored.
//! A reader's node opens them in the fleet it lists (`fleetlayer fleet`, the MCP `fleet` tool, the apps through it).
//! The control plane passes them on unread. Until clear names stop (step 2b-ii) the clear fields are still sent too;
//! an opened entry wins over them.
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
    Names { tab: text(&s["meta"]["tab"]), title: text(&s["title"]), cwd: text(&s["cwd"]) }
}

/// Add each session's sealed entry to a session report (`link/sessions`), while this node seals names. One that can't be
/// sealed (no sign key) is left out: readers fall back to what's in the clear.
pub async fn add_entries(node: &Node, sessions: &mut [Value]) {
    if !crate::sealed_names::on(node) {
        return;
    }
    let Some(signer) = node.audit.envelope_signer() else { return };
    let mut keys = vec![node.pq_public_key.clone()];
    keys.extend(crate::sealed::anchored(node).await.into_iter().filter_map(|(_, pin)| pin.pq));
    // In one order whatever order the pins are read in, so the same readers are the same set.
    keys.sort();
    keys.dedup();
    let readers: Vec<Reader> = keys.iter().filter_map(|k| Reader::trusted(k).ok()).collect();
    if readers.is_empty() {
        return;
    }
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

/// Open the directory entries in a fleet answer (`link/fleet`): each session whose entry opens, from the node it names,
/// gets its tab, title and folder from it. An entry that doesn't open is dropped, and the session keeps what's in the
/// clear.
pub async fn open_in(node: &Node, answer: &mut Value) {
    let any = answer["sessions"].as_array().is_some_and(|l| l.iter().any(|s| s.get("directory").is_some()));
    if !any {
        return;
    }
    let senders = crate::sealed::senders(node).await;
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
    s["meta"]["tab"] = json!(n.tab);
    s["title"] = json!(n.title);
    s["cwd"] = json!(n.cwd);
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleetlayer_plane::envelope::{EdSigner, Signer};

    #[test]
    fn an_entry_opens_only_from_the_node_it_names_and_never_rolls_back() {
        let home = EdSigner::new(fleetlayer_plane::Key::from_seed(&[1; 32]));
        let other = EdSigner::new(fleetlayer_plane::Key::from_seed(&[2; 32]));
        let me = age::pq::Identity::generate();
        let readers = vec![Reader::trusted(&me.to_public().to_string()).unwrap()];
        let mut senders = HashMap::new();
        senders.insert(home.admin().kid.clone(), ("home".to_string(), home.admin().clone()));
        senders.insert(other.admin().kid.clone(), ("other".to_string(), other.admin().clone()));
        let names = Names { tab: Some("review".into()), title: Some("Fix CI".into()), cwd: Some("/srv/app".into()) };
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
