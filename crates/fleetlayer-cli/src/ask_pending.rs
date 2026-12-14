//! `fleetlayer ask pending [--follow]`: every question waiting for a person on the sessions this node may see, this
//! session's first (sc-10596). Claude Code's Fleetlayer plugin runs it with `--follow --json` and draws the list above
//! the prompt. `--follow` asks the node for the questions' view with the etag of the last one and a wait, so the control
//! plane answers when a question is asked, answered, changed or withdrawn, or after 20 seconds with nothing new: never
//! a poll of its own.

use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

/// How long each ask waits on the control plane for a change (it caps this at 20 seconds).
const WAIT_S: u64 = 20;
/// The longest pause before trying again when the node or the control plane can't be reached.
const MAX_BACKOFF: Duration = Duration::from_secs(60);

pub async fn run(socket: &Path, follow: bool, as_json: bool) -> anyhow::Result<()> {
    let me = crate::caller()["sessionId"].as_str().map(str::to_string);
    let mut etag: Option<String> = None;
    let mut shown: Option<Vec<Value>> = None;
    let mut backoff = Duration::from_secs(2);
    let mut peer = None;
    loop {
        if peer.is_none() {
            match tokio::net::UnixStream::connect(socket).await {
                Ok(stream) => {
                    let (r, w) = stream.into_split();
                    peer = Some(fleetlayer_plugin::connect(r, w, std::sync::Arc::new(crate::NoRequests)));
                }
                Err(e) if follow => {
                    trouble(as_json, &format!("can't reach the node at {} ({e})", socket.display()));
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(MAX_BACKOFF);
                    continue;
                }
                Err(e) => {
                    anyhow::bail!("can't reach the node at {} ({e}). Is fleetlayer-node running?", socket.display())
                }
            }
        }
        let Some((p, _task)) = &peer else { continue };
        let wait = if follow && etag.is_some() { WAIT_S } else { 0 };
        let asked: Result<Value, _> =
            crate::ask(p, "node/fleet", &json!({"forms": true, "unless": etag, "wait": wait})).await;
        let fleet = match asked {
            Ok(v) => v,
            Err(e) if follow => {
                trouble(as_json, &e.message);
                peer = None;
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(MAX_BACKOFF);
                continue;
            }
            Err(e) => anyhow::bail!("{}", e.message),
        };
        backoff = Duration::from_secs(2);
        let list = pending(&fleet, me.as_deref());
        let Some(nodes) = nodes(&fleet, &list) else {
            // Without the nodes, a node with no questions can't be told from one that's gone: never shown as none.
            let why = "the control plane's questions view lists no nodes, so which machines' questions it has can't be \
                       told (is the control plane older than its nodes?)";
            if !follow {
                print(&list, &Value::Null, as_json);
                anyhow::bail!("{why}");
            }
            trouble(as_json, why);
            tokio::time::sleep(Duration::from_secs(WAIT_S)).await;
            continue;
        };
        let now = vec![json!(list), nodes.clone()];
        if shown.as_ref() != Some(&now) {
            print(&list, &nodes, as_json);
            shown = Some(now);
        }
        if !follow {
            return Ok(());
        }
        match fleet["etag"].as_str() {
            Some(t) => etag = Some(t.to_string()),
            // A control plane from before the wait answers at once, with no etag: don't spin on it.
            None => tokio::time::sleep(Duration::from_secs(WAIT_S)).await,
        }
    }
}

/// What `fleetlayer ask answer` sends: the person's answers (JSON from `--answers`), or a dismissal.
pub enum Reply {
    Answers(String),
    Dismiss,
}

/// `fleetlayer ask answer`: an answer from this session's terminal, or a dismissal, through its node
/// (`node/form_answer`). Prints what happened in a line for the person (`said` with --json, beside the control plane's
/// answer).
pub async fn answer(
    socket: &Path,
    to: &str,
    id: &str,
    version: Option<u32>,
    reply: Reply,
    as_json: bool,
) -> anyhow::Result<()> {
    let mut p = params(to, id, version, &reply)?;
    let stream = tokio::net::UnixStream::connect(socket).await.map_err(|e| {
        anyhow::anyhow!("can't reach the node at {} ({e}). Is fleetlayer-node running?", socket.display())
    })?;
    let (r, w) = stream.into_split();
    let (peer, _task) = fleetlayer_plugin::connect(r, w, std::sync::Arc::new(crate::NoRequests));
    p["caller"] = crate::caller();
    let mut v: Value = crate::ask(&peer, "node/form_answer", &p).await.map_err(|e| anyhow::anyhow!("{}", e.message))?;
    let said = said(&v, id, matches!(reply, Reply::Dismiss));
    if as_json {
        v["said"] = json!(said);
        crate::to_stdout(format_args!("{v}\n"));
    } else {
        crate::to_stdout(format_args!("{said}\n"));
    }
    // Refused: said already, and the exit status says so too.
    if v["form"]["taken"] != true {
        std::process::exit(1);
    }
    Ok(())
}

/// `node/form_answer`'s parameters, but for the caller: a dismissal sends no answers and, with no --version, version 0
/// (a dismissal ends the question whatever its version).
fn params(to: &str, id: &str, version: Option<u32>, reply: &Reply) -> anyhow::Result<Value> {
    Ok(match reply {
        Reply::Answers(a) => {
            let answers: Vec<fleetlayer_protocol::forms::QuestionAnswer> =
                serde_json::from_str(a).map_err(|e| anyhow::anyhow!("--answers isn't a list of answers: {e}"))?;
            let version = version.ok_or_else(|| anyhow::anyhow!("--version is needed to answer"))?;
            json!({"to": to, "formId": id, "version": version, "answers": answers})
        }
        Reply::Dismiss => {
            json!({"to": to, "formId": id, "version": version.unwrap_or(0), "answers": [], "dismiss": true})
        }
    })
}

/// The answer's outcome in words: taken (with what the person should know about it, when there's something), or
/// why its plugin refused it.
fn said(v: &Value, id: &str, dismiss: bool) -> String {
    let f = &v["form"];
    if f["taken"] == true {
        let done = if dismiss { "Dismissed.".to_string() } else { format!("Answered {id}.") };
        return match f["note"].as_str().filter(|n| !n.is_empty()) {
            Some(note) => format!("{done} {note}"),
            None => done,
        };
    }
    let why = f["reason"].as_str().unwrap_or("it wasn't taken");
    match f["answeredBy"]["person"].as_str() {
        Some(p) => {
            format!("Not taken: {why} (answered by {p} from {}).", f["answeredBy"]["from"].as_str().unwrap_or("?"))
        }
        None => format!("Not taken: {why}."),
    }
}

/// Said on stderr, or as a JSON line `{error}` for a reader of `--json`, which keeps the questions it had.
fn trouble(as_json: bool, why: &str) {
    if as_json {
        crate::to_stdout(format_args!("{}\n", json!({"error": why})));
    } else {
        eprintln!("fleetlayer ask pending: {why}; trying again");
    }
}

fn print(list: &[Value], nodes: &Value, as_json: bool) {
    if as_json {
        crate::to_stdout(format_args!(
            "{}\n",
            json!({"questions": list, "nodes": nodes, "unreachable": unreachable(nodes)})
        ));
        return;
    }
    if list.is_empty() {
        crate::to_stdout(format_args!("No questions are waiting.\n"));
    }
    let offline: Vec<&str> = nodes
        .as_array()
        .into_iter()
        .flatten()
        .filter(|n| n["online"] == false)
        .filter_map(|n| n["node"].as_str())
        .collect();
    if !offline.is_empty() {
        crate::to_stdout(format_args!(
            "Offline now (their questions show once they're back): {}.\n",
            offline.join(", ")
        ));
    }
    for u in unreachable(nodes).as_array().into_iter().flatten() {
        let back = matches!(u["state"].as_str(), Some("silent" | "restarting"));
        crate::to_stdout(format_args!(
            "Questions on {} can't be read right now: {}.{}\n",
            u["node"].as_str().unwrap_or("?"),
            u["error"].as_str().unwrap_or("?"),
            if back { " They show once it's back." } else { "" }
        ));
    }
    for q in list {
        let form = &q["form"];
        let mine = if q["mine"] == true { " (this session)" } else { "" };
        let ended = if q["ended"].is_null() { "" } else { " (session ended: answering resumes it)" };
        let title = form["title"].as_str().map(|t| format!(" \"{t}\"")).unwrap_or_default();
        crate::to_stdout(format_args!(
            "{}{mine}{ended}: {}{title}\n",
            q["address"].as_str().unwrap_or("?"),
            form["id"].as_str().unwrap_or("?")
        ));
        for question in form["questions"].as_array().into_iter().flatten() {
            crate::to_stdout(format_args!("  {}\n", question["question"].as_str().unwrap_or("")));
        }
    }
}

/// Each node in the view, whether it's linked to the control plane now and how many of `list`'s questions are its
/// own: `[{node, online, questions, error?, state?}]`, so an empty list from a linked node is told apart from one
/// that's offline (sc-11938) or whose questions can't be read (sc-12174). None when the view lists no nodes at all (a control plane too old to): that's an error to say, never
/// an empty list.
pub fn nodes(fleet: &Value, list: &[Value]) -> Option<Value> {
    let out: Vec<Value> = fleet["nodes"]
        .as_array()?
        .iter()
        .filter_map(|n| n["name"].as_str().map(|name| (name, n)))
        .map(|(name, n)| {
            let questions = list.iter().filter(|q| q["node"] == name).count();
            let mut v = json!({"node": name, "online": n["online"] == true, "questions": questions});
            if let Some(e) = n["questionsError"].as_str() {
                v["error"] = json!(e);
                v["state"] = n["questionsState"].clone();
                if n["questionsReason"].is_string() {
                    v["reason"] = n["questionsReason"].clone();
                }
            }
            v
        })
        .collect();
    Some(json!(out))
}

/// The linked nodes whose questions can't be read now, and why: `[{node, error, state, reason?}]` (`state`: silent,
/// restarting, stopped or problem; `reason` the plugin's own, such as an exit code; sc-12174). Their questions are
/// missing from the list, not answered.
pub fn unreachable(nodes: &Value) -> Value {
    let out: Vec<Value> = nodes
        .as_array()
        .into_iter()
        .flatten()
        .filter(|n| n["online"] == true && n["error"].is_string())
        .map(|n| {
            let mut u = json!({"node": n["node"], "error": n["error"], "state": n["state"]});
            if n["reason"].is_string() {
                u["reason"] = n["reason"].clone();
            }
            u
        })
        .collect();
    json!(out)
}

/// The questions in a `forms` fleet view, one entry per form: `me`'s session first, then high priority, then the
/// oldest.
pub fn pending(fleet: &Value, me: Option<&str>) -> Vec<Value> {
    let mut out = vec![];
    for s in fleet["sessions"].as_array().into_iter().flatten() {
        let id = s["sessionId"].as_str().unwrap_or_default();
        let node = s["node"].as_str().unwrap_or_default();
        let tab = s["meta"]["tab"].as_str();
        let address = format!("{}@{node}", tab.unwrap_or(id));
        for form in s["meta"]["forms"].as_array().into_iter().flatten() {
            let mut q = json!({
                "sessionId": id, "node": node, "tab": tab, "address": address,
                "mine": me.is_some_and(|m| m == id), "form": form,
            });
            // A question outlives its session: answering one whose session has ended resumes it.
            if let Some(ended) = s.get("ended").filter(|e| !e.is_null()) {
                q["ended"] = ended.clone();
            }
            out.push(q);
        }
    }
    let rank = |q: &Value| {
        (
            q["mine"] != true,
            q["form"]["priority"].as_str() != Some("high"),
            q["form"]["askedAt"].as_str().unwrap_or_default().to_string(),
        )
    };
    out.sort_by_key(rank);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_node_says_whether_its_linked_and_how_many_questions_it_has() {
        let fleet = json!({"nodes": [{"name": "laptop", "online": true}, {"name": "box", "online": false},
            {"name": "quiet", "online": true}], "sessions": [
            {"sessionId": "a", "node": "laptop", "meta": {"tab": "api", "forms": [{"id": "q_1"}, {"id": "q_2"}]}},
        ]});
        let list = pending(&fleet, None);
        assert_eq!(
            nodes(&fleet, &list).unwrap(),
            json!([{"node": "laptop", "online": true, "questions": 2}, {"node": "box", "online": false, "questions": 0},
                {"node": "quiet", "online": true, "questions": 0}])
        );
        assert_eq!(nodes(&json!({"nodes": [], "sessions": []}), &[]), Some(json!([])));
        assert_eq!(nodes(&json!({"sessions": []}), &[]), None, "no list at all isn't an empty one");
    }

    /// A linked node whose questions can't be read is named with why, apart from an empty one (sc-12174).
    #[test]
    fn a_linked_node_whose_questions_cant_be_read_is_unreachable() {
        let fleet = json!({"nodes": [{"name": "mac", "online": true, "questionsError": "mac last reported at 07:12 UTC",
            "questionsState": "silent"},
            {"name": "quiet", "online": true}, {"name": "box", "online": false}], "sessions": []});
        let n = nodes(&fleet, &[]).unwrap();
        assert_eq!(n[0]["error"], "mac last reported at 07:12 UTC");
        assert!(n[1].get("error").is_none());
        assert_eq!(
            unreachable(&n),
            json!([{"node": "mac", "error": "mac last reported at 07:12 UTC", "state": "silent"}])
        );
    }

    #[test]
    fn an_answer_says_whether_it_was_taken_and_why_not() {
        assert_eq!(said(&json!({"form": {"taken": true}}), "q_1", false), "Answered q_1.");
        let refused = json!({"form": {"taken": false, "reason": "already answered",
            "answeredBy": {"person": "alice", "from": "iPhone"}}});
        assert_eq!(said(&refused, "q_1", false), "Not taken: already answered (answered by alice from iPhone).");
        assert_eq!(said(&json!({"form": {"taken": false}}), "q_1", false), "Not taken: it wasn't taken.");
        let dismissed = json!({"form": {"taken": false, "reason": "dismissed"}});
        assert_eq!(said(&dismissed, "q_1", false), "Not taken: dismissed.");
    }

    #[test]
    fn a_taken_answer_carries_its_note_and_a_dismissal_says_so() {
        let resumed = json!({"form": {"taken": true, "note":
            "Its session had ended: answering resumed it (api review), with your answer as its first message."}});
        assert_eq!(
            said(&resumed, "q_1", false),
            "Answered q_1. Its session had ended: answering resumed it (api review), with your answer as its first message."
        );
        assert_eq!(said(&json!({"form": {"taken": true}}), "q_1", true), "Dismissed.");
        assert_eq!(said(&json!({"form": {"taken": true, "note": ""}}), "q_1", true), "Dismissed.");
    }

    #[test]
    fn a_dismissal_sends_dismiss_and_no_answers_and_needs_no_version() {
        let p = params("api@n", "q_1", None, &Reply::Dismiss).unwrap();
        assert_eq!(p, json!({"to": "api@n", "formId": "q_1", "version": 0, "answers": [], "dismiss": true}));
        let p: fleetlayer_protocol::forms::TerminalAnswer = serde_json::from_value(
            json!({"caller": "-", "to": p["to"], "formId": p["formId"], "version": p["version"],
                "answers": p["answers"], "dismiss": p["dismiss"]}),
        )
        .unwrap();
        assert!(p.dismiss && p.answers.is_empty());
        assert_eq!(params("api@n", "q_1", Some(3), &Reply::Dismiss).unwrap()["version"], 3);
        let a = params("api@n", "q_1", Some(2), &Reply::Answers(r#"[{"chosen": [0]}]"#.into())).unwrap();
        assert_eq!(a, json!({"to": "api@n", "formId": "q_1", "version": 2, "answers": [{"chosen": [0]}]}));
        assert!(params("api@n", "q_1", Some(2), &Reply::Answers("nope".into())).is_err());
        assert!(params("api@n", "q_1", None, &Reply::Answers("[]".into())).is_err());
    }

    #[test]
    fn a_question_whose_session_ended_says_so() {
        let fleet = json!({"sessions": [
            {"sessionId": "a", "node": "n", "ended": "2026-12-07T00:00:00Z",
                "meta": {"tab": "api", "forms": [{"id": "q_1", "askedAt": "2026-12-06T00:00:00Z"}]}},
            {"sessionId": "b", "node": "n", "meta": {"tab": "web", "forms": [{"id": "q_2", "askedAt": "2026-12-07T00:00:00Z"}]}},
        ]});
        let list = pending(&fleet, None);
        assert_eq!(list[0]["ended"], "2026-12-07T00:00:00Z");
        assert!(list[1].get("ended").is_none(), "a live session's question has no ended");
    }

    #[test]
    fn this_sessions_questions_come_first_then_high_priority_then_the_oldest() {
        let form = |id: &str, at: &str, pri: &str| json!({"id": id, "askedAt": at, "priority": pri, "questions": []});
        let fleet = json!({"sessions": [
            {"sessionId": "a", "node": "n", "meta": {"tab": "api", "forms": [form("q_1", "2026-12-07T01:00:00Z", "normal")]}},
            {"sessionId": "b", "node": "n", "meta": {"tab": "web", "forms": [form("q_2", "2026-12-07T02:00:00Z", "high")]}},
            {"sessionId": "me", "node": "m", "meta": {"forms": [form("q_3", "2026-12-07T03:00:00Z", "low")]}},
            {"sessionId": "c", "node": "n", "meta": {"tab": "old", "forms": [form("q_4", "2026-12-06T01:00:00Z", "normal")]}},
            {"sessionId": "d", "node": "n", "meta": {"tab": "idle"}},
        ]});
        let list = pending(&fleet, Some("me"));
        let ids: Vec<&str> = list.iter().map(|q| q["form"]["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["q_3", "q_2", "q_4", "q_1"]);
        assert_eq!(list[0]["mine"], true);
        assert_eq!(list[0]["address"], "me@m", "a session with no tab is named by its ID");
        assert_eq!(list[1]["address"], "web@n");
        assert!(pending(&fleet, None).iter().all(|q| q["mine"] == false));
    }
}
