//! A blocked session's prompt on its page (sc-9814, stage 3): the permission it asks for, the questions it puts or the
//! plan it wants approved, answered there as the person, as the phone's card answers it. The card is drawn from the
//! fleet snapshot's `meta.prompt`; its form posts to the dashboard, which turns the fields into the control plane's
//! answers (one per question, in order) by the same rules the phone and the node use.

use std::fmt::Write as _;

use serde_json::{Value, json};

use crate::model::Session;
use crate::views::esc;

/// The most words an answer or a refusal's "what to do instead" may carry, as the message box's limit.
pub const WORDS_MAX: usize = 100_000;

/// Said where a prompt can't be answered from here.
const IN_TERMINAL: &str = "Answer this one in its terminal (fleetlayer attach).";

/// The session's prompt, when it has one.
pub fn of(x: &Session) -> Option<&Value> {
    x.meta.prompt.as_ref().filter(|p| p.is_object())
}

/// A question with nothing to pick or type (Codex's "answer it in Codex", sc-12611): answered only where it runs.
fn only_in_terminal(p: &Value) -> bool {
    kind(p) == "question" && questions(p).iter().all(|q| options(q).is_empty() && q["other"].as_u64().is_none())
}

/// Whether the session's prompt can be answered only in its terminal, so nothing sent from here would reach it.
pub fn in_terminal_only(x: &Session) -> bool {
    of(x).is_some_and(only_in_terminal)
}

fn kind(p: &Value) -> &str {
    p["kind"].as_str().unwrap_or_default()
}

fn questions(p: &Value) -> &[Value] {
    p["questions"].as_array().map(Vec::as_slice).unwrap_or_default()
}

fn options(v: &Value) -> &[Value] {
    v["options"].as_array().map(Vec::as_slice).unwrap_or_default()
}

fn n(o: &Value) -> Option<u64> {
    o["n"].as_u64()
}

fn label(o: &Value) -> &str {
    o["label"].as_str().unwrap_or_default()
}

/// A plan's option that takes written feedback ("Tell Claude what to change").
fn takes_feedback(o: &Value) -> bool {
    label(o).starts_with("Tell Claude")
}

/// A permission prompt's refusal with words ("No, and tell Claude what to do differently").
fn refuses_with_words(o: &Value) -> bool {
    label(o).starts_with("No, and tell")
}

/// What the session's node says it can answer from elsewhere: `meta.capabilities.prompts.answer` (`only`,
/// `multiQuestion`, `multiSelect`, `other`, `multiSelectOther`). A session that says nothing answers everything, as
/// on the phone.
struct Can<'a>(Option<&'a Value>);

impl Can<'_> {
    fn of(x: &Session) -> Can<'_> {
        Can(x.meta.capabilities.as_ref())
    }

    fn answer(&self) -> Option<&Value> {
        match self.0 {
            None => Some(&Value::Null),
            Some(c) => c.get("prompts").and_then(|p| p.get("answer")).filter(|a| !a.is_null()),
        }
    }

    fn flag(&self, key: &str, unsaid: bool) -> bool {
        match self.answer() {
            Some(Value::Null) => unsaid,
            Some(a) => a[key].as_bool().unwrap_or(false),
            None => false,
        }
    }

    /// Whether every part of this prompt can be answered from here, as it's asked.
    fn all(&self, p: &Value) -> bool {
        let Some(a) = self.answer() else { return false };
        if let Some(only) = a["only"].as_array().filter(|o| !o.is_empty())
            && !only.iter().any(|k| k.as_str() == Some(kind(p)))
        {
            return false;
        }
        let qs = questions(p);
        !only_in_terminal(p)
            && (qs.len() <= 1 || self.flag("multiQuestion", true))
            && (!qs.iter().any(|q| q["multiSelect"] == true) || self.flag("multiSelect", true))
    }

    /// Whether a question's "Type something" takes words here.
    fn other(&self, q: &Value) -> bool {
        q["other"].as_u64().is_some()
            && self.flag("other", true)
            && (q["multiSelect"] != true || self.flag("multiSelectOther", false))
    }
}

/// The card with its own element IDs (`dom`), for a page that shows several (the Questions page, sc-10503): its
/// heading's and its text boxes' IDs are made from it.
/// Why a permission or a plan isn't answered in Fleetlayer for Chrome's panel.
const IN_TAB: &str = "Approvals are answered in the dashboard's own tab.";

pub fn card_as(x: &Session, base: &str, csrf: &str, can: Result<(), &str>, dom: &str) -> String {
    card(x, base, csrf, can)
        .replace(r#"id="chat-prompt""#, &format!(r#"id="{}""#, esc(dom)))
        .replace(r#""prompt-head""#, &format!(r#""{}-head""#, esc(dom)))
        .replace(r#"id="words"#, &format!(r#"id="{}-words"#, esc(dom)))
        .replace(r#"for="words"#, &format!(r#"for="{}-words"#, esc(dom)))
}

/// The card, in the chat's foot above the queue: always the `#chat-prompt` element, empty when there's no prompt, so
/// the chat's live updates can put one in or take it away. `can` is why the person can't answer from here, when they
/// can't (no person, no delegate token): the card shows what it asks, without its buttons.
pub fn card(x: &Session, base: &str, csrf: &str, can: Result<(), &str>) -> String {
    let Some(p) = of(x) else {
        return r#"<div class="chat-prompt" id="chat-prompt" data-prompt=""></div>"#.into();
    };
    let id = p["id"].as_str().unwrap_or_default();
    let caps = Can::of(x);
    // A permission or a plan is an approval: never clicked inside Fleetlayer for Chrome's panel (`crate::panel`).
    let in_panel = crate::panel::framed() && matches!(kind(p), "permission" | "plan");
    let can = if in_panel { Err(IN_TAB) } else { can };
    let answerable = can.is_ok() && caps.all(p) && kind(p) != "startup";
    let mut o = format!(
        r#"<section class="chat-prompt" id="chat-prompt" data-prompt="{}" aria-labelledby="prompt-head">"#,
        esc(id)
    );
    let form_open = |o: &mut String| {
        let _ = write!(
            o,
            r#"<form class="prompt-form" method="post" action="{}/answer"><input type="hidden" name="csrf" value="{}"><input type="hidden" name="prompt" value="{}">"#,
            esc(base),
            esc(csrf),
            esc(id)
        );
    };
    match kind(p) {
        "question" => {
            let qs = questions(p);
            let several = qs.len() > 1;
            // One question with one pick goes on the tap, as in the terminal.
            let on_tap = qs.len() == 1 && qs[0]["multiSelect"] != true;
            let _ = write!(
                o,
                // Read out, not shown: the question itself says it (Nathan, 7 Dec).
                r#"<p class="prompt-head sr-only" id="prompt-head">{}</p>"#,
                if several { "Questions" } else { "Question" }
            );
            if answerable {
                form_open(&mut o);
            }
            for (i, q) in qs.iter().enumerate() {
                let multi = q["multiSelect"] == true;
                let header = q["header"].as_str().unwrap_or_default();
                o.push_str(r#"<fieldset class="prompt-question">"#);
                let _ = write!(
                    o,
                    r#"<legend>{}<span class="prompt-q">{}</span>{}</legend>"#,
                    if several && !header.is_empty() {
                        format!(r#"<span class="prompt-q-head">{}</span>"#, esc(header))
                    } else {
                        String::new()
                    },
                    esc(q["question"].as_str().unwrap_or_default()),
                    if multi { r#"<span class="prompt-q-hint">Pick any</span>"# } else { "" }
                );
                let other = q["other"].as_u64();
                for opt in options(q).iter().filter(|opt| n(opt) != other) {
                    let Some(num) = n(opt) else { continue };
                    let body = option_body(opt);
                    if !answerable {
                        let _ = write!(o, r#"<div class="prompt-option is-off">{body}</div>"#);
                    } else if on_tap {
                        let _ = write!(
                            o,
                            r#"<button type="submit" class="prompt-option" name="q{i}" value="{num}">{body}</button>"#
                        );
                    } else {
                        let _ = write!(
                            o,
                            r#"<label class="prompt-option"><input type="{}" name="q{i}" value="{num}">{body}</label>"#,
                            if multi { "checkbox" } else { "radio" }
                        );
                    }
                }
                if answerable && caps.other(q) {
                    let _ = write!(
                        o,
                        r#"<label class="prompt-other"><span class="sr-only">Your own answer to question {}</span><input type="text" name="t{i}" maxlength="10000" placeholder="Type something" autocomplete="off"></label>"#,
                        i + 1
                    );
                }
                o.push_str("</fieldset>");
            }
            if answerable {
                let other_on_tap = on_tap && caps.other(&qs[0]);
                if !on_tap || other_on_tap {
                    let _ = write!(
                        o,
                        r#"<div class="prompt-send"><button type="submit" class="btn btn-sm btn-primary" name="go" value="send">{}</button></div>"#,
                        if qs.len() == 1 && qs[0]["multiSelect"] == true { "Done" } else { "Send" }
                    );
                }
                o.push_str("</form>");
            }
        }
        "permission" | "plan" => {
            let menu = options(p);
            if kind(p) == "permission" {
                o.push_str(&tool_html(p));
            } else {
                o.push_str(r#"<p class="prompt-head" id="prompt-head">It has a plan for you to approve</p>"#);
                if let Some(plan) = p["plan"].as_str() {
                    let _ = write!(
                        o,
                        r#"<div class="prompt-plan chat-md">{}</div>"#,
                        fleetlayer_web::markdown::chat_html(plan)
                    );
                }
            }
            let answerable = answerable && !menu.is_empty();
            if answerable {
                form_open(&mut o);
            }
            for opt in menu {
                let Some(num) = n(opt) else { continue };
                let body = option_body(opt);
                let words =
                    (kind(p) == "plan" && takes_feedback(opt)) || (kind(p) == "permission" && refuses_with_words(opt));
                if !answerable {
                    let _ = write!(o, r#"<div class="prompt-option is-off">{body}</div>"#);
                } else if words {
                    let _ = write!(
                        o,
                        r#"<details class="prompt-words" open><summary class="prompt-option">{body}</summary><label class="sr-only" for="words{num}">{}</label><div class="box"><textarea id="words{num}" name="words{num}" rows="2" maxlength="100000" placeholder="{}"></textarea>{}</div></details>"#,
                        esc(label(opt)),
                        if takes_feedback(opt) { "What to change" } else { "What to do instead" },
                        crate::questions::send_arrow(&format!(r#" name="pick" value="{num}""#)),
                    );
                } else {
                    let _ = write!(
                        o,
                        r#"<button type="submit" class="prompt-option" name="pick" value="{num}">{body}</button>"#
                    );
                }
            }
            if answerable {
                o.push_str("</form>");
            } else if menu.is_empty() && can.is_ok() && caps.all(p) {
                // The node reads the menu off the screen a moment after the prompt shows.
                o.push_str(r#"<p class="hint">Reading its choices off the screen…</p>"#);
            }
        }
        _ => o.push_str(r#"<p class="prompt-head" id="prompt-head">It's waiting on a prompt in its terminal</p>"#),
    }
    if !answerable {
        let why = match can {
            Err(w) => w,
            Ok(()) if kind(p) == "permission" && options(p).is_empty() && caps.all(p) => "",
            Ok(()) => IN_TERMINAL,
        };
        if in_panel {
            // The session's own page, in a tab (web/dashboard.js opens it there from the panel).
            let page = base.strip_prefix("/_").unwrap_or(base);
            let _ = write!(
                o,
                r#"<p class="hint prompt-off">{} <a href="{}" target="_blank" rel="noopener">Open it in a tab</a></p>"#,
                esc(why),
                esc(page)
            );
        } else if !why.is_empty() {
            let _ = write!(o, r#"<p class="hint prompt-off">{}</p>"#, esc(why));
        }
    }
    o.push_str(r#"<p class="prompt-note" role="status" aria-live="polite"></p></section>"#);
    o
}

/// An option's label, description and preview.
fn option_body(o: &Value) -> String {
    let mut b = format!(r#"<span class="prompt-label">{}</span>"#, esc(label(o)));
    if let Some(d) = o["description"].as_str().filter(|d| !d.is_empty()) {
        let _ = write!(b, r#"<span class="prompt-desc">{}</span>"#, esc(d));
    }
    if let Some(p) = o["preview"].as_str().filter(|p| !p.is_empty()) {
        let _ = write!(b, r#"<pre class="prompt-preview">{}</pre>"#, esc(p));
    }
    b
}

/// What a permission prompt asks to run: the command, the file, the page or the MCP tool, and the harness's own line
/// about it; the dialog's warning and who asks when it isn't the main agent.
fn tool_html(p: &Value) -> String {
    let t = &p["tool"];
    let name = t["name"].as_str().unwrap_or("a tool");
    let by = p["askedBy"].as_str().map(|b| format!("{} asks", esc(b))).unwrap_or_else(|| "It asks".into());
    let mut o = String::new();
    let what = match (t["mcp"]["server"].as_str(), t["mcp"]["tool"].as_str()) {
        (Some(s), Some(tool)) => format!("to use {}'s {}", esc(s), esc(tool)),
        _ => format!("to use {}", esc(name)),
    };
    let what = match t["kind"].as_str() {
        Some("shell") => "to run a command".into(),
        Some("edit") => "to change a file".into(),
        Some("read") => "to read a file".into(),
        Some("web") => "to open a page".into(),
        _ => what,
    };
    let _ = write!(o, r#"<p class="prompt-head" id="prompt-head">{by} {what}</p>"#);
    if let Some(d) = t["description"].as_str().filter(|d| !d.is_empty()) {
        let _ = write!(o, r#"<p class="prompt-why">{}</p>"#, esc(d));
    }
    let detail = t["command"]
        .as_str()
        .or_else(|| t["input"]["command"].as_str())
        .or_else(|| t["file"].as_str())
        .or_else(|| t["input"]["file_path"].as_str())
        .or_else(|| t["url"].as_str())
        .map(str::to_string)
        .or_else(|| {
            t.get("input").filter(|i| i.as_object().is_some_and(|m| !m.is_empty())).map(|i| {
                let s = serde_json::to_string_pretty(i).unwrap_or_default();
                if s.chars().count() > 2000 { s.chars().take(2000).collect::<String>() + "\n…" } else { s }
            })
        });
    if let Some(d) = detail {
        let _ = write!(o, r#"<pre class="prompt-tool">{}</pre>"#, esc(&d));
    }
    if let Some(w) = p["warning"].as_str().filter(|w| !w.is_empty()) {
        let _ = write!(o, r#"<p class="prompt-warning">{}</p>"#, esc(w));
    }
    o
}

/// What a posted card asks the control plane to do: the answers (one per question, in order), and words to say
/// afterwards (a permission refusal's "what to do instead", which the session reads as a message).
#[derive(Debug, PartialEq)]
pub struct Answer {
    pub answers: Vec<Value>,
    pub then: Option<String>,
}

/// The card's fields as the person sent them, checked against the prompt the session shows now; or why they can't
/// go, in words.
pub fn answer(x: &Session, fields: &[(String, String)]) -> Result<Answer, String> {
    let p = of(x).ok_or("It isn't waiting on a prompt any more.")?;
    let get = |k: &str| fields.iter().find(|(f, _)| f == k).map(|(_, v)| v.as_str());
    fn all<'a>(fields: &'a [(String, String)], k: &'a str) -> impl Iterator<Item = &'a str> {
        fields.iter().filter(move |(f, _)| f == k).map(|(_, v)| v.as_str())
    }
    if get("prompt") != p["id"].as_str() {
        return Err("That prompt was answered or replaced: here's the one it shows now.".into());
    }
    let caps = Can::of(x);
    if !caps.all(p) || kind(p) == "startup" {
        return Err(IN_TERMINAL.into());
    }
    // Checked before anything goes: a refusal sent without its words would leave the agent a bare "No".
    if fields.iter().any(|(k, v)| k != "csrf" && k != "prompt" && v.chars().count() > WORDS_MAX) {
        return Err(format!("That's too long to send: at most {WORDS_MAX} characters."));
    }
    let words_of = |k: &str| get(k).map(|w| w.replace("\r\n", "\n")).filter(|w| !w.trim().is_empty());
    match kind(p) {
        "question" => {
            let mut answers = vec![];
            for (i, q) in questions(p).iter().enumerate() {
                let valid: Vec<u64> =
                    options(q).iter().filter_map(n).filter(|o| Some(*o) != q["other"].as_u64()).collect();
                let mut picks = vec![];
                for v in all(fields, &format!("q{i}")) {
                    match v.parse::<u64>() {
                        Ok(num) if valid.contains(&num) => picks.push(num),
                        _ => return Err("That isn't one of its options.".into()),
                    }
                }
                picks.sort_unstable();
                picks.dedup();
                let text = words_of(&format!("t{i}")).filter(|_| caps.other(q));
                let multi = q["multiSelect"] == true;
                let a = match (multi, text) {
                    (true, Some(t)) if picks.is_empty() => json!({"text": t}),
                    (true, Some(t)) => json!({"picks": picks, "text": t}),
                    (true, None) if !picks.is_empty() => json!({"picks": picks}),
                    // Words in "Type something" are the answer, in place of a pick (the phone clears one for the other).
                    (false, Some(t)) => json!({"text": t}),
                    (false, None) if picks.len() == 1 => json!({"pick": picks[0]}),
                    (false, None) if picks.len() > 1 => return Err("Pick one option for each question.".into()),
                    _ => {
                        return Err(if questions(p).len() > 1 {
                            "Answer every question first.".into()
                        } else {
                            "Pick an option first.".into()
                        });
                    }
                };
                answers.push(a);
            }
            Ok(Answer { answers, then: None })
        }
        "permission" | "plan" => {
            let pick = get("pick").and_then(|v| v.parse::<u64>().ok()).ok_or("Pick one of its options.")?;
            let opt = options(p).iter().find(|o| n(o) == Some(pick)).ok_or("That isn't one of its options.")?;
            if kind(p) == "plan" && takes_feedback(opt) {
                let text = words_of(&format!("words{pick}")).ok_or("Say what to change first.")?;
                return Ok(Answer { answers: vec![json!({"text": text})], then: None });
            }
            if kind(p) == "permission" && refuses_with_words(opt) {
                let text = words_of(&format!("words{pick}")).ok_or("Say what to do instead first.")?;
                return Ok(Answer { answers: vec![json!({"pick": pick})], then: Some(text) });
            }
            Ok(Answer { answers: vec![json!({"pick": pick})], then: None })
        }
        _ => Err(IN_TERMINAL.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(prompt: Value, caps: Option<Value>) -> Session {
        let mut meta = json!({"tab": "api", "status": "idle", "prompt": prompt});
        if let Some(c) = caps {
            meta["capabilities"] = c;
        }
        serde_json::from_value(json!({"sessionId": "s1", "node": "laptop", "meta": meta})).unwrap()
    }

    fn f(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    fn form() -> Value {
        json!({"id": "p2", "kind": "question", "questions": [
            {"header": "Fruit", "question": "Which <fruit>?", "options": [{"n": 1, "label": "Apple"}, {"n": 2, "label": "Pear", "preview": "<pear>"}, {"n": 3, "label": "Type something"}], "other": 3},
            {"header": "Sides", "question": "Which sides?", "multiSelect": true, "options": [{"n": 1, "label": "Chips"}, {"n": 2, "label": "Salad"}]}
        ]})
    }

    /// A form of several questions: radios and checkboxes, "Type something" as a field, previews and every word
    /// escaped; its answers one per question, in order, as the node takes them.
    #[test]
    fn a_form_of_questions_answers_each_in_order() {
        let x = session(form(), None);
        let h = card(&x, "/_/sessions/laptop/s1", "c<", Ok(()));
        assert!(h.contains(r#"data-prompt="p2""#) && h.contains(r#"action="/_/sessions/laptop/s1/answer""#), "{h}");
        assert!(
            h.contains(r#"value="c&lt;""#) && h.contains("Which &lt;fruit&gt;?") && h.contains("&lt;pear&gt;"),
            "{h}"
        );
        assert!(
            h.contains(r#"<input type="radio" name="q0" value="1">"#)
                && h.contains(r#"<input type="checkbox" name="q1" value="2">"#),
            "{h}"
        );
        assert!(
            h.contains(r#"name="t0""#) && !h.contains(r#"value="3""#),
            "Type something is a field, not an option: {h}"
        );
        assert!(!h.contains(r#"name="t1""#), "an older node takes no words on a multiple choice: {h}");
        assert!(h.contains(">Send</button>"), "{h}");
        let a = answer(&x, &f(&[("prompt", "p2"), ("q0", "2"), ("q1", "2"), ("q1", "1")])).unwrap();
        assert_eq!(a.answers, vec![json!({"pick": 2}), json!({"picks": [1, 2]})]);
        let a = answer(&x, &f(&[("prompt", "p2"), ("q0", "1"), ("t0", "A mango"), ("q1", "1")])).unwrap();
        assert_eq!(a.answers[0], json!({"text": "A mango"}), "the words win over a pick");
        assert_eq!(answer(&x, &f(&[("prompt", "p2"), ("q0", "1")])).unwrap_err(), "Answer every question first.");
        assert_eq!(
            answer(&x, &f(&[("prompt", "p2"), ("q0", "3"), ("q1", "1")])).unwrap_err(),
            "That isn't one of its options."
        );
        assert!(answer(&x, &f(&[("prompt", "p1"), ("q0", "1"), ("q1", "1")])).unwrap_err().contains("replaced"));
    }

    /// One question with one pick answers on the tap, as in the terminal; a node that can't answer forms of several
    /// questions, or only certain kinds, shows the card without buttons and says where to answer.
    #[test]
    fn one_pick_goes_on_the_tap_and_a_node_that_cant_says_where_to_answer() {
        let x = session(
            json!({"id": "p3", "kind": "question", "questions": [{"question": "Go?", "options": [{"n": 1, "label": "Yes"}, {"n": 2, "label": "No"}]}]}),
            None,
        );
        let h = card(&x, "/b", "c", Ok(()));
        assert!(
            h.contains(r#"<button type="submit" class="prompt-option" name="q0" value="1">"#) && !h.contains(">Send<"),
            "{h}"
        );
        assert_eq!(answer(&x, &f(&[("prompt", "p3"), ("q0", "1")])).unwrap().answers, vec![json!({"pick": 1})]);
        let old = session(form(), Some(json!({"prompts": {"answer": {"multiQuestion": false, "multiSelect": true}}})));
        let h = card(&old, "/b", "c", Ok(()));
        assert!(!h.contains("<form") && h.contains("is-off") && h.contains("in its terminal"), "{h}");
        assert!(answer(&old, &f(&[("prompt", "p2")])).unwrap_err().contains("terminal"));
        let none = session(form(), Some(json!({"say": true})));
        assert!(!card(&none, "/b", "c", Ok(())).contains("<form"));
        let signed_out = card(&x, "/b", "c", Err("sign in <first>"));
        assert!(!signed_out.contains("<form") && signed_out.contains("sign in &lt;first&gt;"), "{signed_out}");
        assert_eq!(
            card(&session(Value::Null, None), "/b", "c", Ok(())),
            r#"<div class="chat-prompt" id="chat-prompt" data-prompt=""></div>"#
        );
    }

    /// A question with nothing to pick or type (a Codex prompt that's answered only in Codex) shows no form or Send,
    /// says where to answer it, and Needs You gives it no box to write in, since the session would refuse the words.
    #[test]
    fn a_question_with_nothing_to_pick_is_answered_where_it_runs() {
        let x = session(
            json!({"id": "codex-4", "kind": "question", "questions": [{"question": "bank asks for input: answer it in Codex", "options": []}]}),
            None,
        );
        let h = card(&x, "/b", "c", Ok(()));
        assert!(!h.contains("<form") && !h.contains(">Send<") && h.contains("in its terminal"), "{h}");
        assert!(answer(&x, &f(&[("prompt", "codex-4")])).is_err());
        assert!(in_terminal_only(&x));
        assert!(!in_terminal_only(&session(form(), None)), "one with options is answered here");
    }

    /// A permission prompt shows what it would run; its refusal with words picks the option and says the words
    /// after; a plan's feedback is its answer.
    #[test]
    fn permission_and_plan_menus() {
        let x = session(
            json!({"id": "p1", "kind": "permission", "askedBy": "the fork agent", "warning": "Can't be <sure>",
                "tool": {"name": "Bash", "kind": "shell", "input": {"command": "bin/migrate <x>"}},
                "options": [{"n": 1, "label": "Yes"}, {"n": 2, "label": "No, and tell Claude what to do differently"}]}),
            None,
        );
        let h = card(&x, "/b", "c", Ok(()));
        assert!(
            h.contains("the fork agent asks to run a command")
                && h.contains("bin/migrate &lt;x&gt;")
                && h.contains("Can&#39;t be &lt;sure&gt;"),
            "{h}"
        );
        assert!(
            h.contains(r#"name="pick" value="1""#)
                && h.contains(r#"<details class="prompt-words" open>"#)
                && h.contains(r#"name="words2""#),
            "{h}"
        );
        assert_eq!(
            answer(&x, &f(&[("prompt", "p1"), ("pick", "1"), ("words2", "ignored")])).unwrap(),
            Answer { answers: vec![json!({"pick": 1})], then: None }
        );
        assert_eq!(
            answer(&x, &f(&[("prompt", "p1"), ("pick", "2"), ("words2", "use the dry run")])).unwrap(),
            Answer { answers: vec![json!({"pick": 2})], then: Some("use the dry run".into()) }
        );
        assert_eq!(answer(&x, &f(&[("prompt", "p1"), ("pick", "2")])).unwrap_err(), "Say what to do instead first.");
        assert_eq!(answer(&x, &f(&[("prompt", "p1"), ("pick", "9")])).unwrap_err(), "That isn't one of its options.");
        let long = "x".repeat(WORDS_MAX + 1);
        assert!(
            answer(&x, &f(&[("prompt", "p1"), ("pick", "2"), ("words2", &long)])).unwrap_err().contains("too long")
        );
        let reading = session(json!({"id": "p1", "kind": "permission", "tool": {"name": "Bash"}}), None);
        assert!(card(&reading, "/b", "c", Ok(())).contains("Reading its choices"));
        let plan = session(
            json!({"id": "p4", "kind": "plan", "plan": "1. **Fix** it\n<script>x</script>",
                "options": [{"n": 1, "label": "Yes, and auto-accept edits"}, {"n": 2, "label": "Tell Claude what to change"}]}),
            None,
        );
        let h = card(&plan, "/b", "c", Ok(()));
        assert!(h.contains("<strong>Fix</strong>") && !h.contains("<script>"), "{h}");
        assert_eq!(
            answer(&plan, &f(&[("prompt", "p4"), ("pick", "2"), ("words2", "smaller")])).unwrap().answers,
            vec![json!({"text": "smaller"})]
        );
        let startup = session(json!({"id": "p5", "kind": "startup", "questions": []}), None);
        let h = card(&startup, "/b", "c", Ok(()));
        assert!(!h.contains("<form") && h.contains("in its terminal"), "{h}");
    }

    #[tokio::test]
    async fn an_approval_is_answered_in_a_tab_never_in_the_panel() {
        let plan = session(
            json!({"id": "p4", "kind": "plan", "plan": "1. Fix it",
                "options": [{"n": 1, "label": "Yes"}, {"n": 2, "label": "No"}]}),
            None,
        );
        assert!(card(&plan, "/_/sessions/laptop/s1", "c", Ok(())).contains("<form"));
        let h = crate::panel::FRAMED.scope(true, async { card(&plan, "/_/sessions/laptop/s1", "c", Ok(())) }).await;
        assert!(!h.contains("<form") && h.contains(&esc(IN_TAB)), "{h}");
        assert!(h.contains(r#"href="/sessions/laptop/s1" target="_blank""#), "{h}");
        // A question is still answered there.
        let q = session(
            json!({"id": "p6", "kind": "question", "questions": [{"question": "Which?", "options": [{"n": 1, "label": "A"}]}]}),
            None,
        );
        let h = crate::panel::FRAMED.scope(true, async { card(&q, "/_/sessions/laptop/s1", "c", Ok(())) }).await;
        assert!(h.contains("<form"), "{h}");
    }
}
