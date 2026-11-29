//! AWS: Cost Explorer's `GetCostAndUsage` for the month so far and `GetCostForecast` for the rest of it, signed with
//! Signature Version 4. An IAM user whose only policy allows `ce:GetCostAndUsage` and `ce:GetCostForecast`. Each
//! request costs $0.01, so an account is asked every 6 hours by default. `aws_account` narrows it to one linked
//! account of an organisation (https://docs.aws.amazon.com/aws-cost-management/latest/APIReference/).

use hmac::{Hmac, KeyInit, Mac};
use jiff::Timestamp;
use jiff::tz::Offset;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{Spend, amount, month, round2};

const HOST: &str = "ce.us-east-1.amazonaws.com";
const REGION: &str = "us-east-1";
const SERVICE: &str = "ce";

pub struct Keys {
    pub id: String,
    pub secret: String,
}

fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut m = <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("HMAC takes any key length");
    m.update(data);
    m.finalize().into_bytes().to_vec()
}

fn sha_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// The SigV4 signing key for a day (`20261129`), region and service.
pub fn signing_key(secret: &str, date: &str, region: &str, service: &str) -> Vec<u8> {
    let k = hmac(format!("AWS4{secret}").as_bytes(), date.as_bytes());
    let k = hmac(&k, region.as_bytes());
    let k = hmac(&k, service.as_bytes());
    hmac(&k, b"aws4_request")
}

/// The `Authorization` header for a POST of `body` to Cost Explorer as `target`, at `amz_date` (`20261129T120000Z`).
pub fn authorization(keys: &Keys, target: &str, body: &str, amz_date: &str) -> String {
    let date = &amz_date[..8];
    let canonical = format!(
        "POST\n/\n\ncontent-type:application/x-amz-json-1.1\nhost:{HOST}\nx-amz-date:{amz_date}\nx-amz-target:{target}\n\ncontent-type;host;x-amz-date;x-amz-target\n{}",
        sha_hex(body.as_bytes())
    );
    let scope = format!("{date}/{REGION}/{SERVICE}/aws4_request");
    let to_sign = format!("AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}", sha_hex(canonical.as_bytes()));
    let sig = hex::encode(hmac(&signing_key(&keys.secret, date, REGION, SERVICE), to_sign.as_bytes()));
    format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders=content-type;host;x-amz-date;x-amz-target, Signature={sig}",
        keys.id
    )
}

async fn call(http: &reqwest::Client, keys: &Keys, action: &str, body: Value) -> Result<Value, String> {
    let target = format!("AWSInsightsIndexService.{action}");
    let body = body.to_string();
    let amz_date = Timestamp::now().strftime("%Y%m%dT%H%M%SZ").to_string();
    let r = http
        .post(format!("https://{HOST}/"))
        .header("content-type", "application/x-amz-json-1.1")
        .header("x-amz-date", &amz_date)
        .header("x-amz-target", &target)
        .header("authorization", authorization(keys, &target, &body, &amz_date))
        .body(body)
        .send()
        .await
        .map_err(|e| format!("AWS {action}: {}", e.without_url()))?;
    let status = r.status();
    let text = r.text().await.map_err(|e| format!("AWS {action}: {}", e.without_url()))?;
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if !status.is_success() {
        // The kind only: AWS's message names the account and IAM user.
        let kind = v["__type"].as_str().unwrap_or("").rsplit('#').next().unwrap_or("").to_string();
        tracing::debug!("AWS {action} answered {status}: {}", text.chars().take(500).collect::<String>());
        return Err(format!("AWS {action} answered {status} {kind}").trim().to_string());
    }
    Ok(v)
}

fn filter(account: Option<&str>) -> Option<Value> {
    account.map(|a| json!({"Dimensions": {"Key": "LINKED_ACCOUNT", "Values": [a]}}))
}

/// The bodies to send: the month so far (to tomorrow, never past the month's end) and the forecast from today.
pub fn bodies(account: Option<&str>, now: Timestamp) -> (Value, Option<Value>) {
    let (first, next) = month(now);
    let today = Offset::UTC.to_datetime(now).date();
    let tomorrow = today.tomorrow().unwrap_or(today).min(next);
    let mut usage = json!({"TimePeriod": {"Start": first.to_string(), "End": tomorrow.to_string()},
        "Granularity": "MONTHLY", "Metrics": ["UnblendedCost"]});
    // The forecast needs at least a day ahead within the month.
    let mut forecast = (tomorrow < next).then(|| {
        json!({"TimePeriod": {"Start": tomorrow.to_string(), "End": next.to_string()},
            "Granularity": "MONTHLY", "Metric": "UNBLENDED_COST"})
    });
    if let Some(f) = filter(account) {
        usage["Filter"] = f.clone();
        if let Some(fc) = &mut forecast {
            fc["Filter"] = f;
        }
    }
    (usage, forecast)
}

/// The month so far and its currency, from `GetCostAndUsage`.
pub fn parse_usage(v: &Value) -> Result<(f64, String), String> {
    let total = v["ResultsByTime"].as_array().ok_or("AWS's answer has no ResultsByTime")?;
    let mut sum = 0.0;
    let mut unit = "USD".to_string();
    for r in total {
        let c = &r["Total"]["UnblendedCost"];
        sum += amount(&c["Amount"]).unwrap_or(0.0);
        if let Some(u) = c["Unit"].as_str() {
            unit = u.to_uppercase();
        }
    }
    Ok((round2(sum), unit))
}

pub async fn fetch(
    http: &reqwest::Client,
    keys: &Keys,
    account: Option<&str>,
    now: Timestamp,
) -> Result<Spend, String> {
    let (usage, forecast) = bodies(account, now);
    let (spent, currency) = parse_usage(&call(http, keys, "GetCostAndUsage", usage).await?)?;
    // A forecast AWS can't make (a new account, the first days of a month, a refusal) leaves the month unforecast:
    // the month so far is already read and paid for. It starts tomorrow, so it leaves out the rest of today.
    let rest = match forecast {
        Some(f) => match call(http, keys, "GetCostForecast", f).await {
            Ok(v) => amount(&v["Total"]["Amount"]),
            Err(e) => {
                tracing::info!("no AWS forecast this time: {e}");
                None
            }
        },
        None => Some(0.0),
    };
    Ok(Spend { spent, forecast: rest.map(|r| round2(spent + r)), currency, source: "api".into() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_signing_key_matches_aws_s_example() {
        // From AWS's SigV4 documentation ("Deriving the signing key").
        let k = signing_key("wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY", "20120215", "us-east-1", "iam");
        assert_eq!(hex::encode(k), "f4780e2d9f65fa895f9c67b32ce1baf0b0d8a43505a000a1a9e090d414db404d");
        let keys = Keys { id: "AKIDEXAMPLE".into(), secret: "s".into() };
        let a = authorization(&keys, "AWSInsightsIndexService.GetCostAndUsage", "{}", "20261129T120000Z");
        assert!(a.starts_with("AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20261129/us-east-1/ce/aws4_request, "), "{a}");
        assert!(a.contains("SignedHeaders=content-type;host;x-amz-date;x-amz-target, Signature="));
    }

    #[test]
    fn the_periods_stay_inside_the_month() {
        let mid: Timestamp = "2026-11-16T10:00:00Z".parse().unwrap();
        let (u, f) = bodies(Some("123456789012"), mid);
        assert_eq!(u["TimePeriod"], json!({"Start": "2026-11-01", "End": "2026-11-17"}));
        assert_eq!(f.as_ref().unwrap()["TimePeriod"], json!({"Start": "2026-11-17", "End": "2026-12-01"}));
        assert_eq!(u["Filter"]["Dimensions"]["Values"][0], "123456789012");
        // The last day: the month so far ends at the month's end, and there's nothing left to forecast.
        let last: Timestamp = "2026-11-30T10:00:00Z".parse().unwrap();
        let (u, f) = bodies(None, last);
        assert_eq!(u["TimePeriod"]["End"], "2026-12-01");
        assert!(f.is_none() && u.get("Filter").is_none());
    }

    #[test]
    fn a_cost_and_usage_answer() {
        let v = json!({"ResultsByTime": [{"TimePeriod": {"Start": "2026-11-01", "End": "2026-11-17"},
            "Total": {"UnblendedCost": {"Amount": "1234.5678", "Unit": "USD"}}, "Estimated": true}]});
        assert_eq!(parse_usage(&v).unwrap(), (1234.57, "USD".into()));
    }
}
