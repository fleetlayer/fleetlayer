//! A session's conversation as a chat (sc-9814), from `GET /v1/sessions/timeline`'s items, the way the phone app
//! shows it: what people say as bubbles, the agent's words as Markdown with its images inline, and each run of tool
//! calls (with their results and the agent's reasoning) folded into one line that opens into every call.
//!
//! Rendered here, in Rust, for the page's first view and for every update the page's script asks for: the script only
//! puts rows in place. Each row carries `data-at`, the transcript offset of the record its first item came from. An
//! update re-reads from the last row's `data-at` (`after=` that offset) and replaces that row and everything after
//! it, so a fold that grows while the agent works, or an answer that turns out to end its turn, is drawn again whole.
//!
//! Everything an agent or a person wrote is text here: Markdown through `fleetlayer_web::markdown::chat_html` (raw
//! HTML shown as text, links only to http, https and mailto), and an image only when a line of the agent's is nothing
//! but `![caption](/path)`, fetched through the dashboard's own image route as the person signed in.

use std::fmt::Write as _;

use fleetlayer_web::markdown::chat_html;
use serde_json::Value;

use crate::views::esc;

/// Which session the rows are of, for the image addresses and the record links.
pub struct Where<'a> {
    pub node: &'a str,
    pub id: &'a str,
}

impl Where<'_> {
    fn base(&self) -> String {
        format!("/_/sessions/{}/{}", crate::share::path_segment(self.node), crate::share::path_segment(self.id))
    }
}

/// A row of the chat.
#[derive(Debug)]
pub enum Row<'a> {
    /// One item: what a person or another session said, the agent's words, a notice. `done`: the time its turn
    /// ended, under an answer that was its turn's last.
    Item { item: &'a Value, done: Option<String> },
    /// A run of tool calls, their results and the agent's reasoning, folded into one line.
    Fold { items: Vec<&'a Value> },
}

impl Row<'_> {
    fn first(&self) -> &Value {
        match self {
            Row::Item { item, .. } => item,
            Row::Fold { items } => items[0],
        }
    }
}

fn kind(i: &Value) -> &str {
    i["kind"].as_str().unwrap_or("other")
}

/// The record offset an item came from: the part of its `id` before the dot.
pub fn record_of(i: &Value) -> u64 {
    i["id"].as_str().and_then(|id| id.split('.').next()).and_then(|n| n.parse().ok()).unwrap_or(0)
}

/// `items` with the session's latest move to another account (sc-12966) as a notice at its place: before the first
/// item at or after the move. Only when an earlier item is in `items` too, so a page that starts after the move doesn't
/// open with it. The notice takes that item's record, so a live update (every row from the last row's record on, drawn
/// again) puts it in the same place and never twice.
pub fn with_move(mut items: Vec<Value>, moved: Option<&Value>) -> Vec<Value> {
    let Some(m) = moved else { return items };
    let Some(at) = m["at"].as_str().and_then(|a| a.parse::<jiff::Timestamp>().ok()) else { return items };
    let after = |i: &Value| i["at"].as_str().and_then(|a| a.parse::<jiff::Timestamp>().ok()).is_some_and(|t| t >= at);
    let Some(n) = items.iter().position(after).filter(|&n| n > 0) else { return items };
    let text = match m["by"].as_str() {
        None | Some("account rotation") => fleetlayer_protocol::copy::session::moved::BY_ROTATION.to_string(),
        Some(who) => fleetlayer_protocol::copy::session::moved::by(who),
    };
    let notice = serde_json::json!({
        "id": format!("{}.moved", record_of(&items[n])), "kind": "notice", "at": m["at"], "text": text,
    });
    items.insert(n, notice);
    items
}

/// The rows for `items` (in transcript order). An answer followed by something a person or another session said
/// ended its turn, and so does the last answer when the session is idle (`idle`): it gets the turn's end time.
pub fn rows(items: &[Value], idle: bool) -> Vec<Row<'_>> {
    let mut out: Vec<Row> = vec![];
    let mut run: Vec<&Value> = vec![];
    // The last answer of the turn so far, by its place in `out`; cleared by a tool call after it.
    let mut answer: Option<usize> = None;
    fn close<'a>(out: &mut Vec<Row<'a>>, run: &mut Vec<&'a Value>) {
        if !run.is_empty() {
            out.push(Row::Fold { items: std::mem::take(run) });
        }
    }
    fn end_turn(out: &mut [Row], answer: &mut Option<usize>) {
        if let Some(Row::Item { item, done }) = answer.take().and_then(|a| out.get_mut(a)) {
            *done = item["at"].as_str().map(str::to_string);
        }
    }
    for i in items {
        match kind(i) {
            "tool" | "result" | "thought" => {
                if kind(i) != "thought" {
                    answer = None;
                }
                run.push(i);
            }
            "assistant" => {
                close(&mut out, &mut run);
                out.push(Row::Item { item: i, done: None });
                answer = Some(out.len() - 1);
            }
            k => {
                close(&mut out, &mut run);
                if matches!(k, "user" | "peer") {
                    end_turn(&mut out, &mut answer);
                }
                out.push(Row::Item { item: i, done: None });
            }
        }
    }
    close(&mut out, &mut run);
    if idle {
        end_turn(&mut out, &mut answer);
    }
    out
}

/// The tool call running now, as the working line names it: the newest item, when it's a call with no result yet.
/// A shell command by its command, any other tool by its name.
pub fn running(items: &[Value]) -> Option<String> {
    let last = items.iter().rev().find(|i| kind(i) != "thought")?;
    if kind(last) != "tool" {
        return None;
    }
    let t = &last["tool"];
    let words = if runs_shell(t) { t["summary"].as_str() } else { None }
        .or_else(|| t["mcp"]["tool"].as_str())
        .or_else(|| t["name"].as_str())?
        .trim();
    let first = words.lines().next().unwrap_or_default();
    Some(if first.chars().count() > 60 {
        format!("{}…", first.chars().take(59).collect::<String>())
    } else {
        first.to_string()
    })
    .filter(|w| !w.is_empty())
}

/// Whole seconds between two RFC 3339 times, when both parse.
fn seconds(a: Option<&str>, b: Option<&str>) -> Option<i64> {
    let p = |s: Option<&str>| s.and_then(|s| s.parse::<jiff::Timestamp>().ok());
    Some(p(b)?.duration_since(p(a)?).as_secs().max(0))
}

pub fn duration_words(s: i64) -> String {
    match s {
        0..60 => format!("{s}s"),
        60..3600 if s % 60 == 0 => format!("{}m", s / 60),
        60..3600 => format!("{}m {}s", s / 60, s % 60),
        _ if s % 3600 < 60 => format!("{}h", s / 3600),
        _ => format!("{}h {}m", s / 3600, (s % 3600) / 60),
    }
}

const SHELL_TOOLS: [&str; 5] = ["bash", "shell", "exec_command", "local_shell", "run_shell_command"];

fn runs_shell(t: &Value) -> bool {
    match t["kind"].as_str() {
        Some(k) => k == "shell",
        None => SHELL_TOOLS.contains(&t["name"].as_str().unwrap_or_default().to_ascii_lowercase().as_str()),
    }
}

/// What a fold says: `Ran 2 shell commands and 3 tool calls · 12s`, as Claude Code words it; `Thought` for a run of
/// reasoning alone.
pub fn fold_words(items: &[&Value]) -> String {
    let calls: Vec<&&Value> = items.iter().filter(|i| kind(i) == "tool").collect();
    if calls.is_empty() {
        return "Thought".into();
    }
    let shells = calls.iter().filter(|i| runs_shell(&i["tool"])).count();
    let others = calls.len() - shells;
    let count = |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    let mut parts = vec![];
    if shells > 0 {
        parts.push(count(shells, "shell command"));
    }
    if others > 0 || parts.is_empty() {
        parts.push(count(others, "tool call"));
    }
    let mut w = format!("Ran {}", parts.join(" and "));
    let (a, b) = (items.first().and_then(|i| i["at"].as_str()), items.last().and_then(|i| i["at"].as_str()));
    if let Some(s) = seconds(a, b).filter(|s| *s > 0) {
        let _ = write!(w, " · {}", duration_words(s));
    }
    w
}

/// HH:MM of an RFC 3339 time, as the page's script will put in the reader's own time zone.
fn time(at: Option<&str>, class: &str) -> String {
    at.map(|t| format!(r#"<time class="{class}" datetime="{0}">{1}</time>"#, esc(t), esc(t.get(11..16).unwrap_or(t))))
        .unwrap_or_default()
}

/// A message's text as HTML: Markdown, with each line that is only an image (`![caption](/path)`, outside code
/// fences) drawn as that image, fetched through the dashboard as the person.
fn message_html(text: &str, item: &Value, w: &Where) -> String {
    let mut out = String::new();
    let mut chunk = String::new();
    let mut fenced = false;
    let flush = |out: &mut String, chunk: &mut String| {
        if !chunk.trim().is_empty() {
            out.push_str(&chat_html(chunk));
        }
        chunk.clear();
    };
    for line in text.split_inclusive('\n') {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        match (!fenced).then(|| fleetlayer_protocol::link::image_line(line)).flatten() {
            Some(path) => {
                flush(&mut out, &mut chunk);
                let caption = line.trim().strip_prefix("![").and_then(|r| r.split_once("](")).map(|(c, _)| c);
                let src = format!(
                    "{}/image?at={}&path={}",
                    w.base(),
                    record_of(item),
                    form_urlencoded::byte_serialize(path.as_bytes()).collect::<String>()
                );
                let alt = caption.filter(|c| !c.is_empty()).unwrap_or(path);
                let _ = write!(
                    out,
                    r#"<figure class="chat-image"><button type="button" class="chat-image-open" aria-label="Show full size"><img src="{}" alt="{}" loading="lazy" decoding="async"></button>{}</figure>"#,
                    esc(&src),
                    esc(alt),
                    caption
                        .filter(|c| !c.is_empty())
                        .map(|c| format!("<figcaption>{}</figcaption>", esc(c)))
                        .unwrap_or_default()
                );
            }
            None => chunk.push_str(line),
        }
    }
    flush(&mut out, &mut chunk);
    out
}

fn cut_note(i: &Value) -> String {
    i["cut"]
        .as_u64()
        .map(|n| format!(r#"<p class="chat-cut">Cut short here: {} in all.</p>"#, crate::capacity::bytes(n as f64)))
        .unwrap_or_default()
}

/// One call in an opened fold, with what came back for it (`result`) when that's on the page.
fn call_html(call: &Value, result: Option<&Value>) -> String {
    let t = &call["tool"];
    let name = t["mcp"]["tool"]
        .as_str()
        .map(|tool| format!("{}: {tool}", t["mcp"]["server"].as_str().unwrap_or("mcp")))
        .or_else(|| t["name"].as_str().map(str::to_string))
        .unwrap_or_else(|| "tool".into());
    let summary = t["summary"].as_str().unwrap_or_default();
    let mut o = format!(
        r#"<li class="call"><p class="call-head"><span class="call-name">{}</span><code class="call-summary">{}</code></p>"#,
        esc(&name),
        esc(summary)
    );
    if let Some(r) = result {
        let failed = r["error"] == true;
        let text = r["text"].as_str().unwrap_or_default();
        if failed || !text.trim().is_empty() {
            let _ = write!(
                o,
                r#"<details class="call-result{}"><summary>{}</summary><pre>{}</pre>{}</details>"#,
                if failed { " is-bad" } else { "" },
                if failed { "Failed" } else { "Result" },
                esc(text),
                cut_note(r)
            );
        }
    }
    o.push_str("</li>");
    o
}

fn fold_html(items: &[&Value]) -> String {
    // A result goes under its call (by the call's `tool.id`); one whose call isn't on the page stands alone.
    let calls: std::collections::HashSet<&str> =
        items.iter().filter(|i| kind(i) == "tool").filter_map(|i| i["tool"]["id"].as_str()).collect();
    let result_for = |id: Option<&str>| {
        id.and_then(|id| items.iter().find(|r| kind(r) == "result" && r["tool"]["id"].as_str() == Some(id))).copied()
    };
    let mut inner = String::new();
    for i in items {
        match kind(i) {
            "tool" => inner.push_str(&call_html(i, result_for(i["tool"]["id"].as_str()))),
            "result" if i["tool"]["id"].as_str().is_some_and(|id| calls.contains(id)) => {}
            "result" => {
                let _ = write!(
                    inner,
                    r#"<li class="call"><pre class="call-orphan">{}</pre></li>"#,
                    esc(i["text"].as_str().unwrap_or_default())
                );
            }
            _ => {
                let _ = write!(
                    inner,
                    r#"<li class="call call-thought"><p class="call-head"><span class="call-name">Thinking</span></p><div class="thought">{}</div></li>"#,
                    chat_html(i["text"].as_str().unwrap_or_default())
                );
            }
        }
    }
    let failed = items.iter().any(|i| kind(i) == "result" && i["error"] == true);
    format!(
        r#"<details class="fold"><summary><span class="fold-words">{}</span>{}</summary><ol class="calls">{inner}</ol></details>"#,
        esc(&fold_words(items)),
        if failed { r#"<span class="tag is-bad">failed</span>"# } else { "" }
    )
}

/// The rows as HTML `<li>`s, each with its `data-at` and an `id` the page's script keeps open folds by.
pub fn rows_html(rows: &[Row], w: &Where) -> String {
    let mut o = String::new();
    for row in rows {
        let first = row.first();
        let id = first["id"].as_str().unwrap_or_default().replace('.', "-");
        let at = record_of(first);
        match row {
            Row::Fold { items } => {
                let _ = write!(
                    o,
                    r#"<li class="msg msg-fold" data-at="{at}" id="f-{}">{}</li>"#,
                    esc(&id),
                    fold_html(items)
                );
            }
            Row::Item { item, done } => {
                let text = item["text"].as_str().unwrap_or_default();
                let when = time(item["at"].as_str(), "msg-time");
                let body = match kind(item) {
                    "user" => {
                        let who = item["speaker"]["name"]
                            .as_str()
                            .or(item["speaker"]["person"].as_str())
                            .map(|w| format!(r#"<span class="msg-who">{}</span>"#, esc(w)))
                            .unwrap_or_default();
                        let pictures = match item["images"].as_u64() {
                            Some(1) => r#"<p class="msg-attach">With a picture</p>"#.to_string(),
                            Some(n) if n > 1 => format!(r#"<p class="msg-attach">With {n} pictures</p>"#),
                            _ => String::new(),
                        };
                        format!(
                            r#"<div class="bubble"><div class="md">{}</div>{pictures}{}</div><p class="msg-meta">{who}{when}</p>"#,
                            chat_html(text),
                            cut_note(item)
                        )
                    }
                    "peer" => format!(
                        r#"<div class="bubble"><p class="msg-from">From {}</p><div class="md">{}</div>{}</div><p class="msg-meta">{when}</p>"#,
                        crate::views::addr(item["from"].as_str().unwrap_or("another session")),
                        chat_html(text),
                        cut_note(item)
                    ),
                    "assistant" => format!(
                        r#"<div class="md">{}</div>{}{}"#,
                        message_html(text, item, w),
                        cut_note(item),
                        done.as_deref()
                            .map(|d| format!(r#"<p class="msg-done">Done {}</p>"#, time(Some(d), "")))
                            .unwrap_or_default()
                    ),
                    _ => format!(r#"<p class="notice-line">{}{when}</p>"#, esc(text)),
                };
                let k = match kind(item) {
                    k @ ("user" | "peer" | "assistant") => k,
                    _ => "notice",
                };
                let _ = write!(o, r#"<li class="msg msg-{k}" data-at="{at}" id="m-{}">{body}</li>"#, esc(&id));
            }
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A move to another account is a notice before the first item at or after it, with that item's record (so a live
    /// update redraws it in place); a page that starts after the move doesn't show it, and one with no move is as it was
    /// (sc-12966).
    #[test]
    fn a_move_is_a_notice_at_its_place_in_the_conversation() {
        let items = || {
            vec![
                json!({"id": "10.0", "kind": "user", "at": "2026-12-15T09:00:00Z", "text": "Go"}),
                json!({"id": "20.0", "kind": "assistant", "at": "2026-12-15T09:10:00Z", "text": "Waiting on the limit."}),
                json!({"id": "30.0", "kind": "assistant", "at": "2026-12-15T09:12:05Z", "text": "Carrying on."}),
            ]
        };
        let moved = json!({"at": "2026-12-15T09:12:03.123Z", "by": "account rotation"});
        let shown = with_move(items(), Some(&moved));
        let ids: Vec<&str> = shown.iter().map(|i| i["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["10.0", "20.0", "30.moved", "30.0"]);
        assert_eq!(shown[2]["text"], "Moved to another account by the account rotation");
        assert_eq!((shown[2]["kind"].as_str(), record_of(&shown[2])), (Some("notice"), 30));
        let html = rows_html(&rows(&shown, true), &Where { node: "n", id: "s" });
        assert!(html.contains(r#"<li class="msg msg-notice" data-at="30" id="m-30-moved"><p class="notice-line">Moved to another account by the account rotation<time"#), "{html}");
        // A live update from the move's record on: drawn again at the same place.
        assert_eq!(with_move(items()[1..].to_vec(), Some(&moved)).len(), 3);
        // A page that starts after the move doesn't open with it.
        assert_eq!(with_move(items()[2..].to_vec(), Some(&moved)).len(), 1);
        assert_eq!(with_move(items(), None).len(), 3);
        let by_hand = json!({"at": "2026-12-15T09:12:03Z", "by": "sam"});
        assert_eq!(with_move(items(), Some(&by_hand))[2]["text"], "Moved to another account by sam");
    }

    fn items() -> Vec<Value> {
        vec![
            json!({"id": "10.0", "kind": "user", "at": "2026-12-05T09:00:00Z", "text": "Fix the **tests**", "speaker": {"name": "Alex"}}),
            json!({"id": "20.0", "kind": "thought", "at": "2026-12-05T09:00:01Z", "text": "Look first."}),
            json!({"id": "20.1", "kind": "tool", "at": "2026-12-05T09:00:02Z", "tool": {"id": "t1", "name": "Bash", "summary": "cargo test"}}),
            json!({"id": "30.0", "kind": "result", "at": "2026-12-05T09:00:14Z", "tool": {"id": "t1"}, "text": "1 failed <b>", "error": true}),
            json!({"id": "40.0", "kind": "tool", "at": "2026-12-05T09:00:15Z", "tool": {"id": "t2", "name": "Edit", "summary": "src/lib.rs"}}),
            json!({"id": "50.0", "kind": "assistant", "at": "2026-12-05T09:00:20Z", "text": "Fixed it.\n![the chart](/tmp/chart.png)\n<script>x</script> [bad](javascript:alert(1))"}),
            json!({"id": "60.0", "kind": "peer", "from": "review@laptop", "text": "Looks good"}),
            json!({"id": "70.0", "kind": "notice", "text": "The conversation was compacted."}),
        ]
    }

    /// The working line names the call running now: a shell command by its command (its first line, cut short), another
    /// tool by its name, and nothing once its result is in or the agent writes (sc-12024).
    #[test]
    fn the_running_call_is_the_newest_one_without_a_result() {
        let shell = json!({"kind": "tool", "tool": {"name": "Bash", "summary": "cargo test\n  -p x"}});
        assert_eq!(running(std::slice::from_ref(&shell)).as_deref(), Some("cargo test"));
        assert_eq!(running(&[shell.clone(), json!({"kind": "thought"})]).as_deref(), Some("cargo test"));
        let mcp = json!({"kind": "tool", "tool": {"name": "mcp__x__y", "mcp": {"server": "x", "tool": "search"}}});
        assert_eq!(running(&[mcp]).as_deref(), Some("search"));
        assert_eq!(running(&[shell.clone(), json!({"kind": "result", "text": "ok"})]), None);
        assert_eq!(running(&[shell, json!({"kind": "assistant", "text": "Done."})]), None);
        let long = json!({"kind": "tool", "tool": {"kind": "shell", "summary": "x".repeat(80)}});
        assert_eq!(running(&[long]).unwrap().chars().count(), 60);
    }

    #[test]
    fn runs_of_calls_fold_into_one_line_and_answers_end_their_turn() {
        let items = items();
        let all = rows(&items, false);
        assert_eq!(all.len(), 5, "{all:?}");
        let Row::Fold { items: folded } = &all[1] else { panic!("{:?}", all[1]) };
        assert_eq!(folded.len(), 4);
        assert_eq!(fold_words(folded), "Ran 1 shell command and 1 tool call · 14s");
        let Row::Item { done, .. } = &all[2] else { panic!() };
        assert_eq!(done.as_deref(), Some("2026-12-05T09:00:20Z"), "the peer's message ended the turn");
        // Still working: the last answer isn't done until the session is idle.
        let working = rows(&items[..6], false);
        assert!(matches!(&working[2], Row::Item { done: None, .. }));
        assert!(matches!(&rows(&items[..6], true)[2], Row::Item { done: Some(_), .. }));
        assert_eq!(fold_words(&[&items[1]]), "Thought");
    }

    #[test]
    fn everything_said_is_text_and_an_agents_image_comes_through_the_dashboard() {
        let items = items();
        let h = rows_html(&rows(&items, true), &Where { node: "work ers", id: "d1f0" });
        assert!(h.contains("<strong>tests</strong>"), "Markdown");
        assert!(h.contains("&lt;script&gt;") && !h.contains("<script>"), "raw HTML is text");
        assert!(!h.contains(r#"href="javascript"#), "a link to script stays text: {h}");
        assert!(h.contains(r#"src="/_/sessions/work%20ers/d1f0/image?at=50&amp;path=%2Ftmp%2Fchart.png""#), "{h}");
        assert!(h.contains("1 failed &lt;b&gt;"), "a result is text");
        assert!(h.contains(r#"data-at="20" id="f-20-0""#), "a fold starts at its first item's record");
        assert!(h.contains("Done <time"));
        assert!(h.contains("review@laptop"));
        assert!(h.contains(r#"class="msg msg-notice""#));
    }
}
