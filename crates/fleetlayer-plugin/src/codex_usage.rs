//! Codex's ChatGPT usage as a `codex.usage` reading, the shape the control plane keeps as history (the same as
//! `claude.usage`), keyed by the ChatGPT account's ID: `{fiveHour?, sevenDay?, models?, at, source, email?, tier?}`,
//! each window `{pct: 0-100, resetsAt: ISO}`, named by its length (300 minutes `fiveHour`, 10080 `sevenDay`, any other
//! under `models`). Built by the harness plugin from a session's daemon and by the AI auth hub for its sign-ins.

use fleetlayer_protocol::ext::Reading;
use jiff::Timestamp;
use serde_json::{Map, Value, json};

/// Codex's rate-limit windows (`RateLimitSnapshot`, and the other limits in `rateLimitsByLimitId`), named by their
/// length. Empty when it has none.
pub fn windows(snapshot: &Value, by_limit: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    let mut models = Map::new();
    let mut put = |w: &Value, fallback: &str| {
        let Some(pct) = w["usedPercent"].as_f64() else { return };
        let mut win = json!({"pct": pct});
        if let Some(t) = w["resetsAt"].as_i64().and_then(|s| Timestamp::from_second(s).ok()) {
            win["resetsAt"] = json!(t.to_string());
        }
        match w["windowDurationMins"].as_i64() {
            Some(300) => {
                out.insert("fiveHour".into(), win);
            }
            Some(10080) => {
                out.insert("sevenDay".into(), win);
            }
            _ => {
                models.insert(fallback.to_string(), win);
            }
        }
    };
    for (w, name) in [(&snapshot["primary"], "primary"), (&snapshot["secondary"], "secondary")] {
        put(w, &format!("{}{}", snapshot["limitName"].as_str().map(|n| format!("{n} ")).unwrap_or_default(), name));
    }
    // Other limits (a model's own): theirs go under models by their name.
    for (id, s) in by_limit.as_object().into_iter().flatten() {
        if s["limitId"] == snapshot["limitId"] && !snapshot["limitId"].is_null() {
            continue;
        }
        let name = s["limitName"].as_str().unwrap_or(id).to_string();
        for (w, which) in [(&s["primary"], "primary"), (&s["secondary"], "secondary")] {
            if let Some(pct) = w["usedPercent"].as_f64() {
                let mut win = json!({"pct": pct});
                if let Some(t) = w["resetsAt"].as_i64().and_then(|s| Timestamp::from_second(s).ok()) {
                    win["resetsAt"] = json!(t.to_string());
                }
                models.insert(format!("{name} {which}"), win);
            }
        }
    }
    if !models.is_empty() {
        out.insert("models".into(), Value::Object(models));
    }
    out
}

/// A `codex.usage` reading from `account/read` and `account/rateLimits/read`, or none: no ChatGPT account (an API
/// key has no windows) or no window at all. `source` says who read it: `session` (a node's Codex daemon) or `poll`
/// (the AI auth hub, for each ChatGPT sign-in it holds).
pub fn reading(account: &Value, limits: &Value, source: &str) -> Option<Reading> {
    let key = limits["accountId"].as_str().filter(|k| !k.is_empty())?;
    let mut data = windows(&limits["rateLimits"], &limits["rateLimitsByLimitId"]);
    if data.is_empty() {
        return None;
    }
    let now = Timestamp::now();
    data.insert("at".into(), json!(now.as_millisecond()));
    data.insert("source".into(), json!(source));
    let a = &account["account"];
    if let Some(email) = a["email"].as_str().filter(|e| !e.is_empty()) {
        data.insert("email".into(), json!(email));
    }
    if let Some(tier) = a["planType"].as_str() {
        data.insert("tier".into(), json!(tier));
    }
    Some(Reading { kind: "codex.usage".into(), key: key.into(), at: now, node: None, data: Value::Object(data) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codexs_windows_are_named_by_their_length() {
        let snapshot = json!({"limitId": "codex", "primary": {"usedPercent": 42, "windowDurationMins": 300, "resetsAt": 1764563400},
            "secondary": {"usedPercent": 7, "windowDurationMins": 10080}});
        let w = windows(&snapshot, &Value::Null);
        assert_eq!(w["fiveHour"], json!({"pct": 42.0, "resetsAt": "2025-12-01T04:30:00Z"}));
        assert_eq!(w["sevenDay"], json!({"pct": 7.0}));
        // Any other length, and the other limits: under models, by name; the main limit isn't listed twice.
        let main = json!({"limitId": "codex", "limitName": "Codex", "primary": {"usedPercent": 42, "windowDurationMins": 300},
            "secondary": {"usedPercent": 3, "windowDurationMins": 60}});
        let by = json!({"codex": main, "gpt-6-spark": {"limitId": "gpt-6-spark", "limitName": "GPT-6 Spark",
            "secondary": {"usedPercent": 90, "windowDurationMins": 10080}}});
        let w = windows(&main, &by);
        assert_eq!(w["fiveHour"]["pct"], 42.0);
        assert_eq!(w["models"]["Codex secondary"]["pct"], 3.0, "an hour-long window");
        assert_eq!(w["models"]["GPT-6 Spark secondary"]["pct"], 90.0);
        assert_eq!(w["models"].as_object().unwrap().len(), 2, "Codex's own limit isn't listed again: {w:?}");
    }

    #[test]
    fn a_codex_usage_reading_names_its_account_and_plan() {
        let account = json!({"account": {"type": "chatgpt", "email": "sam@example.com", "planType": "pro"}, "requiresOpenaiAuth": false});
        let limits =
            json!({"accountId": "acct-1", "rateLimits": {"primary": {"usedPercent": 12, "windowDurationMins": 300}}});
        let r = reading(&account, &limits, "session").unwrap();
        assert_eq!((r.kind.as_str(), r.key.as_str()), ("codex.usage", "acct-1"));
        assert_eq!(
            (r.data["email"].as_str(), r.data["tier"].as_str(), r.data["source"].as_str()),
            (Some("sam@example.com"), Some("pro"), Some("session"))
        );
        assert_eq!(r.data["fiveHour"]["pct"], 12.0);
        assert!(r.data["at"].as_i64().is_some());
        // An API key has no account and no windows: nothing to publish.
        assert!(reading(&json!({"account": {"type": "apiKey"}}), &json!({"rateLimits": {}}), "poll").is_none());
        assert!(reading(&account, &json!({"accountId": "acct-1", "rateLimits": {}}), "poll").is_none(), "no window");
    }
}
