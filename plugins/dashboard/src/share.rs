//! The Share pane on a session's page (sc-9063): whom the session is shared with, each with Stop sharing, and a form
//! that shares it with a person or a team, to read or to chat. It's shown only for a session the signed-in person may
//! share (the control plane's `may_share`), and everything it does goes through the control plane's share API as that
//! person (`POST /v1/shares`, `POST /v1/shares/<id>/end`), so the control plane decides and records it as theirs.
//! A plain form: it works without JavaScript, like the dashboard's other forms.

use std::fmt::Write as _;

use serde_json::{Value, json};

use crate::icons::icon;
use crate::views::{esc, sec_head, tile};

/// What the pane shows: the session's current shares, whom it may go to, and what the last press said.
#[derive(Debug, Clone, Default)]
pub struct Sharing {
    /// As `GET /v1/shares?target=` lists them.
    pub shares: Vec<Value>,
    /// `(handle, name)`, from `GET /v1/shares/people?to=`.
    pub people: Vec<(String, String)>,
    pub teams: Vec<String>,
    /// The form open (after a press, or `?share=1`).
    pub open: bool,
    /// What the last press said, and whether it went through.
    pub note: Option<(bool, String)>,
}

impl Sharing {
    /// The pane's data from the control plane's answers (`GET /v1/shares?target=` and `GET /v1/shares/people?to=`),
    /// or None when the person may not share the session.
    pub fn from_answers(shares: &Value, people: Option<&Value>) -> Option<Sharing> {
        if shares["may_share"].as_bool() != Some(true) {
            return None;
        }
        let people_of = |p: &Value| -> Vec<(String, String)> {
            p["people"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| {
                            let h = x["handle"].as_str()?;
                            Some((h.to_string(), x["name"].as_str().unwrap_or_default().to_string()))
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        let teams_of = |p: &Value| -> Vec<String> {
            p["teams"]
                .as_array()
                .map(|a| a.iter().filter_map(|t| t.as_str().map(str::to_string)).collect())
                .unwrap_or_default()
        };
        Some(Sharing {
            shares: shares["shares"].as_array().cloned().unwrap_or_default(),
            people: people.map(people_of).unwrap_or_default(),
            teams: people.map(teams_of).unwrap_or_default(),
            ..Sharing::default()
        })
    }
}

/// The `session:<id>@<node>` a share names.
pub fn target(node: &str, id: &str) -> String {
    format!("session:{id}@{node}")
}

/// The form's fields, as the browser posts them.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct ShareForm {
    pub csrf: String,
    /// A handle, or `team:<name>`.
    #[serde(default)]
    pub to: String,
    /// `read` or `chat`.
    #[serde(default)]
    pub verb: String,
    /// A checkbox: present when ticked.
    #[serde(default)]
    pub agents: Option<String>,
    /// `hour`, `day`, `week` or `stopped`.
    #[serde(default, rename = "for")]
    pub how_long: String,
    #[serde(default)]
    pub why: String,
}

/// How long a share lasts, from the form's choice: until when, or None until it's stopped.
pub fn until(how_long: &str, now_ms: i64) -> Result<Option<i64>, String> {
    let hour = 3_600_000;
    Ok(match how_long {
        "hour" => Some(now_ms + hour),
        "day" => Some(now_ms + 24 * hour),
        "week" => Some(now_ms + 7 * 24 * hour),
        "stopped" => None,
        _ => return Err("Choose how long: an hour, a day, a week, or until you stop it.".into()),
    })
}

/// `POST /v1/shares`'s body for this form, or what's wrong with it.
pub fn body(node: &str, id: &str, f: &ShareForm, now_ms: i64) -> Result<Value, String> {
    let to = f.to.trim();
    if to.is_empty() {
        return Err("Choose whom to share it with.".into());
    }
    let verb = match f.verb.as_str() {
        "read" | "" => "read",
        "chat" => "chat",
        _ => return Err("Choose Read or Chat.".into()),
    };
    let until = until(&f.how_long, now_ms)?
        .map(|ms| jiff::Timestamp::from_millisecond(ms).map(|t| t.to_string()).unwrap_or_default());
    let why = f.why.trim();
    Ok(json!({
        "target": target(node, id),
        "to": to,
        "verb": verb,
        "agents": f.agents.is_some(),
        "until": until,
        "why": (!why.is_empty()).then_some(why),
    }))
}

/// What the person is told after a share went through: `{share}`, or `{pending, reason}` while it waits for approval.
pub fn done_words(answer: &Value) -> String {
    if answer["pending"].is_string() {
        let reason = answer["reason"].as_str().unwrap_or_default();
        return if reason.is_empty() {
            "That share waits for an approval: it starts once someone approves it.".into()
        } else {
            format!("That share waits for an approval: {reason}")
        };
    }
    let s = &answer["share"];
    let whom = whom(s);
    let level = if s["level"].as_str() == Some("chat") { "to chat" } else { "to read" };
    format!("Shared with {whom} {level}.")
}

/// Whom a share is with: a handle (or a name), or `team <name>`.
fn whom(s: &Value) -> String {
    let w = &s["with"];
    if let Some(t) = w["team"].as_str() {
        return format!("team {t}");
    }
    w["handle"]
        .as_str()
        .or_else(|| w["name"].as_str().filter(|n| !n.is_empty()))
        .unwrap_or("someone who left")
        .to_string()
}

/// One share's line under whom: its level, agents, and how long.
fn share_sub(s: &Value, now: i64) -> String {
    let mut parts = vec![if s["level"].as_str() == Some("chat") {
        "Chat: talks to it and approves its prompts".to_string()
    } else {
        "Read".to_string()
    }];
    if s["agents"].as_bool() == Some(true) {
        parts.push("their agents too".into());
    }
    let until = s["until"].as_str().and_then(|u| u.parse::<jiff::Timestamp>().ok()).map(|t| t.as_millisecond());
    parts.push(match until {
        Some(ms) if ms - now < 24 * 3_600_000 => format!("ends {}", crate::views::until(ms, now)),
        Some(ms) => format!("until {}", crate::views::until_words(ms)),
        None => "until you stop it".into(),
    });
    if let Some(by) = s["by"].as_str().filter(|b| !b.is_empty()) {
        parts.push(format!("shared by {}", by.strip_prefix("person:").unwrap_or(by)));
    }
    parts.join(" · ")
}

/// The pane, for the session `node`/`id`, with `csrf` in each form.
pub fn pane(node: &str, id: &str, s: &Sharing, csrf: &str, now: i64) -> String {
    let base = format!("/_/sessions/{}/{}", path_segment(node), path_segment(id));
    let mut o = String::new();
    let _ = write!(
        o,
        r#"<section aria-labelledby="s-sharing" class="sharing">{}"#,
        sec_head("s-sharing", "Sharing", (!s.shares.is_empty()).then_some(s.shares.len()), None)
    );
    if let Some((ok, text)) = &s.note {
        let _ = write!(
            o,
            r#"<div class="notice {}" role="{}">{}<p class="notice-text">{}</p></div>"#,
            if *ok { "is-ok" } else { "is-bad" },
            if *ok { "status" } else { "alert" },
            icon(if *ok { "check" } else { "alert-triangle" }),
            esc(text)
        );
    }
    if s.shares.is_empty() {
        o.push_str(r#"<p class="hint share-none">Not shared with anyone: only you, and whoever the access policy lets in, can see it.</p>"#);
    } else {
        o.push_str(r#"<div class="list">"#);
        for sh in &s.shares {
            let team = sh["with"]["team"].is_string();
            let name = sh["with"]["name"].as_str().filter(|n| !n.is_empty());
            let title = match (team, name) {
                (false, Some(n)) => format!("{} <span class=\"row-meta\">{}</span>", esc(n), esc(&whom(sh))),
                _ => esc(&whom(sh)),
            };
            let sid = sh["id"].as_str().unwrap_or_default();
            let _ = write!(
                o,
                r#"<div class="row row-tight">{}<div class="row-body"><p class="row-title">{title}</p><p class="row-sub">{}</p></div><div class="row-end"><form class="row-actions" method="post" action="{}/shares/{}/end"><input type="hidden" name="csrf" value="{}"><button class="btn btn-sm">Stop sharing</button></form></div></div>"#,
                tile(
                    if team { "users-group" } else { "user" },
                    if sh["level"].as_str() == Some("chat") { "accent" } else { "" }
                ),
                esc(&share_sub(sh, now)),
                esc(&base),
                esc(&path_segment(sid)),
                esc(csrf),
            );
        }
        o.push_str("</div>");
    }

    let picker = if s.people.is_empty() && s.teams.is_empty() {
        r#"<input class="input" name="to" required placeholder="a handle, or team:name" autocomplete="off" spellcheck="false">"#
            .to_string()
    } else {
        let mut p = String::from(
            r#"<select class="input" name="to" required><option value="">Choose a person or a team</option>"#,
        );
        if !s.people.is_empty() {
            p.push_str(r#"<optgroup label="People">"#);
            for (h, n) in &s.people {
                let label = if n.is_empty() || n == h { h.clone() } else { format!("{n} ({h})") };
                let _ = write!(p, r#"<option value="{}">{}</option>"#, esc(h), esc(&label));
            }
            p.push_str("</optgroup>");
        }
        if !s.teams.is_empty() {
            p.push_str(r#"<optgroup label="Teams">"#);
            for t in &s.teams {
                let _ = write!(p, r#"<option value="team:{}">Team {}</option>"#, esc(t), esc(t));
            }
            p.push_str("</optgroup>");
        }
        p.push_str("</select>");
        p
    };
    let _ = write!(
        o,
        r#"<details class="share-pane" id="share"{open}><summary class="btn btn-sm">{share_icon}Share</summary><form class="share-form" method="post" action="{action}"><input type="hidden" name="csrf" value="{csrf}">
<label class="field"><span class="label">With</span>{picker}</label>
<fieldset class="choices"><legend class="label">They may</legend>
<label class="choice"><input type="radio" name="verb" value="read" checked><span><span class="choice-title">Read</span><span class="sub">See it in their sessions and read its transcript.</span></span></label>
<label class="choice"><input type="radio" name="verb" value="chat"><span><span class="choice-title">Chat</span><span class="sub">Chat lets them talk to this session and approve its prompts, as if they were you. It asks for your passkey first.</span></span></label>
</fieldset>
<label class="choice choice-agents"><input type="checkbox" name="agents" value="1"><span><span class="choice-title">Also their agents</span><span class="sub">Their agents can read the transcript too. With Read only.</span></span></label>
<div class="form-fields">{for_field}
<label class="field"><span class="label">Why <span class="sub">(optional)</span></span><input class="input" name="why" maxlength="300" placeholder="Pairing on the review" autocomplete="off"></label></div>
<div class="share-actions"><button class="btn btn-primary">Share</button></div></form></details>"#,
        for_field = crate::settings::segmented_field(
            "for",
            "For",
            &[("hour", "An hour"), ("day", "A day"), ("week", "A week"), ("stopped", "Until you stop it")],
            "day",
            ""
        ),
        open = if s.open { " open" } else { "" },
        share_icon = icon("share"),
        action = esc(&format!("{base}/share")),
        csrf = esc(csrf),
    );
    o.push_str("</section>");
    o
}

/// One path segment, percent-encoded (a space as `%20`, never `+`).
pub fn path_segment(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            o.push(b as char);
        } else {
            let _ = write!(o, "%{b:02X}");
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(to: &str, verb: &str, agents: bool, how_long: &str, why: &str) -> ShareForm {
        ShareForm {
            csrf: "t".into(),
            to: to.into(),
            verb: verb.into(),
            agents: agents.then(|| "1".into()),
            how_long: how_long.into(),
            why: why.into(),
        }
    }

    #[test]
    fn the_form_becomes_the_apis_body() {
        let now = 1_800_000_000_000;
        let b = body("laptop", "s1", &form("sam", "read", true, "day", " pairing "), now).unwrap();
        assert_eq!(
            b,
            json!({"target": "session:s1@laptop", "to": "sam", "verb": "read", "agents": true,
                "until": jiff::Timestamp::from_millisecond(now + 86_400_000).unwrap().to_string(), "why": "pairing"})
        );
        let b = body("laptop", "s1", &form("team:qa", "chat", false, "stopped", ""), now).unwrap();
        assert_eq!((b["verb"].as_str(), b["until"].is_null(), b["why"].is_null()), (Some("chat"), true, true));
        assert!(body("laptop", "s1", &form("", "read", false, "day", ""), now).is_err(), "whom");
        assert!(body("laptop", "s1", &form("sam", "edit", false, "day", ""), now).is_err(), "read or chat");
        assert!(body("laptop", "s1", &form("sam", "read", false, "year", ""), now).is_err(), "how long");
    }

    #[test]
    fn only_a_session_they_may_share_has_a_pane() {
        assert!(Sharing::from_answers(&json!({"shares": [], "may_share": false}), None).is_none());
        assert!(Sharing::from_answers(&json!({"shares": []}), None).is_none(), "an answer without may_share");
        let s = Sharing::from_answers(
            &json!({"shares": [{"id": "sh1"}], "may_share": true}),
            Some(&json!({"people": [{"handle": "sam", "name": "Sam Rivera"}], "teams": ["qa"]})),
        )
        .unwrap();
        assert_eq!((s.shares.len(), s.people[0].0.as_str(), s.teams[0].as_str()), (1, "sam", "qa"));
    }

    #[test]
    fn the_pane_lists_shares_and_offers_the_form() {
        let now = 1_800_000_000_000;
        let s = Sharing {
            shares: vec![
                json!({"id": "sh 1", "with": {"handle": "sam", "name": "Sam <b>"}, "level": "read", "agents": true,
                       "until": jiff::Timestamp::from_millisecond(now + 3 * 86_400_000).unwrap().to_string(), "by": "person:alex"}),
                json!({"id": "sh2", "with": {"team": "qa"}, "level": "chat", "agents": false, "until": null}),
            ],
            people: vec![("jun".into(), "Jun Takeda".into())],
            teams: vec!["design".into()],
            open: true,
            note: Some((false, "The control plane refused: nobody here is called kim.".into())),
        };
        let o = pane("laptop", "s1", &s, "tok", now);
        assert!(o.contains("Sam &lt;b&gt;") && !o.contains("Sam <b>"), "{o}");
        assert!(o.contains("Read · their agents too · until") && o.contains("shared by alex"), "{o}");
        assert!(o.contains("team qa") && o.contains("Chat: talks to it and approves its prompts · until you stop it"));
        assert!(o.contains(r#"action="/_/sessions/laptop/s1/shares/sh%201/end""#), "{o}");
        assert_eq!(o.matches(r#"name="csrf" value="tok""#).count(), 3, "every form carries the token");
        // How long, as a segmented control with A day chosen (sc-11058).
        assert!(o.contains(r#"<input type="radio" name="for" value="day" checked><span>A day</span>"#), "{o}");
        assert!(!o.contains(r#"name="for"><option"#), "no dropdown for it");
        assert!(o.contains(r#"<option value="jun">Jun Takeda (jun)</option>"#) && o.contains(r#"value="team:design""#));
        assert!(o.contains("Chat lets them talk to this session and approve its prompts, as if they were you"));
        assert!(o.contains(r#"<details class="share-pane" id="share" open>"#));
        assert!(o.contains("nobody here is called kim") && o.contains(r#"role="alert""#), "{o}");
        let none = pane("laptop", "s1", &Sharing::default(), "tok", now);
        assert!(none.contains("Not shared with anyone") && none.contains(r#"placeholder="a handle, or team:name""#));
        assert!(!none.contains(" open>"));
    }
}
