//! Handoffs (`fleetlayer session handoff`): move a session's work to a new session, usually on another node. This
//! node writes the new session's first prompt (the handoff's ID, the note or where to read it, and how to read the old
//! transcript); the control plane keeps the note, checks the policy, starts the session and links old and new.

use std::hash::{BuildHasher, Hasher};

use fleetlayer_protocol::link::{self as l, HandoffStarted, SessionHandoff, SessionStart, StartSpec};
use fleetlayer_protocol::rpc::RpcError;

use sha2::Digest;

use crate::Node;
use crate::sessions::Session;

/// A note this long or shorter goes into the first prompt as it is; a longer one is read with
/// `fleetlayer session handoff-note`.
const NOTE_INLINE_MAX: usize = 2000;

/// What `node/session_handoff` asks for.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ask {
    /// The session whose work moves: `<tab>@<node>`, a tab here, or the caller itself when absent.
    pub from: Option<String>,
    /// The node the new session starts on.
    pub to: String,
    pub note: Option<String>,
    /// The new session's tab: the old one's when absent.
    pub tab: Option<String>,
    /// Where the new session works: the old one's folder when absent and it's on this node.
    pub cwd: Option<String>,
    pub harness: Option<String>,
    /// More for the new session to do, after reading the handoff.
    pub prompt: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// When the caller hears from the new session (default: once it's done).
    pub notify: Option<fleetlayer_protocol::link::Notify>,
    pub why: Option<String>,
    /// The session manager plugin on `to` that opens the new session's tab. Default: that node's first.
    pub manager: Option<String>,
}

/// Hand `ask.from`'s work to a new session on `ask.to`, for `caller`.
pub async fn start(node: &Node, ask: Ask, caller: Option<&Session>) -> Result<HandoffStarted, RpcError> {
    let (from, local) = match &ask.from {
        None => {
            let c = caller.ok_or_else(|| {
                RpcError::invalid_params("say which session hands off: a shell isn't a session (<tab>@<node>)")
            })?;
            (address(node, c), Some(c.clone()))
        }
        Some(f) => match f.rsplit_once('@') {
            Some((_, n)) if n != node.name => (f.clone(), None),
            Some((name, _)) => {
                let s = crate::deliver::resolve(node, name).await?;
                (address(node, &s), Some(s))
            }
            None => {
                let s = crate::deliver::resolve(node, f).await?;
                (address(node, &s), Some(s))
            }
        },
    };
    let tab = ask.tab.clone().unwrap_or_else(|| from.rsplit_once('@').map(|(t, _)| t).unwrap_or(&from).to_string());
    let cwd = ask.cwd.clone().or_else(|| local.as_ref().and_then(|s| s.cwd.clone())).ok_or_else(|| {
        RpcError::invalid_params(format!("say where the new session works (--cwd): {from} isn't on this node"))
    })?;
    send(node, from, local.as_ref(), tab, cwd, ask, caller, false).await
}

/// Hand `from`'s work to a new session in `tab` and `cwd` on `ask.to`: the control plane keeps the note, starts the
/// session and links the two. With `switch`, the old session (already closed) is replaced in its own tab: the new one
/// gets its tier and its parent (`session switch`).
pub async fn send(
    node: &Node,
    from: String,
    from_session: Option<&Session>,
    tab: String,
    cwd: String,
    ask: Ask,
    caller: Option<&Session>,
    switch: bool,
) -> Result<HandoffStarted, RpcError> {
    let id = new_id();
    // The session handing off, when it's on this node, and the caller's line: by session ID while names are sealed,
    // since the request, its prompt and its audit statement reach the plane (sc-9581).
    let from = match from_session {
        Some(s) => format!("{}@{}", Session::wire_name(node, Some(s)).await?, node.name),
        None => from,
    };
    // One on another node, named by its tab, goes sealed to its node, so the prompt (which the plane reads) can't name
    // it: the new session finds its ID in the handoff (`fleetlayer session handoff-note`).
    let unnamed = from_session.is_none() && crate::sealed_names::sealing(node).await?;
    let text = match from.rsplit_once('@') {
        Some((_, at)) if unnamed => prompt_unnamed(&id, at, ask.note.as_deref(), ask.prompt.as_deref()),
        _ => prompt(&id, &from, ask.note.as_deref(), ask.prompt.as_deref()),
    };
    let sender = crate::start::wire_sender(node, caller).await?;
    let spec = StartSpec {
        tab: Some(tab),
        cwd: Some(cwd),
        harness: ask.harness,
        prompt: Some(crate::deliver::render_message(&sender, &text)),
        resume: None,
        model: ask.model,
        effort: ask.effort,
        notify: ask.notify,
        profile: None,
        manager: ask.manager,
        preset: None,
        surface: None,
        speaker: None,
    };
    let mut req = SessionHandoff {
        id,
        from,
        from_address: None,
        switch,
        note: ask.note,
        start: SessionStart {
            node: ask.to,
            spec,
            caller: Session::caller_on(node, caller).await?,
            caller_session_id: caller.map(|c| c.session_id.clone()),
            justification: ask.why,
            tier: None,
            address: None,
            prompt_sealed: false,
        },
    };
    // With names sealed, the new tab and a session handing off on another node go sealed to their nodes (sc-9581).
    let sealed_tab = crate::sealed_names::seal_start(node, &mut req.start).await?;
    let (from, from_address) = crate::sealed_names::address_of(node, &req.from).await?;
    (req.from, req.from_address) = (from, from_address);
    // Signed into the audit log before it goes, and not sent without a receipt (sc-9601): who hands what to where,
    // and the SHA-256 of the whole start (its prompt carries the note) without putting its words in the log.
    let start = serde_json::to_vec(&req.start).map_err(|e| RpcError::internal(e.to_string()))?;
    let detail = serde_json::json!({
        "from": req.from,
        "to": req.start.node,
        "tab": req.start.spec.tab,
        "cwd": req.start.spec.cwd,
        "caller": req.start.caller,
        "switch": req.switch,
        "start": hex::encode(sha2::Sha256::digest(&start)),
    })
    .to_string();
    crate::audit::record(node, "handoff", &format!("handoff:{}", req.id), &detail).await.map_err(|why| {
        RpcError::refused(format!("{} couldn't record this handoff in the audit log: {why}", node.name))
    })?;
    let peer = node.link.peer().await.ok_or_else(|| {
        RpcError::not_here(format!("{} isn't linked to a control plane now, and handoffs go through it", node.name))
    })?;
    let mut started: HandoffStarted = peer
        .request_within(l::method::SESSION_HANDOFF, &req, crate::start::REMOTE_TIMEOUT)
        .await
        .map_err(|e| maybe_started(e, &req.id))?;
    crate::sealed_names::open_started(node, &req.start.node, sealed_tab.as_deref(), &mut started.started).await;
    Ok(started)
}

/// One handoff, with its note, for `caller` (the session it went to, or one that may read where it came from).
pub async fn get(node: &Node, id: &str, caller: Option<&Session>, why: Option<String>) -> Result<l::Handoff, RpcError> {
    let peer = node
        .link
        .peer()
        .await
        .ok_or_else(|| RpcError::not_here(format!("{} isn't linked to a control plane now", node.name)))?;
    let req = l::HandoffGet {
        id: id.to_string(),
        caller: Session::caller_on(node, caller).await?,
        caller_session_id: caller.map(|c| c.session_id.clone()),
        justification: why,
    };
    peer.request(l::method::HANDOFF_GET, &req).await
}

/// `e` as it is when it says for certain that nothing started; otherwise marked `mayHaveArrived` and told so: the new
/// session may have started, with the handoff kept for it (sc-9944).
fn maybe_started(e: RpcError, id: &str) -> RpcError {
    if e.certainly_not_started() {
        return e;
    }
    let mut data = e.data.unwrap_or_else(|| serde_json::json!({}));
    if let Some(d) = data.as_object_mut() {
        d.insert("mayHaveArrived".into(), true.into());
    }
    RpcError {
        code: e.code,
        message: format!(
            "{}: the new session may have started all the same (handoff {id}). Look for it with fleetlayer sessions \
             before handing off again",
            e.message
        ),
        data: Some(data),
    }
}

fn address(node: &Node, s: &Session) -> String {
    format!("{}@{}", s.name(), node.name)
}

/// `h` and 16 hex digits, from the process's random hasher seed and the time.
fn new_id() -> String {
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    h.write_u128(now.as_nanos());
    h.write_u32(std::process::id());
    format!("h{:016x}", h.finish())
}

/// The new session's first prompt.
pub fn prompt(id: &str, from: &str, note: Option<&str>, more: Option<&str>) -> String {
    body(format!("You're taking over the work of {from} (Fleetlayer handoff {id})."), id, from, note, more)
}

/// The first prompt when the session handing off can't be named in it (a session on `at`, its name sealed): the
/// handoff gives its ID.
fn prompt_unnamed(id: &str, at: &str, note: Option<&str>, more: Option<&str>) -> String {
    let head = format!(
        "You're taking over the work of a session on {at} (Fleetlayer handoff {id}). `fleetlayer session handoff-note \
         {id}` shows its session ID: use it where `<its ID>` stands below."
    );
    body(head, id, &format!("<its ID>@{at}"), note, more)
}

fn body(mut out: String, id: &str, from: &str, note: Option<&str>, more: Option<&str>) -> String {
    match note.map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) if n.len() <= NOTE_INLINE_MAX => {
            out.push_str(&format!(
                "\n\nIts handoff note:\n\n{n}\n\n(Read it again with `fleetlayer session handoff-note {id}`.)"
            ));
        }
        Some(n) => out.push_str(&format!(
            "\n\nRead its handoff note ({} KB) first: `fleetlayer session handoff-note {id}`.",
            n.len().div_ceil(1000)
        )),
        None => {}
    }
    out.push_str(&format!(
        "\n\nTo see where it got to, read its transcript: `fleetlayer transcript {from} --tail 20000000 --types \
         user,assistant` (earlier turns: add `--before <the offset it prints>`)."
    ));
    if let Some(m) = more.map(str::trim).filter(|m| !m.is_empty()) {
        out.push_str(&format!("\n\n{m}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_note_goes_in_the_prompt_and_a_long_one_is_pointed_to() {
        let p = prompt("h0123456789abcdef", "api@laptop", Some("Tests pass; deploy is next."), Some("Then deploy."));
        assert!(p.starts_with("You're taking over the work of api@laptop (Fleetlayer handoff h0123456789abcdef)."));
        assert!(p.contains("Its handoff note:\n\nTests pass; deploy is next."), "{p}");
        assert!(p.contains("fleetlayer transcript api@laptop --tail 20000000 --types user,assistant"), "{p}");
        assert!(p.ends_with("\n\nThen deploy."), "{p}");
        let p = prompt("h0123456789abcdef", "api@laptop", Some(&"x".repeat(5000)), None);
        assert!(p.contains("Read its handoff note (5 KB) first: `fleetlayer session handoff-note h0123456789abcdef`"));
        assert!(!p.contains("xxxx"));
    }

    /// A refusal is passed on as it is; an answer that didn't come says the new session may have started.
    #[test]
    fn a_handoff_that_timed_out_may_have_started() {
        let refused = maybe_started(RpcError::refused("not allowed"), "h0123456789abcdef");
        assert_eq!(refused.message, "not allowed");
        assert!(refused.certainly_not_started());
        let late =
            RpcError::new(fleetlayer_protocol::rpc::code::INTERNAL_ERROR, "session/handoff didn't answer within 170s");
        let late = maybe_started(late, "h0123456789abcdef");
        assert!(late.message.contains("may have started all the same (handoff h0123456789abcdef)"), "{}", late.message);
        assert!(crate::deliver::may_have_arrived(&late));
    }

    #[test]
    fn a_session_whose_name_is_sealed_is_found_through_the_handoff() {
        let p = prompt_unnamed("h0123456789abcdef", "laptop", Some("Tests pass."), None);
        assert!(
            p.starts_with("You're taking over the work of a session on laptop (Fleetlayer handoff h0123456789abcdef).")
        );
        assert!(p.contains("`fleetlayer session handoff-note h0123456789abcdef` shows its session ID"), "{p}");
        assert!(p.contains("fleetlayer transcript <its ID>@laptop --tail"), "{p}");
    }

    #[test]
    fn ids_are_h_and_sixteen_hex_digits_and_differ() {
        let (a, b) = (new_id(), new_id());
        assert_eq!(a.len(), 17);
        assert!(a.starts_with('h') && a[1..].bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }
}
