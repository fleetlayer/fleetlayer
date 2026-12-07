//! The model each running session uses now (`meta.model`), and the models a session can be moved to.
//!
//! Claude Code says it in three places, none of them always:
//!
//! - The `PostModelSwitch` hook, at every change, whoever made it (`from_model`, `to_model`: the model's ID).
//!   `PreModelSwitch` is no use: it fires for a row the person only moved over in the menu.
//! - The `SessionStart` hook, when a session starts new (`model`). A resumed session's event names none.
//! - The transcript: each reply's `message.model`, and what `/model` printed (``Set model to `Haiku 5.5` for this
//!   session only``), for a session whose hooks this plugin never heard (it started first, or the hooks are off).
//!
//! A reply names the model that wrote it, which isn't the session's model when the person switched while that reply
//! was being written: the reply in flight finishes on the old model. So a hook's word stands against a later reply
//! from the model it switched away from. A reply from before the process started says nothing either: a session
//! resumed without `--model` starts on the default, whatever it last used.

use std::collections::HashMap;

use fleetlayer_protocol::ext::{ModelCapabilities, ModelOption, SessionModel};
use jiff::Timestamp;
use serde_json::Value;

/// What Claude Code's model menu offers by name (2.1.337), in its order. `Default` is left out: it's whichever of
/// these the account's plan makes the default.
pub fn offered() -> ModelCapabilities {
    let m = |value: &str, name: &str| ModelOption { value: value.into(), name: name.into() };
    ModelCapabilities { models: vec![m("opus", "Opus"), m("fable", "Fable"), m("sonnet", "Sonnet"), m("haiku", "Haiku")] }
}

/// A model as the transcript names it: by ID (a reply's), or by its display name (what `/model` printed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seen {
    Id(String),
    Name(String),
}

/// What one transcript line says about the session's model, with the line's own time: a reply of the main agent's, or
/// `/model`'s output.
pub fn in_line(v: &Value) -> Option<(Seen, Timestamp)> {
    if v["isSidechain"].as_bool() == Some(true) {
        return None;
    }
    let at = v["timestamp"].as_str()?.parse().ok()?;
    match v["type"].as_str()? {
        "assistant" => {
            let id = v["message"]["model"].as_str().filter(|m| !m.is_empty() && !m.starts_with('<'))?;
            Some((Seen::Id(id.to_string()), at))
        }
        "user" => {
            let said = v["message"]["content"].as_str()?.strip_prefix("<local-command-stdout>Set model to ")?;
            let name = match said.strip_prefix('`') {
                Some(rest) => rest.split('`').next()?,
                None => said.split(" for this session").next()?.split(" and saved").next()?,
            };
            let name = name.trim().trim_end_matches("</local-command-stdout>").trim();
            (!name.is_empty() && name.chars().count() <= 80).then(|| (Seen::Name(name.to_string()), at))
        }
        _ => None,
    }
}

/// A model ID as Claude Code would show it: `claude-opus-5-5` is `Opus 5.5`, `claude-fable-5-2[1m]` is `Fable 5.2
/// (1M context)`, `claude-3-5-sonnet-20241022` is `Sonnet 3.5`. An ID that isn't in that shape is shown as it is.
pub fn display(id: &str) -> String {
    let (base, wide) = match id.strip_suffix("[1m]") {
        Some(b) => (b, " (1M context)"),
        None => (id, ""),
    };
    let named = || {
        let mut parts: Vec<&str> = base.strip_prefix("claude-")?.split('-').collect();
        // A dated ID: `-20241022`.
        if parts.last().is_some_and(|p| p.len() == 8 && p.chars().all(|c| c.is_ascii_digit())) {
            parts.pop();
        }
        let word = |p: &&str| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphabetic());
        let number = |p: &&str| !p.is_empty() && p.len() <= 2 && p.chars().all(|c| c.is_ascii_digit());
        let family = parts.iter().find(|p| word(p))?;
        let version: Vec<&str> = parts.iter().filter(|p| number(p)).copied().collect();
        if version.is_empty() || parts.len() != version.len() + 1 {
            return None;
        }
        let mut name = family.to_string();
        name[..1].make_ascii_uppercase();
        Some(format!("{name} {}", version.join(".")))
    };
    match named() {
        Some(n) => format!("{n}{wide}"),
        None => id.to_string(),
    }
}

/// Which of the offered models a model is, by its ID (`claude-opus-5-5`) or display name (`Opus 5.5`).
fn value_of(model: &str) -> Option<String> {
    let lower = model.to_ascii_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_ascii_alphanumeric()).collect();
    offered().models.into_iter().map(|m| m.value).find(|v| words.contains(&v.as_str()))
}

fn model_of(seen: &Seen) -> SessionModel {
    match seen {
        Seen::Id(id) => SessionModel { name: display(id), id: Some(id.clone()), value: value_of(id) },
        Seen::Name(name) => SessionModel { name: name.clone(), id: None, value: value_of(name) },
    }
}

/// What a hook said of a session's model.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Hooked {
    id: String,
    /// The model it switched away from (`PostModelSwitch`).
    from: Option<String>,
    at: Timestamp,
}

/// Every running session's model, from the hooks and the transcripts.
#[derive(Debug, Default)]
pub struct Models {
    hooked: HashMap<String, Hooked>,
    /// The transcript follower's latest reading for each running session.
    read: HashMap<String, (Seen, Timestamp)>,
    /// When each running session's process started.
    started: HashMap<String, Timestamp>,
    /// What was last told to the node.
    reported: HashMap<String, SessionModel>,
}

impl Models {
    /// One hook event. True when it said something about its session's model.
    pub fn event(&mut self, v: &Value, now: Timestamp) -> bool {
        let Some(session) = v["session_id"].as_str() else { return false };
        let model = |key: &str| v[key].as_str().filter(|m| !m.is_empty()).map(str::to_string);
        match v["hook_event_name"].as_str() {
            Some("PostModelSwitch") => {
                let Some(id) = model("to_model") else { return false };
                self.hooked.insert(session.to_string(), Hooked { id, from: model("from_model"), at: now });
                true
            }
            // A new process: what an earlier one's hooks said is over. A resumed session's event names no model.
            Some("SessionStart") => {
                match model("model") {
                    Some(id) => self.hooked.insert(session.to_string(), Hooked { id, from: None, at: now }),
                    None => self.hooked.remove(session),
                };
                true
            }
            Some("SessionEnd") => self.hooked.remove(session).is_some(),
            _ => false,
        }
    }

    /// The follower's reading of the running sessions' transcripts, and when each one's process started. Sessions no
    /// longer running are forgotten.
    pub fn read(&mut self, running: &[(String, Option<Timestamp>)], read: HashMap<String, (Seen, Timestamp)>) {
        let runs = |id: &String| running.iter().any(|(r, _)| r == id);
        self.started = running.iter().filter_map(|(id, at)| Some((id.clone(), (*at)?))).collect();
        self.read = read;
        self.reported.retain(|id, _| runs(id));
        // A hook's word is kept a while past its session's leaving the list: a session just started may not be listed
        // yet when its `SessionStart` comes.
        let now = Timestamp::now();
        self.hooked.retain(|id, h| runs(id) || now.duration_since(h.at).as_secs() < 600);
    }

    /// The session's model now, as far as anything said.
    pub fn of(&self, session: &str) -> Option<SessionModel> {
        let hooked = self.hooked.get(session);
        // Only a line written by this process counts (a second of slack for the two clocks' rounding).
        let since = self.started.get(session).map(|s| s.as_millisecond() - 1000);
        let read = self.read.get(session).filter(|(_, at)| since.is_none_or(|s| at.as_millisecond() >= s));
        match (hooked, read) {
            (Some(h), Some((seen, at))) => {
                let stale_reply = matches!(seen, Seen::Id(id) if Some(id) == h.from.as_ref() || *id == h.id);
                if *at > h.at && !stale_reply { Some(model_of(seen)) } else { Some(model_of(&Seen::Id(h.id.clone()))) }
            }
            (Some(h), None) => Some(model_of(&Seen::Id(h.id.clone()))),
            (None, Some((seen, _))) => Some(model_of(seen)),
            (None, None) => None,
        }
    }

    /// The sessions whose model isn't what the node was last told, with it: marked as told.
    pub fn changed(&mut self) -> Vec<(String, SessionModel)> {
        let ids: Vec<String> = self.started.keys().chain(self.hooked.keys()).chain(self.read.keys()).cloned().collect();
        let mut out = vec![];
        for id in ids {
            let Some(now) = self.of(&id) else { continue };
            if self.reported.get(&id) != Some(&now) {
                self.reported.insert(id.clone(), now.clone());
                out.push((id, now));
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out.dedup_by(|a, b| a.0 == b.0);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn at(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    #[test]
    fn a_model_id_reads_as_claude_code_shows_it() {
        assert_eq!(display("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(display("claude-fable-5-2[1m]"), "Fable 5.2 (1M context)");
        assert_eq!(display("claude-haiku-5-5-20261001"), "Haiku 5.5");
        assert_eq!(display("claude-3-5-sonnet-20241022"), "Sonnet 3.5");
        assert_eq!(display("claude-opus-5"), "Opus 5");
        // Anything else as it is: a provider's own name, a custom model.
        assert_eq!(display("us.anthropic.claude-opus-5-5-v1:0"), "us.anthropic.claude-opus-5-5-v1:0");
        assert_eq!(display("my-proxy-model"), "my-proxy-model");
        assert_eq!(value_of("claude-opus-5-5").as_deref(), Some("opus"));
        assert_eq!(value_of("Fable 5.2").as_deref(), Some("fable"));
        assert_eq!(value_of("my-proxy-model"), None);
        assert_eq!(value_of("claude-opusplan"), None, "a whole word, not a prefix");
    }

    /// Lines as Claude Code 2.1.337 writes them (a scratch session, 7 Dec 2026), cut down.
    #[test]
    fn a_transcript_line_names_the_model_only_as_a_main_reply_or_models_own_output() {
        let reply = json!({"type": "assistant", "timestamp": "2026-12-07T02:54:10.000Z",
            "message": {"model": "claude-fable-5-2", "content": [{"type": "text", "text": "ok"}]}});
        assert_eq!(in_line(&reply), Some((Seen::Id("claude-fable-5-2".into()), at("2026-12-07T02:54:10Z"))));
        let said = json!({"type": "user", "timestamp": "2026-12-07T02:55:00.000Z", "message": {"role": "user",
            "content": "<local-command-stdout>Set model to `Haiku 5.5` for this session only</local-command-stdout>"}});
        assert_eq!(in_line(&said), Some((Seen::Name("Haiku 5.5".into()), at("2026-12-07T02:55:00Z"))));
        let saved = json!({"type": "user", "timestamp": "2026-12-07T02:55:00.000Z", "message": {"content":
            "<local-command-stdout>Set model to Opus 5.5 and saved as your default for new sessions</local-command-stdout>"}});
        assert_eq!(in_line(&saved).map(|s| s.0), Some(Seen::Name("Opus 5.5".into())));
        // Not a subagent's reply, an error Claude Code wrote itself, or the same words inside a tool's result or a
        // person's message.
        let mut side = reply.clone();
        side["isSidechain"] = json!(true);
        assert_eq!(in_line(&side), None);
        let mut synthetic = reply.clone();
        synthetic["message"]["model"] = json!("<synthetic>");
        assert_eq!(in_line(&synthetic), None);
        let quoted = json!({"type": "user", "timestamp": "2026-12-07T02:55:00.000Z", "message": {"content": [
            {"type": "tool_result", "content": "<local-command-stdout>Set model to `Opus 5.5`"}]}});
        assert_eq!(in_line(&quoted), None);
        let typed = json!({"type": "user", "timestamp": "2026-12-07T02:55:00.000Z",
            "message": {"content": "why did it say Set model to `Opus 5.5`?"}});
        assert_eq!(in_line(&typed), None);
    }

    fn switch(from: &str, to: &str) -> Value {
        json!({"session_id": "s1", "hook_event_name": "PostModelSwitch", "from_model": from, "to_model": to,
            "requested_model": "sonnet", "source": "picker"})
    }

    #[test]
    fn a_session_started_new_has_its_model_at_once_and_a_resumed_one_only_from_its_next_reply() {
        let mut m = Models::default();
        let running = [("s1".to_string(), Some(at("2026-12-07T03:00:00Z")))];
        m.read(&running, HashMap::new());
        assert_eq!(m.of("s1"), None);
        let start = json!({"session_id": "s1", "hook_event_name": "SessionStart", "source": "startup",
            "model": "claude-haiku-5-5"});
        assert!(m.event(&start, at("2026-12-07T03:00:01Z")));
        let haiku = SessionModel { name: "Haiku 5.5".into(), id: Some("claude-haiku-5-5".into()), value: Some("haiku".into()) };
        assert_eq!(m.of("s1"), Some(haiku.clone()));
        assert_eq!(m.changed(), [("s1".to_string(), haiku)]);
        assert!(m.changed().is_empty(), "told once");
        // Resumed (a new process, no model in the event): what it used before says nothing, since it starts on the
        // default unless `--model` says otherwise. Its first reply says.
        let resumed = [("s1".to_string(), Some(at("2026-12-07T04:00:00Z")))];
        let before = HashMap::from([("s1".to_string(), (Seen::Id("claude-haiku-5-5".into()), at("2026-12-07T03:30:00Z")))]);
        assert!(m.event(&json!({"session_id": "s1", "hook_event_name": "SessionStart", "source": "resume"}), at("2026-12-07T04:00:01Z")));
        m.read(&resumed, before);
        assert_eq!(m.of("s1"), None);
        let after = HashMap::from([("s1".to_string(), (Seen::Id("claude-fable-5-2".into()), at("2026-12-07T04:01:00Z")))]);
        m.read(&resumed, after);
        assert_eq!(m.of("s1").map(|m| m.name), Some("Fable 5.2".into()));
    }

    #[test]
    fn a_switch_stands_against_the_reply_that_was_in_flight() {
        let mut m = Models::default();
        let running = [("s1".to_string(), Some(at("2026-12-07T03:00:00Z")))];
        m.read(&running, HashMap::from([("s1".to_string(), (Seen::Id("claude-haiku-5-5".into()), at("2026-12-07T03:10:00Z")))]));
        assert_eq!(m.of("s1").map(|m| m.name), Some("Haiku 5.5".into()));
        // The person only moved over a row: nothing changed.
        let mut pre = switch("claude-haiku-5-5", "claude-opus-5-5");
        pre["hook_event_name"] = json!("PreModelSwitch");
        assert!(!m.event(&pre, at("2026-12-07T03:11:00Z")));
        assert!(m.event(&switch("claude-haiku-5-5", "claude-sonnet-5-5"), at("2026-12-07T03:11:00Z")));
        assert_eq!(m.of("s1").and_then(|m| m.value), Some("sonnet".into()));
        // The reply that was being written finishes on Haiku, after the switch: the session is still on Sonnet.
        m.read(&running, HashMap::from([("s1".to_string(), (Seen::Id("claude-haiku-5-5".into()), at("2026-12-07T03:11:20Z")))]));
        assert_eq!(m.of("s1").map(|m| m.name), Some("Sonnet 5.5".into()));
        // A later reply from a third model means a switch no hook told of: the transcript's word.
        m.read(&running, HashMap::from([("s1".to_string(), (Seen::Id("claude-opus-5-5".into()), at("2026-12-07T03:20:00Z")))]));
        assert_eq!(m.of("s1").map(|m| m.name), Some("Opus 5.5".into()));
        // With no hooks at all, `/model`'s own output is the latest word.
        let mut plain = Models::default();
        plain.read(&running, HashMap::from([("s1".to_string(), (Seen::Name("Haiku 5.5".into()), at("2026-12-07T03:12:00Z")))]));
        let haiku = SessionModel { name: "Haiku 5.5".into(), id: None, value: Some("haiku".into()) };
        assert_eq!(plain.of("s1"), Some(haiku));
        // A session that ended is forgotten.
        assert!(m.event(&json!({"session_id": "s1", "hook_event_name": "SessionEnd"}), at("2026-12-07T03:30:00Z")));
        m.read(&[], HashMap::new());
        assert_eq!(m.of("s1"), None);
    }
}
