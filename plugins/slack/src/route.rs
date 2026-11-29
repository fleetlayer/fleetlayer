//! Which Slack events become what: a message in a channel with `channel:` becomes an event there; a mention of the
//! bot in a channel with `session:`, or a direct message when `dms:` is on, goes to that session. Plain functions over
//! the event's JSON, so they're tested without Slack.

use jiff::Timestamp;
use serde_json::Value;

use crate::config::{Config, Conversation};
use crate::render::key;
use crate::store::{Item, Target};

/// Message subtypes that are someone saying something. Edits, deletions, joins and topic changes aren't.
const SAID: &[&str] = &["bot_message", "thread_broadcast", "file_share", "me_message"];

/// Who the bot is, from `auth.test`: its own messages are never read back.
#[derive(Debug, Clone, Default)]
pub struct Me {
    pub user: String,
    pub bot_id: String,
}

/// What one event leads to.
#[derive(Debug, Default, PartialEq)]
pub struct Routed {
    pub items: Vec<Item>,
    /// A mention or DM from someone `from:` doesn't admit: (conversation, thread to answer in, user).
    pub turned_away: Option<(String, String, String)>,
    /// The conversation and `ts` seen, for the position.
    pub seen: Option<(String, String)>,
}

pub fn conversation<'a>(convs: &'a [Conversation], id: &str) -> Option<&'a Conversation> {
    convs.iter().find(|c| c.id == id)
}

fn is_mine(ev: &Value, me: &Me) -> bool {
    (!me.user.is_empty() && ev["user"].as_str() == Some(me.user.as_str()))
        || (!me.bot_id.is_empty() && ev["bot_id"].as_str() == Some(me.bot_id.as_str()))
}

fn said(ev: &Value) -> bool {
    match ev["subtype"].as_str() {
        None => true,
        Some(s) => SAID.contains(&s),
    }
}

fn item(conv: &str, ts: &str, target: Target, ev: &Value) -> Item {
    Item { key: key(conv, ts), target, message: slim(ev), since: Timestamp::now(), error: None }
}

fn clipped(v: &Value, max: usize) -> Value {
    match v.as_str() {
        Some(s) => Value::String(crate::render::clip(s, max)),
        None => Value::Null,
    }
}

/// Only what the plugin reads of a message, each part capped, so the queues stay small whatever was posted.
pub fn slim(ev: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for k in ["type", "subtype", "channel", "channel_type", "user", "bot_id", "username", "ts", "thread_ts"] {
        if let Some(v) = ev[k].as_str() {
            out.insert(k.into(), Value::String(crate::render::clip(v, 200)));
        }
    }
    out.insert("text".into(), clipped(&ev["text"], 16_000));
    if let Some(n) = ev["bot_profile"]["name"].as_str() {
        out.insert("bot_profile".into(), serde_json::json!({"name": crate::render::clip(n, 200)}));
    }
    let attachments: Vec<Value> = ev["attachments"]
        .as_array()
        .into_iter()
        .flatten()
        .take(10)
        .map(|a| {
            let fields: Vec<Value> = a["fields"]
                .as_array()
                .into_iter()
                .flatten()
                .take(20)
                .map(|f| serde_json::json!({"title": clipped(&f["title"], 1_000), "value": clipped(&f["value"], 1_000)}))
                .collect();
            serde_json::json!({"pretext": clipped(&a["pretext"], 4_000), "title": clipped(&a["title"], 4_000),
                               "text": clipped(&a["text"], 4_000), "fallback": clipped(&a["fallback"], 4_000), "fields": fields})
        })
        .collect();
    if !attachments.is_empty() {
        out.insert("attachments".into(), Value::Array(attachments));
    }
    let blocks: Vec<Value> = ev["blocks"]
        .as_array()
        .into_iter()
        .flatten()
        .take(20)
        .map(|b| {
            let fields: Vec<Value> = b["fields"]
                .as_array()
                .into_iter()
                .flatten()
                .take(10)
                .map(|f| serde_json::json!({"text": clipped(&f["text"], 2_000)}))
                .collect();
            serde_json::json!({"text": {"text": clipped(&b["text"]["text"], 4_000)}, "fields": fields})
        })
        .collect();
    if !blocks.is_empty() {
        out.insert("blocks".into(), Value::Array(blocks));
    }
    let files: Vec<Value> = ev["files"]
        .as_array()
        .into_iter()
        .flatten()
        .take(10)
        .map(
            |f| serde_json::json!({"name": clipped(if f["name"].is_string() { &f["name"] } else { &f["title"] }, 300)}),
        )
        .collect();
    if !files.is_empty() {
        out.insert("files".into(), Value::Array(files));
    }
    Value::Object(out)
}

/// The items for one Events API event (`payload.event`).
pub fn route(cfg: &Config, convs: &[Conversation], me: &Me, ev: &Value) -> Routed {
    let mut out = Routed::default();
    let (Some(conv_id), Some(ts)) = (ev["channel"].as_str(), ev["ts"].as_str()) else {
        return out;
    };
    if is_mine(ev, me) || ev["hidden"].as_bool() == Some(true) {
        return out;
    }
    let conv = conversation(convs, conv_id);
    match ev["type"].as_str() {
        Some("app_mention") => {
            let Some(c) = conv else { return out };
            let Some(session) = &c.session else { return out };
            let user = ev["user"].as_str().unwrap_or_default();
            if user.is_empty() || !ev["bot_id"].is_null() {
                return out;
            }
            if cfg.admits(c.from, user) {
                let target = Target::Session { session: session.clone(), route: c.id.clone() };
                out.items.push(item(conv_id, ts, target, ev));
            } else {
                out.turned_away = Some((conv_id.into(), ev["thread_ts"].as_str().unwrap_or(ts).into(), user.into()));
            }
        }
        Some("message") if said(ev) => {
            if let Some(c) = conv {
                out.seen = Some((conv_id.into(), ts.into()));
                if let Some(channel) = &c.channel {
                    out.items.push(item(conv_id, ts, Target::Channel { channel: channel.clone() }, ev));
                }
            } else if ev["channel_type"].as_str() == Some("im")
                && let Some(d) = &cfg.dms
            {
                let user = ev["user"].as_str().unwrap_or_default();
                if user.is_empty() || !ev["bot_id"].is_null() {
                    return out;
                }
                if cfg.admits(d.from, user) {
                    let target = Target::Session { session: d.session.clone(), route: "dm".into() };
                    out.items.push(item(conv_id, ts, target, ev));
                } else {
                    out.turned_away =
                        Some((conv_id.into(), ev["thread_ts"].as_str().unwrap_or(ts).into(), user.into()));
                }
            }
        }
        _ => {}
    }
    out
}

/// The items for messages read back from a conversation's history after the connection was down: its events, and
/// the mentions of the bot among them for its session. `messages` come from `conversations.history`.
pub fn backfill(cfg: &Config, conv: &Conversation, me: &Me, messages: &[Value]) -> Vec<Item> {
    let mention = format!("<@{}>", me.user);
    let mut items = vec![];
    for m in messages {
        let mut ev = m.clone();
        ev["channel"] = Value::String(conv.id.clone());
        if ev["type"].is_null() {
            ev["type"] = Value::String("message".into());
        }
        let Some(ts) = ev["ts"].as_str().map(str::to_string) else { continue };
        if is_mine(&ev, me) || !said(&ev) {
            continue;
        }
        if let Some(channel) = &conv.channel {
            items.push(item(&conv.id, &ts, Target::Channel { channel: channel.clone() }, &ev));
        }
        let user = ev["user"].as_str().unwrap_or_default().to_string();
        if let Some(session) = &conv.session
            && !me.user.is_empty()
            && ev["text"].as_str().is_some_and(|t| t.contains(&mention))
            && ev["bot_id"].is_null()
            && !user.is_empty()
            && cfg.admits(conv.from, &user)
        {
            ev["type"] = Value::String("app_mention".into());
            let target = Target::Session { session: session.clone(), route: conv.id.clone() };
            items.push(item(&conv.id, &ts, target, &ev));
        }
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cfg() -> Config {
        serde_json::from_value(json!({
            "bot_token_file": "/b", "app_token_file": "/a",
            "people": {"U012ABCDEF": "sam"},
            "channels": [
                {"id": "C0ALERTS01", "channel": "alerts"},
                {"id": "C0SUPPORT1", "session": "support@server"},
                {"id": "C0OPEN0001", "session": "help@server", "from": "anyone", "channel": "open"}
            ],
            "dms": {"session": "assistant@server"}
        }))
        .unwrap()
    }

    fn me() -> Me {
        Me { user: "UBOT000001".into(), bot_id: "B0BOT00001".into() }
    }

    fn targets(r: &Routed) -> Vec<Target> {
        r.items.iter().map(|i| i.target.clone()).collect()
    }

    #[test]
    fn channel_messages_become_events_and_the_bots_own_dont() {
        let c = cfg();
        let convs = c.check().unwrap();
        let alert = json!({"type": "message", "channel": "C0ALERTS01", "bot_id": "B0ALERT001", "subtype": "bot_message", "text": "down", "ts": "1.1"});
        let r = route(&c, &convs, &me(), &alert);
        assert_eq!(targets(&r), [Target::Channel { channel: "alerts".into() }]);
        assert_eq!(r.items[0].key, "slack:C0ALERTS01:1.1");
        assert_eq!(r.seen, Some(("C0ALERTS01".into(), "1.1".into())));
        let mine = json!({"type": "message", "channel": "C0ALERTS01", "user": "UBOT000001", "bot_id": "B0BOT00001", "text": "fixed", "ts": "1.2"});
        assert_eq!(route(&c, &convs, &me(), &mine), Routed::default());
        let edit = json!({"type": "message", "subtype": "message_changed", "channel": "C0ALERTS01", "ts": "1.3"});
        assert!(route(&c, &convs, &me(), &edit).items.is_empty());
        let elsewhere =
            json!({"type": "message", "channel": "C0NOTOURS1", "user": "U012ABCDEF", "text": "hi", "ts": "1.4"});
        assert_eq!(route(&c, &convs, &me(), &elsewhere), Routed::default());
    }

    #[test]
    fn a_mention_goes_to_the_session_only_from_people_it_admits() {
        let c = cfg();
        let convs = c.check().unwrap();
        let sam = json!({"type": "app_mention", "channel": "C0SUPPORT1", "user": "U012ABCDEF", "text": "<@UBOT000001> help", "ts": "2.1"});
        let r = route(&c, &convs, &me(), &sam);
        assert_eq!(targets(&r), [Target::Session { session: "support@server".into(), route: "C0SUPPORT1".into() }]);
        let stranger = json!({"type": "app_mention", "channel": "C0SUPPORT1", "user": "U999ABCDEF", "text": "<@UBOT000001> help", "ts": "2.2", "thread_ts": "2.0"});
        let r = route(&c, &convs, &me(), &stranger);
        assert!(r.items.is_empty());
        assert_eq!(r.turned_away, Some(("C0SUPPORT1".into(), "2.0".into(), "U999ABCDEF".into())));
        let open = json!({"type": "app_mention", "channel": "C0OPEN0001", "user": "U999ABCDEF", "text": "<@UBOT000001> hi", "ts": "2.3"});
        assert_eq!(route(&c, &convs, &me(), &open).items.len(), 1, "from: anyone");
        let bot = json!({"type": "app_mention", "channel": "C0OPEN0001", "user": "U0OTHERBOT", "bot_id": "B0OTHER001", "text": "<@UBOT000001>", "ts": "2.4"});
        assert!(route(&c, &convs, &me(), &bot).items.is_empty(), "another bot can't drive the session");
        let alerts = json!({"type": "app_mention", "channel": "C0ALERTS01", "user": "U012ABCDEF", "text": "<@UBOT000001>", "ts": "2.5"});
        assert!(route(&c, &convs, &me(), &alerts).items.is_empty(), "no session for that channel");
    }

    #[test]
    fn a_direct_message_goes_to_the_dm_session() {
        let c = cfg();
        let convs = c.check().unwrap();
        let dm = json!({"type": "message", "channel_type": "im", "channel": "D0123ABCDE", "user": "U012ABCDEF", "text": "hi", "ts": "3.1"});
        let r = route(&c, &convs, &me(), &dm);
        assert_eq!(targets(&r), [Target::Session { session: "assistant@server".into(), route: "dm".into() }]);
        let stranger = json!({"type": "message", "channel_type": "im", "channel": "D0999ABCDE", "user": "U999ABCDEF", "text": "hi", "ts": "3.2"});
        let r = route(&c, &convs, &me(), &stranger);
        assert!(r.items.is_empty());
        assert!(r.turned_away.is_some());
    }

    #[test]
    fn backfill_finds_the_events_and_the_mentions_it_missed() {
        let c = cfg();
        let convs = c.check().unwrap();
        let open = conversation(&convs, "C0OPEN0001").unwrap();
        let msgs = [
            json!({"user": "U999ABCDEF", "text": "<@UBOT000001> are you there?", "ts": "4.1"}),
            json!({"user": "UBOT000001", "bot_id": "B0BOT00001", "text": "yes", "ts": "4.2"}),
            json!({"subtype": "channel_join", "user": "U5", "ts": "4.3"}),
            json!({"user": "U999ABCDEF", "text": "thanks", "ts": "4.4"}),
        ];
        let items = backfill(&c, open, &me(), &msgs);
        let got: Vec<(String, Target)> = items.iter().map(|i| (i.key.clone(), i.target.clone())).collect();
        assert_eq!(
            got,
            [
                ("slack:C0OPEN0001:4.1".into(), Target::Channel { channel: "open".into() }),
                (
                    "slack:C0OPEN0001:4.1".into(),
                    Target::Session { session: "help@server".into(), route: "C0OPEN0001".into() }
                ),
                ("slack:C0OPEN0001:4.4".into(), Target::Channel { channel: "open".into() }),
            ]
        );
        assert_eq!(items[1].message["type"], "app_mention");
        assert_eq!(items[1].message["channel"], "C0OPEN0001");
    }

    #[test]
    fn a_queued_message_keeps_only_what_the_plugin_reads() {
        let big = "x".repeat(100_000);
        let ev = json!({"type": "message", "channel": "C0ALERTS01", "ts": "1.1", "text": big, "user_profile": {"huge": big},
                        "attachments": (0..50).map(|_| json!({"title": "t", "image_url": "u"})).collect::<Vec<_>>()});
        let s = slim(&ev);
        assert!(s.get("user_profile").is_none());
        assert_eq!(s["attachments"].as_array().unwrap().len(), 10);
        assert!(s["text"].as_str().unwrap().len() < 16_010);
        assert!(serde_json::to_string(&s).unwrap().len() < 20_000);
    }
}
