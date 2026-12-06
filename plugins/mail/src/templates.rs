//! The emails' words: per kind, `subject.txt` and `body.txt` (minijinja), built in from `src/templates/<kind>/` and
//! replaced file by file from `templates_dir/<kind>/` when a deployer writes one. The HTML part is the text's, escaped,
//! in paragraphs, with only the sign-in service's own address made a link: nothing from an event becomes a link, and no
//! email carries a token, a code or a one-click action.

use std::path::Path;

use serde_json::Value;

/// The kinds that send an email, and their built-in words.
const BUILT_IN: &[(&str, &str, &str)] = &[
    (
        "approver.activated",
        include_str!("templates/approver.activated/subject.txt"),
        include_str!("templates/approver.activated/body.txt"),
    ),
    (
        "approver.removed",
        include_str!("templates/approver.removed/subject.txt"),
        include_str!("templates/approver.removed/body.txt"),
    ),
    (
        "signin.signed_in",
        include_str!("templates/signin.signed_in/subject.txt"),
        include_str!("templates/signin.signed_in/body.txt"),
    ),
    (
        "signin.passkey_added",
        include_str!("templates/signin.passkey_added/subject.txt"),
        include_str!("templates/signin.passkey_added/body.txt"),
    ),
    (
        "signin.passkey_renamed",
        include_str!("templates/signin.passkey_renamed/subject.txt"),
        include_str!("templates/signin.passkey_renamed/body.txt"),
    ),
    (
        "signin.passkey_removed",
        include_str!("templates/signin.passkey_removed/subject.txt"),
        include_str!("templates/signin.passkey_removed/body.txt"),
    ),
    (
        "signin.upstream_linked",
        include_str!("templates/signin.upstream_linked/subject.txt"),
        include_str!("templates/signin.upstream_linked/body.txt"),
    ),
    (
        "signin.upstream_unlinked",
        include_str!("templates/signin.upstream_unlinked/subject.txt"),
        include_str!("templates/signin.upstream_unlinked/body.txt"),
    ),
    (
        "signin.signed_out",
        include_str!("templates/signin.signed_out/subject.txt"),
        include_str!("templates/signin.signed_out/body.txt"),
    ),
    (
        "member.recovered",
        include_str!("templates/member.recovered/subject.txt"),
        include_str!("templates/member.recovered/body.txt"),
    ),
    (
        "member.role_changed",
        include_str!("templates/member.role_changed/subject.txt"),
        include_str!("templates/member.role_changed/body.txt"),
    ),
    (
        "member.removed",
        include_str!("templates/member.removed/subject.txt"),
        include_str!("templates/member.removed/body.txt"),
    ),
    (
        "member.joined",
        include_str!("templates/member.joined/subject.txt"),
        include_str!("templates/member.joined/body.txt"),
    ),
    (
        "member.admin_added",
        include_str!("templates/member.admin_added/subject.txt"),
        include_str!("templates/member.admin_added/body.txt"),
    ),
    (
        "access.window_opened",
        include_str!("templates/access.window_opened/subject.txt"),
        include_str!("templates/access.window_opened/body.txt"),
    ),
    (
        "signin.workload_key_confirmed",
        include_str!("templates/signin.workload_key_confirmed/subject.txt"),
        include_str!("templates/signin.workload_key_confirmed/body.txt"),
    ),
    (
        "signin.workload_key_revoked",
        include_str!("templates/signin.workload_key_revoked/subject.txt"),
        include_str!("templates/signin.workload_key_revoked/body.txt"),
    ),
];

pub fn kinds() -> impl Iterator<Item = &'static str> {
    BUILT_IN.iter().map(|(k, _, _)| *k)
}

pub struct Rendered {
    pub subject: String,
    pub text: String,
    pub html: String,
}

/// One part's template: the deployer's file if there is one, else the built-in.
fn source(dir: Option<&Path>, kind: &str, file: &str, built_in: &str) -> String {
    dir.and_then(|d| std::fs::read_to_string(d.join(kind).join(file)).ok()).unwrap_or_else(|| built_in.to_string())
}

/// The email for `kind` with `vars` (the event's body, plus `when` and `manage_url`), or None for a kind that sends
/// none.
pub fn render(dir: Option<&Path>, kind: &str, vars: &Value) -> Result<Option<Rendered>, String> {
    let Some((_, subject, body)) = BUILT_IN.iter().find(|(k, _, _)| *k == kind) else { return Ok(None) };
    let mut env = minijinja::Environment::new();
    env.set_auto_escape_callback(|_| minijinja::AutoEscape::None);
    let subject_src = source(dir, kind, "subject.txt", subject);
    let body_src = source(dir, kind, "body.txt", body);
    let ctx = minijinja::Value::from(minijinja::value::Serde(vars));
    let subject = env.render_str(&subject_src, ctx.clone()).map_err(|e| format!("{kind}/subject.txt: {e}"))?;
    let text = env.render_str(&body_src, ctx).map_err(|e| format!("{kind}/body.txt: {e}"))?;
    // A subject is one line, whatever an event's words held.
    let subject: String = subject.lines().next().unwrap_or_default().chars().filter(|c| !c.is_control()).collect();
    let manage = vars["manage_url"].as_str().unwrap_or_default();
    Ok(Some(Rendered {
        html: html(text.trim(), &[manage]),
        subject: subject.trim().to_string(),
        text: text.trim().into(),
    }))
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The text as simple HTML: escaped, a paragraph per blank-line block, and only the addresses in `links` made links
/// (the sign-in service's, or a page's address checked to be `https://`).
pub fn html(text: &str, links: &[&str]) -> String {
    let mut links: Vec<(String, String)> = links
        .iter()
        .filter(|l| !l.is_empty())
        .map(|l| (escape(l), format!("<a href=\"{0}\">{0}</a>", escape(l))))
        .collect();
    // The longest first, so an address that starts another (a dashboard and a page under it) never splits its link.
    links.sort_by_key(|(plain, _)| std::cmp::Reverse(plain.len()));
    let paragraphs: Vec<String> = text
        .split("\n\n")
        .map(|p| {
            let mut p = escape(p.trim()).replace('\n', "<br>");
            // One address a paragraph is made a link: the words around it never hold two.
            if let Some((plain, a)) = links.iter().find(|(plain, _)| p.contains(plain.as_str())) {
                p = p.replace(plain.as_str(), a);
            }
            format!("<p>{p}</p>")
        })
        .collect();
    format!(
        "<!doctype html><html><body style=\"font-family: Inter, -apple-system, 'Segoe UI', Roboto, Helvetica, Arial, sans-serif; font-size: 15px; \
         line-height: 1.5; color: #222; max-width: 560px\">{}</body></html>",
        paragraphs.join("\n")
    )
}
