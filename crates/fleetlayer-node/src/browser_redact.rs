//! Credential-shaped text in what a shared tool sends an agent, redacted before it leaves the node (sc-9775). A page
//! in the person's browser can show any token: a Slack app's OAuth page puts its bot token in a text box, so a
//! snapshot or a broad `browser_find` of it would carry the token into the agent's transcript and the model's API.
//! The node replaces each such string in the tool's results with `[REDACTED <kind>]` (`fleetlayer_secrets::shapes`),
//! logs it, and publishes a `browser.secret_redacted` event on the `browser` channel naming the page (not for a long
//! random string alone, the least certain rule, which is only logged). On by default for a shared browser;
//! `redact_tokens:` in the tool's settings turns it off, or on for another tool. It runs on every frame the caller
//! gets, the node's own replies included.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use fleetlayer_protocol::ext::Event;
use fleetlayer_protocol::link as l;
use fleetlayer_secrets::shapes;
use jiff::Timestamp;
use regex::Regex;
use serde_json::{Value, json};

use crate::Node;

/// The channel the event goes on. Not `secrets`, which only the control plane publishes on.
pub const CHANNEL: &str = "browser";

/// What one line had redacted: the kinds, and the page it came from when the result names one.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Redacted {
    pub kinds: Vec<&'static str>,
    pub page: Option<String>,
}

/// Playwright MCP's results name the page they're from.
static PAGE_URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Page URL: (\S+)").expect("a valid pattern"));

/// A line from the tool with every credential-shaped string in it redacted, or `None` when there was nothing to
/// redact. A JSON line is redacted string by string and written again, so it stays valid JSON; binary content (an
/// image's or a resource's base64 `data` or `blob`) is left as it is.
pub fn redact_line(line: &str) -> Option<(String, Redacted)> {
    let mut found = Redacted::default();
    let out = match serde_json::from_str::<Value>(line) {
        Ok(mut v) => {
            match v.as_object_mut() {
                // A JSON-RPC message: only what it carries, never its ID or method, which the caller matches on.
                Some(o) if o.contains_key("jsonrpc") => {
                    for (k, v) in o.iter_mut() {
                        if matches!(k.as_str(), "result" | "params" | "error") {
                            walk(v, &mut found);
                        }
                    }
                }
                _ => walk(&mut v, &mut found),
            }
            if found.kinds.is_empty() {
                return None;
            }
            v.to_string()
        }
        Err(_) => {
            let (out, kinds) = shapes::redact(line);
            if kinds.is_empty() {
                return None;
            }
            found.kinds = kinds;
            out.into_owned()
        }
    };
    Some((out, found))
}

fn walk(v: &mut Value, found: &mut Redacted) {
    match v {
        Value::String(s) => {
            let (out, kinds) = shapes::redact(s);
            if !kinds.is_empty() {
                *s = out.into_owned();
                for k in kinds {
                    if !found.kinds.contains(&k) {
                        found.kinds.push(k);
                    }
                }
            }
            if found.page.is_none()
                && let Some(c) = PAGE_URL.captures(s)
            {
                found.page = Some(page_name(&c[1]));
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|v| walk(v, found)),
        Value::Object(o) => {
            // An image's or audio's `data` and a resource's `blob`: base64 bytes, not text.
            let media = matches!(o.get("type").and_then(Value::as_str), Some("image" | "audio"));
            let resource = o.contains_key("uri") && o.contains_key("mimeType");
            for (k, v) in o.iter_mut() {
                if media && k == "data" || resource && k == "blob" {
                    continue;
                }
                walk(v, found);
            }
        }
        _ => {}
    }
}

/// A page's address cut to its scheme, host and first path segment, since the rest (a reset link's token, a webhook's
/// secret, a share link) can carry tokens of its own: at most 200 characters.
fn page_name(url: &str) -> String {
    let base = url.split(['?', '#']).next().unwrap_or(url);
    let (scheme, rest) = base.split_once("://").unwrap_or(("", base));
    let mut parts = rest.splitn(3, '/');
    let host = parts.next().unwrap_or("");
    // A password written into the link.
    let host = host.rsplit('@').next().unwrap_or(host);
    // A first segment that is itself a token (a share link).
    let first = parts.next().map(|f| if shapes::redact(f).1.is_empty() { f } else { "…" });
    let name = match (first, parts.next()) {
        (Some(first), Some(_)) => format!("{host}/{first}/…"),
        (Some(first), None) => format!("{host}/{first}"),
        _ => host.to_string(),
    };
    let name = if scheme.is_empty() { name } else { format!("{scheme}://{name}") };
    name.chars().take(200).collect()
}

/// How often the same tool, caller and page raise the event again: every snapshot of a page repeats its token.
const QUIET: Duration = Duration::from_secs(600);
static LAST: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(Default::default);

/// Log a redaction, and publish the event unless it was only a long random string, or the same tool, caller and page
/// raised one in the last ten minutes.
pub fn report(node: &Arc<Node>, tool: &str, caller: &str, r: &Redacted) {
    let page = r.page.clone().unwrap_or_else(|| "a page".into());
    let kinds = r.kinds.join(", ");
    tracing::warn!(tool = %tool, caller = %caller, page = %page, kinds = %kinds, "redacted credential-shaped text from a tool's result");
    if r.kinds.iter().all(|k| *k == shapes::RANDOM) {
        return;
    }
    let key = format!("{tool}\n{caller}\n{page}");
    {
        let Ok(mut last) = LAST.lock() else { return };
        let now = Instant::now();
        last.retain(|_, at| now.duration_since(*at) < QUIET);
        if last.contains_key(&key) {
            return;
        }
        last.insert(key, now);
    }
    let event = Event {
        channel: CHANNEL.into(),
        kind: "browser.secret_redacted".into(),
        subject: Some(format!("tool:{tool}@{}", node.name)),
        at: Timestamp::now(),
        // Per quiet window: the control plane keeps a key forever, so one without the time would allow one event per
        // page ever.
        dedupe_key: Some(format!(
            "browser.secret_redacted:{}:{}:{tool}:{caller}:{page}",
            node.name,
            Timestamp::now().as_second() / QUIET.as_secs() as i64
        )),
        summary: format!(
            "{} redacted credential-shaped text ({kinds}) from what {tool} showed {caller} on {page}. It didn't reach the agent.",
            node.name
        ),
        body: json!({"node": node.name, "tool": tool, "caller": caller, "page": r.page, "kinds": r.kinds}),
    };
    let node = node.clone();
    tokio::spawn(async move {
        if let Some(peer) = node.link.peer().await
            && let Err(e) = peer.request_within::<_, Value>(l::method::PUBLISH, &event, Duration::from_secs(15)).await
        {
            tracing::warn!("publishing the browser.secret_redacted event: {e}");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snapshot_with_a_token_comes_back_as_valid_json_without_it() {
        let token = format!("xoxb-{}-{}-{}", "1234567890", "0987654321", "AbCdEfGhIjKlMnOpQrStUvWx");
        let text = format!(
            "### Page\n- Page URL: https://api.slack.com/apps/A01/oauth?tab=1\n### Snapshot\n- textbox \"Workspace token field\": {token}\n"
        );
        let line =
            json!({"jsonrpc": "2.0", "id": 7, "result": {"content": [{"type": "text", "text": text}]}}).to_string();
        let (out, r) = redact_line(&line).expect("redacted");
        assert!(!out.contains("xoxb-"), "{out}");
        let v: Value = serde_json::from_str(&out).unwrap();
        assert!(
            v["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("\"Workspace token field\": [REDACTED Slack token]")
        );
        assert_eq!(r, Redacted { kinds: vec!["Slack token"], page: Some("https://api.slack.com/apps/…".into()) });
    }

    #[test]
    fn images_pass_and_clean_lines_are_left_alone() {
        let data = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
        let line = json!({"id": 1, "result": {"content": [{"type": "image", "mimeType": "image/png", "data": data}]}})
            .to_string();
        assert_eq!(redact_line(&line), None);
        let line = json!({"id": 2, "result": {"content": [{"type": "text", "text": "- button \"Save\" [ref=e3]"}]}})
            .to_string();
        assert_eq!(redact_line(&line), None);
    }

    #[test]
    fn a_callers_id_and_method_are_never_rewritten() {
        let id = "Zx9Qw3Er7Ty1Ui5Op2As6Df0Gh4Jk8LzXcVbNm1Q2W3";
        let line =
            json!({"jsonrpc": "2.0", "id": id, "result": {"content": [{"type": "text", "text": format!("x {id}")}]}})
                .to_string();
        let (out, _) = redact_line(&line).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["id"], id);
        assert_eq!(v["result"]["content"][0]["text"], "x [REDACTED long random string]");
    }

    #[test]
    fn a_page_is_named_without_what_could_carry_a_token() {
        assert_eq!(
            page_name("https://hooks.example.com/services/T0/B0/secret?x=1"),
            "https://hooks.example.com/services/…"
        );
        assert_eq!(page_name("https://u:p@example.com/reset#t"), "https://example.com/reset");
        assert_eq!(page_name("https://example.com"), "https://example.com");
        assert_eq!(
            page_name("https://share.example.com/Zx9Qw3Er7Ty1Ui5Op2As6Df0Gh4Jk8LzXcVbNm1Q2W3"),
            "https://share.example.com/…"
        );
    }

    #[test]
    fn a_line_that_isnt_json_is_redacted_as_text() {
        let (out, r) = redact_line(&format!("ghp_{}", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8")).unwrap();
        assert_eq!(out, "[REDACTED GitHub token]");
        assert_eq!(r.kinds, vec!["GitHub token"]);
    }
}
