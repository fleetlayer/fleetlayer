//! Providers: one `send` for each way out. SMTP (Gmail with an app password, any relay, a provider's SMTP endpoint) and
//! Postmark's API. A failure says whether trying again could help.

use std::time::Duration;

use async_trait::async_trait;
use serde_json::json;

use crate::config::{Config, ProviderKind, SmtpTls, secret};
use crate::outbox::Mail;

#[derive(Debug, PartialEq)]
pub enum Fail {
    /// Worth trying again later (a timeout, a 4xx SMTP reply, a 5xx or 429 from an API).
    Again(String),
    /// Never going to work for this message (a refused address, a bad request): given up at once.
    Never(String),
}

#[async_trait]
pub trait Provider: Send + Sync {
    async fn send(&self, from: &str, mail: &Mail) -> Result<(), Fail>;
    fn name(&self) -> &'static str;
}

/// The provider the config names, with its secret read now (so a missing or open secret file shows at start).
pub fn from_config(c: &Config) -> Result<Box<dyn Provider>, String> {
    match c.section.provider {
        ProviderKind::Smtp => {
            let s = c.section.smtp.clone().ok_or("no smtp section")?;
            let password = s.password_file.as_deref().map(secret).transpose()?;
            let builder = match s.tls {
                SmtpTls::Starttls => lettre::AsyncSmtpTransport::<lettre::Tokio1Executor>::starttls_relay(&s.host),
                SmtpTls::Tls => lettre::AsyncSmtpTransport::<lettre::Tokio1Executor>::relay(&s.host),
            }
            .map_err(|e| format!("smtp {}: {e}", s.host))?
            .port(s.port)
            .timeout(Some(Duration::from_secs(30)));
            let builder = match (s.username, password) {
                (Some(u), Some(p)) => {
                    builder.credentials(lettre::transport::smtp::authentication::Credentials::new(u, p))
                }
                _ => builder,
            };
            Ok(Box::new(Smtp { transport: builder.build() }))
        }
        ProviderKind::Postmark => {
            let p = c.section.postmark.clone().ok_or("no postmark section")?;
            let token = secret(&p.token_file)?;
            let http = reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .build()
                .map_err(|e| format!("an HTTP client: {e}"))?;
            Ok(Box::new(Postmark { http, token, stream: p.stream, base: "https://api.postmarkapp.com".into() }))
        }
    }
}

pub struct Smtp {
    transport: lettre::AsyncSmtpTransport<lettre::Tokio1Executor>,
}

/// The message itself, with a Message-ID made from the event's key so a resend after a crash is the same message.
pub fn message(from: &str, mail: &Mail) -> Result<lettre::Message, Fail> {
    use lettre::message::MultiPart;
    let domain = from.rsplit('@').next().unwrap_or("fleetlayer.invalid").trim_end_matches('>');
    let id = {
        use sha2::Digest;
        let h = sha2::Sha256::digest(mail.key.as_bytes());
        h.iter().take(16).map(|b| format!("{b:02x}")).collect::<String>()
    };
    lettre::Message::builder()
        .from(from.parse().map_err(|e| Fail::Never(format!("from: {e}")))?)
        .to(mail.to.parse().map_err(|e| Fail::Never(format!("to: {e}")))?)
        .subject(&mail.subject)
        .message_id(Some(format!("<{id}@{domain}>")))
        .multipart(MultiPart::alternative_plain_html(mail.text.clone(), mail.html.clone()))
        .map_err(|e| Fail::Never(format!("building the message: {e}")))
}

#[async_trait]
impl Provider for Smtp {
    async fn send(&self, from: &str, mail: &Mail) -> Result<(), Fail> {
        use lettre::AsyncTransport;
        let m = message(from, mail)?;
        match self.transport.send(m).await {
            Ok(_) => Ok(()),
            // A permanent reply (5xx): the address or the message won't be taken. Anything else may pass later.
            Err(e) if e.is_permanent() => Err(Fail::Never(e.to_string())),
            Err(e) => Err(Fail::Again(e.to_string())),
        }
    }

    fn name(&self) -> &'static str {
        "smtp"
    }
}

pub struct Postmark {
    http: reqwest::Client,
    token: String,
    stream: String,
    base: String,
}

impl Postmark {
    #[cfg(test)]
    pub fn for_test(base: String, token: String) -> Postmark {
        Postmark { http: reqwest::Client::new(), token, stream: "outbound".into(), base }
    }
}

#[async_trait]
impl Provider for Postmark {
    async fn send(&self, from: &str, mail: &Mail) -> Result<(), Fail> {
        let body = json!({
            "From": from,
            "To": mail.to,
            "Subject": mail.subject,
            "TextBody": mail.text,
            "HtmlBody": mail.html,
            "MessageStream": self.stream,
            "Tag": mail.kind,
            "Metadata": {"fleetlayer_key": mail.key},
            "TrackOpens": false,
            "TrackLinks": "None",
        });
        let r = self
            .http
            .post(format!("{}/email", self.base))
            .header("X-Postmark-Server-Token", &self.token)
            .header("Accept", "application/json")
            .json(&body)
            .send()
            .await
            .map_err(|e| Fail::Again(format!("postmark: {e}")))?;
        let status = r.status();
        let text = r.text().await.unwrap_or_default();
        let detail: String = text.chars().take(300).collect();
        match status.as_u16() {
            200 => Ok(()),
            429 | 500..=599 => Err(Fail::Again(format!("postmark {status}: {detail}"))),
            401 => Err(Fail::Again(format!("postmark refused the server token (401): {detail}"))),
            _ => Err(Fail::Never(format!("postmark {status}: {detail}"))),
        }
    }

    fn name(&self) -> &'static str {
        "postmark"
    }
}
