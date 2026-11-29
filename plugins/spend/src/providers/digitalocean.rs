//! DigitalOcean: `GET /v2/customers/my/balance`, with a token scoped to `billing:read` only. `month_to_date_usage`
//! is this month's usage so far, in USD (https://docs.digitalocean.com/reference/api/reference/billing/).

use jiff::Timestamp;
use serde_json::Value;

use super::{Spend, amount, extrapolate, get_json};

pub const URL: &str = "https://api.digitalocean.com/v2/customers/my/balance";

pub fn parse(v: &Value, now: Timestamp) -> Result<Spend, String> {
    let spent = amount(&v["month_to_date_usage"]).ok_or("DigitalOcean's balance has no month_to_date_usage")?;
    Ok(Spend { spent, forecast: extrapolate(spent, now), currency: "USD".into(), source: "api".into() })
}

pub async fn fetch(http: &reqwest::Client, token: &str, now: Timestamp) -> Result<Spend, String> {
    let v = get_json(http.get(URL).bearer_auth(token), "DigitalOcean's balance").await?;
    parse(&v, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_balance_answer() {
        let now: Timestamp = "2026-11-16T00:00:00Z".parse().unwrap();
        let v = serde_json::json!({"month_to_date_balance": "23.44", "account_balance": "12.23",
            "month_to_date_usage": "11.21", "generated_at": "2026-11-16T00:00:00Z"});
        let s = parse(&v, now).unwrap();
        assert_eq!((s.spent, s.forecast, s.currency.as_str()), (11.21, Some(22.42), "USD"));
        assert!(parse(&serde_json::json!({}), now).is_err());
    }
}
