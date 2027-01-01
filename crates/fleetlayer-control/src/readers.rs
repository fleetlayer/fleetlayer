//! Built-in webhook readers beside GitHub's, Alertmanager's and the generic one in `hooks.rs`: Sentry's and CircleCI's,
//! which senders' own formats get recognised, plus the signature check for every sender that signs its deliveries. Each
//! reader turns one delivery into events; `hooks::receive` picks the reader (the endpoint's, or by the delivery's
//! headers and shape), checks the signature when the endpoint has a signing secret, then applies the endpoint's config
//! (`endpoint_config.rs`).

use std::collections::HashMap;

use axum::http::HeaderMap;
use fleetlayer_protocol::ext::Event;
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Value, json};
use sha2::Sha256;

/// Which reader turns a delivery into events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Reader {
    Generic,
    Github,
    Alertmanager,
    Sentry,
    Circleci,
    Postmark,
    Visualci,
}

impl Reader {
    pub const NAMES: &[&str] = &["generic", "github", "alertmanager", "sentry", "circleci", "postmark", "visualci"];

    pub fn parse(s: &str) -> Option<Reader> {
        Some(match s {
            "generic" => Reader::Generic,
            "github" => Reader::Github,
            "alertmanager" => Reader::Alertmanager,
            "sentry" => Reader::Sentry,
            "circleci" => Reader::Circleci,
            "postmark" => Reader::Postmark,
            "visualci" => Reader::Visualci,
            _ => return None,
        })
    }

    /// Whether this reader's sender signs its deliveries.
    pub fn signs(self) -> bool {
        // Generic senders sign with Standard Webhooks (`webhook-signature`), when they sign at all.
        matches!(self, Reader::Postmark | Reader::Generic) || SIGNATURE_HEADERS.iter().any(|(_, r)| *r == self)
    }

    pub fn name(self) -> &'static str {
        match self {
            Reader::Generic => "generic",
            Reader::Github => "github",
            Reader::Alertmanager => "alertmanager",
            Reader::Sentry => "sentry",
            Reader::Circleci => "circleci",
            Reader::Postmark => "postmark",
            Reader::Visualci => "visualci",
        }
    }

    /// The reader for a delivery an endpoint hasn't pinned one for: by the sender's headers, else by its body.
    pub fn detect(headers: &HeaderMap, query: &HashMap<String, String>, body: &[u8]) -> Reader {
        if header(headers, "x-github-event").is_some() {
            return Reader::Github;
        }
        if header(headers, "sentry-hook-resource").is_some() {
            return Reader::Sentry;
        }
        if header(headers, "circleci-event-type").is_some() {
            return Reader::Circleci;
        }
        if header(headers, "x-visualci-event").is_some() {
            return Reader::Visualci;
        }
        if query.get("kind").map(String::as_str) == Some("alertmanager") {
            return Reader::Alertmanager;
        }
        let Ok(j) = serde_json::from_slice::<Value>(body) else { return Reader::Generic };
        if j.get("alerts").is_some_and(Value::is_array) && j.get("version").is_some() && j.get("groupKey").is_some() {
            return Reader::Alertmanager;
        }
        if is_sentry_legacy(&j) {
            return Reader::Sentry;
        }
        if is_circleci(&j) {
            return Reader::Circleci;
        }
        if is_postmark(&j) {
            return Reader::Postmark;
        }
        Reader::Generic
    }
}

pub(crate) fn header<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).and_then(|v| v.to_str().ok())
}

// ---------------------------------------------------------------- signatures

/// The HMAC-SHA256 of `body` under `secret`.
fn hmac_sha256(secret: &str, body: &[u8]) -> Hmac<Sha256> {
    let mut m = <Hmac<Sha256> as KeyInit>::new_from_slice(secret.as_bytes()).expect("HMAC takes any key length");
    m.update(body);
    m
}

/// Whether `hex` is the HMAC-SHA256 of `body` under `secret`, compared in constant time.
fn hex_hmac_ok(secret: &str, hex_sig: &str, body: &[u8]) -> bool {
    let Ok(sig) = hex::decode(hex_sig.trim()) else { return false };
    hmac_sha256(secret, body).verify_slice(&sig).is_ok()
}

/// The signature headers each sender uses, all an HMAC-SHA256 of the body under the endpoint's signing secret:
/// GitHub's `X-Hub-Signature-256: sha256=<hex>`, Sentry's `Sentry-Hook-Signature: <hex>`, CircleCI's
/// `circleci-signature: v1=<hex>[,v2=…]` (only v1, its latest, is checked) and VisualCI's
/// `X-VisualCI-Signature-256: sha256=<hex>`.
const SIGNATURE_HEADERS: &[(&str, Reader)] = &[
    ("x-hub-signature-256", Reader::Github),
    ("sentry-hook-signature", Reader::Sentry),
    ("circleci-signature", Reader::Circleci),
    ("x-visualci-signature-256", Reader::Visualci),
];

/// Whether a delivery to an endpoint with a signing secret is signed with it. A pinned reader accepts only its own
/// sender's header; otherwise any sender's header that verifies does (each proves the sender holds the secret). No
/// signature at all, or a reader whose sender doesn't sign (Alertmanager), is a refusal: an endpoint with a
/// secret takes only signed deliveries.
pub fn signature_ok(secret: &str, pinned: Option<Reader>, headers: &HeaderMap, body: &[u8]) -> bool {
    // Postmark signs nothing: its webhook URL carries HTTP basic auth, whose password is the endpoint's secret.
    if pinned.is_none_or(|p| p == Reader::Postmark) && basic_password_ok(secret, headers) {
        return true;
    }
    if pinned.is_none_or(|p| p == Reader::Generic) && standard_webhook_ok(secret, headers, body, unix_now()) {
        return true;
    }
    SIGNATURE_HEADERS.iter().filter(|(_, r)| pinned.is_none_or(|p| p == *r)).any(|(name, r)| {
        let Some(given) = header(headers, name) else { return false };
        match r {
            Reader::Github | Reader::Visualci => {
                given.strip_prefix("sha256=").is_some_and(|h| hex_hmac_ok(secret, h, body))
            }
            // Any v1 that verifies: CircleCI may list more than one while a secret is rotated.
            Reader::Circleci => given
                .split(',')
                .filter_map(|p| p.trim().split_once('='))
                .filter(|(v, _)| *v == "v1")
                .any(|(_, h)| hex_hmac_ok(secret, h, body)),
            _ => hex_hmac_ok(secret, given, body),
        }
    })
}

/// A delivery's `webhook-id`, when it's signed by the Standard Webhooks spec with `secret` (and the endpoint's reader,
/// if pinned, is the generic one): the id a replay would repeat.
pub fn standard_webhook_id(secret: &str, pinned: Option<Reader>, headers: &HeaderMap, body: &[u8]) -> Option<String> {
    (pinned.is_none_or(|p| p == Reader::Generic) && standard_webhook_ok(secret, headers, body, unix_now()))
        .then(|| header(headers, "webhook-id").map(str::to_string))
        .flatten()
}

/// Which senders sign, for messages: `github, sentry, circleci, postmark (basic auth)`.
pub fn signing_senders() -> String {
    let mut s = SIGNATURE_HEADERS.iter().map(|(_, r)| r.name()).collect::<Vec<_>>().join(", ");
    s.push_str(", postmark (basic auth), generic (Standard Webhooks)");
    s
}

/// How far a Standard Webhooks delivery's timestamp may be from now, either way, before it's refused as a replay.
const STANDARD_WEBHOOK_TOLERANCE_SECS: u64 = 300;

fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// Whether a delivery is signed by the Standard Webhooks spec (standardwebhooks.com) with `secret`: `webhook-id`,
/// `webhook-timestamp` (Unix seconds, within five minutes of `now`) and `webhook-signature`, a space-separated list of
/// `v1,<base64>`, each an HMAC-SHA256 of `<id>.<timestamp>.<body>`. Any `v1` that verifies does (a sender rotating its
/// secret lists both). A `whsec_` secret is the spec's base64 key; any other is used as its bytes.
fn standard_webhook_ok(secret: &str, headers: &HeaderMap, body: &[u8], now: i64) -> bool {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD;
    let (Some(id), Some(ts), Some(sigs)) =
        (header(headers, "webhook-id"), header(headers, "webhook-timestamp"), header(headers, "webhook-signature"))
    else {
        return false;
    };
    let Ok(t) = ts.trim().parse::<i64>() else { return false };
    // abs_diff: the sender chooses t, and i64::MIN's abs() overflows
    if now.abs_diff(t) > STANDARD_WEBHOOK_TOLERANCE_SECS {
        return false;
    }
    let key = match secret.strip_prefix("whsec_") {
        Some(k) => match b64.decode(k.trim()) {
            Ok(k) => k,
            Err(_) => return false,
        },
        None => secret.as_bytes().to_vec(),
    };
    let mut signed = format!("{id}.{}.", ts.trim()).into_bytes();
    signed.extend_from_slice(body);
    sigs.split_whitespace().filter_map(|p| p.strip_prefix("v1,")).any(|sig| {
        let Ok(sig) = b64.decode(sig) else { return false };
        let mut m = <Hmac<Sha256> as KeyInit>::new_from_slice(&key).expect("HMAC takes any key length");
        m.update(&signed);
        m.verify_slice(&sig).is_ok()
    })
}

/// Whether the delivery's HTTP basic auth password is `secret` (any user name), compared in constant time.
fn basic_password_ok(secret: &str, headers: &HeaderMap) -> bool {
    use base64::Engine;
    use subtle::ConstantTimeEq;
    let Some(b64) = header(headers, "authorization").and_then(|v| v.strip_prefix("Basic ")) else { return false };
    let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(b64.trim()) else { return false };
    let Some(pass) = raw.iter().position(|b| *b == b':').map(|i| &raw[i + 1..]) else { return false };
    pass.len() == secret.len() && bool::from(pass.ct_eq(secret.as_bytes()))
}

// ---------------------------------------------------------------- Postmark

fn is_postmark(j: &Value) -> bool {
    j.get("RecordType").and_then(Value::as_str).is_some()
        && (j.get("MessageStream").is_some() || j.get("ServerID").is_some())
}

/// Postmark's bounce, spam complaint and delivery webhooks, as `postmark.bounce`, `postmark.spam_complaint` and
/// `postmark.delivery`. The address is never in the event: only its SHA-256 (lower-cased), which the mail plugin
/// compares with the addresses it sends to, and its domain for people reading the channel. `messageKey` is the mail
/// plugin's own key for the email (the event it was about), from the message's metadata.
pub fn postmark_events(channel: &str, body: &[u8]) -> Option<Vec<Event>> {
    use sha2::Digest;
    let j: Value = serde_json::from_slice(body).ok()?;
    let record = j.get("RecordType")?.as_str()?;
    let s = |p: &str| j.get(p).and_then(Value::as_str).map(str::to_string);
    let address = s("Email").or_else(|| s("Recipient")).unwrap_or_default().trim().to_lowercase();
    let domain = address.rsplit_once('@').map(|(_, d)| d.to_string());
    let sha = (!address.is_empty()).then(|| hex::encode(Sha256::digest(address.as_bytes())));
    let key = j.pointer("/Metadata/fleetlayer_key").and_then(Value::as_str).map(str::to_string);
    let (kind, hard, what) = match record {
        "Bounce" => {
            let t = s("Type").unwrap_or_else(|| "Bounce".into());
            // Postmark's permanent kinds: the address won't take mail again.
            let hard = matches!(
                t.as_str(),
                "HardBounce"
                    | "BadEmailAddress"
                    | "ManuallyDeactivated"
                    | "Blocked"
                    | "SpamNotification"
                    | "Unsubscribe"
                    | "AddressChange"
                    | "DMARCPolicy"
            );
            (
                "postmark.bounce",
                hard,
                format!("a {} ({})", if hard { "hard bounce" } else { "soft bounce" }, one_line(&t, 40)),
            )
        }
        "SpamComplaint" => ("postmark.spam_complaint", true, "a spam complaint".to_string()),
        "Delivery" => ("postmark.delivery", false, "a delivery".to_string()),
        _ => return Some(vec![]),
    };
    let at = s("BouncedAt").or_else(|| s("DeliveredAt")).and_then(|t| t.parse::<jiff::Timestamp>().ok());
    let summary = format!(
        "Postmark: {what} for an address at {}{}",
        domain.as_deref().unwrap_or("an unknown domain"),
        key.as_deref().map(|k| format!(", email {k}")).unwrap_or_default()
    );
    Some(vec![Event {
        channel: channel.into(),
        kind: kind.into(),
        subject: domain.clone(),
        at: at.unwrap_or_else(jiff::Timestamp::now),
        dedupe_key: s("ID")
            .map(|id| format!("postmark:{record}:{id}"))
            .or_else(|| j.get("ID").map(|v| format!("postmark:{record}:{v}"))),
        summary,
        body: json!({"record": record, "hard": hard, "type": s("Type"), "addressSha256": sha, "domain": domain,
            "messageKey": key, "tag": s("Tag"), "description": s("Description").map(|d| one_line(&d, 200))}),
    }])
}

// ---------------------------------------------------------------- VisualCI

/// VisualCI's project webhooks: `build.waiting` (a build waits for a review) and `build.completed` (a build concluded,
/// or its state or review changed later), as `visualci.build.waiting` and `visualci.build.completed`. The subject is
/// `<project>@<branch>` (`?subject=` overrides it), like a CI result's; the repeat key is the delivery's ID, which a
/// retry sends again with the same bytes. None when the body isn't VisualCI's.
pub fn visualci_events(
    channel: &str,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
    body: &[u8],
) -> Option<Vec<Event>> {
    let j: Value = serde_json::from_slice(body).ok()?;
    let event = header(headers, "x-visualci-event").or_else(|| j.get("event").and_then(Value::as_str))?;
    let build = j.get("build")?;
    let s = |v: &Value, p: &str| v.get(p).and_then(Value::as_str).map(str::to_string);
    // Capped like CircleCI's workflow names: a sender's text, one line each.
    let project = s(&j, "project").map(|v| one_line(&v, 100));
    let branch = s(build, "branch").map(|v| one_line(&v, 100));
    let number = build.get("number").and_then(Value::as_u64);
    let pr = build.get("pr_number").and_then(Value::as_u64).or_else(|| build.get("queued_pr").and_then(Value::as_u64));
    let url = web_url(s(build, "url").as_deref()).map(str::to_string);
    let conclusion = s(build, "conclusion").map(|v| one_line(&v, 30));
    let review = s(build, "review_state").map(|v| one_line(&v, 30));
    let subject = match (&project, &branch) {
        (Some(p), Some(b)) => Some(format!("{p}@{b}")),
        (Some(p), None) => Some(p.clone()),
        _ => None,
    };
    let what = match number {
        Some(n) => format!("VisualCI build #{n}"),
        None => "A VisualCI build".to_string(),
    };
    let place = subject.clone().unwrap_or_else(|| "a project".into());
    let pr_part = pr.map(|n| format!(" (PR #{n})")).unwrap_or_default();
    let mut summary = match event {
        "build.waiting" => format!("{what} on {place}{pr_part} waits for a review"),
        _ => {
            let mut s = format!("{what} on {place}{pr_part}: {}", conclusion.as_deref().unwrap_or("running"));
            if let Some(r) = &review {
                s.push_str(&format!(", review {r}"));
            }
            s
        }
    };
    if let Some(u) = &url {
        summary.push_str(&format!(" {u}"));
    }
    let mut out = serde_json::Map::new();
    insert_some(&mut out, "project", project.map(Value::from));
    insert_some(&mut out, "build", number.map(Value::from));
    insert_some(&mut out, "name", s(build, "name").map(|n| Value::from(one_line(&n, 100))));
    insert_some(&mut out, "branch", branch.map(Value::from));
    insert_some(&mut out, "commit", s(build, "commit").map(Value::from));
    insert_some(&mut out, "pr", pr.map(Value::from));
    insert_some(&mut out, "mode", s(build, "mode").map(Value::from));
    insert_some(&mut out, "state", s(build, "state").map(Value::from));
    insert_some(&mut out, "conclusion", conclusion.map(Value::from));
    insert_some(&mut out, "reviewState", review.map(Value::from));
    insert_some(&mut out, "url", url.map(Value::from));
    let kind = match event {
        "build.waiting" | "build.completed" => format!("visualci.{event}"),
        _ => "visualci.event".to_string(),
    };
    // When it was queued (it orders a retry), but never in the future nor more than a day back: a sender's clock
    // mustn't make an event sort as the newest or hide it from `events --since`.
    let now = jiff::Timestamp::now();
    let at = s(&j, "at")
        .and_then(|t| t.parse::<jiff::Timestamp>().ok())
        .filter(|t| *t <= now && now.duration_since(*t) < jiff::SignedDuration::from_hours(24))
        .unwrap_or(now);
    Some(vec![Event {
        channel: channel.into(),
        kind,
        subject: query.get("subject").cloned().or(subject),
        at,
        dedupe_key: header(headers, "x-visualci-delivery").map(|d| format!("visualci:delivery:{}", one_line(d, 40))),
        summary,
        body: Value::Object(out),
    }])
}

// ---------------------------------------------------------------- shared helpers

fn one_line(s: &str, max: usize) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= max { one } else { format!("{}…", one.chars().take(max - 1).collect::<String>()) }
}

fn web_url(u: Option<&str>) -> Option<&str> {
    u.filter(|u| u.starts_with("https://") || u.starts_with("http://"))
}

/// Today's date in UTC, `2026-12-01`: a repeat key that lets the same thing through once a day.
fn today() -> String {
    jiff::Timestamp::now().strftime("%Y-%m-%d").to_string()
}

fn insert_some(out: &mut serde_json::Map<String, Value>, k: &str, v: Option<Value>) {
    if let Some(v) = v.filter(|v| !v.is_null()) {
        out.insert(k.into(), v);
    }
}

// ---------------------------------------------------------------- Sentry

/// The legacy webhooks integration's body: the issue's ID, its project, the rules that fired and the event.
fn is_sentry_legacy(j: &Value) -> bool {
    j.get("project_slug").is_some() && j.get("triggering_rules").is_some() && j.get("event").is_some()
}

/// The project slug in a Sentry API URL, `…/api/0/projects/<org>/<slug>/events/…`.
fn slug_from_api_url(url: &str) -> Option<String> {
    let rest = url.split("/projects/").nth(1)?;
    let mut parts = rest.split('/');
    let (_org, slug) = (parts.next()?, parts.next()?);
    (!slug.is_empty()).then(|| slug.to_string())
}

/// A tag's value from a Sentry event's `tags`, a list of `[key, value]` pairs (or `{key, value}` objects).
fn sentry_tag<'a>(event: &'a Value, key: &str) -> Option<&'a str> {
    event.get("tags")?.as_array()?.iter().find_map(|t| match t {
        Value::Array(kv) if kv.first().and_then(Value::as_str) == Some(key) => kv.get(1).and_then(Value::as_str),
        Value::Object(o) if o.get("key").and_then(Value::as_str) == Some(key) => o.get("value").and_then(Value::as_str),
        _ => None,
    })
}

/// Sentry's deliveries: an issue alert (the integration platform's `event_alert`, or the legacy webhooks
/// integration's body), an issue changing (`issue`), and any other resource generically. The subject is the project's
/// slug (`?subject=` overrides it), the summary the issue's title, and the repeat key the issue's ID and the day, so
/// an issue that keeps firing reaches its owner once a day. None when the body isn't JSON.
pub fn sentry_events(
    channel: &str,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
    body: &[u8],
) -> Option<Vec<Event>> {
    let j: Value = serde_json::from_slice(body).ok()?;
    let resource = header(headers, "sentry-hook-resource");
    let s = |v: &Value, p: &str| v.pointer(p).and_then(Value::as_str).map(str::to_string);
    let mut out = serde_json::Map::new();
    let (kind, subject, summary, dedupe) = match resource {
        None | Some("event_alert") => {
            // The integration platform's issue alert carries the event under data.event; the legacy body is the issue
            // with the event beside it.
            let legacy = resource.is_none();
            let event = if legacy { j.get("event")? } else { j.pointer("/data/event")? };
            let issue = if legacy { s(&j, "/id") } else { s(event, "/issue_id") };
            let project = if legacy {
                s(&j, "/project_slug").or_else(|| s(&j, "/project"))
            } else {
                event.get("url").and_then(Value::as_str).and_then(slug_from_api_url).or_else(|| {
                    event.get("project").map(|p| p.as_str().map(str::to_string).unwrap_or_else(|| p.to_string()))
                })
            };
            let title = s(event, "/title")
                .or_else(|| s(&j, "/message").filter(|m| !m.is_empty()))
                .or_else(|| s(event, "/message").filter(|m| !m.is_empty()))
                .unwrap_or_else(|| "an error".into());
            let level = s(event, "/level").or_else(|| s(&j, "/level")).unwrap_or_else(|| "error".into());
            let url = if legacy { s(&j, "/url") } else { s(event, "/web_url") };
            let url = web_url(url.as_deref()).map(str::to_string);
            let rule = if legacy {
                j.pointer("/triggering_rules/0").and_then(Value::as_str).map(str::to_string)
            } else {
                s(&j, "/data/triggered_rule")
            };
            let mut summary =
                format!("Sentry {level} in {}: {}", project.as_deref().unwrap_or("a project"), one_line(&title, 200));
            if let Some(u) = &url {
                summary.push_str(&format!(" {u}"));
            }
            insert_some(&mut out, "project", project.clone().map(Value::from));
            insert_some(&mut out, "issueId", issue.clone().map(Value::from));
            out.insert("title".into(), json!(one_line(&title, 500)));
            out.insert("level".into(), json!(level));
            insert_some(&mut out, "culprit", s(event, "/culprit").or_else(|| s(&j, "/culprit")).map(Value::from));
            insert_some(&mut out, "environment", sentry_tag(event, "environment").map(Value::from));
            insert_some(&mut out, "release", sentry_tag(event, "release").map(Value::from));
            insert_some(&mut out, "platform", s(event, "/platform").map(Value::from));
            insert_some(&mut out, "eventId", s(event, "/event_id").map(Value::from));
            insert_some(&mut out, "rule", rule.map(Value::from));
            insert_some(&mut out, "url", url.map(Value::from));
            let dedupe = issue.map(|i| format!("sentry:{i}:{}", today()));
            ("sentry.alert".to_string(), project, summary, dedupe)
        }
        Some("issue") => {
            let issue = j.pointer("/data/issue")?;
            let action = s(&j, "/action").unwrap_or_else(|| "changed".into());
            let project = s(issue, "/project/slug");
            let title = s(issue, "/title").unwrap_or_else(|| "an issue".into());
            let level = s(issue, "/level");
            let url = web_url(s(issue, "/web_url").or_else(|| s(issue, "/permalink")).as_deref()).map(str::to_string);
            let mut summary = format!("Sentry issue {action} in {}", project.as_deref().unwrap_or("a project"));
            if let Some(l) = &level {
                summary.push_str(&format!(" ({l})"));
            }
            summary.push_str(&format!(": {}", one_line(&title, 200)));
            if let Some(u) = &url {
                summary.push_str(&format!(" {u}"));
            }
            let id = s(issue, "/id");
            insert_some(&mut out, "project", project.clone().map(Value::from));
            insert_some(&mut out, "issueId", id.clone().map(Value::from));
            insert_some(&mut out, "shortId", s(issue, "/shortId").map(Value::from));
            out.insert("action".into(), json!(action));
            out.insert("title".into(), json!(one_line(&title, 500)));
            insert_some(&mut out, "level", level.map(Value::from));
            insert_some(&mut out, "status", s(issue, "/status").map(Value::from));
            insert_some(&mut out, "culprit", s(issue, "/culprit").map(Value::from));
            insert_some(&mut out, "count", issue.get("count").cloned());
            insert_some(&mut out, "url", url.map(Value::from));
            let dedupe = id.map(|i| format!("sentry:issue:{i}:{action}:{}", today()));
            ("sentry.issue".to_string(), project, summary, dedupe)
        }
        Some(other) => {
            // installation, metric_alert, error, comment and the rest: what happened, without the payload.
            let action = s(&j, "/action").unwrap_or_else(|| "sent".into());
            let title = s(&j, "/data/description_title")
                .or_else(|| s(&j, "/data/metric_alert/title"))
                .or_else(|| s(&j, "/data/error/title"));
            let mut summary = format!("Sentry {other} {action}");
            if let Some(t) = &title {
                summary.push_str(&format!(": {}", one_line(t, 200)));
            }
            out.insert("resource".into(), json!(other));
            out.insert("action".into(), json!(action));
            insert_some(&mut out, "title", title.map(Value::from));
            let dedupe = header(headers, "request-id").map(|r| format!("sentry:request:{r}"));
            (format!("sentry.{other}"), None, summary, dedupe)
        }
    };
    Some(vec![Event {
        channel: channel.into(),
        kind,
        subject: query.get("subject").cloned().or(subject),
        at: jiff::Timestamp::now(),
        dedupe_key: dedupe,
        summary,
        body: Value::Object(out),
    }])
}

// ---------------------------------------------------------------- CircleCI

fn is_circleci(j: &Value) -> bool {
    let t = j.get("type").and_then(Value::as_str);
    matches!(t, Some("workflow-completed" | "job-completed" | "ping")) && j.get("webhook").is_some()
}

/// `owner/repo` for a CircleCI project: from a GitHub or Bitbucket slug (`gh/owner/repo`, `github/owner/repo`), else
/// the repository URL's path, else the project's name.
fn circleci_project(j: &Value) -> Option<String> {
    let s = |p: &str| j.pointer(p).and_then(Value::as_str);
    if let Some(slug) = s("/project/slug") {
        let mut parts = slug.splitn(2, '/');
        if let (Some(vcs), Some(rest)) = (parts.next(), parts.next())
            && matches!(vcs, "gh" | "github" | "bb" | "bitbucket")
        {
            return Some(rest.to_string());
        }
    }
    let url =
        s("/pipeline/vcs/origin_repository_url").or_else(|| s("/pipeline/vcs/target_repository_url")).or_else(|| {
            j.pointer("/pipeline/trigger_parameters")?
                .as_object()?
                .values()
                .find_map(|v| v.get("web_url").or_else(|| v.get("repo_url")).and_then(Value::as_str))
        });
    if let Some(u) = url {
        // https://github.com/owner/repo(.git), git@gitlab.com:owner/repo.git
        let path = u.split_once("://").map_or(u, |(_, r)| r);
        let path = path.split_once(['/', ':']).map(|(_, p)| p).unwrap_or_default();
        let path = path.trim_end_matches('/').trim_end_matches(".git");
        if path.contains('/') {
            return Some(path.to_string());
        }
    }
    s("/project/name").map(str::to_string)
}

/// The statuses a CircleCI reader passes on when the endpoint sets no filter of its own: failures, not successes or
/// cancellations.
pub const CIRCLECI_FAILURES: &[&str] = &["failed", "error", "unauthorized", "infrastructure_fail", "timedout"];

/// CircleCI's outbound webhooks: `workflow-completed` and `job-completed`. The subject is `<project>@<branch>` (like
/// GitHub's), the summary `<workflow>[/<job>] <status> on <subject> <sha> "<commit title>" <url>`, the repeat key
/// CircleCI's delivery ID. None when the body isn't JSON.
pub fn circleci_events(
    channel: &str,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
    body: &[u8],
) -> Option<Vec<Event>> {
    let j: Value = serde_json::from_slice(body).ok()?;
    let s = |p: &str| j.pointer(p).and_then(Value::as_str);
    let kind = header(headers, "circleci-event-type").or_else(|| s("/type")).unwrap_or("webhook").to_string();
    let project = circleci_project(&j);
    let branch = s("/pipeline/vcs/branch").or_else(|| s("/pipeline/trigger_parameters/git/branch"));
    let subject = match (&project, branch) {
        (Some(p), Some(b)) => Some(format!("{p}@{b}")),
        (Some(p), None) => Some(p.clone()),
        _ => None,
    };
    if kind == "ping" {
        return Some(vec![Event {
            channel: channel.into(),
            kind: "circleci.ping".into(),
            subject: query.get("subject").cloned().or(subject),
            at: jiff::Timestamp::now(),
            dedupe_key: s("/id").map(|i| format!("circleci:{i}")),
            summary: "CircleCI's webhook ping: the webhook reaches Fleetlayer".into(),
            body: Value::Null,
        }]);
    }
    let job = s("/job/name");
    let status = s("/job/status").or_else(|| s("/workflow/status")).unwrap_or("completed");
    let workflow = s("/workflow/name").unwrap_or("workflow");
    let sha = s("/pipeline/vcs/revision")
        .or_else(|| s("/pipeline/trigger_parameters/git/checkout_sha"))
        .or_else(|| s("/pipeline/trigger_parameters/gitlab/checkout_sha"));
    let commit = s("/pipeline/vcs/commit/subject").or_else(|| {
        j.pointer("/pipeline/trigger_parameters")?
            .as_object()?
            .values()
            .find_map(|v| v.get("commit_title").and_then(Value::as_str))
    });
    let url = match (web_url(s("/workflow/url")), j.pointer("/job/number").and_then(Value::as_i64)) {
        (Some(w), Some(n)) if job.is_some() => Some(format!("{}/jobs/{n}", w.trim_end_matches('/'))),
        (Some(w), _) => Some(w.to_string()),
        _ => None,
    };
    let what = match job {
        Some(jb) => format!("{workflow}/{jb}"),
        None => workflow.to_string(),
    };
    let mut summary = format!("{what} {status}");
    match (&subject, branch) {
        (Some(subj), _) => summary.push_str(&format!(" on {subj}")),
        (None, Some(b)) => summary.push_str(&format!(" on {b}")),
        _ => {}
    }
    if let Some(sha) = sha {
        summary.push_str(&format!(" {}", sha.chars().take(7).collect::<String>()));
    }
    if let Some(c) = commit {
        summary.push_str(&format!(" \"{}\"", one_line(c, 100)));
    }
    if let Some(u) = &url {
        summary.push_str(&format!(" {u}"));
    }
    let mut out = serde_json::Map::new();
    out.insert("event".into(), json!(kind));
    insert_some(&mut out, "project", project.map(Value::from));
    insert_some(&mut out, "branch", branch.map(Value::from));
    insert_some(&mut out, "sha", sha.map(Value::from));
    insert_some(&mut out, "commit", commit.map(|c| Value::from(one_line(c, 100))));
    out.insert("workflow".into(), json!(workflow));
    insert_some(&mut out, "workflowId", s("/workflow/id").map(Value::from));
    insert_some(&mut out, "job", job.map(Value::from));
    out.insert("status".into(), json!(status));
    insert_some(&mut out, "pipeline", j.pointer("/pipeline/number").cloned());
    // A setup workflow and the workflows it continues into share their pipeline (sc-10612).
    insert_some(&mut out, "pipelineId", s("/pipeline/id").map(Value::from));
    // When the workflow was made and when it stopped: a workflow made after another of its pipeline stopped was
    // continued from it (sc-13503).
    insert_some(&mut out, "workflowCreatedAt", s("/workflow/created_at").map(Value::from));
    insert_some(&mut out, "workflowStoppedAt", s("/workflow/stopped_at").map(Value::from));
    insert_some(&mut out, "url", url.map(Value::from));
    Some(vec![Event {
        channel: channel.into(),
        kind: format!("circleci.{kind}"),
        subject: query.get("subject").cloned().or(subject),
        at: jiff::Timestamp::now(),
        dedupe_key: s("/id").map(|i| format!("circleci:{i}")),
        summary,
        body: Value::Object(out),
    }])
}

/// Whether a CircleCI event is one the reader passes on by default: a workflow's result (success too: the agent that
/// pushed waits for it), a job's failure, or a ping.
pub fn circleci_default_keep(e: &Event) -> bool {
    e.kind == "circleci.ping"
        || e.kind == "circleci.workflow-completed"
        || e.body.get("status").and_then(Value::as_str).is_some_and(|s| CIRCLECI_FAILURES.contains(&s))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        let path = format!("{}/src/fixtures/webhooks/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, v.parse().unwrap());
        }
        h
    }

    fn sign(secret: &str, body: &[u8]) -> String {
        hex::encode(hmac_sha256(secret, body).finalize().into_bytes())
    }

    #[test]
    fn a_sentry_issue_alert_names_its_project_issue_and_rule() {
        let body = fixture("sentry-event-alert.json");
        let h = headers(&[("sentry-hook-resource", "event_alert")]);
        assert_eq!(Reader::detect(&h, &HashMap::new(), &body), Reader::Sentry);
        let e = sentry_events("errors", &h, &HashMap::new(), &body).unwrap();
        assert_eq!(e.len(), 1);
        let e = &e[0];
        assert_eq!(e.kind, "sentry.alert");
        assert_eq!(e.subject.as_deref(), Some("front-end"), "the slug from the event's API URL");
        assert_eq!(
            e.summary,
            "Sentry error in front-end: ReferenceError: heck is not defined \
             https://sentry.io/organizations/example-org/issues/1117540176/events/e4874d664c3540c1a32eab185f12c5ab/"
        );
        assert_eq!(e.dedupe_key.as_deref(), Some(format!("sentry:1117540176:{}", today()).as_str()));
        assert_eq!(e.body["rule"], "Very Important Alert!");
        assert_eq!(e.body["environment"], "production");
        assert!(
            e.body.get("exception").is_none() && e.body.get("request").is_none(),
            "no stack or request: {}",
            e.body
        );
        let q = HashMap::from([("subject".to_string(), "talira".to_string())]);
        assert_eq!(sentry_events("errors", &h, &q, &body).unwrap()[0].subject.as_deref(), Some("talira"));
    }

    #[test]
    fn sentrys_legacy_webhook_body_is_known_by_its_shape() {
        let body = fixture("sentry-legacy.json");
        let h = HeaderMap::new();
        assert_eq!(Reader::detect(&h, &HashMap::new(), &body), Reader::Sentry);
        let e = &sentry_events("errors", &h, &HashMap::new(), &body).unwrap()[0];
        assert_eq!(e.kind, "sentry.alert");
        assert_eq!(e.subject.as_deref(), Some("api"));
        assert_eq!(
            e.summary,
            "Sentry error in api: ZeroDivisionError: division by zero \
             https://example-org.sentry.io/issues/4521/?referrer=webhooks_plugin"
        );
        assert_eq!(e.dedupe_key.as_deref(), Some(format!("sentry:4521:{}", today()).as_str()));
        assert_eq!(e.body["rule"], "Send a notification for new issues");
        assert_eq!(e.body["culprit"], "app.views.divide");
    }

    #[test]
    fn a_sentry_issue_change_says_what_happened() {
        let body = fixture("sentry-issue.json");
        let h = headers(&[("sentry-hook-resource", "issue")]);
        let e = &sentry_events("errors", &h, &HashMap::new(), &body).unwrap()[0];
        assert_eq!(e.kind, "sentry.issue");
        assert_eq!(e.subject.as_deref(), Some("python"));
        assert_eq!(
            e.summary,
            "Sentry issue created in python (fatal): Error generated by a worker https://example-org.sentry.io/issues/1234567890/"
        );
        assert_eq!(e.body["shortId"], "PYTHON-Y");
        let other = br#"{"action":"created","data":{"installation":{"uuid":"x"}}}"#;
        let h = headers(&[("sentry-hook-resource", "installation"), ("request-id", "r1")]);
        let e = &sentry_events("errors", &h, &HashMap::new(), other).unwrap()[0];
        assert_eq!((e.kind.as_str(), e.summary.as_str()), ("sentry.installation", "Sentry installation created"));
        assert_eq!(e.dedupe_key.as_deref(), Some("sentry:request:r1"));
    }

    #[test]
    fn a_circleci_workflow_names_its_project_branch_and_commit() {
        let body = fixture("circleci-workflow-completed.json");
        let h = headers(&[("circleci-event-type", "workflow-completed")]);
        assert_eq!(Reader::detect(&h, &HashMap::new(), &body), Reader::Circleci);
        assert_eq!(Reader::detect(&HeaderMap::new(), &HashMap::new(), &body), Reader::Circleci, "or by its body");
        let e = &circleci_events("ci", &h, &HashMap::new(), &body).unwrap()[0];
        assert_eq!(e.kind, "circleci.workflow-completed");
        assert_eq!(e.subject.as_deref(), Some("example-org/app@main"));
        assert_eq!(
            e.summary,
            "nightly failed on example-org/app@main 1dc6aa6 \"Description of change\" \
             https://app.circleci.com/pipelines/github/example-org/app/130/workflows/fda08377-fe7e-46b1-8992-3a7aaecac9c3"
        );
        assert_eq!(e.dedupe_key.as_deref(), Some("circleci:3888f21b-eaa7-38e3-8f3d-75a63bba8895"));
        assert!(circleci_default_keep(e));
        // A revision that isn't hex (anyone with an unsigned endpoint's URL can send one) is cut by characters.
        let mut odd: Value = serde_json::from_slice(&body).unwrap();
        odd["pipeline"]["vcs"]["revision"] = json!("ééééééééé");
        let e = &circleci_events("ci", &h, &HashMap::new(), odd.to_string().as_bytes()).unwrap()[0];
        assert!(e.summary.contains(" ééééééé \""), "{}", e.summary);
        assert!(e.body.get("author").is_none() && !e.body.to_string().contains("example.com"), "{}", e.body);
    }

    #[test]
    fn a_circleci_job_on_a_github_app_project_uses_the_repository_url() {
        let body = fixture("circleci-job-completed-app.json");
        let h = headers(&[("circleci-event-type", "job-completed")]);
        let e = &circleci_events("ci", &h, &HashMap::new(), &body).unwrap()[0];
        assert_eq!(e.subject.as_deref(), Some("example-org/hello-world@main"));
        assert!(
            e.summary.starts_with("build/flake_digest success on example-org/hello-world@main 850a151 \"Update README.md\" https://app.circleci.com/"),
            "{}",
            e.summary
        );
        assert!(e.summary.ends_with("/jobs/7"), "{}", e.summary);
        assert!(!circleci_default_keep(e), "a success isn't passed on by default");
    }

    #[test]
    fn signatures_of_every_sender_that_signs() {
        // CircleCI's documented example: secret "secret", body "foo".
        let h =
            headers(&[("circleci-signature", "v1=773ba44693c7553d6ee20f61ea5d2757a9a4f4a44d2841ae4e95b52e4cd62db4")]);
        assert!(signature_ok("secret", None, &h, b"foo"));
        assert!(signature_ok("secret", Some(Reader::Circleci), &h, b"foo"));
        assert!(!signature_ok("secret", Some(Reader::Sentry), &h, b"foo"), "a pinned reader takes only its header");
        assert!(!signature_ok("secret", None, &h, b"food"));
        let h = headers(&[(
            "circleci-signature",
            "v2=abc,v1=773ba44693c7553d6ee20f61ea5d2757a9a4f4a44d2841ae4e95b52e4cd62db4",
        )]);
        assert!(signature_ok("secret", None, &h, b"foo"), "v1 among others");
        let h = headers(&[(
            "circleci-signature",
            "v1=0000000000000000000000000000000000000000000000000000000000000000,v1=773ba44693c7553d6ee20f61ea5d2757a9a4f4a44d2841ae4e95b52e4cd62db4",
        )]);
        assert!(signature_ok("secret", None, &h, b"foo"), "any v1 that verifies, as while a secret is rotated");
        let h =
            headers(&[("circleci-signature", "v2=773ba44693c7553d6ee20f61ea5d2757a9a4f4a44d2841ae4e95b52e4cd62db4")]);
        assert!(!signature_ok("secret", None, &h, b"foo"), "only v1 is read");
        // CircleCI's table: "hello world" under "secret"
        assert_eq!(sign("secret", b"hello world"), "734cc62f32841568f45715aeb9f4d7891324e6d948e4c6c60c0621cdac48623a");

        let body = fixture("sentry-event-alert.json");
        let h = headers(&[("sentry-hook-signature", &sign("client-secret", &body))]);
        assert!(signature_ok("client-secret", Some(Reader::Sentry), &h, &body));
        assert!(!signature_ok("another", None, &h, &body));
        // GitHub's documented example
        let h = headers(&[(
            "x-hub-signature-256",
            "sha256=757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17",
        )]);
        assert!(signature_ok("It's a Secret to Everybody", None, &h, b"Hello, World!"));
        assert!(!signature_ok("It's a Secret to Everybody", Some(Reader::Generic), &h, b"Hello, World!"));
        assert!(!signature_ok("x", None, &HeaderMap::new(), b"anything"), "unsigned is refused");
        assert!(!signature_ok("secret", None, &headers(&[("sentry-hook-signature", "zz")]), b"foo"));
    }

    /// Standard Webhooks (standardwebhooks.com), the spec's own example: a generic sender that signs.
    #[test]
    fn a_standard_webhooks_signature_verifies_within_five_minutes() {
        // The spec's public example key, split so secret scanners don't take it for a real one
        let secret = &format!("whsec{}", "_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw");
        let body = br#"{"test": 2432232314}"#;
        let with = |sig: &str| {
            headers(&[
                ("webhook-id", "msg_p5jXN8AQM9LWM0D4loKWxJek"),
                ("webhook-timestamp", "1614265330"),
                ("webhook-signature", sig),
            ])
        };
        let good = "v1,g0hM9SsE+OTPJTGt/tmIKtSyZlE3uFJELVlNIOLJ1OE=";
        let t = 1614265330;
        assert!(standard_webhook_ok(secret, &with(good), body, t));
        assert!(standard_webhook_ok(secret, &with(good), body, t + 300), "five minutes late");
        assert!(!standard_webhook_ok(secret, &with(good), body, t + 301), "a replay past five minutes");
        assert!(!standard_webhook_ok(secret, &with(good), body, t - 301), "from the future");
        let mut far = with(good);
        far.insert("webhook-timestamp", i64::MIN.to_string().parse().unwrap());
        assert!(!standard_webhook_ok(secret, &far, body, t), "the earliest time there is");
        assert!(standard_webhook_ok(secret, &with(&format!("v1,AAAA {good}")), body, t), "any v1 that verifies");
        assert!(!standard_webhook_ok(secret, &with(&good.replace("v1,", "v2,")), body, t), "only v1");
        assert!(!standard_webhook_ok(secret, &with(good), br#"{"test": 1}"#, t), "another body");
        assert!(!standard_webhook_ok("whsec_AAAA", &with(good), body, t), "another secret");
        let mut no_id = with(good);
        no_id.remove("webhook-id");
        assert!(!standard_webhook_ok(secret, &no_id, body, t));
        // Through signature_ok, against the clock: a fresh one, pinned to generic or not, and never for another reader.
        let now = unix_now();
        let sig = {
            use base64::Engine;
            let b64 = base64::engine::general_purpose::STANDARD;
            let mut m = <Hmac<Sha256> as KeyInit>::new_from_slice(b"plain secret").unwrap();
            m.update(format!("msg_1.{now}.").as_bytes());
            m.update(body);
            format!("v1,{}", b64.encode(m.finalize().into_bytes()))
        };
        let h =
            headers(&[("webhook-id", "msg_1"), ("webhook-timestamp", &now.to_string()), ("webhook-signature", &sig)]);
        assert!(signature_ok("plain secret", None, &h, body));
        assert!(signature_ok("plain secret", Some(Reader::Generic), &h, body));
        assert!(!signature_ok("plain secret", Some(Reader::Github), &h, body));
        assert!(Reader::Generic.signs() && !Reader::Alertmanager.signs());
    }

    /// Postmark's bounces: read without the address (only its hash and domain), with the mail plugin's key; a hard
    /// bounce and a complaint are "hard"; basic auth with the endpoint's secret stands in for a signature.
    #[test]
    fn postmark_bounces_are_read_without_the_address() {
        let body = json!({"RecordType": "Bounce", "ID": 4323372036854775807u64, "Type": "HardBounce",
            "MessageStream": "outbound", "Email": "Sam@Example.com", "BouncedAt": "2026-12-03T09:12:00Z",
            "Description": "The server was unable to deliver your message", "Metadata": {"fleetlayer_key": "41-approver.activated"},
            "Tag": "approver.activated"}).to_string();
        assert_eq!(Reader::detect(&HeaderMap::new(), &HashMap::new(), body.as_bytes()), Reader::Postmark);
        let e = postmark_events("mail-bounces", body.as_bytes()).unwrap().remove(0);
        assert_eq!(e.kind, "postmark.bounce");
        assert_eq!(e.body["hard"], true);
        assert_eq!(e.body["messageKey"], "41-approver.activated");
        use sha2::Digest;
        assert_eq!(e.body["addressSha256"], hex::encode(Sha256::digest(b"sam@example.com")));
        let all = serde_json::to_string(&e).unwrap().to_lowercase();
        assert!(!all.contains("sam@"), "no address: {all}");
        let soft = json!({"RecordType": "Bounce", "Type": "SoftBounce", "MessageStream": "outbound", "Email": "a@b.c"});
        assert_eq!(postmark_events("c", soft.to_string().as_bytes()).unwrap()[0].body["hard"], false);
        let spam = json!({"RecordType": "SpamComplaint", "MessageStream": "outbound", "Email": "a@b.c"});
        assert_eq!(postmark_events("c", spam.to_string().as_bytes()).unwrap()[0].kind, "postmark.spam_complaint");
        use base64::Engine;
        let mut h = HeaderMap::new();
        let auth = base64::engine::general_purpose::STANDARD.encode("postmark:s3cret");
        h.insert("authorization", format!("Basic {auth}").parse().unwrap());
        assert!(signature_ok("s3cret", Some(Reader::Postmark), &h, b"{}"));
        assert!(!signature_ok("other", Some(Reader::Postmark), &h, b"{}"));
        assert!(!signature_ok("s3cret", Some(Reader::Postmark), &HeaderMap::new(), b"{}"), "no auth, no delivery");
        assert!(!signature_ok("s3cret", Some(Reader::Github), &h, b"{}"), "basic auth is Postmark's alone");
    }

    const VISUALCI_WAITING: &str = r#"{"event":"build.waiting","at":"2026-12-08T23:40:12.345678Z","project":"acme/web","build":{"number":3600,"name":"journeys","branch":"gallery","commit":"69fb57fa","pr_number":554,"queued_pr":null,"mode":"ci","state":"completed","conclusion":"changes","review_state":"pending","url":"https://app.visualci.com/acme/web/builds/3600"}}"#;

    #[test]
    fn a_visualci_delivery_is_read_by_its_headers_and_verified_by_its_signature() {
        let body = VISUALCI_WAITING.as_bytes();
        let sig = format!("sha256={}", sign("vci-secret", body));
        let h = headers(&[
            ("x-visualci-event", "build.waiting"),
            ("x-visualci-delivery", "42"),
            ("x-visualci-signature-256", &sig),
        ]);
        assert_eq!(Reader::detect(&h, &HashMap::new(), body), Reader::Visualci);
        assert!(signature_ok("vci-secret", Some(Reader::Visualci), &h, body));
        assert!(signature_ok("vci-secret", None, &h, body));
        assert!(!signature_ok("other", Some(Reader::Visualci), &h, body), "a wrong secret is refused");
        assert!(!signature_ok("vci-secret", Some(Reader::Visualci), &h, b"{}"), "a changed body is refused");
        let unsigned = headers(&[("x-visualci-event", "build.waiting")]);
        assert!(!signature_ok("vci-secret", Some(Reader::Visualci), &unsigned, body), "no signature is refused");
        let bare = headers(&[("x-visualci-signature-256", &sign("vci-secret", body))]);
        assert!(!signature_ok("vci-secret", Some(Reader::Visualci), &bare, body), "it needs the sha256= prefix");
        assert!(!signature_ok("vci-secret", Some(Reader::Github), &h, body), "pinned to another reader, it's refused");
        assert!(Reader::Visualci.signs());
        assert_eq!(Reader::parse("visualci"), Some(Reader::Visualci));
    }

    #[test]
    fn a_visualci_build_waiting_becomes_an_event_about_its_project_and_branch() {
        let h = headers(&[("x-visualci-event", "build.waiting"), ("x-visualci-delivery", "42")]);
        let e = &visualci_events("ci", &h, &HashMap::new(), VISUALCI_WAITING.as_bytes()).unwrap()[0];
        assert_eq!(e.kind, "visualci.build.waiting");
        assert_eq!(e.subject.as_deref(), Some("acme/web@gallery"));
        assert_eq!(e.dedupe_key.as_deref(), Some("visualci:delivery:42"), "a retry repeats the delivery's ID");
        assert_eq!(
            e.summary,
            "VisualCI build #3600 on acme/web@gallery (PR #554) waits for a review https://app.visualci.com/acme/web/builds/3600"
        );
        assert_eq!(e.body["pr"], 554);
        assert_eq!(e.body["reviewState"], "pending");
        assert!(e.at <= jiff::Timestamp::now(), "a time in the future or over a day old becomes now");
    }

    #[test]
    fn a_visualci_build_completed_in_the_merge_queue_names_its_queued_pr_and_review() {
        let body = br#"{"event":"build.completed","at":"2026-12-08T23:52:01.002Z","project":"acme/web","build":{"number":3601,"branch":"gh-readonly-queue/main/pr-541-8fd2b330","pr_number":null,"queued_pr":541,"conclusion":"changes","review_state":"approved","url":"https://app.visualci.com/acme/web/builds/3601"}}"#;
        let h = headers(&[("x-visualci-event", "build.completed")]);
        let q = HashMap::from([("subject".to_string(), "visualci".to_string())]);
        let e = &visualci_events("ci", &h, &q, body).unwrap()[0];
        assert_eq!(e.kind, "visualci.build.completed");
        assert_eq!(e.subject.as_deref(), Some("visualci"), "?subject= overrides the subject");
        assert!(e.summary.contains("(PR #541): changes, review approved"), "{}", e.summary);
        assert_eq!(e.dedupe_key, None);
        assert!(visualci_events("ci", &h, &q, b"not json").is_none());
    }
}
