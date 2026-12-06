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
            let plugin_name = session.harness_plugin.clone().ok_or_else(none)?;
            let plugin = node.plugin(&plugin_name).ok_or_else(none)?;
            let peer =
                plugin.peer().await.ok_or_else(|| RpcError::refused(format!("plugin {plugin_name} isn't running")))?;
            let id = session.session_id;
            let v = peer.request_within(ext::method::HARNESS_TRANSCRIPT, &ask(&id), Duration::from_secs(10)).await?;
            (id, v)
        }
        // A session that ended (not listed any more, as a transcript search finds them): its ID, asked of every
        // harness plugin that knows transcripts.
        Err(e) if !is_session_id(name) => return Err(e),
        Err(e) => {
            let mut found = None;
            for p in &node.plugins {
                if !p.roles().await.harness.is_some_and(|h| h.transcripts) {
                    continue;
                }
                let Some(peer) = p.peer().await else { continue };
                if let Ok(v) = peer
                    .request_within::<_, Value>(ext::method::HARNESS_TRANSCRIPT, &ask(name), Duration::from_secs(10))
                    .await
                {
                    found = Some(v);
                    break;
                }
            }
            (name.to_string(), found.ok_or(e)?)
        }
    };
    let path = v["path"].as_str().ok_or_else(|| RpcError::internal("the harness plugin named no transcript path"))?;
    Ok((session_id, path.to_string(), v["format"].as_str().unwrap_or("jsonl").to_string()))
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
            let plugin_name = session.harness_plugin.clone().ok_or_else(none)?;
            let plugin = node.plugin(&plugin_name).ok_or_else(none)?;
            let peer =
                plugin.peer().await.ok_or_else(|| RpcError::refused(format!("plugin {plugin_name} isn't running")))?;
            let id = session.session_id;
            let question = ask(&id);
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
/// How long one node's search may take before it answers with what it found (`partial`).
const SEARCH_TIME: std::time::Duration = std::time::Duration::from_secs(25);
/// How much text an excerpt shows on each side of the hit.
const EXCERPT_SIDE: usize = 160;
/// How much of a transcript is read at once while searching: lines are never read whole.
const SEARCH_CHUNK: usize = 1 << 20;
/// The most excerpt text one answer carries.
const SEARCH_BYTES: usize = 256 * 1024;
/// How many searches this node runs in a minute, whoever asks (each reads its transcripts).
const SEARCHES_PER_MINUTE: usize = 30;

/// One search at a time on this node, and at most [`SEARCHES_PER_MINUTE`].
fn search_slot() -> &'static tokio::sync::Mutex<std::collections::VecDeque<std::time::Instant>> {
    static S: std::sync::OnceLock<tokio::sync::Mutex<std::collections::VecDeque<std::time::Instant>>> =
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
    let mut recent = tokio::time::timeout(Duration::from_secs(30), search_slot().lock())
        .await
        .map_err(|_| RpcError::refused(format!("{} is busy with another transcript search: try again", node.name)))?;
    let now = std::time::Instant::now();
    while recent.front().is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(60)) {
        recent.pop_front();
    }
    if recent.len() >= SEARCHES_PER_MINUTE {
        return Err(RpcError::refused(format!(
            "{} ran {SEARCHES_PER_MINUTE} transcript searches in the last minute: wait a little",
            node.name
        )));
    }
    recent.push_back(now);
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
                drop(recent);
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
    let deadline = std::time::Instant::now() + SEARCH_TIME;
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
    drop(recent);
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
mod tests {
    use super::*;

    /// The lines the phone app's own parser is tested with: both sides draw and serve the same images.
    #[test]
    fn an_image_line_is_only_the_image_with_an_absolute_path() {
        let cases: Vec<Value> =
            serde_json::from_str(include_str!("../../../apps/mobile/core/Tests/FleetlayerCoreTests/image-lines.json"))
                .unwrap();
        assert!(cases.len() > 10);
        for case in cases {
            let text = case["text"].as_str().unwrap();
            let paths: Vec<&str> = case["paths"].as_array().unwrap().iter().map(|p| p.as_str().unwrap()).collect();
            assert_eq!(l::image_lines(text), paths, "{text:?}");
        }
        assert_eq!(l::image_type(b"\x89PNG\r\n\x1a\n\0\0"), Some("png"));
        assert_eq!(l::image_type(b"\xff\xd8\xff\xe0"), Some("jpeg"));
        assert_eq!(l::image_type(b"GIF89a.."), Some("gif"));
        assert_eq!(l::image_type(b"RIFF\x10\0\0\0WEBPVP8 "), Some("webp"));
        assert_eq!(l::image_type(b"<svg xmlns"), None);
        assert_eq!(l::image_type(b"RIFF\x10\0\0\0WAVE"), None);
        assert_eq!(l::image_type(b""), None);
    }

    /// Through the transcript: a subagent's own conversation shows its images, a record is found only at its start,
    /// the person's own line shows nothing, and a path that redaction changed is refused both ways.
    #[test]
    fn an_image_is_found_through_the_record_that_shows_it() {
        let dir = tempfile::tempdir().unwrap();
        let png: Vec<u8> = [&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A][..], &[7u8; 100]].concat();
        let secret = "tok_9f8e7d6c5b4a";
        std::fs::create_dir(dir.path().join(secret)).unwrap();
        let (plain, hidden) = (dir.path().join("shot.png"), dir.path().join(secret).join("shot.png"));
        std::fs::write(&plain, &png).unwrap();
        std::fs::write(&hidden, &png).unwrap();
        let (plain, hidden) = (plain.to_str().unwrap(), hidden.to_str().unwrap());
        let record = |kind: &str, text: &str| {
            format!(
                "{}\n",
                json!({"type": kind, "message": {"role": kind, "content": [{"type": "text", "text": text}]}})
            )
        };
        let first = record("user", &format!("![mine]({plain})"));
        let second = record("assistant", &format!("![shot]({plain})\n![inside]({hidden})"));
        let transcript = dir.path().join("agent-a1.jsonl");
        std::fs::write(&transcript, format!("{first}{second}")).unwrap();
        let s = fleetlayer_secrets::Secret { reference: "op://v/i/f".into(), value: secret.into() };
        let scrubber = fleetlayer_secrets::scrub::Scrubber::new(std::slice::from_ref(&s));
        let at = first.len() as u64;
        let ask = |agent: Option<&str>, at: u64, path: &str| {
            let range = TranscriptRange { agent_id: agent.map(str::to_string), ..Default::default() };
            let image = l::ImageAsk { at, path: path.into() };
            shown_image(&transcript, "claude-jsonl", "", &scrubber, &range, &image, "api").map(|r| r.data)
        };
        // The session's own conversation and a subagent's (read with its agentId) both show theirs.
        assert_eq!(ask(None, at, plain).unwrap(), png);
        assert_eq!(ask(Some("a1"), at, plain).unwrap(), png);
        // Only at the record's start, and never the person's own line.
        assert!(ask(None, at + 1, plain).is_err());
        assert!(ask(None, 0, plain).is_err());
        // The path with a secret in it: a reader was shown another path, so neither is served.
        let (shown, _) = scrubber.scrub(hidden);
        assert_ne!(shown, hidden);
        assert!(ask(None, at, hidden).unwrap_err().contains("no message"));
        assert!(ask(None, at, &shown).unwrap_err().contains("no message"));
    }

    #[test]
    fn an_image_is_read_only_when_a_message_shows_it_and_only_as_an_image() {
        let dir = tempfile::tempdir().unwrap();
        let png: Vec<u8> = [&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A][..], &[7u8; 5000]].concat();
        let shot = dir.path().join("shot one.png");
        std::fs::write(&shot, &png).unwrap();
        let path = shot.to_str().unwrap();
        // Only an assistant's line that is the image and nothing else.
        let items =
            |kind: &str, text: &str| format!("{}\n", json!({"id": "10.0", "kind": kind, "text": text})).into_bytes();
        assert!(shows_image(&items("assistant", &format!("Here it is:\n\n![the page]({path})\n\nDone.")), path));
        assert!(!shows_image(&items("assistant", &format!("see ![the page]({path}) there")), path));
        assert!(!shows_image(&items("assistant", &format!("the file is {path}")), path));
        assert!(!shows_image(&items("user", &format!("![x]({path})")), path));
        assert!(!shows_image(&items("result", &format!("![x]({path})")), path));
        assert!(!shows_image(&items("assistant", &format!("![x]({path})")), "/etc/passwd"));
        // Read in pieces.
        let first = read_image(path, "", 0, Some(4096)).unwrap();
        assert_eq!((first.kind, first.size, first.offset, first.data.len()), ("png", 5008, 0, 4096));
        let rest = read_image(path, "", 4096, None).unwrap();
        assert_eq!([first.data, rest.data].concat(), png);
        assert!(read_image(path, "", 9999, None).unwrap().data.is_empty());
        // Under the session's user's home.
        let home = dir.path().to_str().unwrap();
        assert_eq!(read_image("~/shot one.png", home, 0, None).unwrap().size, 5008);
        // Not an image by its bytes, whatever its name; never SVG.
        std::fs::write(dir.path().join("notes.png"), "token = abc").unwrap();
        assert!(
            read_image(dir.path().join("notes.png").to_str().unwrap(), "", 0, None)
                .unwrap_err()
                .contains("isn't a PNG")
        );
        std::fs::write(dir.path().join("a.svg"), "<svg xmlns='http://www.w3.org/2000/svg'/>").unwrap();
        assert!(read_image(dir.path().join("a.svg").to_str().unwrap(), "", 0, None).is_err());
        // Not relative, not climbing, not too big.
        assert!(read_image("shot one.png", "", 0, None).is_err());
        assert!(read_image(&format!("{home}/x/../shot one.png"), "", 0, None).is_err());
        let big = std::fs::File::create(dir.path().join("big.png")).unwrap();
        big.set_len(l::IMAGE_MAX + 1).unwrap();
        assert!(read_image(dir.path().join("big.png").to_str().unwrap(), "", 0, None).unwrap_err().contains("too big"));
        // Never through a link, a pipe or a folder.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&shot, dir.path().join("link.png")).unwrap();
            assert!(read_image(dir.path().join("link.png").to_str().unwrap(), "", 0, None).is_err());
            let fifo = dir.path().join("pipe.png");
            assert!(std::process::Command::new("mkfifo").arg(&fifo).status().unwrap().success());
            assert!(read_image(fifo.to_str().unwrap(), "", 0, None).is_err());
            assert!(read_image(home, "", 0, None).is_err());
        }
    }

    #[test]
    fn subagents_leave_the_node_redacted_whole_then_cut() {
        let secret = "tok_0123456789abcdef";
        // The secret starts before the 200th character and ends after it: cut first, its start would get out.
        let long = format!("{}{secret} and the rest", "x".repeat(190));
        let agent = |id: &str, description: &str| ext::Subagent {
            agent_id: id.into(),
            description: Some(description.into()),
            kind: Some(format!("Explore {secret}")),
            started_at: Some("2026-11-28T10:03:07.639Z".into()),
            updated_at: Some(secret.into()),
            finished: false,
        };
        let list = vec![
            agent("a9", &long),
            agent("a9", "the same one again"),
            agent("../a9", "not an ID"),
            agent("b7", "Fix \u{202e}the\nbuild"),
            // Codex's: a child thread's UUID.
            agent("01a2306c-2e9f-7bf1-9261-6c23dd6f2ab7", "look around"),
            agent("-rf", "not an ID"),
        ];
        let out = tidy_subagents(list, |text| text.replace(secret, "[redacted]"));
        assert_eq!(
            out.iter().map(|a| a.agent_id.as_str()).collect::<Vec<_>>(),
            ["a9", "b7", "01a2306c-2e9f-7bf1-9261-6c23dd6f2ab7"]
        );
        let all = serde_json::to_string(&out).unwrap();
        assert!(!all.contains("tok_"), "{all}");
        assert_eq!(out[0].description.as_ref().map(|d| d.chars().count()), Some(200));
        assert!(out[0].description.as_deref().unwrap().ends_with("[redacted]"));
        assert_eq!(out[0].kind.as_deref(), Some("Explore [redacted]"));
        assert_eq!((out[0].started_at.as_deref(), &out[0].updated_at), (Some("2026-11-28T10:03:07.639Z"), &None));
        assert_eq!(out[1].description.as_deref(), Some("Fix <U+202E>the<U+000A>build"));
    }

    fn file(text: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.jsonl");
        std::fs::write(&p, text).unwrap();
        (dir, p)
    }

    fn r(offset: Option<u64>, tail: Option<u64>, max: Option<u64>) -> TranscriptRange {
        TranscriptRange { offset, tail, max, ..Default::default() }
    }

    fn read(p: &Path, range: &TranscriptRange) -> Lines {
        read_range(p, range, &mut |_, b: &[u8]| b.to_vec()).unwrap()
    }

    fn text(l: &Lines) -> &str {
        std::str::from_utf8(&l.data).unwrap()
    }

    fn values(l: &Lines) -> Vec<Value> {
        text(l).lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    }

    /// A Claude Code line of `kind` whose text is `body`.
    fn line(kind: &str, body: &str) -> String {
        let content = if kind == "tool_result" {
            json!([{"type": "tool_result", "tool_use_id": "t1", "content": body}])
        } else {
            json!([{"type": "text", "text": body}])
        };
        let kind = if kind == "tool_result" { "user" } else { kind };
        format!("{}\n", json!({"type": kind, "uuid": "u", "message": {"role": kind, "content": content}}))
    }

    /// A read as timeline items: their IDs, and the chunk.
    fn items_of(p: &std::path::Path, range: TranscriptRange) -> (Vec<String>, Lines) {
        let range = TranscriptRange { timeline: Some(true), ..range };
        let cx = fleetlayer_timeline::Context { format: "claude-jsonl", home: "", subagent: false };
        let kinds = range.kinds.clone();
        let l = read_range(p, &range, &mut |at, b: &[u8]| {
            timeline_line(cx, kinds.as_ref(), at, &String::from_utf8_lossy(b), b.len() as u64, &[])
        })
        .unwrap();
        let ids = String::from_utf8(l.data.clone())
            .unwrap()
            .lines()
            .map(|line| {
                let v: Value = serde_json::from_str(line).unwrap();
                format!("{} {}", v["id"].as_str().unwrap(), v["kind"].as_str().unwrap())
            })
            .collect();
        (ids, l)
    }

    #[test]
    fn a_timeline_pages_forward_and_backward_by_the_records_offsets() {
        let user = r#"{"type":"user","message":{"content":"fix it"}}"#;
        let noise = r#"{"type":"ai-title","title":"x"}"#;
        let turn = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"On it."},{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}"#;
        let result =
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"a.rs"}]}}"#;
        let (_d, p) = file(&format!("{user}\n{noise}\n{turn}\n{result}\nnot json\n{{\"type\":\"user\",\"mess"));
        let o2 = (user.len() + noise.len()) as u64 + 2;
        let o3 = o2 + turn.len() as u64 + 1;
        let o4 = o3 + result.len() as u64 + 1;
        let end = o4 + "not json\n".len() as u64;

        let (ids, l) = items_of(&p, r(Some(0), None, None));
        assert_eq!(
            ids,
            [
                "0.0 user".to_string(),
                format!("{o2}.0 assistant"),
                format!("{o2}.1 tool"),
                format!("{o3}.0 result"),
                format!("{o4}.0 notice"),
            ],
            "a record with nothing to show gives nothing; one that isn't JSON says so; the half-written last line waits"
        );
        assert_eq!((l.offset, l.next, l.cut), (0, end, 0));

        // Nothing new: an empty page, and the reader stays where it was.
        let (ids, l) = items_of(&p, r(Some(end), None, None));
        assert!(ids.is_empty());
        assert_eq!(l.next, end);

        // The newest records that begin in the last bytes, then the page before them.
        let size = std::fs::metadata(&p).unwrap().len();
        let (ids, l) = items_of(&p, r(None, Some(size - o3), None));
        assert_eq!(ids, [format!("{o3}.0 result"), format!("{o4}.0 notice")]);
        assert_eq!(l.offset, o3);
        let older = TranscriptRange { tail: Some(1 << 20), before: Some(l.offset), ..Default::default() };
        let (ids, l) = items_of(&p, older);
        assert_eq!(ids, ["0.0 user".to_string(), format!("{o2}.0 assistant"), format!("{o2}.1 tool")]);
        assert_eq!(l.offset, 0);

        // Only some kinds: `types` (for raw lines) is ignored.
        let some = TranscriptRange {
            offset: Some(0),
            kinds: Some(vec!["user".into(), "assistant".into()]),
            types: Some(vec!["nothing".into()]),
            ..Default::default()
        };
        let (ids, l) = items_of(&p, some);
        assert_eq!(ids, ["0.0 user".to_string(), format!("{o2}.0 assistant")]);
        assert_eq!(l.next, end);
    }

    #[test]
    fn a_timeline_page_holds_what_fits_and_says_where_the_next_starts() {
        let line = |i: usize| format!(r#"{{"type":"user","message":{{"content":"message {i}"}}}}"#);
        let text: String = (0..50).map(|i| line(i) + "\n").collect();
        let (_d, p) = file(&text);
        let (first, l) = items_of(&p, r(Some(0), None, Some(300)));
        assert!(first.len() > 1 && first.len() < 50, "{first:?}");
        let (rest, l2) = items_of(&p, r(Some(l.next), None, None));
        assert_eq!(first.len() + rest.len(), 50, "no record twice, none missed");
        assert_eq!(l2.next, text.len() as u64);
    }

    #[test]
    fn a_read_from_inside_a_line_starts_at_the_next_line() {
        let (_d, p) = file("first line\nsecond\nthird\n");
        for inside in 1..11 {
            let l = read(&p, &r(Some(inside), None, None));
            assert_eq!((l.offset, l.data.as_slice()), (11, &b"second\nthird\n"[..]), "from byte {inside}");
        }
        let l = read(&p, &r(Some(11), None, None));
        assert_eq!((l.offset, l.data.as_slice()), (11, &b"second\nthird\n"[..]));
        // Inside the last whole line: nothing, and the next read starts after it.
        let l = read(&p, &r(Some(20), None, None));
        assert_eq!((l.data.len(), l.next), (0, 24));
        // One line only, when asked.
        let one = TranscriptRange { offset: Some(0), lines: Some(1), ..Default::default() };
        let l = read(&p, &one);
        assert_eq!((l.data.as_slice(), l.next), (&b"first line\n"[..], 11));
    }

    #[test]
    fn a_timelines_tail_keeps_the_newest_that_fit_and_says_where_it_begins() {
        let line = |i: usize| format!(r#"{{"type":"user","message":{{"content":"message {i}"}}}}"#);
        let text: String = (0..50).map(|i| line(i) + "\n").collect();
        let (_d, p) = file(&text);
        let (newest, l) = items_of(&p, r(None, Some(1 << 20), Some(300)));
        assert!(newest.len() > 1 && newest.len() < 50, "{newest:?}");
        assert!(newest.last().unwrap().starts_with(&format!("{}.0", text.len() - line(49).len() - 1)));
        assert!(newest[0].starts_with(&format!("{}.0", l.offset)), "the page begins at its oldest record");
        // Every page before it, until the start: each record once.
        let (mut count, mut before) = (newest.len(), l.offset);
        while before > 0 {
            let older =
                TranscriptRange { tail: Some(1 << 20), before: Some(before), max: Some(300), ..Default::default() };
            let (ids, l) = items_of(&p, older);
            assert!(l.offset < before, "a page always goes further back");
            count += ids.len();
            before = l.offset;
        }
        assert_eq!(count, 50);
    }

    #[test]
    fn a_record_too_long_or_with_too_much_to_show_says_so() {
        let cx = fleetlayer_timeline::Context { format: "claude-jsonl", home: "", subagent: false };
        let blocks: Vec<Value> = (0..150).map(|_| json!({"type": "text", "text": "x".repeat(20_000)})).collect();
        let big = json!({"type": "assistant", "message": {"content": blocks}}).to_string();
        let out = String::from_utf8(timeline_line(cx, None, 7, &big, big.len() as u64, &[])).unwrap();
        assert_eq!(out.lines().count(), 1);
        assert!(out.contains("can't be shown") && out.contains("\"7.0\""), "{out}");
    }

    #[test]
    fn an_epoch_names_the_file_by_its_first_line() {
        let (_d, p) = file("{\"type\":\"us");
        assert_eq!(epoch(&p), None, "no whole line yet");
        std::fs::write(&p, "{\"type\":\"user\"}\n").unwrap();
        let first = epoch(&p).unwrap();
        std::fs::write(&p, "{\"type\":\"user\"}\n{\"type\":\"assistant\"}\n").unwrap();
        assert_eq!(epoch(&p).as_deref(), Some(first.as_str()), "it grew: the same transcript");
        std::fs::write(&p, "{\"type\":\"summary\"}\n").unwrap();
        assert_ne!(epoch(&p).as_deref(), Some(first.as_str()), "replaced: another");
    }

    #[test]
    fn only_whole_lines_come_back() {
        let (_d, p) = file("{\"a\":1}\n{\"b\":2}\n{\"c\":");
        let l = read(&p, &r(None, None, None));
        assert_eq!((l.offset, text(&l), l.next, l.size), (0, "{\"a\":1}\n{\"b\":2}\n", 16, 21));
        // Following on from where the last read stopped: the half-written line waits.
        let l = read(&p, &r(Some(16), None, None));
        assert_eq!((l.offset, l.data.len(), l.next), (16, 0, 16));
        let l = read(&p, &r(Some(0), None, Some(10)));
        assert_eq!((text(&l), l.next), ("{\"a\":1}\n", 8), "a limit cuts at the last whole line");
    }

    #[test]
    fn a_tail_starts_at_a_line() {
        let (_d, p) = file("line one\nline two\nline three\n");
        let l = read(&p, &r(None, Some(14), None));
        assert_eq!((l.offset, text(&l)), (18, "line three\n"), "the line that begins inside the tail");
        let l = read(&p, &r(None, Some(20), None));
        assert_eq!((l.offset, text(&l)), (9, "line two\nline three\n"), "a tail that starts on a line keeps it");
        assert_eq!(read(&p, &r(None, Some(1000), None)).offset, 0);
    }

    /// The overseer's case: a transcript whose last lines are each longer than the tail and than a read. Each comes
    /// back cut, still JSON in Claude Code's shape, never as nothing.
    #[test]
    fn a_tail_shorter_than_the_last_line_still_returns_it_cut() {
        let big = "x".repeat(3 << 20);
        let (_d, p) =
            file(&format!("{}{}{}", line("user", "hello"), line("tool_result", &big), line("tool_result", &big)));
        let l = read(&p, &r(None, Some(1000), None));
        assert_eq!(l.cut, 1);
        let v = values(&l);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0]["type"], "user");
        let cut = v[0]["message"]["content"][0]["content"].as_str().unwrap();
        assert!(cut.ends_with("…[cut: 3.1 MB]") && cut.len() < TRANSCRIPT_CHUNK_MAX as usize, "{}", cut.len());
        assert!(v[0][l::TRANSCRIPT_CUT_KEY]["bytes"].as_u64().unwrap() > 3 << 20);
        assert_eq!(l.next, l.size);
        assert!(l.data.len() <= TRANSCRIPT_CHUNK_MAX as usize);
    }

    /// Following a transcript page by page across over-long lines: every line comes once, in order, and `next` always
    /// lands on the start of a line in the file.
    #[test]
    fn pages_stay_on_lines_across_cut_lines() {
        let mut all = String::new();
        for i in 0..6 {
            let body = if i % 2 == 1 { "y".repeat(50_000) } else { format!("turn {i}") };
            all.push_str(&line("assistant", &body));
        }
        let (_d, p) = file(&all);
        let mut range =
            TranscriptRange { offset: Some(0), max: Some(30_000), line_max: Some(4096), ..Default::default() };
        let mut got = vec![];
        loop {
            let l = read(&p, &range);
            if l.data.is_empty() {
                assert_eq!(l.next, l.size);
                break;
            }
            assert!(l.next == l.size || all.as_bytes()[l.next as usize - 1] == b'\n');
            got.extend(values(&l));
            range.offset = Some(l.next);
        }
        assert_eq!(got.len(), 6);
        for (i, v) in got.iter().enumerate() {
            let t = v["message"]["content"][0]["text"].as_str().unwrap();
            if i % 2 == 1 {
                assert!(t.len() < 4096 && t.ends_with("…[cut: 50 KB]"), "{i}: {}", t.len());
            } else {
                assert_eq!(t, format!("turn {i}"));
                assert!(v.get(l::TRANSCRIPT_CUT_KEY).is_none());
            }
        }
    }

    /// `types` keeps the conversation and passes over tool results, so a tail of a transcript full of them still
    /// brings back the newest turns; the newest are the ones kept when they don't all fit.
    #[test]
    fn types_keep_the_newest_turns() {
        let mut all = String::new();
        for i in 0..20 {
            all.push_str(&line("user", &format!("question {i}")));
            all.push_str(&line("tool_result", &"z".repeat(100_000)));
            all.push_str(&line("assistant", &format!("answer {i}")));
        }
        let (_d, p) = file(&all);
        let types = Some(vec!["user".to_string(), "assistant".to_string()]);
        let range = TranscriptRange { tail: Some(10 << 20), max: Some(1000), types, ..Default::default() };
        let l = read(&p, &range);
        let v = values(&l);
        assert!(v.len() >= 4, "{}", v.len());
        assert_eq!(v.last().unwrap()["message"]["content"][0]["text"], "answer 19");
        assert!(v.iter().all(|v| v["message"]["content"][0]["type"] == "text"));
        assert_eq!(l.next, l.size);
        // The tool results between the first line sent and the end were passed over.
        assert_eq!(l.skipped as usize, v.len() / 2);
        // A forward read with the same filter.
        let range = TranscriptRange { offset: Some(0), types: range.types.clone(), ..Default::default() };
        let l = read(&p, &range);
        assert_eq!((values(&l).len(), l.skipped, l.offset, l.next), (40, 20, 0, l.size));
    }

    /// A message that arrived while Claude was working is a `queued_command` attachment: `types: user` keeps it, and
    /// passes over every other attachment.
    #[test]
    fn types_user_keeps_messages_queued_mid_turn() {
        let queued = r#"{"type":"attachment","attachment":{"type":"queued_command","origin":{"kind":"human"},"prompt":"Group them by machine."}}"#;
        let other = r#"{"type":"attachment","attachment":{"type":"skill_listing","content":"x"}}"#;
        let (_d, p) = file(&format!("{}{queued}\n{other}\n{}", line("user", "start"), line("assistant", "ok")));
        let range = TranscriptRange { offset: Some(0), types: Some(vec!["user".into()]), ..Default::default() };
        let v = values(&read(&p, &range));
        assert_eq!(v.len(), 2, "{v:?}");
        assert_eq!(v[1]["attachment"]["prompt"], "Group them by machine.");
    }

    /// A line too long to read whole becomes a marker with its type and its start.
    #[test]
    fn a_line_too_long_to_read_whole_becomes_a_marker() {
        let big = format!("{{\"type\":\"user\",\"message\":{{\"content\":\"{}\"}}}}\n", "q".repeat(LINE_MEM_MAX + 10));
        let (_d, p) = file(&format!("{}{big}", line("assistant", "hi")));
        let l = read(&p, &r(None, Some(10), None));
        let v = values(&l);
        assert_eq!((v.len(), l.cut), (1, 1));
        assert_eq!(v[0]["type"], "user");
        let cut = &v[0][l::TRANSCRIPT_CUT_KEY];
        assert_eq!(cut["bytes"].as_u64().unwrap() as usize, big.len() - 1);
        assert!(cut["head"].as_str().unwrap().starts_with("{\"type\":\"user\""));
        assert!(cut["head"].as_str().unwrap().ends_with("…[cut: 67.1 MB]"));
    }

    #[test]
    fn before_ends_a_read_for_paging_backwards() {
        let (_d, p) = file("one\ntwo\nthree\nfour\n");
        let range = TranscriptRange { tail: Some(10), before: Some(14), ..Default::default() };
        let l = read(&p, &range);
        assert_eq!((text(&l), l.offset, l.next), ("two\nthree\n", 4, 14));
    }

    fn tfile(dir: &Path, session: &str, agent: Option<&str>, text: &str) -> ext::TranscriptFile {
        let p = dir.join(format!("{session}-{}.jsonl", agent.unwrap_or("main")));
        std::fs::write(&p, text).unwrap();
        ext::TranscriptFile {
            session_id: session.into(),
            agent_id: agent.map(str::to_string),
            path: p.to_string_lossy().into_owned(),
            format: "claude-jsonl".into(),
        }
    }

    fn later() -> std::time::Instant {
        std::time::Instant::now() + std::time::Duration::from_secs(30)
    }

    /// "Who has this ID?": every transcript's lines holding the text, whatever its case, with where each starts, its
    /// type and time, and the text around it; at most `per` hits in one transcript and `limit` in all.
    #[test]
    fn a_search_finds_the_text_in_every_transcript_whatever_its_case() {
        let dir = tempfile::tempdir().unwrap();
        let first =
            r#"{"type":"user","timestamp":"2026-11-28T05:00:00Z","message":{"content":"look at SC-4242 please"}}"#;
        let a = tfile(
            dir.path(),
            "s-a",
            None,
            &format!("{}\n{first}\n{}\n", line("assistant", "hi").trim(), line("assistant", "sc-4242 done").trim()),
        );
        let b = tfile(dir.path(), "s-b", Some("a1b2"), &line("assistant", "nothing here"));
        let c = tfile(
            dir.path(),
            "s-c",
            Some("c3d4"),
            &line("assistant", &format!("{}Sc-4242{}", "x".repeat(1000), "y".repeat(1000))),
        );
        let found = search_files(vec![a, b, c], "sc-4242", 50, 3, later(), &mut |w: &str| w.to_string());
        assert_eq!((found.searched, found.partial), (3, false));
        assert_eq!(found.hits.len(), 3);
        let first_hit = found.hits.iter().find(|h| h.session_id == "s-a").unwrap();
        let hi = line("assistant", "hi");
        assert_eq!(first_hit.offset as usize, hi.len());
        assert_eq!(
            (first_hit.kind.as_deref(), first_hit.timestamp.as_deref()),
            (Some("user"), Some("2026-11-28T05:00:00Z"))
        );
        assert!(first_hit.excerpt.contains("look at SC-4242 please"), "{}", first_hit.excerpt);
        let sub = found.hits.iter().find(|h| h.session_id == "s-c").unwrap();
        assert_eq!(sub.agent_id.as_deref(), Some("c3d4"));
        assert!(
            sub.excerpt.starts_with('…') && sub.excerpt.ends_with('…') && sub.excerpt.len() < 400,
            "{}",
            sub.excerpt
        );
        assert!(sub.excerpt.contains("Sc-4242"));

        let a = tfile(dir.path(), "s-a", None, &line("assistant", "sc-4242").repeat(10));
        let found = search_files(vec![a.clone()], "SC-4242", 50, 3, later(), &mut |w: &str| w.to_string());
        assert_eq!(found.hits.len(), 3, "at most per_session in one transcript");
        let found = search_files(vec![a.clone(), a], "SC-4242", 2, 3, later(), &mut |w: &str| w.to_string());
        assert_eq!((found.hits.len(), found.partial), (2, true), "the limit stops it, with a transcript left");
    }

    /// Files are read a piece at a time, never a line whole: a text split across two pieces is still found, once a
    /// line, with the line's own start, even deep inside a line far longer than a piece.
    #[test]
    fn a_search_reads_pieces_and_finds_text_across_them_once_a_line() {
        let dir = tempfile::tempdir().unwrap();
        let long = line("tool_result", &format!("{}ORDER-77881 and order-77881 again", "z".repeat(5000)));
        let short = line("assistant", "see order-77881");
        let f = tfile(dir.path(), "s", None, &format!("{long}{short}"));
        for chunk in [7, 16, 1000, 1 << 20] {
            let found =
                search_files_in(vec![f.clone()], "order-77881", 50, 10, later(), chunk, &mut |w: &str| w.to_string());
            let offsets: Vec<u64> = found.hits.iter().map(|h| h.offset).collect();
            assert_eq!(offsets, [0, long.len() as u64], "chunk {chunk}: one hit a line, at the line's start");
            assert_eq!(found.hits[0].kind.as_deref(), Some("user"));
            assert!(found.hits[0].excerpt.contains("ORDER-77881"), "{}", found.hits[0].excerpt);
            assert!(found.hits[0].excerpt.len() < 400);
        }
    }

    /// A text that shares six characters with a delivered secret finds nothing, answered as a search that found
    /// nothing, so hit or miss can't recover the secret a character at a time.
    #[test]
    fn a_search_for_a_piece_of_a_secret_finds_nothing() {
        let s = fleetlayer_secrets::Secret { reference: "op://v/i/f".into(), value: "tok_9f8e7d6c5b4a".into() };
        let scrubber = fleetlayer_secrets::scrub::Scrubber::new(std::slice::from_ref(&s));
        assert!(scrubber.overlaps("tok_9f", SECRET_OVERLAP));
        assert!(!scrubber.overlaps("order-77881", SECRET_OVERLAP));
    }

    /// The text around a hit is redacted before it's cut, so a secret beside an ID never shows.
    #[test]
    fn a_search_excerpt_is_redacted() {
        let dir = tempfile::tempdir().unwrap();
        let f = tfile(dir.path(), "s", None, &line("assistant", "deploy key tok_9f8e7d6c for order-77881 today"));
        let found = search_files(vec![f], "order-77881", 50, 3, later(), &mut |w: &str| {
            w.replace("tok_9f8e7d6c", "[REDACTED x]")
        });
        let e = &found.hits[0].excerpt;
        assert!(e.contains("[REDACTED x] for order-77881") && !e.contains("9f8e"), "{e}");
    }

    /// Text found only inside encoded data (a pasted picture's base64) isn't a hit; the same text in words beside it is,
    /// and its excerpt leaves the data out.
    #[test]
    fn a_hit_inside_a_blob_is_not_a_hit() {
        let dir = tempfile::tempdir().unwrap();
        let blob = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk".repeat(4);
        let f = tfile(dir.path(), "s", None, &line("assistant", &format!("image {blob} attached")));
        let found = search_files(vec![f], "SUhE", 50, 3, later(), &mut |w: &str| w.to_string());
        assert!(found.hits.is_empty(), "{:?}", found.hits);
        let g = tfile(dir.path(), "t", None, &line("assistant", &format!("the bug {blob} is in the image picker")));
        let found = search_files(vec![g], "image picker", 50, 3, later(), &mut |w: &str| w.to_string());
        let e = &found.hits[0].excerpt;
        assert!(e.contains("the bug … is in the image picker") && !e.contains("SUhE"), "{e}");
    }

    #[test]
    fn the_top_level_type_is_found_in_a_head() {
        assert_eq!(top_level_type(br#"{"message":{"type":"x"},"type" : "assistant","#).as_deref(), Some("assistant"));
        assert_eq!(top_level_type(br#"{"a":"\"type\"","type":"user""#).as_deref(), Some("user"));
        assert_eq!(top_level_type(br#"{"message":{"type":"x","content":"#), None);
    }

    /// A delivered secret in a transcript line, as Claude Code writes one (inside a JSON string, so JSON-escaped), is
    /// redacted before the line is cut, and the copy still decodes.
    #[test]
    fn secrets_are_redacted_before_a_line_is_cut() {
        let home = tempfile::tempdir().unwrap();
        let s = fleetlayer_secrets::Secret {
            reference: "op://vault/item/token".into(),
            value: "tok_\"quoted\"_9f8e7d6c5b4a".into(),
        };
        fleetlayer_secrets::registry::register(home.path(), "1password", std::slice::from_ref(&s)).unwrap();
        let secrets = crate::secrets::Secrets::new(home.path().to_path_buf());
        let scrubber = secrets.scrubber();
        // The secret sits where a cut would split it.
        let body = format!("{}the token is {}{}", "a".repeat(2000), s.value, "b".repeat(5000));
        let (_d, p) = file(&line("assistant", &body));
        for line_max in [None, Some(2030)] {
            let range = TranscriptRange { line_max, ..Default::default() };
            let l = read_range(&p, &range, &mut |_, b: &[u8]| {
                scrubber.scrub(&String::from_utf8_lossy(b)).0.into_owned().into_bytes()
            })
            .unwrap();
            let out = text(&l);
            assert!(!out.contains("9f8e") && !out.contains("tok_"), "{out}");
            let v = values(&l);
            let t = v[0]["message"]["content"][0]["text"].as_str().unwrap();
            assert!(line_max.is_some() || t.contains("the token is [REDACTED op://vault/item/token]"), "{t}");
        }
    }
}
