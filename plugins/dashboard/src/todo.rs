//! Needs you (sc-11407, from sc-11390): everything waiting on the signed-in person in one list, in the order it was asked.
//! It replaced the Questions and Approvals pages. Four kinds: the questions agents ask without stopping and the steps
//! they leave for the person (`fleetlayer ask`, `--done`: a plugin's forms on the session, `crate::questions`),
//! sessions stopped on a harness question or permission prompt, and requests waiting for the person's approval.
//!
//! Each row is a title and who asked; the selected one opens beside the list (on its own on a phone) with the card
//! that answers it, the same card the session page shows. No times on rows and no explaining lines (Nathan, 8 Dec).

use std::fmt::Write as _;

use fleetlayer_protocol::forms::{self, Form, FormKind};

use crate::icons::icon;
use crate::model::{Approval, Session};
use crate::names::{asker_title, session_title};
use crate::questions::{Item, Waiting, form_card};
use crate::views::{self, Ctx, enc, esc};

pub mod done;
pub mod limits;
use done::Done;

/// One thing waiting on the person.
pub enum Entry<'a, 'b> {
    Asked(&'b Waiting<'a>),
    /// A request, with the session that asked when it's one of the fleet's (for the box that writes to it).
    Approval(&'b Approval, Option<&'a Session>),
    /// Sessions at their usage limit that the overflow account's extra usage could pay for (sc-13059).
    Limits(&'b serde_json::Value),
}

impl Entry<'_, '_> {
    /// Its key in the page's address (`?item=`) and for the live view.
    pub fn key(&self) -> String {
        match self {
            Entry::Asked(w) => w.key(),
            Entry::Approval(a, _) => format!("approval/{}", a.id),
            Entry::Limits(i) => limits::key(i),
        }
    }

    /// When it was asked (ms), for the order.
    fn at(&self) -> i64 {
        match self {
            Entry::Asked(w) => w.at,
            Entry::Approval(a, _) => a.created_at,
            Entry::Limits(i) => i["askedAt"].as_i64().unwrap_or(0),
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
            Entry::Limits(_) => limits::tile(),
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
            Entry::Limits(i) => limits::title(i, views::now_ms()),
        }
    }

    /// Which of the filter bar's kinds it is: a question to answer, a task (a step to do), or an approval (a request,
    /// or a session stopped on a permission prompt or a plan).
    pub fn kind(&self) -> Kind {
        match self {
            Entry::Asked(w) => match &w.item {
                Item::Form(f) if is_step(f) => Kind::Tasks,
                Item::Form(_) => Kind::Questions,
                Item::Prompt(_) if matches!(w.session.prompt_kind(), Some("permission" | "plan")) => Kind::Approvals,
                Item::Prompt(_) => Kind::Questions,
            },
            // Spending money is the person's to approve.
            Entry::Approval(..) | Entry::Limits(_) => Kind::Approvals,
        }
    }

    /// What it needs that the person may not have to hand: what its agent said, else what its words name, read as the
    /// control plane and the phone read it (`forms::needs_of`, `forms::place_of`, sc-11405), plus the desk when it can
    /// only be done there. Approvals and prompts can be answered anywhere, so they need nothing.
    pub fn needs(&self) -> Vec<Need> {
        let Entry::Asked(Waiting { item: Item::Form(f), .. }) = self else { return vec![] };
        let mut o: Vec<Need> = forms::needs_of(f).iter().filter_map(|n| Need::of(n)).collect();
        // A machine of its own (`machine:<node>`) is somebody's desk too: not a phone's.
        let place = forms::place_of(f);
        if (place == "desk" || place.starts_with("machine:")) && !o.iter().any(|n| n.at_desk()) {
            o.insert(0, Need::Desk);
        }
        o
    }

    /// Everything the filter box matches, in lower case: its title, who asked, and the words of what it asks (every
    /// question, its options), so a question he knows is there turns up by any word of it.
    fn find(&self) -> String {
        let mut o = vec![];
        match self {
            Entry::Asked(w) => {
                o.push(w.session.address());
                o.extend(w.session.title.clone());
                match &w.item {
                    Item::Form(f) => {
                        o.extend(f.title.clone());
                        for q in &f.questions {
                            o.push(q.header.clone());
                            o.push(q.question.clone());
                            o.extend(q.options.iter().map(|x| x.label.clone()));
                        }
                    }
                    Item::Prompt(_) => o.extend(w.session.prompt_line()),
                }
            }
            Entry::Approval(a, _) => {
                o.push(a.from.clone());
                o.push(fleetlayer_protocol::plain::plain_text(&fleetlayer_protocol::plain::ask_predicate_parts(
                    &a.verb, &a.to,
                )));
                o.push(a.to.clone());
            }
            Entry::Limits(i) => o.extend(limits::find(i)),
        }
        o.join(" ").split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
    }

    /// Its row on the overview: who asked over what they ask, and when. The overview lists what this page lists, so
    /// the two and the sidebar give one count (sc-13525).
    pub fn overview_row(&self, now: i64) -> String {
        format!(
            r#"<div class="row">{}<div class="row-body"><p class="row-title">{}</p><p class="row-sub">{}</p></div><div class="row-end"><span class="row-meta">{}</span></div></div>"#,
            self.tile(),
            self.who(),
            self.title(),
            esc(&views::ago(self.at(), now)),
        )
    }

    /// Who asked: a session's name with its computer, or whoever sent the request.
    fn who(&self) -> String {
        match self {
            Entry::Asked(w) => session_title(w.session),
            Entry::Approval(a, _) => asker_title(&a.from),
            Entry::Limits(i) => limits::who(i),
        }
    }
}

/// The filter bar's first row (Nathan, 9 Dec): everything, or one kind.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Questions,
    Tasks,
    Approvals,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::Questions, Kind::Tasks, Kind::Approvals];

    pub fn key(self) -> &'static str {
        match self {
            Kind::Questions => "questions",
            Kind::Tasks => "tasks",
            Kind::Approvals => "approvals",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Kind::Questions => "Questions",
            Kind::Tasks => "Tasks",
            Kind::Approvals => "Approvals",
        }
    }

    pub fn of(key: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.key() == key)
    }
}

/// Something an item needs that the person may not have with them: their desk, the Mac's Touch ID, 1Password, or
/// the Mac's browser. The first, second and last mean the desk.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Need {
    Desk,
    TouchId,
    OnePassword,
    Passkey,
    Browser,
}

impl Need {
    pub fn key(self) -> &'static str {
        match self {
            Need::Desk => "desk",
            Need::TouchId => "touch-id",
            Need::OnePassword => "1password",
            Need::Passkey => "passkey",
            Need::Browser => "browser",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Need::Desk => "Desk",
            Need::TouchId => "Touch ID",
            Need::OnePassword => "1Password",
            Need::Passkey => "Passkey",
            Need::Browser => "Browser",
        }
    }

    /// Whether it can only be done at the desk (1Password and passkeys are on the phone too).
    pub fn at_desk(self) -> bool {
        matches!(self, Need::Desk | Need::TouchId | Need::Browser)
    }

    /// The need a protocol name stands for (`forms::NEEDS`).
    fn of(name: &str) -> Option<Need> {
        [Need::TouchId, Need::OnePassword, Need::Passkey, Need::Browser].into_iter().find(|n| n.key() == name)
    }
}

/// Where the person is, the filter bar's second row: everything, only what can be done away from the desk (a phone's
/// default: a few spare minutes, Nathan 8 Dec), or only what's waiting for the desk.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Where {
    All,
    Away,
    Desk,
}

impl Where {
    pub fn key(self) -> &'static str {
        match self {
            Where::All => "all",
            Where::Away => "away",
            Where::Desk => "desk",
        }
    }

    pub fn of(key: &str) -> Option<Where> {
        [Where::All, Where::Away, Where::Desk].into_iter().find(|w| w.key() == key)
    }

    fn label(self) -> &'static str {
        match self {
            Where::All => "Anywhere",
            Where::Away => "Away from desk",
            Where::Desk => "At my desk",
        }
    }

    fn shows(self, needs: &[Need]) -> bool {
        let desk = needs.iter().any(|n| n.at_desk());
        match self {
            Where::All => true,
            Where::Away => !desk,
            Where::Desk => desk,
        }
    }
}

/// The filter the address asks for (`?kind=`, `?where=`); the script applies the same in the page, without a
/// request.
#[derive(Clone, Copy, Debug)]
pub struct Filter<'q> {
    pub kind: Option<Kind>,
    pub place: Where,
    /// The filter box's words (`?q=`): the script narrows the list by them; the page only fills the box.
    pub q: &'q str,
    /// The Done list instead of what's waiting (`?view=done`).
    pub done: bool,
    /// What the agents are doing, for the page with nothing waiting: `(working, sessions)`.
    pub fleet: Option<(usize, usize)>,
    /// How many sessions are stopped at their usage limit: the overflow account's cap item says they wait for it.
    pub limited: usize,
}

impl Default for Filter<'_> {
    fn default() -> Self {
        Filter { kind: None, place: Where::All, q: "", done: false, fleet: None, limited: 0 }
    }
}

impl Filter<'_> {
    fn shows(&self, e: &Entry<'_, '_>) -> bool {
        self.kind.is_none_or(|k| e.kind() == k) && self.place.shows(&e.needs())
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
    limits: &'b [serde_json::Value],
) -> Vec<Entry<'a, 'b>> {
    let asker = |a: &Approval| sessions.iter().find(|x| x.address() == a.from);
    let mut all: Vec<Entry> = waiting
        .iter()
        .map(Entry::Asked)
        .chain(approvals.iter().map(|a| Entry::Approval(a, asker(a))))
        .chain(limits.iter().map(Entry::Limits))
        .collect();
    all.sort_by_key(|e| e.at());
    all
}

/// The linked machines whose questions can't be read now, and why, from their `node.status` (sc-12174).
pub fn unread(snap: &crate::model::Snapshot, now_ms: i64) -> Vec<(String, forms::Unreadable)> {
    snap.readings
        .iter()
        .filter(|r| r.kind == "node.status" && snap.nodes.iter().any(|n| n.name == r.key && n.online))
        .filter_map(|r| Some((r.key.clone(), forms::questions_unreadable(&r.at, &r.data, now_ms)?)))
        .collect()
}

/// The page: the heading, the filter bar, the list, and every entry's card beside it, the selected one shown (the
/// first the filter shows when none is chosen). Every card is in the page, so a click on a row only shows another
/// (Nathan, 9 Dec: clicking was "incredibly slow and annoying"); the live view keeps them current. `selected` is the
/// address's `?item=`; one that's gone (answered elsewhere) falls back to the first.
pub fn page(
    entries: &[Entry<'_, '_>],
    unread: &[(String, forms::Unreadable)],
    done: Option<&[Done]>,
    selected: Option<&str>,
    filter: Filter<'_>,
    can: Result<(), &str>,
    c: &Ctx,
) -> String {
    let mut o = String::from(r#"<div class="page-head"><h1>Needs you</h1></div>"#);
    // A machine whose questions can't be read: its questions are missing here, not answered (sc-12174). The most
    // important thing on the page, so a warning first under the title, as a withdrawn question's card is.
    for (node, u) in unread {
        // "12 min ago" as a time tag, as every time on the page; the fix is the machine's Restart, on Machines. The
        // plugin's own reason (an exit code) is for the curious only: a tooltip.
        let since = match u {
            forms::Unreadable::Silent { since_ms } => views::time_tag(*since_ms, c.now),
            _ => String::new(),
        };
        let words = esc(&u.words(node, "\u{1}", "\u{2}"))
            .replace('\u{1}', &since)
            .replace('\u{2}', r#"from <a href="/fleet">Machines</a>"#);
        let title = u.reason().map(|r| format!(r#" title="{}""#, esc(r))).unwrap_or_default();
        let _ = write!(
            o,
            r#"<div class="notice is-warn todo-unread" role="status"{title}>{}<p class="notice-text">Questions on {} can't be read right now: {words}.</p></div>"#,
            icon("alert-triangle"),
            esc(node)
        );
    }
    // With a machine unread, "All caught up" isn't known: the empty state says what is, its squares grey (sc-12174).
    let partial = if unread.is_empty() { "" } else { " is-partial" };
    let caught_up = if unread.is_empty() { crate::first_run::todo::TITLE } else { crate::first_run::todo::PARTIAL };
    // With nothing at all yet (a first run), the empty state alone; with a machine unread, the page keeps its frame
    // (filters, Waiting and Done) as #331's empty state does, so it doesn't change shape when the last item goes.
    if entries.is_empty() && done.is_none_or(<[Done]>::is_empty) && unread.is_empty() {
        let _ = write!(
            o,
            r#"<div class="todo is-caught-up{partial}"><div class="todo-list" role="list">{}</div></div>"#,
            none_state(&[], filter.fleet, true, caught_up, caught_up)
        );
        return o;
    }
    let done = done.unwrap_or_default();
    // The Done list only when there's one to show (a control plane with the history).
    let in_done = filter.done && !done.is_empty();
    o.push_str(&filter_bar(entries, (!done.is_empty()).then_some(done), filter, in_done));
    let shown: Vec<usize> = (0..entries.len()).filter(|&i| !in_done && filter.shows(&entries[i])).collect();
    let done_shown: Vec<usize> =
        (0..done.len()).filter(|&i| in_done && filter.kind.is_none_or(|k| done[i].filter_kind() == k)).collect();
    let chosen = selected.and_then(|k| entries.iter().position(|e| e.key() == k)).filter(|i| shown.contains(i));
    let done_chosen = selected.and_then(|k| done.iter().position(|d| d.key() == k)).filter(|i| done_shown.contains(i));
    let sel = chosen.or_else(|| if in_done { None } else { shown.first().copied() });
    let done_sel = done_chosen.or_else(|| if in_done { done_shown.first().copied() } else { None });
    let _ = write!(
        o,
        r#"<div class="todo{}{}{partial}"><div class="todo-list" role="list">"#,
        if chosen.is_some() || done_chosen.is_some() { " has-sel" } else { "" },
        if entries.is_empty() && !in_done { " is-caught-up" } else { "" }
    );
    for (i, e) in entries.iter().enumerate() {
        let needs = e.needs();
        let tags: String = needs.iter().map(|n| format!(r#"<span class="todo-need">{}</span>"#, n.label())).collect();
        let _ = write!(
            o,
            r#"<a class="todo-row" role="listitem" data-find="{}" href="/needs-you?item={}" data-kind="{}" data-needs="{}"{}{}>{}<span class="todo-text"><span class="todo-title">{}</span><span class="todo-sub"><span class="todo-who">{}{}</span>{}</span></span>{}</a>"#,
            esc(&e.find()),
            esc(&enc(&e.key())),
            e.kind().key(),
            needs.iter().map(|n| n.key()).collect::<Vec<_>>().join(" "),
            if Some(i) == sel { r#" aria-current="true""# } else { "" },
            if shown.contains(&i) { "" } else { " hidden" },
            e.tile(),
            e.title(),
            e.who(),
            if tags.is_empty() { String::new() } else { format!(r#"<span class="todo-needs">{tags}</span>"#) },
            // How long ago it was asked, at the end of the line (Nathan, 10 Dec).
            age_label(e.at(), c.now, "todo-age"),
            icon("chevron-right"),
        );
    }
    for (i, d) in done.iter().enumerate() {
        o.push_str(&d.row(Some(i) == done_sel, done_shown.contains(&i)));
    }
    let _ = write!(
        o,
        r#"{}</div><div class="todo-pane"><a class="todo-back" href="/needs-you">{}Needs you</a>"#,
        none_state(
            done,
            filter.fleet,
            shown.is_empty() && done_shown.is_empty(),
            if entries.is_empty() && !in_done { caught_up } else { "Nothing here" },
            caught_up,
        ),
        icon("chevron-right"),
    );
    for (i, e) in entries.iter().enumerate() {
        let _ = write!(
            o,
            r#"<div class="todo-item" data-item="{}"{}>{}</div>"#,
            esc(&e.key()),
            if Some(i) == sel { "" } else { " hidden" },
            detail(e, next_after(entries, i).as_deref(), can, c, filter.limited)
        );
    }
    for (i, d) in done.iter().enumerate() {
        let _ = write!(
            o,
            r#"<div class="todo-item" data-item="{}"{}>{}</div>"#,
            esc(&d.key()),
            if Some(i) == done_sel { "" } else { " hidden" },
            d.card(can, c)
        );
    }
    o.push_str("</div></div>");
    o
}

/// The filter bar: every kind, then where the person is, as links the script follows in the page. Each kind says how
/// many it has where they are.
/// The list's empty line. With nothing waiting (`.todo.is-caught-up`, which the page's script keeps in step) it's the
/// whole empty state: the logo's squares, all done; "All caught up"; what the agents are doing; and the last few
/// things answered, each opening its card with Follow up (Nathan, 10 Dec 2026; sc-12025). Otherwise only its line
/// shows ("Nothing here", "Nothing matches"). `caught_up` is the title the page's script puts back when the list
/// empties: "All caught up", or "Nothing waiting from your other machines" while a machine's questions can't be read.
fn none_state(done: &[Done], fleet: Option<(usize, usize)>, shown: bool, title: &str, caught_up: &str) -> String {
    let mut o = format!(
        r#"<div class="todo-none" data-caught-up="{}"{}><div class="caught-up-mark" aria-hidden="true">{}</div><p class="todo-none-title">{}</p>"#,
        esc(caught_up),
        if shown { "" } else { " hidden" },
        "<i></i>".repeat(9),
        esc(title),
    );
    // No session at all yet (a first run): the next step, not a count of nothing (the first-run skill).
    if fleet.is_some_and(|(_, t)| t == 0) {
        o.push_str(
            r#"<p class="caught-up-line">Nothing's running yet · <a href="/sessions/new">Start a session</a></p>"#,
        );
    }
    if let Some((working, total)) = fleet.filter(|&(_, t)| t > 0) {
        let line = match (working, total) {
            (0, 1) => "Your one session isn't working right now".to_string(),
            (0, t) => format!("None of your {t} sessions is working right now"),
            (1, 1) => "Your one session is working".to_string(),
            (1, t) => format!("1 of your {t} sessions is working"),
            (w, t) => format!("{w} of your {t} sessions are working"),
        };
        let _ = write!(
            o,
            r#"<p class="caught-up-line">{}{line} · <a href="/sessions">Sessions</a></p>"#,
            if working > 0 { r#"<span class="caught-up-sq" aria-hidden="true"></span>"# } else { "" },
        );
    }
    if !done.is_empty() {
        o.push_str(r#"<div class="caught-up-recent"><p class="caught-up-h">Answered lately</p>"#);
        for d in done.iter().take(3) {
            let _ = write!(
                o,
                r#"<a class="caught-up-row" href="/needs-you?view=done&amp;item={}"><span class="todo-text"><span class="todo-title">{}</span><span class="todo-who">{}</span></span><span class="caught-up-follow">Follow up</span></a>"#,
                esc(&enc(&d.key())),
                esc(&d.title()),
                asker_title(&d.who()),
            );
        }
        let _ = write!(
            o,
            r#"<a class="caught-up-all" href="/needs-you?view=done">All answered {}</a></div>"#,
            icon("chevron-right")
        );
    }
    o.push_str("</div>");
    o
}

fn filter_bar(entries: &[Entry<'_, '_>], done: Option<&[Done]>, f: Filter<'_>, in_done: bool) -> String {
    let href = |kind: Option<Kind>, place: Where| {
        let mut q = vec![];
        if in_done {
            q.push("view=done".to_string());
        }
        if let Some(k) = kind {
            q.push(format!("kind={}", k.key()));
        }
        if place != Where::All {
            q.push(format!("where={}", place.key()));
        }
        if q.is_empty() { "/needs-you".to_string() } else { format!("/needs-you?{}", q.join("&amp;")) }
    };
    let count = |kind: Option<Kind>| match done.filter(|_| in_done) {
        Some(done) => done.iter().filter(|d| kind.is_none_or(|k| d.filter_kind() == k)).count(),
        None => entries.iter().filter(|e| kind.is_none_or(|k| e.kind() == k) && f.place.shows(&e.needs())).count(),
    };
    // The filter box (Nathan, 10 Dec): words narrow the list as they're typed, in the page; `/` comes here, Esc
    // clears it. What's typed is in the address (`?q=`), so a live update or a reload keeps it.
    let mut o = format!(
        r#"<div class="todo-filters"><label class="todo-find" data-keep="todo-find">{}<input class="input" type="search" name="q" value="{}" placeholder="Filter" aria-label="Filter Needs you" aria-keyshortcuts="/" autocomplete="off" spellcheck="false"></label>"#,
        icon("search"),
        esc(f.q),
    );
    // What's waiting, or what's done (Nathan, 10 Dec: answered ones "can't just be completely hidden forever"), when
    // there's a history to show.
    if done.is_some() {
        let waiting = entries.iter().filter(|e| f.place.shows(&e.needs())).count();
        let _ = write!(
            o,
            r#"<nav class="segmented" aria-label="List"><a href="/needs-you" data-view="waiting"{}>Waiting<span class="seg-count">{waiting}</span></a><a href="/needs-you?view=done" data-view="done"{}>Done</a></nav>"#,
            if in_done { "" } else { r#" aria-current="page""# },
            if in_done { r#" aria-current="page""# } else { "" },
        );
    }
    o.push_str(r#"<nav class="segmented" aria-label="Kind">"#);
    for kind in [None].into_iter().chain(Kind::ALL.map(Some)) {
        let _ = write!(
            o,
            r#"<a href="{}" data-kind="{}"{}>{}<span class="seg-count">{}</span></a>"#,
            href(kind, f.place),
            kind.map(Kind::key).unwrap_or("all"),
            if kind == f.kind { r#" aria-current="page""# } else { "" },
            kind.map(Kind::label).unwrap_or("All"),
            count(kind),
        );
    }
    o.push_str(if in_done {
        r#"</nav><nav class="segmented" aria-label="Where you are" hidden>"#
    } else {
        r#"</nav><nav class="segmented" aria-label="Where you are">"#
    });
    for place in [Where::All, Where::Away, Where::Desk] {
        let _ = write!(
            o,
            r#"<a href="{}" data-where="{}"{}>{}</a>"#,
            href(f.kind, place),
            place.key(),
            if place == f.place { r#" aria-current="page""# } else { "" },
            place.label(),
        );
    }
    o.push_str("</nav></div>");
    o
}

/// Where Needs you goes once `sel` is answered (Nathan, 9 Dec): the one below it, else the one above; None when it
/// was the last.
fn next_after(entries: &[Entry<'_, '_>], sel: usize) -> Option<String> {
    entries.get(sel + 1).or_else(|| sel.checked_sub(1).and_then(|i| entries.get(i))).map(Entry::key)
}

/// How long ago something was asked, short enough for the end of a list row (Nathan, 10 Dec 2026): "just now", "5m ago",
/// "2h ago", "yesterday", then the day ("3 Dec", with the year once it isn't this one's).
pub(crate) fn short_ago(ms: i64, now: i64) -> String {
    let s = (now - ms).max(0) / 1000;
    match s {
        0..=59 => "just now".into(),
        60..=3599 => format!("{}m ago", s / 60),
        3600..=86_399 => format!("{}h ago", s / 3600),
        86_400..=172_799 => "yesterday".into(),
        _ => {
            let (Ok(t), Ok(n)) = (jiff::Timestamp::from_millisecond(ms), jiff::Timestamp::from_millisecond(now)) else {
                return String::new();
            };
            let year = |x: jiff::Timestamp| x.strftime("%Y").to_string();
            if year(t) == year(n) { t.strftime("%-d %b").to_string() } else { t.strftime("%-d %b %Y").to_string() }
        }
    }
}

/// [`short_ago`] as a small muted label, the exact time in its tooltip (UTC here, the browser's own time zone once the
/// page's script has read `data-asked`); `class` places it.
fn age_label(ms: i64, now: i64, class: &str) -> String {
    let t = jiff::Timestamp::from_millisecond(ms).ok();
    let exact = t.map(|t| t.strftime("%-d %b %Y, %H:%M UTC").to_string()).unwrap_or_default();
    let iso = t.map(|t| t.to_string()).unwrap_or_default();
    format!(
        r#"<span class="{class}" data-asked="{}" title="{}">{}</span>"#,
        esc(&iso),
        esc(&exact),
        esc(&short_ago(ms, now))
    )
}

fn detail(e: &Entry<'_, '_>, next: Option<&str>, can: Result<(), &str>, c: &Ctx, limited: usize) -> String {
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
                    // A box only where words can reach it: a prompt answered only in its terminal refuses them.
                    let has_box = card.contains("<textarea")
                        || card.contains(r#"<input type="text""#)
                        || crate::prompt::in_terminal_only(x);
                    format!(
                        r#"<div data-keep="{}">{card}</div>{}"#,
                        esc(&w.key()),
                        if has_box { String::new() } else { say_box(x, &dom, can, c) }
                    )
                }
            };
            format!(
                r#"<div class="todo-from"><span>{} · {}</span><a class="btn btn-sm btn-ghost" href="{href}">Open session</a></div>{card}"#,
                session_title(x),
                age_label(e.at(), c.now, "todo-when"),
            )
        }
        Entry::Approval(a, asker) => {
            // Deciding comes back on the next one, never the first.
            let back = next.map(|k| format!("/needs-you?item={}", enc(k))).unwrap_or_else(|| "/needs-you".into());
            let c = &Ctx { can_act: c.can_act, csrf: c.csrf, now: c.now, stepup: c.stepup, here: &back };
            format!(
                r#"<section class="todo-approval"><h2>{}</h2><div class="todo-from"><span>{} · {}</span></div><div class="todo-ask">{}{}</div>{}{}{}<div class="todo-actions">{}</div></section>"#,
                ask_title(a),
                asker_title(&a.from),
                age_label(e.at(), c.now, "todo-when"),
                views::plain_request(a, None)
                    .or_else(|| {
                        a.detail.as_deref().filter(|d| !d.trim().is_empty()).map(|d| {
                            if d.trim_end().contains('\n') {
                                views::detail_block(d)
                            } else {
                                format!("<p>{}</p>", esc(&views::sentence(d)))
                            }
                        })
                    })
                    .unwrap_or_default(),
                a.expires_at.map(|t| format!(" Expires {}.", esc(&views::until(t, c.now)))).unwrap_or_default(),
                cap_waiting(a, limited),
                views::agent_words(a),
                // Writing comes before deciding, as on the phone.
                asker
                    .map(|x| say_box(x, &format!("todo-{}", crate::questions::dom_id(&e.key())), can, c))
                    .unwrap_or_default(),
                views::approval_buttons(&a.id, &a.verb, a.strong, a.may_decide, c),
            )
        }
        Entry::Limits(i) => limits::card(i, can, c),
    }
}

/// On the overflow account's cap item: the sessions stopped at their usage limit, which allowing more lets carry on
/// (sc-12808). Nothing for another approval, or with none stopped.
fn cap_waiting(a: &Approval, limited: usize) -> String {
    if a.verb != "spend" || !a.to.starts_with("overflow:") || limited == 0 {
        return String::new();
    }
    let (n, are) =
        if limited == 1 { ("1&nbsp;session".to_string(), "is") } else { (format!("{limited}&nbsp;sessions"), "are") };
    format!(r#"<p class="todo-waiting"><a href="/sessions?by=status#s-limited">{n}</a> {are} waiting for it.</p>"#)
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
