//! Needs you (sc-11407, from sc-11390): everything waiting on the signed-in person in one list, in the order it was asked.
//! It replaced the Questions and Approvals pages. Four kinds: the questions agents ask without stopping and the steps
//! they leave for the person (`fleetlayer ask`, `--done`: a plugin's forms on the session, `crate::questions`),
//! sessions stopped on a harness question or permission prompt, and requests waiting for the person's approval.
//!
//! Each row is a title and who asked; the selected one opens beside the list (on its own on a phone) with the card
//! that answers it, the same card the session page shows. No times on rows and no explaining lines (Nathan, 8 Dec).

use std::fmt::Write as _;

use fleetlayer_protocol::forms::{Form, FormKind};

use crate::icons::icon;
use crate::model::Approval;
use crate::names::{asker_title, session_title};
use crate::questions::{Item, Waiting, form_card};
use crate::views::{self, Ctx, enc, esc};

/// One thing waiting on the person.
pub enum Entry<'a, 'b> {
    Asked(&'b Waiting<'a>),
    Approval(&'b Approval),
}

impl Entry<'_, '_> {
    /// Its key in the page's address (`?item=`) and for the live view.
    pub fn key(&self) -> String {
        match self {
            Entry::Asked(w) => w.key(),
            Entry::Approval(a) => format!("approval/{}", a.id),
        }
    }

    /// When it was asked (ms), for the order.
    fn at(&self) -> i64 {
        match self {
            Entry::Asked(w) => w.at,
            Entry::Approval(a) => a.created_at,
        }
    }

    /// Its icon: a question, a step to do, a stopped session or a request.
    fn tile(&self) -> String {
        match self {
            Entry::Asked(w) => match &w.item {
                Item::Form(f) if is_step(f) => views::tile("circle-check", ""),
                Item::Form(_) => views::tile("help-circle", "warn"),
                // A session stopped on its harness's question is a question; on a permission prompt, a request.
                Item::Prompt(_) if w.session.prompt_kind() == Some("permission") => views::tile("hand-stop", "warn"),
                Item::Prompt(_) => views::tile("help-circle", "warn"),
            },
            Entry::Approval(_) => views::tile("key", "accent"),
        }
    }

    /// Its row's title, short: the asker's title, else the question's label, else its first line.
    fn title(&self) -> String {
        match self {
            Entry::Asked(w) => match &w.item {
                Item::Form(f) => esc(&form_title(f)),
                Item::Prompt(_) => esc(&w.session.prompt_line().unwrap_or_else(|| "It's stopped for you".into())),
            },
            Entry::Approval(a) => ask_title(a),
        }
    }

    /// Who asked: a session's name with its computer, or whoever sent the request.
    fn who(&self) -> String {
        match self {
            Entry::Asked(w) => session_title(w.session),
            Entry::Approval(a) => asker_title(&a.from),
        }
    }
}

/// What a request asks ("Wants to use laptop's browser"), its exact terms on hover.
fn ask_title(a: &Approval) -> String {
    format!(
        r#"<span title="{}">{}</span>"#,
        esc(&format!("{} {} {}", a.from, a.verb, a.to)),
        crate::names::parts_html(&fleetlayer_protocol::plain::ask_predicate_parts(&a.verb, &a.to))
    )
}

/// A form that's a step for the person to do (`--done`), not a question.
fn is_step(f: &Form) -> bool {
    !f.questions.is_empty() && f.questions.iter().all(|q| q.kind == FormKind::Done)
}

/// How long a row's title may run before it's cut, in characters.
const TITLE_MAX: usize = 90;

/// A form's short title: the one its asker gave, else its first question's label when it's more than one word, else
/// that question's first line (one word, "Version", says nothing in a list).
pub fn form_title(f: &Form) -> String {
    if let Some(t) = f.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        return cut(first_line(t));
    }
    let Some(q) = f.questions.first() else { return "Question".into() };
    if q.header.split_whitespace().count() > 1 {
        return q.header.trim().to_string();
    }
    cut(first_line(&q.question))
}

fn first_line(s: &str) -> &str {
    s.trim().lines().next().unwrap_or("").trim()
}

fn cut(s: &str) -> String {
    if s.chars().count() <= TITLE_MAX {
        return s.to_string();
    }
    let mut o: String = s.chars().take(TITLE_MAX).collect();
    if let Some(sp) = o.rfind(' ') {
        o.truncate(sp);
    }
    o.push('…');
    o
}

/// Everything waiting, in the order it was asked.
pub fn entries<'a, 'b>(waiting: &'b [Waiting<'a>], approvals: &'b [&'b Approval]) -> Vec<Entry<'a, 'b>> {
    let mut all: Vec<Entry> =
        waiting.iter().map(Entry::Asked).chain(approvals.iter().map(|a| Entry::Approval(a))).collect();
    all.sort_by_key(|e| e.at());
    all
}

/// The page: the heading, the list, and the selected entry beside it (the first when none is chosen). `selected` is
/// the address's `?item=`; one that's gone (answered elsewhere) falls back to the first.
pub fn page(entries: &[Entry<'_, '_>], selected: Option<&str>, can: Result<(), &str>, c: &Ctx) -> String {
    let mut o = String::from(r#"<div class="page-head"><h1>Needs you</h1></div>"#);
    if entries.is_empty() {
        o.push_str(&crate::first_run::quiet(crate::first_run::todo::TITLE));
        return o;
    }
    let chosen = selected.and_then(|k| entries.iter().position(|e| e.key() == k));
    let sel = chosen.unwrap_or(0);
    let _ = write!(
        o,
        r#"<div class="todo{}"><div class="todo-list" role="list">"#,
        if chosen.is_some() { " has-sel" } else { "" }
    );
    for (i, e) in entries.iter().enumerate() {
        let _ = write!(
            o,
            r#"<a class="todo-row" role="listitem" href="/needs-you?item={}"{}>{}<span class="todo-text"><span class="todo-title">{}</span><span class="todo-who">{}</span></span>{}</a>"#,
            esc(&enc(&e.key())),
            if i == sel { r#" aria-current="true""# } else { "" },
            e.tile(),
            e.title(),
            e.who(),
            icon("chevron-right"),
        );
    }
    o.push_str("</div>");
    let _ = write!(
        o,
        r#"<div class="todo-pane"><a class="todo-back" href="/needs-you">{}Needs you</a>{}</div></div>"#,
        icon("chevron-right"),
        detail(&entries[sel], can, c)
    );
    o
}

/// The selected entry in full: who asked, then the card that answers it.
fn detail(e: &Entry<'_, '_>, can: Result<(), &str>, c: &Ctx) -> String {
    match e {
        Entry::Asked(w) => {
            let x = w.session;
            let href = format!("/sessions/{}/{}", enc(&x.node), enc(&x.session_id));
            let card = match &w.item {
                Item::Form(f) => form_card(x, f, c.csrf, can, c.now),
                Item::Prompt(_) => {
                    let base = format!("/_/sessions/{}/{}", enc(&x.node), enc(&x.session_id));
                    let dom = format!("todo-{}", crate::questions::dom_id(&w.key()));
                    format!(
                        r#"<div data-keep="{}">{}</div>"#,
                        esc(&w.key()),
                        crate::prompt::card_as(x, &base, c.csrf, can, &dom)
                    )
                }
            };
            format!(
                r#"<div class="todo-from"><span>{}</span><a class="btn btn-sm btn-ghost" href="{href}">Open session</a></div>{card}"#,
                session_title(x),
            )
        }
        Entry::Approval(a) => format!(
            r#"<section class="todo-approval"><h2>{}</h2><div class="todo-from"><span>{}</span></div><div class="todo-ask">{}{}</div>{}<div class="todo-actions">{}</div></section>"#,
            ask_title(a),
            asker_title(&a.from),
            a.detail
                .as_deref()
                .filter(|d| !d.trim().is_empty())
                .map(|d| if d.trim_end().contains('\n') {
                    views::detail_block(d)
                } else {
                    format!("<p>{}</p>", esc(&views::sentence(d)))
                })
                .unwrap_or_default(),
            a.expires_at.map(|t| format!(" Expires {}.", esc(&views::until(t, c.now)))).unwrap_or_default(),
            views::agent_words(a),
            views::approval_buttons(&a.id, &a.verb, a.strong, a.may_decide, c),
        ),
    }
}

#[cfg(test)]
mod tests;
