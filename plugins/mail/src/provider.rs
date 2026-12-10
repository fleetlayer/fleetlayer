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
        ProviderKind::Resend => {
            let r = c.section.resend.clone().ok_or("no resend section")?;
            let key = secret(&r.api_key_file)?;
            Ok(Box::new(Resend { http: http()?, key, base: "https://api.resend.com".into() }))
        }
        ProviderKind::Ses => {
            let r = c.section.ses.clone().ok_or("no ses section")?;
            let secret_key = secret(&r.secret_access_key_file)?;
            Ok(Box::new(Ses {
                http: http()?,
                host: format!("email.{}.amazonaws.com", r.region),
                base: None,
                region: r.region,
                key_id: r.access_key_id,
                secret_key,
                configuration_set: r.configuration_set,
            }))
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

fn http() -> Result<reqwest::Client, String> {
    reqwest::Client::builder().timeout(Duration::from_secs(30)).build().map_err(|e| format!("an HTTP client: {e}"))
}

/// How an API's answer decides what happens: 2xx sent, 429 and 5xx tried again, a refused key tried again (so the
/// operator sees it in health and fixes it), anything else given up on.
fn verdict(name: &str, status: u16, body: &str) -> Result<(), Fail> {
    let detail: String = body.chars().take(300).collect();
    match status {
        200..=299 => Ok(()),
        429 | 500..=599 => Err(Fail::Again(format!("{name} {status}: {detail}"))),
        401 | 403 => Err(Fail::Again(format!("{name} refused the key ({status}): {detail}"))),
        _ => Err(Fail::Never(format!("{name} {status}: {detail}"))),
    }
}

pub struct Smtp {
    transport: lettre::AsyncSmtpTransport<lettre::Tokio1Executor>,
}

/// The message itself, with a Message-ID made from the event's key so a resend after a crash is the same message.
/// Images the HTML shows (`cid:`) go beside it in a `multipart/related`.
pub fn message(from: &str, mail: &Mail) -> Result<lettre::Message, Fail> {
    use lettre::message::{Attachment, MultiPart, header::ContentType};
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
        .multipart(if mail.inline.is_empty() {
            MultiPart::alternative_plain_html(mail.text.clone(), mail.html.clone())
        } else {
            let mut related =
                MultiPart::related().multipart(MultiPart::alternative_plain_html(mail.text.clone(), mail.html.clone()));
            for i in &mail.inline {
                let kind = ContentType::parse(&i.content_type)
                    .map_err(|e| Fail::Never(format!("{}'s type {}: {e}", i.name, i.content_type)))?;
                related = related.singlepart(Attachment::new_inline(i.cid.clone()).body(bytes(i)?, kind));
            }
            related
        })
        .map_err(|e| Fail::Never(format!("building the message: {e}")))
}

/// An inline image's bytes.
fn bytes(i: &fleetlayer_protocol::ext::MailInline) -> Result<Vec<u8>, Fail> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(&i.data).map_err(|e| Fail::Never(format!("{}: {e}", i.name)))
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
        let mut body = body;
        if !mail.inline.is_empty() {
            body["Attachments"] = mail
                .inline
                .iter()
                .map(|i| {
                    json!({"Name": i.name, "Content": i.data, "ContentType": i.content_type,
                    "ContentID": format!("cid:{}", i.cid)})
                })
                .collect();
        }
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

pub struct Resend {
    http: reqwest::Client,
    key: String,
    base: String,
}

impl Resend {
    #[cfg(test)]
    pub fn for_test(base: String, key: String) -> Resend {
        Resend { http: reqwest::Client::new(), key, base }
    }
}

#[async_trait]
impl Provider for Resend {
    async fn send(&self, from: &str, mail: &Mail) -> Result<(), Fail> {
        // Resend's tag values take letters, digits, _ and - only.
        let tag: String =
            mail.kind.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
        let mut body = json!({"from": from, "to": [mail.to], "subject": mail.subject, "text": mail.text,
            "html": mail.html, "tags": [{"name": "kind", "value": tag}]});
        if !mail.inline.is_empty() {
            body["attachments"] = mail
                .inline
                .iter()
                .map(|i| {
                    json!({"filename": i.name, "content": i.data, "content_type": i.content_type,
                    "content_id": i.cid})
                })
                .collect();
        }
        let r = self
            .http
            .post(format!("{}/emails", self.base))
            .bearer_auth(&self.key)
            // A retry of the same email is the same send at Resend.
            .header("Idempotency-Key", &mail.key)
            .json(&body)
            .send()
            .await
            .map_err(|e| Fail::Again(format!("resend: {e}")))?;
        let status = r.status().as_u16();
        verdict("resend", status, &r.text().await.unwrap_or_default())
    }

    fn name(&self) -> &'static str {
        "resend"
    }
}

/// Amazon SES's v2 SendEmail, signed with AWS Signature Version 4 here (hmac and sha2), not through the AWS SDK.
pub struct Ses {
    http: reqwest::Client,
    host: String,
    /// Where to send instead of https://<host> (tests).
    base: Option<String>,
    region: String,
    key_id: String,
    secret_key: String,
    configuration_set: Option<String>,
}

impl Ses {
    #[cfg(test)]
    pub fn for_test(base: String, key_id: &str, secret_key: &str) -> Ses {
        Ses {
            http: reqwest::Client::new(),
            host: "email.eu-west-1.amazonaws.com".into(),
            base: Some(base),
            region: "eu-west-1".into(),
            key_id: key_id.into(),
            secret_key: secret_key.into(),
            configuration_set: None,
        }
    }
}

type HmacSha256 = hmac::Hmac<sha2::Sha256>;

fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    use hmac::{KeyInit, Mac};
    let mut m = <HmacSha256 as KeyInit>::new_from_slice(key).expect("HMAC takes any key length");
    m.update(data);
    m.finalize().into_bytes().to_vec()
}

fn sha256_hex(data: &[u8]) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(data))
}

/// SigV4's signing key for a day, region and service.
pub fn signing_key(secret: &str, date: &str, region: &str, service: &str) -> Vec<u8> {
    let k = hmac(format!("AWS4{secret}").as_bytes(), date.as_bytes());
    let k = hmac(&k, region.as_bytes());
    let k = hmac(&k, service.as_bytes());
    hmac(&k, b"aws4_request")
}

/// The Authorization header for a POST of `body` to `path` on `host` at `amz_date` (`YYYYMMDDTHHMMSSZ`), signing
/// content-type, host and x-amz-date.
pub fn authorization(
    key_id: &str,
    secret: &str,
    region: &str,
    host: &str,
    path: &str,
    amz_date: &str,
    body: &[u8],
) -> String {
    let date = &amz_date[..8];
    let signed = "content-type;host;x-amz-date";
    let canonical = format!(
        "POST\n{path}\n\ncontent-type:application/json\nhost:{host}\nx-amz-date:{amz_date}\n\n{signed}\n{}",
        sha256_hex(body)
    );
    let scope = format!("{date}/{region}/ses/aws4_request");
    let to_sign = format!("AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}", sha256_hex(canonical.as_bytes()));
    let sig = hex::encode(hmac(&signing_key(secret, date, region, "ses"), to_sign.as_bytes()));
    format!("AWS4-HMAC-SHA256 Credential={key_id}/{scope}, SignedHeaders={signed}, Signature={sig}")
}

#[async_trait]
impl Provider for Ses {
    async fn send(&self, from: &str, mail: &Mail) -> Result<(), Fail> {
        let tag: String =
            mail.kind.chars().map(|c| if c.is_ascii_alphanumeric() || "_-".contains(c) { c } else { '_' }).collect();
        // With images, SES takes the whole MIME message, built as for SMTP.
        let content = if mail.inline.is_empty() {
            json!({"Simple": {
                "Subject": {"Data": mail.subject, "Charset": "UTF-8"},
                "Body": {"Text": {"Data": mail.text, "Charset": "UTF-8"}, "Html": {"Data": mail.html, "Charset": "UTF-8"}},
            }})
        } else {
            use base64::Engine;
            let raw = message(from, mail)?.formatted();
            json!({"Raw": {"Data": base64::engine::general_purpose::STANDARD.encode(raw)}})
        };
        let mut body = json!({
            "FromEmailAddress": from,
            "Destination": {"ToAddresses": [mail.to]},
            "Content": content,
            "EmailTags": [{"Name": "kind", "Value": tag}],
        });
        if let Some(c) = &self.configuration_set {
            body["ConfigurationSetName"] = json!(c);
        }
        let bytes = serde_json::to_vec(&body).map_err(|e| Fail::Never(e.to_string()))?;
        let path = "/v2/email/outbound-emails";
        let amz_date = jiff::Timestamp::now().strftime("%Y%m%dT%H%M%SZ").to_string();
        let auth = authorization(&self.key_id, &self.secret_key, &self.region, &self.host, path, &amz_date, &bytes);
        let url = format!("{}{path}", self.base.clone().unwrap_or_else(|| format!("https://{}", self.host)));
        let r = self
            .http
            .post(url)
            .header("host", &self.host)
            .header("content-type", "application/json")
            .header("x-amz-date", &amz_date)
            .header("authorization", auth)
            .body(bytes)
            .send()
            .await
            .map_err(|e| Fail::Again(format!("ses: {e}")))?;
        let status = r.status().as_u16();
        verdict("ses", status, &r.text().await.unwrap_or_default())
    }

    fn name(&self) -> &'static str {
        "ses"
    }
}
