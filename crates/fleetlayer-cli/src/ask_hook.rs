//! `fleetlayer ask hook`: Claude Code's `PreToolUse` hook on `AskUserQuestion` (the claude-code plugin's `ask: true`,
//! sc-10149). Where this node's questions plugin serves the session, it refuses the question, telling the agent to ask
//! it with `fleetlayer ask` (the same questions, already written as the form) and carry on, and says when the person is
//! away or asleep. Anywhere else, and whenever something fails, it prints nothing, so the question goes ahead as usual.

use std::io::Read;
use std::path::Path;

use serde_json::{Value, json};

/// A form longer than this isn't spelt out in the reason; the agent writes it from the skill.
const FORM_IN_REASON: usize = 4000;

pub async fn run(socket: &Path) -> anyhow::Result<()> {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;
    let hook: Value = serde_json::from_str(&input).unwrap_or_default();
    if hook["tool_name"] != "AskUserQuestion" {
        return Ok(());
    }
    if let Some(id) = hook["session_id"].as_str().filter(|s| !s.is_empty()) {
        let _ = crate::HOOK_SESSION.set(id.to_string());
    }
    // No questions plugin for this session (or no node): the question goes ahead.
    // Within a few seconds (Claude Code waits for the hook, up to its 15-second timeout), or the question goes ahead.
    let own = tokio::time::timeout(std::time::Duration::from_secs(4), crate::ask::own_tools(socket)).await;
    let Ok(Ok((_, presence))) = own else { return Ok(()) };
    let away = match presence {
        Some(p) => away_line(socket, &p).await,
        None => None,
    };
    let reason = reason(&form_of(&hook["tool_input"]), away.as_deref());
    let out = json!({"hookSpecificOutput": {
        "hookEventName": "PreToolUse",
        "permissionDecision": "deny",
        "permissionDecisionReason": reason,
    }});
    println!("{out}");
    Ok(())
}

/// The person's presence line when they're away or asleep (one person on the presence authority), else None.
async fn away_line(socket: &Path, tool: &(String, String)) -> Option<String> {
    let call = crate::lease::call_tool(socket, tool, "fleetlayer ask hook", "get", json!({}));
    let v = tokio::time::timeout(std::time::Duration::from_secs(3), call).await.ok()?.ok()?;
    match v["people"].as_array()?.as_slice() {
        [p] if matches!(p["state"].as_str(), Some("away" | "asleep")) => p["line"].as_str().map(str::to_string),
        _ => None,
    }
}

/// `AskUserQuestion`'s questions as `fleetlayer ask --form` takes them.
pub fn form_of(input: &Value) -> Value {
    let questions: Vec<Value> = input["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|q| {
            let options: Vec<Value> = q["options"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|o| {
                    let mut opt = json!({"label": o["label"]});
                    for k in ["description", "preview"] {
                        if let Some(d) = o[k].as_str().filter(|d| !d.is_empty()) {
                            opt[k] = json!(d);
                        }
                    }
                    opt
                })
                .collect();
            let kind = match (options.is_empty(), q["multiSelect"].as_bool() == Some(true)) {
                (true, _) => "text",
                (false, true) => "many",
                (false, false) => "one",
            };
            let mut out = json!({"question": q["question"], "kind": kind, "options": options});
            if let Some(h) = q["header"].as_str().filter(|h| !h.is_empty()) {
                out["header"] = json!(h);
            }
            out
        })
        .collect();
    json!({"questions": questions})
}

/// What the agent is told instead of its question showing.
pub fn reason(form: &Value, away: Option<&str>) -> String {
    let form = serde_json::to_string_pretty(form).unwrap_or_default();
    let how = if form.len() <= FORM_IN_REASON {
        format!("Ask it this way, the same questions:\n\nfleetlayer ask --form - <<'EOF'\n{form}\nEOF\n\n")
    } else {
        "Ask it this way (the fleetlayer-questions skill has the form: `fleetlayer ask --form -`).\n\n".to_string()
    };
    let mut out = format!(
        "AskUserQuestion is turned off on this fleet: it stops your session until the person answers, and meanwhile \
         you hear no messages or CI results. Ask with `fleetlayer ask` instead: it puts the question on the person's \
         phone and dashboard and returns at once. {how}Then carry on with whatever doesn't depend on the answer. The \
         answer arrives as a message (\"Your question q_N … was answered by …\"). If nothing else can go on, finish \
         your turn and wait: the answer wakes you."
    );
    if let Some(line) = away {
        out.push_str(&format!(
            "\n\n{line}. Your question reaches them when they're back: meanwhile help other agents or move to work that \
             doesn't need them."
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ask_user_questions_become_the_form_fleetlayer_ask_takes() {
        let input = json!({"questions": [
            {"question": "Which region first?", "header": "Region", "multiSelect": false,
             "options": [{"label": "eu", "description": "Frankfurt"}, {"label": "us", "description": ""}]},
            {"question": "Which checks?", "header": "Checks", "multiSelect": true,
             "options": [{"label": "lint"}, {"label": "tests"}]},
        ]});
        let f = form_of(&input);
        assert_eq!(f["questions"][0]["kind"], "one");
        assert_eq!(f["questions"][0]["options"], json!([{"label": "eu", "description": "Frankfurt"}, {"label": "us"}]));
        assert_eq!(f["questions"][1]["kind"], "many");
        assert_eq!(f["questions"][1]["header"], "Checks");
        let r = reason(&f, None);
        assert!(r.contains("fleetlayer ask --form - <<'EOF'") && r.contains("Which region first?"), "{r}");
        assert!(!r.contains("when they're back"));
        let r = reason(&f, Some("alice is asleep since 23:00, until 08:00: night"));
        assert!(
            r.contains("alice is asleep since 23:00, until 08:00: night. Your question reaches them when they're back")
        );
    }
}
