//! Transcripts read through the dashboard's own node, for the person signed in (sc-10439).
//!
//! The node asks the control plane as `plugin:dashboard@<node>` for that person (`forPerson`, their ID), and the
//! control plane decides it as the person's own `read`, only for a dashboard its policy names in `act_for_people`. A
//! node that seals its transcripts seals each page to this dashboard's node, and only when that machine has the same
//! owner as the session's; the node opens it and hands the text over this plugin's own connection. Nothing is kept:
//! the page goes into the answer and every answer is `Cache-Control: no-store`.
//!
//! A dashboard that isn't set up for it yet (its node.yaml entry has no `transcript.read` grant, or the policy doesn't
//! name it) reads as before, with its delegate token: a node that seals refuses that.

use std::time::Duration;

use fleetlayer_plugin::Peer;
use fleetlayer_protocol::ext;
use fleetlayer_protocol::link::{TRANSCRIPT_TIMELINE, TranscriptChunk};
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};

/// The newest part of a conversation read when no `before` or `after` says otherwise, as the control plane's
/// timeline route reads it.
const TAIL: u64 = 2 << 20;

/// What a read through the node came to.
#[derive(Debug)]
pub enum Got {
    Answer(Value),
    /// The dashboard isn't set up to read through its node: read with the delegate token instead.
    NotSetUp,
    Failed(String),
}

/// Whether a refusal says this dashboard isn't set up to read for people through its node (rather than that this
/// person may not read this session): by its `reason`, never its words.
fn not_set_up(e: &RpcError) -> bool {
    let d = e.data.as_ref();
    let reason = d.and_then(|d| d["reason"].as_str());
    reason == Some("not_set_up")
        || (reason == Some("not_granted") && d.and_then(|d| d["grant"].as_str()) == Some("transcript.read"))
}

fn got(r: Result<Value, RpcError>) -> Got {
    match r {
        Ok(v) => Got::Answer(v),
        Err(e) if not_set_up(&e) => Got::NotSetUp,
        Err(e) => Got::Failed(e.message),
    }
}

/// A page of `to`'s conversation as `GET /v1/sessions/timeline` answers it (`{sessionId, epoch, size, offset, next,
/// items}`), read for `person` (their ID): the newest when neither `before` nor `after` is given.
pub async fn timeline(peer: &Peer, to: &str, before: Option<u64>, after: Option<u64>, person: &str) -> Got {
    let mut p = json!({"to": to, "timeline": true, "forPerson": person});
    match (before, after) {
        (_, Some(a)) => p["offset"] = json!(a),
        (Some(b), None) => {
            p["before"] = json!(b);
            p["tail"] = json!(TAIL);
        }
        (None, None) => p["tail"] = json!(TAIL),
    }
    let r = peer.request_within::<_, TranscriptChunk>(ext::method::TRANSCRIPT_READ, &p, Duration::from_secs(60)).await;
    got(r.and_then(|c| page(&c).map_err(RpcError::internal)))
}

/// A timeline chunk as the control plane's timeline route shapes it.
fn page(c: &TranscriptChunk) -> Result<Value, String> {
    if c.format != TRANSCRIPT_TIMELINE {
        return Err("the node sent the transcript in another format than a timeline".into());
    }
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.decode(&c.data).map_err(|e| e.to_string())?;
    let items: Vec<Value> =
        data.split(|b| *b == b'\n').filter_map(|line| serde_json::from_slice::<Value>(line).ok()).collect();
    Ok(json!({"sessionId": c.session_id, "epoch": c.epoch, "size": c.size, "offset": c.offset, "next": c.next,
        "items": items}))
}

/// Every node's transcripts searched for `person` (their ID), as `POST /v1/search` answers.
pub async fn search(peer: &Peer, q: &str, person: &str) -> Got {
    let p = json!({"text": q, "limit": 50, "forPerson": person});
    got(peer.request_within(ext::method::TRANSCRIPT_SEARCH, &p, Duration::from_secs(60)).await)
}

/// The sealed summaries in `fleet` (a person's `GET /v1/fleet` answer), opened by the dashboard's node where they're
/// sealed to it (sc-10505), in place: only the sessions whose summary is sealed are sent, and each comes back opened, or
/// "Sealed" with `sealedProblem` when the node isn't one of its readers. A dashboard whose node.yaml entry doesn't grant
/// `transcript.read`, a policy that doesn't name it in `act_for_people`, or a node that doesn't answer, leaves them as the control plane sent them ("Sealed").
pub async fn open_summaries(peer: &Peer, fleet: &mut Value, person: &str) {
    let Some(list) = fleet.get_mut("sessions").and_then(Value::as_array_mut) else { return };
    let sealed: Vec<usize> = (0..list.len()).filter(|i| list[*i]["summary"].get("sealed").is_some()).collect();
    if sealed.is_empty() {
        return;
    }
    let sessions: Vec<Value> = sealed
        .iter()
        .map(|i| json!({"node": list[*i]["node"], "sessionId": list[*i]["sessionId"], "summary": list[*i]["summary"]}))
        .collect();
    let p = json!({"fleet": {"sessions": sessions}, "forPerson": person});
    let opened = match got(peer.request_within(ext::method::SUMMARIES_OPEN, &p, Duration::from_secs(20)).await) {
        Got::Answer(v) => v,
        Got::NotSetUp => return,
        Got::Failed(e) => {
            tracing::warn!("the node couldn't open the sealed summaries: {e}");
            return;
        }
    };
    put_back(list, &sealed, &opened);
}

/// Each opened summary back on its session, by its place in the list sent (a node's answer that doesn't line up, the
/// same node and session at each place, changes nothing there).
fn put_back(list: &mut [Value], sealed: &[usize], opened: &Value) {
    let Some(back) = opened["sessions"].as_array() else { return };
    for (i, s) in sealed.iter().zip(back) {
        let at = &mut list[*i];
        if at["node"] == s["node"] && at["sessionId"] == s["sessionId"] && s["summary"].is_object() {
            at["summary"] = s["summary"].clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only the sealed summaries go to the node, and what it opened goes back to the session at the same place.
    #[test]
    fn opened_summaries_go_back_to_their_sessions() {
        let mut list = vec![
            json!({"node": "a", "sessionId": "s1", "summary": {"sentence": "Readable"}}),
            json!({"node": "a", "sessionId": "s2", "summary": {"sentence": "Sealed", "sealed": {"v": 1}}}),
            json!({"node": "b", "sessionId": "s3", "summary": {"sentence": "Sealed", "sealed": {"v": 1}}}),
        ];
        let sealed = vec![1, 2];
        let opened = json!({"sessions": [
            {"node": "a", "sessionId": "s2", "summary": {"sentence": "Fixed the build"}},
            {"node": "x", "sessionId": "s3", "summary": {"sentence": "Not at its place"}},
        ]});
        put_back(&mut list, &sealed, &opened);
        assert_eq!(list[0]["summary"]["sentence"], "Readable");
        assert_eq!(list[1]["summary"]["sentence"], "Fixed the build");
        assert_eq!(list[2]["summary"]["sentence"], "Sealed", "an answer for another place changes nothing");
    }

    #[test]
    fn a_refusal_about_its_setup_falls_back_and_any_other_is_shown() {
        let with = |data: Value| RpcError { data: Some(data), ..RpcError::refused("refused") };
        assert!(not_set_up(&with(json!({"reason": "not_set_up"}))));
        assert!(not_set_up(&with(json!({"reason": "not_granted", "grant": "transcript.read"}))));
        assert!(!not_set_up(&with(json!({"reason": "not_granted", "grant": "access.check"}))));
        assert!(
            !not_set_up(&RpcError::refused("see act_for_people and transcript.read in the docs")),
            "words don't count"
        );
    }

    #[test]
    fn a_timeline_chunk_becomes_the_routes_page() {
        use base64::Engine;
        let data = base64::engine::general_purpose::STANDARD.encode(b"{\"kind\":\"user\",\"text\":\"hi\"}\n");
        let c = TranscriptChunk {
            session_id: "s1".into(),
            format: TRANSCRIPT_TIMELINE.into(),
            size: 9,
            offset: 0,
            next: 9,
            data,
            cut: 0,
            skipped: 0,
            epoch: None,
            sealed: None,
        };
        let v = page(&c).unwrap();
        assert_eq!(v["items"], json!([{"kind": "user", "text": "hi"}]));
        assert_eq!(v["next"], 9);
        let lines = TranscriptChunk { format: "lines".into(), ..c };
        assert!(page(&lines).is_err());
    }
}
