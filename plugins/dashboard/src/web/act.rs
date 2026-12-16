//! The session page's message box, Stop, Send now, prompt answers, Restart, Model, slash commands and Rename, sent to
//! the control plane as the person (sc-9814; Restart sc-10353; Model and commands sc-10674; Rename sc-12754). A child of `web`, so it uses
//! the page helpers as they are.

use super::*;

#[derive(Deserialize)]
pub(super) struct SayForm {
    csrf: String,
}

/// The most a message from the message box may be, as the control plane takes from anyone but a device.
const SAY_MAX: usize = crate::prompt::WORDS_MAX;

/// What the message box's three buttons ask the control plane to do, as the person.
enum Act {
    /// Words, the pictures with them (sc-9814, stage 4), and the page's own ID for the message, so a retry after a
    /// send that seemed to fail is never typed twice.
    Say(String, Vec<crate::pictures::Sent>, Vec<crate::pictures::SentFile>, Option<String>),
    Interrupt,
    SendNow,
    /// Close it and resume it by its ID in the same tab (sc-10353); `true` even mid-turn.
    Restart(bool),
    /// The prompt card's fields (sc-9814, stage 3), checked against the prompt the session shows now.
    Answer(Vec<(String, String)>),
    /// Move it to another model, for this session only (sc-10674).
    Model(String),
    /// Type one of its slash commands in (sc-10674).
    Command(String),
    /// Rename its tab (sc-12754).
    Rename(String),
}

/// `POST /_/sessions/<node>/<id>/say`, `/interrupt` and `/send-now`: the message box (sc-9814, stage 2). Sent as the
/// person (the control plane's say, interrupt and send-now with Fleetlayer-Person, for anyone who may view the dashboard, checked as their `attach` and
/// audited as them, as the phone's are), never with the dashboard's own rights. The page's script asks for JSON
/// (`{ok, words}`); without script, the form posts and comes back to the page with what happened.
async fn session_act(app: Arc<App>, headers: HeaderMap, node: String, id: String, csrf: &str, act: Act) -> Response {
    let json =
        headers.get(header::ACCEPT).and_then(|a| a.to_str().ok()).is_some_and(|a| a.contains("application/json"));
    let here = format!("/sessions/{}/{}", enc(&node), enc(&id));
    let done = |ok: bool, words: String| -> Response {
        if json {
            let status = if ok { StatusCode::OK } else { StatusCode::UNPROCESSABLE_ENTITY };
            return no_store((status, axum::Json(serde_json::json!({"ok": ok, "words": words}))).into_response());
        }
        Redirect::to(&format!("{here}?{}", flash_qs(&headers, if ok { "said" } else { "unsaid" }, &words)))
            .into_response()
    };
    // Anyone who may view the dashboard and has the page's form: whether they may write to this session is the
    // control plane's to decide (their `attach`), not the dashboard's admin right.
    let v = match viewer(&app, &headers, &here).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !auth_eq(&v.csrf, csrf) {
        if json {
            return no_store(
                (
                    StatusCode::FORBIDDEN,
                    axum::Json(
                        serde_json::json!({"ok": false, "words": "That page had expired: reload it and send again."}),
                    ),
                )
                    .into_response(),
            );
        }
        return expired();
    }
    // What the page showed will do, when the session is still there (and, for an answer, still on that prompt): the
    // control plane and the node decide whether it may go.
    let prompt = match &act {
        Act::Answer(fields) => fields.iter().find(|(k, _)| k == "prompt").map(|(_, v)| v.clone()),
        _ => None,
    };
    let snap = app
        .snapshot_for_action(&v, |snap| {
            snap.sessions.iter().any(|s| {
                s.node == node
                    && s.session_id == id
                    && prompt.as_deref().is_none_or(|p| {
                        crate::prompt::of(s).and_then(|x| x["id"].as_str().map(|i| i == p)).unwrap_or(false)
                    })
            })
        })
        .await;
    if !snap.sessions.iter().any(|s| s.node == node && s.session_id == id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Err(why) = can_say(&app, &v) {
        return done(false, why.to_string());
    }
    let mut then = None;
    let (path, mut body) = match &act {
        Act::Answer(fields) => {
            let x = snap.sessions.iter().find(|s| s.node == node && s.session_id == id).expect("checked above");
            match crate::prompt::answer(x, fields) {
                Ok(a) => {
                    then = a.then;
                    let prompt = fields.iter().find(|(k, _)| k == "prompt").map(|(_, v)| v.clone()).unwrap_or_default();
                    ("/v1/sessions/answer", serde_json::json!({"prompt": prompt, "answers": a.answers}))
                }
                Err(why) => return done(false, why),
            }
        }
        Act::Say(text, pictures, files, message_id) => {
            let text = text.replace("\r\n", "\n");
            if text.trim().is_empty() && pictures.is_empty() && files.is_empty() {
                return done(false, "Write something first.".into());
            }
            if text.chars().count() > SAY_MAX {
                return done(false, format!("That's too long to send: at most {} characters.", SAY_MAX));
            }
            let x = snap.sessions.iter().find(|s| s.node == node && s.session_id == id).expect("checked above");
            let images = match crate::pictures::check(x, pictures) {
                Ok(i) => i,
                Err(why) => return done(false, why),
            };
            let files = match crate::pictures::check_files(x, files, &images) {
                Ok(f) => f,
                Err(why) => return done(false, why),
            };
            let mut b = serde_json::json!({"text": text, "from": "dashboard"});
            if !images.is_empty() {
                b["images"] = Value::Array(images);
            }
            if !files.is_empty() {
                b["files"] = Value::Array(files);
            }
            // As the control plane takes one: 8 to 64 letters, digits, - or _. The page's own, so a retry is typed
            // once; one made here otherwise (the form without JavaScript, which never retries), so it can be sealed.
            let m = message_id
                .as_deref()
                .filter(|m| {
                    (8..=64).contains(&m.len())
                        && m.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
                })
                .map(str::to_string)
                .unwrap_or_else(|| new_message_id("dash"));
            b["messageId"] = Value::String(m);
            ("/v1/sessions/say", b)
        }
        Act::Interrupt => ("/v1/sessions/interrupt", serde_json::json!({})),
        Act::SendNow => ("/v1/sessions/send-now", serde_json::json!({})),
        Act::Restart(now) => ("/v1/sessions/restart", serde_json::json!({"now": now})),
        Act::Model(model) => ("/v1/sessions/model", serde_json::json!({"model": model})),
        Act::Command(command) => ("/v1/sessions/command", serde_json::json!({"command": command})),
        Act::Rename(tab) => ("/v1/sessions/rename", serde_json::json!({"tab": tab.trim()})),
    };
    body["to"] = Value::String(format!("{id}@{node}"));
    // A signed-in person's words sealed to the session's node by the dashboard's own, where it's set up to (sc-10486):
    // only the envelope and the message ID go to the control plane.
    if matches!(act, Act::Say(..))
        && let Err(why) = seal_for(&app, &v, &node, &id, &mut body).await
    {
        return done(false, format!("Not sent: {why}."));
    }
    let answer = match (&app.source, app.acting_as(&v)) {
        (Source::Demo(_), _) => Ok(
            serde_json::json!({"done": match &act { Act::Say(..) => "said", Act::Interrupt => "stopped", Act::SendNow => "sent_now", Act::Answer(_) => "answered", Act::Restart(_) => "restarted", Act::Model(_) => "model_set", Act::Command(_) => "typed", Act::Rename(_) => "renamed" },
                "model": match &act { Act::Model(m) => serde_json::json!({"name": m}), _ => Value::Null }}),
        ),
        (Source::Control(c), person) => c.post_for(path, &body, person).await,
    };
    match answer {
        Ok(a) => {
            tracing::info!(who = %v.label(), %node, session = %id, path, done = ?a["done"].as_str(), "acted in a session from the dashboard");
            let mut words = act_words(a["done"].as_str().unwrap_or_default()).to_string();
            // A model change says which model it's on now, in the agent's own name for it.
            if let Some(model) = a["model"]["name"].as_str() {
                words = match a["done"].as_str() {
                    Some("unchanged") => format!("It's already on {model}."),
                    _ => format!("Now on {model}, for this session."),
                };
            }
            if let Some(note) = a["note"].as_str().filter(|_| matches!(a["done"].as_str(), Some("skipped" | "failed")))
            {
                words = format!("{} {}.", words.trim_end_matches('.'), note.trim_end_matches('.'));
            }
            // A refusal with words: the option first, then what to do instead, as a message it reads next.
            if let Some(text) = then {
                let mut say = serde_json::json!({"to": body["to"], "text": text, "from": "dashboard", "messageId": new_message_id("dash")});
                match seal_for(&app, &v, &node, &id, &mut say).await {
                    Err(why) => words = format!("Answered. Your note to the agent wasn't sent: {why}."),
                    Ok(()) => {
                        let said = match (&app.source, app.acting_as(&v)) {
                            (Source::Demo(_), _) => Ok(Value::Null),
                            (Source::Control(c), person) => c.post_for("/v1/sessions/say", &say, person).await,
                        };
                        if let Err(e) = said {
                            words = format!("Answered, but what to do instead didn't go: {}", act_refused(&e));
                        }
                    }
                }
            }
            app.cache.forget().await;
            done(true, words)
        }
        // It may have gone through: the page keeps the message's ID for a retry, which then never types it twice.
        Err(e @ Failed::Down(_)) if json => no_store(
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                axum::Json(serde_json::json!({"ok": false, "words": act_refused(&e), "retry": true})),
            )
                .into_response(),
        ),
        Err(e) => done(false, act_refused(&e)),
    }
}

/// What a send, Stop or Send now did, in words.
fn act_words(done: &str) -> &'static str {
    match done {
        "said" => "Sent.",
        "steered" => "Sent: it reads it in the turn it's taking.",
        "queued" => "Queued: it reads it when this turn ends.",
        "stopped" => "Stopped.",
        "interrupted" => "Stop went in, but it still reads as working: it may be on a queued message.",
        "sent_now" => "It's reading its queue now.",
        "answered" => "Answered.",
        "pressed" => "Asked it to read its queue now.",
        "restarted" => "Restarted: it's back in its tab.",
        "restarting" => "It's working: it restarts when this turn ends.",
        "skipped" => "Not restarted:",
        "failed" => "The restart failed:",
        "typed" => "Typed in.",
        "renamed" => "Renamed.",
        _ => "Done.",
    }
}

/// Why the control plane didn't do it, in its own words.
fn act_refused(e: &Failed) -> String {
    match e {
        Failed::Refused(m) | Failed::Unauthorized(m) | Failed::Missing(m) => {
            format!("Not sent: {}", m.trim_end_matches('.')) + "."
        }
        Failed::Down(m) => format!("That didn't go through: {m}. Try again."),
    }
}

/// A message with pictures, as the page's script sends it (JSON: a form would carry the pictures half as big again).
#[derive(Deserialize)]
struct SayJson {
    csrf: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    images: Vec<crate::pictures::Sent>,
    #[serde(default)]
    files: Vec<crate::pictures::SentFile>,
    #[serde(default, rename = "messageId")]
    message_id: Option<String>,
}

/// How many message bodies the dashboard reads at once: with pictures, one may be 14 MB.
static SAY_BODIES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

pub(super) async fn session_say(
    State(app): St,
    headers: HeaderMap,
    UrlPath((node, id)): UrlPath<(String, String)>,
    body: axum::body::Body,
) -> Response {
    // Who's asking is settled before a byte of the body is read, which may be 14 MB with pictures: a few at a time,
    // each given half a minute to arrive.
    if let Err(r) = viewer(&app, &headers, &format!("/sessions/{}/{}", enc(&node), enc(&id))).await {
        return r;
    }
    let Ok(_slot) = SAY_BODIES.try_acquire() else {
        return (StatusCode::TOO_MANY_REQUESTS, "Too many messages are arriving at once: send it again.")
            .into_response();
    };
    let body = match tokio::time::timeout(
        std::time::Duration::from_secs(30),
        axum::body::to_bytes(body, crate::pictures::BODY_MAX),
    )
    .await
    {
        Ok(Ok(b)) => b,
        Ok(Err(_)) => return (StatusCode::PAYLOAD_TOO_LARGE, "That message is too big to send.").into_response(),
        Err(_) => {
            return (StatusCode::REQUEST_TIMEOUT, "That message took too long to arrive: send it again.")
                .into_response();
        }
    };
    drop(_slot);
    let json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|t| t.starts_with("application/json"));
    let (csrf, text, images, files, message_id) = if json {
        match serde_json::from_slice::<SayJson>(&body) {
            Ok(f) => (f.csrf, f.text, f.images, f.files, f.message_id),
            Err(_) => {
                return (StatusCode::BAD_REQUEST, "That message didn't arrive whole: send it again.").into_response();
            }
        }
    } else {
        let field = |k: &str| {
            form_urlencoded::parse(&body).find(|(f, _)| f == k).map(|(_, v)| v.into_owned()).unwrap_or_default()
        };
        let m = field("messageId");
        (field("csrf"), field("text"), vec![], vec![], (!m.is_empty()).then_some(m))
    };
    session_act(app, headers, node, id, &csrf, Act::Say(text, images, files, message_id)).await
}

/// `POST /_/sessions/<node>/<id>/answer`: the prompt card's form (sc-9814, stage 3), as the person, through the control
/// plane's answer. Its fields repeat (a multiple choice's ticks), so they're read as pairs, not into a struct.
pub(super) async fn session_answer(
    State(app): St,
    headers: HeaderMap,
    UrlPath((node, id)): UrlPath<(String, String)>,
    body: axum::body::Bytes,
) -> Response {
    let fields: Vec<(String, String)> = form_urlencoded::parse(&body).into_owned().collect();
    let csrf = fields.iter().find(|(k, _)| k == "csrf").map(|(_, v)| v.clone()).unwrap_or_default();
    session_act(app, headers, node, id, &csrf, Act::Answer(fields)).await
}

pub(super) async fn session_interrupt(
    State(app): St,
    headers: HeaderMap,
    UrlPath((node, id)): UrlPath<(String, String)>,
    Form(f): Form<SayForm>,
) -> Response {
    session_act(app, headers, node, id, &f.csrf, Act::Interrupt).await
}

pub(super) async fn session_send_now(
    State(app): St,
    headers: HeaderMap,
    UrlPath((node, id)): UrlPath<(String, String)>,
    Form(f): Form<SayForm>,
) -> Response {
    session_act(app, headers, node, id, &f.csrf, Act::SendNow).await
}

pub(super) async fn session_restart(
    State(app): St,
    headers: HeaderMap,
    UrlPath((node, id)): UrlPath<(String, String)>,
    Form(f): Form<RestartForm>,
) -> Response {
    session_act(app, headers, node, id, &f.csrf, Act::Restart(f.now.is_some())).await
}

pub(super) async fn session_model(
    State(app): St,
    headers: HeaderMap,
    UrlPath((node, id)): UrlPath<(String, String)>,
    Form(f): Form<ModelForm>,
) -> Response {
    session_act(app, headers, node, id, &f.csrf, Act::Model(f.model)).await
}

/// How many sessions one move takes, and how many of them are asked at once: each is a menu driven in a terminal.
const MOVE_MAX: usize = 60;
const MOVE_AT_ONCE: usize = 6;

/// The Sessions page's Change settings panel: the ticked sessions' settings, each setting not left at Keep. Today the
/// model only: one `POST /v1/sessions/model` per session as the person, a few at a time (sc-10676); the control
/// plane and each node decide whether each may change, and the page says what happened to them all.
pub(super) async fn sessions_settings(
    State(app): St,
    headers: HeaderMap,
    Form(f): Form<Vec<(String, String)>>,
) -> Response {
    use futures_util::StreamExt as _;
    let field = |k: &str| f.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str()).unwrap_or_default();
    let ticked: Vec<(String, String)> = f
        .iter()
        .filter(|(k, _)| k == "s")
        .filter_map(|(_, v)| v.split_once('/'))
        .map(|(node, id)| (node.to_string(), id.to_string()))
        .collect();
    // A refusal keeps the panel open, so the ticks can be put right; a change that went through closes it.
    let back = |kind: &str, words: &str| -> Response {
        let open = if kind == "err" { "settings=1&" } else { "" };
        Redirect::to(&format!("/sessions?{open}{}", flash_qs(&headers, kind, words))).into_response()
    };
    let v = match viewer(&app, &headers, "/sessions").await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !auth_eq(&v.csrf, field("csrf")) {
        return expired();
    }
    if let Err(why) = can_say(&app, &v) {
        return back("err", why);
    }
    let to = field("model").to_string();
    if ticked.is_empty() {
        return back("err", "Nothing changed: tick the sessions to change first.");
    }
    if to.is_empty() {
        return back("err", "Nothing changed: every setting was left at Keep.");
    }
    let snap = app.snapshot_for_action(&v, |_| true).await;
    let chosen = crate::settings::chosen(&snap, &ticked, &to);
    if chosen.is_empty() {
        return back("err", "Nothing changed: none of the ticked sessions can move to that model.");
    }
    if chosen.len() > MOVE_MAX {
        return back(
            "err",
            &format!("Nothing changed: that's {} sessions, and one change takes at most {MOVE_MAX}.", chosen.len()),
        );
    }
    let person = app.acting_as(&v);
    // Owned, so the requests borrow nothing from the snapshot.
    let targets: Vec<(String, String)> =
        chosen.iter().map(|x| (x.address(), format!("{}@{}", x.session_id, x.node))).collect();
    let asks = targets.into_iter().map(|(who, target)| {
        let (app, to, person) = (app.clone(), to.clone(), person.map(str::to_string));
        async move {
            let body = serde_json::json!({"to": target, "model": to});
            let answer = match &app.source {
                Source::Demo(_) => Ok(serde_json::json!({"done": "model_set"})),
                Source::Control(c) => c.post_for("/v1/sessions/model", &body, person.as_deref()).await,
            };
            (who, answer)
        }
    });
    let answers: Vec<(String, Result<Value, Failed>)> =
        futures_util::stream::iter(asks).buffer_unordered(MOVE_AT_ONCE).collect().await;
    let (mut moved, mut already, mut failed, mut name) = (0, 0, vec![], None);
    for (who, answer) in answers {
        match answer {
            Ok(a) => {
                name = name.or_else(|| a["model"]["name"].as_str().map(str::to_string));
                match a["done"].as_str() {
                    Some("unchanged") => already += 1,
                    _ => moved += 1,
                }
            }
            Err(Failed::Refused(m) | Failed::Unauthorized(m) | Failed::Missing(m) | Failed::Down(m)) => {
                failed.push((who, m))
            }
        }
    }
    failed.sort();
    // The model as the agents name it (`Fable 5.2`), else as the form's menu did.
    let name = name.unwrap_or_else(|| {
        let offered = chosen.iter().flat_map(|x| crate::settings::offered(x));
        offered.into_iter().find(|(v, _)| *v == to).map(|(_, n)| n.to_string()).unwrap_or(to.clone())
    });
    tracing::info!(who = %v.label(), model = %to, moved, already, failed = failed.len(), "changed sessions' model from the dashboard's Change settings");
    app.cache.forget().await;
    let (kind, words) = crate::settings::outcome(&name, moved, already, &failed);
    back(kind, &words)
}

#[derive(Deserialize)]
pub(super) struct ModelForm {
    csrf: String,
    model: String,
}

pub(super) async fn session_command(
    State(app): St,
    headers: HeaderMap,
    UrlPath((node, id)): UrlPath<(String, String)>,
    Form(f): Form<CommandForm>,
) -> Response {
    session_act(app, headers, node, id, &f.csrf, Act::Command(f.command)).await
}

pub(super) async fn session_rename(
    State(app): St,
    headers: HeaderMap,
    UrlPath((node, id)): UrlPath<(String, String)>,
    Form(f): Form<RenameForm>,
) -> Response {
    session_act(app, headers, node, id, &f.csrf, Act::Rename(f.tab)).await
}

#[derive(Deserialize)]
pub(super) struct RenameForm {
    csrf: String,
    tab: String,
}

/// The session page's Rename (sc-12754): for a running session whose session manager renames tabs.
pub(super) fn rename_form(x: &crate::model::Session, base: &str, csrf: &str, can: bool) -> String {
    let renames = x.meta.capabilities.as_ref().is_some_and(|c| c["rename"] == true);
    if !can || x.meta.running != Some(true) || !renames {
        return String::new();
    }
    let tab = x.meta.tab.as_deref().unwrap_or_default();
    format!(
        r#"<section aria-labelledby="s-rename" class="restart">{}<form class="rename-form" method="post" action="{}/rename"><input type="hidden" name="csrf" value="{}"><input class="input" name="tab" aria-label="Name" value="{}" maxlength="64" required autocomplete="off" spellcheck="false"><button type="submit" class="btn btn-sm">Rename</button></form><p class="hint">{}</p></section>"#,
        views::sec_head("s-rename", "Name", None, None),
        esc(base),
        esc(csrf),
        esc(tab),
        RENAME_NOTE,
    )
}

/// What a rename breaks, said the same way on the dashboard and the phones (`ui/RenameSheet.kt`).
const RENAME_NOTE: &str = "Messages and approvals sent to the old name won't arrive.";

#[derive(Deserialize)]
pub(super) struct CommandForm {
    csrf: String,
    command: String,
}

/// Model and slash commands, in the session page's Details (sc-10674): what the session's node says can be done
/// (`capabilities.model`, `capabilities.commandList`), to someone who may write to it. What happened shows under the
/// message box, as a send's does.
pub(super) fn model_form(x: &crate::model::Session, base: &str, csrf: &str, can: bool) -> String {
    if !can || x.meta.running != Some(true) {
        return String::new();
    }
    let caps = x.meta.capabilities.as_ref();
    let mut o = String::new();
    let models: Vec<(&str, &str)> = caps
        .and_then(|c| c["model"]["models"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|m| Some((m["value"].as_str()?, m["name"].as_str()?)))
        .collect();
    if !models.is_empty() {
        let on = x.meta.model.as_ref().and_then(|m| m["value"].as_str());
        let options: String = models
            .iter()
            .map(|(value, name)| {
                let selected = if on == Some(*value) { " selected" } else { "" };
                format!(r#"<option value="{}"{selected}>{}</option>"#, esc(value), esc(name))
            })
            .collect();
        let now = match x.model_name() {
            Some(n) => format!("It's on {}. ", esc(n)),
            None => String::new(),
        };
        let _ = write!(
            o,
            r#"<section aria-labelledby="s-model" class="restart">{}<p class="hint">{now}A change is for this session only: new sessions keep their default. While it's working, the reply being written finishes on the model it started on.</p><form class="restart-form" method="post" action="{}/model"><input type="hidden" name="csrf" value="{}"><label class="field"><span class="label">Move it to</span><select class="input" name="model">{options}</select></label><button type="submit" class="btn btn-sm">Change model</button></form></section>"#,
            views::sec_head("s-model", "Model", None, None),
            esc(base),
            esc(csrf),
        );
    }
    let commands: Vec<(&str, Option<&str>)> = caps
        .and_then(|c| c["commandList"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|c| Some((c["command"].as_str()?, c["description"].as_str())))
        .collect();
    if !commands.is_empty() {
        let rows: String = commands
            .iter()
            .map(|(command, about)| {
                format!(
                    r#"<form class="restart-form" method="post" action="{}/command"><input type="hidden" name="csrf" value="{}"><input type="hidden" name="command" value="{}"><span><code>{}</code>{}</span><button type="submit" class="btn btn-sm">Run</button></form>"#,
                    esc(base),
                    esc(csrf),
                    esc(command),
                    esc(command),
                    about.map(|a| format!(r#" <span class="sub">{}</span>"#, esc(a))).unwrap_or_default(),
                )
            })
            .collect();
        let _ = write!(
            o,
            r#"<section aria-labelledby="s-commands" class="restart">{}<p class="hint">Typed into it as you would in its terminal, once it's idle with nothing in its input line.</p>{rows}</section>"#,
            views::sec_head("s-commands", "Commands", None, None),
        );
    }
    o
}

#[derive(Deserialize)]
pub(super) struct RestartForm {
    csrf: String,
    /// Ticked: restart it even mid-turn.
    now: Option<String>,
}

/// Restart, in the session page's Details (sc-10353): for a running Claude Code or Codex session, to someone who may
/// write to it. What happened shows under the message box, as a send's does.
pub(super) fn restart_form(x: &crate::model::Session, base: &str, csrf: &str, can: bool) -> String {
    let harness = x.meta.harness.as_deref().unwrap_or_default();
    if !can || x.meta.running != Some(true) || !matches!(harness, "claude" | "codex") {
        return String::new();
    }
    let needed = x.meta.restart_needed.as_deref().unwrap_or_default();
    let why = if needed.is_empty() {
        String::new()
    } else {
        format!(r#"<p class="restart-needed" role="note">Restart it to pick up: {}.</p>"#, esc(&needed.join("; ")))
    };
    format!(
        r#"<section aria-labelledby="s-restart" class="restart">{}{why}<p class="hint">Closes it and resumes it by its ID in the same tab and folder: after a new MCP server or an upgrade. A session that's working restarts when its turn ends.</p><form class="restart-form" method="post" action="{}/restart"><input type="hidden" name="csrf" value="{}"><label class="choice"><input type="checkbox" name="now" value="1"><span class="choice-title">Now, even mid-turn</span></label><button type="submit" class="btn btn-sm">{}Restart</button></form></section>"#,
        views::sec_head("s-restart", "Restart", None, None),
        esc(base),
        esc(csrf),
        crate::icons::icon("refresh"),
    )
}

/// `POST /_/questions/{node}/{session}/{form}/typing`: the person is typing an answer to that question (sc-12196). Sent
/// by the card every 20 seconds or so while they type, no content: the control plane passes it to the session's node,
/// whose questions plugin then holds off withdrawing or replacing the question unless its agent forces it. Answers 204,
/// or why not; the card ignores a refusal.
pub(super) async fn form_typing(
    State(app): St,
    headers: HeaderMap,
    UrlPath((node, id, form_id)): UrlPath<(String, String, String)>,
    body: axum::body::Bytes,
) -> Response {
    let fields: Vec<(String, String)> = form_urlencoded::parse(&body).into_owned().collect();
    let csrf = fields.iter().find(|(f, _)| f == "csrf").map(|(_, v)| v.as_str()).unwrap_or_default();
    let v = match viewer(&app, &headers, "/needs-you").await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !auth_eq(&v.csrf, csrf) || can_say(&app, &v).is_err() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let body = serde_json::json!({"to": format!("{id}@{node}"), "formId": form_id});
    let sent = match (&app.source, app.acting_as(&v)) {
        (Source::Demo(_), _) => Ok(serde_json::json!({"sent": true})),
        (Source::Control(c), person) => c.post_for("/v1/sessions/form-typing", &body, person).await,
    };
    match sent {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => (StatusCode::UNPROCESSABLE_ENTITY, act_refused(&e)).into_response(),
    }
}

/// `POST /_/questions/<node>/<session>/<form>`: a question an agent asked without stopping, answered on the
/// Questions page or the session's page (sc-10503), as the person, through the control plane's
/// `POST /v1/sessions/form-answer`. The control plane checks they may answer the session, the session's node that the
/// form is theirs, and the form's plugin takes the first answer; what happened comes back in the phone's words. A
/// `dismiss` field dismisses the question instead (Dismiss on the card): it goes as `dismiss: true` with no answers,
/// checked the same way, and ends the question whatever its version. A taken answer's `note` from the control plane
/// (its session had ended and was resumed with it) is said to the person. The page's script asks for JSON
/// (`{ok, words, note}`); without script, the form posts and comes back to Questions.
pub(super) async fn form_answer(
    State(app): St,
    headers: HeaderMap,
    UrlPath((node, id, form_id)): UrlPath<(String, String, String)>,
    body: axum::body::Bytes,
) -> Response {
    let fields: Vec<(String, String)> = form_urlencoded::parse(&body).into_owned().collect();
    let field = |k: &str| fields.iter().find(|(f, _)| f == k).map(|(_, v)| v.as_str()).unwrap_or_default();
    let json =
        headers.get(header::ACCEPT).and_then(|a| a.to_str().ok()).is_some_and(|a| a.contains("application/json"));
    let dismiss = !field("dismiss").is_empty();
    let reply = |ok: bool, words: String, note: Option<String>| -> Response {
        if json {
            let status = if ok { StatusCode::OK } else { StatusCode::UNPROCESSABLE_ENTITY };
            let body = serde_json::json!({"ok": ok, "words": words, "note": note});
            return no_store((status, axum::Json(body)).into_response());
        }
        Redirect::to(&format!("/needs-you?{}", flash_qs(&headers, if ok { "msg" } else { "err" }, &words)))
            .into_response()
    };
    let done = |ok: bool, words: String| reply(ok, words, None);
    let v = match viewer(&app, &headers, "/needs-you").await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !auth_eq(&v.csrf, field("csrf")) {
        return done(false, "That page had expired: reload it and answer again.".into());
    }
    if let Err(why) = can_say(&app, &v) {
        return done(false, why.to_string());
    }
    let started = std::time::Instant::now();
    // The question as the page showed it, when that's still the version answered: a fresh read of the fleet can take
    // seconds, and the person has already pressed Send (sc-10605). The plugin takes only its current version anyway.
    let version = field("version").parse::<u32>().ok();
    let snap = app
        .snapshot_for_action(&v, |snap| {
            snap.sessions.iter().any(|s| {
                s.node == node
                    && s.session_id == id
                    && s.forms().iter().any(|f| f.id == form_id && Some(f.version) == version)
            })
        })
        .await;
    let checked = started.elapsed();
    let Some(x) = snap.sessions.iter().find(|s| s.node == node && s.session_id == id) else {
        return done(false, "That session isn't in your view of the fleet any more.".into());
    };
    let Some(f) = x.forms().into_iter().find(|f| f.id == form_id) else {
        return done(false, "That question is gone.".into());
    };
    // Shown only to whom it's for; the node refuses anyone else's answer whatever the page says.
    if !crate::questions::for_person(&f, handle(&v)) {
        return done(false, "That question is for someone else.".into());
    }
    // A dismissal ends the question whatever its version: the person has seen enough of it to want it gone.
    if version != Some(f.version) && !dismiss {
        return done(false, "The question changed. Look again and answer.".into());
    }
    let body = if dismiss {
        serde_json::json!({"to": format!("{id}@{node}"), "formId": f.id, "version": f.version, "dismiss": true})
    } else {
        let answers = match crate::questions::answers(&f, &fields) {
            Ok(a) => a,
            Err(why) => return done(false, why),
        };
        serde_json::json!({"to": format!("{id}@{node}"), "formId": f.id, "version": f.version, "answers": answers})
    };
    let sent = std::time::Instant::now();
    let answer = match (&app.source, app.acting_as(&v)) {
        (Source::Demo(_), _) => Ok(serde_json::json!({"done": "taken", "form": {"taken": true}})),
        (Source::Control(c), person) => c.post_for("/v1/sessions/form-answer", &body, person).await,
    };
    let outcome = match answer {
        Ok(a) => crate::questions::outcome(&a, handle(&v)),
        Err(Failed::Missing(_)) => Err("That question is gone.".into()),
        Err(e) => Err(act_refused(&e)),
    };
    tracing::info!(
        who = %v.label(), %node, session = %id, form = %f.id, taken = outcome.is_ok(), dismiss,
        check_ms = checked.as_millis() as u64, plane_ms = sent.elapsed().as_millis() as u64,
        "answered a question from the dashboard"
    );
    match outcome {
        Ok(note) => {
            let a = crate::questions::Answered {
                key: crate::questions::form_key(&node, &id, &f.id, f.version),
                at: views::now_ms(),
            };
            app.answered.add(answered_by(&v), a).await;
            app.cache.forget().await;
            let words = note.clone().unwrap_or_else(|| if dismiss { "Dismissed." } else { "Sent." }.into());
            reply(true, words, note)
        }
        Err(why) => done(false, why),
    }
}

impl App {
    /// For an action on what the page showed (an answer, a say): the snapshot kept for `v` when `holds` is true of it
    /// (the session is there, with the same question or prompt), else a fresh one. The page stops refreshing while
    /// the person picks an answer, so a fresh read would almost always be due, and it can take seconds (sc-10605);
    /// the node checks the answer against what the session shows now anyway.
    pub async fn snapshot_for_action(
        &self,
        v: &Viewer,
        holds: impl Fn(&crate::model::Snapshot) -> bool,
    ) -> std::sync::Arc<crate::model::Snapshot> {
        if let Some(kept) = self.cache.kept(super::person_id(v)).await {
            let kept = self.as_seen_by(v, kept).await;
            if holds(&kept) {
                return kept;
            }
        }
        self.snapshot(v).await
    }
}

/// `POST /_/todo/done/<id>/note`: Needs you's Follow up box on something done (sc-11953), the person's words to the
/// session that asked, through the control plane, which resumes the session when it has ended. Always answered as
/// JSON, as the page's script sends it.
pub(super) async fn done_note(
    State(app): St,
    headers: HeaderMap,
    UrlPath(id): UrlPath<String>,
    axum::Form(f): axum::Form<std::collections::HashMap<String, String>>,
) -> Response {
    let said = |ok: bool, words: String| {
        let status = if ok { StatusCode::OK } else { StatusCode::UNPROCESSABLE_ENTITY };
        no_store((status, axum::Json(serde_json::json!({"ok": ok, "words": words}))).into_response())
    };
    let v = match viewer(&app, &headers, "/needs-you?view=done").await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !auth_eq(&v.csrf, f.get("csrf").map(String::as_str).unwrap_or_default()) {
        return said(false, "That page had expired: reload it and send again.".into());
    }
    if let Err(why) = can_say(&app, &v) {
        return said(false, why.to_string());
    }
    let text = f.get("text").map(|t| t.replace("\r\n", "\n")).unwrap_or_default();
    if text.trim().is_empty() {
        return said(false, "Write something first.".into());
    }
    if text.chars().count() > SAY_MAX {
        return said(false, format!("That's too long to send: at most {SAY_MAX} characters."));
    }
    let key = f
        .get("messageId")
        .filter(|m| {
            (8..=64).contains(&m.len()) && m.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        })
        .cloned()
        .unwrap_or_else(|| new_message_id("dash"));
    // The person pressed Send again after being told the session has ended: their words go in the clear, to start it.
    let resume = f.get("resume").is_some_and(|r| r == "1");
    let mut body = serde_json::json!({"text": text, "key": key});
    let mut sealed = false;
    // Sealed to the session's node where the dashboard can (sc-12455): the follow-up written whole here, as the control
    // plane would frame it, so the plane passes it on unread.
    if !resume && let Source::Control(c) = &app.source {
        let rows = c.get_for("/v1/todo/done?limit=100", app.acting_as(&v)).await.unwrap_or(Value::Null);
        let row = rows["items"].as_array().into_iter().flatten().find(|r| r["id"] == serde_json::json!(id));
        if let Some(r) = row
            && let (Some(node), Some(sid), Some(prefix)) =
                (r["session"]["node"].as_str(), r["session"]["sessionId"].as_str(), r["followUpPrefix"].as_str())
        {
            let mut say = serde_json::json!({"text": format!("{prefix}{text}"), "messageId": key});
            if let Err(why) = seal_for(&app, &v, node, sid, &mut say).await {
                return said(false, format!("Not sent: {why}."));
            }
            if say["sealed"].is_string() {
                body = serde_json::json!({"sealed": say["sealed"], "messageId": key, "key": key});
                sealed = true;
            }
        }
    }
    let answer = match (&app.source, app.acting_as(&v)) {
        (Source::Demo(_), _) => Ok(serde_json::json!({"done": "said"})),
        (Source::Control(c), person) => {
            c.post_coded_for(&format!("/v1/todo/done/{}/note", enc(&id)), &body, person).await
        }
    };
    match answer {
        Ok(a) => {
            tracing::info!(who = %v.label(), done = %id, sealed, "followed up something done from the dashboard");
            app.cache.forget().await;
            let words = if a["done"] == "resumed" { "Sent: it picks up where it left off." } else { "Sent." };
            said(true, words.into())
        }
        // Sealed, to a session the control plane says has ended: resuming takes the words in the clear, so only the
        // person's second press sends them (a plane that lied about it learns nothing without it).
        Err((_, Some(code))) if sealed && code == "ended" => no_store(
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                axum::Json(serde_json::json!({"ok": false, "resume": true, "words": RESUME_WORDS})),
            )
                .into_response(),
        ),
        Err((e, _)) => said(false, act_refused(&e)),
    }
}

/// What the person is told then: pressing Send again resumes the session with their words, in the clear.
pub(crate) const RESUME_WORDS: &str = "This session has ended. Resuming it sends your note to your fleet's server \
                                       unsealed, so the server can read it. Press Send again to resume.";

/// Seal `body` (a `/v1/sessions/say` body with a message ID) to session `id`'s node by the dashboard's own, where it's
/// set up to (sc-10486): only the envelope and the ID go on. Left in the clear when the dashboard isn't set up to seal
/// or nothing shows that node takes sealed messages; why not (no full stop), when it takes them and this one couldn't
/// be sealed: then nothing is sent (sc-12455).
pub(crate) async fn seal_for(app: &App, v: &Viewer, node: &str, id: &str, body: &mut Value) -> Result<(), String> {
    let (Source::Control(_), Some(peer), Some(p)) = (&app.source, &app.node, &v.person) else {
        return Ok(());
    };
    match fleetlayer_plugin::say_seal::seal_say(peer, node, id, &p.sub, "dashboard", body).await {
        fleetlayer_plugin::say_seal::Sealing::Sealed(sealed) => {
            fleetlayer_plugin::say_seal::put_sealed(body, sealed);
            Ok(())
        }
        fleetlayer_plugin::say_seal::Sealing::Clear => Ok(()),
        fleetlayer_plugin::say_seal::Sealing::Refused(why) => Err(why.trim_end_matches('.').to_string()),
    }
}

/// A new message ID for a say the page gave none (8 to 64 letters, digits, `-` or `_`, as the control plane takes one).
pub(crate) fn new_message_id(prefix: &str) -> String {
    let mut b = [0u8; 12];
    if getrandom::fill(&mut b).is_err() {
        let t = jiff::Timestamp::now().as_nanosecond() as u128;
        b.copy_from_slice(&t.to_le_bytes()[..12]);
    }
    format!("{prefix}-{}", hex::encode(b))
}

/// `POST /_/todo/limits/<harness>/tick` `{csrf, node, sessionId, on}`: tick (or untick) a session stopped at its usage
/// limit for the overflow account's extra usage (sc-13059), as the signed-in person. The control plane takes it only
/// from one of the organisation's admins. Answered as JSON, as the page's script sends it.
pub(super) async fn limits_tick(
    State(app): St,
    headers: HeaderMap,
    UrlPath(harness): UrlPath<String>,
    axum::Form(f): axum::Form<std::collections::HashMap<String, String>>,
) -> Response {
    let said = |ok: bool, words: String| {
        let status = if ok { StatusCode::OK } else { StatusCode::UNPROCESSABLE_ENTITY };
        no_store((status, axum::Json(serde_json::json!({"ok": ok, "words": words}))).into_response())
    };
    let v = match viewer(&app, &headers, "/needs-you").await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !auth_eq(&v.csrf, f.get("csrf").map(String::as_str).unwrap_or_default()) {
        return said(false, "That page had expired: reload it and tick again.".into());
    }
    if let Err(why) = can_say(&app, &v) {
        return said(false, why.to_string());
    }
    let (Some(node), Some(sid)) = (f.get("node"), f.get("sessionId")) else {
        return said(false, "That tick named no session: reload the page.".into());
    };
    let on = f.get("on").is_some_and(|o| o == "1");
    let body = serde_json::json!({"node": node, "sessionId": sid, "on": on});
    let answer = match (&app.source, app.acting_as(&v)) {
        (Source::Demo(_), _) => Ok(serde_json::json!({"ok": true})),
        (Source::Control(c), person) => {
            c.post_for(&format!("/v1/todo/{}/overflow", enc(&format!("limits:{harness}"))), &body, person).await
        }
    };
    match answer {
        Ok(_) => {
            tracing::info!(who = %v.label(), %node, session = %sid, on, "overflow account for a session, from Needs you");
            app.cache.forget().await;
            said(true, String::new())
        }
        Err(Failed::Down(m)) => said(false, format!("That didn't go through: {m}. Try again.")),
        Err(Failed::Refused(m) | Failed::Unauthorized(m) | Failed::Missing(m)) => {
            said(false, format!("Not changed: {}.", m.trim_end_matches('.')))
        }
    }
}
