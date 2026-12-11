//! Needs you history (sc-11953): everything a person answered, decided, ticked done or dismissed, kept for good so it's
//! never hidden, and a follow-up from any of it to the session that asked.
//!
//! A row is written where the person acts, once the act is taken: a form's answer or dismissal (`forms::answer_as`,
//! Needs you's Done included, and an answer typed in a session's terminal), a prompt's answer (`POST
//! /v1/sessions/answer`) and an approval they decide (`POST /v1/approvals/<id>`). It holds what was asked and what they
//! answered, as they saw it. On a plane that seals (`sealed_summaries` or `sealed_names`, both plane-wide and set
//! before it serves) neither is kept here, nor the session's tab: the row says only what kind of thing it was, its
//! node and session ID, and when, with `sealed: true` (the node sealing them to the person's devices is to come). Row
//! IDs are random; item IDs are Needs you's own (`form:<node>:<session>:<form>`, `prompt:<node>:<session>`, `ap_…`),
//! never taken from what was asked or answered.
//!
//! - `GET /v1/todo/done?limit=&before=&q=`: the person's own rows, newest first.
//! - `POST /v1/todo/done/<id>/note` `{text, key}`: a follow-up in their own words to the session, which is resumed with
//!   it as its first prompt when it has ended. A retry with the same `key` is sent once.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use fleetlayer_protocol::forms::{Form, FormKind, QuestionAnswer};
use serde_json::{Value, json};
use sqlx::Row;

use crate::api::{ApiResult, internal};
use crate::{App, DEFAULT_TENANT};

/// The most rows one read answers, and what it answers when it doesn't say.
const LIMIT_MAX: i64 = 500;
const LIMIT: i64 = 100;
/// The longest follow-up, in characters, as a note's.
const MAX_NOTE: usize = 4000;

/// One thing a person did about something waiting for them.
#[derive(Debug, Clone, Default)]
pub struct Done {
    /// Their person ID.
    pub person: String,
    /// `question`, `task`, `page`, `approval` or `prompt`.
    pub kind: &'static str,
    /// Needs you's ID for what it was: `form:<node>:<session>:<form>`, `prompt:<node>:<session>` or `ap_…`.
    pub item: String,
    pub node: Option<String>,
    pub session_id: Option<String>,
    /// The session's name (its tab) when it was answered.
    pub session_name: Option<String>,
    pub title: String,
    /// What was asked, as they saw it: the form, the prompt, or `{from, verb, to, line}`.
    pub asked: Value,
    /// What they answered: the answers, `{approved}` or `{dismissed: true}`.
    pub answer: Value,
    /// The answer in plain words, for search.
    pub answer_text: String,
    /// `phone`, `dashboard` or `terminal`.
    pub via: String,
    pub asked_at: Option<i64>,
}

/// Whether this plane seals what sessions say: then no question or answer is kept here in the clear.
pub fn sealing() -> bool {
    crate::summaries::sealed() || crate::route::names_sealed()
}

/// Where the person acted from: their phone (a device's token), or the dashboard (a service's token naming them).
pub async fn via(app: &App, headers: &HeaderMap) -> String {
    match crate::devices::of(app, headers).await {
        Ok(Some(_)) => "phone".into(),
        _ => "dashboard".into(),
    }
}

/// Keep `d`. A failure is logged, never the person's: what they did has been done.
pub async fn record(app: &App, tenant: &str, d: Done) {
    record_sealed(app, tenant, d, sealing()).await
}

/// [`record`], keeping neither question nor answer when `sealed`.
async fn record_sealed(app: &App, tenant: &str, d: Done, sealed: bool) {
    let clear = |v: Option<String>| if sealed { None } else { v };
    let r = sqlx::query(
        "INSERT INTO todo_done (tenant, id, person, kind, item, node, session_id, session_name, title, asked, answer,
         answer_text, sealed, via, asked_at, done_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(tenant)
    .bind(format!("d_{}", crate::db::new_id()))
    .bind(&d.person)
    .bind(d.kind)
    .bind(&d.item)
    .bind(&d.node)
    .bind(&d.session_id)
    // A tab is a name: on a plane that seals names, only the session's ID is kept.
    .bind(clear(d.session_name.clone()))
    .bind(clear(Some(d.title.clone())))
    .bind(clear(Some(d.asked.to_string())))
    .bind(clear(Some(d.answer.to_string())))
    .bind(clear(Some(d.answer_text.clone())))
    .bind(sealed as i64)
    .bind(&d.via)
    .bind(d.asked_at)
    .bind(jiff::Timestamp::now().as_millisecond())
    .execute(&app.db)
    .await;
    if let Err(e) = r {
        tracing::warn!(item = %d.item, "keeping a Needs you answer in its history: {e}");
    }
}

/// The session `to` (`<tab or session ID>@<node>`) names, as the plane knows it: its node, ID, name and data. A running
/// one before an ended one with the same tab.
pub(crate) async fn session_of(app: &App, tenant: &str, to: &str) -> Option<(String, String, String, Value)> {
    let (name, node) = crate::route::split_target(to)?;
    let sessions = crate::db::node_sessions(&app.db, tenant, node).await.ok()?;
    let running = |s: &Value| s["ended"].is_null() && s["meta"]["running"] != json!(false);
    let found = sessions
        .iter()
        .filter(|s| s["sessionId"].as_str() == Some(name) || s["meta"]["tab"].as_str() == Some(name))
        .max_by_key(|s| running(s))?;
    let id = found["sessionId"].as_str()?.to_string();
    let tab = found["meta"]["tab"].as_str().filter(|t| !t.is_empty()).unwrap_or(&id).to_string();
    Some((node.to_string(), id, tab, found.clone()))
}

/// What kind of Needs you item a form is, as `todo.rs` lists it.
pub fn form_kind(f: &Form) -> &'static str {
    match (&f.page, f.questions.iter().all(|q| q.kind == FormKind::Done)) {
        (Some(_), _) => "page",
        (None, true) => "task",
        (None, false) => "question",
    }
}

/// A form's answers in plain words: each option chosen by its label, and what was typed.
pub fn form_answer_text(f: &Form, answers: &[QuestionAnswer]) -> String {
    let mut out: Vec<String> = vec![];
    for (q, a) in f.questions.iter().zip(answers) {
        if q.kind != FormKind::Done {
            out.extend(a.chosen.iter().filter_map(|i| q.options.get(*i as usize)).map(|o| o.label.clone()));
        }
        out.extend(a.text.iter().filter(|t| !t.trim().is_empty()).cloned());
        // Sealed to the session's node: the plane never had the words (sc-12477).
        if a.sealed.is_some() {
            out.push(SEALED_WORDS.into());
        }
    }
    out.join("\n")
}

/// What history shows where a sealed answer's words were.
pub const SEALED_WORDS: &str = "(sealed)";

/// `answers` as history keeps them: a sealed answer's envelope is no use to anyone after its node opened it, so it's
/// kept only as `"sealed": true`.
fn kept_answers(answers: &[QuestionAnswer]) -> Value {
    let mut v = json!(answers);
    for a in v.as_array_mut().into_iter().flatten() {
        if a.get("sealed").is_some() {
            a["sealed"] = json!(true);
        }
    }
    v
}

/// The row for an answer to (or a dismissal of) form `form_id` on the session `to`, as it was asked: what
/// [`record`] keeps once the answer is taken. None when the plane doesn't have the form (gone already).
pub(crate) async fn form_done(
    app: &App,
    tenant: &str,
    to: &str,
    form_id: &str,
    answers: &[QuestionAnswer],
    dismiss: bool,
) -> Option<Done> {
    let (node, sid, name, data) = session_of(app, tenant, to).await?;
    let raw = data["meta"]["forms"].as_array()?.iter().find(|f| f["id"].as_str() == Some(form_id))?.clone();
    let f: Form = serde_json::from_value(raw.clone()).ok()?;
    let (answer, answer_text) = if dismiss {
        (json!({"dismissed": true}), "dismissed".to_string())
    } else {
        (kept_answers(answers), form_answer_text(&f, answers))
    };
    Some(Done {
        kind: form_kind(&f),
        item: format!("form:{node}:{sid}:{}", f.id),
        title: crate::todo::form_title(&f),
        asked_at: Some(f.asked_at.as_millisecond()),
        asked: raw,
        answer,
        answer_text,
        node: Some(node),
        session_id: Some(sid),
        session_name: Some(name),
        ..Done::default()
    })
}

/// The row for an answer to the session `to`'s blocked prompt `prompt`, as it showed. None when it's gone.
pub(crate) async fn prompt_done(
    app: &App,
    tenant: &str,
    to: &str,
    prompt: &str,
    answers: &[fleetlayer_protocol::ext::PromptAnswer],
) -> Option<Done> {
    let (node, sid, name, data) = session_of(app, tenant, to).await?;
    let p = &data["meta"]["prompt"];
    if p["id"].as_str() != Some(prompt) {
        return None;
    }
    let mut words: Vec<String> = vec![];
    for (i, a) in answers.iter().enumerate() {
        let options = &p["questions"][i]["options"];
        let picked = a.pick.into_iter().chain(a.picks.iter().copied());
        words.extend(picked.filter_map(|n| options[n as usize]["label"].as_str().map(str::to_string)));
        words.extend(a.text.iter().filter(|t| !t.trim().is_empty()).cloned());
    }
    let at = p["at"].as_str().and_then(|t| t.parse::<jiff::Timestamp>().ok()).map(|t| t.as_millisecond());
    Some(Done {
        kind: "prompt",
        item: format!("prompt:{node}:{sid}"),
        title: crate::todo::prompt_title(p),
        asked: p.clone(),
        answer: json!(answers),
        answer_text: words.join("\n"),
        asked_at: at,
        node: Some(node),
        session_id: Some(sid),
        session_name: Some(name),
        ..Done::default()
    })
}

/// The row for an approval request a person decided: `view` is the request as `stepup::view` shows it.
pub(crate) async fn approval_done(app: &App, tenant: &str, id: &str, view: &Value, approved: bool) -> Done {
    let from = view["from"].as_str().unwrap_or_default();
    let session = from.strip_prefix("session:").unwrap_or(from);
    let (node, sid, name) = match session_of(app, tenant, session).await {
        Some((node, sid, name, _)) => (Some(node), Some(sid), Some(name)),
        None => (crate::route::split_target(session).map(|(_, n)| n.to_string()), None, None),
    };
    Done {
        kind: "approval",
        item: id.to_string(),
        title: crate::todo::approval_title(view),
        asked: json!({"from": view["from"], "verb": view["verb"], "to": view["to"], "line": view["line"]}),
        answer: json!({"approved": approved}),
        answer_text: if approved { "approved" } else { "refused" }.into(),
        asked_at: view["createdAt"].as_i64(),
        node,
        session_id: sid,
        session_name: name,
        ..Done::default()
    }
}

#[derive(Debug, Default, serde::Deserialize)]
pub struct DoneQuery {
    limit: Option<i64>,
    /// Only rows done before this time (milliseconds): the last row's `doneAt`, for the page before.
    before: Option<i64>,
    /// Words, each of which the title, the answer or the session's name must hold.
    q: Option<String>,
    /// Only rows from this node's sessions: set by the plane for a node's own read, never taken from a request.
    #[serde(skip)]
    node: Option<String>,
}

/// A row as the routes answer it.
fn row_json(r: &sqlx::sqlite::SqliteRow, ended: Option<bool>) -> Value {
    let parsed = |c: &str| {
        r.get::<Option<String>, _>(c).and_then(|s| serde_json::from_str::<Value>(&s).ok()).unwrap_or(Value::Null)
    };
    let session = match r.get::<Option<String>, _>("node") {
        Some(node) => json!({"node": node, "sessionId": r.get::<Option<String>, _>("session_id"),
            "name": r.get::<Option<String>, _>("session_name"), "ended": ended}),
        None => Value::Null,
    };
    let mut v = json!({"id": r.get::<String, _>("id"), "kind": r.get::<String, _>("kind"),
        "item": r.get::<String, _>("item"), "title": r.get::<Option<String>, _>("title"),
        "asked": parsed("asked"), "answer": parsed("answer"), "answerText": r.get::<Option<String>, _>("answer_text"),
        "askedAt": r.get::<Option<i64>, _>("asked_at"), "doneAt": r.get::<i64, _>("done_at"),
        "via": r.get::<String, _>("via"), "session": session});
    if r.get::<i64, _>("sealed") != 0 {
        v["sealed"] = json!(true);
    }
    // What a follow-up's words follow, so a client that seals one writes it as this plane would (sc-12455).
    v["followUpPrefix"] = json!(framed(
        &r.get::<String, _>("kind"),
        &r.get::<String, _>("item"),
        r.get::<Option<String>, _>("title").as_deref(),
        r.get::<i64, _>("done_at"),
        "",
    ));
    v
}

/// `person`'s rows, newest first: at most `limit`, done before `before`, holding every word of `q`.
pub(crate) async fn rows(app: &App, tenant: &str, person: &str, q: &DoneQuery) -> anyhow::Result<Vec<Value>> {
    let limit = q.limit.unwrap_or(LIMIT).clamp(1, LIMIT_MAX);
    let words: Vec<String> =
        q.q.as_deref()
            .unwrap_or_default()
            .split_whitespace()
            .take(10)
            .map(|w| format!("%{}%", w.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")))
            .collect();
    let mut sql = String::from(
        "SELECT id, kind, item, node, session_id, session_name, title, asked, answer, answer_text, sealed, via,
         asked_at, done_at FROM todo_done WHERE tenant = ? AND person = ? AND done_at < ?",
    );
    for _ in &words {
        sql.push_str(
            " AND (COALESCE(title, '') || ' ' || COALESCE(answer_text, '') || ' ' || COALESCE(session_name, ''))
              LIKE ? ESCAPE '\\'",
        );
    }
    if q.node.is_some() {
        sql.push_str(" AND node = ?");
    }
    sql.push_str(" ORDER BY done_at DESC, id DESC LIMIT ?");
    // Only fixed text and placeholders: the words are bound.
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(tenant).bind(person).bind(q.before.unwrap_or(i64::MAX));
    for w in &words {
        query = query.bind(w);
    }
    if let Some(n) = &q.node {
        query = query.bind(n);
    }
    let found = query.bind(limit).fetch_all(&app.db).await?;
    let mut out = vec![];
    for r in &found {
        let ended = match (r.get::<Option<String>, _>("node"), r.get::<Option<String>, _>("session_id")) {
            (Some(node), Some(sid)) => Some(ended(app, tenant, &node, &sid).await),
            _ => None,
        };
        out.push(row_json(r, ended));
    }
    Ok(out)
}

/// `link/todo_done`: the answers of the person who owns `node` to sessions on `node`, from a terminal there
/// (`fleetlayer todo done`). Every process of the node can ask, so it gets no more than its own sessions' rows; a node
/// no person owns has no history to give.
pub(crate) async fn for_node(
    app: &App,
    tenant: &str,
    node: &str,
    q: DoneQuery,
) -> Result<Value, fleetlayer_protocol::rpc::RpcError> {
    use fleetlayer_protocol::rpc::RpcError;
    let owner = crate::people::owner_of_node(&app.db, tenant, node).await.map_err(RpcError::internal)?;
    let Some(crate::people::Owner::Person(person)) = owner else {
        return Err(RpcError::refused(format!(
            "{node} isn't one person's machine, so it has no Needs you history: read it in the app or the dashboard"
        )));
    };
    let q = DoneQuery { node: Some(node.to_string()), ..q };
    let items = rows(app, tenant, &person, &q).await.map_err(RpcError::internal)?;
    Ok(json!({"items": items}))
}

/// Whether a session has ended (or the plane no longer has it).
async fn ended(app: &App, tenant: &str, node: &str, sid: &str) -> bool {
    match crate::db::session_data(&app.db, tenant, node, sid).await {
        Ok(Some(s)) => !s["ended"].is_null() || s["meta"]["running"] == json!(false),
        _ => true,
    }
}

/// `GET /v1/todo/done`: the person's history, newest first (`{items}`).
pub async fn get_done(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<DoneQuery>) -> ApiResult {
    let person = person(&app, &headers).await?;
    let items = rows(&app, DEFAULT_TENANT, &person, &q).await.map_err(internal)?;
    Ok(Json(json!({"items": items})))
}

async fn person(app: &App, headers: &HeaderMap) -> Result<String, (StatusCode, String)> {
    let refusal = "Needs you's history is read as its person: a device's token, or a delegate token naming them in \
                   Fleetlayer-Person";
    crate::notifications::acting_for(app, headers, refusal).await
}

#[derive(Debug, serde::Deserialize)]
pub struct FollowUp {
    /// The person's words, which this plane frames. Empty with `sealed`.
    #[serde(default)]
    text: String,
    /// The client's own ID for this follow-up: a retry with the same key isn't sent twice.
    #[serde(default)]
    key: Option<String>,
    /// The whole follow-up, framed by the client and sealed to the session's node (sc-12455): passed on unread to a
    /// session that's still running. To one that has ended it's refused (409, `ended`): resuming takes the words as
    /// its first prompt, in the clear, which only the person decides on.
    #[serde(default)]
    sealed: Option<String>,
    #[serde(default, rename = "messageId")]
    message_id: Option<String>,
}

/// `POST /v1/todo/done/<id>/note` `{text, key}`: the person's words to the session the row came from, as theirs. A
/// session that has ended is resumed, as them, with the words as its first prompt.
pub async fn post_followup(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(f): Json<FollowUp>,
) -> ApiResult {
    let person = person(&app, &headers).await?;
    let text = f.text.trim();
    if f.sealed.is_none() && text.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "the follow-up is empty".into()));
    }
    if text.chars().count() > MAX_NOTE {
        return Err((StatusCode::BAD_REQUEST, format!("a follow-up is at most {MAX_NOTE} characters")));
    }
    let row = sqlx::query(
        "SELECT kind, item, node, session_id, title, done_at FROM todo_done WHERE tenant = ? AND person = ? AND id = ?",
    )
    .bind(DEFAULT_TENANT)
    .bind(&person)
    .bind(&id)
    .fetch_optional(&app.db)
    .await
    .map_err(|e| internal(e.into()))?
    .ok_or_else(|| (StatusCode::NOT_FOUND, format!("nothing in your history is {id}")))?;
    let (Some(node), Some(sid)) = (row.get::<Option<String>, _>("node"), row.get::<Option<String>, _>("session_id"))
    else {
        return Err((StatusCode::BAD_REQUEST, "this one has no session to tell".into()));
    };
    let to = format!("{sid}@{node}");
    if let Some(sealed) = &f.sealed {
        if ended(&app, DEFAULT_TENANT, &node, &sid).await {
            let body = json!({
                "error": "ended",
                "message": "this session has ended: resuming it sends your follow-up as its first prompt, which your \
                            fleet's server can read",
            });
            return Err((StatusCode::CONFLICT, body.to_string()));
        }
        let say = crate::todo::sealed_note(&to, sealed, f.message_id.as_deref())?;
        let mut out = crate::api::say_posted(app.clone(), headers.clone(), say).await?.0;
        out["ok"] = json!(true);
        return Ok(Json(out));
    }
    let words = framed(
        row.get::<String, _>("kind").as_str(),
        &row.get::<String, _>("item"),
        row.get::<Option<String>, _>("title").as_deref(),
        row.get::<i64, _>("done_at"),
        text,
    );
    if !ended(&app, DEFAULT_TENANT, &node, &sid).await {
        // A key the client chose becomes the say's message ID, so a retry is delivered once.
        let message_id = f.key.as_deref().map(|k| format!("todo-{}", crate::fleet_view::etag(&json!([id, k]))));
        let say = json!({"to": to, "text": words, "messageId": message_id});
        let say = serde_json::from_value(say).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
        let done = crate::api::say_posted(app.clone(), headers.clone(), say).await?;
        let mut out = done.0;
        out["ok"] = json!(true);
        return Ok(Json(out));
    }
    // The key is claimed before the resume, so two retries arriving together resume it once; a resume that fails
    // gives it back for the next try.
    if let Some(k) = &f.key
        && !claim(&app, &person, &id, k).await.map_err(internal)?
    {
        return Ok(Json(json!({"ok": true, "done": "resumed", "words": "That follow-up was already sent."})));
    }
    let resumed = async {
        let page =
            crate::api::Speak::Refused("a page's chat doesn't follow up on Needs you: use the app or the dashboard");
        let (tenant, who, _) = crate::api::acting_person_by(&app, &headers, "follows up", &to, page).await?;
        let via = via(&app, &headers).await;
        crate::route::resume_as_person_with(&app, &tenant, &who, &node, &sid, Some(&words), &via)
            .await
            .map_err(crate::api::rpc_status)
    }
    .await;
    let started = match resumed {
        Ok(s) => s,
        Err(e) => {
            if let Some(k) = &f.key {
                let _ = unclaim(&app, &person, &id, k).await;
            }
            return Err(e);
        }
    };
    let mut out = serde_json::to_value(started).unwrap_or_default();
    out["ok"] = json!(true);
    out["done"] = json!("resumed");
    Ok(Json(out))
}

/// Claim a follow-up's key: true when this call is the first with it.
async fn claim(app: &App, person: &str, id: &str, key: &str) -> anyhow::Result<bool> {
    let r = sqlx::query(
        "INSERT OR IGNORE INTO todo_done_followups (tenant, person, done_id, key, at) VALUES (?, ?, ?, ?, ?)",
    )
    .bind(DEFAULT_TENANT)
    .bind(person)
    .bind(id)
    .bind(key)
    .bind(jiff::Timestamp::now().as_millisecond())
    .execute(&app.db)
    .await?;
    Ok(r.rows_affected() == 1)
}

/// Give a key back after its resume failed, so a retry tries again.
async fn unclaim(app: &App, person: &str, id: &str, key: &str) -> anyhow::Result<()> {
    sqlx::query("DELETE FROM todo_done_followups WHERE tenant = ? AND person = ? AND done_id = ? AND key = ?")
        .bind(DEFAULT_TENANT)
        .bind(person)
        .bind(id)
        .bind(key)
        .execute(&app.db)
        .await?;
    Ok(())
}

/// The follow-up as the session reads it: what it's about, when it was answered, then the person's words.
pub fn framed(kind: &str, item: &str, title: Option<&str>, done_at: i64, text: &str) -> String {
    let named = |what: &str| match title.filter(|t| !t.is_empty()) {
        Some(t) => format!("{what} (\"{t}\")"),
        None => what.to_string(),
    };
    let about = match kind {
        "approval" => named(&format!("your request {item}")),
        "prompt" => "the prompt you showed".to_string(),
        "task" => named(&format!("your task {}", item.rsplit(':').next().unwrap_or(item))),
        "page" => named(&format!("the page you asked me to look at, {}", item.rsplit(':').next().unwrap_or(item))),
        _ => named(&format!("your question {}", item.rsplit(':').next().unwrap_or(item))),
    };
    let when = jiff::Timestamp::from_millisecond(done_at)
        .map(|t| t.strftime("%-d %b %Y %H:%M UTC").to_string())
        .unwrap_or_default();
    format!("A follow-up on {about}, answered {when}: {text}")
}

#[cfg(test)]
#[path = "todo_done_tests.rs"]
mod tests;
