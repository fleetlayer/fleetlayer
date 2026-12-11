//! The questions this node's agents asked, kept in one file in the plugin's state directory, and the rules the model
//! of questions checks (`fleetlayer-models` `questions`): only the open version's first answer is taken, and it's on
//! disk before the device is told "taken"; a question once answered, withdrawn or dismissed never opens again; the
//! answer goes to the session with the question's own delivery ID, so the node hands it over once.
//!
//! A question outlives its session (Nathan, 8 Dec 2026: "definitely dont close questions if the session closes"):
//! only its asker withdrawing it or a person dismissing it ends it unanswered. Nothing here ends a question because its
//! session ended, closed or its node restarted; an answer to one whose session is gone resumes that session.

use std::collections::BTreeMap;
use std::path::PathBuf;

use fleetlayer_protocol::forms::{
    AnsweredBy, DONE, Form, FormAnswer, FormAnswered, FormKind, FormOption, FormQuestion, QuestionAnswer,
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The most questions one session keeps open at once (the node's limit on one plugin's forms).
pub const MAX_OPEN: usize = 8;
/// How long an answered or withdrawn question stays, for `status`.
const KEEP_ENDED_SECS: i64 = 7 * 24 * 3600;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "state")]
pub enum State {
    Open,
    Answered {
        version: u32,
        answers: Vec<QuestionAnswer>,
        by: AnsweredBy,
        /// The answer reached the session (or the node said it took it already), or a resume of the session that had
        /// ended carried it as its first prompt.
        sent: bool,
        /// The session had ended when the answer came: when its resume was asked, and why it failed if it did.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume: Option<Resume>,
        /// A send of it is under way (written before it's asked): still set after a restart, that send may have
        /// arrived, so a session that has ended since isn't resumed with it again.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        sending: bool,
        /// Its words came sealed to this node (sc-12477): they reach the session only on this node, never in a
        /// resume through the control plane ([`resume_prompt`]).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        sealed: bool,
    },
    /// The asker withdrew it (`fleetlayer ask cancel`). Nothing else withdraws a question.
    Withdrawn {
        at: Timestamp,
    },
    /// A person dismissed it rather than answer it; the asker is told, once.
    Dismissed {
        by: AnsweredBy,
        sent: bool,
    },
}

/// A resume of an ended session, asked so that it gets its answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Resume {
    pub at: Timestamp,
    /// Why it couldn't be resumed (its node doesn't know where it worked, access control refused it): the answer is
    /// kept, and sent as a message if the session comes back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Question {
    /// The asking session's name, `<tab>@<node>`, as the control plane recorded it.
    pub asker: String,
    pub session_id: String,
    pub form: Form,
    pub state: State,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Book {
    /// When this file was started (milliseconds): part of every answer's delivery ID, so questions numbered again after
    /// the file was lost never share an ID with one the node remembers.
    #[serde(default)]
    epoch: i64,
    next: u64,
    questions: BTreeMap<String, Question>,
}

/// What an agent asks (`fleetlayer ask`, the `ask` tool).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Ask {
    pub questions: Vec<FormQuestion>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub topic: Option<String>,
    #[serde(default)]
    pub priority: Option<String>,
    /// The handle of the one person who may answer.
    #[serde(default)]
    pub to: Option<String>,
    /// The ID of an open question of this session's that this one replaces (its version goes up).
    #[serde(default)]
    pub replaces: Option<String>,
    /// Where the person can do it: `anywhere`, `desk` or `machine:<node>`.
    #[serde(rename = "where", default)]
    pub place: Option<String>,
    /// A page to look at, `<space>/<folder>`.
    #[serde(default)]
    pub page: Option<String>,
    /// What doing it takes: `touch-id`, `1password`, `passkey`, `browser`.
    #[serde(default)]
    pub needs: Vec<String>,
}

pub struct Store {
    path: PathBuf,
    book: Book,
}

impl Store {
    /// The questions in `dir`. A file that's there but can't be read is an error: starting empty would lose answers
    /// already taken.
    pub fn open(dir: PathBuf) -> anyhow::Result<Store> {
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("questions.json");
        let book = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Book { epoch: Timestamp::now().as_millisecond(), ..Book::default() }
            }
            Err(e) => anyhow::bail!("{}: {e}", path.display()),
        };
        Ok(Store { path, book })
    }

    fn save(&self) -> anyhow::Result<()> {
        let tmp = self.path.with_extension("json.tmp");
        {
            use std::io::Write;
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(&serde_json::to_vec(&self.book)?)?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }

    /// Ask, or replace an open question of the same session. The question as it now stands.
    pub fn ask(&mut self, asker: &str, session_id: &str, mut a: Ask, now: Timestamp) -> Result<Question, String> {
        // A person's handle, however the agent wrote it (`@dana`, `person:dana`); anything else would notify nobody.
        if let Some(to) = &a.to {
            let h = to.trim().trim_start_matches('@');
            let h = h.strip_prefix("person:").unwrap_or(h);
            let ok = !h.is_empty()
                && h.len() <= 64
                && h.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
            if !ok {
                return Err(format!("--to takes a person's handle (dana), not {to:?}"));
            }
            a.to = Some(h.to_string());
        }
        for q in &mut a.questions {
            // Yes or no needs no options from the agent.
            if q.kind == FormKind::YesNo && q.options.is_empty() {
                q.options =
                    ["Yes", "No"].map(|l| FormOption { label: l.into(), description: None, preview: None }).into();
            }
            // A step's one option is always Done, whatever the agent wrote (sc-10984).
            if q.kind == FormKind::Done {
                q.options = vec![FormOption { label: DONE.into(), description: None, preview: None }];
                q.recommended = None;
            }
        }
        let (id, version, asked_at) = match &a.replaces {
            Some(id) => match self.book.questions.get(id) {
                // A new version keeps its place: when it was first asked.
                Some(q) if q.session_id == session_id && q.state == State::Open => {
                    (id.clone(), q.form.version + 1, q.form.asked_at)
                }
                Some(q) if q.session_id == session_id => return Err(format!("question {id} isn't open any more")),
                _ => return Err(format!("this session has no question {id}")),
            },
            None => {
                let open = self.open_of(session_id).len();
                if open >= MAX_OPEN {
                    return Err(format!(
                        "this session has {open} open questions, the most it may: withdraw one (`fleetlayer ask cancel`)"
                    ));
                }
                (format!("q_{}", self.book.next + 1), 1, now)
            }
        };
        let form = Form {
            id: id.clone(),
            version,
            plugin: String::new(),
            title: a.title,
            topic: a.topic,
            priority: a.priority,
            to: a.to,
            questions: a.questions,
            asked_at,
            expires_at: None,
            place: a.place,
            page: a.page,
            needs: a.needs,
        };
        if let Some(problem) = form.problem() {
            return Err(problem);
        }
        let q = Question { asker: asker.into(), session_id: session_id.into(), form, state: State::Open };
        let before = self.book.questions.insert(id.clone(), q.clone());
        let next = self.book.next;
        if a.replaces.is_none() {
            self.book.next += 1;
        }
        if let Err(e) = self.save() {
            self.book.next = next;
            match before {
                Some(b) => self.book.questions.insert(id, b),
                None => self.book.questions.remove(&id),
            };
            return Err(format!("couldn't record the question: {e}"));
        }
        Ok(q)
    }

    /// Withdraw an open question of the session's.
    pub fn cancel(&mut self, session_id: &str, id: &str, now: Timestamp) -> Result<(), String> {
        match self.book.questions.get_mut(id) {
            Some(q) if q.session_id == session_id && q.state == State::Open => {
                q.state = State::Withdrawn { at: now };
                self.save().map_err(|e| {
                    if let Some(q) = self.book.questions.get_mut(id) {
                        q.state = State::Open;
                    }
                    format!("couldn't record it: {e}")
                })
            }
            Some(q) if q.session_id == session_id => Err(format!("question {id} isn't open any more")),
            _ => Err(format!("this session has no question {id}")),
        }
    }

    /// A person's answer (or dismissal), from the node. An answer is taken only for the open version, a dismissal for
    /// any, and only once it's on disk.
    pub fn answer(&mut self, a: &FormAnswer) -> FormAnswered {
        let refused = |reason: &str, by: Option<AnsweredBy>| FormAnswered {
            taken: false,
            reason: Some(reason.into()),
            answered_by: by,
            note: None,
        };
        let Some(q) = self.book.questions.get_mut(&a.form_id).filter(|q| q.session_id == a.session_id) else {
            return refused("gone", None);
        };
        match &q.state {
            State::Answered { by, .. } => return refused("answered", Some(by.clone())),
            State::Dismissed { by, .. } => return refused("dismissed", Some(by.clone())),
            State::Withdrawn { .. } => return refused("withdrawn", None),
            State::Open if !a.dismiss && a.version != q.form.version => return refused("changed", None),
            State::Open => {}
        }
        // The node checks `to` against the form it shows; this is the form as it stands, which a replacement may have
        // given a `to` the node doesn't show yet.
        if q.form.to.as_deref().is_some_and(|to| to != a.by.person) {
            return refused("this question is for someone else", None);
        }
        q.state = if a.dismiss {
            State::Dismissed { by: a.by.clone(), sent: false }
        } else {
            if let Some(problem) = q.form.answer_problem(&a.answers) {
                return refused(&problem, None);
            }
            State::Answered {
                version: a.version,
                answers: a.answers.clone(),
                by: a.by.clone(),
                sent: false,
                resume: None,
                sending: false,
                sealed: a.sealed,
            }
        };
        if let Err(e) = self.save() {
            if let Some(q) = self.book.questions.get_mut(&a.form_id) {
                q.state = State::Open;
            }
            tracing::warn!("couldn't record an answer to {}: {e}", a.form_id);
            return refused("this node couldn't record the answer: try again", None);
        }
        FormAnswered { taken: true, reason: None, answered_by: None, note: None }
    }

    /// The answer to `id` (or the news it was dismissed) reached its session.
    pub fn sent(&mut self, id: &str) {
        let Some(q) = self.book.questions.get_mut(id) else { return };
        match &mut q.state {
            State::Answered { sent, .. } | State::Dismissed { sent, .. } => *sent = true,
            _ => return,
        }
        if let Err(e) = self.save() {
            tracing::warn!("couldn't note that {id}'s answer was sent: {e}");
        }
    }

    /// A resume of `id`'s session was asked, to carry its answer: carried (`error` none: sent, at most once, as a
    /// message is when the node can't say whether it arrived), or refused with why (kept, sent if the session comes
    /// back).
    pub fn resumed(&mut self, id: &str, at: Timestamp, error: Option<String>) {
        let Some(Question { state: State::Answered { sent, resume, .. }, .. }) = self.book.questions.get_mut(id) else {
            return;
        };
        *sent |= error.is_none();
        *resume = Some(Resume { at, error });
        if let Err(e) = self.save() {
            tracing::warn!("couldn't note {id}'s resume: {e}");
        }
    }

    /// A send of `id`'s answer starts (`true`, on disk before it's asked) or has its outcome (`false`). False when it
    /// couldn't be written: then the send isn't made.
    pub fn sending(&mut self, id: &str, on: bool) -> bool {
        let Some(Question { state: State::Answered { sending, .. }, .. }) = self.book.questions.get_mut(id) else {
            return true;
        };
        if *sending == on {
            return true;
        }
        *sending = on;
        match self.save() {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!("couldn't note {id}'s send: {e}");
                false
            }
        }
    }

    /// The tab of the session that asked `id`, as the control plane named it when it asked.
    pub fn tab_of(&self, session_id: &str) -> Option<String> {
        let q = self.book.questions.values().filter(|q| q.session_id == session_id).max_by_key(|q| q.form.asked_at)?;
        q.asker.rsplit_once('@').map(|(tab, _)| tab.to_string())
    }

    /// The delivery ID of `id`'s answer: the same on every retry, never another question's.
    pub fn delivery_id(&self, id: &str) -> String {
        format!("answer-{}-{id}", self.book.epoch)
    }

    pub fn get(&self, id: &str) -> Option<&Question> {
        self.book.questions.get(id)
    }

    /// Answers (and dismissals) taken but not yet sent: after a restart, a send that failed, or a resume that was
    /// refused (sent as a message if the session comes back).
    pub fn unsent(&self) -> Vec<String> {
        self.book
            .questions
            .iter()
            .filter(|(_, q)| {
                matches!(q.state, State::Answered { sent: false, .. } | State::Dismissed { sent: false, .. })
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Answers kept because their session had ended and couldn't be resumed: waiting for it, not a problem of this
    /// plugin's.
    pub fn waiting_for_session(&self) -> Vec<String> {
        self.book
            .questions
            .iter()
            .filter(|(_, q)| {
                matches!(&q.state, State::Answered { sent: false, resume: Some(Resume { error: Some(_), .. }), .. })
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// The session's open questions, as forms, oldest first.
    pub fn open_of(&self, session_id: &str) -> Vec<Form> {
        let mut forms: Vec<Form> = self
            .book
            .questions
            .values()
            .filter(|q| q.session_id == session_id && q.state == State::Open)
            .map(|q| q.form.clone())
            .collect();
        forms.sort_by_key(|f| f.asked_at);
        forms
    }

    /// Every session with an open question.
    pub fn sessions(&self) -> Vec<String> {
        let mut s: Vec<String> =
            self.book.questions.values().filter(|q| q.state == State::Open).map(|q| q.session_id.clone()).collect();
        s.sort();
        s.dedup();
        s
    }

    /// The session's questions, for `status`: open ones and those that ended in the last week. Drops older ones.
    pub fn status(&mut self, session_id: &str, now: Timestamp) -> Value {
        let old = |q: &Question| match &q.state {
            State::Answered { by, sent: true, .. } | State::Dismissed { by, sent: true } => {
                now.duration_since(by.at).as_secs() > KEEP_ENDED_SECS
            }
            State::Withdrawn { at } => now.duration_since(*at).as_secs() > KEEP_ENDED_SECS,
            _ => false,
        };
        let before = self.book.questions.len();
        self.book.questions.retain(|_, q| !old(q));
        if self.book.questions.len() != before
            && let Err(e) = self.save()
        {
            tracing::warn!("couldn't drop old questions: {e}");
        }
        let list: Vec<Value> =
            self.book.questions.values().filter(|q| q.session_id == session_id).map(status_of).collect();
        json!({"questions": list})
    }
}

/// One question for `status`.
pub fn status_of(q: &Question) -> Value {
    let f = &q.form;
    let mut v = json!({"id": f.id, "version": f.version, "title": f.title, "to": f.to, "askedAt": f.asked_at});
    match &q.state {
        State::Open => v["state"] = json!("open"),
        State::Withdrawn { at } => (v["state"], v["withdrawnAt"]) = (json!("withdrawn"), json!(at)),
        State::Dismissed { by, .. } => (v["state"], v["dismissedBy"]) = (json!("dismissed"), json!(by)),
        State::Answered { by, sent, resume, .. } => {
            (v["state"], v["answeredBy"], v["answer"]) = (json!("answered"), json!(by), json!(answer_lines(q)));
            if let Some(r) = resume {
                v["resumedAt"] = json!(r.at);
                if let Some(e) = &r.error {
                    v["resume"] = json!(format!(
                        "its session had ended and couldn't be resumed ({e}): the answer is kept, and sent if the \
                         session comes back"
                    ));
                }
            }
            v["sent"] = json!(sent);
        }
    }
    v
}

/// The answer as the asking session reads it: one line per question, the options by their labels.
pub fn answer_lines(q: &Question) -> Vec<String> {
    let State::Answered { answers, .. } = &q.state else { return vec![] };
    q.form
        .questions
        .iter()
        .zip(answers)
        .map(|(question, a)| {
            let mut parts: Vec<String> =
                a.chosen.iter().filter_map(|c| question.options.get(*c as usize)).map(|o| o.label.clone()).collect();
            let words = a.text.as_deref().map(str::trim).filter(|t| !t.is_empty());
            // A step answered only in words isn't done (they wrote without pressing Done): say so, so the agent doesn't take it as done.
            if question.kind == FormKind::Done && a.chosen.is_empty() && words.is_some() {
                parts.push("not done yet".into());
            }
            if let Some(t) = words {
                parts.push(own_words(t));
            }
            format!("{} → {}", question.question.trim(), parts.join("; "))
        })
        .collect()
}

/// The person's own words: on the line when they're one line, else each line quoted under it ("> "), so no line of the
/// message the session is typed starts with what it would take as a command (`/`, `!`) and the answer stays readable.
fn own_words(text: &str) -> String {
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    if lines.len() < 2 {
        return format!("in their own words: {text}");
    }
    let quoted: Vec<String> =
        lines.iter().map(|l| if l.is_empty() { "  >".to_string() } else { format!("  > {l}") }).collect();
    format!("in their own words:\n{}", quoted.join("\n"))
}

/// The message the asking session gets: its answer, or that a person dismissed it.
/// The first prompt of an ended session resumed to hear the answer to `q`, when the answer came sealed to this node
/// (sc-12477); None for one that didn't, which resumes with the answer itself ([`answer_message`]). A resume crosses
/// the control plane, so it says only who answered which question, and the agent reads the words here with
/// `fleetlayer ask status <id>`.
pub fn sealed_resume_prompt(q: &Question) -> Option<String> {
    let State::Answered { by, sealed: true, .. } = &q.state else { return None };
    let what = q.form.title.as_deref().map(|t| format!(" (\"{t}\")")).unwrap_or_default();
    Some(format!(
        "Your question {}{what} was answered by {} from {} after this session ended. The answer was sealed to this \
         machine, so it isn't in this message: read it with `fleetlayer ask status {}`.",
        q.form.id, by.person, by.from, q.form.id
    ))
}

pub fn answer_message(q: &Question) -> String {
    if let State::Dismissed { by, .. } = &q.state {
        let what = q.form.title.as_deref().map(|t| format!(" (\"{t}\")")).unwrap_or_default();
        return format!(
            "Your question {}{what} was dismissed by {} from {}: they won't answer it. Ask again if you still need it.",
            q.form.id, by.person, by.from
        );
    }
    let State::Answered { by, version, .. } = &q.state else { return String::new() };
    let what = q.form.title.as_deref().map(|t| format!(" (\"{t}\")")).unwrap_or_default();
    let replaced = if *version > 1 { format!(", version {version}") } else { String::new() };
    let mut text =
        format!("Your question {}{what}{replaced} was answered by {} from {}:", q.form.id, by.person, by.from);
    for line in answer_lines(q) {
        text.push_str("\n- ");
        text.push_str(&line);
    }
    text
}
