//! Hetzner Cloud has no cost API, so the month is worked out: each server's hourly price (gross, in the project's
//! currency) times the hours it has run this month, capped at its monthly price, as Hetzner bills. The forecast is
//! each server's monthly price, or the part of it from when it was created. A token with Read permission, one per
//! project (https://docs.hetzner.cloud/). Not counted: backups (20% of a server's price), volumes, primary IPs, load
//! balancers, snapshots, traffic, and servers deleted earlier in the month. Dedicated servers (Robot) have no billing
//! API at all: they're `fixed` accounts.

use jiff::Timestamp;
use serde_json::Value;

use super::{Spend, amount, get_json, month, round2, start_of};

pub const API: &str = "https://api.hetzner.cloud/v1";

/// The month so far and the month in all, from `/servers` pages and the project's currency.
pub fn estimate(servers: &[Value], currency: &str, now: Timestamp) -> Spend {
    let (first, next) = month(now);
    let (start, end) = (start_of(first), start_of(next));
    let (mut spent, mut whole) = (0.0, 0.0);
    for s in servers {
        let loc = s["datacenter"]["location"]["name"].as_str().unwrap_or("");
        let prices = s["server_type"]["prices"].as_array().cloned().unwrap_or_default();
        let Some(p) = prices.iter().find(|p| p["location"].as_str() == Some(loc)).or(prices.first()) else { continue };
        let Some(hourly) = amount(&p["price_hourly"]["gross"]) else {
            tracing::warn!(server = %s["name"].as_str().unwrap_or("?"), "a Hetzner server type with no hourly price: left out");
            continue;
        };
        let monthly = amount(&p["price_monthly"]["gross"]).unwrap_or(f64::MAX);
        let created = s["created"].as_str().and_then(|c| c.parse::<Timestamp>().ok()).unwrap_or(start);
        let from = created.max(start);
        let hours_so_far = (now.as_second() - from.as_second()).max(0) as f64 / 3600.0;
        let hours_month = (end.as_second() - from.as_second()).max(0) as f64 / 3600.0;
        spent += (hourly * hours_so_far).min(monthly);
        whole += (hourly * hours_month).min(monthly);
    }
    Spend {
        spent: round2(spent),
        forecast: Some(round2(whole)),
        currency: currency.to_uppercase(),
        source: "estimate".into(),
    }
}

pub async fn fetch(http: &reqwest::Client, token: &str, now: Timestamp) -> Result<Spend, String> {
    let pricing = get_json(http.get(format!("{API}/pricing")).bearer_auth(token), "Hetzner's pricing").await?;
    let currency = pricing["pricing"]["currency"].as_str().unwrap_or("EUR").to_string();
    let mut servers = vec![];
    for page in 1..=20 {
        let url = format!("{API}/servers?per_page=50&page={page}");
        let v = get_json(http.get(url).bearer_auth(token), "Hetzner's servers").await?;
        servers.extend(v["servers"].as_array().cloned().unwrap_or_default());
        if v["meta"]["pagination"]["next_page"].is_null() {
            return Ok(estimate(&servers, &currency, now));
        }
    }
    tracing::warn!("over 1000 Hetzner servers in one project: only the first 1000 are counted");
    Ok(estimate(&servers, &currency, now))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(created: &str, hourly: &str, monthly: &str) -> Value {
        serde_json::json!({"created": created, "datacenter": {"location": {"name": "fsn1"}},
            "server_type": {"prices": [
                {"location": "nbg1", "price_hourly": {"gross": "9"}, "price_monthly": {"gross": "9"}},
                {"location": "fsn1", "price_hourly": {"net": "0.0060", "gross": hourly}, "price_monthly": {"gross": monthly}}]}})
    }

    #[test]
    fn hours_times_price_capped_at_the_month() {
        let now: Timestamp = "2026-11-16T00:00:00Z".parse().unwrap();
        // All month (from before it began): 15 days of 24 hours at 0.01, the month 30 days, capped at 5.
        let old = server("2026-01-01T00:00:00Z", "0.01", "5");
        // Created on the 11th at midnight: 5 days so far.
        let new = server("2026-11-11T00:00:00Z", "0.01", "50");
        let s = estimate(&[old, new], "eur", now);
        assert_eq!(s.currency, "EUR");
        assert_eq!(s.spent, round2(3.6 + 1.2));
        assert_eq!(s.forecast, Some(round2(5.0 + 0.01 * 20.0 * 24.0)));
        assert_eq!(s.source, "estimate");
    }
}
