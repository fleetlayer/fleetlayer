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
use crate::model::{Approval, Session};
use crate::names::{asker_title, session_title};
use crate::questions::{Item, Waiting, form_card};
use crate::views::{self, Ctx, enc, esc};

/// One thing waiting on the person.
pub enum Entry<'a, 'b> {
    Asked(&'b Waiting<'a>),
    /// A request, with the session that asked when it's one of the fleet's (for the box that writes to it).
    Approval(&'b Approval, Option<&'a Session>),
}

impl Entry<'_, '_> {
    /// Its key in the page's address (`?item=`) and for the live view.
    pub fn key(&self) -> String {
        match self {
            Entry::Asked(w) => w.key(),
            Entry::Approval(a, _) => format!("approval/{}", a.id),
        }
    }

    /// When it was asked (ms), for the order.
    fn at(&self) -> i64 {
        match self {
            Entry::Asked(w) => w.at,
            Entry::Approval(a, _) => a.created_at,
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
            Entry::Approval(..) => views::tile("key", "accent"),
        }
    }

    /// Its row's title, short: the asker's title, else the question's label, else its first line.
    fn title(&self) -> String {
        match self {
            Entry::Asked(w) => match &w.item {
                Item::Form(f) => esc(&form_title(f)),
                Item::Prompt(_) => esc(&w.session.prompt_line().unwrap_or_else(|| "It's stopped for you".into())),
            },
            Entry::Approval(a, _) => ask_title(a),
        }
    }

    /// Who asked: a session's name with its computer, or whoever sent the request.
    fn who(&self) -> String {
        match self {
            Entry::Asked(w) => session_title(w.session),
            Entry::Approval(a, _) => asker_title(&a.from),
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

/// Everything waiting, in the order it was asked. `sessions` are the fleet's, to find the one behind each request.
pub fn entries<'a, 'b>(
    waiting: &'b [Waiting<'a>],
    approvals: &'b [&'b Approval],
    sessions: &'a [Session],
) -> Vec<Entry<'a, 'b>> {
    let asker = |a: &Approval| sessions.iter().find(|x| x.address() == a.from);
    let mut all: Vec<Entry> =
        waiting.iter().map(Entry::Asked).chain(approvals.iter().map(|a| Entry::Approval(a, asker(a)))).collect();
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
        detail(&entries[sel], next_after(entries, sel).as_deref(), can, c)
    );
    o
}

/// The selected entry in full: who asked, then the card that answers it, and always a box to write to the agent
/// (Nathan, 9 Dec: it's how he redirects one, and without it the page "isn't going to work at all"). A question's
/// card has its own (its words are the answer); a prompt's takes the agent's own "tell it what to do instead" where
/// there is one; anything else gets a message box beside it. DESIGN.md, "Needs you".
/// Where Needs you goes once `sel` is answered (Nathan, 9 Dec): the one below it, else the one above; None when it
/// was the last.
fn next_after(entries: &[Entry<'_, '_>], sel: usize) -> Option<String> {
    entries.get(sel + 1).or_else(|| sel.checked_sub(1).and_then(|i| entries.get(i))).map(Entry::key)
}

fn detail(e: &Entry<'_, '_>, next: Option<&str>, can: Result<(), &str>, c: &Ctx) -> String {
    match e {
        Entry::Asked(w) => {
            let x = w.session;
            let href = format!("/sessions/{}/{}", enc(&x.node), enc(&x.session_id));
            let card = match &w.item {
                Item::Form(f) => form_card(x, f, c.csrf, can, c.now),
                Item::Prompt(_) => {
                    let base = format!("/_/sessions/{}/{}", enc(&x.node), enc(&x.session_id));
                    let dom = format!("todo-{}", crate::questions::dom_id(&w.key()));
                    let card = crate::prompt::card_as(x, &base, c.csrf, can, &dom);
                    let has_box = card.contains("<textarea") || card.contains(r#"<input type="text""#);
                    format!(
                        r#"<div data-keep="{}">{card}</div>{}"#,
                        esc(&w.key()),
                        if has_box { String::new() } else { say_box(x, &dom, can, c) }
                    )
                }
            };
            format!(
                r#"<div class="todo-from"><span>{}</span><a class="btn btn-sm btn-ghost" href="{href}">Open session</a></div>{card}"#,
                session_title(x),
            )
        }
        Entry::Approval(a, asker) => {
            // Deciding comes back on the next one, never the first.
            let back = next.map(|k| format!("/needs-you?item={}", enc(k))).unwrap_or_else(|| "/needs-you".into());
            let c = &Ctx { can_act: c.can_act, csrf: c.csrf, now: c.now, stepup: c.stepup, here: &back };
            format!(
                r#"<section class="todo-approval"><h2>{}</h2><div class="todo-from"><span>{}</span></div><div class="todo-ask">{}{}</div>{}{}<div class="todo-actions">{}</div></section>"#,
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
                // Writing comes before deciding, as on the phone.
                asker
                    .map(|x| say_box(x, &format!("todo-{}", crate::questions::dom_id(&e.key())), can, c))
                    .unwrap_or_default(),
                views::approval_buttons(&a.id, &a.verb, a.strong, a.may_decide, c),
            )
        }
    }
}

/// A box to write to the session behind an entry, sent as a message it reads next; the entry stays until it's
/// answered. Kept across live updates while it has words in it (`data-keep`). Nothing when the person can't write to
/// it from here.
fn say_box(x: &Session, dom: &str, can: Result<(), &str>, c: &Ctx) -> String {
    if can.is_err() {
        return String::new();
    }
    format!(
        r#"<form class="todo-say" data-keep="{dom}-say" method="post" action="/_/sessions/{}/{}/say"><input type="hidden" name="csrf" value="{}"><label class="sr-only" for="{dom}-say">Message {}</label><div class="box"><textarea id="{dom}-say" name="text" rows="2" maxlength="100000" placeholder="Write to the agent" required></textarea>{}</div><p class="todo-say-note" role="status" aria-live="polite"></p></form>"#,
        esc(&enc(&x.node)),
        esc(&enc(&x.session_id)),
        esc(c.csrf),
        esc(&x.name()),
        crate::questions::send_arrow(""),
    )
}

#[cfg(test)]
mod tests;
