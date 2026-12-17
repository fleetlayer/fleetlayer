//! What model a started session really runs, when it isn't the one its start asked for (sc-13300).

use std::time::Duration;

use crate::Node;

/// What a start's answer says about its model: Codex runs its default in place of a model it doesn't know, without a
/// word, so once the first turn has begun its context is read for the model it took. None for other harnesses, or
/// when no model was asked for or no turn started.
pub async fn check(
    node: &Node,
    harness: &str,
    asked: Option<&str>,
    id: &Option<String>,
    delivered: Option<bool>,
) -> Option<String> {
    let (Some(asked), Some(id), Some(true), "codex") = (asked, id, delivered, harness) else { return None };
    other_model(harness, asked, &model_run(node, id).await?)
}

/// How long a start waits for its first turn to name the model it runs.
const MODEL_WITHIN: Duration = Duration::from_secs(20);

/// The model the session's first turn ran on, from its transcript (Codex's `turn_context`), once it shows.
async fn model_run(node: &Node, id: &str) -> Option<String> {
    let range = fleetlayer_protocol::link::TranscriptRange {
        offset: Some(0),
        max: Some(64 * 1024),
        lines: Some(1),
        types: Some(vec!["turn_context".into()]),
        ..Default::default()
    };
    let deadline = tokio::time::Instant::now() + MODEL_WITHIN;
    loop {
        if let Ok(chunk) = crate::transcripts::read_here(node, id, &range).await {
            use base64::Engine as _;
            let data = base64::engine::general_purpose::STANDARD.decode(chunk.data).unwrap_or_default();
            if let Some(m) = turn_model(&String::from_utf8_lossy(&data)) {
                return Some(m);
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// The model a `turn_context` record names.
fn turn_model(lines: &str) -> Option<String> {
    lines.lines().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok()).find_map(|v| {
        (v["type"] == "turn_context").then(|| v["payload"]["model"].as_str().map(str::to_string)).flatten()
    })
}

/// What a start's answer says when the session runs `ran` though `asked` was asked for; none when they're the same.
pub(crate) fn other_model(harness: &str, asked: &str, ran: &str) -> Option<String> {
    (!asked.eq_ignore_ascii_case(ran)).then(|| {
        let name = if harness == "codex" { "Codex" } else { harness };
        format!("{name} doesn't know the model {asked}, so the session runs its default, {ran}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Codex start whose model Codex didn't know says which it runs (sc-13300); the same model says nothing.
    #[test]
    fn a_start_on_another_model_than_asked_says_which() {
        let rollout = concat!(
            r#"{"type":"session_meta","payload":{"id":"t1","model":"gpt-6.3-astra"}}"#,
            "\n",
            r#"{"type":"turn_context","payload":{"model":"gpt-6.3-astra","effort":"high"}}"#,
            "\n"
        );
        let ran = turn_model(rollout).unwrap();
        assert_eq!(ran, "gpt-6.3-astra");
        assert_eq!(
            other_model("codex", "no-such-model-qa", &ran).as_deref(),
            Some("Codex doesn't know the model no-such-model-qa, so the session runs its default, gpt-6.3-astra")
        );
        assert_eq!(other_model("codex", "GPT-6.3-astra", &ran), None);
        assert_eq!(turn_model(r#"{"type":"session_meta","payload":{"model":"x"}}"#), None, "only a turn's context");
    }
}
