//! Needs you (sc-11405): one list of everything agents need from a person, the same on every device: approvals they may
//! decide, questions and `--done` tasks (session forms, `fleetlayer ask`), pages to look at (`fleetlayer ask --page`)
//! and sessions stopped on a harness prompt. Not Claude Code's usage-limit menu, which needs nobody (sc-12808).
//!
//! Nothing here is a second copy of what's waiting: approvals stay in the `approvals` table, forms on their sessions
//! (the questions plugin's), prompts on theirs, so an item leaves every screen the moment its form, prompt or approval
//! goes. The only state Needs you keeps is each person's snoozes (`todo_snoozes`). Done is an answer to a form, a note
//! is the person's words to the owning session, and approvals are still decided through `POST /v1/approvals/<id>`, questions answered through
//! `POST /v1/sessions/form-answer`, prompts through the session's prompt route.
//!
//! - `GET /v1/todo?unless=<rev>&wait=<s>`: `{rev, count, presence, items}`, items in the order they were asked.
//! - `POST /v1/todo/<id>/snooze` `{until}` or `{desk: true}`, `DELETE` the same to wake it.
//! - `POST /v1/todo/<id>/note` `{text, key}`, `/done` `{text?}`.
//!
//! Every action is safe to repeat: Done on an item that has gone answers ok, and a note's `key` makes
//! a retry arrive once.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use fleetlayer_protocol::forms::{Form, FormKind, QuestionAnswer};
use serde_json::{Value, json};
use sqlx::Row;

use crate::api::{ApiResult, internal};
use crate::{App, DEFAULT_TENANT};

/// A short title's most characters, cut on a word.
const TITLE_MAX: usize = 90;
/// The longest note, in characters.
const MAX_NOTE: usize = 4000;
/// A presence reading older than this says nothing: its authority refreshes every five minutes.
const PRESENCE_STALE_MS: i64 = 15 * 60_000;
/// After a wake, a moment for the rest of a change to land before the list is read again.
const SETTLE: Duration = Duration::from_millis(150);

#[derive(Debug, Default, serde::Deserialize)]
pub struct TodoQuery {
    unless: Option<String>,
    wait: Option<u64>,
}

/// The person the request acts for (their ID): their device's token, or a delegate token naming them.
async fn person(app: &App, headers: &HeaderMap) -> Result<String, (StatusCode, String)> {
    let refusal =
        "Needs you is read as its person: a device's token, or a delegate token naming them in Fleetlayer-Person";
    crate::notifications::acting_for(app, headers, refusal).await
}

/// `GET /v1/todo`: the list, answered at once, or (with `unless`, the `rev` last seen, and `wait`) once it changes.
pub async fn get_todo(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<TodoQuery>) -> ApiResult {
    let person = person(&app, &headers).await?;
    let wait = Duration::from_secs(q.wait.unwrap_or(0).min(crate::api::MAX_EVENTS_WAIT_S));
    // Subscribed before the first read, so a change in between still wakes the wait.
    let mut fleet = app.links.fleet_changed.subscribe();
    let mut events = app.links.new_events.subscribe();
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        fleet.borrow_and_update();
        events.borrow_and_update();
        let mut list = list(&app, &headers, &person).await?;
        let rev = crate::fleet_view::etag(&list);
        if q.unless.as_deref() != Some(rev.as_str()) || tokio::time::Instant::now() >= deadline {
            list["rev"] = json!(rev);
            return Ok(Json(list));
        }
        let woke = tokio::time::timeout_at(deadline, async {
            tokio::select! {
                _ = fleet.changed() => {}
                _ = events.changed() => {}
            }
        })
        .await;
        if woke.is_err() {
            list["rev"] = json!(rev);
            return Ok(Json(list));
        }
        tokio::time::sleep(SETTLE.min(deadline.saturating_duration_since(tokio::time::Instant::now()))).await;
    }
}

/// Everything waiting for `person` that this caller may see, with their snoozes and where they are.
pub(crate) async fn list(app: &App, headers: &HeaderMap, person: &str) -> Result<Value, (StatusCode, String)> {
    let handle = crate::people::handle_of(&app.db, DEFAULT_TENANT, person).await.map_err(internal)?;
    let handle = handle.unwrap_or_default();
    let device = crate::devices::of(app, headers).await?;
    let fleet = match &device {
        Some(d) => crate::devices::fleet_as(app, &d.who(), None).await.map_err(internal)?,
        None => crate::devices::fleet_of(app, headers).await?,
    };
    let mut items = vec![];
    for s in fleet["sessions"].as_array().into_iter().flatten() {
        items.extend(session_items(s, &handle));
    }
    // A phone reads approvals only once it's set up to approve (its approver key signs the read); the dashboard reads
    // them as its person. Only those they may decide are theirs to do.
    if device.is_none() || crate::approvers::presented(headers) {
        let shown = crate::api::approvals_shown(app, headers, false).await.unwrap_or_default();
        items.extend(shown.iter().filter(|a| a["mayDecide"] == json!(true)).map(approval_item));
    }
    // Sessions at their usage limit that the overflow account's extra usage could pay for, to choose (sc-13059).
    items.extend(crate::overflow_choice::items(app, DEFAULT_TENANT, &handle).await);
    items.sort_by_key(|i| (i["askedAt"].as_i64().unwrap_or(0), i["id"].as_str().map(str::to_string)));
    // A page's address, where the fleet has a pages service: a phone has no other way to know it.
    if items.iter().any(|i| i["page"].is_object())
        && let Some(base) = crate::shares::pages_base(app, DEFAULT_TENANT).await
    {
        for i in items.iter_mut().filter(|i| i["page"].is_object()) {
            if let Some(url) = page_link(&base, &i["page"]) {
                i["page"]["url"] = json!(url);
            }
        }
    }
    let now = jiff::Timestamp::now().as_millisecond();
    let snoozed = snoozes(app, person, now).await.map_err(internal)?;
    let mut count = 0;
    for i in &mut items {
        let id = i["id"].as_str().unwrap_or_default().to_string();
        let snooze = snoozed.get(&id).cloned().unwrap_or(Value::Null);
        // Snoozed until a time: out of the count until then. Until the desk: it only moves to the desk row.
        if snooze["until"].as_i64().is_none() {
            count += 1;
        }
        i["snooze"] = snooze;
        // What a note's words follow, so a client that seals a note writes it as this plane would (sc-12455).
        i["notePrefix"] = json!(note_prefix(i));
    }
    Ok(json!({"count": count, "presence": presence(app, &handle, now).await, "items": items}))
}

/// The badge number for `person` with no request to read it from (a push carries it): what their phone's Needs you
/// counts. Approvals count once they have an approver key, as the phone lists them only then.
pub(crate) async fn count_for(app: &App, person: &str) -> Option<i64> {
    let handle = crate::people::handle_of(&app.db, DEFAULT_TENANT, person).await.ok()??;
    let fleet = crate::devices::fleet_as(app, &format!("person:{handle}"), None).await.ok()?;
    let mut ids: Vec<String> = vec![];
    for s in fleet["sessions"].as_array().into_iter().flatten() {
        ids.extend(session_items(s, &handle).iter().filter_map(|i| i["id"].as_str().map(str::to_string)));
    }
    let approver: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM approver_keys WHERE tenant = ? AND person = ? AND status = 'active'")
            .bind(DEFAULT_TENANT)
            .bind(person)
            .fetch_one(&app.db)
            .await
            .ok()?;
    if approver > 0 {
        let decides = crate::api::approvals_person_decides(app, person).await.ok()?;
        ids.extend(decides.iter().filter_map(|a| a["id"].as_str().map(str::to_string)));
    }
    ids.extend(
        crate::overflow_choice::items(app, DEFAULT_TENANT, &handle)
            .await
            .iter()
            .filter_map(|i| i["id"].as_str().map(str::to_string)),
    );
    let snoozed = snoozes(app, person, jiff::Timestamp::now().as_millisecond()).await.ok()?;
    Some(ids.iter().filter(|id| snoozed.get(*id).is_none_or(|s| s["until"].as_i64().is_none())).count() as i64)
}

/// The forms on one session (those for this person) and its prompt, as items.
fn session_items(s: &Value, handle: &str) -> Vec<Value> {
    let (node, sid) = (s["node"].as_str().unwrap_or_default(), s["sessionId"].as_str().unwrap_or_default());
    let address = match s["meta"]["tab"].as_str().filter(|t| !t.is_empty()) {
        Some(tab) => format!("{tab}@{node}"),
        None => format!("{sid}@{node}"),
    };
    let ended = !s["ended"].is_null() || s["meta"]["running"] == json!(false);
    let from = json!({"session": address, "node": node, "sessionId": sid});
    let mut out = vec![];
    for raw in s["meta"]["forms"].as_array().into_iter().flatten() {
        let Ok(f) = serde_json::from_value::<Form>(raw.clone()) else { continue };
        if f.to.as_deref().is_some_and(|to| to != handle) {
            continue;
        }
        out.push(form_item(node, sid, &from, ended, &f, raw));
    }
    let prompt = &s["meta"]["prompt"];
    // The usage-limit menu is nothing for the person to answer: the node moves the session when an account has room,
    // and Overview and Sessions say when that is (sc-12808).
    let usage_limit = fleetlayer_protocol::ext::is_usage_limit_prompt(prompt);
    if !ended && prompt.is_object() && !usage_limit {
        let at = prompt["at"]
            .as_str()
            .or(s["meta"]["statusChangedAt"].as_str())
            .and_then(|t| t.parse::<jiff::Timestamp>().ok())
            .map(|t| t.as_millisecond())
            .unwrap_or(0);
        out.push(json!({"id": format!("prompt:{node}:{sid}"), "kind": "prompt", "title": prompt_title(prompt),
            "from": from, "where": "anywhere", "needs": [], "askedAt": at, "ended": false, "done": null, "prompt": prompt}));
    }
    out
}

/// One form as an item: a task (every question a Done step), a page to look at, or a question.
fn form_item(node: &str, sid: &str, from: &Value, ended: bool, f: &Form, raw: &Value) -> Value {
    let task = f.questions.iter().all(|q| q.kind == FormKind::Done);
    let (kind, done) = match (&f.page, task) {
        (Some(_), _) => ("page", json!("looked")),
        (None, true) => ("task", json!("answer")),
        (None, false) => ("question", Value::Null),
    };
    let mut v = json!({"id": format!("form:{node}:{sid}:{}", f.id), "kind": kind, "title": form_title(f),
        "from": from, "where": fleetlayer_protocol::forms::place_of(f), "needs": fleetlayer_protocol::forms::needs_of(f),
        "askedAt": f.asked_at.as_millisecond(), "ended": ended, "done": done, "form": raw});
    if f.priority.as_deref() == Some("high") {
        v["priority"] = json!("high");
    }
    if let Some(page) = &f.page {
        let (space, folder) = page.split_once('/').unwrap_or((page, ""));
        v["page"] = json!({"space": space, "folder": folder});
    }
    v
}

/// A page's address under the fleet's pages service: `<base>/<space>/<folder>/`, as share notices link it.
fn page_link(base: &str, page: &Value) -> Option<String> {
    let space = page["space"].as_str().filter(|s| !s.is_empty())?;
    let folder = page["folder"].as_str().unwrap_or_default();
    let base = base.trim_end_matches('/');
    Some(if folder.is_empty() { format!("{base}/{space}/") } else { format!("{base}/{space}/{folder}/") })
}

/// An approval the person may decide, as an item.
fn approval_item(a: &Value) -> Value {
    let from = a["from"].as_str().unwrap_or_default();
    let session = from.strip_prefix("session:").unwrap_or(from);
    json!({"id": a["id"], "kind": "approval", "title": cut(&approval_title(a)),
        "from": {"session": session}, "where": "anywhere", "needs": [], "askedAt": a["createdAt"], "ended": false, "done": null,
        "approval": a})
}

/// An approval's title: what it asks, without who (the item's `from` says that): "Call “reveal/deploy”, a tool of the
/// 1password plugin on secrets". A request worded otherwise (a proposal) keeps its own line's first line.
pub(crate) fn approval_title(a: &Value) -> String {
    let (verb, to) = (a["verb"].as_str().unwrap_or_default(), a["to"].as_str().unwrap_or_default());
    let asks = (!verb.is_empty() && !to.is_empty())
        .then(|| fleetlayer_protocol::plain::plain_text(&fleetlayer_protocol::plain::ask_predicate_parts(verb, to)));
    match asks.as_deref().and_then(|s| s.strip_prefix("Wants to ")) {
        Some(rest) => {
            let mut c = rest.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
        }
        None => first_line(a["line"].as_str().unwrap_or("A request")).to_string(),
    }
}

/// A form's short title: the asker's title, else the first question's header (when it says something), else the
/// question's first line, cut on a word.
pub fn form_title(f: &Form) -> String {
    if let Some(t) = f.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        return cut(first_line(t));
    }
    let Some(q) = f.questions.first() else { return "Question".into() };
    let header = q.header.trim();
    if header.chars().count() > 3 {
        return header.to_string();
    }
    cut(first_line(&q.question))
}

/// A harness prompt's short title.
pub(crate) fn prompt_title(p: &Value) -> String {
    match p["kind"].as_str() {
        Some("permission") => format!("Wants to run {}", p["tool"]["name"].as_str().unwrap_or("a tool")),
        Some("plan") => "Has a plan to approve".into(),
        _ => cut(first_line(p["questions"][0]["question"].as_str().unwrap_or("Has a question"))),
    }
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

/// Where the person is, from the presence authority's reading: `desk`, `away`, or `unknown` (no reading, a stale one,
/// or none for them), when nothing may claim where they are.
async fn presence(app: &App, handle: &str, now: i64) -> &'static str {
    if handle.is_empty() {
        return "unknown";
    }
    let readings = crate::readings::latest(&app.db, DEFAULT_TENANT, &["presence".to_string()]).await;
    let Ok(readings) = readings else { return "unknown" };
    let Some(r) =
        readings.iter().filter(|r| r["key"] == json!(handle)).max_by_key(|r| r["at"].as_str().map(str::to_string))
    else {
        return "unknown";
    };
    let at = r["at"].as_str().and_then(|t| t.parse::<jiff::Timestamp>().ok()).map(|t| t.as_millisecond());
    if at.is_none_or(|at| now - at > PRESENCE_STALE_MS) {
        return "unknown";
    }
    match r["data"]["state"].as_str() {
        Some("present") => "desk",
        Some("semi-present" | "semi_present" | "away" | "asleep") => "away",
        _ => "unknown",
    }
}

/// The person's snoozes still in force, by item: `{until}` or `{desk: true}`. Those whose time has passed are dropped.
async fn snoozes(app: &App, person: &str, now: i64) -> anyhow::Result<BTreeMap<String, Value>> {
    sqlx::query("DELETE FROM todo_snoozes WHERE tenant = ? AND person = ? AND until_ms IS NOT NULL AND until_ms <= ?")
        .bind(DEFAULT_TENANT)
        .bind(person)
        .bind(now)
        .execute(&app.db)
        .await?;
    let rows = sqlx::query("SELECT item, until_ms, desk FROM todo_snoozes WHERE tenant = ? AND person = ?")
        .bind(DEFAULT_TENANT)
        .bind(person)
        .fetch_all(&app.db)
        .await?;
    Ok(rows
        .iter()
        .map(|r| {
            let v = match r.get::<Option<i64>, _>(1) {
                Some(until) => json!({"until": until}),
                None => json!({"desk": r.get::<i64, _>(2) != 0}),
            };
            (r.get::<String, _>(0), v)
        })
        .collect())
}

/// An item's ID as Needs you makes them: `form:<node>:<session>:<form>`, `prompt:<node>:<session>` or an approval's.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 300
        && id.chars().all(|c| c.is_ascii_alphanumeric() || "-_.:".contains(c))
        && (id.starts_with("form:") || id.starts_with("prompt:") || id.starts_with("ap_") || id.starts_with("limits:"))
}

fn bad_id(id: &str) -> (StatusCode, String) {
    (StatusCode::BAD_REQUEST, format!("{id:?} isn't a Needs you item's ID"))
}

#[derive(Debug, serde::Deserialize)]
pub struct Snooze {
    #[serde(default)]
    until: Option<i64>,
    #[serde(default)]
    desk: bool,
}

/// `POST /v1/todo/<id>/snooze` `{until}` (milliseconds) or `{desk: true}`: out of the way until then, or until the
/// person is at their desk (it moves to the desk row). The session is told nothing.
pub async fn post_snooze(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(s): Json<Snooze>,
) -> ApiResult {
    // The person's badge follows whatever this changes (sc-12464).
    crate::push::nudge_badges();
    let person = person(&app, &headers).await?;
    if !valid_id(&id) {
        return Err(bad_id(&id));
    }
    let now = jiff::Timestamp::now().as_millisecond();
    let until = match (s.until, s.desk) {
        (Some(_), true) | (None, false) => {
            return Err((StatusCode::BAD_REQUEST, "snooze until a time, or until you're at your desk".into()));
        }
        (Some(t), false) if t <= now => return Err((StatusCode::BAD_REQUEST, "that time has passed".into())),
        (Some(t), false) => Some(t),
        (None, true) => None,
    };
    sqlx::query(
        "INSERT INTO todo_snoozes (tenant, person, item, until_ms, desk, updated_at) VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT (tenant, person, item) DO UPDATE SET until_ms = excluded.until_ms, desk = excluded.desk,
         updated_at = excluded.updated_at",
    )
    .bind(DEFAULT_TENANT)
    .bind(&person)
    .bind(&id)
    .bind(until)
    .bind(s.desk as i64)
    .bind(now)
    .execute(&app.db)
    .await
    .map_err(|e| internal(e.into()))?;
    app.links.fleet_touched();
    Ok(Json(json!({"ok": true})))
}

/// `DELETE /v1/todo/<id>/snooze`: back in the list now.
pub async fn delete_snooze(State(app): State<Arc<App>>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    // The person's badge follows whatever this changes (sc-12464).
    crate::push::nudge_badges();
    let person = person(&app, &headers).await?;
    if !valid_id(&id) {
        return Err(bad_id(&id));
    }
    sqlx::query("DELETE FROM todo_snoozes WHERE tenant = ? AND person = ? AND item = ?")
        .bind(DEFAULT_TENANT)
        .bind(&person)
        .bind(&id)
        .execute(&app.db)
        .await
        .map_err(|e| internal(e.into()))?;
    app.links.fleet_touched();
    Ok(Json(json!({"ok": true})))
}

/// The item `id` as the caller sees it now, if it's still waiting.
async fn find(app: &App, headers: &HeaderMap, person: &str, id: &str) -> Result<Option<Value>, (StatusCode, String)> {
    let list = list(app, headers, person).await?;
    Ok(list["items"].as_array().into_iter().flatten().find(|i| i["id"] == json!(id)).cloned())
}

/// What an action on an item that has already gone answers: it did what was asked, so a retry is harmless.
fn already() -> ApiResult {
    Ok(Json(json!({"ok": true, "words": "That one was already done."})))
}

#[derive(Debug, serde::Deserialize)]
pub struct Note {
    /// The person's words, which this plane frames ("A note on …"). Empty with `sealed`.
    #[serde(default)]
    text: String,
    /// The client's own ID for this note: a retry with the same key isn't delivered twice.
    #[serde(default)]
    key: Option<String>,
    /// The whole note, framed by the client and sealed to the session's node (sc-12455): this plane passes it on
    /// unread, under `messageId`, the ID sealed inside it.
    #[serde(default)]
    sealed: Option<String>,
    #[serde(default, rename = "messageId")]
    message_id: Option<String>,
}

/// What a note on `item` starts with, before the person's words: "A note on your question X (\"title\"): ".
fn note_prefix(item: &Value) -> String {
    let about = match item["kind"].as_str() {
        Some("approval") => format!("your request \"{}\"", item["title"].as_str().unwrap_or_default()),
        Some("prompt") => "what you're waiting on".to_string(),
        Some("limits") => "the sessions waiting for usage".to_string(),
        _ => format!(
            "your question {} (\"{}\")",
            item["form"]["id"].as_str().unwrap_or_default(),
            item["title"].as_str().unwrap_or_default()
        ),
    };
    format!("A note on {about}: ")
}

/// A say of a note sealed by the client (sc-12455): to `to`, its words only inside `sealed`, under the message ID sealed
/// with them (which also keeps a retry to one delivery).
pub(crate) fn sealed_note(
    to: &str,
    sealed: &str,
    message_id: Option<&str>,
) -> Result<crate::api::PostSay, (StatusCode, String)> {
    let Some(id) = message_id else {
        return Err((StatusCode::BAD_REQUEST, "a sealed note needs the messageId sealed in it".into()));
    };
    let say = json!({"to": to, "sealed": sealed, "messageId": id});
    serde_json::from_value(say).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))
}

/// `POST /v1/todo/<id>/note` `{text, key}`: the person's words to the session that owns the item, deciding nothing.
pub async fn post_note(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(n): Json<Note>,
) -> ApiResult {
    // The person's badge follows whatever this changes (sc-12464).
    crate::push::nudge_badges();
    let person = person(&app, &headers).await?;
    if !valid_id(&id) {
        return Err(bad_id(&id));
    }
    let text = n.text.trim();
    if n.sealed.is_none() && text.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "the note is empty".into()));
    }
    if text.chars().count() > MAX_NOTE {
        return Err((StatusCode::BAD_REQUEST, format!("a note is at most {MAX_NOTE} characters")));
    }
    let Some(item) = find(&app, &headers, &person, &id).await? else {
        return Err((
            StatusCode::NOT_FOUND,
            "that one isn't waiting any more: there's nothing to add a note to".into(),
        ));
    };
    let to = item["from"]["session"].as_str().unwrap_or_default().to_string();
    if !to.contains('@') {
        return Err((StatusCode::BAD_REQUEST, "this one has no session to tell".into()));
    }
    if item["ended"] == json!(true) {
        return Err((
            StatusCode::CONFLICT,
            "its session has ended: answer the question to resume it, with your note in your own words".into(),
        ));
    }
    if let Some(sealed) = &n.sealed {
        let say = sealed_note(&to, sealed, n.message_id.as_deref())?;
        let mut out = crate::api::say_posted(app.clone(), headers.clone(), say).await?.0;
        out["ok"] = json!(true);
        return Ok(Json(out));
    }
    let words = format!("{}{text}", note_prefix(&item));
    // A key the client chose becomes the say's message ID, so a retry is delivered once.
    let message_id = n.key.as_deref().map(|k| format!("todo-{}", crate::fleet_view::etag(&json!([id, k]))));
    let say = json!({"to": to, "text": words, "messageId": message_id});
    let say = serde_json::from_value(say).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    let done = crate::api::say_posted(app.clone(), headers.clone(), say).await?;
    let mut out = done.0;
    out["ok"] = json!(true);
    Ok(Json(out))
}

#[derive(Debug, Default, serde::Deserialize)]
pub struct Done {
    #[serde(default)]
    text: Option<String>,
}

/// `POST /v1/todo/<id>/done` `{text?}`: a task's steps ticked Done (or a page looked at), with the person's words.
pub async fn post_done(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Option<Json<Done>>,
) -> ApiResult {
    // The person's badge follows whatever this changes (sc-12464).
    crate::push::nudge_badges();
    let person = person(&app, &headers).await?;
    if !valid_id(&id) {
        return Err(bad_id(&id));
    }
    let text = body.and_then(|b| b.0.text).map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
    let Some(item) = find(&app, &headers, &person, &id).await? else { return already() };
    if item["done"].is_null() {
        return Err((StatusCode::BAD_REQUEST, "this one is answered, not ticked done".into()));
    }
    let f: Form = serde_json::from_value(item["form"].clone()).map_err(|e| internal(e.into()))?;
    if f.questions.iter().any(|q| q.kind != FormKind::Done) {
        return Err((StatusCode::BAD_REQUEST, "this one has questions to answer: answer it instead".into()));
    }
    let answers: Vec<QuestionAnswer> = f
        .questions
        .iter()
        .enumerate()
        .map(|(i, _)| QuestionAnswer { chosen: vec![0], text: if i == 0 { text.clone() } else { None } })
        .collect();
    answer(&app, &headers, &item, &f, answers).await
}

/// Done, through the form's answer route. A form already answered or gone answers ok:
/// the person's retry did what they asked.
async fn answer(
    app: &Arc<App>,
    headers: &HeaderMap,
    item: &Value,
    f: &Form,
    answers: Vec<QuestionAnswer>,
) -> ApiResult {
    // The person's badge follows whatever this changes (sc-12464).
    crate::push::nudge_badges();
    let a = crate::forms::PostFormAnswer {
        to: item["from"]["session"].as_str().unwrap_or_default().to_string(),
        form_id: f.id.clone(),
        version: f.version,
        answers,
        dismiss: false,
    };
    let done = crate::forms::answer_as(app, headers, a).await?;
    let (taken, why) = match &done.form {
        Some(f) => (f.taken, f.reason.clone()),
        None => (false, None),
    };
    let taken = taken || matches!(why.as_deref(), Some("gone" | "answered" | "dismissed"));
    let mut out = json!({"ok": taken});
    if let Some(note) = done.note {
        out["note"] = json!(note);
    }
    if !taken {
        out["words"] = json!(match why.as_deref() {
            Some("changed") => "The question changed while you were on it: have another look.".to_string(),
            Some(r) => format!("Not taken: {r}."),
            None => "That didn't go through: try again.".to_string(),
        });
    }
    Ok(Json(out))
}

#[cfg(test)]
mod tests;
