//! One module per provider. Each answers this calendar month's spend so far (UTC), and a forecast for the whole
//! month when it has one; otherwise the month so far is extrapolated, once enough of it has passed.

pub mod anthropic;
pub mod aws;
pub mod digitalocean;
pub mod hetzner;
pub mod openai;

use std::collections::HashMap;

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::Offset;

use crate::settings::{Account, Provider};

/// What one account cost this month.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Spend {
    pub spent: f64,
    pub forecast: Option<f64>,
    /// ISO 4217, upper case.
    pub currency: String,
    /// `api`, `estimate` (worked out from resources and prices) or `fixed`.
    pub source: String,
}

/// The calendar month `now` is in (UTC): its first day and the next month's.
pub fn month(now: Timestamp) -> (Date, Date) {
    let d = Offset::UTC.to_datetime(now).date();
    let first = d.first_of_month();
    let next = first.checked_add(jiff::Span::new().months(1)).unwrap_or(first);
    (first, next)
}

pub fn start_of(d: Date) -> Timestamp {
    Offset::UTC.to_timestamp(d.to_datetime(jiff::civil::Time::midnight())).unwrap_or(Timestamp::UNIX_EPOCH)
}

/// How much of the month has passed, 0 to 1.
pub fn elapsed(now: Timestamp) -> f64 {
    let (first, next) = month(now);
    let (a, b) = (start_of(first).as_second() as f64, start_of(next).as_second() as f64);
    ((now.as_second() as f64 - a) / (b - a)).clamp(0.0, 1.0)
}

/// The month so far, scaled up to the whole month; None in its first three days, when it says too little.
pub fn extrapolate(spent: f64, now: Timestamp) -> Option<f64> {
    let e = elapsed(now);
    let (first, next) = month(now);
    let days = (start_of(next).as_second() - start_of(first).as_second()) as f64 / 86_400.0;
    (e * days >= 3.0).then(|| round2(spent / e))
}

pub fn round2(f: f64) -> f64 {
    (f * 100.0).round() / 100.0
}

/// A number the API sends as a string or a number.
pub fn amount(v: &serde_json::Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

/// Ask one account.
pub async fn fetch(
    http: &reqwest::Client,
    a: &Account,
    creds: &HashMap<String, String>,
    now: Timestamp,
) -> Result<Spend, String> {
    let key = |k: &str| {
        creds.get(k).cloned().filter(|v| !v.is_empty()).ok_or_else(|| format!("{k} isn't in its credentials file"))
    };
    match a.provider {
        Provider::Fixed => {
            let m = a.monthly.unwrap_or(0.0);
            Ok(Spend {
                spent: m,
                forecast: Some(m),
                currency: a.currency.clone().unwrap_or_default(),
                source: "fixed".into(),
            })
        }
        Provider::Digitalocean => digitalocean::fetch(http, &key("DIGITALOCEAN_TOKEN")?, now).await,
        Provider::Openai => openai::fetch(http, &key("OPENAI_ADMIN_KEY")?, now).await,
        Provider::Anthropic => anthropic::fetch(http, &key("ANTHROPIC_ADMIN_KEY")?, now).await,
        Provider::HetznerCloud => hetzner::fetch(http, &key("HCLOUD_TOKEN")?, now).await,
        Provider::Aws => {
            let k = aws::Keys { id: key("AWS_ACCESS_KEY_ID")?, secret: key("AWS_SECRET_ACCESS_KEY")? };
            aws::fetch(http, &k, a.aws_account.as_deref(), now).await
        }
    }
}

/// `url?k=v&...`, each value percent-encoded.
pub fn with_query(url: &str, q: &[(&str, String)]) -> String {
    let enc = |v: &str| -> String {
        v.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
                _ => format!("%{b:02X}"),
            })
            .collect()
    };
    let qs: Vec<String> = q.iter().map(|(k, v)| format!("{k}={}", enc(v))).collect();
    format!("{url}?{}", qs.join("&"))
}

/// A GET that answers JSON, or why not: the status and the provider's short error code only. Its whole answer goes to
/// the local log, never to the status or readings: an error can quote part of a key or name an account.
pub async fn get_json(req: reqwest::RequestBuilder, what: &str) -> Result<serde_json::Value, String> {
    let r = req.send().await.map_err(|e| format!("{what}: {}", e.without_url()))?;
    let status = r.status();
    let body = r.text().await.map_err(|e| format!("{what}: {}", e.without_url()))?;
    if !status.is_success() {
        tracing::debug!("{what} answered {status}: {}", body.chars().take(500).collect::<String>());
        return Err(format!("{what} answered {status}{}", short_code(&body)));
    }
    serde_json::from_str(&body).map_err(|e| format!("{what} didn't answer JSON: {e}"))
}

/// A provider's machine-readable error code (` (invalid_api_key)`), when its answer has one.
pub fn short_code(body: &str) -> String {
    let v: serde_json::Value = serde_json::from_str(body).unwrap_or(serde_json::Value::Null);
    let code = [&v["error"]["code"], &v["error"]["type"], &v["error"]["code"], &v["id"], &v["code"], &v["__type"]]
        .into_iter()
        .find_map(|c| c.as_str())
        .map(|c| c.rsplit('#').next().unwrap_or(c).to_string())
        .filter(|c| c.len() <= 60 && c.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.')));
    code.map(|c| format!(" ({c})")).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn month_and_extrapolation() {
        let t: Timestamp = "2026-11-16T00:00:00Z".parse().unwrap();
        let (a, b) = month(t);
        assert_eq!((a.to_string(), b.to_string()), ("2026-11-01".into(), "2026-12-01".into()));
        assert!((elapsed(t) - 0.5).abs() < 1e-9);
        assert_eq!(extrapolate(100.0, t), Some(200.0));
        assert_eq!(extrapolate(10.0, "2026-11-02T00:00:00Z".parse().unwrap()), None);
        let dec: Timestamp = "2026-12-31T12:00:00Z".parse().unwrap();
        assert_eq!(month(dec).1.to_string(), "2027-01-01");
        assert_eq!(amount(&serde_json::json!("12.50")), Some(12.5));
        // Only a short code, never the text: OpenAI's message quotes the key's end.
        assert_eq!(
            short_code(
                r#"{"error": {"message": "Incorrect API key provided: sk-...abcd", "type": "invalid_request_error", "code": "invalid_api_key"}}"#
            ),
            " (invalid_api_key)"
        );
        assert_eq!(
            short_code(
                r#"{"__type": "com.amazon#AccessDeniedException", "message": "User: arn:aws:iam::123456789012:user/x"}"#
            ),
            " (AccessDeniedException)"
        );
        assert_eq!(short_code("<html>"), "");
        assert_eq!(
            with_query("https://x/y", &[("a", "2026-11-01T00:00:00Z".into()), ("b", "1d".into())]),
            "https://x/y?a=2026-11-01T00%3A00%3A00Z&b=1d"
        );
    }
}
