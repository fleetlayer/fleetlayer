//! The plugin's section of `node.yaml`:
//!
//! ```yaml
//! plugins:
//!   - name: slack
//!     command: fleetlayer-slack
//!     grants: [event.publish, message.send]
//!     config:
//!       bot_token_file: ~/.config/fleetlayer/slack-bot-token     # xoxb-…
//!       app_token_file: ~/.config/fleetlayer/slack-app-token     # xapp-…, for Socket Mode
//!       tool: slack
//!       people:
//!         U012ABCDEF: sam
//!       channels:
//!         - id: C0123ALERTS
//!           channel: infrastructure-alerts      # every message becomes an event on this channel
//!         - id: C0456SUPPORT
//!           session: support@server             # a mention of the bot goes to this session
//!       dms:
//!         session: assistant@server
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use regex::Regex;
use serde::Deserialize;

/// The most channels one plugin reads.
const MAX_CHANNELS: usize = 200;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// A file only this Unix user can read, holding the bot token (`xoxb-…`) and nothing else.
    pub bot_token_file: String,
    /// A file only this Unix user can read, holding the app-level token (`xapp-…`, scope `connections:write`) that
    /// opens the Socket Mode connection.
    pub app_token_file: String,
    /// The Slack conversations the plugin acts on.
    #[serde(default)]
    pub channels: Vec<ChannelConfig>,
    /// Direct messages to the bot: where they go.
    #[serde(default)]
    pub dms: Option<DmConfig>,
    /// Slack user ID → Fleetlayer person handle (`U012ABCDEF: sam`), so the message and the policy say who's speaking.
    #[serde(default)]
    pub people: BTreeMap<String, String>,
    /// The tenant to ask the access policy in, before a mention or DM from a person reaches a session
    /// (`person:<handle>` may `message` `service:slack/<route>`). Default: no check beyond `from`.
    #[serde(default)]
    pub tenant: Option<String>,
    /// The name of the `tools:` entry that shares `fleetlayer-slack mcp`, for the reply line in each event and
    /// message. Default: no reply line.
    #[serde(default)]
    pub tool: Option<String>,
    /// Where the outbox and the plugin's position live. Default `~/.local/state/fleetlayer/slack`.
    #[serde(default)]
    pub state_dir: Option<String>,
    /// Slack's Web API (tests point it elsewhere). Default `https://slack.com/api/`.
    #[serde(default)]
    pub api_url: Option<String>,
    /// Tell people what the control plane says concerns them, by a direct message from the bot: a mention in Fleetlayer
    /// (`@david` in a page's chat) and a page shared with them. Needs the `event.subscribe.people` and `event.publish`
    /// grants, a rule naming the plugin (`allow: [{who: plugin:slack@<node>, can: subscribe, to: channel:people}]`),
    /// and the scopes `im:write` and `users:read.email`.
    #[serde(default)]
    pub tell_people: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelConfig {
    /// The conversation's ID (`C0123ABCDEF` for a channel, `G…` for an old private one): names change, IDs don't.
    pub id: String,
    /// Publish every message in it as an event on this Fleetlayer channel (an alerts channel).
    #[serde(default)]
    pub channel: Option<String>,
    /// Rules that give matching messages a subject (only with `channel`).
    #[serde(default)]
    pub routes: Vec<RouteConfig>,
    /// Send a message that mentions the bot here to this session (`support@server`), and let it answer in the thread.
    #[serde(default)]
    pub session: Option<String>,
    /// Whose mentions reach the session: `people` (Slack users listed under `people:`, the default) or `anyone` in
    /// the channel.
    #[serde(default)]
    pub from: From,
    /// Whether agents may post to it through the tool (still under the access policy). Default true.
    #[serde(default = "yes")]
    pub post: bool,
    /// With `session`: once a mention reaches the session, later replies in that thread from people `from:` admits
    /// reach it too, without mentioning the bot again (for 24 hours after the last one). Default false.
    #[serde(default)]
    pub follow_threads: bool,
    /// With `session`: a line every message from here carries to the session, from the config (so trusted), such as
    /// who reads the answers: "Everyone at Acme reads this channel: nothing private".
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DmConfig {
    /// The session direct messages to the bot go to.
    pub session: String,
    /// Whose direct messages reach it: `people` (the default) or `anyone` in the workspace.
    #[serde(default)]
    pub from: From,
    /// A line every direct message carries to the session (`ChannelConfig::note`).
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum From {
    #[default]
    People,
    Anyone,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteConfig {
    /// A regular expression, matched against the message's text (`(?i)` for any case).
    #[serde(rename = "match")]
    pub pattern: String,
    /// Only messages from this sender: a Slack user ID (`U…`), a bot ID (`B…`) or a bot's name.
    #[serde(default)]
    pub sender: Option<String>,
    /// The subject matching messages get.
    pub subject: String,
}

fn yes() -> bool {
    true
}

/// A conversation as the plugin uses it.
#[derive(Debug, Clone)]
pub struct Conversation {
    pub id: String,
    pub channel: Option<String>,
    pub routes: Vec<Route>,
    pub session: Option<String>,
    pub from: From,
    pub post: bool,
    /// Replies in a thread a mention started reach the session too (`ChannelConfig::follow_threads`).
    pub follow_threads: bool,
    /// The config's line for the session about this conversation (`ChannelConfig::note`).
    pub note: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Route {
    pub pattern: Regex,
    pub sender: Option<String>,
    pub subject: String,
}

impl Conversation {
    /// The subject of a message from any of `senders` (user ID, bot ID, bot name) saying `text`.
    pub fn subject(&self, senders: &[&str], text: &str) -> Option<&str> {
        self.routes
            .iter()
            .find(|r| r.sender.as_deref().is_none_or(|s| senders.contains(&s)) && r.pattern.is_match(text))
            .map(|r| r.subject.as_str())
    }
}

/// A channel name Fleetlayer accepts, as the node checks it.
pub fn channel_ok(c: &str) -> bool {
    !c.is_empty() && c.len() <= 100 && c.chars().all(|c| c.is_ascii_alphanumeric() || "-_.:".contains(c))
}

/// A Slack conversation ID: a channel (`C…`), a private channel (`G…`) or a DM (`D…`).
pub fn conversation_id_ok(id: &str) -> bool {
    id.len() >= 9
        && id.len() <= 24
        && id.starts_with(['C', 'G', 'D'])
        && id.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

/// A session address a message can go to: `<tab>@<node>`, a tab, or a session ID.
fn session_ok(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 200 && !s.chars().any(char::is_control)
}

fn person_ok(h: &str) -> bool {
    !h.is_empty() && h.len() <= 64 && h.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

pub fn user_id_ok(u: &str) -> bool {
    u.len() >= 9
        && u.len() <= 24
        && u.starts_with(['U', 'W'])
        && u.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

impl Config {
    /// Every problem at once, or the conversations ready to use.
    pub fn check(&self) -> Result<Vec<Conversation>, String> {
        let mut problems = vec![];
        if self.channels.is_empty() && self.dms.is_none() {
            problems.push("channels names no channel and dms is off: there's nothing to do".to_string());
        }
        if self.channels.len() > MAX_CHANNELS {
            problems.push(format!("at most {MAX_CHANNELS} channels"));
        }
        if let Some(t) = &self.tenant
            && t.trim().is_empty()
        {
            problems.push("tenant is empty: leave it out, or name the tenant to ask the policy in".into());
        }
        if let Some(u) = &self.api_url
            && !u.starts_with("https://")
            && !u.starts_with("http://127.0.0.1")
        {
            problems.push("api_url must be an https URL".into());
        }
        for (user, handle) in &self.people {
            if !user_id_ok(user) {
                problems.push(format!("people: {user:?} isn't a Slack user ID (U0123ABCDEF)"));
            }
            if !person_ok(handle) {
                problems.push(format!("people: {handle:?} isn't a person's handle (letters, digits, - _ .)"));
            }
        }
        let mut out: Vec<Conversation> = vec![];
        for c in &self.channels {
            if !conversation_id_ok(&c.id) || c.id.starts_with('D') {
                problems.push(format!(
                    "{:?} isn't a channel ID (C0123ABCDEF: in Slack, the channel's details, at the bottom)",
                    c.id
                ));
                continue;
            }
            if c.channel.is_none() && c.session.is_none() {
                problems.push(format!(
                    "{}: give it a channel (publish its messages), a session (answer mentions), or both",
                    c.id
                ));
            }
            if let Some(ch) = &c.channel {
                if !channel_ok(ch) {
                    problems.push(format!("{}: channel {ch:?} must be 1 to 100 letters, digits and - _ . :", c.id));
                }
                if out.iter().any(|x| x.channel.as_deref() == Some(ch)) {
                    problems.push(format!("two Slack channels publish on channel {ch}: give one its own channel:"));
                }
            }
            if c.channel.is_none() && !c.routes.is_empty() {
                problems.push(format!("{}: routes give events a subject, so they need channel:", c.id));
            }
            if let Some(s) = &c.session
                && !session_ok(s)
            {
                problems.push(format!("{}: session {s:?} isn't a session address", c.id));
            }
            if out.iter().any(|x| x.id == c.id) {
                problems.push(format!("{} is listed twice", c.id));
            }
            if c.follow_threads && c.session.is_none() {
                problems.push(format!("{}: follow_threads needs session (the session a thread's replies go to)", c.id));
            }
            if let Some(n) = &c.note
                && let Err(e) = note_ok(n)
            {
                problems.push(format!("{}: note {e}", c.id));
            }
            if c.note.is_some() && c.session.is_none() {
                problems.push(format!("{}: note needs session (it's a line in each message to the session)", c.id));
            }
            let mut routes = vec![];
            for (i, rt) in c.routes.iter().enumerate() {
                match Regex::new(&rt.pattern) {
                    Ok(pattern) if !rt.subject.trim().is_empty() && rt.subject.len() <= 200 => routes.push(Route {
                        pattern,
                        sender: rt.sender.clone(),
                        subject: rt.subject.trim().to_string(),
                    }),
                    Ok(_) => problems.push(format!("{} route {}: subject must be 1 to 200 bytes", c.id, i + 1)),
                    Err(e) => problems.push(format!("{} route {}: {e}", c.id, i + 1)),
                }
            }
            out.push(Conversation {
                id: c.id.clone(),
                channel: c.channel.clone(),
                routes,
                session: c.session.clone(),
                from: c.from,
                post: c.post,
                follow_threads: c.follow_threads,
                note: c.note.as_ref().map(|n| n.trim().to_string()),
            });
        }
        if let Some(d) = &self.dms
            && !session_ok(&d.session)
        {
            problems.push(format!("dms: session {:?} isn't a session address", d.session));
        }
        if let Some(Err(e)) = self.dms.as_ref().and_then(|d| d.note.as_deref()).map(note_ok) {
            problems.push(format!("dms: note {e}"));
        }
        if problems.is_empty() { Ok(out) } else { Err(problems.join("; ")) }
    }

    pub fn state_dir(&self, home: &Path) -> PathBuf {
        self.state_dir.as_deref().map(|d| expand(home, d)).unwrap_or_else(|| default_state_dir(home))
    }

    pub fn api_url(&self) -> String {
        let u = self.api_url.clone().unwrap_or_else(|| "https://slack.com/api/".into());
        if u.ends_with('/') { u } else { format!("{u}/") }
    }

    /// Whether a mention or DM from `user` may reach a session under `from`.
    pub fn admits(&self, from: From, user: &str) -> bool {
        from == From::Anyone || self.people.contains_key(user)
    }
}

/// A `note:`: one line of up to 500 bytes with no control characters.
fn note_ok(n: &str) -> Result<(), &'static str> {
    let n = n.trim();
    if n.is_empty() || n.len() > 500 {
        return Err("must be 1 to 500 bytes");
    }
    if n.chars().any(char::is_control) {
        return Err("must be one line, without control characters");
    }
    Ok(())
}

pub fn default_state_dir(home: &Path) -> PathBuf {
    home.join(".local/state/fleetlayer/slack")
}

pub fn expand(home: &Path, p: &str) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if p == "~" => home.to_path_buf(),
        None => PathBuf::from(p),
    }
}

/// A secret file's contents, trimmed. Refused when others can read it, or when it doesn't hold the kind of token
/// expected (`prefix`): a bot token pasted into the app token's file says so instead of failing later.
pub fn read_token_file(path: &Path, prefix: &str) -> Result<String, String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(format!("{} can be read by other users: chmod 600 it", path.display()));
        }
    }
    let s = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let s = s.trim().to_string();
    if s.is_empty() {
        return Err(format!("{} is empty", path.display()));
    }
    if !s.starts_with(prefix) {
        return Err(format!("{} doesn't hold a {prefix}… token", path.display()));
    }
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!("{} holds more than one token", path.display()));
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cfg(v: serde_json::Value) -> Config {
        let mut base = json!({"bot_token_file": "/b", "app_token_file": "/a"});
        base.as_object_mut().unwrap().extend(v.as_object().unwrap().clone());
        serde_json::from_value(base).unwrap()
    }

    #[test]
    fn the_config_is_checked_all_at_once() {
        let bad = cfg(json!({
            "people": {"sam": "Sam Jones"},
            "channels": [
                {"id": "#alerts", "channel": "alerts"},
                {"id": "C0123ABCDEF"},
                {"id": "C0456ABCDEF", "channel": "bad name", "routes": [{"match": "(", "subject": "s"}]},
                {"id": "C0789ABCDEF", "session": "x@y", "routes": [{"match": ".", "subject": "s"}]},
                {"id": "C0789ABCDEF", "session": "x@y"}
            ]
        }));
        let e = bad.check().unwrap_err();
        for part in [
            "isn't a Slack user ID",
            "isn't a person's handle",
            "\"#alerts\" isn't a channel ID",
            "C0123ABCDEF: give it a channel",
            "channel \"bad name\"",
            "C0456ABCDEF route 1",
            "routes give events a subject, so they need channel:",
            "C0789ABCDEF is listed twice",
        ] {
            assert!(e.contains(part), "{part} in {e}");
        }
        assert!(cfg(json!({})).check().unwrap_err().contains("nothing to do"));
        let two =
            cfg(json!({"channels": [{"id": "C0123ABCDEF", "channel": "a"}, {"id": "C0456ABCDEF", "channel": "a"}]}));
        assert!(two.check().unwrap_err().contains("two Slack channels publish on channel a"));
        let notes = cfg(json!({
            "channels": [
                {"id": "C0123ABCDEF", "channel": "a", "note": "x"},
                {"id": "C0456ABCDEF", "session": "x@y", "note": "two\nlines"}
            ],
            "dms": {"session": "x@y", "note": ""}
        }));
        let e = notes.check().unwrap_err();
        for part in
            ["C0123ABCDEF: note needs session", "C0456ABCDEF: note must be one line", "dms: note must be 1 to 500"]
        {
            assert!(e.contains(part), "{part} in {e}");
        }
    }

    #[test]
    fn a_good_config_gives_its_conversations_and_routes() {
        let ok = cfg(json!({
            "people": {"U012ABCDEF": "sam"},
            "channels": [{"id": "C0123ABCDEF", "channel": "alerts", "routes": [
                {"match": "(?i)backup", "subject": "backup"},
                {"match": ".", "sender": "B0GATUS01", "subject": "uptime"}
            ]}],
            "dms": {"session": "assistant@server"}
        }));
        let convs = ok.check().unwrap();
        assert_eq!(convs[0].subject(&["U1"], "Backup failed"), Some("backup"));
        assert_eq!(convs[0].subject(&["U1", "B0GATUS01"], "site down"), Some("uptime"));
        assert_eq!(convs[0].subject(&["U1"], "site down"), None);
        assert!(ok.admits(From::People, "U012ABCDEF"));
        assert!(!ok.admits(From::People, "U999ABCDEF"));
        assert!(ok.admits(From::Anyone, "U999ABCDEF"));
        assert_eq!(ok.api_url(), "https://slack.com/api/");
    }

    #[test]
    fn token_files_must_be_private_and_hold_the_right_token() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t");
        std::fs::write(&p, "xoxb-1-2\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(read_token_file(&p, "xoxb-").unwrap_err().contains("chmod 600"));
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert_eq!(read_token_file(&p, "xoxb-").unwrap(), "xoxb-1-2");
        assert!(read_token_file(&p, "xapp-").unwrap_err().contains("doesn't hold a xapp-… token"));
    }
}
