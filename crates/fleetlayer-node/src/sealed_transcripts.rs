//! Sealed transcripts (sc-10323, step 2; docs/envelopes.md): with `transcripts: {sealed: true}` in node.yaml, this
//! node never shows a session's transcript to the control plane. Every page it serves (lines, a timeline, a record, a
//! subagent list, a piece of an image) and every search hit goes back in an envelope sealed to the one reader that
//! asked, for that one request:
//!
//! - **A node** reading or searching for one of its sessions (`fleetlayer transcript`, the MCP `transcript` tool, the
//!   dashboard's own node): that node's key, the one this node anchored for it at the sign-in service (its own key when
//!   it reads itself). A node whose keys aren't anchored here is refused.
//! - **A person** reading through the control plane (the phone and Mac apps): the devices her summaries are sealed to,
//!   her own as she recorded them at the sign-in service, and the plane's admin devices only on the admins' machines.
//!   A read through a share is refused: the person it's shared with has no devices this node can seal to yet.
//!
//! Each request carries a fresh nonce ([`l::TranscriptRange::nonce`], [`l::TranscriptQuery::nonce`]), sealed with the
//! range or the search text it answers, so the plane can't replay an old page, move a page between requests or nodes,
//! or answer a request with a page cut for another. A reader that sends no nonce (an older node or app) is refused
//! with what to update, never served in the clear.
//!
//! The asking node opens the page ([`open_page`], [`open_hits`]) and answers its own caller as before; a sealed page that
//! doesn't open is an error, never shown. Pages from a node that doesn't seal still come in the clear, except from a
//! node that has ever sent this one a sealed page or hit (`sealed-transcripts-seen.json`): a clear one from it is
//! refused.
//!
//! **Only nodes open sealed pages today.** The person routes pass sealed pages on, but no app opens them yet: until one
//! does, a sealing machine's conversations show as sealed in the apps, so turn this on for a machine only once its
//! owner's app opens them. An app that does must check what a node checks here (the sender, the nonce, the range,
//! the session), and believe a node's sign key only as the sign-in service vouches for it, never as the plane lists it.
//!
//! What the plane still sees: who reads which session and when; each request's range in the clear (offsets, tail,
//! kinds and types, a subagent's ID, an image's path and record); each page's format and size; a search's text, and of
//! its hits the session, subagent, offset, tab and score, how many per session, and each envelope's size; and a
//! refusal's words. It no longer names who said a person's message in a sealed timeline (`speaker`), and a parent's
//! notice that its child finished no longer carries the child's last message (the plane can't read it).

use std::sync::atomic::{AtomicBool, Ordering};

use fleetlayer_plane::envelope::{self, Envelope, Letter, Reader};
use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Node;

pub const PAGE: &str = "transcript.page";
pub const HIT: &str = "transcript.hit";

/// The largest sealed page opened: a 1 MiB page (or piece of an image), base64 inside JSON, inside an envelope.
const MAX_SEALED: usize = 8 << 20;

static BY_CONFIG: AtomicBool = AtomicBool::new(false);

/// node.yaml's `transcripts: {sealed: true}`, from this start.
pub fn seal_by_config() {
    BY_CONFIG.store(true, Ordering::Relaxed);
}

/// Whether this node seals its transcripts.
pub fn on() -> bool {
    BY_CONFIG.load(Ordering::Relaxed)
}

/// A fresh nonce for one request.
pub fn nonce() -> Result<String, RpcError> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| RpcError::internal(format!("no randomness for a transcript nonce: {e}")))?;
    Ok(hex::encode(b))
}

/// What's sealed in a page: the answer, and the range it answers (nonce included).
#[derive(Debug, Serialize, Deserialize)]
struct Page {
    range: l::TranscriptRange,
    /// The names the page's session goes by on its node: the reader checks the one it asked for is among them.
    names: Vec<String>,
    chunk: l::TranscriptChunk,
}

/// What's sealed in a hit: the hit, and the text searched for.
#[derive(Debug, Serialize, Deserialize)]
struct Hit {
    text: String,
    hit: l::TranscriptHit,
}

fn subject(node: &str, nonce: &str) -> String {
    format!("{node} {nonce}")
}

/// A nonce is 16 to 128 letters, digits, `-` or `_`: it goes in an envelope's subject.
fn nonce_ok(n: &str) -> bool {
    (16..=128).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Who a sealed answer goes to, worked out before anything is read: None when this node doesn't seal.
pub struct Sealing {
    nonce: String,
    readers: Vec<Reader>,
}

/// The refusal for a reader that sent no nonce: what to update.
fn no_nonce(node: &Node, caller: &str) -> RpcError {
    let who = match caller.strip_prefix("person:") {
        Some(_) => "update the Fleetlayer app to a release that opens sealed transcripts (the dashboard can't open \
                    them through the control plane yet)"
            .to_string(),
        None => {
            let from = caller.rsplit_once('@').map_or(caller, |(_, n)| n);
            format!("update Fleetlayer on {from} to a release that opens sealed transcripts")
        }
    };
    RpcError::refused(format!(
        "{} seals its transcripts to their readers (transcripts: sealed), and this request came without the nonce a \
         sealed page needs: {who}",
        node.name
    ))
}

/// Who asks for a transcript page or a search, as the control plane passed it on.
#[derive(Debug, Clone, Copy)]
pub struct Asker<'a> {
    pub caller: &'a str,
    /// The person it's read for: a person's own read, or a plugin's for them (`plugin:dashboard@<node>`, sc-10439).
    pub reader: Option<&'a l::TranscriptReader>,
    pub shared: bool,
    /// Through a delegate token, which nothing that seals can serve.
    pub delegate: bool,
}

/// Before a transcript read or search for `a` is served: who its answer is sealed to, or None when this node
/// doesn't seal. Refused when it can't be sealed to anyone the caller can be.
pub async fn sealing(node: &Node, a: Asker<'_>, nonce: Option<&str>) -> Result<Option<Sealing>, RpcError> {
    let Asker { caller, reader, shared, delegate } = a;
    no_delegate(on(), &node.name, delegate)?;
    if !on() {
        return Ok(None);
    }
    let Some(nonce) = nonce else { return Err(no_nonce(node, caller)) };
    if !nonce_ok(nonce) {
        return Err(RpcError::invalid_params("a transcript nonce is 16 to 128 letters, digits, - or _"));
    }
    let readers = if caller.starts_with("person:") {
        if shared {
            return Err(RpcError::refused(format!(
                "{} seals its transcripts to its owner's devices, so it can't be read through a share yet",
                node.name
            )));
        }
        // A machine a person owns: her devices alone, whatever the plane says of admins' machines. Otherwise the
        // admins' devices where the plane says the machine is theirs, as for summaries.
        let person_owned = matches!(crate::sealed::own_owner(node).await, Ok(Some(p)) if p.starts_with("p_"));
        let admin_machine = !person_owned && crate::sealed::admin_devices(crate::sealed::fleet(node).await.as_ref());
        let admin = match admin_machine {
            true => crate::seal_devices::readers(node).await,
            false => vec![],
        };
        let readers = person_readers(person_owned, admin, crate::person_devices::readers(node).await);
        if readers.is_empty() {
            return Err(RpcError::refused(format!(
                "{} seals its transcripts to its owner's devices, and none is recorded at the sign-in service yet: \
                 add this device there from the Fleetlayer app",
                node.name
            )));
        }
        readers
    } else {
        let Some((_, from)) = caller.rsplit_once('@') else {
            return Err(RpcError::refused(format!("{} seals its transcripts, and {caller} isn't a node's", node.name)));
        };
        let key = if from == node.name {
            Some(node.pq_public_key.clone())
        } else {
            crate::sealed::anchored(node).await.into_iter().find(|(n, _)| n == from).and_then(|(_, p)| p.pq)
        };
        let key = key.ok_or_else(|| {
            RpcError::refused(format!(
                "{} seals its transcripts to their readers, and {from}'s keys aren't anchored on it: a person must \
                 confirm {from}'s keys at the sign-in service first",
                node.name
            ))
        })?;
        // A plugin reading for a person (the dashboard): sealed to its node only when that machine has this one's
        // owner, so a member's conversations open only on a dashboard of hers.
        if let Some(r) = reader {
            let mine = crate::openbao::owner_of(node, &node.name, OWNER_MAX_AGE).await;
            let theirs = match from == node.name {
                true => mine.clone(),
                false => crate::openbao::owner_of(node, from, OWNER_MAX_AGE).await,
            };
            same_owner_for_person(&node.name, from, &r.person_id, mine, theirs).map_err(|why| {
                node.audit.note("transcript-refused", caller, &why);
                RpcError::refused(why)
            })?;
        }
        vec![Reader::trusted(&key).map_err(RpcError::refused)?]
    };
    Ok(Some(Sealing { nonce: nonce.to_string(), readers }))
}

/// A person's read through a delegate token is refused by a node that seals (`sealing_on`): only the dashboard's own
/// node opens what's sealed for it, and the plane can't. One that doesn't seal serves it as before.
///
/// `delegate` is the plane's word, and this refusal isn't what protects the conversation: a plane that leaves it
/// false makes the read a person's own, sealed to her devices, which the plane can't open either.
fn no_delegate(sealing_on: bool, node: &str, delegate: bool) -> Result<(), RpcError> {
    if sealing_on && delegate {
        return Err(RpcError::refused(format!(
            "{node} seals its transcripts, so the dashboard reads them through its own node, not with a delegate token \
             (docs: the dashboard, reading sealed conversations)"
        )));
    }
    Ok(())
}

/// How old an owner from the sign-in service may be for a person's read through another machine (seconds), as for
/// sealing summaries.
const OWNER_MAX_AGE: i64 = 3600;

/// Whether a plugin on `from` may be sealed a page of `this` for the person `person`: only when both machines' owners
/// are known and the same (a person, a team, the tenant, or nobody's alike), and on a person's machine only for her.
fn same_owner_for_person(
    this: &str,
    from: &str,
    person: &str,
    mine: Result<Option<String>, String>,
    theirs: Result<Option<String>, String>,
) -> Result<(), String> {
    if let Ok(Some(owner)) = &mine
        && owner.starts_with("p_")
        && owner != person
    {
        return Err(format!("{this}'s conversations are sealed to its owner's devices, and are read only for them"));
    }
    match (mine, theirs) {
        (Ok(a), Ok(b)) if a == b => Ok(()),
        (Ok(a), Ok(_)) => Err(format!(
            "{this}'s conversations are sealed to {}, and {from} isn't theirs: they open on a dashboard on one of \
             {this}'s owner's own machines",
            match a.as_deref() {
                Some(o) => format!("{o}'s devices"),
                None => "its owners' devices".into(),
            }
        )),
        (Err(e), _) | (_, Err(e)) => Err(format!(
            "{this} seals its conversations to its owner's machines, and who owns {this} or {from} can't be confirmed \
             at the sign-in service now ({e})"
        )),
    }
}

/// The devices a person's read is sealed to: on a machine a person owns, her own devices only; otherwise the admins'
/// devices (already left empty unless the plane says the machine is the admins') and the owner's, once each.
fn person_readers(person_owned: bool, admin: Vec<Reader>, own: Vec<Reader>) -> Vec<Reader> {
    let mut readers = if person_owned { vec![] } else { admin };
    readers.extend(own);
    let mut seen = std::collections::HashSet::new();
    readers.retain(|r| seen.insert(r.kid().to_string()));
    readers
}

/// A page sealed as [`sealing`] said, with the names its session goes by here (its ID, its tab, its pane's address),
/// so the reader can check it's the session it asked for.
pub async fn seal_page(
    node: &Node,
    s: &Sealing,
    range: &l::TranscriptRange,
    chunk: l::TranscriptChunk,
) -> Result<l::TranscriptChunk, RpcError> {
    let signer = node.audit.envelope_signer().ok_or_else(|| RpcError::refused("this node has no sign key"))?;
    let mut names = vec![chunk.session_id.clone()];
    if let Ok(session) = crate::deliver::resolve(node, &chunk.session_id).await {
        names.extend(session.meta.tab.clone());
        names.push(session.name().into_owned());
        names.extend(session.meta.address.as_ref().map(|a| format!("@{a}")));
        names.dedup();
    }
    seal_page_with(&signer, &node.name, s, range, &names, chunk, jiff::Timestamp::now()).map_err(RpcError::internal)
}

fn letter_seal(
    signer: &dyn envelope::Signer,
    kind: &str,
    subject: &str,
    body: &[u8],
    readers: &[Reader],
    now: jiff::Timestamp,
) -> Result<Value, String> {
    let letter =
        Letter { kind, subject, seq: u64::try_from(now.as_millisecond()).unwrap_or(0), at: now.as_second(), body };
    serde_json::to_value(envelope::seal(signer, &letter, readers)?).map_err(|e| e.to_string())
}

fn seal_page_with(
    signer: &dyn envelope::Signer,
    me: &str,
    s: &Sealing,
    range: &l::TranscriptRange,
    names: &[String],
    chunk: l::TranscriptChunk,
    now: jiff::Timestamp,
) -> Result<l::TranscriptChunk, String> {
    let outside = l::TranscriptChunk {
        session_id: chunk.session_id.clone(),
        format: chunk.format.clone(),
        size: 0,
        offset: 0,
        next: 0,
        data: String::new(),
        cut: 0,
        skipped: 0,
        epoch: None,
        sealed: None,
    };
    let body =
        serde_json::to_vec(&Page { range: range.clone(), names: names.to_vec(), chunk }).map_err(|e| e.to_string())?;
    let sealed = letter_seal(signer, PAGE, &subject(me, &s.nonce), &body, &s.readers, now)?;
    Ok(l::TranscriptChunk { sealed: Some(sealed), ..outside })
}

/// A search's hits sealed as [`sealing`] said, one envelope each.
pub fn seal_hits(node: &Node, s: &Sealing, text: &str, hits: &mut l::TranscriptHits) -> Result<(), RpcError> {
    let signer = node.audit.envelope_signer().ok_or_else(|| RpcError::refused("this node has no sign key"))?;
    seal_hits_with(&signer, &node.name, s, text, hits, jiff::Timestamp::now()).map_err(RpcError::internal)
}

fn seal_hits_with(
    signer: &dyn envelope::Signer,
    me: &str,
    s: &Sealing,
    text: &str,
    hits: &mut l::TranscriptHits,
    now: jiff::Timestamp,
) -> Result<(), String> {
    let subject = subject(me, &s.nonce);
    for h in &mut hits.hits {
        let body = serde_json::to_vec(&Hit { text: text.to_string(), hit: h.clone() }).map_err(|e| e.to_string())?;
        h.sealed = Some(letter_seal(signer, HIT, &subject, &body, &s.readers, now)?);
        h.excerpt = String::new();
        h.kind = None;
        h.timestamp = None;
    }
    Ok(())
}

/// The nodes that have sent this node a sealed page or hit, kept in `sealed-transcripts-seen.json` in its state folder.
/// A page or hit from one of them in the clear is refused from then on, across restarts, so a plane can't pass off its
/// own words as a clear answer from a node that seals. Deleting the file (or a node's line in it) forgets.
static SEEN: std::sync::Mutex<Option<std::collections::HashMap<String, Value>>> = std::sync::Mutex::new(None);

fn seen_path(node: &Node) -> std::path::PathBuf {
    crate::sync::state_dir(node).join("sealed-transcripts-seen.json")
}

fn sealed_before(node: &Node, target: &str) -> bool {
    let mut seen = SEEN.lock().unwrap_or_else(|p| p.into_inner());
    seen.get_or_insert_with(|| crate::sync::read_map(&seen_path(node))).contains_key(target)
}

/// `target` sent a sealed page or hit that opened.
fn remember(node: &Node, target: &str) {
    let mut seen = SEEN.lock().unwrap_or_else(|p| p.into_inner());
    let map = seen.get_or_insert_with(|| crate::sync::read_map(&seen_path(node)));
    if map.contains_key(target) {
        return;
    }
    map.insert(target.to_string(), Value::from(jiff::Timestamp::now().as_millisecond()));
    if let Err(e) = crate::sync::write_map(&seen_path(node), map) {
        tracing::warn!("recording that {target} seals its transcripts: {e}");
    }
}

type Senders = std::collections::HashMap<String, (String, fleetlayer_plane::root::Admin)>;

fn open_one(
    me: &age::pq::Identity,
    senders: &Senders,
    target: &str,
    kind: &str,
    nonce: &str,
    raw: &Value,
) -> Result<zeroize::Zeroizing<Vec<u8>>, String> {
    // The link's own message limit bounds what was parsed; this bounds what's decrypted.
    if raw.to_string().len() > MAX_SEALED {
        return Err("too large".into());
    }
    let env: Envelope = serde_json::from_value(raw.clone()).map_err(|_| "not a sealed envelope".to_string())?;
    match senders.get(&env.from) {
        Some((n, _)) if n == target => {}
        Some((n, _)) => return Err(format!("sealed by {n}, not {target}")),
        None => return Err(format!("not sealed by {target}, or {target}'s keys aren't anchored here")),
    }
    let trusted = |kid: &str| senders.get(kid).map(|(_, a)| a.clone());
    Ok(envelope::open(&env, me, &trusted, (kind, &subject(target, nonce)))?.body)
}

/// A page from `target` opened, if it came sealed: checked as sealed by `target`, for this request (`range`, with
/// its nonce) and for the session asked for by `asked` (its tab, ID or address). One that doesn't open is an error,
/// never shown; so is one in the clear from a node that sealed before.
pub async fn open_page(
    node: &Node,
    target: &str,
    asked: &str,
    range: &l::TranscriptRange,
    chunk: l::TranscriptChunk,
) -> Result<l::TranscriptChunk, RpcError> {
    if chunk.sealed.is_none() {
        if sealed_before(node, target) {
            return Err(RpcError::refused(format!(
                "{target} sealed its transcript pages before, and this one came in the clear: not shown"
            )));
        }
        return Ok(chunk);
    }
    let senders = crate::sealed::senders(node).await;
    let page = open_page_with(&node.pq_identity, &senders, target, asked, range, chunk)
        .map_err(|why| RpcError::refused(format!("{target}'s sealed transcript page doesn't open here: {why}")))?;
    remember(node, target);
    Ok(page)
}

fn open_page_with(
    me: &age::pq::Identity,
    senders: &Senders,
    target: &str,
    asked: &str,
    range: &l::TranscriptRange,
    chunk: l::TranscriptChunk,
) -> Result<l::TranscriptChunk, String> {
    let Some(raw) = &chunk.sealed else { return Ok(chunk) };
    let nonce = range.nonce.as_deref().ok_or("it was asked for without a nonce")?;
    let body = open_one(me, senders, target, PAGE, nonce, raw)?;
    let page: Page = serde_json::from_slice(&body).map_err(|_| "its inside isn't a page".to_string())?;
    if page.range != *range {
        return Err("it answers another request".into());
    }
    if !page.names.iter().any(|n| n == asked) {
        return Err(format!("it's another session's than {asked}'s"));
    }
    if page.chunk.session_id != chunk.session_id || page.chunk.format != chunk.format || page.chunk.sealed.is_some() {
        return Err("it was relabelled on the way".into());
    }
    Ok(page.chunk)
}

/// The hits from `target` opened in place. A sealed one that doesn't open, or that the plane moved, is left out and
/// logged; clear ones are left out too when any came sealed or `target` sealed before.
pub async fn open_hits(node: &Node, target: &str, query: &l::TranscriptQuery, hits: &mut Vec<l::TranscriptHit>) {
    let any_sealed = hits.iter().any(|h| h.sealed.is_some());
    if any_sealed || sealed_before(node, target) {
        let clear = hits.iter().filter(|h| h.sealed.is_none()).count();
        if clear > 0 {
            tracing::warn!(node = %target, clear, "search hits in the clear from a node that seals them: left out");
        }
        hits.retain(|h| h.sealed.is_some());
    }
    if !any_sealed {
        return;
    }
    let senders = crate::sealed::senders(node).await;
    open_hits_with(&node.pq_identity, &senders, &|_| target.to_string(), query, hits);
    if !hits.is_empty() {
        remember(node, target);
    }
}

/// [`open_hits`] for the fleet's search (`link/transcript_search_all`): each hit has its node beside it.
pub async fn open_fleet_hits(node: &Node, query: &l::TranscriptQuery, answer: &mut Value) {
    let Some(list) = answer.get_mut("hits").and_then(Value::as_array_mut) else { return };
    let mut by_node: Vec<(String, Vec<l::TranscriptHit>)> = vec![];
    // In the plane's order, grouped by node; a hit that isn't one is dropped.
    let mut order = vec![];
    for v in list.drain(..) {
        let (Some(target), Ok(h)) =
            (v["node"].as_str().map(str::to_string), serde_json::from_value::<l::TranscriptHit>(v))
        else {
            continue;
        };
        let i = match by_node.iter().position(|(n, _)| *n == target) {
            Some(i) => i,
            None => {
                by_node.push((target, vec![]));
                by_node.len() - 1
            }
        };
        order.push((i, (h.session_id.clone(), h.agent_id.clone(), h.offset)));
        by_node[i].1.push(h);
    }
    for (target, hits) in &mut by_node {
        open_hits(node, target, query, hits).await;
    }
    for (i, key) in order {
        let (target, hits) = &mut by_node[i];
        if let Some(at) = hits.iter().position(|h| (h.session_id.clone(), h.agent_id.clone(), h.offset) == key)
            && let Ok(mut v) = serde_json::to_value(hits.remove(at))
        {
            v["node"] = Value::String(target.clone());
            list.push(v);
        }
    }
}

fn open_hits_with(
    me: &age::pq::Identity,
    senders: &Senders,
    target_of: &dyn Fn(&l::TranscriptHit) -> String,
    query: &l::TranscriptQuery,
    hits: &mut Vec<l::TranscriptHit>,
) {
    let mut shown = std::collections::HashSet::new();
    hits.retain_mut(|h| {
        let Some(raw) = h.sealed.take() else { return true };
        let target = target_of(h);
        let opened = (|| {
            let nonce = query.nonce.as_deref().ok_or("searched without a nonce")?;
            let body = open_one(me, senders, &target, HIT, nonce, &raw)?;
            let inner: Hit = serde_json::from_slice(&body).map_err(|_| "its inside isn't a hit".to_string())?;
            let same = inner.text == query.text
                && inner.hit.session_id == h.session_id
                && inner.hit.agent_id == h.agent_id
                && inner.hit.offset == h.offset
                && inner.hit.sealed.is_none();
            if !same {
                return Err("it was moved on the way".to_string());
            }
            Ok::<_, String>(inner.hit)
        })();
        match opened {
            // The same hit twice: shown once.
            Ok(inner) if !shown.insert((inner.session_id.clone(), inner.agent_id.clone(), inner.offset)) => false,
            Ok(inner) => {
                // The rank is the plane's (it ordered by it); the tab is the node's own, where it gave one.
                let (tab, score) = (inner.tab.clone().or_else(|| h.tab.take()), h.score);
                *h = l::TranscriptHit { tab, score, ..inner };
                true
            }
            Err(why) => {
                tracing::warn!(node = %target, "a sealed search hit that doesn't open here, left out: {why}");
                false
            }
        }
    });
}

#[cfg(test)]
#[path = "sealed_transcripts_tests.rs"]
mod tests;
