//! Needs you's Done list (Nathan, 10 Dec: "They can't just be completely hidden forever after I submit"): what the
//! person answered, did, decided or dismissed, newest first, from the control plane's history (`GET /v1/todo/done`,
//! sc-11953). Each opens to what was asked, their answer and when, and a box that follows it up with the session in
//! their own words (`POST /v1/todo/done/<id>/note`, which resumes a session that has ended).
//!
//! A control plane without the history answers 404: then there's no Done list at all, rather than an empty one.

use std::fmt::Write as _;

use serde_json::Value;

use crate::icons::icon;
use crate::names::asker_title;
use crate::views::{self, Ctx, ago, enc, esc};

use super::Kind;

/// One thing done, as the control plane keeps it. On a sealed plane (sc-11953) the words (`title`, `asked`, `answer`,
/// `answer_text`) aren't there: only what kind it was, who asked and when.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Done {
    /// The row's own ID (`d_…`).
    pub id: String,
    /// `question`, `task`, `page`, `approval` or `prompt`.
    pub kind: String,
    /// The Needs you item it was (`form:<node>:<session>:<form>`, `prompt:<node>:<session>`, `ap_…`).
    pub item: String,
    pub title: Option<String>,
    /// A form as it was asked, `{from, verb, to, line}` for an approval, or the prompt as shown.
    pub asked: Value,
    /// A form's answers (one per question: `{chosen, text}`), `{approved}`, `{dismissed: true}`, or a prompt's.
    pub answer: Value,
    pub answer_text: Option<String>,
    pub asked_at: i64,
    pub done_at: i64,
    /// `phone`, `dashboard` or `terminal`.
    pub via: String,
    pub sealed: bool,
    pub node: String,
    pub session_id: String,
    pub session_name: String,
    pub ended: bool,
}

/// The rows of `GET /v1/todo/done` (`{"items": [...]}`, or a bare array), newest first.
pub fn parse(v: &Value) -> Vec<Done> {
    let rows =
        v.as_array().or_else(|| v["items"].as_array()).or_else(|| v["done"].as_array()).cloned().unwrap_or_default();
    let ms = |x: &Value| x.as_i64().or_else(|| x.as_str().and_then(crate::capacity::iso_ms)).unwrap_or(0);
    let s = |x: &Value| x.as_str().unwrap_or_default().to_string();
    let mut o: Vec<Done> =
        rows.iter()
            .filter(|r| r["id"].is_string())
            .map(|r| Done {
                id: s(&r["id"]),
                kind: s(&r["kind"]),
                item: s(&r["item"]),
                title: r["title"].as_str().map(str::to_string),
                asked: r["asked"].clone(),
                answer: r["answer"].clone(),
                answer_text: r["answerText"].as_str().map(str::to_string),
                asked_at: ms(&r["askedAt"]),
                done_at: ms(&r["doneAt"]),
                via: s(&r["via"]),
                sealed: r["sealed"] == true,
                node: s(&r["session"]["node"]),
                session_id: s(&r["session"]["sessionId"]),
                // A sealed row has no name (a tab is a name, and a sealing plane keeps none): its session's short ID.
                session_name: r["session"]["name"].as_str().map(str::to_string).unwrap_or_else(|| {
                    r["session"]["sessionId"].as_str().unwrap_or_default().chars().take(8).collect()
                }),
                ended: r["session"]["ended"] == true,
            })
            .collect();
    o.sort_by_key(|d| std::cmp::Reverse(d.done_at));
    o
}

impl Done {
    /// Its key in the page's address (`?item=done/<id>`).
    pub fn key(&self) -> String {
        format!("done/{}", self.id)
    }

    /// The question card it answered, as the card names it (`data-form`: `<node>/<session>/<form>`), for a form's row.
    /// A card that leaves the page while it's open finds its answer by it, to say it was answered rather than
    /// withdrawn (sc-12965).
    pub fn form(&self) -> Option<String> {
        let form = self.item.strip_prefix("form:")?.rsplit(':').next().filter(|f| !f.is_empty())?;
        Some(format!("{}/{}/{form}", self.node, self.session_id))
    }

    /// What that card says in place of "withdrew this question": "You answered this from your phone."
    pub fn elsewhere(&self) -> String {
        let what = if self.answer["dismissed"] == true {
            "dismissed this"
        } else if matches!(self.kind.as_str(), "task" | "page") {
            "marked this done"
        } else {
            "answered this"
        };
        let place = match self.via.as_str() {
            "phone" => " from your phone",
            "terminal" => " in a terminal",
            "dashboard" => " on the dashboard",
            _ => "",
        };
        format!("You {what}{place}.")
    }

    /// Which of the filter bar's kinds it was.
    pub fn filter_kind(&self) -> Kind {
        match self.kind.as_str() {
            "task" | "page" => Kind::Tasks,
            "approval" => Kind::Approvals,
            _ => Kind::Questions,
        }
    }

    pub(super) fn who(&self) -> String {
        format!("{}@{}", self.session_name, self.node)
    }

    /// The kind in a word, for a sealed row's title ("Question from api-refactor").
    fn kind_word(&self) -> &'static str {
        match self.kind.as_str() {
            "task" | "page" => "Task",
            "approval" => "Request",
            _ => "Question",
        }
    }

    /// Its row's title: the one kept, else what an approval asked, else the kind and who asked.
    pub(super) fn title(&self) -> String {
        self.title
            .clone()
            .filter(|t| !t.trim().is_empty())
            .or_else(|| self.asked["line"].as_str().map(str::to_string))
            .map(|t| super::cut(super::first_line(&t)))
            .unwrap_or_else(|| format!("{} from {}", self.kind_word(), self.session_name))
    }

    /// The title as the page shows it: a sealed row's session ID is set in mono.
    fn title_html(&self) -> String {
        if self.sealed && self.title.is_none() {
            return format!(r#"{} from <span class="mono">{}</span>"#, self.kind_word(), esc(&self.session_name));
        }
        esc(&self.title())
    }

    /// Who asked, as every row says it; a sealed row's session is its short ID, in mono.
    fn who_html(&self) -> String {
        if !self.sealed {
            return asker_title(&self.who());
        }
        format!(
            r#"<span class="named"><span class="nm mono">{}</span> <span class="on">on <span class="mach">{}</span></span></span>"#,
            esc(&self.session_name),
            esc(&self.node)
        )
    }

    /// Its kind's icon, as the waiting list draws it (craftsman, 10 Dec: Done's rows kept one tick for all, the
    /// tasks' icon), on a quiet tile: the Done tab already says they're answered.
    fn tile(&self) -> String {
        let name = match self.kind.as_str() {
            "task" | "page" => "circle-check",
            "approval" => "key",
            "prompt" if self.asked["kind"] == "permission" => "hand-stop",
            _ => "help-circle",
        };
        views::tile(name, "")
    }

    /// What the filter box matches: the title, who asked, what was asked and the answer, in lower case.
    pub fn find(&self) -> String {
        let mut o = vec![self.title(), self.who()];
        for q in self.asked["questions"].as_array().into_iter().flatten() {
            o.extend(["header", "question"].iter().filter_map(|k| q[*k].as_str().map(str::to_string)));
            o.extend(
                q["options"].as_array().into_iter().flatten().filter_map(|x| x["label"].as_str()).map(str::to_string),
            );
        }
        o.extend(self.answer_text.clone());
        o.join(" ").split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
    }

    /// The list's row: its kind's icon, quiet, the title and who asked (no time, as no row has one: the card says when).
    pub fn row(&self, current: bool, shown: bool) -> String {
        format!(
            r#"<a class="todo-row is-done" role="listitem" data-find="{}" href="/needs-you?item={}" data-kind="{}" data-needs="" data-view="done"{}{}>{}<span class="todo-text"><span class="todo-title">{}</span><span class="todo-who">{}</span></span>{}</a>"#,
            esc(&self.find()),
            esc(&enc(&self.key())),
            self.filter_kind().key(),
            if current { r#" aria-current="true""# } else { "" },
            if shown { "" } else { " hidden" },
            self.tile(),
            self.title_html(),
            self.who_html(),
            icon("chevron-right"),
        )
    }

    /// The card: what was asked and the answer, when and from where, then the box that follows it up.
    pub fn card(&self, can: Result<(), &str>, c: &Ctx) -> String {
        let mut o = format!(r#"<div class="todo-from"><span>{}</span>"#, self.who_html());
        if !self.ended {
            let _ = write!(
                o,
                r#"<a class="btn btn-sm btn-ghost" href="/sessions/{}/{}">Open session</a>"#,
                esc(&enc(&self.node)),
                esc(&enc(&self.session_id))
            );
        }
        let _ = write!(o, r#"</div><section class="todo-done"><h2>{}</h2>"#, self.title_html());
        if self.sealed {
            o.push_str(r#"<p class="todo-done-sealed">Its words are sealed to your devices.</p>"#);
        } else {
            o.push_str(&self.asked_and_answered());
        }
        let _ = write!(o, r#"<p class="todo-done-when">{}</p></section>"#, esc(&self.when(c.now)));
        o.push_str(&self.follow_up(can, c));
        o
    }

    /// Each question with what he chose and his words, or what a request asked and whether he let it.
    fn asked_and_answered(&self) -> String {
        let mut o = String::new();
        let answers = self.answer.as_array();
        if let Some(qs) = self.asked["questions"].as_array() {
            for (i, q) in qs.iter().enumerate() {
                let a = answers.and_then(|a| a.get(i));
                let _ =
                    write!(o, r#"<div class="todo-done-q"><p>{}</p>"#, esc(q["question"].as_str().unwrap_or_default()));
                // A form's answer chooses by `chosen`; a prompt's by `pick` or `picks` (sc-11953).
                let picked: Vec<u64> = a
                    .map(|a| {
                        let list = |k: &str| {
                            a[k].as_array().into_iter().flatten().filter_map(Value::as_u64).collect::<Vec<_>>()
                        };
                        [list("chosen"), list("picks"), a["pick"].as_u64().into_iter().collect()].concat()
                    })
                    .unwrap_or_default();
                let labels: Vec<&str> =
                    picked.iter().filter_map(|&n| q["options"][n as usize]["label"].as_str()).collect();
                if !labels.is_empty() && q["kind"] != "done" {
                    let _ = write!(o, r#"<p class="todo-done-a">{}</p>"#, esc(&labels.join(", ")));
                }
                if let Some(t) = a.and_then(|a| a["text"].as_str()).filter(|t| !t.trim().is_empty()) {
                    let _ = write!(o, r#"<blockquote class="todo-done-words">{}</blockquote>"#, esc(t.trim()));
                }
                o.push_str("</div>");
            }
        } else if let Some(line) = self.asked["line"].as_str().or_else(|| self.asked.as_str()) {
            let _ = write!(o, r#"<div class="todo-done-q"><p>{}</p></div>"#, esc(line));
        }
        if o.is_empty()
            && let Some(t) = &self.answer_text
        {
            let _ = write!(o, r#"<blockquote class="todo-done-words">{}</blockquote>"#, esc(t));
        }
        o
    }

    /// "Answered from your phone 2 h ago", "Approved 5 min ago", "Dismissed yesterday".
    fn when(&self, now: i64) -> String {
        let what = if self.answer["dismissed"] == true {
            "Dismissed"
        } else if let Some(yes) = self.answer["approved"].as_bool() {
            if yes { "Approved" } else { "Denied" }
        } else if matches!(self.kind.as_str(), "task" | "page") {
            "Done"
        } else {
            "Answered"
        };
        let from = match self.via.as_str() {
            "phone" => " from your phone",
            "terminal" => " in a terminal",
            _ => "",
        };
        format!("{what}{from} {}", ago(self.done_at, now))
    }

    /// The box under it: his words to the session as a follow-up, which resumes it when it has ended. It stays on
    /// this item once sent (`data-stay`): there's no next one to go to.
    fn follow_up(&self, can: Result<(), &str>, c: &Ctx) -> String {
        if can.is_err() {
            return String::new();
        }
        let dom = format!("todo-{}", crate::questions::dom_id(&self.key()));
        format!(
            r#"<form class="todo-say" data-stay data-keep="{dom}-say" method="post" action="/_/todo/done/{}/note"><input type="hidden" name="csrf" value="{}"><label class="sr-only" for="{dom}-say">Follow up with {}</label><div class="box"><textarea id="{dom}-say" name="text" rows="2" maxlength="100000" placeholder="{}" required></textarea>{}</div><p class="todo-say-note" role="status" aria-live="polite"></p></form>"#,
            esc(&enc(&self.id)),
            esc(c.csrf),
            esc(&self.session_name),
            if self.ended { "Follow up: it picks up where it left off" } else { "Follow up with the agent" },
            crate::questions::send_arrow(""),
        )
    }
}
