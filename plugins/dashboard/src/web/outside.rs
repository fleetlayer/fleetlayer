//! `/outside-agents`: the agents in other apps (a Muse character, a bot) that reach the fleet's sessions through the
//! door with a key (sc-12803). A person sees and manages their own; an admin sees everyone's. Read and changed only
//! through the control plane's `/v1/outside-agents`, as the signed-in person, which checks who may. A key is shown
//! once, on the page that made it, and never put in an address. A child of `web`, so it uses the page helpers as
//! they are.

use super::*;
use crate::icons::icon;
use crate::views::{ago, sec_head, tile};

/// The page's address.
pub(super) const HERE: &str = "/outside-agents";

/// The flash slot a new key waits in until the full page shows it.
const FLASH: &str = "outside-key";

fn enc_path(s: &str) -> String {
    form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// The page: a key just made, the agents, the one open inbox, and the form to add one.
/// `whole`: the full page, not a live refresh of part of it. Only the full page takes the key, so a refresh can't take
/// it first or wipe it while the person copies it (hosted audit).
pub(super) async fn page(app: &App, v: &Viewer, inbox: Option<&str>, whole: bool) -> String {
    let got = match &app.source {
        Source::Demo(d) => Ok(d.outside_agents()),
        Source::Control(c) => c.get_for("/v1/outside-agents", app.acting_as(v)).await,
    };
    let list = match got {
        Ok(d) => d,
        Err(Failed::Refused(why) | Failed::Unauthorized(why)) => return crate::admin::refused("Outside agents", &why),
        Err(e) => return crate::admin::refused("Outside agents", &format!("The control plane didn't answer: {e}.")),
    };
    // A key made a moment ago, kept for this session and shown once: "<address>\n<key>".
    let made = if whole { app.take_flash(FLASH, &v.csrf).await } else { None };
    let made = made.and_then(|f| f.split_once('\n').map(|(a, k)| (a.to_string(), k.to_string())));
    let open = match inbox {
        Some(a) => Some((a.to_string(), answers(app, v, a).await)),
        None => None,
    };
    render(&list, &v.csrf, crate::views::now_ms(), made.as_ref(), open.as_ref())
}

async fn answers(app: &App, v: &Viewer, address: &str) -> Result<Value, String> {
    let got = match &app.source {
        Source::Demo(_) => Ok(crate::demo::outside_inbox(address)),
        Source::Control(c) => {
            c.get_for(&format!("/v1/outside-agents/{}/inbox", enc_path(address)), app.acting_as(v)).await
        }
    };
    got.map_err(|e| failed_words(&e))
}

fn form(csrf: &str, action: &str, class: &str) -> String {
    format!(
        r#"<form class="{class}" method="post" action="/_/outside-agents/{action}"><input type="hidden" name="csrf" value="{}">"#,
        esc(csrf)
    )
}

/// A destructive action behind the page's own confirmation: the button opens a line saying what happens, with the
/// red button that does it.
fn confirm(csrf: &str, action: &str, label: &str, what: &str) -> String {
    format!(
        r#"<details class="confirm"><summary class="btn btn-sm">{label}</summary><div class="confirm-pop"><p>{}</p>{}<button class="btn btn-sm btn-danger">{label}</button></form></div></details>"#,
        esc(what),
        form(csrf, action, "row-actions"),
    )
}

/// Who the agent may message, from the rules that name it.
fn may(a: &Value) -> String {
    let to: Vec<String> = a["mayMessage"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|r| r["to"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_string)))
        .collect();
    if to.is_empty() {
        return r#"Can't message anyone yet: a rule on the <a href="/rules">Rules</a> page has to allow it"#
            .to_string();
    }
    let names: Vec<String> = to.iter().map(|t| format!(r#"<span class="addr">{}</span>"#, esc(t))).collect();
    format!("Can message {}", names.join(", "))
}

pub(super) fn render(
    v: &Value,
    csrf: &str,
    now: i64,
    made: Option<&(String, String)>,
    open: Option<&(String, Result<Value, String>)>,
) -> String {
    let agents: Vec<&Value> = v["agents"].as_array().into_iter().flatten().collect();
    let admin = v["admin"].as_bool().unwrap_or(false);
    let mut o = String::from(r#"<div class="page-head"><h1>Outside agents</h1></div>"#);
    if let Some((address, key)) = made {
        let _ = write!(
            o,
            r#"<div class="notice is-ok key-once" role="status" data-keep="key-once" data-keep-always>{}<div><p class="notice-text"><strong>Key for {}.</strong> Paste it into the app's settings now: it isn't shown again.</p>{}</div></div>"#,
            icon("key"),
            esc(address),
            crate::first_run::command(key)
        );
    }
    if agents.is_empty() {
        let _ = write!(
            o,
            r#"<div class="first"><h2>Agents in other apps show up here</h2><p>Add one to get its key. A rule then lets it message your sessions.</p></div><div class="list"><div class="row">{}</div></div>"#,
            add_form(csrf)
        );
        return o;
    }
    o.push_str(r#"<section aria-labelledby="outside-h">"#);
    o.push_str(&sec_head("outside-h", "Outside agents", Some(agents.len()), None));
    o.push_str(r#"<div class="list">"#);
    for a in &agents {
        let address = a["address"].as_str().unwrap_or("");
        let at = enc_path(address);
        let title = a["title"].as_str().filter(|t| !t.is_empty());
        let mut sub = may(a);
        if admin && let Some(owner) = a["owner"].as_str() {
            let _ = write!(sub, " · {}", esc(owner.strip_prefix("person:").unwrap_or(owner)));
        }
        let key_at = a["rotatedAt"].as_i64().or(a["createdAt"].as_i64());
        if let Some(t) = key_at {
            let _ = write!(sub, " · key made {}", esc(&ago(t, now)));
        }
        let n = a["answers"].as_i64().unwrap_or(0);
        let answers = match n {
            0 => String::new(),
            n => format!(
                r#" · <a href="{HERE}?inbox={at}#inbox">{}</a>"#,
                if n == 1 { "1 answer waiting".to_string() } else { format!("{n} answers waiting") }
            ),
        };
        let heading = match title {
            Some(t) => format!(r#"{} <span class="sub addr">{}</span>"#, esc(t), esc(address)),
            None => format!(r#"<span class="addr">{}</span>"#, esc(address)),
        };
        let _ = write!(
            o,
            r#"<div class="row">{}<div class="row-body"><p class="row-title">{heading}</p><p class="row-sub">{sub}{answers}</p></div><div class="row-end row-end-inline">{}<button class="btn btn-sm">New key</button></form>{}</div></div>"#,
            tile("world", ""),
            form(csrf, &format!("{at}/key"), "row-actions"),
            confirm(
                csrf,
                &format!("{at}/remove"),
                "Remove",
                &format!("Remove {address}? Its key stops working and its answers are deleted."),
            ),
        );
    }
    o.push_str("</div></section>");
    if let Some((address, got)) = open {
        o.push_str(&inbox(csrf, address, got, now));
    }
    o.push_str(r#"<section aria-labelledby="add-h">"#);
    o.push_str(&sec_head("add-h", "Add an outside agent", None, None));
    let _ = write!(o, r#"<div class="list"><div class="row">{}</div></div></section>"#, add_form(csrf));
    o
}

/// The answers the fleet's sessions wrote back, waiting for the agent to read them.
fn inbox(csrf: &str, address: &str, got: &Result<Value, String>, now: i64) -> String {
    let mut o = String::from(r#"<section id="inbox" aria-labelledby="inbox-h">"#);
    let answers: Vec<&Value> = match got {
        Ok(v) => v["answers"].as_array().into_iter().flatten().collect(),
        Err(why) => {
            o.push_str(&sec_head("inbox-h", &format!("Answers for {address}"), None, None));
            let _ = write!(o, r#"<p class="hint">Couldn't read them: {}</p></section>"#, esc(why));
            return o;
        }
    };
    o.push_str(&sec_head("inbox-h", &format!("Answers for {address}"), Some(answers.len()), None));
    if answers.is_empty() {
        o.push_str(r#"<p class="hint">No answers waiting.</p></section>"#);
        return o;
    }
    o.push_str(r#"<div class="list">"#);
    for a in &answers {
        let from = a["fromTitle"].as_str().filter(|t| !t.is_empty()).or(a["from"].as_str()).unwrap_or("");
        let at = a["at"].as_i64().map(|t| ago(t, now)).unwrap_or_default();
        let _ = write!(
            o,
            r#"<div class="row"><div class="row-body"><p class="row-title">{} <span class="sub">{}</span></p><p class="answer-text">{}</p></div></div>"#,
            esc(from),
            esc(&at),
            esc(a["text"].as_str().unwrap_or(""))
        );
    }
    let _ = write!(
        o,
        r#"</div><div class="row-actions inbox-clear">{}</div></section>"#,
        confirm(
            csrf,
            &format!("{}/clear", enc_path(address)),
            "Clear answers",
            &format!("Delete every answer waiting for {address}? It won't be able to read them."),
        )
    );
    o
}

fn add_form(csrf: &str) -> String {
    format!(
        r#"{}{}<div class="row-body form-fields"><label class="field"><span class="label">Name</span><input class="input" name="name" required pattern="[A-Za-z0-9][A-Za-z0-9._-]{{0,63}}" placeholder="kiwi" autocomplete="off" spellcheck="false"></label><label class="field"><span class="label">App</span><input class="input" name="app" required pattern="[A-Za-z0-9][A-Za-z0-9._-]{{0,63}}" placeholder="muse" autocomplete="off" spellcheck="false"></label></div><div class="row-end"><span class="label form-spacer" aria-hidden="true">&nbsp;</span><button class="btn btn-primary">{}Add outside agent</button></div></form>"#,
        form(csrf, "add", "add-form"),
        // The row's grid wants its tile first, or the button falls off a narrow screen.
        tile("plus", ""),
        icon("plus")
    )
}

#[derive(Deserialize)]
pub(super) struct AddForm {
    csrf: String,
    name: String,
    app: String,
}

#[derive(Deserialize)]
pub(super) struct CsrfForm {
    csrf: String,
}

/// Shows `address`'s new `key` once, on the page, for this session only.
async fn show_key(app: &App, v: &Viewer, address: &str, r: &Value) -> Response {
    let Some(key) = r["key"].as_str() else {
        return back_bad(&HeaderMap::new(), Some(HERE), "The control plane made no key: try again.");
    };
    app.set_flash(FLASH, &v.csrf, &format!("{address}\n{key}")).await;
    Redirect::to(HERE).into_response()
}

/// `POST /_/outside-agents/add`: a new outside agent of this person's, its key shown once.
pub(super) async fn add(State(app): St, headers: HeaderMap, Form(f): Form<AddForm>) -> Response {
    let v = match actor(&app, &headers, &f.csrf).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let address = format!("{}@{}", f.name.trim().to_lowercase(), f.app.trim().to_lowercase());
    let done = match &app.source {
        Source::Demo(_) => Ok(serde_json::json!({"key": "flk_out_demo"})),
        Source::Control(c) => {
            c.post_in_session(
                "/v1/outside-agents",
                &serde_json::json!({"address": address}),
                app.acting_as(&v),
                app.acting_sid(&v),
            )
            .await
        }
    };
    match done {
        Ok(r) => {
            tracing::info!(who = %v.label(), %address, "added an outside agent from the dashboard");
            show_key(&app, &v, &address, &r).await
        }
        Err(e) => back_bad(&headers, Some(HERE), &failed_words(&e)),
    }
}

/// `POST /_/outside-agents/<address>/key`: a new key, the old one stopping at once. The control plane wants the
/// person's passkey from the last ten minutes, so an older sign-in goes through the passkey first and comes back.
pub(super) async fn key(
    State(app): St,
    headers: HeaderMap,
    UrlPath(address): UrlPath<String>,
    Form(f): Form<CsrfForm>,
) -> Response {
    let v = match actor(&app, &headers, &f.csrf).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !v.fresh(crate::admin::FRESH_SECS) && app.auth.oidc.is_some() {
        let next = format!("{HERE}?msg={}", enc_path("Signed in again with your passkey. Now press New key again."));
        return Redirect::to(&format!("/_/login/start?fresh=1&next={}", enc_path(&next))).into_response();
    }
    let done = match &app.source {
        Source::Demo(_) => Ok(serde_json::json!({"key": "flk_out_demo"})),
        Source::Control(c) => {
            let path = format!("/v1/outside-agents/{}/key", enc_path(&address));
            c.post_in_session(&path, &serde_json::json!({}), app.acting_as(&v), app.acting_sid(&v)).await
        }
    };
    match done {
        Ok(r) => {
            tracing::info!(who = %v.label(), %address, "gave an outside agent a new key from the dashboard");
            show_key(&app, &v, &address, &r).await
        }
        Err(e) => back_bad(&headers, Some(HERE), &failed_words(&e)),
    }
}

/// `POST /_/outside-agents/<address>/remove` and `/clear`: remove the agent, or delete the answers waiting for it.
async fn delete(app: Arc<App>, headers: HeaderMap, address: String, csrf: &str, inbox: bool) -> Response {
    let v = match actor(&app, &headers, csrf).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let path = format!("/v1/outside-agents/{}{}", enc_path(&address), if inbox { "/inbox" } else { "" });
    let done = match &app.source {
        Source::Demo(_) => Ok(serde_json::json!({})),
        Source::Control(c) => c.delete_for(&path, app.acting_as(&v)).await,
    };
    match done {
        Ok(_) if inbox => {
            tracing::info!(who = %v.label(), %address, "cleared an outside agent's answers from the dashboard");
            back(&headers, Some(HERE), &format!("Answers for {address} deleted."))
        }
        Ok(_) => {
            tracing::info!(who = %v.label(), %address, "removed an outside agent from the dashboard");
            back(&headers, Some(HERE), &format!("Removed {address}. Its key no longer works."))
        }
        Err(e) => back_bad(&headers, Some(HERE), &failed_words(&e)),
    }
}

pub(super) async fn remove(
    State(app): St,
    headers: HeaderMap,
    UrlPath(address): UrlPath<String>,
    Form(f): Form<CsrfForm>,
) -> Response {
    delete(app, headers, address, &f.csrf, false).await
}

pub(super) async fn clear(
    State(app): St,
    headers: HeaderMap,
    UrlPath(address): UrlPath<String>,
    Form(f): Form<CsrfForm>,
) -> Response {
    delete(app, headers, address, &f.csrf, true).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mine() -> Value {
        crate::demo::outside_agents()
    }

    #[test]
    fn a_key_shows_once_with_copy_and_the_list_says_who_each_may_message() {
        let made = ("kiwi@muse".to_string(), "flk_out_abc".to_string());
        let o = render(&mine(), "tok", crate::views::now_ms(), Some(&made), None);
        assert!(o.contains("Key for kiwi@muse") && o.contains(r#"data-copy="flk_out_abc""#), "{o}");
        assert!(o.contains("Can message") && o.contains("billing@workers"), "{o}");
        assert!(o.contains("Can&#x27;t message anyone yet") || o.contains("Can't message anyone yet"), "{o}");
        assert!(o.contains("/_/outside-agents/kiwi%40muse/key"), "{o}");
        assert!(o.contains("Add outside agent"));
    }

    #[test]
    fn with_none_it_says_what_shows_here_and_offers_to_add_one() {
        let o = render(&serde_json::json!({"agents": [], "admin": false}), "tok", 0, None, None);
        assert!(o.contains("Agents in other apps show up here") && o.contains("btn-primary"), "{o}");
        assert!(!o.contains("<section"), "no list with nothing in it: {o}");
    }

    #[test]
    fn an_open_inbox_lists_its_answers_and_can_be_cleared() {
        let open = ("kiwi@muse".to_string(), Ok(crate::demo::outside_inbox("kiwi@muse")));
        let o = render(&mine(), "tok", crate::views::now_ms(), None, Some(&open));
        assert!(o.contains("Answers for kiwi@muse") && o.contains("/kiwi%40muse/clear"), "{o}");
        let none = ("fig@muse".to_string(), Ok(serde_json::json!({"answers": []})));
        assert!(render(&mine(), "tok", 0, None, Some(&none)).contains("No answers waiting."));
    }

    /// A live refresh of the page never takes a key waiting to be shown, and the key's slot isn't an invite's.
    #[tokio::test]
    async fn a_refresh_leaves_the_key_for_the_full_page() {
        let (app, cookie, csrf, _) = super::super::tests::signed_in_person("delegate").await;
        app.set_flash(FLASH, &csrf, "kiwi@muse\nflk_out_abc").await;
        app.set_flash("invite", &csrf, "c0de").await;
        let _ = super::super::tests::get_page(&app, "/outside-agents?fragment=1", &cookie).await;
        let page = super::super::tests::get_page(&app, "/outside-agents", &cookie).await;
        assert!(page.contains(r#"data-copy="flk_out_abc""#), "the full page shows it: {page}");
        assert_eq!(app.take_flash(FLASH, &csrf).await, None, "once");
        assert_eq!(app.take_flash("invite", &csrf).await.as_deref(), Some("c0de"), "Outside agents left the invite");
    }
}
