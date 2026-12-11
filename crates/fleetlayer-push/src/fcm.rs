//! Firebase Cloud Messaging's HTTP v1 API, with an access token from the service account's key (an RS256 assertion
//! traded at Google's token endpoint), kept until five minutes before it expires. Pushes go as data messages, so the
//! app opens them itself and posts the notification.

use serde::Deserialize;
use serde_json::json;
use tokio::sync::Mutex;

use crate::{Blame, Outcome, Push};

const SCOPE: &str = "https://www.googleapis.com/auth/firebase.messaging";

#[derive(Deserialize)]
struct ServiceAccount {
    project_id: String,
    client_email: String,
    private_key: String,
    token_uri: String,
}

pub struct Fcm {
    http: reqwest::Client,
    account: ServiceAccount,
    key: jsonwebtoken::EncodingKey,
    token: Mutex<Option<(String, i64)>>,
}

impl Fcm {
    pub fn new(http: reqwest::Client, c: &crate::config::Fcm) -> anyhow::Result<Fcm> {
        let path = &c.service_account_file;
        let text = std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("reading {}: {e}", path.display()))?;
        let account: ServiceAccount =
            serde_json::from_str(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        let key = jsonwebtoken::EncodingKey::from_rsa_pem(account.private_key.as_bytes())
            .map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        Ok(Fcm { http, account, key, token: Mutex::new(None) })
    }

    async fn access_token(&self) -> anyhow::Result<String> {
        let now = jiff::Timestamp::now().as_second();
        let mut held = self.token.lock().await;
        if let Some((t, until)) = held.as_ref()
            && now < *until
        {
            return Ok(t.clone());
        }
        let claims = json!({
            "iss": self.account.client_email, "scope": SCOPE, "aud": self.account.token_uri,
            "iat": now, "exp": now + 3600,
        });
        let assertion =
            jsonwebtoken::encode(&jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256), &claims, &self.key)?;
        #[derive(Deserialize)]
        struct Answer {
            access_token: String,
            expires_in: i64,
        }
        let a: Answer = self
            .http
            .post(&self.account.token_uri)
            .form(&[("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"), ("assertion", &assertion)])
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        *held = Some((a.access_token.clone(), now + a.expires_in - 300));
        Ok(a.access_token)
    }

    pub async fn send(&self, device_token: &str, push: &Push) -> Outcome {
        let token = match self.access_token().await {
            Ok(t) => t,
            Err(e) => return Outcome::Failed(Blame::Relay, format!("signing in to Firebase: {e}")),
        };
        // A silent one (a badge update) is a data message like the rest: the app decides what, if anything, shows.
        let mut android =
            json!({"priority": if push.urgent && !push.silent { "HIGH" } else { "NORMAL" }, "ttl": "86400s"});
        if let Some(c) = &push.collapse {
            android["collapse_key"] = json!(c);
        }
        let body = match &push.sealed {
            Some(sealed) => json!({"message": {"token": device_token, "data": {"s": sealed}, "android": android}}),
            // The health check: Firebase checks everything but doesn't deliver.
            None => json!({"message": {"token": device_token, "data": {}}, "validate_only": true}),
        };
        let url = format!("https://fcm.googleapis.com/v1/projects/{}/messages:send", self.account.project_id);
        let resp = match self.http.post(url).bearer_auth(token).json(&body).send().await {
            Ok(r) => r,
            Err(e) => return Outcome::Failed(Blame::Provider, format!("reaching Firebase: {}", e.without_url())),
        };
        let status = resp.status().as_u16();
        if status == 200 {
            return Outcome::Sent;
        }
        let text = resp.text().await.unwrap_or_default();
        classify(status, &text)
    }
}

/// What Firebase's answer means for the registration.
fn classify(status: u16, body: &str) -> Outcome {
    if status == 404 || body.contains("\"UNREGISTERED\"") {
        Outcome::Gone
    } else {
        let message = serde_json::from_str::<serde_json::Value>(body)
            .ok()
            .and_then(|v| v["error"]["message"].as_str().map(str::to_string))
            .unwrap_or_default();
        let blame =
            if body.contains("\"SENDER_ID_MISMATCH\"") || (status == 400 && body.contains("\"INVALID_ARGUMENT\"")) {
                // The token belongs to another sender, or Google won't take it: this phone's.
                Blame::Phone
            } else if status == 401 || status == 403 {
                Blame::Relay
            } else {
                Blame::Provider
            };
        Outcome::Failed(blame, format!("Firebase answered {status} {message}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gone_only_when_the_token_is() {
        assert!(matches!(classify(404, ""), Outcome::Gone));
        let unregistered = r#"{"error":{"code":400,"details":[{"errorCode":"UNREGISTERED"}]}}"#;
        assert!(matches!(classify(400, unregistered), Outcome::Gone));
        assert!(
            matches!(classify(401, r#"{"error":{"message":"bad auth"}}"#), Outcome::Failed(Blame::Relay, m) if m.contains("bad auth"))
        );
        let mismatch = r#"{"error":{"code":403,"details":[{"errorCode":"SENDER_ID_MISMATCH"}]}}"#;
        assert!(matches!(classify(403, mismatch), Outcome::Failed(Blame::Phone, _)));
        assert!(matches!(classify(503, ""), Outcome::Failed(Blame::Provider, _)));
    }
}
