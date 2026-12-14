//! What a newcomer sees before there's anything to show (sc-11014): the empty states of Overview, Sessions, Machines,
//! Approvals and Questions, in one shape. A headline saying what shows up here, at most one line on how to make it
//! appear, and one action: a button, or the one command to run on a computer, with Copy.
//!
//! The words are the copy deck's `[empty.*]` tables (`crates/fleetlayer-protocol/copy.toml`), so web, iOS, Android
//! and the CLI say the same.

use std::fmt::Write as _;

use crate::model::Node;
use crate::views::{dot, enc, esc, os_word};

/// The line that installs Fleetlayer on a computer: the one command a computer's first step needs today.
pub const INSTALL: &str = "curl -fsSL https://fleetlayer.ai/install | sh";
/// The guide that walks a computer from that line to joining.
pub const ADD_COMPUTER_GUIDE: &str = "https://fleetlayer.ai/docs/guides/node-services/";

pub use fleetlayer_protocol::copy::common;
pub use fleetlayer_protocol::copy::empty::{machines, sessions, todo};

pub mod overview {
    pub use fleetlayer_protocol::copy::empty::overview::{BODY, LEARN, TITLE};
    /// HTML: the computer's name in bold, so the sentence doesn't start with a lower-case word. The deck's sentence
    /// holds no markup of its own, so only the name needs escaping.
    pub fn first_session_body(machine: &str) -> String {
        fleetlayer_protocol::copy::empty::overview::first_session(&format!(
            "<strong>{}</strong>",
            crate::views::esc(machine)
        ))
    }
}

/// What an empty state offers: a page to go to, or a command to run on a computer.
pub enum Action<'a> {
    /// A primary button to a page of the dashboard: `(href, label)`.
    Button(&'a str, &'a str),
    /// A command to copy, then a quiet text link to the guide: `(command, link text, href)`.
    Command(&'a str, &'a str, &'a str),
}

/// An empty state: a headline in the reader's words, an optional line under it, and its one action. Centred in the
/// top third of the content area, at most about 420px wide, with no icon.
pub fn block(title: &str, body: Option<&str>, action: Action) -> String {
    let body = body.map(|b| format!("<p>{}</p>", esc(b))).unwrap_or_default();
    let action = match action {
        Action::Button(href, label) => {
            format!(r#"<a class="btn btn-primary" href="{}">{}</a>"#, esc(href), esc(label))
        }
        Action::Command(cmd, link, href) => {
            format!(r#"{}<a class="first-learn" href="{}">{}</a>"#, command(cmd), esc(href), esc(link))
        }
    };
    format!(r#"<div class="first"><h2>{}</h2>{body}{action}</div>"#, esc(title))
}

/// A page with no computer yet: its headline and line, then the line that installs Fleetlayer.
pub fn add_computer(title: &str, body: &str) -> String {
    block(title, Some(body), Action::Command(INSTALL, overview::LEARN, ADD_COMPUTER_GUIDE))
}

/// Sessions with none anywhere: start one, or first add a computer to start it on.
pub fn no_sessions(online: bool) -> String {
    if online {
        block(sessions::TITLE, Some(sessions::BODY), Action::Button("/sessions/new", sessions::START))
    } else {
        block(sessions::TITLE, Some(sessions::NO_COMPUTER), Action::Button("/machines", sessions::ADD_COMPUTER))
    }
}

/// A command on one line with a Copy button (`dashboard.js` copies `data-copy`).
pub fn command(cmd: &str) -> String {
    format!(
        r#"<div class="cmd"><code>{c}</code><button class="btn btn-sm" type="button" data-copy="{c}" data-copied="{}">{}</button></div>"#,
        common::COPIED,
        common::COPY,
        c = esc(cmd)
    )
}

/// The quiet line a list shows with nothing in it, in place of an empty card: Approvals and Questions.
pub fn quiet(line: &str) -> String {
    format!(r#"<p class="quiet-empty">{}</p>"#, esc(line))
}

/// The computers before the first session: each one's name, its OS and "No sessions yet", and Start a session on one
/// that's online. The add-ons, accounts and versions wait for the Machines page.
pub fn machines_card(machines: &[(String, Vec<&Node>)]) -> String {
    let mut o = String::from(r#"<div class="list">"#);
    for (machine, nodes) in machines {
        let online = nodes.iter().find(|n| n.online);
        let os = nodes.iter().find_map(|n| n.status.as_ref().and_then(|x| x.os.as_deref()));
        let (d, word) = if online.is_some() {
            (dot("ok", "Online"), machines::NO_SESSIONS_YET)
        } else {
            (dot("bad", "Offline"), "Offline")
        };
        let _ = write!(
            o,
            r#"<div class="mgroup{}"><div class="mhead">{d}<h3>{}</h3><span class="mmeta">{}</span><span class="mstate">{word}</span></div>"#,
            if online.is_some() { "" } else { " is-off" },
            esc(machine),
            os_word(os),
        );
        if let Some(n) = online {
            let _ = write!(
                o,
                r#"<div class="mstart"><a class="btn btn-primary" href="/sessions/new?node={}">{}</a></div>"#,
                esc(&enc(&n.name)),
                esc(sessions::START)
            );
        }
        o.push_str("</div>");
    }
    o.push_str("</div>");
    o
}
