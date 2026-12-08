//! Questions (sc-10503): everything waiting on the signed-in person, answered in place, as the phone's Questions list
//! does. Two kinds: the questions agents ask without stopping (`fleetlayer ask`: a plugin's forms on the session,
//! `meta.forms`, sc-10149), and sessions stopped on a harness question or permission prompt (`meta.prompt`).
//!
//! A form's answer goes to the control plane's `POST /v1/sessions/form-answer` as the person, where it's checked as
//! their `answer` on the session; the session's node refuses it when the form names someone else, and the form's
//! plugin takes the first answer. The page lists only forms that name nobody or this person. A prompt's card is the
//! session page's own (`crate::prompt`), answered through the same route.
//!
//! What the person answered here stays in a short "Answered recently" list, kept in memory for a day: the question's
//! plugin keeps the real record on its node, which the dashboard can't read.

use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;

use fleetlayer_protocol::forms::{Form, FormKind, QuestionAnswer};
use serde_json::Value;
use tokio::sync::Mutex;

use crate::model::{Session, Snapshot};
use crate::views::{self, enc, esc};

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
    Form(Form),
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
/// oldest, as the phone orders its list.
pub fn waiting<'a>(s: &'a Snapshot, handle: Option<&str>, answered: &[Answered], now: i64) -> Vec<Waiting<'a>> {
    let mut out = vec![];
    for x in s.live_sessions() {
        if let Some(p) = crate::prompt::of(x) {
            let at = p["at"].as_str().and_then(iso_ms).unwrap_or(now);
            let id = p["id"].as_str().unwrap_or_default().to_string();
            out.push(Waiting { session: x, item: Item::Prompt(id), at, first: true });
        }
        for f in forms_for(x, handle, answered) {
            let at = f.asked_at.as_millisecond();
            let first = f.priority.as_deref() == Some("high");
            out.push(Waiting { session: x, item: Item::Form(f), at, first });
        }
    }
    out.sort_by_key(|w| (!w.first, w.at));
    out
}

fn iso_ms(s: &str) -> Option<i64> {
    s.parse::<jiff::Timestamp>().ok().map(|t| t.as_millisecond())
}

/// A session as "<b>tab</b> on node", as the waiting cards show it, from its address (`tab@node`).
fn session_label(address: &str, node: &str) -> String {
    let name = address.strip_suffix(&format!("@{node}")).unwrap_or(address);
    format!("<b>{}</b> on {}", esc(name), esc(node))
}

/// One answer given on this dashboard, for "Answered recently".
#[derive(Debug, Clone)]
pub struct Answered {
    pub key: String,
    pub node: String,
    pub session_id: String,
    pub session: String,
    /// The question, or the form's title.
    pub what: String,
    /// What was answered, a line per question.
    pub lines: Vec<String>,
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
/// a box for the person's own words where the asker allows them, and Send. Nothing goes on a click: nothing is waiting
/// on it, so a slip shouldn't answer for the person. `can` is why they can't answer from here, when they can't.
pub fn form_card(x: &Session, f: &Form, csrf: &str, can: Result<(), &str>, now: i64) -> String {
    let key = form_key(&x.node, &x.session_id, &f.id, f.version);
    let dom = format!("q-{}", dom_id(&key));
    let mut o = format!(
        r#"<section class="chat-prompt q-form" id="{dom}" data-keep="{}" aria-label="{}">"#,
        esc(&key),
        esc(f.title.as_deref().filter(|t| !t.trim().is_empty()).unwrap_or("Question"))
    );
    o.push_str(&form_marks(f, now));
    let several = f.questions.len() > 1;
    // A title only when the asker gave one: "It has a question for you" said nothing (Nathan, 7 Dec).
    if let Some(t) = f.title.as_deref().filter(|t| !t.trim().is_empty()) {
        let _ = write!(o, r#"<p class="prompt-head" id="{dom}-head">{}</p>"#, linked(t));
    }
    let answerable = can.is_ok();
    // One step and nothing else is answered in one click: Done, or "Can't do it yet" and a note (Nathan, 8 Dec, q_37).
    // In a form of several, a step's Done is a box to tick like any other.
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
        if one_click {
            o.push_str("</fieldset>");
            continue;
        }
        for (n, opt) in q.options.iter().enumerate() {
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
        if answerable && (q.kind == FormKind::Text || q.other) {
            let text = q.kind == FormKind::Text;
            let _ = write!(
                o,
                r#"<label class="prompt-other"><span class="sr-only">Your own answer to question {}</span><textarea name="t{i}" rows="{}" maxlength="8000" placeholder="{}"></textarea></label>"#,
                i + 1,
                if text { 3 } else { 1 },
                if text {
                    "Your answer"
                } else if step {
                    "Add a note, or say what's in the way"
                } else {
                    "Or write your own"
                }
            );
        }
        o.push_str("</fieldset>");
    }
    if one_click {
        o.push_str(r#"<div class="prompt-send q-step">"#);
        if f.questions[0].other {
            let _ = write!(
                o,
                r#"<button type="button" class="btn btn-sm btn-ghost" data-step-note aria-expanded="false" aria-controls="{dom}-note">Can't do it yet</button>"#
            );
        }
        o.push_str(r#"<button type="submit" name="q0" value="0" class="btn btn-sm btn-primary">Done</button></div>"#);
        if f.questions[0].other {
            let _ = write!(
                o,
                r#"<div class="q-step-note" id="{dom}-note" hidden><label class="prompt-other"><span class="sr-only">What's in the way</span><textarea name="t0" rows="2" maxlength="8000" placeholder="What's in the way?"></textarea></label><div class="prompt-send"><button type="submit" class="btn btn-sm" data-step-send>Send note</button></div></div>"#
            );
        }
        o.push_str("</form>");
    } else if answerable {
        o.push_str(r#"<div class="prompt-send"><button type="submit" class="btn btn-sm btn-primary">Send</button></div></form>"#);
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
fn dom_id(key: &str) -> String {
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

/// The Questions page.
pub fn page(waiting: &[Waiting<'_>], answered: &[Answered], csrf: &str, can: Result<(), &str>, now: i64) -> String {
    let mut o = views::page_head("Questions", "What your agents are waiting on you for.");
    o.push_str(r#"<section aria-labelledby="q-waiting">"#);
    o.push_str(&views::sec_head("q-waiting", "Waiting", Some(waiting.len()), None));
    if waiting.is_empty() {
        o.push_str(r#"<div class="list">"#);
        o.push_str(&views::empty(
            "circle-check",
            "Nothing waiting",
            "Agents ask with <code>fleetlayer ask</code> and carry on; their questions show here and on your phone.",
        ));
        o.push_str("</div>");
    }
    o.push_str(r#"<div class="q-list">"#);
    for w in waiting {
        let x = w.session;
        let href = format!("/sessions/{}/{}", enc(&x.node), enc(&x.session_id));
        let (card, keep) = match &w.item {
            Item::Form(f) => (form_card(x, f, csrf, can, now), String::new()),
            Item::Prompt(_) => {
                let base = format!("/_/sessions/{}/{}", enc(&x.node), enc(&x.session_id));
                let dom = format!("q-{}", dom_id(&w.key()));
                (crate::prompt::card_as(x, &base, csrf, can, &dom), format!(r#" data-keep="{}""#, esc(&w.key())))
            }
        };
        let what = match &w.item {
            Item::Form(_) => "asked",
            Item::Prompt(_) => "stopped",
        };
        let _ = write!(
            o,
            r#"<article class="q-item"{keep}><div class="q-meta"><a class="q-session" href="{href}"><b>{}</b> on {}</a><span class="row-meta">{what} {}</span><a class="btn btn-sm btn-ghost q-open" href="{href}">Open session{}</a></div>{card}</article>"#,
            esc(&x.name()),
            esc(&x.node),
            views::time_tag(w.at, now),
            crate::icons::icon("chevron-right"),
        );
    }
    o.push_str("</div></section>");
    if !answered.is_empty() {
        o.push_str(r#"<section aria-labelledby="q-answered">"#);
        o.push_str(&views::sec_head("q-answered", "Answered recently", None, None));
        o.push_str(r#"<div class="list">"#);
        for a in answered {
            let _ = write!(
                o,
                r#"<div class="row row-tight">{}<div class="row-body"><p class="row-title"><a class="row-link" href="/sessions/{}/{}">{}</a></p><p class="row-text">{}</p><p class="row-sub">{}</p></div><div class="row-end"><span class="row-meta">{}</span></div></div>"#,
                views::tile("check", "accent"),
                esc(&enc(&a.node)),
                esc(&enc(&a.session_id)),
                session_label(&a.session, &a.node),
                esc(&a.what),
                esc(&a.lines.join(" · ")),
                views::time_tag(a.at, now),
            );
        }
        o.push_str(r#"</div><p class="hint">What you answered on this dashboard in the last day. The agent has each answer as a message.</p></section>"#);
    }
    o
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
            .filter(|t| !t.is_empty() && (q.kind == FormKind::Text || q.other));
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

/// What was answered, a line per question: the options' labels, and the person's own words.
pub fn answer_lines(f: &Form, answers: &[QuestionAnswer]) -> Vec<String> {
    f.questions
        .iter()
        .zip(answers)
        .map(|(q, a)| {
            let mut parts: Vec<String> =
                a.chosen.iter().filter_map(|c| q.options.get(*c as usize)).map(|o| o.label.clone()).collect();
            if let Some(t) = &a.text {
                parts.push(format!("“{}”", t.chars().take(200).collect::<String>()));
            }
            parts.join(", ")
        })
        .collect()
}

/// What became of an answer, in the phone's words: `Ok` when it was taken, else why not.
pub fn outcome(done: &Value, me: Option<&str>) -> Result<(), String> {
    let form = &done["form"];
    if form["taken"] == true || (form.is_null() && done["done"] == "taken") {
        return Ok(());
    }
    let by = &form["answeredBy"];
    if let Some(person) = by["person"].as_str() {
        // Its own answer, sent again after the first one's reply was lost.
        if me == Some(person) {
            return Ok(());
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
    } else if l.contains("gone") || l.contains("expired") {
        "That question is gone.".into()
    } else {
        r.to_string()
    }
}

#[cfg(test)]
mod tests;
