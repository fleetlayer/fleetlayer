//! A person's say into a session's input box, and what a say left there (typed, not submitted): finishing it on a
//! retry, sending it first when a newer message comes, sending it as it stands ("Send anyway") or taking it back out
//! (a withdraw). What's left is kept in `says.rs`.

use std::time::Duration;

use fleetlayer_protocol::ext::{self, KeyStep};
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};

use super::*;
use crate::Node;
use crate::sessions::Session;

/// Say `text` (message `id`) in a session, finishing or sending what an earlier say left in its input box first
/// (`says.rs`). Answers the earlier messages that went in first (sent now), or how far it got on a refusal
/// (`data.typed`: `none`, `taken_back`, `left` with the text kept for the next try, or `unknown` when Enter was sent
/// but didn't answer).
///
/// What an earlier say left there is matched by its message's ID, never by its words alone, and counts as still
/// there only while the box holds exactly it: its text letter for letter, or exactly what the box read when it was
/// left (a pill's number only grows, so a paste of the person's own reads differently).
/// - **The same message (a retry):** all of it there, Enter is pressed; only part of it (the first line without the
///   rest), that part is taken out and the message typed again; gone from the box (sent or cleared in the terminal),
///   it's refused as `left_gone` and never typed again; anything else beside it, it's left to the person (`typing`,
///   or `left_unchecked` for a pill Fleetlayer can't tell is ours).
/// - **Another message:** the earlier one goes first, so they arrive in order: all of it there, Enter is pressed on
///   it; part of it, it's typed again in full and sent. With anything else in the box it's refused as
///   `earlier_left`.
pub(super) async fn say_into(
    node: &Node,
    peer: &fleetlayer_plugin::Peer,
    session: &Session,
    text: &str,
    id: Option<&str>,
    while_working: bool,
    deadline: std::time::Instant,
    paths: &[std::path::PathBuf],
) -> Result<Vec<String>, RpcError> {
    let name = session.name();
    let name: &str = &name;
    let sid = &session.session_id;
    let typed = |word: &str, mut e: RpcError| {
        let mut data = e.data.take().filter(Value::is_object).unwrap_or_else(|| json!({}));
        data["typed"] = json!(word);
        e.data = Some(data);
        e
    };
    let refuse = |word: &str, reason: &str, message: String| Err(typed(word, why(reason, busy(message))));
    let gone_message = format!(
        "This message waited in {name}'s input line and isn't there any more (it was sent or cleared there): send it \
         again if it still applies"
    );
    if id.is_some_and(|id| node.says.is_gone(id)) {
        return refuse("none", "left_gone", gone_message);
    }
    let mut adopt: Option<Vec<u32>> = None;
    let mut sent_first = vec![];
    // What an earlier say left: this say goes on only once it's resolved (gone from the box, sent, or taken back to be
    // typed again), or to finish it; its record is never overwritten or dropped while it may still be in the box.
    if let Some(l) = node.says.left(sid) {
        let shown = screen(peer, session.manager_session_id(), true).await.map_err(|e| typed("none", e))?;
        let line = input_line(&shown).filter(|_| !menu_showing(&shown));
        let mine = l.same(id, text);
        let earlier = || {
            refuse(
                "none",
                "earlier_left",
                format!(
                    "An earlier message is waiting in {name}'s input line with other text beside it, and goes first: \
                     send it as it is (Send anyway) or withdraw it to send this one"
                ),
            )
        };
        match line.as_deref() {
            // A prompt or menu hides the box: the text may be behind it. Nothing is touched.
            None if mine => {
                return refuse(
                    "left",
                    "prompt",
                    format!(
                        "This message is in {name}'s input line behind a prompt: it goes once the prompt is answered"
                    ),
                );
            }
            None => return earlier(),
            // Gone from the box: sent or cleared in the terminal. Never typed again.
            Some("") => {
                node.says.resolve(sid, "gone");
                if mine {
                    return refuse("none", "left_gone", gone_message);
                }
            }
            Some(t) if left_exactly(&l, t) => {
                let whole = l.complete || (l.pills.len() == l.images && holds(t, &l.text, &l.pills));
                if mine && whole {
                    adopt = Some(l.pills.clone());
                } else if whole && l.restored {
                    // Claude Code put it back (maybe someone's Esc there): the person decides, never a newer message.
                    return refuse(
                        "none",
                        "earlier_left",
                        format!(
                            "An earlier message of yours is back in {name}'s input line, unanswered: send it as it is \
                             (Send anyway) or clear it to send this one"
                        ),
                    );
                } else if whole {
                    // The earlier message goes first, as it is: Enter, then this one once the box is empty.
                    press_enter(node, peer, session, name).await.map_err(|e| typed("none", why("earlier_left", e)))?;
                    sent_first = node.says.resolve(sid, "sent");
                    box_emptied(peer, session).await;
                } else if l.paths.len() == l.images && take_partial(node, peer, session).await {
                    // Only part of it went in: taken out, and typed again in full (the earlier one first).
                    node.says.clear_left(sid);
                    if !mine {
                        let p = Progress::default();
                        let r = type_in(
                            node,
                            peer,
                            session,
                            &l.text,
                            while_working,
                            deadline,
                            None,
                            &p,
                            Some(l.id.as_deref()),
                            &l.paths,
                        )
                        .await;
                        remember(node, sid, l.id.as_deref(), &l.text, &l.paths, &p, &r);
                        r.map_err(|e| typed("none", why("earlier_left", e)))?;
                        node.says.note_resolved(sid, &l.ids(), "sent");
                        sent_first = l.ids();
                        box_emptied(peer, session).await;
                    }
                } else if mine {
                    return refuse(
                        "left",
                        "left_unchecked",
                        format!(
                            "Only part of this message reached {name}'s input line. Send anyway sends just that \
                             part. Delete drops the message, and Clear empties the line."
                        ),
                    );
                } else {
                    return earlier();
                }
            }
            // Our long text shown as a pill, from before the node kept what the box read: it can't be checked letter
            // for letter, so it's left to the person.
            Some(t) if mine && (l.pills.len() != l.images || backspaces_for(t, &l.text, true, &[]).is_some()) => {
                return refuse(
                    "left",
                    "left_unchecked",
                    format!(
                        "This message is in {name}'s input line as a pasted block, so Fleetlayer can't tell whether \
                         all of it is there. Send anyway sends the block as it is. Delete drops the message, and \
                         Clear empties the line."
                    ),
                );
            }
            // Its text with something else beside it (someone typed there too): left to the person.
            Some(_) if mine => {
                return refuse(
                    "left",
                    "typing",
                    format!(
                        "{name}'s input line holds this message and other text beside it: send it as it is (Send \
                         anyway) or clear it there"
                    ),
                );
            }
            Some(_) => return earlier(),
        }
    }
    let progress = Progress::default();
    if adopt.is_some()
        && let Some(l) = node.says.left(sid)
    {
        progress.set_shown(l.shown.clone(), l.complete);
    }
    let record = if adopt.is_some() { None } else { Some(id) };
    let r =
        type_in(node, peer, session, text, while_working, deadline, adopt.as_deref(), &progress, record, paths).await;
    remember(node, sid, id, text, paths, &progress, &r);
    r.map_err(|e| typed(progress.get().word(), e)).map(|()| sent_first)
}

/// Keep in mind what a say's try left in the box, by how far it got: nothing once it went in or came back out, the
/// text and what the box read while it's still there.
pub(super) fn remember(
    node: &Node,
    sid: &str,
    id: Option<&str>,
    text: &str,
    paths: &[std::path::PathBuf],
    progress: &Progress,
    r: &Result<(), RpcError>,
) {
    let n = paths.len();
    match (r, progress.get()) {
        (Ok(()), _) | (Err(_), Typed::TakenBack) => node.says.clear_left(sid),
        (Err(_), Typed::InBox | Typed::EnterSent) => {
            node.says.set_left(sid, id, text, n, &progress.pills());
            node.says.set_paths(sid, paths);
            let (shown, whole) = progress.shown();
            node.says.set_shown(sid, shown.as_deref(), whole);
        }
        // Nothing typed by this try: whatever was remembered stays as it was.
        (Err(_), Typed::Nothing) => {}
    }
}

/// Whether the box reads `line` exactly as a say left it: its text letter for letter with the pills it read back, or
/// exactly what the box showed when it was left.
pub(super) fn left_exactly(l: &crate::says::Left, line: &str) -> bool {
    (l.pills.len() == l.images && holds(line, &l.text, &l.pills)) || l.shown.as_deref() == Some(line)
}

/// Empty a box that holds exactly what a say left there (part of its message, however Claude Code drew it: typed out,
/// or pills with the rest after them), once no prompt waits (the caller saw no menu). True when the box then reads empty. The caller
/// has checked the box holds nothing else ([`left_exactly`]), so the whole line goes.
pub(super) async fn take_partial(node: &Node, peer: &fleetlayer_plugin::Peer, session: &Session) -> bool {
    if no_prompt_now(node, &session.session_id, &session.name()).await.is_err() {
        return false;
    }
    press_clear(peer, session).await.unwrap_or(false)
}

/// Press Enter in the session, once no prompt waits.
pub(super) async fn press_enter(
    node: &Node,
    peer: &fleetlayer_plugin::Peer,
    session: &Session,
    name: &str,
) -> Result<(), RpcError> {
    no_prompt_now(node, &session.session_id, name).await.map_err(|e| why("prompt", e))?;
    let enter = ext::SessionKeys {
        session_id: session.manager_session_id().to_string(),
        steps: vec![KeyStep::Key("enter".into())],
    };
    peer.request_within::<_, Value>(ext::method::SESSION_KEYS, &enter, Duration::from_secs(10)).await?;
    Ok(())
}

/// Wait up to two seconds for the input box to read empty after an Enter.
pub(super) async fn box_emptied(peer: &fleetlayer_plugin::Peer, session: &Session) {
    for _ in 0..8 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        if let Ok(s) = screen(peer, session.manager_session_id(), true).await
            && input_line(&s).is_some_and(|l| l.is_empty())
        {
            return;
        }
    }
}

/// Press Enter on what message `id`'s say left in the box, for the person who chose to send it as it is ("Send
/// anyway"), however much of it is there: `sent`, `gone` when the box was already empty (sent or cleared there),
/// `nothing` when no say of that message left anything there; with the other messages that were in the box with it.
/// Never while a prompt or menu shows (Enter would answer it).
pub(super) async fn send_left(
    node: &Node,
    peer: &fleetlayer_plugin::Peer,
    session: &Session,
    id: &str,
) -> Result<(&'static str, Vec<String>), RpcError> {
    let name = session.name();
    let name: &str = &name;
    let sid = &session.session_id;
    let Some(l) = node.says.left(sid).filter(|l| l.names(id)) else {
        return Ok((if node.says.is_gone(id) { "gone" } else { "nothing" }, vec![]));
    };
    let with: Vec<String> = l.ids().iter().filter(|i| *i != id).map(|i| device_id(i)).collect();
    if session.meta.blocked_prompt().is_some() {
        return Err(why("prompt", busy(format!("{name} is waiting on a prompt: answer it first"))));
    }
    let shown = screen(peer, session.manager_session_id(), true).await?;
    if menu_showing(&shown) {
        return Err(why("menu", busy(format!("{name} is showing a menu, so Enter wasn't pressed"))));
    }
    let Some(line) = input_line(&shown) else {
        return Err(why("prompt", busy(format!("{name} isn't showing its input line, so Enter wasn't pressed"))));
    };
    if line.is_empty() {
        node.says.resolve(sid, "gone");
        return Ok(("gone", with));
    }
    // Whatever is there goes as it stands, even only part of the message (the person chose it; Nathan, 17 Dec 2026:
    // "send anyway button is supposed to literally JUST press enter").
    press_enter(node, peer, session, name).await?;
    node.says.resolve(sid, "sent");
    Ok(("sent", with))
}

/// Take back what message `id`'s say left in a session's input box, for the person who gave it up. `withdrawn` when
/// it came out or was given up, `gone` when it isn't there any more (sent or cleared in the terminal), `nothing` when no
/// say of that message left anything there. The box is emptied only when it holds exactly what the say left; with
/// anything else there, the message is given up and the box left as it is.
pub(super) async fn withdraw(
    node: &Node,
    peer: &fleetlayer_plugin::Peer,
    session: &Session,
    id: &str,
) -> Result<(&'static str, Vec<String>), RpcError> {
    let sid = &session.session_id;
    let Some(l) = node.says.left(sid).filter(|l| l.names(id)) else {
        return Ok((if node.says.is_gone(id) { "gone" } else { "nothing" }, vec![]));
    };
    // The others in the box with it share its outcome.
    let with: Vec<String> = l.ids().iter().filter(|i| *i != id).map(|i| device_id(i)).collect();
    let resolved = || {
        node.says.clear_left(sid);
        for i in l.ids() {
            node.says.set_gone(&i);
        }
        node.says.set_gone(id);
    };
    let shown = screen(peer, session.manager_session_id(), true).await?;
    let line = input_line(&shown).filter(|_| !menu_showing(&shown));
    if line.as_deref() == Some("") {
        resolved();
        return Ok(("gone", with));
    }
    // The box holds exactly what the say left (however Claude Code drew it): all of it goes.
    if let Some(line) = line.as_deref()
        && left_exactly(&l, line)
        && take_partial(node, peer, session).await
    {
        resolved();
        return Ok(("withdrawn", with));
    }
    // Anything else (other text beside it, a prompt or menu over the box, a line that wouldn't empty): the message is
    // given up all the same, never sent again, and whatever is in the box stays for the person (sc-13270: Delete
    // has to take it off the phone whatever the input line holds).
    tracing::info!(session = %sid, "gave up a message left in the input line without taking it out");
    resolved();
    Ok(("withdrawn", with))
}

/// How long after a say Claude Code putting its text back in the input line is still recognised as that message.
pub(crate) const RESTORED_WITHIN: jiff::SignedDuration = jiff::SignedDuration::from_hours(1);
/// How soon after the node last saw it in the agent's queue a message in the input line counts as put back: Claude
/// Code puts a message back only before it answered, so soon after it left the queue. Later, it's more likely the
/// prompt history (someone's Up in the terminal) bringing back one that was answered.
pub(crate) const PUT_BACK_WITHIN: jiff::SignedDuration = jiff::SignedDuration::from_mins(3);

/// Whether Claude Code's input line, as [`input_line`] reads it, holds exactly `typed` (what a say typed) and nothing
/// else: letter for letter however it wrapped or ran together, or its first line letter for letter followed by the
/// pill of a paste of exactly its other lines (`Not sent[Pasted text #11 +3 lines]`). A pill alone could be anyone's
/// paste, so it never counts here.
pub(crate) fn holds_said(line: &str, typed: &str) -> bool {
    let words = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ");
    if typed.trim().is_empty() {
        return false;
    }
    if squashed(line) == squashed(typed) || words(line) == words(typed) {
        return true;
    }
    typed.split_once('\n').is_some_and(|(first, rest)| {
        !squashed(first).is_empty()
            && squashed(line).starts_with(&squashed(first))
            && pasted_reads_as(line, first, &format!("\n{rest}"))
    })
}

/// Record the text in session `session_id`'s input line as the person's message Claude Code put back there (sc-10445),
/// held as if a say had left it, so the session lists it (`leftSays`) and Send anyway or a retry enters it. Only when
/// nothing else is kept for that box and the line holds exactly what the node typed for a person in the last
/// [`RESTORED_WITHIN`] ([`holds_said`]). The input round (`loose` false) claims only a message the node saw in the
/// agent's queue in the last [`PUT_BACK_WITHIN`], so one recalled from the prompt history after its answer isn't;
/// right after a stop the node pressed on an empty line (`loose`), any of theirs, also as the bare pill a long one
/// becomes. Text typed in the terminal is never claimed. True when it was.
pub(crate) fn claim_restored(node: &Node, session_id: &str, line: &str, loose: bool) -> bool {
    let back = |typed: &str| holds_said(line, typed) || (loose && restored_reads_as(line, typed));
    let queued = (!loose).then_some(PUT_BACK_WITHIN);
    let Some((id, typed)) = node.registry.said_back(session_id, RESTORED_WITHIN, queued, back) else { return false };
    let held = node.says.set_restored(session_id, &id, &typed, line);
    if held {
        tracing::info!(session = %session_id, "a message Claude Code put back in its input line is held for its person");
    }
    held
}
