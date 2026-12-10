//! `_fleetlayer.dev/mail/send`: an email the control plane already allowed (a page sent as an email), to one person's
//! verified address. The control plane decides who may send what to whom and keeps the audit; this checks only what
//! the provider would refuse or a person shouldn't get: a bad address, images that aren't images, too much, too often.

use std::collections::{HashMap, VecDeque};

use base64::Engine;
use fleetlayer_protocol::ext::MailSend;

use crate::outbox::Mail;

/// The most an email's images may weigh, decoded: under Postmark's 10 MB per message once base64 grows them.
pub const MAX_INLINE_BYTES: usize = 7 * 1024 * 1024;
/// The most images in one email.
pub const MAX_INLINE: usize = 60;
/// The most of these emails one person gets in a day, whoever sends them: the control plane limits each agent, and
/// this stops many agents together flooding someone.
pub const PER_PERSON_PER_DAY: usize = 50;
const DAY_MS: i64 = 24 * 3600 * 1000;

const TYPES: [&str; 3] = ["image/jpeg", "image/png", "image/gif"];

/// The email to queue, or why it can't go.
pub fn mail(s: &MailSend, now: i64) -> Result<Mail, String> {
    if s.key.is_empty() || s.key.len() > 200 {
        return Err("a key of 1 to 200 characters".into());
    }
    if s.kind.is_empty() || !s.kind.chars().all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c)) {
        return Err(format!("a kind of letters, digits, _, - and . ({:?})", s.kind));
    }
    s.to.parse::<lettre::Address>().map_err(|e| format!("the address: {e}"))?;
    if s.subject.trim().is_empty() || s.subject.contains(['\r', '\n']) || s.subject.chars().count() > 200 {
        return Err("a subject of one line, at most 200 characters".into());
    }
    if s.inline.len() > MAX_INLINE {
        return Err(format!("{} images, more than {MAX_INLINE}", s.inline.len()));
    }
    let mut total = 0;
    for i in &s.inline {
        if !TYPES.contains(&i.content_type.as_str()) {
            return Err(format!("{} is {}: only JPEG, PNG and GIF go inside an email", i.name, i.content_type));
        }
        if i.cid.is_empty() || !i.cid.chars().all(|c| c.is_ascii_alphanumeric() || "-_.@".contains(c)) {
            return Err(format!("{}'s content ID {:?}", i.name, i.cid));
        }
        if i.name.contains(['/', '\\', '\r', '\n', '"']) {
            return Err(format!("the file name {:?}", i.name));
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&i.data)
            .map_err(|e| format!("{} isn't base64: {e}", i.name))?;
        total += bytes.len();
    }
    if total > MAX_INLINE_BYTES {
        return Err(format!(
            "{:.1} MB of images, more than {} MB: link the rest to the page",
            total as f64 / 1e6,
            MAX_INLINE_BYTES / (1024 * 1024)
        ));
    }
    Ok(Mail {
        key: s.key.clone(),
        kind: s.kind.clone(),
        to: s.to.clone(),
        subject: s.subject.clone(),
        text: s.text.clone(),
        html: s.html.clone(),
        queued_at: now,
        tries: 0,
        next_at: 0,
        last_error: None,
        people: None,
        inline: s.inline.clone(),
    })
}

/// How many of these emails each person got in the last day (kept in memory: a restart forgets, and the control
/// plane's own limit on each agent still holds).
#[derive(Default)]
pub struct PerPerson(HashMap<String, VecDeque<i64>>);

impl PerPerson {
    /// Count one for `person` now, or refuse when they've had their day's worth.
    pub fn take(&mut self, person: &str, now: i64) -> Result<(), String> {
        let sent = self.0.entry(person.to_string()).or_default();
        while sent.front().is_some_and(|t| now - t >= DAY_MS) {
            sent.pop_front();
        }
        if sent.len() >= PER_PERSON_PER_DAY {
            return Err(format!("{person} has had {PER_PERSON_PER_DAY} of these emails today: try tomorrow"));
        }
        sent.push_back(now);
        Ok(())
    }

    /// Give back the count of one that didn't go into the outbox.
    pub fn undo(&mut self, person: &str) {
        if let Some(sent) = self.0.get_mut(person) {
            sent.pop_back();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleetlayer_protocol::ext::MailInline;

    fn sample() -> MailSend {
        MailSend {
            key: "page-1".into(),
            kind: "page".into(),
            person: "person:sam".into(),
            to: "sam@example.com".into(),
            subject: "Daily report".into(),
            text: "Hello".into(),
            html: "<p>Hello <img src=\"cid:a.jpg\"></p>".into(),
            inline: vec![MailInline {
                cid: "a.jpg".into(),
                content_type: "image/jpeg".into(),
                name: "a.jpg".into(),
                data: base64::engine::general_purpose::STANDARD.encode(b"\xff\xd8\xff"),
            }],
        }
    }

    #[test]
    fn an_allowed_email_is_queued_as_it_came() {
        let m = mail(&sample(), 5).unwrap();
        assert_eq!(
            (m.key.as_str(), m.kind.as_str(), m.to.as_str(), m.queued_at),
            ("page-1", "page", "sam@example.com", 5)
        );
        assert_eq!(m.inline.len(), 1);
    }

    #[test]
    fn what_a_provider_would_refuse_is_refused_first() {
        let bad = |f: &dyn Fn(&mut MailSend)| {
            let mut s = sample();
            f(&mut s);
            mail(&s, 0).unwrap_err()
        };
        assert!(bad(&|s| s.to = "not an address".into()).contains("address"));
        assert!(bad(&|s| s.subject = "two\nlines".into()).contains("subject"));
        assert!(bad(&|s| s.inline[0].content_type = "image/svg+xml".into()).contains("only JPEG, PNG and GIF"));
        assert!(bad(&|s| s.inline[0].data = "!!".into()).contains("base64"));
        assert!(bad(&|s| s.inline[0].cid = "a b".into()).contains("content ID"));
        assert!(bad(&|s| s.inline[0].name = "../a.jpg".into()).contains("file name"));
        assert!(bad(&|s| s.kind = "page kind".into()).contains("kind"));
        let big = base64::engine::general_purpose::STANDARD.encode(vec![0u8; MAX_INLINE_BYTES + 1]);
        assert!(bad(&|s| s.inline[0].data = big.clone()).contains("link the rest to the page"));
    }

    #[test]
    fn one_person_gets_at_most_a_days_worth() {
        let mut p = PerPerson::default();
        for i in 0..PER_PERSON_PER_DAY {
            p.take("person:sam", i as i64).unwrap();
        }
        assert!(p.take("person:sam", 100).unwrap_err().contains("try tomorrow"));
        p.take("person:kim", 100).unwrap();
        p.take("person:sam", DAY_MS + 1).unwrap();
        p.undo("person:sam");
        p.take("person:sam", DAY_MS + 2).unwrap();
    }
}
