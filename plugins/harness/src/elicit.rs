//! Codex's MCP elicitations (`mcpServer/elicitation/request`) as prompts the person can answer from anywhere, and their
//! answers as the daemon's response (`{action, content, _meta}`).
//!
//! Three kinds are answered here:
//! - **A tool's approval:** Codex asks before an MCP tool runs. It's a form with no fields whose `_meta` says
//!   `codex_approval_kind: mcp_tool_call`. It's shown like any tool's permission prompt: Allow, then the ways of
//!   remembering it that Codex offers (`_meta.persist`), then Deny.
//! - **A server's form:** each field is a question. A list of values gives options, yes or no gives Yes and No, and
//!   text or a number takes typed text. A form with no fields is a plain Accept or Decline.
//! - **A link to open:** the link, then Done or Decline.
//!
//! Anything else (a device check that needs Codex's own client, a field type a form can't show) still says to answer
//! it in Codex, with no options.

use fleetlayer_protocol::ext::{self, PromptKind, PromptOption, PromptQuestion, PromptTool};
use serde_json::{Map, Value, json};

/// What an elicitation shows as.
pub struct Shown {
    pub kind: PromptKind,
    pub tool: Option<PromptTool>,
    pub questions: Vec<PromptQuestion>,
    pub options: Vec<PromptOption>,
}

fn opts(labels: &[&str]) -> Vec<PromptOption> {
    labels
        .iter()
        .enumerate()
        .map(|(i, l)| PromptOption { n: i as u32 + 1, label: (*l).into(), description: None, preview: None })
        .collect()
}

fn question(header: &str, text: String, options: Vec<PromptOption>, multi: bool, other: Option<u32>) -> PromptQuestion {
    PromptQuestion { header: header.into(), question: text, multi_select: multi, options, other }
}

/// A tool approval's choices: what the person picks, and what Codex is told (`None`: declined).
fn approval_choices(params: &Value) -> Vec<(&'static str, Option<Option<&'static str>>)> {
    let persist = &params["_meta"]["persist"];
    let offers = |p: &str| persist.as_str() == Some(p) || persist.as_array().is_some_and(|a| a.iter().any(|v| v == p));
    let mut c = vec![("Allow", Some(None))];
    if offers("session") {
        c.push(("Allow for this session", Some(Some("session"))));
    }
    if offers("always") {
        c.push(("Always allow", Some(Some("always"))));
    }
    c.push(("Deny", None));
    c
}

fn is_approval(params: &Value) -> bool {
    params["mode"] == "form" && params["_meta"]["codex_approval_kind"] == "mcp_tool_call"
}

/// One field of a form.
enum Field {
    /// Options, each with the value Codex is sent for it.
    Choice {
        values: Vec<(Value, String)>,
        multi: bool,
    },
    Bool,
    /// Typed text, sent as text or, for `number` and `integer`, as a number.
    Text(String),
}

struct Named {
    key: String,
    label: String,
    description: Option<String>,
    field: Field,
}

/// The form's fields in its schema's order, or `None` when one can't be shown here.
fn fields(schema: &Value) -> Option<Vec<Named>> {
    if !schema.is_object() || schema.get("type").is_some_and(|t| t != "object") {
        return None;
    }
    let mut out = vec![];
    for (key, f) in schema["properties"].as_object().into_iter().flatten() {
        let label = f["title"].as_str().filter(|t| !t.is_empty()).unwrap_or(key).to_string();
        let description = f["description"].as_str().filter(|d| !d.is_empty()).map(str::to_string);
        let field = field(f)?;
        out.push(Named { key: key.clone(), label, description, field });
    }
    Some(out)
}

fn choices(f: &Value) -> Option<Vec<(Value, String)>> {
    if let Some(values) = f["enum"].as_array() {
        let names = f["enumNames"].as_array();
        return Some(
            values
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    let name = names.and_then(|n| n.get(i)).and_then(Value::as_str);
                    let label =
                        name.map(str::to_string).unwrap_or_else(|| v.as_str().map_or(v.to_string(), str::to_string));
                    (v.clone(), label)
                })
                .collect(),
        );
    }
    let titled = f["oneOf"].as_array().or_else(|| f["anyOf"].as_array())?;
    titled
        .iter()
        .map(|o| {
            let v = o.get("const")?.clone();
            let label = o["title"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| v.as_str().map_or(v.to_string(), str::to_string));
            Some((v, label))
        })
        .collect()
}

fn field(f: &Value) -> Option<Field> {
    if let Some(values) = choices(f) {
        return Some(Field::Choice { values, multi: false });
    }
    match f["type"].as_str()? {
        "boolean" => Some(Field::Bool),
        t @ ("string" | "number" | "integer") => Some(Field::Text(t.into())),
        "array" => Some(Field::Choice { values: choices(&f["items"])?, multi: true }),
        _ => None,
    }
}

fn in_codex(server: &str) -> Shown {
    let q = question("", format!("{server} asks for input: answer it in Codex"), vec![], false, None);
    Shown { kind: PromptKind::Question, tool: None, questions: vec![q], options: vec![] }
}

/// The elicitation as the person sees it.
pub fn shown(params: &Value) -> Shown {
    let server = params["serverName"].as_str().unwrap_or("an MCP server");
    let message = params["message"].as_str().unwrap_or("").trim();
    if is_approval(params) {
        let meta = &params["_meta"];
        let tool = meta["tool_name"].as_str().unwrap_or("tool");
        let mut input = meta["tool_params"].as_object().cloned().unwrap_or_default();
        if !message.is_empty() {
            input.entry("description").or_insert_with(|| json!(message));
        }
        let labels: Vec<&str> = approval_choices(params).iter().map(|c| c.0).collect();
        let tool =
            PromptTool { name: format!("mcp__{server}__{tool}"), input: Value::Object(input), ..Default::default() };
        return Shown { kind: PromptKind::Permission, tool: Some(tool), questions: vec![], options: opts(&labels) };
    }
    match params["mode"].as_str() {
        Some("url") => {
            let url = params["url"].as_str().unwrap_or("");
            let text = if message.is_empty() {
                format!("{server} asks you to open {url}")
            } else {
                format!("{message}\n{url}")
            };
            let q = question(server, text, opts(&["Done", "Decline"]), false, None);
            Shown { kind: PromptKind::Question, tool: None, questions: vec![q], options: vec![] }
        }
        Some("form" | "openai/form" | "openaiForm") => {
            let Some(fields) = fields(&params["requestedSchema"]) else { return in_codex(server) };
            let lead = if message.is_empty() { format!("{server} asks for input") } else { message.to_string() };
            if fields.is_empty() {
                let q = question(server, lead, opts(&["Accept", "Decline"]), false, None);
                return Shown { kind: PromptKind::Question, tool: None, questions: vec![q], options: vec![] };
            }
            let questions = fields
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    let mut text = f.description.clone().unwrap_or_else(|| f.label.clone());
                    if i == 0 {
                        text = format!("{lead}\n{text}");
                    }
                    let (options, multi, other) = match &f.field {
                        Field::Choice { values, multi } => {
                            let labels: Vec<&str> = values.iter().map(|v| v.1.as_str()).collect();
                            (opts(&labels), *multi, None)
                        }
                        Field::Bool => (opts(&["Yes", "No"]), false, None),
                        Field::Text(_) => (opts(&["Type something"]), false, Some(1)),
                    };
                    question(&f.label, text, options, multi, other)
                })
                .collect();
            Shown { kind: PromptKind::Question, tool: None, questions, options: vec![] }
        }
        _ => in_codex(server),
    }
}

fn pick(a: &ext::PromptAnswer) -> Option<u32> {
    a.pick.or_else(|| a.picks.first().copied())
}

/// `content` is what an accept sends: an empty form's `{}`, a link's nothing.
fn accept_or_decline(
    answers: &[ext::PromptAnswer],
    content: Value,
    accept: &str,
    decline: &str,
) -> Result<Value, String> {
    match answers.first().and_then(pick) {
        Some(1) => Ok(json!({"action": "accept", "content": content, "_meta": null})),
        Some(2) => Ok(json!({"action": "decline", "content": null, "_meta": null})),
        _ => Err(format!("pick 1 ({accept}) or 2 ({decline})")),
    }
}

/// The daemon's response to the elicitation `params` for the person's answers.
pub fn response(params: &Value, answers: &[ext::PromptAnswer]) -> Result<Value, String> {
    if is_approval(params) {
        let choices = approval_choices(params);
        let n = answers.first().and_then(pick).ok_or("pick one of the options")?;
        let (_, told) = choices.get((n as usize).wrapping_sub(1)).ok_or_else(|| format!("there's no option {n}"))?;
        return Ok(match told {
            // No content: Codex reads an accepted approval with no answers as allowed once.
            Some(persist) => json!({"action": "accept", "content": null,
                "_meta": persist.map(|p| json!({"persist": p}))}),
            None => json!({"action": "decline", "content": null, "_meta": null}),
        });
    }
    match params["mode"].as_str() {
        Some("url") => accept_or_decline(answers, Value::Null, "Done", "Decline"),
        Some("form" | "openai/form" | "openaiForm") => {
            let fields = fields(&params["requestedSchema"]).ok_or("this one is answered in Codex")?;
            if fields.is_empty() {
                return accept_or_decline(answers, json!({}), "Accept", "Decline");
            }
            if answers.len() != fields.len() {
                return Err(format!("this takes {} answers, one per question", fields.len()));
            }
            let mut content = Map::new();
            for (f, a) in fields.iter().zip(answers) {
                content.insert(f.key.clone(), value(f, a)?);
            }
            Ok(json!({"action": "accept", "content": content, "_meta": null}))
        }
        _ => Err("this one is answered in Codex".into()),
    }
}

fn value(f: &Named, a: &ext::PromptAnswer) -> Result<Value, String> {
    let key = &f.key;
    match &f.field {
        Field::Choice { values, multi: false } => {
            let n = pick(a).ok_or_else(|| format!("{key} takes one of its options"))?;
            values
                .get((n as usize).wrapping_sub(1))
                .map(|v| v.0.clone())
                .ok_or_else(|| format!("{key} has no option {n}"))
        }
        Field::Choice { values, multi: true } => {
            let picked: Vec<u32> = if a.picks.is_empty() { a.pick.into_iter().collect() } else { a.picks.clone() };
            picked
                .iter()
                .map(|n| values.get((*n as usize).wrapping_sub(1)).map(|v| v.0.clone()))
                .collect::<Option<Vec<_>>>()
                .map(Value::Array)
                .ok_or_else(|| format!("{key} has no such option"))
        }
        Field::Bool => match pick(a) {
            Some(1) => Ok(json!(true)),
            Some(2) => Ok(json!(false)),
            _ => Err(format!("{key} takes 1 (Yes) or 2 (No)")),
        },
        Field::Text(t) => {
            let text = a.text.as_deref().ok_or_else(|| format!("{key} takes text"))?.trim();
            match t.as_str() {
                "integer" => text.parse::<i64>().map(|n| json!(n)).map_err(|_| format!("{key} takes a whole number")),
                "number" => text
                    .parse::<f64>()
                    .ok()
                    .and_then(|n| serde_json::Number::from_f64(n).map(Value::Number))
                    .ok_or_else(|| format!("{key} takes a number")),
                _ => Ok(json!(text)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(n: u32) -> ext::PromptAnswer {
        ext::PromptAnswer { pick: Some(n), picks: vec![], text: None }
    }

    fn text(t: &str) -> ext::PromptAnswer {
        ext::PromptAnswer { pick: Some(1), picks: vec![], text: Some(t.into()) }
    }

    fn approval(persist: Value) -> Value {
        json!({"threadId": "t", "serverName": "playwright", "mode": "form",
            "message": "Allow playwright to run browser_run_code_unsafe?",
            "requestedSchema": {"type": "object", "properties": {}},
            "_meta": {"codex_approval_kind": "mcp_tool_call", "persist": persist,
                "tool_name": "browser_run_code_unsafe", "tool_params": {"code": "page.title()"}}})
    }

    fn labels(s: &Shown) -> Vec<&str> {
        s.options.iter().map(|o| o.label.as_str()).collect()
    }

    #[test]
    fn a_tool_approval_is_a_permission_prompt_with_the_ways_codex_can_remember_it() {
        let p = approval(json!(["session", "always"]));
        let s = shown(&p);
        assert_eq!(s.kind, PromptKind::Permission);
        let tool = s.tool.unwrap();
        assert_eq!(tool.name, "mcp__playwright__browser_run_code_unsafe");
        assert_eq!(tool.input["code"], "page.title()");
        assert_eq!(labels(&shown(&p)), ["Allow", "Allow for this session", "Always allow", "Deny"]);

        assert_eq!(response(&p, &[pick(1)]).unwrap(), json!({"action": "accept", "content": null, "_meta": null}));
        assert_eq!(response(&p, &[pick(2)]).unwrap()["_meta"], json!({"persist": "session"}));
        assert_eq!(response(&p, &[pick(3)]).unwrap()["_meta"], json!({"persist": "always"}));
        assert_eq!(response(&p, &[pick(4)]).unwrap()["action"], "decline");
        assert!(response(&p, &[pick(5)]).is_err());
    }

    #[test]
    fn a_tool_approval_offers_only_the_remembering_codex_allows() {
        assert_eq!(labels(&shown(&approval(json!("session")))), ["Allow", "Allow for this session", "Deny"]);
        let none = approval(Value::Null);
        assert_eq!(labels(&shown(&none)), ["Allow", "Deny"]);
        assert_eq!(response(&none, &[pick(2)]).unwrap()["action"], "decline");
    }

    #[test]
    fn a_forms_fields_are_questions_and_the_answers_its_content() {
        let p = json!({"serverName": "deploy", "mode": "form", "message": "Where to?",
        "requestedSchema": {"type": "object", "properties": {
            "env": {"type": "string", "title": "Environment", "enum": ["staging", "prod"], "enumNames": ["Staging", "Production"]},
            "force": {"type": "boolean", "title": "Force"},
            "note": {"type": "string"},
            "replicas": {"type": "integer"},
            "tags": {"type": "array", "items": {"anyOf": [{"const": "a", "title": "A"}, {"const": "b", "title": "B"}]}}
        }}});
        let s = shown(&p);
        assert_eq!(s.kind, PromptKind::Question);
        let q = &s.questions;
        assert_eq!(q.len(), 5);
        assert_eq!(q[0].header, "Environment");
        assert!(q[0].question.starts_with("Where to?"), "the message leads");
        assert_eq!(q[0].options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(), ["Staging", "Production"]);
        assert_eq!(q[2].other, Some(1), "text is typed");
        assert!(q[4].multi_select);

        let tags = ext::PromptAnswer { pick: None, picks: vec![1, 2], text: None };
        let r = response(&p, &[pick(2), pick(1), text("  hi "), text("3"), tags]).unwrap();
        assert_eq!(r["action"], "accept");
        assert_eq!(
            r["content"],
            json!({"env": "prod", "force": true, "note": "hi", "replicas": 3, "tags": ["a", "b"]})
        );

        assert!(response(&p, &[pick(1)]).is_err(), "one answer per field");
        assert!(
            response(&p, &[pick(1), pick(1), text("x"), text("three"), pick(1)]).unwrap_err().contains("whole number")
        );
    }

    #[test]
    fn an_empty_form_and_a_link_are_accept_or_decline() {
        let empty = json!({"serverName": "s", "mode": "form", "message": "Continue?",
            "requestedSchema": {"type": "object", "properties": {}}});
        assert_eq!(shown(&empty).questions[0].options.len(), 2);
        assert_eq!(response(&empty, &[pick(1)]).unwrap()["action"], "accept");
        assert_eq!(response(&empty, &[pick(2)]).unwrap()["action"], "decline");

        let link = json!({"serverName": "github", "mode": "url", "message": "Sign in to GitHub",
            "url": "https://example.com/auth", "elicitationId": "e1"});
        let s = shown(&link);
        assert!(s.questions[0].question.contains("https://example.com/auth"));
        assert_eq!(response(&link, &[pick(1)]).unwrap()["action"], "accept");
        assert_eq!(response(&link, &[pick(2)]).unwrap()["action"], "decline");
    }

    #[test]
    fn what_cant_be_shown_here_is_answered_in_codex() {
        let check = json!({"serverName": "bank", "mode": "openai/userVerification", "title": "t",
            "description": "d", "challenge": "c"});
        let odd = json!({"serverName": "s", "mode": "form", "message": "m",
            "requestedSchema": {"type": "object", "properties": {"x": {"type": "object"}}}});
        for p in [check, odd] {
            let s = shown(&p);
            assert!(s.options.is_empty() && s.questions[0].options.is_empty());
            assert!(s.questions[0].question.ends_with("answer it in Codex"));
            assert!(response(&p, &[pick(1)]).is_err());
        }
    }
}
