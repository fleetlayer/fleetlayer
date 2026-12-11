//! Apple's push service over HTTP/2, with a provider token (ES256, signed with the app's `.p8` key) made afresh every
//! 40 minutes: Apple refuses one older than an hour, and one made more often than every 20.

use std::sync::Mutex;

use jsonwebtoken::{Algorithm, EncodingKey, Header};
use serde_json::json;

use crate::{Blame, Outcome, Push};

const PRODUCTION: &str = "https://api.push.apple.com";
const SANDBOX: &str = "https://api.sandbox.push.apple.com";
const TOKEN_LIFE_SECS: i64 = 40 * 60;

pub struct Apns {
    http: reqwest::Client,
    team_id: String,
    key_id: String,
    key: EncodingKey,
    topic: String,
    fallback: crate::config::Fallback,
    token: Mutex<Option<(String, i64)>>,
}

impl Apns {
    pub fn new(
        http: reqwest::Client,
        app: &str,
        c: &crate::config::Apns,
        fallback: crate::config::Fallback,
    ) -> anyhow::Result<Apns> {
        let pem = std::fs::read(&c.key_file).map_err(|e| anyhow::anyhow!("reading {}: {e}", c.key_file.display()))?;
        let key = EncodingKey::from_ec_pem(&pem).map_err(|e| anyhow::anyhow!("{}: {e}", c.key_file.display()))?;
        Ok(Apns {
            http,
            team_id: c.team_id.clone(),
            key_id: c.key_id.clone(),
            key,
            topic: c.topic.clone().unwrap_or_else(|| app.to_string()),
            fallback,
            token: Mutex::new(None),
        })
    }

    fn provider_token(&self) -> anyhow::Result<String> {
        let now = jiff::Timestamp::now().as_second();
        let mut held = self.token.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((t, at)) = held.as_ref()
            && now - at < TOKEN_LIFE_SECS
        {
            return Ok(t.clone());
        }
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(self.key_id.clone());
        let t = jsonwebtoken::encode(&header, &json!({"iss": self.team_id, "iat": now}), &self.key)?;
        *held = Some((t.clone(), now));
        Ok(t)
    }

    pub async fn send(&self, sandbox: bool, device_token: &str, push: &Push) -> Outcome {
        let token = match self.provider_token() {
            Ok(t) => t,
            Err(e) => return Outcome::Failed(Blame::Relay, format!("signing the provider token: {e}")),
        };
        let base = if sandbox { SANDBOX } else { PRODUCTION };
        let (body, kind, priority) = match &push.sealed {
            // A badge update: the app opens it in the background and sets its icon's number. Apple takes a background
            // push only at priority 5.
            Some(sealed) if push.silent => (json!({"aps": {"content-available": 1}, "s": sealed}), "background", "5"),
            Some(sealed) => (
                json!({
                    "aps": {
                        "alert": {"title": self.fallback.title, "body": self.fallback.body},
                        "mutable-content": 1,
                        "sound": "default",
                    },
                    "s": sealed,
                }),
                "alert",
                if push.urgent { "10" } else { "5" },
            ),
            // The health check's push: nothing shown on the phone.
            None => (json!({"aps": {"content-available": 1}}), "background", "5"),
        };
        let mut req = self
            .http
            .post(format!("{base}/3/device/{device_token}"))
            .bearer_auth(token)
            .header("apns-topic", &self.topic)
            .header("apns-push-type", kind)
            .header("apns-priority", priority)
            .header("apns-expiration", (jiff::Timestamp::now().as_second() + 24 * 3600).to_string())
            .json(&body);
        if let Some(c) = &push.collapse {
            req = req.header("apns-collapse-id", c);
        }
        let resp = match req.send().await {
            Ok(r) => r,
            // Without the URL: it holds the phone's token.
            Err(e) => return Outcome::Failed(Blame::Provider, format!("reaching Apple: {}", e.without_url())),
        };
        let status = resp.status().as_u16();
        if status == 200 {
            return Outcome::Sent;
        }
        let reason = resp
            .json::<serde_json::Value>()
            .await
            .ok()
            .and_then(|v| v["reason"].as_str().map(str::to_string))
            .unwrap_or_default();
        classify(status, &reason)
    }
}

/// What Apple's answer means for the registration.
fn classify(status: u16, reason: &str) -> Outcome {
    match (status, reason) {
        (410, _) | (400, "BadDeviceToken" | "DeviceTokenNotForTopic") => Outcome::Gone,
        (429, "TooManyProviderTokenUpdates") | (403, _) => {
            Outcome::Failed(Blame::Relay, format!("Apple answered {status} {reason}"))
        }
        (429, _) => Outcome::Failed(Blame::Phone, "Apple is limiting pushes to this phone".into()),
        _ => Outcome::Failed(Blame::Provider, format!("Apple answered {status} {reason}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gone_only_when_the_token_is() {
        assert!(matches!(classify(410, "Unregistered"), Outcome::Gone));
        assert!(matches!(classify(400, "BadDeviceToken"), Outcome::Gone));
        assert!(matches!(classify(400, "DeviceTokenNotForTopic"), Outcome::Gone));
        assert!(matches!(classify(403, "InvalidProviderToken"), Outcome::Failed(Blame::Relay, _)));
        assert!(matches!(classify(403, "ExpiredProviderToken"), Outcome::Failed(Blame::Relay, _)));
        assert!(matches!(classify(429, "TooManyProviderTokenUpdates"), Outcome::Failed(Blame::Relay, _)));
        assert!(matches!(classify(429, "TooManyRequests"), Outcome::Failed(Blame::Phone, _)));
        assert!(matches!(classify(400, "PayloadTooLarge"), Outcome::Failed(Blame::Provider, _)));
        assert!(matches!(classify(503, "ServiceUnavailable"), Outcome::Failed(Blame::Provider, _)));
    }
}
