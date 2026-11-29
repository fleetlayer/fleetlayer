//! Anthropic's Console organisation: `GET /v1/organizations/cost_report` with an Admin API key (`sk-ant-admin01-…`), in
//! daily buckets from the start of the month, summed. Amounts are decimal strings in the currency's lowest unit
//! (cents). Claude Pro/Max extra usage has no API: it's a `fixed` account.
//! (https://platform.claude.com/docs/en/manage-claude/usage-cost-api)

use jiff::Timestamp;
use serde_json::Value;

use super::{Spend, amount, extrapolate, get_json, month, round2, start_of, with_query};

pub const URL: &str = "https://api.anthropic.com/v1/organizations/cost_report";

/// One page: its total in whole currency units and its currency, and the next page's cursor.
pub fn parse_page(v: &Value) -> Result<(f64, Option<String>, Option<String>), String> {
    let data = v["data"].as_array().ok_or("Anthropic's cost report has no data")?;
    let mut cents = 0.0;
    let mut currency = None;
    for bucket in data {
        for r in bucket["results"].as_array().into_iter().flatten() {
            cents += amount(&r["amount"]).unwrap_or(0.0);
            if currency.is_none() {
                currency = r["currency"].as_str().map(|c| c.to_uppercase());
            }
        }
    }
    let next = (v["has_more"].as_bool() == Some(true)).then(|| v["next_page"].as_str().map(str::to_string)).flatten();
    Ok((cents / 100.0, currency, next))
}

pub async fn fetch(http: &reqwest::Client, key: &str, now: Timestamp) -> Result<Spend, String> {
    let start = start_of(month(now).0).to_string();
    let mut total = 0.0;
    let mut currency = None;
    let mut page: Option<String> = None;
    for _ in 0..10 {
        let mut q = vec![("starting_at", start.clone()), ("bucket_width", "1d".into()), ("limit", "31".into())];
        if let Some(p) = &page {
            q.push(("page", p.clone()));
        }
        let req = http.get(with_query(URL, &q)).header("x-api-key", key).header("anthropic-version", "2023-06-01");
        let (t, c, next) = parse_page(&get_json(req, "Anthropic's cost report").await?)?;
        total += t;
        currency = currency.or(c);
        match next {
            Some(n) => page = Some(n),
            None => break,
        }
    }
    let spent = round2(total);
    Ok(Spend {
        spent,
        forecast: extrapolate(spent, now),
        currency: currency.unwrap_or_else(|| "USD".into()),
        source: "api".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cost_report_page_in_cents() {
        let v = serde_json::json!({"data": [
            {"starting_at": "2026-11-01T00:00:00Z", "ending_at": "2026-11-02T00:00:00Z", "results": [
                {"currency": "USD", "amount": "1234.5", "workspace_id": null, "cost_type": "tokens"}]},
            {"starting_at": "2026-11-02T00:00:00Z", "ending_at": "2026-11-03T00:00:00Z", "results": [
                {"currency": "USD", "amount": "65.5", "workspace_id": "wrkspc_1"}]}],
            "has_more": false, "next_page": null});
        let (t, c, next) = parse_page(&v).unwrap();
        assert_eq!((t, c.as_deref(), next), (13.0, Some("USD"), None));
    }
}
