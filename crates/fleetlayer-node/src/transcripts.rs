//! Transcripts: part of a session's transcript file, read for a caller on this node or another, so a client elsewhere
//! can follow a session's conversation (herdr-fleet copies other machines' Claude Code transcripts for a phone's
//! Conversation view). The session's harness plugin says where its transcript is (`_fleetlayer.dev/harness/transcript`);
//! the node reads the bytes. A caller on another node goes through the control plane, which checks `read` on the
//! session (`link/transcript_read` → `link/transcript_serve`).

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::Duration;

use base64::Engine;
use fleetlayer_protocol::ext;
use fleetlayer_protocol::link::{
    self as l, TRANSCRIPT_CHUNK_MAX, TRANSCRIPT_TAIL_MAX, TranscriptChunk, TranscriptRange,
};
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};

use crate::Node;

/// One of this node's sessions' transcripts, the part `range` names.
pub async fn read_here(node: &Node, name: &str, range: &TranscriptRange) -> Result<TranscriptChunk, RpcError> {
    if let Some(a) = &range.agent_id
        && !agent_id_ok(a)
    {
        return Err(RpcError::invalid_params("an agent ID is hex digits, with dashes in a UUID (Codex's)"));
    }
    if range.subagents == Some(true) {
        return subagents_here(node, name).await;
    }
    if let Some(image) = &range.image {
        return image_here(node, name, range, image).await;
    }
    let (session_id, path, format) = transcript_of(node, name, range).await?;
    read_transcript(node, name, range, session_id, path, format).await
}

/// Where a session's transcript (or one of its subagents') is, as its harness plugin says: `(session ID, path,
/// format)`.
async fn transcript_of(node: &Node, name: &str, range: &TranscriptRange) -> Result<(String, String, String), RpcError> {
    let ask = |id: &str| json!({"sessionId": id, "agentId": range.agent_id});
    let (session_id, v): (String, Value) = match crate::deliver::resolve(node, name).await {
        Ok(session) => {
            let none = || {
                RpcError::refused(format!("{name} on {} has no harness plugin that knows its transcript", node.name))
            };
            let id = session.session_id;
            // Listed only by its session manager (its harness plugin doesn't list it: an older Claude Code with no
            // messaging socket, sc-11938): its transcript is still the harness's to find by its ID.
            let Some(plugin_name) = session.harness_plugin.clone() else {
                // Only by a real ID: never a pane's placeholder (`@<pane>`) asked of every plugin.
                if !is_session_id(&id) {
                    return Err(none());
                }
                let v = ask_harnesses(node, ext::method::HARNESS_TRANSCRIPT, &ask(&id)).await.ok_or_else(none)?;
                return found(id, v);
            };
            let plugin = node.plugin(&plugin_name).ok_or_else(none)?;
            let peer =
                plugin.peer().await.ok_or_else(|| RpcError::refused(format!("plugin {plugin_name} isn't running")))?;
            let v = peer.request_within(ext::method::HARNESS_TRANSCRIPT, &ask(&id), Duration::from_secs(10)).await?;
            (id, v)
        }
        // A session that ended (not listed any more, as a transcript search finds them): its ID, asked of every
        // harness plugin that knows transcripts.
        Err(e) if !is_session_id(name) => return Err(e),
        Err(e) => (name.to_string(), ask_harnesses(node, ext::method::HARNESS_TRANSCRIPT, &ask(name)).await.ok_or(e)?),
    };
    found(session_id, v)
}

/// A harness plugin's answer to where a transcript is: `(session ID, path, format)`.
fn found(session_id: String, v: Value) -> Result<(String, String, String), RpcError> {
    let path = v["path"].as_str().ok_or_else(|| RpcError::internal("the harness plugin named no transcript path"))?;
    Ok((session_id, path.to_string(), v["format"].as_str().unwrap_or("jsonl").to_string()))
}

/// Ask every harness plugin that knows transcripts, in turn, and take the first answer: for a session no harness plugin
/// lists (one that ended, or one only its session manager lists).
async fn ask_harnesses(node: &Node, method: &str, question: &Value) -> Option<Value> {
    for p in &node.plugins {
        if !p.roles().await.harness.is_some_and(|h| h.transcripts) {
            continue;
        }
        let Some(peer) = p.peer().await else { continue };
        if let Ok(v) = peer.request_within::<_, Value>(method, question, Duration::from_secs(10)).await {
            return Some(v);
        }
    }
    None
}

async fn read_transcript(
    node: &Node,
    name: &str,
    range: &TranscriptRange,
    session_id: String,
    path: String,
    format: String,
) -> Result<TranscriptChunk, RpcError> {
    let timeline = range.timeline == Some(true);
    if timeline && !fleetlayer_timeline::reads(&format) {
        return Err(RpcError::refused(format!("{name}'s transcript ({format}) can't be read as a timeline yet")));
    }
    if let Some(k) = range.kinds.iter().flatten().find(|k| !KINDS.contains(&k.as_str())) {
        return Err(RpcError::invalid_params(format!("{k} isn't a kind of timeline item: {}", KINDS.join(", "))));
    }
    let (range2, format2) = (range.clone(), format.clone());
    let says = if timeline { crate::named_says::all(node).await } else { vec![] }; // speakers (sc-10441)
    // Each line is redacted whole before it's cut or turned into items, so neither leaves half a secret behind.
    let scrubber = node.secrets.scrubber();
    let (read, hits, epoch) = tokio::task::spawn_blocking(move || {
        let mut hits = vec![];
        let home = std::env::var("HOME").unwrap_or_default();
        let cx = fleetlayer_timeline::Context { format: &format2, home: &home, subagent: range2.agent_id.is_some() };
        let kinds = range2.kinds.as_ref().filter(|k| !k.is_empty());
        let read = read_range(Path::new(&path), &range2, &mut |at: u64, line: &[u8]| {
            let text = String::from_utf8_lossy(line);
            let (out, h) = scrubber.scrub(&text);
            hits.extend(h);
            if !timeline {
                return out.into_owned().into_bytes();
            }
            timeline_line(cx, kinds, at, &out, line.len() as u64, &says)
        });
        let epoch = timeline.then(|| epoch(Path::new(&path))).flatten();
        (read, hits, epoch)
    })
    .await
    .map_err(|e| RpcError::internal(e.to_string()))?;
    node.secrets.report(&hits, &format!("the transcript of {name} on {}", node.name));
    let read = read.map_err(|e| RpcError::refused(format!("reading {name}'s transcript: {e}")))?;
    let format = if timeline { l::TRANSCRIPT_TIMELINE.to_string() } else { format };
    Ok(TranscriptChunk {
        session_id,
        format,
        size: read.size,
        offset: read.offset,
        next: read.next,
        data: base64::engine::general_purpose::STANDARD.encode(read.data),
        cut: read.cut,
        skipped: read.skipped,
        epoch,
        sealed: None,
    })
}

/// An image one of this node's sessions' transcripts shows: its bytes from `range.offset`, at most
/// [`l::IMAGE_CHUNK_MAX`] a read. Only a path that an assistant message in the record at `image.at` shows on a line
/// of its own, only a plain file (never through a link at the end of the path, never a pipe or a device), only PNG,
/// JPEG, GIF or WebP by its first bytes, and no longer than [`l::IMAGE_MAX`]. Redaction can't read pixels: an image
/// goes out as it is.
async fn image_here(
    node: &Node,
    name: &str,
    range: &TranscriptRange,
    image: &l::ImageAsk,
) -> Result<TranscriptChunk, RpcError> {
    let (session_id, transcript, format) = transcript_of(node, name, range).await?;
    if !fleetlayer_timeline::reads(&format) {
        return Err(RpcError::refused(format!("{name}'s transcript ({format}) can't be read for images yet")));
    }
    let scrubber = node.secrets.scrubber();
    let (image, range) = (image.clone(), range.clone());
    let who = name.to_string();
    let read = tokio::task::spawn_blocking(move || {
        let home = std::env::var("HOME").unwrap_or_default();
        shown_image(Path::new(&transcript), &format, &home, &scrubber, &range, &image, &who)
    })
    .await
    .map_err(|e| RpcError::internal(e.to_string()))?
    // Nothing there to show, whatever the reason: not a refusal of the reader.
    .map_err(|why| RpcError::new(fleetlayer_protocol::rpc::code::NO_SUCH, why))?;
    Ok(TranscriptChunk {
        session_id,
        format: format!("{}{}", l::TRANSCRIPT_IMAGE, read.kind),
        size: read.size,
        offset: read.offset,
        next: read.offset + read.data.len() as u64,
        data: base64::engine::general_purpose::STANDARD.encode(read.data),
        cut: 0,
        skipped: 0,
        epoch: None,
        sealed: None,
    })
}

/// The part of `image` that `range` asks for, when the record at `image.at` of this transcript shows it.
fn shown_image(
    transcript: &Path,
    format: &str,
    home: &str,
    scrubber: &fleetlayer_secrets::scrub::Scrubber,
    range: &TranscriptRange,
    image: &l::ImageAsk,
    who: &str,
) -> Result<ImageRead, String> {
    let cx = fleetlayer_timeline::Context { format, home, subagent: range.agent_id.is_some() };
    // The record, redacted as a reader sees it: the path asked for must be one a reader was shown.
    let one = TranscriptRange { offset: Some(image.at), lines: Some(1), timeline: Some(true), ..Default::default() };
    // As written, too: redaction can turn one path into another, and that one was never shown by the agent.
    let mut written = vec![];
    let record = read_range(transcript, &one, &mut |at: u64, line: &[u8]| {
        let text = String::from_utf8_lossy(line);
        written.extend(timeline_line(cx, None, at, &text, line.len() as u64, &[]));
        let (out, _) = scrubber.scrub(&text);
        timeline_line(cx, None, at, &out, line.len() as u64, &[])
    })
    .map_err(|e| format!("reading {who}'s transcript: {e}"))?;
    if record.offset != image.at || !shows_image(&record.data, &image.path) || !shows_image(&written, &image.path) {
        return Err(format!("no message at {} in {who} shows {}", image.at, image.path));
    }
    tracing::info!(session = %who, path = %image.path, "an image is read by a device");
    read_image(&image.path, home, range.offset.unwrap_or(0), range.max)
}

/// Whether one of these timeline items (one a line) is an assistant's message with a line that shows `path`.
fn shows_image(items: &[u8], path: &str) -> bool {
    items.split(|b| *b == b'\n').filter_map(|l| serde_json::from_slice::<Value>(l).ok()).any(|item| {
        item["kind"] == "assistant" && item["text"].as_str().is_some_and(|t| l::image_lines(t).contains(&path))
    })
}

#[derive(Debug)]
struct ImageRead {
    kind: &'static str,
    size: u64,
    offset: u64,
    data: Vec<u8>,
}

/// Part of the image file at `path` (absolute, or under `~/` of `home`).
fn read_image(path: &str, home: &str, offset: u64, max: Option<u64>) -> Result<ImageRead, String> {
    use std::io::{Read, Seek};
    let full = match path.strip_prefix("~/") {
        Some(rest) if !home.is_empty() => Path::new(home).join(rest),
        _ => std::path::PathBuf::from(path),
    };
    if !full.is_absolute() || full.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err(format!("{path} isn't an absolute path"));
    }
    let gone = |e: std::io::Error| format!("{path} can't be opened: {e}");
    // Looked at before it's opened: opening a device or a pipe can do something by itself. Never through a link put
    // where the file was, and never waiting (a pipe swapped in after the look opens at once and is turned away).
    use std::os::unix::fs::MetadataExt;
    let before = std::fs::symlink_metadata(&full).map_err(gone)?;
    if !before.is_file() {
        return Err(format!("{path} isn't a file"));
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK);
    let mut file = options.open(&full).map_err(gone)?;
    let meta = file.metadata().map_err(gone)?;
    if !meta.is_file() || (meta.dev(), meta.ino()) != (before.dev(), before.ino()) {
        return Err(format!("{path} isn't a file"));
    }
    let size = meta.len();
    if size > l::IMAGE_MAX {
        return Err(format!("{path} is too big to show ({})", human(size)));
    }
    let mut head = [0u8; 16];
    let n = (&mut file).take(16).read(&mut head).map_err(gone)?;
    let kind = l::image_type(&head[..n]).ok_or_else(|| format!("{path} isn't a PNG, JPEG, GIF or WebP image"))?;
    let offset = offset.min(size);
    file.seek(std::io::SeekFrom::Start(offset)).map_err(gone)?;
    let want = max.unwrap_or(l::IMAGE_CHUNK_MAX).clamp(1, l::IMAGE_CHUNK_MAX);
    let mut data = vec![];
    file.take(want.min(size - offset)).read_to_end(&mut data).map_err(gone)?;
    Ok(ImageRead { kind, size, offset, data })
}

/// One of this node's sessions' subagents, one a line, as its harness plugin lists them: none when the plugin doesn't
/// know subagents. What each was asked is redacted like a transcript's lines.
async fn subagents_here(node: &Node, name: &str) -> Result<TranscriptChunk, RpcError> {
    use fleetlayer_protocol::rpc::code;
    // A description long enough to hold what's shown and, whole, the longest secret that could start inside it.
    let words = 200 + node.secrets.scrubber().longest();
    let ask = |id: &str| json!({"sessionId": id, "words": words});
    let (session_id, list): (String, Vec<ext::Subagent>) = match crate::deliver::resolve(node, name).await {
        Ok(session) => {
            let none =
                || RpcError::refused(format!("{name} on {} has no harness plugin that knows its subagents", node.name));
            let id = session.session_id;
            let question = ask(&id);
            // Listed only by its session manager: asked by its ID, as its transcript is (sc-11938).
            let Some(plugin_name) = session.harness_plugin.clone() else {
                if !is_session_id(&id) {
                    return Err(none());
                }
                let v = ask_harnesses(node, ext::method::HARNESS_SUBAGENTS, &question).await.ok_or_else(none)?;
                return subagents_chunk(
                    node,
                    name,
                    id,
                    serde_json::from_value(v["subagents"].clone()).unwrap_or_default(),
                );
            };
            let plugin = node.plugin(&plugin_name).ok_or_else(none)?;
            let peer =
                plugin.peer().await.ok_or_else(|| RpcError::refused(format!("plugin {plugin_name} isn't running")))?;
            let asked =
                peer.request_within::<_, Value>(ext::method::HARNESS_SUBAGENTS, &question, Duration::from_secs(10));
            let list = match asked.await {
                Ok(v) => serde_json::from_value(v["subagents"].clone()).unwrap_or_default(),
                // A harness with no subagents: its plugin doesn't know the question.
                Err(e) if e.code == code::METHOD_NOT_FOUND => vec![],
                Err(e) => return Err(e),
            };
            (id, list)
        }
        // A session that ended, by its ID, as its transcript is read: asked of every harness plugin that knows
        // transcripts, and the first that has any answers.
        Err(e) if !is_session_id(name) => return Err(e),
        Err(_) => {
            let mut list = vec![];
            for p in &node.plugins {
                if !p.roles().await.harness.is_some_and(|h| h.transcripts) {
                    continue;
                }
                let Some(peer) = p.peer().await else { continue };
                let question = ask(name);
                let asked =
                    peer.request_within::<_, Value>(ext::method::HARNESS_SUBAGENTS, &question, Duration::from_secs(10));
                if let Ok(v) = asked.await {
                    list = serde_json::from_value::<Vec<ext::Subagent>>(v["subagents"].clone()).unwrap_or_default();
                    if !list.is_empty() {
                        break;
                    }
                }
            }
            (name.to_string(), list)
        }
    };
    subagents_chunk(node, name, session_id, list)
}

/// A session's subagents, redacted, as a transcript chunk.
fn subagents_chunk(
    node: &Node,
    name: &str,
    session_id: String,
    list: Vec<ext::Subagent>,
) -> Result<TranscriptChunk, RpcError> {
    let scrubber = node.secrets.scrubber();
    let mut hits = vec![];
    let agents = tidy_subagents(list, |text| {
        let (out, h) = scrubber.scrub(text);
        hits.extend(h);
        out.into_owned()
    });
    let mut data = vec![];
    for agent in agents {
        data.extend(serde_json::to_vec(&agent).map_err(|e| RpcError::internal(e.to_string()))?);
        data.push(b'\n');
    }
    node.secrets.report(&hits, &format!("the subagents of {name} on {}", node.name));
    Ok(TranscriptChunk {
        session_id,
        format: l::TRANSCRIPT_SUBAGENTS.to_string(),
        size: 0,
        offset: 0,
        next: 0,
        data: base64::engine::general_purpose::STANDARD.encode(data),
        cut: 0,
        skipped: 0,
        epoch: None,
        sealed: None,
    })
}

/// A subagent's ID as harnesses make them: hex digits (Claude Code's), or a UUID's hex digits and dashes (Codex's child
/// thread). Never anything that could name another folder.
fn agent_id_ok(a: &str) -> bool {
    (1..=64).contains(&a.len()) && a.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') && !a.starts_with('-')
}

/// A plugin's list of subagents as it leaves the node. Each one's words are redacted whole (`scrub`), then made one
/// plain line and cut to a few words: cutting first could leave half a secret that no longer matches. An ID that
/// isn't hex digits (and dashes) or a time that isn't one is dropped, and each ID is listed once.
fn tidy_subagents(list: Vec<ext::Subagent>, mut scrub: impl FnMut(&str) -> String) -> Vec<ext::Subagent> {
    let mut plain = |text: Option<String>| {
        let line: String = fleetlayer_protocol::plain::one_line(&scrub(&text?)).chars().take(200).collect();
        Some(line.trim().to_string()).filter(|l| !l.is_empty())
    };
    let time = |text: Option<String>| text?.parse::<jiff::Timestamp>().ok().map(|t| t.to_string());
    let mut seen = std::collections::HashSet::new();
    let mut out = vec![];
    for mut agent in list.into_iter().take(2000) {
        if !agent_id_ok(&agent.agent_id) || !seen.insert(agent.agent_id.clone()) {
            continue;
        }
        agent.description = plain(agent.description.take());
        agent.kind = plain(agent.kind.take());
        agent.started_at = time(agent.started_at.take());
        agent.updated_at = time(agent.updated_at.take());
        out.push(agent);
    }
    out
}

/// One (redacted) line of a transcript as its timeline items, one a line: only those of `kinds`, when given.
fn timeline_line(
    cx: fleetlayer_timeline::Context<'_>,
    kinds: Option<&Vec<String>>,
    at: u64,
    line: &str,
    len: u64,
    says: &[crate::named_says::Said],
) -> Vec<u8> {
    let items = match serde_json::from_str::<Value>(line) {
        Ok(record) => fleetlayer_timeline::items(cx, &record, at),
        Err(_) if line.trim().is_empty() => vec![],
        Err(_) => vec![fleetlayer_timeline::unreadable(at, len)],
    };
    let write = |items: &[fleetlayer_timeline::Item]| {
        let mut bytes = vec![];
        for item in items.iter().filter(|i| kinds.is_none_or(|k| k.iter().any(|k| k == i.kind.name()))) {
            if serde_json::to_writer(&mut bytes, &crate::named_says::with_speaker(item, says)).is_ok() {
                bytes.push(b'\n');
            }
        }
        bytes
    };
    let bytes = write(&items);
    if bytes.len() > TIMELINE_ITEMS_MAX { write(&[fleetlayer_timeline::unreadable(at, len)]) } else { bytes }
}

/// The longest record read as timeline items, and the most its items take: past either it's one "can't be shown".
const TIMELINE_LINE_MAX: u64 = 8 << 20;
const TIMELINE_ITEMS_MAX: usize = 256 * 1024;

/// The kinds of timeline item a read can ask for.
const KINDS: [&str; 7] = ["user", "peer", "assistant", "thought", "tool", "result", "notice"];

/// Which transcript a file is: a hash of its first line (its first 1024 bytes at most), which never changes while the
/// file only grows. `None` until it has a whole line.
pub(crate) fn epoch(path: &Path) -> Option<String> {
    use sha2::Digest;
    let mut head = vec![0u8; 1024];
    let n = std::fs::File::open(path).ok()?.read(&mut head).ok()?;
    head.truncate(n);
    let line = match head.iter().position(|b| *b == b'\n') {
        Some(i) => &head[..i],
        None if n == 1024 => &head[..],
        None => return None,
    };
    Some(hex::encode(&sha2::Sha256::digest(line)[..8]))
}

/// Whether `name` has a session ID's shape (a UUID): only such a name is passed to the harness plugins for a session
/// this node no longer lists, never a caller's free text.
pub fn is_session_id(name: &str) -> bool {
    let parts: Vec<&str> = name.split('-').collect();
    parts.len() == 5
        && parts.iter().zip([8, 4, 4, 4, 12]).all(|(p, n)| p.len() == n && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// A transcript here or on another node, for a caller on this node (`<name>` for a session, `plugin:<name>`).
pub async fn read(
    node: &Node,
    to: &str,
    range: TranscriptRange,
    caller: String,
    caller_session_id: Option<String>,
    why: Option<String>,
) -> Result<TranscriptChunk, RpcError> {
    // Images are for a person's own device, counted by the control plane: not through an agent's or a plugin's read.
    if range.image.is_some() {
        return Err(RpcError::invalid_params("an image is read by a person's device, not through a transcript read"));
    }
    let (name, target) = crate::deliver::parse_address(to);
    match target {
        None => read_here(node, name, &range).await,
        Some(n) if n == node.name => read_here(node, name, &range).await,
        Some(n) => read_through_plane(node, n, name, range, caller, caller_session_id, why, None).await,
    }
}

/// A transcript read by a plugin for a signed-in person (`person`, their ID; the dashboard, sc-10439): always through
/// the control plane, this node's own sessions too, so it's decided as that person's `read` there and held to them by
/// the session's node. A node that seals seals the page to this node, and it's opened here.
pub async fn read_for_person(
    node: &Node,
    to: &str,
    range: TranscriptRange,
    caller: String,
    person: String,
) -> Result<TranscriptChunk, RpcError> {
    if range.image.is_some() {
        return Err(RpcError::invalid_params("an image is read by a person's device, not through a transcript read"));
    }
    if !person.starts_with("p_") || person.len() > 64 {
        return Err(RpcError::invalid_params("forPerson is a person's ID (p_…)"));
    }
    let (name, target) = crate::deliver::parse_address(to);
    let n = target.unwrap_or(&node.name);
    read_through_plane(node, n, name, range, caller, None, None, Some(person)).await
}

async fn read_through_plane(
    node: &Node,
    n: &str,
    name: &str,
    range: TranscriptRange,
    caller: String,
    caller_session_id: Option<String>,
    why: Option<String>,
    for_person: Option<String>,
) -> Result<TranscriptChunk, RpcError> {
    let peer = node
        .link
        .peer()
        .await
        .ok_or_else(|| RpcError::not_here(format!("{} isn't linked to a control plane now", node.name)))?;
    let (session, address) = crate::sealed_names::name_on(node, n, name).await?;
    // A fresh nonce, so a node that seals its transcripts seals the page to this node for this request alone.
    let range = TranscriptRange { nonce: Some(crate::sealed_transcripts::nonce()?), ..range };
    let req = l::TranscriptRead {
        node: n.into(),
        session,
        range: range.clone(),
        caller,
        caller_session_id,
        justification: why,
        address,
        for_person,
    };
    let chunk: TranscriptChunk = peer.request_within(l::method::TRANSCRIPT_READ, &req, Duration::from_secs(45)).await?;
    crate::sealed_transcripts::open_page(node, n, name, &range, chunk).await
}

/// A line up to this long is read whole (and can keep its JSON shape when cut); a longer one is read past, keeping
/// only its head.
const LINE_MEM_MAX: usize = 64 << 20;
/// How much of a line too long to read whole is kept, to find its type and show its start.
const HEAD_KEEP: usize = 64 * 1024;
/// How much of a cut line's start the marker shows when its JSON can't be kept.
const HEAD_SHOWN: usize = 2048;
/// The most a forward read looks through before it returns, however many lines `types` passes over: `next` says
/// where to carry on.
const SCAN_MAX: u64 = 64 << 20;

/// What [`read_range`] found: whole lines from `offset`, `next` where the following read starts.
#[derive(Debug)]
pub struct Lines {
    pub offset: u64,
    pub data: Vec<u8>,
    pub next: u64,
    pub size: u64,
    pub cut: u64,
    pub skipped: u64,
}

/// Read `range` of the file. Only whole lines come back (up to the last newline), so a follower never gets half a line
/// that's still being written. `clean` sees each line whole, with where it starts in the file (redaction), before it's
/// cut to fit. With `timeline`, what `clean` returns is the line's items (any number of lines, or nothing) and goes
/// out as it is: `types`, `line_max` and cutting don't apply. A forward read
/// (`offset`, or neither) returns the first lines that fit in `max`; a tail returns the newest, starting at the first
/// line that begins inside it (or the last whole line, when none does). A line longer than `line_max`, or than `max`,
/// is cut with a marker, never dropped, and `next` always lands on a line's start in the file.
pub fn read_range(
    path: &Path,
    range: &TranscriptRange,
    clean: &mut dyn FnMut(u64, &[u8]) -> Vec<u8>,
) -> std::io::Result<Lines> {
    let mut f = std::fs::File::open(path)?;
    let size = f.metadata()?.len();
    let max = range.max.unwrap_or(TRANSCRIPT_CHUNK_MAX).clamp(1, TRANSCRIPT_CHUNK_MAX) as usize;
    let cap = match range.line_max {
        Some(n) if n > 0 => (n as usize).min(max),
        _ => max,
    };
    let timeline = range.timeline == Some(true);
    let types = range.types.as_ref().filter(|t| !t.is_empty() && !timeline);
    let end = range.before.unwrap_or(size).min(size);
    // Where the whole lines end: just after the last newline before `end`.
    let stop = last_newline_before(&mut f, end)?.map_or(0, |i| i + 1);
    let tail = match (range.offset, range.tail) {
        (Some(_), _) | (None, None) => None,
        (None, Some(t)) => Some(t.min(TRANSCRIPT_TAIL_MAX)),
    };
    let start = match (range.offset, tail) {
        // A read starts on a line: one from inside a line would be redacted as a fragment, which can leave part of a
        // secret that straddles the offset. From inside one, it starts at the next.
        (Some(o), _) if o > 0 && o < size && !starts_a_line(&mut f, o)? => {
            first_line_start(&mut f, o + 1, stop)?.unwrap_or(stop)
        }
        (Some(o), _) => o.min(size),
        (None, None) => 0,
        (None, Some(t)) => {
            let from = end.saturating_sub(t);
            match first_line_start(&mut f, from, stop)? {
                Some(p) => p,
                // No whole line begins inside the tail: the last whole line, however long.
                None => last_newline_before(&mut f, stop.saturating_sub(1))?.map_or(0, |i| i + 1),
            }
        }
    };
    let mut out = Lines { offset: start, data: vec![], next: start, size, cut: 0, skipped: 0 };
    if start >= stop {
        return Ok(out);
    }
    f.seek(SeekFrom::Start(start))?;
    let mut reader = std::io::BufReader::with_capacity(256 * 1024, f);
    let wanted = |line: &RawLine| types.is_none_or(|t| line.kind().is_some_and(|k| t.contains(&k)));
    let mut pos = start;
    let mut sent = 0u64;
    if tail.is_none() {
        // Forward: the first lines that fit.
        while pos < stop {
            let line = read_line(&mut reader, true)?;
            let next = pos + line.len + 1;
            if !wanted(&line) {
                out.skipped += 1;
            } else {
                let (bytes, was_cut) = line.emit(pos, cap, timeline, clean);
                if out.data.len() + bytes.len() > max && !out.data.is_empty() {
                    break;
                }
                out.data.extend_from_slice(&bytes);
                out.cut += was_cut as u64;
                sent += 1;
            }
            pos = next;
            if pos - start >= SCAN_MAX || range.lines.is_some_and(|n| sent >= n.max(1)) {
                break;
            }
        }
        out.next = pos;
        return Ok(out);
    }
    if timeline {
        // A timeline's tail in one pass: items are far smaller than their lines, so going back for each line (as
        // below) would read the tail many times over. Keep the newest that fit as they come.
        let mut kept: std::collections::VecDeque<(u64, Vec<u8>)> = Default::default();
        let (mut total, mut dropped) = (0usize, false);
        while pos < stop {
            let line = read_line(&mut reader, true)?;
            let (bytes, _) = line.emit(pos, cap, true, clean);
            if !bytes.is_empty() {
                total += bytes.len();
                kept.push_back((pos, bytes));
                while total > max && kept.len() > 1 {
                    total -= kept.pop_front().map_or(0, |(_, b)| b.len());
                    dropped = true;
                }
            }
            pos += line.len + 1;
        }
        out.next = pos;
        // Where the page begins: the oldest record kept when older ones didn't fit, else where the tail began (the
        // records between gave nothing), so the page before this one ends exactly there.
        if dropped && let Some((at, _)) = kept.front() {
            out.offset = *at;
        }
        out.data.reserve(total);
        for (_, bytes) in &kept {
            out.data.extend_from_slice(bytes);
        }
        return Ok(out);
    }
    // A tail: find the lines it holds, then send the newest that fit.
    let mut found: Vec<(u64, u64)> = vec![];
    while pos < stop {
        let line = read_line(&mut reader, types.is_some())?;
        if wanted(&line) {
            found.push((pos, out.skipped));
        } else {
            out.skipped += 1;
        }
        pos += line.len + 1;
    }
    out.next = pos;
    let all_skipped = out.skipped;
    let mut chosen: Vec<Vec<u8>> = vec![];
    let mut total = 0;
    for &(at, skipped_before) in found.iter().rev() {
        reader.seek(SeekFrom::Start(at))?;
        let (bytes, was_cut) = read_line(&mut reader, true)?.emit(at, cap, timeline, clean);
        if total + bytes.len() > max && !chosen.is_empty() {
            break;
        }
        total += bytes.len();
        out.cut += was_cut as u64;
        (out.offset, out.skipped) = (at, all_skipped - skipped_before);
        chosen.push(bytes);
    }
    if chosen.is_empty() {
        out.offset = start;
    }
    out.data.reserve(total);
    for bytes in chosen.iter().rev() {
        out.data.extend_from_slice(bytes);
    }
    Ok(out)
}

/// Whether `at` (after the file's start) is where a line begins: the byte before it is a newline.
fn starts_a_line(f: &mut std::fs::File, at: u64) -> std::io::Result<bool> {
    let mut b = [0u8; 1];
    f.seek(SeekFrom::Start(at - 1))?;
    Ok(f.read(&mut b)? == 1 && b[0] == b'\n')
}

/// The position of the last newline before `end`, looking backwards from it.
fn last_newline_before(f: &mut std::fs::File, end: u64) -> std::io::Result<Option<u64>> {
    let mut hi = end;
    let mut buf = vec![0u8; 64 * 1024];
    while hi > 0 {
        let lo = hi.saturating_sub(buf.len() as u64);
        let n = (hi - lo) as usize;
        f.seek(SeekFrom::Start(lo))?;
        f.read_exact(&mut buf[..n])?;
        if let Some(i) = buf[..n].iter().rposition(|b| *b == b'\n') {
            return Ok(Some(lo + i as u64));
        }
        hi = lo;
    }
    Ok(None)
}

/// Where the first line that begins at or after `from` begins, if it's before `stop`.
fn first_line_start(f: &mut std::fs::File, from: u64, stop: u64) -> std::io::Result<Option<u64>> {
    if from == 0 {
        return Ok((stop > 0).then_some(0));
    }
    // Look from the byte before, so a tail that starts on a line keeps it.
    let mut at = from - 1;
    let mut buf = vec![0u8; 64 * 1024];
    while at < stop {
        f.seek(SeekFrom::Start(at))?;
        let want = buf.len().min((stop - at) as usize);
        let n = f.read(&mut buf[..want])?;
        if n == 0 {
            break;
        }
        if let Some(i) = buf[..n].iter().position(|b| *b == b'\n') {
            let p = at + i as u64 + 1;
            return Ok((p < stop).then_some(p));
        }
        at += n as u64;
    }
    Ok(None)
}

/// One line as read: all of it when it's at most [`LINE_MEM_MAX`], else its first [`HEAD_KEEP`] bytes.
struct RawLine {
    /// Its length in the file, without the newline.
    len: u64,
    bytes: Vec<u8>,
    whole: bool,
}

/// The line the reader is at, which the caller knows ends with a newline; with `keep` false, only its length.
fn read_line(r: &mut impl std::io::BufRead, keep: bool) -> std::io::Result<RawLine> {
    let mut line = RawLine { len: 0, bytes: vec![], whole: keep };
    loop {
        let buf = r.fill_buf()?;
        if buf.is_empty() {
            return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "the transcript got shorter"));
        }
        let (part, done) = match buf.iter().position(|b| *b == b'\n') {
            Some(i) => (&buf[..i], true),
            None => (buf, false),
        };
        let n = part.len();
        if keep && line.whole && line.bytes.len() + n > LINE_MEM_MAX {
            line.whole = false;
            line.bytes.truncate(HEAD_KEEP);
            line.bytes.shrink_to_fit();
        }
        let room = match (keep, line.whole) {
            (false, _) => 0,
            (true, true) => n,
            (true, false) => HEAD_KEEP.saturating_sub(line.bytes.len()).min(n),
        };
        line.bytes.extend_from_slice(&part[..room]);
        line.len += n as u64;
        r.consume(n + done as usize);
        if done {
            return Ok(line);
        }
    }
}

impl RawLine {
    /// Its kind for `types`: the top-level `type`, `tool_result` for a user line carrying tool results, or `user` for
    /// a message that arrived while Claude was working (a `queued_command` attachment: the person's, another
    /// session's or a task's, which Claude Code never writes as a user line).
    fn kind(&self) -> Option<String> {
        if self.whole {
            #[derive(serde::Deserialize)]
            struct Line {
                #[serde(rename = "type")]
                kind: Option<String>,
                message: Option<Message>,
                attachment: Option<Attachment>,
                payload: Option<Value>,
            }
            #[derive(serde::Deserialize)]
            struct Message {
                content: Option<Value>,
            }
            #[derive(serde::Deserialize)]
            struct Attachment {
                #[serde(rename = "type")]
                kind: Option<String>,
            }
            let line: Line = serde_json::from_slice(&self.bytes).ok()?;
            let kind = line.kind?;
            if kind == "response_item" {
                return Some(codex_kind(line.payload.as_ref()));
            }
            if kind == "attachment" && line.attachment.and_then(|a| a.kind).as_deref() == Some("queued_command") {
                return Some("user".into());
            }
            let content = line.message.and_then(|m| m.content);
            let results = content.as_ref().and_then(Value::as_array).is_some_and(|items| {
                items.iter().any(|i| i.get("type").and_then(Value::as_str) == Some("tool_result"))
            });
            Some(if kind == "user" && results { "tool_result".into() } else { kind })
        } else {
            let kind = top_level_type(&self.bytes)?;
            // A Codex line too long to read whole is a tool's output, or else its call.
            if kind == "response_item" {
                let output = self.bytes.windows(9).any(|w| w == b"_output\"");
                return Some(if output { "tool_result" } else { "response_item" }.into());
            }
            if kind == "attachment" && self.bytes.windows(16).any(|w| w == b"\"queued_command\"") {
                return Some("user".into());
            }
            let results = self.bytes.windows(13).any(|w| w == b"\"tool_result\"");
            Some(if kind == "user" && results { "tool_result".into() } else { kind })
        }
    }

    /// The line to send, with its newline, and whether it was cut to fit in `cap`.
    fn emit(
        &self,
        at: u64,
        cap: usize,
        timeline: bool,
        clean: &mut dyn FnMut(u64, &[u8]) -> Vec<u8>,
    ) -> (Vec<u8>, bool) {
        if timeline {
            // A record this long isn't parsed (a hostile one could take many times its size in memory): it says so.
            if self.whole && self.len <= TIMELINE_LINE_MAX {
                return (clean(at, &self.bytes), false);
            }
            let mut b = serde_json::to_vec(&fleetlayer_timeline::unreadable(at, self.len)).unwrap_or_default();
            b.push(b'\n');
            return (b, false);
        }
        let clean_line = clean(at, &self.bytes);
        if self.whole && clean_line.len() < cap {
            let mut b = clean_line;
            b.push(b'\n');
            return (b, false);
        }
        if self.whole
            && let Ok(v) = serde_json::from_slice::<Value>(&clean_line)
            && let Some(mut b) = shrink(v, cap.saturating_sub(1), self.len)
        {
            b.push(b'\n');
            return (b, true);
        }
        let kind = if self.whole {
            serde_json::from_slice::<Value>(&self.bytes).ok().and_then(|v| v["type"].as_str().map(str::to_string))
        } else {
            top_level_type(&self.bytes)
        };
        let mut b = marker(kind, self.len, &clean_line, cap.saturating_sub(1));
        b.push(b'\n');
        (b, true)
    }
}

/// The line's JSON with its longest strings cut short so it serializes to at most `cap` bytes, with the cut key at
/// its root; `None` when it isn't an object or can't be made small enough that way.
fn shrink(mut v: Value, cap: usize, len: u64) -> Option<Vec<u8>> {
    v.as_object()?;
    let room = cap.checked_sub(64)?;
    // First every string to at most the room left, so the search below works on something small.
    cut_strings(&mut v, room);
    let fits = |limit: usize| {
        let mut c = v.clone();
        cut_strings(&mut c, limit);
        let b = serde_json::to_vec(&c).unwrap_or_default();
        (b.len() <= room).then_some(b)
    };
    if let Some(b) = fits(room) {
        return Some(with_cut_key(b, len));
    }
    let (mut lo, mut hi) = (32usize, room);
    let mut best = fits(lo)?;
    while lo + 1 < hi {
        let mid = (lo + hi) / 2;
        match fits(mid) {
            Some(b) => (lo, best) = (mid, b),
            None => hi = mid,
        }
    }
    Some(with_cut_key(best, len))
}

/// Add `"_fleetlayerCut":{"bytes":…}` to the end of a serialized object.
fn with_cut_key(mut b: Vec<u8>, len: u64) -> Vec<u8> {
    let key = format!("\"{}\":{{\"bytes\":{len}}}", l::TRANSCRIPT_CUT_KEY);
    b.pop(); // the closing brace
    if b.len() > 1 {
        b.push(b',');
    }
    b.extend_from_slice(key.as_bytes());
    b.push(b'}');
    b
}

/// Cut every string longer than `limit` bytes to `limit`, ending it with how long it was.
fn cut_strings(v: &mut Value, limit: usize) {
    match v {
        Value::String(s) => {
            // A string cut before keeps the mark with its first length.
            let earlier = s.rfind("…[cut: ").filter(|_| s.ends_with(']'));
            let mark = match earlier {
                Some(i) => s.split_off(i),
                None => format!("…[cut: {}]", human(s.len() as u64)),
            };
            if earlier.is_some() || s.len() > limit + mark.len() {
                let mut at = limit.min(s.len());
                while !s.is_char_boundary(at) {
                    at -= 1;
                }
                s.truncate(at);
                s.push_str(&mark);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|i| cut_strings(i, limit)),
        Value::Object(map) => map.values_mut().for_each(|i| cut_strings(i, limit)),
        _ => {}
    }
}

/// A line that can't keep its JSON shape: its type, its length and its first bytes, in at most `cap` bytes when the
/// type itself fits.
fn marker(kind: Option<String>, len: u64, head: &[u8], cap: usize) -> Vec<u8> {
    let text = String::from_utf8_lossy(head);
    let mut shown = text.len().min(HEAD_SHOWN);
    loop {
        while !text.is_char_boundary(shown) {
            shown -= 1;
        }
        let mut head = text[..shown].to_string();
        if shown < text.len() || (len as usize) > text.len() {
            head.push_str(&format!("…[cut: {}]", human(len)));
        }
        let mut obj = serde_json::Map::new();
        if let Some(k) = &kind {
            obj.insert("type".into(), Value::String(k.clone()));
        }
        obj.insert(l::TRANSCRIPT_CUT_KEY.into(), json!({"bytes": len, "head": head}));
        let b = serde_json::to_vec(&Value::Object(obj)).unwrap_or_default();
        if b.len() <= cap || shown == 0 {
            return b;
        }
        shown /= 2;
    }
}

/// The value of the top-level `"type"` key in the start of a JSON object, if it's there.
/// A Codex rollout's `response_item` as Claude Code's kinds name it, so `types: user,assistant` reads a Codex
/// session's conversation too (sc-12674): a message is its role's (`user`, `assistant`, `developer`), a tool's call is
/// the assistant's, its output is `tool_result`, and anything else (reasoning) stays `response_item`.
fn codex_kind(payload: Option<&Value>) -> String {
    let field = |k: &str| payload.and_then(|p| p.get(k)).and_then(Value::as_str);
    match field("type") {
        Some("message") => field("role").unwrap_or("response_item").to_string(),
        Some(t) if t.ends_with("_call_output") => "tool_result".into(),
        Some(t) if t.ends_with("_call") => "assistant".into(),
        _ => "response_item".into(),
    }
}

fn top_level_type(b: &[u8]) -> Option<String> {
    top_level_str(b, b"type")
}

/// The string value of a top-level key in the start of a JSON object, if it's there.
fn top_level_str(b: &[u8], key: &[u8]) -> Option<String> {
    let (mut depth, mut i) = (0i32, 0usize);
    // The end of the string starting at `i` (its opening quote), past escapes.
    let string_end = |i: usize| {
        let mut j = i + 1;
        while j < b.len() {
            match b[j] {
                b'\\' => j += 2,
                b'"' => return Some(j),
                _ => j += 1,
            }
        }
        None
    };
    while i < b.len() {
        match b[i] {
            b'{' | b'[' => depth += 1,
            b'}' | b']' => depth -= 1,
            b'"' => {
                let e = string_end(i)?;
                if depth == 1 && &b[i + 1..e] == key {
                    let mut j = e + 1;
                    while j < b.len() && b[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if b.get(j) == Some(&b':') {
                        j += 1;
                        while j < b.len() && b[j].is_ascii_whitespace() {
                            j += 1;
                        }
                        if b.get(j) == Some(&b'"') {
                            let ve = string_end(j)?;
                            return serde_json::from_slice::<String>(&b[j..=ve]).ok();
                        }
                    }
                }
                i = e;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// A size for people: `512 bytes`, `820 KB`, `1.4 MB`.
fn human(n: u64) -> String {
    match n {
        0..1000 => format!("{n} bytes"),
        1000..1_000_000 => format!("{} KB", n / 1000),
        1_000_000..1_000_000_000 => format!("{:.1} MB", n as f64 / 1e6),
        _ => format!("{:.1} GB", n as f64 / 1e9),
    }
}

/// A search text sharing this many characters in a row with a delivered secret finds nothing (see
/// `Scrubber::overlaps`).
const SECRET_OVERLAP: usize = 6;
/// How long one node's search may take before it answers with what it found (`partial`): under the 20 seconds a
/// caller such as Quietdeck waits before searching on its own (sc-12752).
const SEARCH_TIME: std::time::Duration = std::time::Duration::from_secs(15);
/// How much text an excerpt shows on each side of the hit.
const EXCERPT_SIDE: usize = 160;
/// How much of a transcript is read at once while searching: lines are never read whole.
const SEARCH_CHUNK: usize = 1 << 20;
/// The most excerpt text one answer carries.
const SEARCH_BYTES: usize = 256 * 1024;
/// How many searches this node runs in a minute, whoever asks (each reads its transcripts).
const SEARCHES_PER_MINUTE: usize = 30;

/// How many searches run on this node at once: one slow scan never holds the others (sc-12752).
const SEARCHES_AT_ONCE: usize = 4;
/// How long a search waits for one of those before it's refused as busy, rather than queueing past its caller's wait.
const SEARCH_WAIT: Duration = Duration::from_secs(5);

/// The searches running here ([`SEARCHES_AT_ONCE`]).
fn search_slots() -> &'static tokio::sync::Semaphore {
    static S: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();
    S.get_or_init(|| tokio::sync::Semaphore::new(SEARCHES_AT_ONCE))
}

/// When the searches of the last minute started, for [`SEARCHES_PER_MINUTE`].
fn search_times() -> &'static std::sync::Mutex<std::collections::VecDeque<std::time::Instant>> {
    static S: std::sync::OnceLock<std::sync::Mutex<std::collections::VecDeque<std::time::Instant>>> =
        std::sync::OnceLock::new();
    S.get_or_init(Default::default)
}

/// Search every transcript the harness plugins here know (their sessions' and their subagents') for `q.text`, newest
/// first, with each excerpt redacted.
/// Every transcript the harness plugins here list.
pub async fn listed_files(node: &Node) -> Vec<ext::TranscriptFile> {
    let mut files: Vec<ext::TranscriptFile> = vec![];
    for p in &node.plugins {
        if !p.roles().await.harness.is_some_and(|h| h.list) {
            continue;
        }
        let Some(peer) = p.peer().await else { continue };
        match peer
            .request_within::<_, Value>(ext::method::HARNESS_TRANSCRIPTS, &json!({}), Duration::from_secs(20))
            .await
        {
            Ok(v) => files.extend(
                serde_json::from_value::<Vec<ext::TranscriptFile>>(v["transcripts"].clone()).unwrap_or_default(),
            ),
            Err(e) => tracing::warn!(plugin = %p.name(), "listing transcripts: {}", e.message),
        }
    }
    files
}

pub async fn search_here(node: &Node, q: &l::TranscriptQuery) -> Result<l::TranscriptHits, RpcError> {
    let text = q.text.trim().to_string();
    if let Some(why) = l::transcript_query_problem(&text) {
        return Err(RpcError::invalid_params(why));
    }
    let started = std::time::Instant::now();
    {
        let mut recent = search_times().lock().expect("search times");
        while recent.front().is_some_and(|t| started.duration_since(*t) >= Duration::from_secs(60)) {
            recent.pop_front();
        }
        if recent.len() >= SEARCHES_PER_MINUTE {
            return Err(RpcError::refused(format!(
                "{} ran {SEARCHES_PER_MINUTE} transcript searches in the last minute: wait a little",
                node.name
            )));
        }
        recent.push_back(started);
    }
    let slot = match tokio::time::timeout(SEARCH_WAIT, search_slots().acquire()).await {
        Ok(Ok(slot)) => slot,
        _ => {
            tracing::warn!("a transcript search was refused: {SEARCHES_AT_ONCE} were running already");
            return Err(RpcError::refused(format!(
                "{} is busy with {SEARCHES_AT_ONCE} other transcript searches: try again",
                node.name
            )));
        }
    };
    // The scan's budget counts from here: listing the transcripts is part of it.
    let deadline = started + SEARCH_TIME;
    let files = listed_files(node).await;
    let scrubber = node.secrets.scrubber();
    // A text that shares a piece of a delivered secret finds nothing, answered just as a search that found nothing:
    // hit or miss would say whether that piece is in the transcripts. Checked off the async workers: it compares
    // every window of the text with every secret.
    let overlaps = {
        let (s, t) = (scrubber.clone(), text.clone());
        tokio::task::spawn_blocking(move || s.overlaps(&t, SECRET_OVERLAP)).await.unwrap_or(true)
    };
    if overlaps {
        tracing::warn!("a transcript search for a piece of a delivered secret was answered with nothing");
        return Ok(l::TranscriptHits { node: node.name.clone(), searched: files.len() as u64, ..Default::default() });
    }
    // The answer goes back through the control plane: with names sealed, hits are named by session ID alone.
    let sealed = crate::sealed_names::on(node);
    let tabs: std::collections::HashMap<String, String> = node
        .registry
        .all()
        .await
        .into_iter()
        .filter(|_| !sealed)
        .filter_map(|s| Some((s.session_id.clone(), s.tab()?.to_string())))
        .collect();
    let limit = q.limit.unwrap_or(50).clamp(1, l::TRANSCRIPT_SEARCH_MAX) as usize;
    let per = q.per_session.unwrap_or(3).clamp(1, 100) as usize;
    // The index once it has caught up: ranked, at once. Until then (or if it fails), the scan below.
    if node.transcript_index.ready() {
        let (ix_text, ix_scrubber, index) = (text.clone(), scrubber.clone(), node.transcript_index.clone());
        let answer = tokio::task::spawn_blocking(move || {
            let scrub = |t: &str| crate::index::without_blobs(&ix_scrubber.scrub(t).0).into_owned();
            index.search(&ix_text, limit, per, &scrub)
        })
        .await;
        match answer {
            Ok(Ok(found)) => {
                let mut hits = crate::index::hits(found);
                for h in &mut hits {
                    h.tab = tabs.get(&h.session_id).cloned();
                }
                drop(slot);
                tracing::info!(
                    took_ms = started.elapsed().as_millis() as u64,
                    hits = hits.len(),
                    "transcript search (index)"
                );
                return Ok(l::TranscriptHits {
                    node: node.name.clone(),
                    hits,
                    searched: files.len() as u64,
                    ..Default::default()
                });
            }
            Ok(Err(e)) => tracing::warn!("the transcript index couldn't answer a search ({e}): scanning instead"),
            Err(e) => tracing::warn!("the transcript index's search stopped ({e}): scanning instead"),
        }
    }
    let indexing = !node.transcript_index.ready();
    let (mut found, hits) = tokio::task::spawn_blocking(move || {
        let mut hits = vec![];
        let found = search_files(files, &text, limit, per, deadline, &mut |window: &str| {
            let (out, h) = scrubber.scrub(window);
            hits.extend(h);
            out.into_owned()
        });
        (found, hits)
    })
    .await
    .map_err(|e| RpcError::internal(e.to_string()))?;
    drop(slot);
    tracing::info!(
        took_ms = started.elapsed().as_millis() as u64,
        hits = found.hits.len(),
        partial = found.partial,
        indexing,
        "transcript search (scan)"
    );
    node.secrets.report(&hits, &format!("a transcript search on {}", node.name));
    for h in &mut found.hits {
        h.tab = tabs.get(&h.session_id).cloned();
    }
    found.node = node.name.clone();
    found.indexing = indexing;
    Ok(found)
}

/// A search here or on another node, for a caller on this node.
pub async fn search(
    node: &Node,
    on: Option<&str>,
    query: l::TranscriptQuery,
    caller: String,
) -> Result<l::TranscriptHits, RpcError> {
    match on {
        None => search_here(node, &query).await,
        Some(n) if n == node.name => search_here(node, &query).await,
        Some(n) => {
            let peer = node
                .link
                .peer()
                .await
                .ok_or_else(|| RpcError::not_here(format!("{} isn't linked to a control plane now", node.name)))?;
            let query = l::TranscriptQuery { nonce: Some(crate::sealed_transcripts::nonce()?), ..query };
            let req = l::TranscriptSearch { node: n.into(), query: query.clone(), caller };
            let mut found: l::TranscriptHits =
                peer.request_within(l::method::TRANSCRIPT_SEARCH, &req, Duration::from_secs(45)).await?;
            crate::sealed_transcripts::open_hits(node, n, &query, &mut found.hits).await;
            Ok(found)
        }
    }
}

/// Every node's transcripts searched at once for a caller on this node, through the control plane: one search, the
/// hits it may read merged best first, the nodes that couldn't answer named.
pub async fn search_all(node: &Node, query: l::TranscriptQuery, caller: String) -> Result<Value, RpcError> {
    search_all_for(node, query, caller, None).await
}

/// [`search_all`], for a signed-in person when `for_person` names them (a plugin's search, sc-10439).
pub async fn search_all_for(
    node: &Node,
    query: l::TranscriptQuery,
    caller: String,
    for_person: Option<String>,
) -> Result<Value, RpcError> {
    if for_person.as_deref().is_some_and(|p| !p.starts_with("p_") || p.len() > 64) {
        return Err(RpcError::invalid_params("forPerson is a person's ID (p_…)"));
    }
    let peer = node
        .link
        .peer()
        .await
        .ok_or_else(|| RpcError::not_here(format!("{} isn't linked to a control plane now", node.name)))?;
    let query = l::TranscriptQuery { nonce: Some(crate::sealed_transcripts::nonce()?), ..query };
    let req = l::TranscriptSearchAll { query: query.clone(), caller, for_person };
    let mut found: Value = peer.request_within(l::method::TRANSCRIPT_SEARCH_ALL, &req, Duration::from_secs(50)).await?;
    crate::sealed_transcripts::open_fleet_hits(node, &query, &mut found).await;
    Ok(found)
}

/// Look through `files`, newest first, for `text` whatever its case: at most one hit a line, `per` in one file and
/// `limit` in all, until `deadline` or [`SEARCH_BYTES`] of excerpts. `clean` redacts the text around a hit before the
/// excerpt is cut from it.
pub fn search_files(
    files: Vec<ext::TranscriptFile>,
    text: &str,
    limit: usize,
    per: usize,
    deadline: std::time::Instant,
    clean: &mut dyn FnMut(&str) -> String,
) -> l::TranscriptHits {
    search_files_in(files, text, limit, per, deadline, SEARCH_CHUNK, clean)
}

fn search_files_in(
    mut files: Vec<ext::TranscriptFile>,
    text: &str,
    limit: usize,
    per: usize,
    deadline: std::time::Instant,
    chunk: usize,
    clean: &mut dyn FnMut(&str) -> String,
) -> l::TranscriptHits {
    let mut out = l::TranscriptHits::default();
    let Ok(finder) = aho_corasick::AhoCorasick::builder().ascii_case_insensitive(true).build([text]) else {
        return out;
    };
    let modified = |f: &ext::TranscriptFile| std::fs::metadata(&f.path).and_then(|m| m.modified()).ok();
    let mut dated: Vec<_> = files.drain(..).map(|f| (modified(&f), f)).collect();
    dated.sort_by_key(|a| std::cmp::Reverse(a.0));
    let total = dated.len();
    let mut bytes = 0usize;
    for (i, (_, f)) in dated.into_iter().enumerate() {
        if out.hits.len() >= limit || bytes >= SEARCH_BYTES || std::time::Instant::now() >= deadline {
            out.partial = i < total;
            break;
        }
        out.searched += 1;
        let Ok(found) = search_file(&f, &finder, text.len(), per.min(limit - out.hits.len()), deadline, chunk) else {
            continue;
        };
        if found.1 {
            out.partial = true;
        }
        for (offset, at) in found.0 {
            let Some(hit) = hit_at(&f, offset, at, text.len(), &finder, clean) else { continue };
            bytes += hit.excerpt.len();
            out.hits.push(hit);
            if bytes >= SEARCH_BYTES {
                out.partial = true;
                break;
            }
        }
    }
    out
}

/// One file read `chunk` bytes at a time: each hit as (where its line starts, where the text starts), at most one a
/// line and `per` in all, and whether the deadline stopped it.
fn search_file(
    f: &ext::TranscriptFile,
    finder: &aho_corasick::AhoCorasick,
    len: usize,
    per: usize,
    deadline: std::time::Instant,
    chunk: usize,
) -> std::io::Result<(Vec<(u64, u64)>, bool)> {
    let mut file = std::fs::File::open(&f.path)?;
    let carry_max = len.saturating_sub(1);
    let mut buf: Vec<u8> = Vec::with_capacity(chunk + carry_max);
    // `buf` starts this far into the file; the line being read started at `line`; after a hit, the rest of its line is
    // passed over.
    let (mut base, mut line, mut skipping) = (0u64, 0u64, false);
    let mut hits = vec![];
    let mut piece = vec![0u8; chunk];
    loop {
        if std::time::Instant::now() >= deadline {
            return Ok((hits, true));
        }
        let n = file.read(&mut piece)?;
        if n == 0 {
            return Ok((hits, false));
        }
        let carried = buf.len();
        buf.extend_from_slice(&piece[..n]);
        // The new hits (one may begin in the carried bytes) and the new newlines, in order. A hit has no newline in
        // it, so one that began in the carried bytes is on the line the last piece ended in.
        let mut events: Vec<(usize, bool)> = finder
            .find_iter(&buf[..])
            .filter(|m| m.end() > carried)
            .map(|m| (m.start(), true))
            .chain(buf[carried..].iter().enumerate().filter(|(_, b)| **b == b'\n').map(|(i, _)| (carried + i, false)))
            .collect();
        events.sort_unstable();
        for (pos, is_hit) in events {
            if !is_hit {
                line = base + pos as u64 + 1;
                skipping = false;
            } else if !skipping {
                hits.push((line, base + pos as u64));
                skipping = true;
                if hits.len() >= per {
                    return Ok((hits, false));
                }
            }
        }
        // Keep the last few bytes, so a text across two pieces is found.
        let keep = carry_max.min(buf.len());
        base += (buf.len() - keep) as u64;
        buf.drain(..buf.len() - keep);
    }
}

/// The hit at `at` (its line starting at `line`): the line's type and time from its start, and an excerpt cut from a
/// window around it, redacted first.
fn hit_at(
    f: &ext::TranscriptFile,
    line: u64,
    at: u64,
    len: usize,
    finder: &aho_corasick::AhoCorasick,
    clean: &mut dyn FnMut(&str) -> String,
) -> Option<l::TranscriptHit> {
    const WIDE: u64 = 8192;
    let mut file = std::fs::File::open(&f.path).ok()?;
    let read_at = |file: &mut std::fs::File, from: u64, n: usize| -> Option<Vec<u8>> {
        file.seek(SeekFrom::Start(from)).ok()?;
        let mut b = Vec::with_capacity(n);
        file.take(n as u64).read_to_end(&mut b).ok()?;
        Some(b)
    };
    let head = read_at(&mut file, line, HEAD_KEEP)?;
    let head = &head[..head.iter().position(|b| *b == b'\n').unwrap_or(head.len())];
    let lo = at.saturating_sub(WIDE).max(line);
    let mut window = read_at(&mut file, lo, (at - lo + len as u64 + WIDE) as usize)?;
    // Only this line: up to its newline after the hit.
    let hit_in = (at - lo) as usize;
    if let Some(i) = window[hit_in..].iter().position(|b| *b == b'\n') {
        window.truncate(hit_in + i);
    }
    Some(l::TranscriptHit {
        session_id: f.session_id.clone(),
        agent_id: f.agent_id.clone(),
        tab: None,
        offset: line,
        kind: top_level_type(head),
        timestamp: top_level_str(head, b"timestamp"),
        excerpt: excerpt(&window, hit_in, lo > line, finder, clean)?,
        score: None,
        sealed: None,
    })
}

/// The text around a hit in `window`: all of it redacted first, then cut to [`EXCERPT_SIDE`] on each side of the text
/// found again in it (not found: the text itself was redacted, and the window's middle is shown). None when the text
/// was found only inside encoded data (a base64 picture, a hex dump), which is left out of excerpts: not a real hit.
fn excerpt(
    window: &[u8],
    start: usize,
    more_before: bool,
    finder: &aho_corasick::AhoCorasick,
    clean: &mut dyn FnMut(&str) -> String,
) -> Option<String> {
    let cleaned = clean(&String::from_utf8_lossy(window));
    let text = crate::index::without_blobs(&cleaned);
    let near = start.min(text.len());
    if finder.find(text.as_bytes()).is_none() && finder.find(cleaned.as_bytes()).is_some() {
        return None;
    }
    let (s, e) = match finder.find_iter(text.as_bytes()).min_by_key(|m| m.start().abs_diff(near)) {
        Some(m) => (m.start(), m.end()),
        None => (near, near),
    };
    let mut a = s.saturating_sub(EXCERPT_SIDE);
    while !text.is_char_boundary(a) {
        a -= 1;
    }
    let mut b = (e + EXCERPT_SIDE).min(text.len());
    while !text.is_char_boundary(b) {
        b += 1;
    }
    let mut out = String::new();
    if a > 0 || more_before {
        out.push('…');
    }
    out.push_str(&text[a..b].replace("\\n", " "));
    if b < text.len() {
        out.push('…');
    }
    Some(out)
}

#[cfg(test)]
#[path = "transcripts_tests.rs"]
mod tests;
