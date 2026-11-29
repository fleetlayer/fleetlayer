//! OpenAI's API platform: `GET /v1/organization/costs` with an admin key, in daily buckets from the start of the month,
//! summed (https://platform.openai.com/docs/api-reference/usage/costs). ChatGPT subscriptions have no API: they're
//! `fixed` accounts.

use jiff::Timestamp;
use serde_json::Value;

use super::{Spend, amount, extrapolate, get_json, month, round2, start_of, with_query};

pub const URL: &str = "https://api.openai.com/v1/organization/costs";

/// One page: its total and currency, and the next page's cursor.
pub fn parse_page(v: &Value) -> Result<(f64, Option<String>, Option<String>), String> {
    let data = v["data"].as_array().ok_or("OpenAI's costs answer has no data")?;
    let mut total = 0.0;
    let mut currency = None;
    for bucket in data {
        for r in bucket["results"].as_array().into_iter().flatten() {
            total += amount(&r["amount"]["value"]).unwrap_or(0.0);
            if currency.is_none() {
                currency = r["amount"]["currency"].as_str().map(|c| c.to_uppercase());
            }
        }
    }
    let next = (v["has_more"].as_bool() == Some(true)).then(|| v["next_page"].as_str().map(str::to_string)).flatten();
    Ok((total, currency, next))
}

pub async fn fetch(http: &reqwest::Client, key: &str, now: Timestamp) -> Result<Spend, String> {
    let start = start_of(month(now).0).as_second().to_string();
    let mut total = 0.0;
    let mut currency = None;
    let mut page: Option<String> = None;
    for _ in 0..10 {
        let mut q = vec![("start_time", start.clone()), ("bucket_width", "1d".into()), ("limit", "31".into())];
        if let Some(p) = &page {
            q.push(("page", p.clone()));
        }
        let v = get_json(http.get(with_query(URL, &q)).bearer_auth(key), "OpenAI's costs").await?;
        let (t, c, next) = parse_page(&v)?;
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
    fn a_costs_page() {
        let v = serde_json::json!({"object": "page", "data": [
            {"object": "bucket", "start_time": 1, "end_time": 2, "results": [
                {"object": "organization.costs.result", "amount": {"value": 0.06, "currency": "usd"}, "line_item": null}]},
            {"object": "bucket", "start_time": 2, "end_time": 3, "results": [
                {"object": "organization.costs.result", "amount": {"value": 1.5, "currency": "usd"}},
                {"object": "organization.costs.result", "amount": {"value": "2.25", "currency": "usd"}}]}],
            "has_more": true, "next_page": "page_AAA"});
        let (t, c, next) = parse_page(&v).unwrap();
        assert!((t - 3.81).abs() < 1e-9);
        assert_eq!((c.as_deref(), next.as_deref()), (Some("USD"), Some("page_AAA")));
    }
}
