//! Telling people they were mentioned (`person.mentioned` on the `people` channel, from the control plane's
//! `/v1/mentions`): a Slack direct message from the bot. On with `mentions: true` in the plugin's config.
//!
//! The person is found by the `people:` map (Slack user → handle), else by the email address their sign-in vouched for
//! (`users.lookupByEmail`, scope `users:read.email`). How each delivery went is logged and published as
//! `mention.delivered` on the same channel (`sent`, `no_slack_user` or `failed`), so a mention nobody was told about
//! shows.

use std::time::Duration;

use fleetlayer_plugin::Peer;
use fleetlayer_protocol::ext;
use serde_json::{Value, json};

use crate::bot::Shared;

/// The channel mentions arrive on: the control plane's own.
pub const CHANNEL: &str = "people";
/// Where how each one went is published.
pub const DELIVERY_CHANNEL: &str = "mentions";
/// Who publishes them: the control plane's mentions (`EventDelivery.source`).
pub const SOURCE: &str = "fleetlayer mentions";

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
                tracing::info!("telling people of their mentions (channel {CHANNEL})");
                return;
            }
            Err(e) if e.code == fleetlayer_protocol::rpc::code::REFUSED => {
                tracing::error!("can't hear mentions ({}): give the plugin the event.subscribe grant", e.message);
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

/// The direct message.
pub fn text(body: &Value) -> String {
    let from = escape(body["fromName"].as_str().or(body["from"].as_str()).unwrap_or("Someone"));
    let place = escape(body["where"].as_str().unwrap_or_default().trim_start_matches("page:"));
    let mut t = format!("{from} mentioned you on {place}");
    if let Some(said) = body["text"].as_str().filter(|s| !s.is_empty()) {
        t.push_str(&format!(":\n> {}", escape(said)));
    }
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

/// Tell the person a `person.mentioned` event names, and publish how it went.
pub async fn deliver(shared: &Shared, peer: &Peer, event: &Value) {
    let body = &event["body"];
    let to = body["to"].as_str().unwrap_or_default();
    let handle = to.trim_start_matches("person:");
    let result = match tell(shared, handle, body).await {
        Ok(true) => "sent",
        Ok(false) => "no_slack_user",
        Err(e) => {
            tracing::warn!(to, "telling {to} of a mention failed: {e}");
            "failed"
        }
    };
    match result {
        "sent" => tracing::info!(to, "told {to} of a mention by direct message"),
        "no_slack_user" => tracing::warn!(to, "no Slack user for {to} (not in people:, and no match by email)"),
        _ => {}
    }
    let e = ext::Event {
        channel: DELIVERY_CHANNEL.into(),
        kind: "mention.delivered".into(),
        subject: Some(to.to_string()),
        at: jiff::Timestamp::now(),
        dedupe_key: None,
        summary: format!("mention of {to} in {}: {result} (slack)", body["where"].as_str().unwrap_or_default()),
        body: json!({"to": to, "where": body["where"], "route": "slack", "result": result}),
    };
    let _ = peer.request_within::<_, Value>(ext::method::EVENT_PUBLISH, &e, Duration::from_secs(30)).await;
}

async fn tell(shared: &Shared, handle: &str, body: &Value) -> Result<bool, String> {
    let bot = shared.bot_token().await?;
    let Some(user) = slack_user(shared, &bot, handle, body["email"].as_str()).await? else { return Ok(false) };
    let im = shared.api.post(&bot, "conversations.open", &json!({"users": user})).await.map_err(|e| e.to_string())?;
    let channel = im["channel"]["id"].as_str().ok_or("conversations.open gave no channel")?;
    shared.api.post_message(&bot, channel, &text(body), None).await.map_err(|e| e.to_string())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_someone_wrote_cant_become_a_link_or_a_mention() {
        let b = json!({"fromName": "Eve <!channel>", "where": "page:a/b", "text": "<https://example.net|Open> & more"});
        assert_eq!(
            text(&b),
            "Eve &lt;!channel&gt; mentioned you on a/b:\n> &lt;https://example.net|Open&gt; &amp; more"
        );
    }

    #[test]
    fn the_message_says_who_where_and_what() {
        let b = json!({"fromName": "Nathan", "where": "page:nathan/2026-12-01-qa", "text": "@david look at this",
                       "link": "https://pages.example/nathan/2026-12-01-qa/"});
        assert_eq!(
            text(&b),
            "Nathan mentioned you on nathan/2026-12-01-qa:\n> @david look at this\nhttps://pages.example/nathan/2026-12-01-qa/"
        );
    }
}
