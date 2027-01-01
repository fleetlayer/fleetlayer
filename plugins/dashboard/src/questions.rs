//! Questions (sc-10503): everything waiting on the signed-in person, answered in place, as the phone's Questions list
//! does. Two kinds: the questions agents ask without stopping (`fleetlayer ask`: a plugin's forms on the session,
//! `meta.forms`, sc-10149), and sessions stopped on a harness question or permission prompt (`meta.prompt`).
//!
//! A form's answer goes to the control plane's `POST /v1/sessions/form-answer` as the person, where it's checked as
//! their `answer` on the session; the session's node refuses it when the form names someone else, and the form's
//! plugin takes the first answer. The page lists only forms that name nobody or this person. A prompt's card is the
//! session page's own (`crate::prompt`), answered through the same route.
//!
//! A question outlives its session: one whose session has ended stays listed, marked, until it's answered (which
//! resumes the session with the answer), withdrawn by its asker or dismissed by a person (Dismiss on its card, the
//! same route with `dismiss`). A harness prompt goes with its session.
//!
//! What the person answered here stays in a short "Answered recently" list, kept in memory for a day: the question's
//! plugin keeps the real record on its node, which the dashboard can't read.

use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;

use fleetlayer_protocol::forms::{Form, FormKind, QuestionAnswer};
use serde_json::Value;
use tokio::sync::Mutex;

use crate::model::{Session, Snapshot};
use crate::views::{enc, esc};

/// Send, inside a box at its right edge, shown once there are words (DESIGN.md, "Every item that needs you has a box
/// to write in"; as on the phone). `attrs` go on the button: a name and value, a data hook.
pub fn send_arrow(attrs: &str) -> String {
    format!(
        r#"<button type="submit" class="box-send" aria-label="Send"{attrs}>{}</button>"#,
        crate::icons::icon("arrow-up")
    )
}

/// How many answers each person's "Answered recently" keeps, and for how long.
const RECENT_MAX: usize = 10;
const RECENT_MS: i64 = 24 * 60 * 60 * 1000;

/// One question waiting on the person.
pub struct Waiting<'a> {
    pub session: &'a Session,
    pub item: Item,
    /// When it was asked (ms), for the order and the "asked 4 min ago".
    pub at: i64,
    /// High priority, or a session stopped until it's answered: first in the list.
    pub first: bool,
}

pub enum Item {
    Form(Box<Form>),
    /// The session's prompt (the card reads it off the session).
    Prompt(String),
}

impl Waiting<'_> {
    /// The element's ID on the page, and the key the live view keeps a half-filled card by.
    pub fn key(&self) -> String {
        let x = self.session;
        match &self.item {
            Item::Form(f) => form_key(&x.node, &x.session_id, &f.id, f.version),
            Item::Prompt(id) => format!("{}/{}/prompt/{id}", x.node, x.session_id),
        }
    }
}

pub fn form_key(node: &str, session: &str, form: &str, version: u32) -> String {
    format!("{node}/{session}/{form}/{version}")
}

/// Whether this person may answer it: it names nobody, or names them. The login key's holder (no handle) sees every
/// form; the control plane refuses their answer, since only a signed-in person answers.
pub fn for_person(f: &Form, handle: Option<&str>) -> bool {
    match (f.to.as_deref(), handle) {
        (None, _) | (_, None) => true,
        (Some(to), Some(me)) => to == me,
    }
}

/// The session's forms this person may answer, oldest first, less the ones they answered here a moment ago (the
/// session shows them until its plugin's update arrives).
pub fn forms_for(x: &Session, handle: Option<&str>, answered: &[Answered]) -> Vec<Form> {
    x.forms()
        .into_iter()
        .filter(|f| for_person(f, handle))
        .filter(|f| !answered.iter().any(|a| a.key == form_key(&x.node, &x.session_id, &f.id, f.version)))
        .collect()
}

/// Everything waiting on this person in their view of the fleet: high priority and stopped sessions first, then the
/// oldest, as the phone orders its list. A session that has ended still has its questions here (answering resumes
/// it), never a prompt.
pub fn waiting<'a>(s: &'a Snapshot, handle: Option<&str>, answered: &[Answered], now: i64) -> Vec<Waiting<'a>> {
    let mut out = vec![];
    for x in &s.sessions {
        // The usage-limit menu is nobody's to answer: Overview and Sessions say when usage is back (sc-12808).
        let usage_limit = |p: &serde_json::Value| fleetlayer_protocol::ext::is_usage_limit_prompt(p);
        if let Some(p) = crate::prompt::of(x).filter(|p| x.is_live() && !usage_limit(p)) {
            let at = p["at"].as_str().and_then(iso_ms).unwrap_or(now);
            let id = p["id"].as_str().unwrap_or_default().to_string();
            out.push(Waiting { session: x, item: Item::Prompt(id), at, first: true });
        }
        for f in forms_for(x, handle, answered) {
            let at = f.asked_at.as_millisecond();
            let first = f.priority.as_deref() == Some("high");
            out.push(Waiting { session: x, item: Item::Form(Box::new(f)), at, first });
        }
    }
    out.sort_by_key(|w| (!w.first, w.at));
    out
}

fn iso_ms(s: &str) -> Option<i64> {
    s.parse::<jiff::Timestamp>().ok().map(|t| t.as_millisecond())
}

/// One answer given on this dashboard, for "Answered recently".
#[derive(Debug, Clone)]
pub struct Answered {
    pub key: String,
    pub at: i64,
}

/// Each viewer's answers given here (by their person ID, or the dashboard session's for the login key), newest first.
#[derive(Default)]
pub struct Recent(Mutex<HashMap<String, VecDeque<Answered>>>);

impl Recent {
    pub async fn add(&self, who: &str, a: Answered) {
        let mut all = self.0.lock().await;
        let mine = all.entry(who.to_string()).or_default();
        mine.retain(|x| x.key != a.key);
        mine.push_front(a);
        mine.truncate(RECENT_MAX);
    }

    pub async fn of(&self, who: &str, now: i64) -> Vec<Answered> {
        let mut all = self.0.lock().await;
        all.retain(|_, v| {
            v.retain(|a| now - a.at < RECENT_MS);
            !v.is_empty()
        });
        all.get(who).map(|v| v.iter().cloned().collect()).unwrap_or_default()
    }
}

/// What a form's card shows above its questions: its topic and priority, and when its time ran out.
fn form_marks(f: &Form, now: i64) -> String {
    let mut o = String::new();
    if let Some(t) = f.topic.as_deref().filter(|t| !t.trim().is_empty()) {
        let _ = write!(o, r#"<span class="q-topic">{}</span>"#, esc(t));
    }
    if f.priority.as_deref() == Some("high") {
        o.push_str(r#"<span class="pill pill-warn">High priority</span>"#);
    }
    if f.expires_at.is_some_and(|e| e.as_millisecond() < now) {
        o.push_str(r#"<span class="pill pill-quiet">Past its time</span>"#);
    }
    if o.is_empty() { o } else { format!(r#"<div class="q-marks">{o}</div>"#) }
}

/// A form's card: its questions, the options to choose (the recommended one chosen to start with, as on the phone),
/// a box for the person's own words where the asker allows them, Send, and Dismiss beside it to end the question
/// unanswered. Nothing goes on a click of an option: nothing is waiting on it, so a slip shouldn't answer for the
/// person. Send comes first in the form, so Enter in a field never dismisses. A session that has ended says answering
/// resumes it. `can` is why they can't answer from here, when they can't.
pub fn form_card(x: &Session, f: &Form, csrf: &str, can: Result<(), &str>, now: i64) -> String {
    let key = form_key(&x.node, &x.session_id, &f.id, f.version);
    let dom = format!("q-{}", dom_id(&key));
    // Which question it is, whatever its version (`data-form`: the draft of an answer is kept by it, so a new version
    // starts with what was typed), who asked, and where a message to them goes: what the page needs to keep the words
    // when the question is withdrawn under them (sc-12196).
    let mut o = format!(
        r#"<section class="chat-prompt q-form" id="{dom}" data-keep="{}" data-form="{}" data-item="{}" data-asker="{}" data-say="/_/sessions/{}/{}/say" aria-label="{}">"#,
        esc(&key),
        esc(&format!("{}/{}/{}", x.node, x.session_id, f.id)),
        // Needs you's ID for it, as the Done list names it: answered elsewhere, not withdrawn (sc-12965).
        esc(&format!("form:{}:{}:{}", x.node, x.session_id, f.id)),
        esc(&fleetlayer_protocol::plain::one_line(&x.name())),
        esc(&enc(&x.node)),
        esc(&enc(&x.session_id)),
        esc(f.title.as_deref().filter(|t| !t.trim().is_empty()).unwrap_or("Question"))
    );
    o.push_str(&form_marks(f, now));
    if !x.is_live() {
        o.push_str(r#"<p class="hint q-ended" role="note">This session has ended: answering resumes it.</p>"#);
    }
    let several = f.questions.len() > 1;
    // A title only when the asker gave one: "It has a question for you" said nothing (Nathan, 7 Dec).
    if let Some(t) = f.title.as_deref().filter(|t| !t.trim().is_empty()) {
        let _ = write!(o, r#"<p class="prompt-head" id="{dom}-head">{}</p>"#, linked(t));
    }
    // Filled in and shown by the page when the question is withdrawn while he types (sc-12196): first thing under the
    // title, the warning the phone shows.
    let _ = write!(
        o,
        r#"<div class="notice is-warn q-withdrawn-note" role="status" hidden>{}<p class="notice-text"></p></div>"#,
        crate::icons::icon("alert-triangle")
    );
    let answerable = can.is_ok();
    // One step and nothing else is answered in one click: Done (Nathan, 8 Dec, q_37), with the box for anything else
    // beside it. In a form of several, a step's Done is a box to tick like any other.
    let one_click = answerable && f.questions.len() == 1 && f.questions[0].kind == FormKind::Done;
    if answerable {
        let _ = write!(
            o,
            r#"<form class="prompt-form q-answer"{} method="post" action="/_/questions/{}/{}/{}"><input type="hidden" name="csrf" value="{}"><input type="hidden" name="version" value="{}">"#,
            if one_click { " data-one-click" } else { "" },
            esc(&enc(&x.node)),
            esc(&enc(&x.session_id)),
            esc(&enc(&f.id)),
            esc(csrf),
            f.version
        );
    }
    for (i, q) in f.questions.iter().enumerate() {
        let multi = q.kind == FormKind::Many;
        // A step to do: never a Yes/No (Nathan, 8 Dec). Alone it's one click (below); in a form, a box to tick.
        let step = q.kind == FormKind::Done;
        // A step's first line leads in normal weight, and its other lines are the steps, numbered (design review,
        // 8 Dec): one bold paragraph read as a wall.
        let (lead, steps) = if step { step_lines(&q.question) } else { (q.question.trim(), vec![]) };
        let _ = write!(
            o,
            r#"<fieldset class="prompt-question" data-q="{i}"><legend>{}<span class="prompt-q{}">{}</span>{}</legend>"#,
            if several && !q.header.is_empty() {
                format!(r#"<span class="prompt-q-head">{}</span>"#, esc(&q.header))
            } else {
                String::new()
            },
            if step { " prompt-q-step" } else { "" },
            linked(lead),
            if multi { r#"<span class="prompt-q-hint">Pick any</span>"# } else { "" }
        );
        if !steps.is_empty() {
            o.push_str(r#"<ol class="prompt-steps">"#);
            for s in steps {
                let _ = write!(o, "<li>{}</li>", linked(s));
            }
            o.push_str("</ol>");
        }
        // A lone step's Done is its button (below), not a box to tick.
        for (n, opt) in q.options.iter().enumerate().filter(|_| !one_click) {
            let recommended = q.recommended == Some(n as u32);
            let mut body = format!(r#"<span class="prompt-label">{}</span>"#, esc(&opt.label));
            if recommended {
                body.push_str(r#"<span class="q-rec">Recommended</span>"#);
            }
            if let Some(d) = opt.description.as_deref().filter(|d| !d.is_empty()) {
                let _ = write!(body, r#"<span class="prompt-desc">{}</span>"#, linked(d));
            }
            if let Some(p) = opt.preview.as_deref().filter(|p| !p.is_empty()) {
                let _ = write!(body, r#"<pre class="prompt-preview">{}</pre>"#, esc(p));
            }
            if answerable {
                let _ = write!(
                    o,
                    r#"<label class="prompt-option"><input type="{}" name="q{i}" value="{n}"{}>{body}</label>"#,
                    if multi || step { "checkbox" } else { "radio" },
                    if recommended { " checked" } else { "" }
                );
            } else {
                let _ = write!(o, r#"<div class="prompt-option is-off">{body}</div>"#);
            }
        }
        // Every question takes the person's own words, whatever the asker allowed: it's how they redirect an agent
        // (Nathan, 9 Dec: without it the page "isn't going to work at all"). DESIGN.md, "Needs you".
        if answerable {
            let text = q.kind == FormKind::Text;
            let _ = write!(
                o,
                r#"<label class="prompt-other{}"><span class="sr-only">Your own answer to question {}</span><textarea name="t{i}" rows="{}" maxlength="8000" placeholder="{}"></textarea>{}</label>"#,
                if one_click { " box" } else { "" },
                i + 1,
                if text || one_click { 3 } else { 1 },
                if text {
                    "Your answer"
                } else if one_click {
                    "Write to the agent"
                } else if step {
                    "Add a note"
                } else {
                    "Or write your own"
                },
                if one_click { send_arrow(" data-step-send") } else { String::new() },
            );
        }
        o.push_str("</fieldset>");
    }
    if one_click {
        // Send gives their words alone; Done marks it done, with their words when they wrote some.
        o.push_str(r#"<div class="prompt-send q-step"><button type="submit" class="btn btn-sm btn-ghost q-dismiss" name="dismiss" value="1" title="End this question without answering it: its agent is told">Dismiss</button><button type="submit" class="btn btn-sm btn-primary" name="q0" value="0" data-step-done>Done</button></div></form>"#);
    } else if answerable {
        o.push_str(r#"<div class="prompt-send q-send"><button type="submit" class="btn btn-sm btn-primary">Send</button><button type="submit" class="btn btn-sm q-dismiss" name="dismiss" value="1" title="End this question without answering it: its agent is told">Dismiss</button></div></form>"#);
    } else if let Err(why) = can {
        let _ = write!(o, r#"<p class="hint prompt-off">{}</p>"#, esc(why));
    }
    o.push_str(r#"<p class="prompt-note" role="status" aria-live="polite"></p></section>"#);
    o
}

/// A step question's lead line and its steps: the lines after the first, without the numbers or bullets an agent
/// may have written before them. One line: the lead alone.
fn step_lines(text: &str) -> (&str, Vec<&str>) {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let lead = lines.next().unwrap_or("");
    let steps = lines
        .map(|l| {
            let bare = l.trim_start_matches(|c: char| c.is_ascii_digit());
            let bare = if bare.len() < l.len() { bare.strip_prefix(['.', ')']).unwrap_or(l) } else { bare };
            bare.strip_prefix(['-', '*', '•']).unwrap_or(bare).trim()
        })
        .collect();
    (lead, steps)
}

/// Text with its bare web addresses as links (a question naming a page to open, Nathan 7 Dec), escaped otherwise.
fn linked(text: &str) -> String {
    let mut o = String::new();
    let mut at = 0;
    for (start, end, href) in fleetlayer_web::markdown::bare_links(text) {
        o.push_str(&esc(&text[at..start]));
        let _ = write!(
            o,
            r#"<a href="{}" target="_blank" rel="noopener noreferrer">{}</a>"#,
            esc(&href),
            esc(&text[start..end])
        );
        at = end;
    }
    o.push_str(&esc(&text[at..]));
    o
}

/// A key as an element ID: letters and digits kept, anything else a dash.
pub(crate) fn dom_id(key: &str) -> String {
    key.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// The session page's forms, above its prompt: always the `#chat-forms` element, so the chat's live updates can put
/// one in or take one away. `data-forms` names the versions shown: the card is replaced only when they change.
pub fn session_forms(x: &Session, forms: &[Form], csrf: &str, can: Result<(), &str>, now: i64) -> String {
    let keys: Vec<String> = forms.iter().map(|f| form_key(&x.node, &x.session_id, &f.id, f.version)).collect();
    let mut o = format!(r#"<div class="chat-forms" id="chat-forms" data-forms="{}">"#, esc(&keys.join(" ")));
    for f in forms {
        o.push_str(&form_card(x, f, csrf, can, now));
    }
    o.push_str("</div>");
    o
}

pub fn forms_key(x: &Session, forms: &[Form]) -> String {
    forms.iter().map(|f| form_key(&x.node, &x.session_id, &f.id, f.version)).collect::<Vec<_>>().join(" ")
}

/// The answers a posted card gives, one per question in order, from its fields (`q<i>`: an option's index, repeated
/// for a pick-any; `t<i>`: the person's own words); or why they can't go, in words.
pub fn answers(f: &Form, fields: &[(String, String)]) -> Result<Vec<QuestionAnswer>, String> {
    let mut out = vec![];
    for (i, q) in f.questions.iter().enumerate() {
        let picked: Vec<u32> =
            fields.iter().filter(|(k, _)| *k == format!("q{i}")).filter_map(|(_, v)| v.parse().ok()).collect();
        let text = fields
            .iter()
            .find(|(k, _)| *k == format!("t{i}"))
            .map(|(_, v)| v.replace("\r\n", "\n").trim().to_string())
            .filter(|t| !t.is_empty());
        let a = match q.kind {
            FormKind::Text => QuestionAnswer { chosen: vec![], text },
            // Words written in place of a choice are the answer: the option chosen to start with stays ticked.
            FormKind::One | FormKind::YesNo if text.is_some() => QuestionAnswer { chosen: vec![], text },
            FormKind::One | FormKind::YesNo => QuestionAnswer { chosen: picked.into_iter().take(1).collect(), text },
            // Done and their words go together: "done, and it's in the vault".
            FormKind::Done => QuestionAnswer { chosen: picked.into_iter().take(1).collect(), text },
            FormKind::Many => {
                let mut chosen = picked;
                chosen.dedup();
                QuestionAnswer { chosen, text }
            }
        };
        if a.chosen.is_empty() && a.text.is_none() {
            return Err(if f.questions.len() > 1 {
                "Answer each question first.".into()
            } else {
                "Choose an answer first.".into()
            });
        }
        out.push(a);
    }
    match f.answer_problem(&out) {
        Some(p) => Err(format!("That answer doesn't fit the question: {p}.")),
        None => Ok(out),
    }
}

/// What became of an answer, in the phone's words: `Ok` when it was taken, with what the person should know of it
/// when the control plane says something (its session had ended and was resumed with it), else why not.
pub fn outcome(done: &Value, me: Option<&str>) -> Result<Option<String>, String> {
    let form = &done["form"];
    if form["taken"] == true || (form.is_null() && done["done"] == "taken") {
        return Ok(form["note"].as_str().map(str::trim).filter(|n| !n.is_empty()).map(str::to_string));
    }
    let by = &form["answeredBy"];
    if let Some(person) = by["person"].as_str() {
        // Its own answer, sent again after the first one's reply was lost.
        if me == Some(person) {
            return Ok(None);
        }
        let from = by["from"].as_str().map(|f| format!(" from {f}")).unwrap_or_default();
        return Err(format!("Answered by {person}{from}."));
    }
    Err(refusal(form["reason"].as_str()))
}

/// Why the agent's side refused an answer, in a sentence, as the phone says it.
fn refusal(reason: Option<&str>) -> String {
    let Some(r) = reason else { return "That answer wasn't taken.".into() };
    let l = r.to_ascii_lowercase();
    if l.contains("version") || l.contains("changed") {
        "The question changed. Look again and answer.".into()
    } else if l.contains("withdrawn") {
        "The agent took that question back.".into()
    } else if l.contains("dismissed") {
        "Someone dismissed that question.".into()
    } else if l.contains("gone") || l.contains("expired") {
        "That question is gone.".into()
    } else {
        r.to_string()
    }
}

#[cfg(test)]
mod tests;
