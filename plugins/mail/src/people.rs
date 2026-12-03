//! Telling people by email of what concerns them (sc-8618), with `tell_people: true`: a page or a session shared with
//! them (`person.shared`) and a mention on a page (`person.mentioned`), from the control plane's `people` channel.
//!
//! - **Nothing from the page or session.** What's shared may be private, so an email says only who did what ("Sam
//!   shared a page with you"), the link (only an `https://` one) and where to change these settings: no title, no
//!   quoted text, no page, folder or tab name.
//! - **Only people, and only as they chose.** An event needs the person's ID (`toId`) and a verified address. Its
//!   `routes` (the person's choice for the kind, kept by the control plane) decide: `email` listed, it's sent;
//!   `default` (they never chose), it's held for a minute and sent only if Slack didn't tell them (no `people.delivered`
//!   with route `slack` and result `sent` for the same event on `notices`); neither, or no `routes` at all (an older
//!   control plane, whose notices were Slack's), nothing.
//! - **One a minute.** At most one email per person and kind a minute: more in that minute wait for the next email and
//!   are counted in it ("and 2 more"), never dropped.
//! - **No address:** `mail.no_address` once per person, and `people.delivered` with result `no_address`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::outbox::{Mail, Outbox};

pub const CHANNEL: &str = "people";
pub const SOURCE: &str = "fleetlayer people";
/// Where `people.delivered` is published and heard.
pub const NOTICES: &str = "notices";
/// How long an email for someone who never chose waits for Slack's word.
pub const HOLD_MS: i64 = 60_000;
/// At most one email per person and kind in this long.
pub const RATE_MS: i64 = 60_000;
/// How long Slack's word about an event is remembered.
const SLACK_KEPT_MS: i64 = 30 * 60_000;
/// How many event IDs are remembered as taken, so a redelivered event emails nobody twice.
const SEEN_MAX: usize = 2000;

/// One notice in an email.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    /// The `people` event's ID.
    pub event: i64,
    /// `person.shared` or `person.mentioned`.
    pub event_kind: String,
    /// Who did it: their display name, one line.
    pub from: String,
    /// A session rather than a page.
    #[serde(default)]
    pub session: bool,
    /// The page's (or session's) `https://` address, if the event had one.
    #[serde(default)]
    pub link: Option<String>,
    /// Sent only if Slack didn't tell them (they never chose their routes).
    #[serde(default)]
    pub fallback: bool,
}

/// The notices one email carries: one person, one kind, the first notice and the ones folded in after it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Batch {
    /// The person's ID (`toId`).
    pub person: String,
    /// `person:<handle>`, for `people.delivered`.
    pub to: String,
    /// `shared` or `mentioned`.
    pub kind: String,
    pub items: Vec<Item>,
}

/// What became of a `people` event.
#[derive(Debug, PartialEq)]
pub enum Took {
    /// An email to `address` should carry this.
    Email {
        batch_person: String,
        to: String,
        kind: String,
        address: String,
        item: Item,
    },
    Skip(&'static str),
    /// The person has no verified address: `first` the first time this run.
    NoAddress {
        to: String,
        event: i64,
        event_kind: String,
        first: bool,
    },
}

pub struct People {
    pub settings_url: Option<String>,
    seen_path: PathBuf,
    seen: VecDeque<i64>,
    /// Event ID → when Slack said it told the person.
    slack: HashMap<i64, i64>,
    /// (person, kind) → when their last email went out.
    last: HashMap<(String, String), i64>,
    told_no_address: HashSet<String>,
}

/// A link fit for an email: `https://`, one token, nothing that could close a tag or start another line.
pub fn https_link(l: &str) -> Option<String> {
    let ok = l.starts_with("https://")
        && l.len() > "https://".len()
        && l.len() <= 500
        && !l.chars().any(|c| c.is_whitespace() || c.is_control() || "<>\"'`\\".contains(c));
    ok.then(|| l.to_string())
}

/// A name as one plain line, at most 60 characters.
fn one_line(s: &str) -> String {
    let kept: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    kept.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect()
}

impl People {
    pub fn open(state_dir: &Path, settings_url: Option<String>) -> People {
        let seen_path = state_dir.join("people-seen.json");
        let seen = std::fs::read(&seen_path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        People {
            settings_url,
            seen_path,
            seen,
            slack: HashMap::new(),
            last: HashMap::new(),
            told_no_address: HashSet::new(),
        }
    }

    fn remember(&mut self, id: i64) {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        self.seen.push_back(id);
        while self.seen.len() > SEEN_MAX {
            self.seen.pop_front();
        }
        let tmp = self.seen_path.with_extension("tmp");
        let written = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .and_then(|mut f| f.write_all(serde_json::to_string(&self.seen).unwrap_or_default().as_bytes()))
            .and_then(|_| std::fs::rename(&tmp, &self.seen_path));
        if let Err(e) = written {
            tracing::warn!("keeping the people events taken: {e}");
        }
    }

    /// Take one delivered `people` event.
    pub fn take(&mut self, id: i64, event: &Value, source: &str) -> Took {
        if source != SOURCE || event["channel"] != CHANNEL {
            return Took::Skip("not the control plane's people event");
        }
        let event_kind = event["kind"].as_str().unwrap_or_default();
        let kind = match event_kind {
            "person.shared" => "shared",
            "person.mentioned" => "mentioned",
            _ => return Took::Skip("a kind that sends no email"),
        };
        let body = &event["body"];
        let Some(person) = body["toId"].as_str().filter(|p| !p.is_empty()) else {
            return Took::Skip("names no person");
        };
        let to = body["to"].as_str().filter(|t| t.starts_with("person:")).unwrap_or("person:?").to_string();
        let fallback = match body["routes"].as_array() {
            // A control plane before per-person routes: its notices were Slack's.
            None => return Took::Skip("no routes: Slack's"),
            Some(r) if r.iter().any(|x| x == "email") => false,
            Some(r) if r.iter().any(|x| x == "default") => true,
            Some(_) => return Took::Skip("the person chose not to hear this by email"),
        };
        if self.seen.contains(&id) {
            return Took::Skip("taken already");
        }
        let Some(address) = body["email"].as_str().filter(|e| e.contains('@') && !e.contains(['\r', '\n'])) else {
            let first = self.told_no_address.insert(person.to_string());
            return Took::NoAddress { to, event: id, event_kind: event_kind.into(), first };
        };
        self.remember(id);
        let from = one_line(body["fromName"].as_str().or(body["from"].as_str()).unwrap_or_default());
        let item = Item {
            event: id,
            event_kind: event_kind.into(),
            from: if from.is_empty() { "Someone".into() } else { from },
            session: body["what"].as_str().is_some_and(|w| w.starts_with("session:")),
            link: body["link"].as_str().and_then(https_link),
            fallback,
        };
        Took::Email { batch_person: person.into(), to, kind: kind.into(), address: address.into(), item }
    }

    /// Hear one event on `notices`: Slack's `people.delivered` saying it told someone. Only a plugin's (its source is
    /// `<plugin> on <node>`), with the event's ID.
    pub fn heard(&mut self, event: &Value, source: &str, now: i64) {
        let b = &event["body"];
        if event["channel"] != NOTICES
            || event["kind"] != "people.delivered"
            || !source.contains(" on ")
            || b["route"] != "slack"
            || b["result"] != "sent"
        {
            return;
        }
        if let Some(id) = b["eventId"].as_i64() {
            self.slack.retain(|_, at| now - *at < SLACK_KEPT_MS);
            self.slack.insert(id, now);
        }
    }

    /// The batch as it goes now: without the notices Slack told them of where email only stood in.
    pub fn left(&self, b: &Batch) -> Batch {
        let items = b.items.iter().filter(|i| !(i.fallback && self.slack.contains_key(&i.event))).cloned().collect();
        Batch { items, ..b.clone() }
    }

    /// An email to this person of this kind went out now.
    pub fn sent(&mut self, b: &Batch, now: i64) {
        self.last.retain(|_, at| now - *at < RATE_MS);
        self.last.insert((b.person.clone(), b.kind.clone()), now);
    }

    /// Queue an item: folded into the email waiting for the same person and kind, else a new one, which goes when the
    /// hold (for a fallback) and the rate allow. True when it made a new email.
    pub fn queue(&self, outbox: &Outbox, took: Took, now: i64) -> std::io::Result<bool> {
        let Took::Email { batch_person, to, kind, address, item } = took else { return Ok(false) };
        let waiting = outbox
            .waiting()
            .into_iter()
            .find(|m| m.people.as_ref().is_some_and(|b| b.person == batch_person && b.kind == kind) && m.to == address);
        if let Some(mut m) = waiting {
            let b = m.people.as_mut().expect("found by its batch");
            b.items.push(item);
            let r = render(&self.left(b), self.settings_url.as_deref());
            (m.subject, m.text, m.html) = (r.subject, r.text, r.html);
            outbox.update(&m)?;
            return Ok(false);
        }
        let hold = if item.fallback { now + HOLD_MS } else { now };
        let rate = self.last.get(&(batch_person.clone(), kind.clone())).map_or(now, |at| at + RATE_MS);
        let batch = Batch { person: batch_person, to, kind, items: vec![item] };
        outbox.put(&self.mail(batch, address, now, hold.max(rate)))
    }

    /// A new email for a batch, going at `next_at`.
    fn mail(&self, batch: Batch, address: String, now: i64, next_at: i64) -> Mail {
        let r = render(&self.left(&batch), self.settings_url.as_deref());
        let (key, kind) = match batch.items.first() {
            Some(first) => (format!("{}-{}", first.event, first.event_kind), first.event_kind.clone()),
            None => (format!("people-{now}"), "person.shared".into()),
        };
        Mail {
            key,
            kind,
            to: address,
            subject: r.subject,
            text: r.text,
            html: r.html,
            queued_at: now,
            tries: 0,
            next_at,
            last_error: None,
            people: Some(batch),
        }
    }

    /// Notices folded into an email while it was being sent: a new email for them, a minute after it.
    pub fn requeue(&self, outbox: &Outbox, sent: &Mail, items: Vec<Item>, now: i64) -> std::io::Result<bool> {
        let Some(b) = &sent.people else { return Ok(false) };
        if items.is_empty() {
            return Ok(false);
        }
        let hold = if items.iter().all(|i| i.fallback) { now + HOLD_MS } else { now };
        let batch = Batch { items, ..b.clone() };
        outbox.put(&self.mail(batch, sent.to.clone(), now, hold.max(now + RATE_MS)))
    }
}

pub struct Rendered {
    pub subject: String,
    pub text: String,
    pub html: String,
}

/// The email for a batch: the first notice, and how many more came after it. Nothing from the page or session.
pub fn render(b: &Batch, settings_url: Option<&str>) -> Rendered {
    let Some(first) = b.items.first() else {
        return Rendered { subject: String::new(), text: String::new(), html: String::new() };
    };
    let what = match (first.event_kind.as_str(), first.session) {
        ("person.mentioned", _) => "mentioned you on a page",
        (_, true) => "shared a session with you",
        _ => "shared a page with you",
    };
    let more = b.items.len() - 1;
    let more_words = match (b.kind.as_str(), more) {
        (_, 0) => String::new(),
        ("mentioned", 1) => "and 1 more mention".into(),
        ("mentioned", n) => format!("and {n} more mentions"),
        (_, 1) => "and 1 more share".into(),
        (_, n) => format!("and {n} more shares"),
    };
    let mut subject = format!("{} {what}", first.from);
    if more > 0 {
        subject.push_str(&format!(", {more_words}"));
    }
    let mut text = format!("{} {what}.", first.from);
    let mut links: Vec<&str> = vec![];
    if let Some(l) = &first.link {
        text.push_str(&format!("\n\n{l}"));
        links.push(l);
    }
    if more > 0 {
        text.push_str(&format!("\n\nAnd {} since: see them in Fleetlayer.", more_words.trim_start_matches("and ")));
    }
    match settings_url {
        Some(u) => {
            text.push_str(&format!("\n\nTo choose how Fleetlayer tells you of shares and mentions: {u}"));
            links.push(u);
        }
        None => text.push_str(
            "\n\nTo choose how Fleetlayer tells you of shares and mentions, open Notifications on the Access page of \
             your Fleetlayer dashboard.",
        ),
    }
    let html = crate::templates::html(&text, &links);
    Rendered { subject, text, html }
}
