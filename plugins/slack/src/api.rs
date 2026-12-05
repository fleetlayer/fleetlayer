//! Slack's Web API: the few methods the plugin calls, over HTTPS with the bot token (or the app token, for
//! `apps.connections.open`). Every answer is `{ok, error?, …}`; a rate limit (429) is waited out once, up to 30 s.

use std::time::Duration;

use reqwest::Url;
use serde_json::{Value, json};

const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_RETRY_AFTER: u64 = 30;

#[derive(Clone)]
pub struct Api {
    http: reqwest::Client,
    base: String,
}

/// What went wrong with one call: Slack's own error code when it gave one (`not_in_channel`, `invalid_auth`), so
/// callers can tell a revoked token from a network failure.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiError {
    pub code: Option<String>,
    pub message: String,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl ApiError {
    fn slack(method: &str, code: &str) -> Self {
        let hint = match code {
            "invalid_auth" | "not_authed" | "token_revoked" | "account_inactive" => {
                ": the token is wrong or was revoked (reinstall the app, then put the new token in its file: the plugin reads it again within 5 minutes)"
            }
            "not_in_channel" => ": invite the bot to the channel (/invite @<bot>)",
            "channel_not_found" => ": the bot can't see that channel (a private one needs an invitation)",
            "missing_scope" => ": the app lacks a scope: update it from Fleetlayer's manifest and reinstall",
            _ => "",
        };
        ApiError { code: Some(code.to_string()), message: format!("Slack's {method} said {code}{hint}") }
    }

    fn other(message: String) -> Self {
        ApiError { code: None, message }
    }

    /// The token is no good: nothing will work until a person changes it.
    pub fn is_auth(&self) -> bool {
        matches!(
            self.code.as_deref(),
            Some("invalid_auth" | "not_authed" | "token_revoked" | "account_inactive" | "token_expired")
        )
    }
}

impl Api {
    pub fn new(base: String) -> Self {
        let http = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .user_agent(concat!("fleetlayer-slack/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("an HTTP client");
        Api { http, base }
    }

    /// A method that takes a JSON body (`chat.postMessage`, `apps.connections.open`).
    pub async fn post(&self, token: &str, method: &str, body: &Value) -> Result<Value, ApiError> {
        let url = format!("{}{method}", self.base);
        self.send(method, || self.http.post(&url).bearer_auth(token).json(body)).await
    }

    /// A method that takes its arguments as a query string (`conversations.history`, `users.info`).
    pub async fn get(&self, token: &str, method: &str, args: &[(&str, &str)]) -> Result<Value, ApiError> {
        let mut url = Url::parse(&format!("{}{method}", self.base)).map_err(|e| ApiError::other(e.to_string()))?;
        if !args.is_empty() {
            url.query_pairs_mut().extend_pairs(args.iter().copied());
        }
        self.send(method, || self.http.get(url.clone()).bearer_auth(token)).await
    }

    async fn send(&self, method: &str, req: impl Fn() -> reqwest::RequestBuilder) -> Result<Value, ApiError> {
        let mut waited = false;
        loop {
            let res = req().send().await.map_err(|e| ApiError::other(format!("Slack's {method}: {e}")))?;
            if res.status() == reqwest::StatusCode::TOO_MANY_REQUESTS && !waited {
                let after = res
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(5);
                if after > MAX_RETRY_AFTER {
                    return Err(ApiError {
                        code: Some("ratelimited".into()),
                        message: format!("Slack's {method} is rate limited for {after}s"),
                    });
                }
                tokio::time::sleep(Duration::from_secs(after)).await;
                waited = true;
                continue;
            }
            let status = res.status();
            let v: Value = res
                .json()
                .await
                .map_err(|e| ApiError::other(format!("Slack's {method} answered {status} without JSON: {e}")))?;
            if v["ok"].as_bool() == Some(true) {
                return Ok(v);
            }
            let code = v["error"].as_str().unwrap_or("an error with no code");
            return Err(ApiError::slack(method, code));
        }
    }

    /// Who the bot token belongs to: `{user_id, bot_id, team_id, team, url}`.
    pub async fn auth_test(&self, bot: &str) -> Result<Value, ApiError> {
        self.post(bot, "auth.test", &json!({})).await
    }

    /// A Socket Mode WebSocket URL, with the app-level token.
    pub async fn connections_open(&self, app: &str) -> Result<String, ApiError> {
        let v = self.post(app, "apps.connections.open", &json!({})).await?;
        v["url"].as_str().map(str::to_string).ok_or_else(|| ApiError::other("apps.connections.open gave no url".into()))
    }

    pub async fn post_message(
        &self,
        bot: &str,
        channel: &str,
        text: &str,
        thread: Option<&str>,
    ) -> Result<Value, ApiError> {
        let mut body = json!({"channel": channel, "text": text, "unfurl_links": false, "unfurl_media": false});
        if let Some(t) = thread {
            body["thread_ts"] = json!(t);
        }
        self.post(bot, "chat.postMessage", &body).await
    }

    /// `{channel: {id, name, is_member, is_im, …}}`.
    pub async fn conversation_info(&self, bot: &str, id: &str) -> Result<Value, ApiError> {
        self.get(bot, "conversations.info", &[("channel", id)]).await
    }

    /// A conversation's top-level messages, newest first, after `oldest` (exclusive) when given.
    pub async fn history(
        &self,
        bot: &str,
        id: &str,
        limit: u32,
        oldest: Option<&str>,
        cursor: Option<&str>,
    ) -> Result<Value, ApiError> {
        let limit = limit.to_string();
        let mut args = vec![("channel", id), ("limit", limit.as_str())];
        if let Some(o) = oldest {
            args.push(("oldest", o));
        }
        if let Some(c) = cursor {
            args.push(("cursor", c));
        }
        self.get(bot, "conversations.history", &args).await
    }

    /// A thread: its first message, then the replies, oldest first.
    pub async fn replies(&self, bot: &str, id: &str, ts: &str, limit: u32) -> Result<Value, ApiError> {
        let limit = limit.to_string();
        self.get(bot, "conversations.replies", &[("channel", id), ("ts", ts), ("limit", limit.as_str())]).await
    }

    /// A user's profile: quick or not at all (5 s, no waiting out a rate limit), since it's only for showing a name.
    pub async fn user_info(&self, bot: &str, user: &str) -> Result<Value, ApiError> {
        let mut url = Url::parse(&format!("{}users.info", self.base)).map_err(|e| ApiError::other(e.to_string()))?;
        url.query_pairs_mut().append_pair("user", user);
        let res = self
            .http
            .get(url)
            .bearer_auth(bot)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .map_err(|e| ApiError::other(format!("Slack's users.info: {e}")))?;
        let v: Value = res.json().await.map_err(|e| ApiError::other(format!("Slack's users.info: {e}")))?;
        if v["ok"].as_bool() == Some(true) {
            Ok(v)
        } else {
            Err(ApiError::slack("users.info", v["error"].as_str().unwrap_or("an error with no code")))
        }
    }
}
