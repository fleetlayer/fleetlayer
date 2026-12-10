//! Forms: questions a plugin puts to a person on one of its node's sessions, answered from any of their devices
//! (sc-10149, `docs/asking.md`). The questions plugin puts the questions agents ask with `fleetlayer ask` here; any
//! plugin can do the same.
//!
//! - The plugin puts its forms on a session with [`method::SESSION_FORMS`](crate::ext::method::SESSION_FORMS) (all of
//!   its forms for that session at once). The node shows them on the session's state, `meta.forms`, with the
//!   plugin's name, so every app sees them.
//! - A person answers from an app (`POST /v1/sessions/form-answer`). The control plane checks they may and passes the
//!   answer to the session's node ([`crate::link::method::FORM_ANSWER`]), which asks the plugin that owns the form
//!   ([`method::FORM_ANSWER`](crate::ext::method::FORM_ANSWER)). The plugin decides: the first answer to the form's
//!   current version is taken, and every later one is told who answered.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

/// The most questions in one form, as Claude Code's AskUserQuestion takes.
pub const MAX_QUESTIONS: usize = 4;
/// The most options in one question.
pub const MAX_OPTIONS: usize = 8;
/// The one option of a [`FormKind::Done`] question.
pub const DONE: &str = "Done";
/// The most a form may hold, in bytes of JSON: it travels in a session's state to every app.
pub const MAX_BYTES: usize = 24 * 1024;

/// One form on a session (`SessionMeta::forms`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Form {
    /// The form's ID (`q_7k2m`), unique on its node.
    pub id: String,
    /// Raised each time the form is replaced: an answer names the version it answers, and only the current one is
    /// taken.
    pub version: u32,
    /// The plugin that put it there, which takes its answers. Set by the node: whatever a plugin says is replaced.
    #[serde(default)]
    pub plugin: String,
    /// A line over the questions (what it's about), when there's more than one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// A short topic, so the apps can group questions ("notifications", "release").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    /// `high` puts it first in the lists; absent is normal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    /// The person it's for, by handle. Absent: the session's owner (and the people its chat is shared with).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    pub questions: Vec<FormQuestion>,
    pub asked_at: Timestamp,
    /// After this it shows as old; what happens then is the plugin's (the questions plugin does nothing by default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<Timestamp>,
    /// Where the person can do it: `anywhere`, `desk` (their computer, not the phone) or `machine:<node>`. Absent:
    /// read from `needs` and the words ([`place_of`]).
    #[serde(rename = "where", default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    /// A page to look at, `<space>/<folder>`: the form is a review, ticked Done once the person has looked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    /// What doing it takes, from [`NEEDS`]: `touch-id`, `1password`, `passkey`, `browser`. Absent: read from the
    /// words ([`needs_of`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FormKind {
    /// One of the options.
    One,
    /// Any number of the options.
    Many,
    /// Yes or no: the options are `Yes` and `No`, in that order.
    YesNo,
    /// The person's own words.
    Text,
    /// A step the person does (create a token, sign in somewhere): one option, `Done`, which they choose (one click,
    /// for a lone step; a box to tick in a form of several), or their own words instead or beside it (sc-10984). Any
    /// app that doesn't know the kind
    /// shows it as a single choice of `Done`, which gives an answer this kind takes.
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormQuestion {
    /// A short label for the question (a chip in the apps, at most 24 characters).
    #[serde(default)]
    pub header: String,
    pub question: String,
    pub kind: FormKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<FormOption>,
    /// The option the asker recommends, by its index: the apps choose it to start with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// What choosing it would look like (a mock-up, a snippet): Markdown shown in a fixed-width box.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
}

/// One question's answer: the options chosen, by index, and the person's own words.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionAnswer {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chosen: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// An answer typed in a session's terminal (Claude Code's Fleetlayer plugin, sc-10596), as its node sends it to the
/// control plane ([`FORM_ANSWER`](crate::link::method::FORM_ANSWER)). It's taken as a message from that session would
/// be: whoever may message the asking session may answer its question, named as the terminal's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalAnswer {
    /// The session whose terminal it was typed in: its tab on the node (`-` for the node's own shell).
    pub caller: String,
    /// The asking session: `<tab or session ID>@<node>`.
    pub to: String,
    pub form_id: String,
    pub version: u32,
    pub answers: Vec<QuestionAnswer>,
    /// Dismiss the question instead of answering it (`answers` empty): it leaves every screen, and its asker is told.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dismiss: bool,
}

/// Who answered: the person, and the device or app they answered from, as the control plane checked them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnsweredBy {
    /// The person's handle.
    pub person: String,
    /// The device's name ("Nathan's iPhone"), or `dashboard`, `web chat` or `terminal`.
    pub from: String,
    pub at: Timestamp,
}

/// A person typing an answer to a form, no content (sc-12196): from the control plane to the session's node
/// ([`FORM_TYPING`](crate::link::method::FORM_TYPING), `session` its tab or ID) and from the node to the form's plugin
/// ([`FORM_TYPING`](crate::ext::method::FORM_TYPING), `session` its ID). `person` is who's typing, by their display name (their handle when they have none).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormTyping {
    pub session: String,
    pub form_id: String,
    pub person: String,
}

/// A person's answer to a form, as the session's node passes it to the form's plugin
/// ([`FORM_ANSWER`](crate::ext::method::FORM_ANSWER)).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormAnswer {
    /// The session it's on.
    pub session_id: String,
    pub form_id: String,
    /// The version the person answered.
    pub version: u32,
    /// One per question, in order; empty for a dismissal.
    pub answers: Vec<QuestionAnswer>,
    pub by: AnsweredBy,
    /// The person dismissed the question rather than answering it: it ends, whatever its version, and its asker is
    /// told who dismissed it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dismiss: bool,
}

/// What became of an answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormAnswered {
    /// It's the form's answer.
    pub taken: bool,
    /// When it wasn't taken: `answered` (someone answered first: `answeredBy` says who), `changed` (the asker
    /// replaced the form: load it again), `withdrawn`, `dismissed`, or `gone` (no such form).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Who answered first, when someone did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_by: Option<AnsweredBy>,
    /// What the person should know about a taken answer, in a sentence for them: its session had ended and was
    /// resumed with the answer, or couldn't be resumed and the answer is kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// A plugin's forms for one of its node's sessions ([`SESSION_FORMS`](crate::ext::method::SESSION_FORMS)): all of
/// them, replacing what it put there before (an empty list takes them all away).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionForms {
    pub session_id: String,
    pub forms: Vec<Form>,
    /// The session's tab, for a session the node no longer lists (it ended before the node restarted): with forms to
    /// show, the node lists it again as ended under this tab, so its questions stay on every screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
}

impl Form {
    /// What's wrong with this form, if anything: the node refuses a form that breaks these, so every app can show
    /// what it gets.
    pub fn problem(&self) -> Option<String> {
        let long = |what: &str, s: &str, max: usize| {
            (s.chars().count() > max).then(|| format!("{what} over {max} characters"))
        };
        if self.id.is_empty()
            || self.id.len() > 64
            || !self.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Some("its id must be 1-64 letters, digits, _ or -".into());
        }
        if self.questions.is_empty() || self.questions.len() > MAX_QUESTIONS {
            return Some(format!("it must ask 1 to {MAX_QUESTIONS} questions"));
        }
        if let Some(p) = self.place.as_deref().and_then(place_problem) {
            return Some(p);
        }
        if let Some(p) = self.page.as_deref().and_then(page_problem) {
            return Some(p);
        }
        if let Some(p) = needs_problem(&self.needs) {
            return Some(p);
        }
        if let Some(p) = [("the title", self.title.as_deref(), 200), ("the topic", self.topic.as_deref(), 40)]
            .into_iter()
            .find_map(|(what, s, max)| long(what, s?, max))
        {
            return Some(p);
        }
        for (i, q) in self.questions.iter().enumerate() {
            let n = i + 1;
            if q.question.trim().is_empty() {
                return Some(format!("question {n} asks nothing"));
            }
            if let Some(p) = long(&format!("question {n}'s header"), &q.header, 24)
                .or_else(|| long(&format!("question {n}"), &q.question, 2000))
            {
                return Some(p);
            }
            let options = q.options.len();
            match q.kind {
                FormKind::Text if options > 0 => return Some(format!("question {n} takes text: it has no options")),
                FormKind::YesNo if options != 2 => return Some(format!("question {n} is yes or no: two options")),
                FormKind::Done if options != 1 => {
                    return Some(format!("question {n} is a step to do: one option, Done"));
                }
                FormKind::One | FormKind::Many if !(2..=MAX_OPTIONS).contains(&options) => {
                    return Some(format!("question {n} needs 2 to {MAX_OPTIONS} options"));
                }
                _ => {}
            }
            if q.recommended.is_some_and(|r| r as usize >= options) {
                return Some(format!("question {n} recommends an option it doesn't have"));
            }
            for o in &q.options {
                if let Some(p) = long("an option's label", &o.label, 80)
                    .or_else(|| long("an option's description", o.description.as_deref().unwrap_or(""), 500))
                    .or_else(|| long("an option's preview", o.preview.as_deref().unwrap_or(""), 4000))
                {
                    return Some(format!("question {n}: {p}"));
                }
            }
        }
        let bytes = serde_json::to_vec(self).map_or(usize::MAX, |b| b.len());
        (bytes > MAX_BYTES).then(|| format!("it's {bytes} bytes, over {MAX_BYTES}"))
    }

    /// What's wrong with `answers` as an answer to this form, if anything.
    pub fn answer_problem(&self, answers: &[QuestionAnswer]) -> Option<String> {
        if let Some(problem) = answers_problem(answers) {
            return Some(problem);
        }
        if answers.len() != self.questions.len() {
            return Some(format!("it answers {} of {} questions", answers.len(), self.questions.len()));
        }
        for (i, (q, a)) in self.questions.iter().zip(answers).enumerate() {
            let n = i + 1;
            let text = a.text.as_deref().is_some_and(|t| !t.trim().is_empty());
            if a.chosen.iter().any(|c| *c as usize >= q.options.len()) {
                return Some(format!("answer {n} chooses an option the question doesn't have"));
            }
            let ok = match q.kind {
                FormKind::Text => text && a.chosen.is_empty(),
                FormKind::One | FormKind::YesNo => (a.chosen.len() == 1 && !text) || (a.chosen.is_empty() && text),
                // Every question takes the person's own words, which no asker can turn off: it's how they redirect
                // an agent (Nathan, 9 Dec 2026).
                FormKind::Many => !a.chosen.is_empty() || text,
                // Done, their words, or both: "done, and the key's in the vault as asked".
                FormKind::Done => !a.chosen.is_empty() || text,
            };
            if !ok {
                return Some(format!("answer {n} doesn't fit its question"));
            }
        }
        None
    }
}

/// What's wrong with `answers` whatever form they answer: more than a form can ask, an option chosen twice, text
/// past its limit. What the control plane checks before it records an answer, without the form.
pub fn answers_problem(answers: &[QuestionAnswer]) -> Option<String> {
    if answers.len() > MAX_QUESTIONS {
        return Some(format!("at most {MAX_QUESTIONS} answers"));
    }
    for (i, a) in answers.iter().enumerate() {
        let n = i + 1;
        if a.chosen.len() > MAX_OPTIONS {
            return Some(format!("answer {n} chooses more than {MAX_OPTIONS} options"));
        }
        if a.chosen.iter().enumerate().any(|(j, c)| a.chosen[..j].contains(c)) {
            return Some(format!("answer {n} chooses an option twice"));
        }
        if a.text.as_deref().is_some_and(|t| t.chars().count() > 8000) {
            return Some(format!("answer {n} is over 8000 characters"));
        }
    }
    None
}

/// Why a form's `where` isn't one Needs you knows: `anywhere`, `desk` or `machine:<node>`.
pub fn place_problem(place: &str) -> Option<String> {
    let node = place.strip_prefix("machine:");
    let ok = match node {
        Some(n) => !n.is_empty() && n.len() <= 64 && n.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)),
        None => place == "anywhere" || place == "desk",
    };
    (!ok).then(|| format!("where must be anywhere, desk or machine:<node>, not {place:?}"))
}

/// What a step can need, for Needs you's filters: Touch ID, 1Password, a passkey, the Mac's browser.
pub const NEEDS: [&str; 4] = ["touch-id", "1password", "passkey", "browser"];

/// Why a form's `needs` won't do: one Needs you doesn't know, or one twice.
pub fn needs_problem(needs: &[String]) -> Option<String> {
    if let Some(n) = needs.iter().find(|n| !NEEDS.contains(&n.as_str())) {
        return Some(format!("needs takes {}, not {n:?}", NEEDS.join(", ")));
    }
    let twice = needs.iter().enumerate().any(|(i, n)| needs[..i].contains(n));
    twice.then(|| "needs names each one once".into())
}

/// What a form needs: what its agent said, or else what its words name (Touch ID, 1Password, a passkey, the Mac's
/// browser). Every app shows the same, so this is the one place the words are read.
pub fn needs_of(f: &Form) -> Vec<String> {
    if !f.needs.is_empty() {
        return f.needs.clone();
    }
    let text = words(f);
    let named = |n: &str| match n {
        "touch-id" => text.contains("touch id"),
        "1password" => text.contains("1password"),
        "passkey" => text.contains("passkey"),
        _ => ["browser", "chrome", "safari"].iter().any(|w| text.contains(w)),
    };
    NEEDS.iter().filter(|n| named(n)).map(|n| n.to_string()).collect()
}

/// Where a form can be done: where its agent said, or else the desk when it needs Touch ID or the browser or its words
/// name the computer, and otherwise anywhere. 1Password and passkeys don't make it the desk: the phone has both.
pub fn place_of(f: &Form) -> String {
    if let Some(p) = &f.place {
        return p.clone();
    }
    const DESK: [&str; 7] =
        ["your mac", "at your desk", "at the desk", "your laptop", "your computer", "terminal", "mac's"];
    let needs = needs_of(f);
    let text = words(f);
    let desk = needs.iter().any(|n| n == "touch-id" || n == "browser") || DESK.iter().any(|w| text.contains(w));
    if desk { "desk" } else { "anywhere" }.to_string()
}

/// A form's title, questions and options, lower-cased, for reading what it needs.
fn words(f: &Form) -> String {
    let mut text = f.title.clone().unwrap_or_default();
    for q in &f.questions {
        text.push('\n');
        text.push_str(&q.question);
        for o in &q.options {
            text.push('\n');
            text.push_str(&o.label);
        }
    }
    text.to_lowercase().replace('\u{2019}', "'")
}

/// Why a form's `page` isn't a page's `<space>/<folder>`.
pub fn page_problem(page: &str) -> Option<String> {
    let ok = page.len() <= 200
        && page.split('/').count() >= 2
        && page.split('/').all(|p| !p.is_empty() && p != ".." && p != ".")
        && page.chars().all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c));
    (!ok).then(|| format!("page must be <space>/<folder>, not {page:?}"))
}

/// One question from `fleetlayer ask`'s flags (or the MCP `ask` tool's fields), as the questions plugin takes it.
#[derive(Debug, Clone, Default)]
pub struct AskFlags {
    pub question: Option<String>,
    pub options: Vec<String>,
    pub many: bool,
    pub text: bool,
    /// A step for the person to do, ticked Done when it's done.
    pub done: bool,
    /// From 1.
    pub recommend: Option<u64>,
    pub header: Option<String>,
    pub title: Option<String>,
    pub priority: Option<String>,
    pub to: Option<String>,
    pub replaces: Option<String>,
    /// `anywhere`, `desk` or `machine:<node>`.
    pub place: Option<String>,
    /// A page to look at, `<space>/<folder>`: the question is a step ticked Done once they've looked.
    pub page: Option<String>,
    /// What doing it takes, from [`NEEDS`].
    pub needs: Vec<String>,
    /// Replace the question in `replaces` even while someone is typing an answer to it (sc-12196).
    pub force: bool,
}

/// The questions plugin's `ask` arguments for [`AskFlags`]: one question, its kind from the flags (no options: yes or
/// no).
pub fn ask_form(a: &AskFlags) -> Result<serde_json::Value, String> {
    use serde_json::json;
    let question = a.question.as_deref().ok_or("what's the question? (or a form)")?;
    if a.many && a.options.is_empty() {
        return Err("many needs the options to choose from".into());
    }
    if a.done && (a.text || a.many || !a.options.is_empty() || a.recommend.is_some()) {
        return Err("done is a step with one checkbox: no options, many, text or recommend".into());
    }
    let done = a.done || (a.page.is_some() && !a.text && !a.many && a.options.is_empty());
    let kind = match (done, a.text, a.options.is_empty(), a.many) {
        (true, ..) => "done",
        (_, true, ..) => "text",
        (_, _, true, _) => "yesNo",
        (_, _, false, true) => "many",
        (_, _, false, false) => "one",
    };
    // A yes-or-no question's options are written out here, so `--recommend 1` can mark Yes.
    let options: Vec<serde_json::Value> = match kind {
        "done" => vec![json!({"label": DONE})],
        "yesNo" => vec![json!({"label": "Yes"}), json!({"label": "No"})],
        _ => a.options.iter().map(|o| json!({"label": o})).collect(),
    };
    let count = options.len();
    let mut q = json!({"question": question, "kind": kind, "options": options});
    if let Some(h) = &a.header {
        q["header"] = json!(h);
    }
    if let Some(r) = a.recommend {
        if r < 1 || r as usize > count {
            return Err(format!("recommend takes an option's number, 1 to {count}"));
        }
        q["options"][(r - 1) as usize]["recommended"] = json!(true);
    }
    let mut v = json!({"questions": [q]});
    for (k, val) in [
        ("title", &a.title),
        ("priority", &a.priority),
        ("to", &a.to),
        ("replaces", &a.replaces),
        ("where", &a.place),
        ("page", &a.page),
    ] {
        if let Some(val) = val {
            v[k] = json!(val);
        }
    }
    if !a.needs.is_empty() {
        v["needs"] = json!(a.needs);
    }
    if a.force {
        v["force"] = json!(true);
    }
    Ok(v)
}

/// A question as an agent asks it (`fleetlayer ask --form`, the MCP `ask` tool, the questions plugin's `ask`), made
/// into the form's shape. The asker marks the option it recommends, `{"label": "…", "recommended": true}`, never by
/// number: a question's `recommended` index counted from 0 where `--recommend` counts from 1, and an agent that wrote
/// 1 for the first option put Recommended on the second (q_54, 8 Dec 2026). So a numbered `recommended` is refused,
/// saying how to write it, and the marked option becomes the form's index.
pub fn ask_input(mut v: serde_json::Value) -> Result<serde_json::Value, String> {
    let Some(questions) = v.get_mut("questions").and_then(|q| q.as_array_mut()) else { return Ok(v) };
    for (i, q) in questions.iter_mut().enumerate() {
        let n = i + 1;
        if q.get("recommended").is_some_and(|r| !r.is_null()) {
            return Err(format!(
                "question {n}: mark the option you recommend instead of numbering it: \
                 \"options\": [{{\"label\": \"…\", \"recommended\": true}}, …]"
            ));
        }
        let mut marked = vec![];
        for (j, o) in q.get_mut("options").and_then(|o| o.as_array_mut()).into_iter().flatten().enumerate() {
            match o.as_object_mut().and_then(|o| o.remove("recommended")) {
                None | Some(serde_json::Value::Bool(false)) => {}
                Some(serde_json::Value::Bool(true)) => marked.push(j),
                Some(_) => return Err(format!("question {n}: an option's recommended is true or false")),
            }
        }
        match marked[..] {
            [] => {}
            [j] => q["recommended"] = serde_json::json!(j),
            _ => return Err(format!("question {n}: recommend one option, not {}", marked.len())),
        }
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_answer_chooses_each_option_once_and_fits_its_bounds() {
        let one = |chosen: Vec<u32>| QuestionAnswer { chosen, text: None };
        assert_eq!(answers_problem(&[one(vec![0, 1])]), None);
        assert!(answers_problem(&[one(vec![1, 1])]).unwrap().contains("twice"));
        assert!(answers_problem(&vec![one(vec![0]); 5]).unwrap().contains("at most 4"));
        assert!(answers_problem(&[one((0..9).collect())]).unwrap().contains("more than 8"));
    }

    use super::*;

    fn form() -> Form {
        Form {
            id: "q_1".into(),
            version: 1,
            plugin: String::new(),
            title: None,
            topic: None,
            priority: None,
            to: None,
            questions: vec![FormQuestion {
                header: "Route".into(),
                question: "Where should notifications go?".into(),
                kind: FormKind::One,
                options: vec![
                    FormOption { label: "Slack".into(), description: None, preview: None },
                    FormOption { label: "Email".into(), description: None, preview: None },
                ],
                recommended: Some(0),
            }],
            asked_at: Timestamp::UNIX_EPOCH,
            expires_at: None,
            place: None,
            page: None,
            needs: vec![],
        }
    }

    #[test]
    fn needs_and_where_come_from_the_agent_else_from_the_words() {
        let said = |q: &str| Form {
            title: None,
            questions: vec![FormQuestion { question: q.into(), ..form().questions[0].clone() }],
            ..form()
        };
        let f = said("Approve the deploy with Touch ID");
        assert_eq!((needs_of(&f), place_of(&f)), (vec!["touch-id".to_string()], "desk".to_string()));
        let f = said("Paste the token into 1Password");
        assert_eq!(
            (needs_of(&f), place_of(&f)),
            (vec!["1password".to_string()], "anywhere".to_string()),
            "the phone has it"
        );
        let f = said("Sign in to the registry in your Mac\u{2019}s browser");
        assert_eq!((needs_of(&f), place_of(&f)), (vec!["browser".to_string()], "desk".to_string()));
        let f = said("Run the migration in your terminal");
        assert_eq!((needs_of(&f), place_of(&f)), (vec![], "desk".to_string()));
        let f = said("Pick a name for the release");
        assert_eq!((needs_of(&f), place_of(&f)), (vec![], "anywhere".to_string()));
        let f = Form {
            needs: vec!["passkey".into()],
            place: Some("machine:mac".into()),
            ..said("Approve it with Touch ID")
        };
        assert_eq!(
            (needs_of(&f), place_of(&f)),
            (vec!["passkey".to_string()], "machine:mac".to_string()),
            "the agent's word wins"
        );
        assert!(Form { needs: vec!["face-id".into()], ..form() }.problem().is_some());
        assert!(Form { needs: vec!["browser".into(), "browser".into()], ..form() }.problem().is_some());
        assert_eq!(Form { needs: vec!["touch-id".into(), "browser".into()], ..form() }.problem(), None);
    }

    #[test]
    fn a_form_is_checked_before_any_app_shows_it() {
        assert_eq!(form().problem(), None);
        let mut f = form();
        f.questions[0].recommended = Some(2);
        assert!(f.problem().unwrap().contains("recommends an option it doesn't have"));
        let mut f = form();
        f.questions[0].options.truncate(1);
        assert!(f.problem().unwrap().contains("2 to 8 options"));
        let mut f = form();
        f.questions = vec![f.questions[0].clone(); 5];
        assert!(f.problem().unwrap().contains("1 to 4 questions"));
        let mut f = form();
        f.id = "q 1".into();
        assert!(f.problem().is_some());
    }

    #[test]
    fn an_answer_fits_its_questions() {
        let f = form();
        let one = |chosen: Vec<u32>, text: Option<&str>| vec![QuestionAnswer { chosen, text: text.map(str::to_owned) }];
        assert_eq!(f.answer_problem(&one(vec![1], None)), None);
        assert_eq!(f.answer_problem(&one(vec![], Some("only weekends"))), None, "their own words");
        assert!(f.answer_problem(&one(vec![0, 1], None)).is_some(), "one choice");
        assert!(f.answer_problem(&one(vec![2], None)).is_some(), "no such option");
        assert!(f.answer_problem(&[]).is_some(), "every question answered");
    }

    #[test]
    fn a_step_takes_done_their_words_or_both() {
        let mut f = form();
        f.questions[0].kind = FormKind::Done;
        assert!(f.problem().unwrap().contains("one option, Done"), "two options");
        f.questions[0].options.truncate(1);
        f.questions[0].recommended = None;
        assert_eq!(f.problem(), None);
        let one = |chosen: Vec<u32>, text: Option<&str>| vec![QuestionAnswer { chosen, text: text.map(str::to_owned) }];
        assert_eq!(f.answer_problem(&one(vec![0], None)), None, "done");
        assert_eq!(f.answer_problem(&one(vec![0], Some("and the key's in"))), None, "done, with words");
        assert_eq!(f.answer_problem(&one(vec![], Some("I can't find the page"))), None, "words only");
        assert!(f.answer_problem(&one(vec![], None)).is_some(), "nothing");
    }

    #[test]
    fn the_done_flag_asks_for_a_step_with_one_checkbox() {
        let flags = AskFlags { question: Some("Create the key".into()), done: true, ..Default::default() };
        let v = ask_form(&flags).unwrap();
        assert_eq!(v["questions"][0]["kind"], "done");
        assert_eq!(v["questions"][0]["options"], serde_json::json!([{"label": "Done"}]));
        let form: Form = serde_json::from_value(serde_json::json!({
            "id": "q_1", "version": 1, "askedAt": "2026-12-08T10:00:00Z", "questions": v["questions"]
        }))
        .unwrap();
        assert_eq!(form.problem(), None);
        let both = AskFlags { options: vec!["a".into(), "b".into()], ..flags };
        assert!(ask_form(&both).unwrap_err().contains("one checkbox"));
    }

    #[test]
    fn the_asker_marks_the_option_it_recommends_and_never_numbers_it() {
        use serde_json::json;
        let marked = json!({"questions": [{"question": "Which?", "kind": "one",
            "options": [{"label": "a"}, {"label": "b", "recommended": true}]}]});
        let v = ask_input(marked).unwrap();
        assert_eq!(v["questions"][0]["recommended"], 1, "the form's index, from 0");
        assert_eq!(v["questions"][0]["options"][1], json!({"label": "b"}), "the mark is taken off");
        let numbered = json!({"questions": [{"question": "Which?", "kind": "one", "recommended": 1,
            "options": [{"label": "a"}, {"label": "b"}]}]});
        let e = ask_input(numbered).unwrap_err();
        assert!(e.contains("question 1") && e.contains(r#""recommended": true"#), "{e}");
        let two = json!({"questions": [{"question": "Which?", "kind": "one",
            "options": [{"label": "a", "recommended": true}, {"label": "b", "recommended": true}]}]});
        assert!(ask_input(two).unwrap_err().contains("one option"));
        // The flag counts from 1, and marks that option.
        let flags = AskFlags {
            question: Some("Which?".into()),
            options: vec!["a".into(), "b".into()],
            recommend: Some(1),
            ..Default::default()
        };
        let v = ask_input(ask_form(&flags).unwrap()).unwrap();
        assert_eq!(v["questions"][0]["recommended"], 0, "--recommend 1 is the first option");
        assert!(ask_form(&AskFlags { recommend: Some(3), ..flags }).unwrap_err().contains("1 to 2"));
    }

    #[test]
    fn a_yes_or_no_question_can_recommend_yes() {
        let flags = AskFlags { question: Some("Ship it today?".into()), recommend: Some(1), ..Default::default() };
        let v = ask_input(ask_form(&flags).unwrap()).unwrap();
        assert_eq!(v["questions"][0]["kind"], "yesNo");
        assert_eq!(v["questions"][0]["recommended"], 0);
        assert_eq!(v["questions"][0]["options"][0]["label"], "Yes");
        assert!(ask_form(&AskFlags { recommend: Some(3), ..flags }).unwrap_err().contains("1 to 2"));
        let null = serde_json::json!({"questions": [{"question": "Ship?", "kind": "yesNo", "recommended": null}]});
        assert!(ask_input(null).is_ok());
    }
}

/// How stale a node's `node.status` may be (it's sent every minute) before its questions count as unread.
pub const STATUS_STALE_MS: i64 = 3 * 60_000;

/// Why a linked node's questions can't be read now (sc-12174). Its questions reach the control plane only through its
/// questions plugin, so a plugin that isn't running or reports a problem, or a node that has stopped reporting, shows
/// no questions without having none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unreadable {
    /// Its `node.status` is older than [`STATUS_STALE_MS`]: when it last reported (milliseconds).
    Silent { since_ms: i64 },
    /// The plugin stopped and the node is starting it again.
    Restarting { reason: Option<String> },
    /// The plugin stopped and the node won't start it again by itself (`State::Broken`).
    Stopped { reason: Option<String> },
    /// The plugin runs but reports a problem.
    Problem(String),
}

impl Unreadable {
    /// The kind, for `--json` readers: `silent`, `restarting`, `stopped` or `problem`.
    pub fn key(&self) -> &'static str {
        match self {
            Unreadable::Silent { .. } => "silent",
            Unreadable::Restarting { .. } => "restarting",
            Unreadable::Stopped { .. } => "stopped",
            Unreadable::Problem(_) => "problem",
        }
    }

    /// Whether its questions come back by themselves (it reports again, or the node restarts the plugin).
    pub fn comes_back(&self) -> bool {
        matches!(self, Unreadable::Silent { .. } | Unreadable::Restarting { .. })
    }

    /// Why, after "Questions on <node> can't be read right now: ", up to the full stop the caller adds: `since` is when
    /// it last reported, in the reader's words ("at 07:12 UTC", "12 min ago"); `fix` says where to restart Fleetlayer
    /// on `node` ("from Machines"). The plugin's own reason (an exit code) isn't for the reader: see [`Self::reason`].
    pub fn words(&self, node: &str, since: &str, fix: &str) -> String {
        match self {
            Unreadable::Silent { .. } => format!("{node} last reported {since}"),
            Unreadable::Restarting { .. } => "its questions plugin stopped, and Fleetlayer is restarting it".into(),
            Unreadable::Stopped { .. } => format!(
                "its questions plugin stopped and won't start again by itself. Restart Fleetlayer on {node} {fix}"
            ),
            Unreadable::Problem(p) => format!("its questions plugin reports: {p}"),
        }
    }

    /// The plugin's own reason for stopping ("exit code 1"), for logs, `--json` and a tooltip.
    pub fn reason(&self) -> Option<&str> {
        match self {
            Unreadable::Restarting { reason } | Unreadable::Stopped { reason } => reason.as_deref(),
            _ => None,
        }
    }
}

/// Why a node's questions can't be read now, from its latest `node.status` reading (`at`, `data`), or None when they
/// can. A node with no questions plugin (or one switched off) has none to read: None.
pub fn questions_unreadable(at: &str, data: &serde_json::Value, now_ms: i64) -> Option<Unreadable> {
    let q = data["plugins"]
        .as_array()?
        .iter()
        .find(|p| p["name"] == "questions" && p["enabled"] != serde_json::Value::Bool(false))?;
    let at = at.parse::<Timestamp>().ok().map(|t| t.as_millisecond());
    if at.is_none_or(|t| now_ms - t > STATUS_STALE_MS) {
        return Some(Unreadable::Silent { since_ms: at.unwrap_or(0) });
    }
    let reason = q["reason"].as_str().filter(|r| !r.is_empty()).map(str::to_string);
    match (q["state"].as_str(), q["problem"].as_str().filter(|p| !p.is_empty())) {
        (Some("running"), None) => None,
        (Some("running"), Some(problem)) => Some(Unreadable::Problem(problem.to_string())),
        (Some("restarting" | "starting"), _) => Some(Unreadable::Restarting { reason }),
        _ => Some(Unreadable::Stopped { reason }),
    }
}

#[cfg(test)]
mod unreadable_tests {
    use super::*;
    use serde_json::json;

    /// A node's questions can't be read when its questions plugin isn't running or reports a problem, or when it
    /// hasn't reported for three minutes; without the plugin (or with it off) there's nothing to read (sc-12174).
    #[test]
    fn a_node_whose_questions_cant_be_read_says_why() {
        let now: i64 = 1_796_299_200_000;
        let at = |ago_ms: i64| Timestamp::from_millisecond(now - ago_ms).unwrap().to_string();
        let why = |ago: i64, q: serde_json::Value| questions_unreadable(&at(ago), &json!({"plugins": [q]}), now);
        let words = |u: Option<Unreadable>| {
            u.map(|u| u.words("mac", "at 11:50 UTC", "from Machines on the dashboard, or restart its service"))
        };
        assert_eq!(why(30_000, json!({"name": "questions", "state": "running"})), None);
        let stopped = why(30_000, json!({"name": "questions", "state": "broken", "reason": "exit code 1"}));
        assert!(stopped.as_ref().is_some_and(|u| !u.comes_back() && u.key() == "stopped"));
        assert_eq!(stopped.as_ref().and_then(Unreadable::reason), Some("exit code 1"));
        assert_eq!(
            words(stopped).as_deref(),
            Some(
                "its questions plugin stopped and won't start again by itself. Restart Fleetlayer on mac from \
                 Machines on the dashboard, or restart its service"
            )
        );
        let restarting = why(30_000, json!({"name": "questions", "state": "restarting"}));
        assert!(restarting.as_ref().is_some_and(Unreadable::comes_back));
        assert_eq!(words(restarting).as_deref(), Some("its questions plugin stopped, and Fleetlayer is restarting it"));
        assert_eq!(
            words(why(30_000, json!({"name": "questions", "state": "running", "problem": "can't reach the store"})))
                .as_deref(),
            Some("its questions plugin reports: can't reach the store")
        );
        let silent = why(10 * 60_000, json!({"name": "questions", "state": "running"}));
        assert_eq!(silent, Some(Unreadable::Silent { since_ms: now - 10 * 60_000 }));
        assert_eq!(words(silent).as_deref(), Some("mac last reported at 11:50 UTC"));
        assert_eq!(why(30_000, json!({"name": "slack", "state": "broken"})), None);
        assert_eq!(why(30_000, json!({"name": "questions", "enabled": false, "state": "broken"})), None);
    }
}
