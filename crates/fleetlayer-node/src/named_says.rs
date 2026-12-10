//! Who said a person's message, kept by the session's node (sc-10441). The control plane names a person in front of
//! what they say to a session on a node they don't own (`From <name> (<via>): …`) and tells the node who it was
//! (`SaySpeaker`, with a say or a start's first prompt). The node keeps that with the whole text, and fills a `user`
//! item's `speaker` when it builds a timeline, so a timeline sealed to its reader names the speaker too: the control
//! plane can't read a sealed page to fill it in.
//!
//! Only an item whose text is a kept say (the whole text, or that text with what the harness adds after it: a picture's
//! path, a file's line) names anyone: a line that merely looks like one, typed at the terminal, names nobody. Kept 30
//! days, at most [`MAX`] says, in the node's state folder (`named-says.json`).

use fleetlayer_protocol::link::SaySpeaker;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::Node;

/// How long a say is kept for its timeline (milliseconds).
const KEEP_MS: i64 = 30 * 24 * 3600 * 1000;
/// The most says kept: the oldest go first.
const MAX: usize = 2000;
/// The longest text kept: a longer say is kept by its first part, which is what's matched.
const TEXT_MAX: usize = 64 * 1024;

/// One say whose speaker the control plane named.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Said {
    pub text: String,
    #[serde(flatten)]
    pub speaker: SaySpeaker,
    pub at: i64,
}

fn path(node: &Node) -> std::path::PathBuf {
    crate::sync::state_dir(node).join("named-says.json")
}

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn load(path: &std::path::Path) -> Vec<Said> {
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Keep `speaker` as the one who said `text` (the whole text the node was given, the naming line in front).
pub async fn record(node: &Node, speaker: &SaySpeaker, text: &str) {
    if speaker.person.is_empty() || !text.starts_with("From ") {
        return;
    }
    let _held = LOCK.lock().await;
    let path = path(node);
    let now = jiff::Timestamp::now().as_millisecond();
    let mut list = load(&path);
    list.push(Said { text: cut(text).to_string(), speaker: speaker.clone(), at: now });
    let list = pruned(list, now);
    let written = serde_json::to_vec(&list).map_err(|e| e.to_string()).and_then(|b| {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        crate::inbox::write_private(&path, &b).map_err(|e| e.to_string())
    });
    if let Err(e) = written {
        tracing::warn!("a say's speaker isn't kept for its timeline: {e}");
    }
}

/// Every say kept, for a timeline read.
pub async fn all(node: &Node) -> Vec<Said> {
    let _held = LOCK.lock().await;
    load(&path(node))
}

fn cut(text: &str) -> &str {
    if text.len() <= TEXT_MAX {
        return text;
    }
    let mut end = TEXT_MAX;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The newest [`MAX`] says of the last 30 days.
fn pruned(mut list: Vec<Said>, now: i64) -> Vec<Said> {
    list.retain(|s| now - s.at < KEEP_MS);
    let over = list.len().saturating_sub(MAX);
    list.drain(..over);
    list
}

/// The speaker of a `user` item's `text`, as the timeline names it: `{person, name, via?, line}`, from the newest say
/// it matches.
pub fn speaker_of(says: &[Said], text: &str) -> Option<Value> {
    if !text.starts_with("From ") {
        return None;
    }
    let s = says.iter().rev().find(|s| {
        text == s.text
            || text.strip_prefix(s.text.as_str()).is_some_and(|rest| rest.starts_with('\n'))
            || (s.text.len() + 4 > TEXT_MAX && text.starts_with(&s.text))
    })?;
    let sp = &s.speaker;
    let line = match sp.via.is_empty() {
        true => format!("From {}:", sp.name),
        false => format!("From {} ({}):", sp.name, sp.via),
    };
    Some(json!({"person": sp.person, "name": sp.name, "via": (!sp.via.is_empty()).then_some(&sp.via), "line": line}))
}

/// A timeline item as it's written, with its `speaker` when it's a person's message the control plane named.
pub fn with_speaker(item: &fleetlayer_timeline::Item, says: &[Said]) -> Value {
    let mut v = serde_json::to_value(item).unwrap_or(Value::Null);
    if item.kind.name() == "user"
        && let Some(sp) = item.text.as_deref().and_then(|t| speaker_of(says, t))
    {
        v["speaker"] = sp;
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(text: &str, name: &str, via: &str, at: i64) -> Said {
        Said {
            text: text.into(),
            speaker: SaySpeaker {
                person: "person:masha".into(),
                name: name.into(),
                via: via.into(),
                id: String::new(),
            },
            at,
        }
    }

    #[test]
    fn a_kept_say_names_its_speaker_and_a_look_alike_nobody() {
        let says = vec![said("From Masha (phone): ship it", "Masha", "phone", 1)];
        let sp = speaker_of(&says, "From Masha (phone): ship it").unwrap();
        assert_eq!(
            sp,
            json!({"person": "person:masha", "name": "Masha", "via": "phone", "line": "From Masha (phone):"})
        );
        assert!(speaker_of(&says, "From Masha (phone): ship it\n[Image: /tmp/a.png]").is_some(), "the harness's lines");
        assert!(speaker_of(&says, "From Masha (phone): ship it now").is_none(), "another text");
        assert!(speaker_of(&says, "From Nathan: ship it").is_none(), "typed at the terminal");
        let no_via = vec![said("From Masha: hi", "Masha", "", 1)];
        assert_eq!(speaker_of(&no_via, "From Masha: hi").unwrap()["via"], Value::Null);
    }

    #[test]
    fn a_timeline_item_carries_its_speaker() {
        let says = vec![said("From Masha: hi", "Masha", "", 1)];
        let cx = fleetlayer_timeline::Context { format: "claude-jsonl", home: "", subagent: false };
        let record = |text: &str| json!({"type": "user", "uuid": "u", "message": {"role": "user", "content": text}});
        let items = fleetlayer_timeline::items(cx, &record("From Masha: hi"), 0);
        assert_eq!(with_speaker(&items[0], &says)["speaker"]["name"], "Masha");
        let items = fleetlayer_timeline::items(cx, &record("From Masha: bye"), 0);
        assert!(with_speaker(&items[0], &says).get("speaker").is_none());
    }

    #[test]
    fn old_says_go_and_the_newest_are_kept() {
        let day = 24 * 3600 * 1000;
        let list = vec![said("From A: x", "A", "", 0), said("From B: y", "B", "", 29 * day)];
        let kept = pruned(list, 31 * day);
        assert_eq!(kept.iter().map(|s| s.speaker.name.as_str()).collect::<Vec<_>>(), ["B"]);
        let many: Vec<Said> = (0..MAX as i64 + 5).map(|i| said(&format!("From A: {i}"), "A", "", i)).collect();
        let kept = pruned(many, 100);
        assert_eq!(kept.len(), MAX);
        assert_eq!(kept[0].text, "From A: 5");
    }

    #[test]
    fn a_long_say_is_matched_by_its_first_part() {
        let long = format!("From A: {}", "x".repeat(TEXT_MAX));
        let says = vec![said(cut(&long), "A", "", 1)];
        assert!(speaker_of(&says, &long).is_some());
    }
}
