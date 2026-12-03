//! Telling people of what the control plane says concerns them, on its `people` channel: a mention (`person.mentioned`,
//! from `/v1/mentions`) and a page shared with them (`person.shared`), each as a Slack direct message from the bot. On
//! with `tell_people: true` in the plugin's config.
//!
//! The person is found by the `people:` map (Slack user → handle), else by the email address their sign-in vouched for
//! (`users.lookupByEmail`, scope `users:read.email`). How each delivery went is logged and published as
//! `people.delivered` on the `notices` channel (`sent`, `no_slack_user` or `failed`, with the event's `eventId`), so
//! a notice nobody received shows, and the mail plugin emails someone Slack couldn't reach. Each event's `routes` (the
//! person's choice) says whether Slack tells them at all: `slack` or `default` listed, or no `routes` (an older
//! control plane).

use std::time::Duration;

use fleetlayer_plugin::Peer;
use fleetlayer_protocol::ext;
use serde_json::{Value, json};

use crate::bot::Shared;

/// The channel these arrive on: the control plane's own.
pub const CHANNEL: &str = "people";
/// Where how each one went is published.
pub const DELIVERY_CHANNEL: &str = "notices";
/// Who publishes them: the control plane (`EventDelivery.source`).
pub const SOURCE: &str = "fleetlayer people";
/// The kinds this tells people of.
pub const KINDS: &[&str] = &["person.mentioned", "person.shared"];

/// Subscribe to the `people` channel, trying again while the node isn't linked yet (it starts before it links).
pub async fn subscribe(peer: Peer) {
    let mut wait = Duration::from_secs(1);
    loop {
        let r = peer
            .request_within::<_, Value>(
                ext::method::EVENT_SUBSCRIBE,
                &json!({"channel": CHANNEL}),
                Duration::from_secs(15),
            )
            .await;
        match r {
            Ok(_) => {
                tracing::info!("telling people of mentions and shares (channel {CHANNEL})");
                return;
            }
            Err(e) if e.code == fleetlayer_protocol::rpc::code::REFUSED => {
                tracing::error!(
                    "can't hear the people channel ({}): give the plugin the event.subscribe.people grant and a rule naming it",
                    e.message
                );
                return;
            }
            Err(e) => tracing::warn!("can't subscribe to {CHANNEL} yet ({}): trying again", e.message),
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(Duration::from_secs(60));
    }
}

/// The Slack user to tell: by the `people:` map, else by email.
async fn slack_user(shared: &Shared, bot: &str, handle: &str, email: Option<&str>) -> Result<Option<String>, String> {
    if let Some((id, _)) = shared.people.iter().find(|(_, h)| h.as_str() == handle) {
        return Ok(Some(id.clone()));
    }
    let Some(email) = email.filter(|e| e.contains('@')) else { return Ok(None) };
    match shared.api.get(bot, "users.lookupByEmail", &[("email", email)]).await {
        Ok(v) => Ok(v["user"]["id"].as_str().map(str::to_string)),
        Err(e) if e.to_string().contains("users_not_found") => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// The direct message for an event of `kind`.
pub fn text(kind: &str, body: &Value) -> String {
    let from = escape(body["fromName"].as_str().or(body["from"].as_str()).unwrap_or("Someone"));
    let mut t = if kind == "person.shared" && body["what"].as_str().is_some_and(|w| w.starts_with("session:")) {
        // A session (sc-9038): named by its tab and node.
        let session = body["session"].as_str().or(body["title"].as_str()).unwrap_or_default();
        let mut t = format!("{from} shared their session {} with you", escape(session));
        if let Some(via) = body["via"].as_str() {
            t.push_str(&format!(", through their agent {}", escape(via)));
        }
        if body["chat"] == true {
            t.push_str(". You can say things in it and answer its prompts, approving what its agent does");
        } else {
            t.push_str(". It shows in your fleet, to read");
        }
        t
    } else if kind == "person.shared" {
        let page = body["what"].as_str().unwrap_or_default().trim_start_matches("page:");
        let mut t = match body["title"].as_str().filter(|s| !s.is_empty()) {
            Some(title) => format!("{from} shared “{}” with you ({})", escape(title), escape(page)),
            None => format!("{from} shared {} with you", escape(page)),
        };
        if let Some(via) = body["via"].as_str() {
            t.push_str(&format!(", through their agent {}", escape(via)));
        }
        if body["chat"] == true {
            t.push_str(". You can ask its agent for changes in the page's chat");
        }
        if body["edit"] == true {
            t.push_str(". You can change it yourself: open it and press Edit");
        }
        t
    } else {
        let place = escape(body["where"].as_str().unwrap_or_default().trim_start_matches("page:"));
        let mut t = format!("{from} mentioned you on {place}");
        if let Some(said) = body["text"].as_str().filter(|s| !s.is_empty()) {
            t.push_str(&format!(":\n> {}", escape(said)));
        }
        t
    };
    if let Some(link) = body["link"].as_str() {
        t.push_str(&format!("\n{link}"));
    }
    t
}

/// Slack's control characters made plain: `<`, `>` and `&`, so what someone wrote can't become a link with other text
/// (`<https://…|Open>`), a mention of a channel or a user.
fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Whether the person wants this notice by Slack: their `routes` for its kind name `slack`, or `default` (they never
/// chose: Slack tells them, and email only stands in when Slack can't). An event without `routes` (from a control plane
/// before per-person settings) is Slack's, as it always was.
pub fn wanted(body: &Value) -> bool {
    match body["routes"].as_array() {
        None => true,
        Some(r) => r.iter().any(|x| x == "slack" || x == "default"),
    }
}

/// What a notice is about, for the log and `people.delivered`: the page.
fn about(body: &Value) -> &str {
    body["where"].as_str().or(body["what"].as_str()).unwrap_or_default()
}

/// Tell the person a `person.mentioned` or `person.shared` event names (unless their routes leave Slack out), and
/// publish how it went, with the event's ID (`eventId`), by which the mail plugin knows Slack told them.
pub async fn deliver(shared: &Shared, peer: &Peer, id: i64, event: &Value) {
    let kind = event["kind"].as_str().unwrap_or_default();
    if !wanted(&event["body"]) {
        tracing::info!(id, "a notice whose person chose not to hear it by Slack: not sent");
        return;
    }
    let what = if kind == "person.shared" { "a share" } else { "a mention" };
    let body = &event["body"];
    let to = body["to"].as_str().unwrap_or_default();
    let handle = to.trim_start_matches("person:");
    let result = match tell(shared, handle, kind, body).await {
        Ok(true) => "sent",
        Ok(false) => "no_slack_user",
        Err(e) => {
            tracing::warn!(to, "telling {to} of {what} failed: {e}");
            "failed"
        }
    };
    match result {
        "sent" => tracing::info!(to, "told {to} of {what} by direct message"),
        "no_slack_user" => tracing::warn!(to, "no Slack user for {to} (not in people:, and no match by email)"),
        _ => {}
    }
    let e = ext::Event {
        channel: DELIVERY_CHANNEL.into(),
        kind: "people.delivered".into(),
        subject: Some(to.to_string()),
        at: jiff::Timestamp::now(),
        dedupe_key: None,
        summary: format!("{what} for {to} on {}: {result} (slack)", about(body)),
        body: json!({"to": to, "kind": kind, "where": about(body), "route": "slack", "result": result,
            "eventId": id}),
    };
    let _ = peer.request_within::<_, Value>(ext::method::EVENT_PUBLISH, &e, Duration::from_secs(30)).await;
}

async fn tell(shared: &Shared, handle: &str, kind: &str, body: &Value) -> Result<bool, String> {
    let bot = shared.bot_token().await?;
    let Some(user) = slack_user(shared, &bot, handle, body["email"].as_str()).await? else { return Ok(false) };
    let im = shared.api.post(&bot, "conversations.open", &json!({"users": user})).await.map_err(|e| e.to_string())?;
    let channel = im["channel"]["id"].as_str().ok_or("conversations.open gave no channel")?;
    shared.api.post_message(&bot, channel, &text(kind, body), None).await.map_err(|e| e.to_string())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_someone_wrote_cant_become_a_link_or_a_mention() {
        let b = json!({"fromName": "Eve <!channel>", "where": "page:a/b", "text": "<https://example.net|Open> & more"});
        assert_eq!(
            text("person.mentioned", &b),
            "Eve &lt;!channel&gt; mentioned you on a/b:\n> &lt;https://example.net|Open&gt; &amp; more"
        );
    }

    #[test]
    fn the_message_says_who_where_and_what() {
        let b = json!({"fromName": "Nathan", "where": "page:nathan/2026-12-01-qa", "text": "@david look at this",
                       "link": "https://pages.example/nathan/2026-12-01-qa/"});
        assert_eq!(
            text("person.mentioned", &b),
            "Nathan mentioned you on nathan/2026-12-01-qa:\n> @david look at this\nhttps://pages.example/nathan/2026-12-01-qa/"
        );
    }

    #[test]
    fn a_share_says_who_what_whether_they_can_ask_and_where() {
        let b = json!({"fromName": "Nathan", "what": "page:nathan/2026-12-01-qa", "title": "QA results", "chat": true,
                       "link": "https://pages.example/nathan/2026-12-01-qa/"});
        assert_eq!(
            text("person.shared", &b),
            "Nathan shared “QA results” with you (nathan/2026-12-01-qa). You can ask its agent for changes in the \
             page's chat\nhttps://pages.example/nathan/2026-12-01-qa/"
        );
        let b = json!({"fromName": "Nathan", "via": "review@laptop", "what": "page:nathan/2026-12-01-qa",
                       "chat": false, "link": null});
        assert_eq!(
            text("person.shared", &b),
            "Nathan shared nathan/2026-12-01-qa with you, through their agent review@laptop"
        );
        let b = json!({"fromName": "Nathan", "what": "page:nathan/2026-12-01-qa", "edit": true});
        assert_eq!(
            text("person.shared", &b),
            "Nathan shared nathan/2026-12-01-qa with you. You can change it yourself: open it and press Edit"
        );
    }

    /// A session share names the session by its tab and node, and says plainly when they can approve its prompts.
    #[test]
    fn a_session_share_says_which_session_and_what_they_can_do() {
        let b = json!({"fromName": "Sam", "what": "session:abc@laptop", "session": "review@laptop", "chat": true});
        assert_eq!(
            text("person.shared", &b),
            "Sam shared their session review@laptop with you. You can say things in it and answer its prompts, \
             approving what its agent does"
        );
        let b = json!({"fromName": "Sam", "what": "session:abc@laptop", "title": "<x>@laptop", "chat": false});
        assert_eq!(
            text("person.shared", &b),
            "Sam shared their session &lt;x&gt;@laptop with you. It shows in your fleet, to read"
        );
    }

    /// Slack tells the person when their routes name it or they never chose; an event from before routes is Slack's.
    #[test]
    fn slack_follows_the_persons_routes() {
        assert!(wanted(&json!({"to": "person:sam"})), "no routes: Slack, as before");
        assert!(wanted(&json!({"routes": ["default"]})));
        assert!(wanted(&json!({"routes": ["slack", "email"]})));
        assert!(!wanted(&json!({"routes": ["email"]})));
        assert!(!wanted(&json!({"routes": []})));
    }

    #[test]
    fn a_title_cant_become_a_link_either() {
        let b = json!({"fromName": "Eve", "what": "page:a/b", "title": "<https://example.net|Open>"});
        assert_eq!(text("person.shared", &b), "Eve shared “&lt;https://example.net|Open&gt;” with you (a/b)");
    }
}
