//! Turning a page's folder into HTML, and finding what's wrong with it.
//!
//! Markdown is GitHub-flavoured (`pulldown-cmark`), with raw HTML turned into text and links limited to safe schemes.
//! A paragraph made only of images becomes a figure (one image) or a gallery (several), the alt text as each caption.
//! An `index.html` is never rendered here: it's checked, and shown in a sandboxed frame.
//!
//! Links and images to the page's own files carry a version (`?v=…`, from the file's size and modification time), so
//! a file replaced under the same name gets a new URL: a browser never shows the old copy from its image cache, on the
//! first load or on a live refresh.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use pulldown_cmark::{CowStr, Event, HeadingLevel, Options, Parser, Tag, TagEnd, TextMergeWithOffset};
use serde::Serialize;

pub use fleetlayer_web::markdown::chat_html;
use fleetlayer_web::markdown::{autolinked, closes_no_autolink, opens_no_autolink};
use sha2::{Digest, Sha256};

/// Images bigger than this are flagged: a page should open quickly on a phone.
pub const MAX_IMAGE: u64 = 5 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub message: String,
}

impl Problem {
    pub(crate) fn new(m: impl Into<String>) -> Self {
        Problem { message: m.into() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Markdown,
    Html,
    Empty,
}

/// A page as the list and the page view need it.
#[derive(Debug, Clone, Serialize)]
pub struct Rendered {
    pub kind: Kind,
    pub title: Option<String>,
    pub summary: Option<String>,
    /// The body's HTML, without the title and summary (Markdown pages only).
    pub body: String,
    pub problems: Vec<Problem>,
    /// Who made it, as the file says (not yet believed: see `chat::page_session`).
    pub front: Front,
}

fn options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_GFM
}

/// What a link or image destination is.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Dest {
    /// http, https, mailto, or a fragment: fine as it is.
    External,
    /// A file relative to the page's folder (the path inside the space, normalised, without query or fragment).
    Local(PathBuf),
    /// A relative path that leaves the space.
    Outside,
    /// A scheme we don't allow (`javascript:`, `data:`, `file:`), or an absolute path.
    Refused,
}

/// Where `dest` points, from a page whose folder is `page` (relative to the space).
pub(crate) fn classify(dest: &str, page: &Path) -> Dest {
    let d = dest.trim();
    if d.is_empty() || d.starts_with('#') {
        return Dest::External;
    }
    let lower = d.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("mailto:") {
        return Dest::External;
    }
    // Any other scheme (`javascript:`, `data:`, `file:`), a scheme-relative URL or an absolute path.
    if d.starts_with('/') || d.starts_with('\\') {
        return Dest::Refused;
    }
    if let Some(colon) = d.find(':') {
        let before = &d[..colon];
        if !before.contains('/') && !before.contains('?') && !before.contains('#') {
            return Dest::Refused;
        }
    }
    let path = d.split(['#', '?']).next().unwrap_or_default();
    let path = percent_decode(path);
    let mut out = PathBuf::new();
    for c in page.join(&path).components() {
        match c {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return Dest::Outside;
                }
            }
            _ => return Dest::Refused,
        }
    }
    Dest::Local(out)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A path is served only if no part of it is hidden (`.git`, `.fleetlayer-space`) or private (`_drafts`).
pub fn servable(rel: &Path) -> bool {
    servable_for(rel, false)
}

/// The file at the top of a page folder that makes it a static site: its `_` names (Astro's `_astro/`) are served
/// too. The same file GitHub Pages reads, which some site builders already write.
pub const SITE_MARKER: &str = ".nojekyll";

/// Whether `rel` is served in a page that is (`site`) or isn't a static site: never a hidden (`.`) part or one that
/// leaves the folder; private (`_`) parts only in a static site.
pub fn servable_for(rel: &Path, site: bool) -> bool {
    rel.components().all(|c| match c {
        Component::Normal(p) => {
            let s = p.to_string_lossy();
            !s.starts_with('.') && (site || !s.starts_with('_'))
        }
        _ => false,
    })
}

/// Checks a local destination against the space's folder: a problem when it isn't there. Returns its metadata when
/// it's there and served.
fn check_local(
    space: &Path,
    rel: &Path,
    what: &str,
    dest: &str,
    image: bool,
    problems: &mut Vec<Problem>,
) -> Option<std::fs::Metadata> {
    if !servable(rel) {
        problems.push(Problem::new(format!("The {what} {dest} points at a hidden file, which isn't served.")));
        return None;
    }
    match std::fs::symlink_metadata(space.join(rel)) {
        Ok(m) if m.file_type().is_symlink() => {
            problems.push(Problem::new(format!("The {what} {dest} is a symbolic link, which isn't served.")));
            None
        }
        Ok(m) => {
            if image && m.len() > MAX_IMAGE {
                problems.push(Problem::new(format!(
                    "The image {dest} is {:.1} MB: keep images under 5 MB (JPEG at quality 82 for screenshots).",
                    m.len() as f64 / 1_048_576.0
                )));
            }
            Some(m)
        }
        Err(_) => {
            problems.push(Problem::new(format!("The {what} {dest} isn't in the page's folder.")));
            None
        }
    }
}

/// A short version of a file from its size and modification time: it changes whenever the file is replaced.
pub(crate) fn file_version(m: &std::fs::Metadata) -> String {
    let nanos =
        m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    let mut h = Sha256::new();
    h.update(m.len().to_le_bytes());
    h.update(nanos.to_le_bytes());
    hex::encode(&h.finalize()[..5])
}

/// `dest` with `v=<version>` added to its query (before any fragment).
pub(crate) fn with_version(dest: &str, version: &str) -> String {
    let (path, frag) = match dest.find('#') {
        Some(i) => dest.split_at(i),
        None => (dest, ""),
    };
    let sep = if path.contains('?') { '&' } else { '?' };
    format!("{path}{sep}v={version}{frag}")
}

/// The destination to emit for a local file: versioned when it's a file (not a folder, which is another page).
fn versioned<'a>(dest: CowStr<'a>, meta: Option<std::fs::Metadata>) -> CowStr<'a> {
    match meta {
        Some(m) if m.is_file() => CowStr::from(with_version(&dest, &file_version(&m))),
        _ => dest,
    }
}

pub(crate) fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            _ => o.push(c),
        }
    }
    o
}

/// One image in a paragraph made only of images.
pub(crate) struct Img {
    pub src: String,
    pub alt: String,
    pub title: String,
}

/// Collects the paragraph's images when it holds nothing else (blank text and line breaks aside).
pub(crate) fn only_images(events: &[Event]) -> Option<Vec<Img>> {
    let mut imgs = vec![];
    let mut i = 0;
    while i < events.len() {
        match &events[i] {
            Event::Start(Tag::Image { dest_url, title, .. }) => {
                let mut alt = String::new();
                i += 1;
                while i < events.len() {
                    match &events[i] {
                        Event::End(TagEnd::Image) => break,
                        Event::Text(t) | Event::Code(t) => alt.push_str(t),
                        _ => {}
                    }
                    i += 1;
                }
                imgs.push(Img { src: dest_url.to_string(), alt, title: title.to_string() });
            }
            Event::SoftBreak | Event::HardBreak => {}
            Event::Text(t) if t.trim().is_empty() => {}
            _ => return None,
        }
        i += 1;
    }
    (!imgs.is_empty()).then_some(imgs)
}

/// What a file plays as, by its extension: an image line pointing at one becomes a player.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Media {
    Audio,
    Video,
}

pub(crate) fn media_kind(src: &str) -> Option<Media> {
    let path = src.split(['?', '#']).next().unwrap_or(src);
    let (_, ext) = path.rsplit_once('.')?;
    match ext.to_ascii_lowercase().as_str() {
        "mp3" | "m4a" | "aac" | "wav" | "ogg" | "oga" | "opus" | "flac" => Some(Media::Audio),
        "mp4" | "webm" | "mov" | "m4v" => Some(Media::Video),
        _ => None,
    }
}

/// A player for an audio or video file: its controls only, never playing by itself, loading only its length until
/// it's played. An audio file's caption is its label, above it, so a column of them reads as a list to pick from.
fn player(img: &Img, kind: Media) -> String {
    let src = esc(&img.src);
    let title = if img.title.is_empty() { String::new() } else { format!(r#" title="{}""#, esc(&img.title)) };
    let label = if img.alt.is_empty() { String::new() } else { format!(r#" aria-label="{}""#, esc(&img.alt)) };
    let caption =
        if img.alt.is_empty() { String::new() } else { format!("<figcaption>{}</figcaption>", esc(&img.alt)) };
    // A phone's inline player has no way to keep the file: the same file as a download (`?save`, sc-13250), a button
    // like Review beside it, named for what it does and what an iPhone asks next.
    let join = if img.src.contains('?') { '&' } else { '?' };
    let save = format!(
        r#"<a class="btn btn-sm save" href="{}" download>Download</a>"#,
        esc(&format!("{}{join}save", img.src))
    );
    match kind {
        Media::Audio => format!(
            r#"<figure class="player">{caption}<audio controls preload="metadata" src="{src}"{label}{title}></audio>{save}</figure>"#
        ),
        Media::Video => format!(
            r#"<figure class="single video"><video controls playsinline preload="metadata" src="{src}"{label}{title}></video>{caption}{save}</figure>"#
        ),
    }
}

fn figure(img: &Img, class: &str, sizes: &HashMap<String, (usize, usize)>) -> String {
    if let Some(kind) = media_kind(&img.src) {
        return player(img, kind);
    }
    let title = if img.title.is_empty() { String::new() } else { format!(r#" title="{}""#, esc(&img.title)) };
    let size = sizes.get(&img.src).map_or(String::new(), |(w, h)| format!(r#" width="{w}" height="{h}""#));
    let caption =
        if img.alt.is_empty() { String::new() } else { format!("<figcaption>{}</figcaption>", esc(&img.alt)) };
    format!(
        r#"<figure class="{class}"><a class="lb" href="{src}"><img src="{src}" alt="{alt}"{size} loading="lazy" decoding="async"{title}></a>{caption}</figure>"#,
        src = esc(&img.src),
        alt = esc(&img.alt),
    )
}

/// Who made a page, from its frontmatter (`session:` in `index.md`, `<meta name="fleetlayer-session"
/// content="<tab>@<node>">` in `index.html`). Only the words: whether the pages service believes them is
/// decided elsewhere (`chat::page_session`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Front {
    pub session: Option<String>,
    /// `chat: off` (`<meta name="fleetlayer-chat" content="off">`): the page has no chat, on purpose, so saying it
    /// names no session isn't a problem.
    pub chat_off: bool,
}

/// The frontmatter at the top of a Markdown file (`---` lines around `key: value` lines), and where the body starts.
/// No closing `---` means there's no frontmatter: the file renders as it is.
pub fn split_front(src: &str) -> (Front, usize) {
    let first = if src.starts_with("---\n") {
        4
    } else if src.starts_with("---\r\n") {
        5
    } else {
        return (Front::default(), 0);
    };
    let mut front = Front::default();
    let mut at = first;
    for line in src[first..].split_inclusive('\n') {
        let t = line.trim_end_matches(['\n', '\r']);
        at += line.len();
        if t == "---" || t == "..." {
            return (front, at);
        }
        if let Some((k, v)) = t.split_once(':') {
            let v = v.trim().trim_matches(|c| c == '"' || c == '\'').trim().to_string();
            let v = Some(v).filter(|v| !v.is_empty());
            match k.trim() {
                "session" => front.session = v,
                "chat" => front.chat_off = matches!(v.as_deref(), Some("off" | "false" | "no")),
                _ => {}
            }
        }
    }
    (Front::default(), 0)
}

/// A Markdown page read and checked, before it's written out as a page (`markdown`) or an email (`email`).
pub(crate) struct Parsed<'a> {
    pub events: Vec<Event<'a>>,
    /// Where each event is in the body (after the frontmatter, which is `off` bytes long).
    pub ranges: Vec<std::ops::Range<usize>>,
    pub off: usize,
    /// Each local image's width and height, by the address the page uses for it.
    pub sizes: HashMap<String, (usize, usize)>,
    /// Each local image's file, inside the space, by the address the page uses for it.
    pub files: HashMap<String, PathBuf>,
    pub title: Option<String>,
    pub summary: Option<String>,
    /// The first event after the title and summary.
    pub start: usize,
    pub problems: Vec<Problem>,
    pub front: Front,
}

/// Renders a Markdown page. `space` is the space's folder on disk, `page` the page's folder relative to it.
///
/// Each top-level block of the body carries `data-src="<start>-<end>"`, its byte range in the file, so a selection
/// in the browser can be found again in the file (`locate`).
pub fn markdown(src: &str, space: &Path, page: &Path) -> Rendered {
    let Parsed { events, ranges, off, sizes, title, summary, start, problems, front, .. } = parse(src, space, page);
    // Emit HTML one top-level block at a time, each marked with its place in the file.
    let mut body = String::new();
    let mut i = start;
    while i < events.len() {
        let j = block_end(&events, i);
        let html = block_html(&events[i..j], &sizes);
        let (a, b) = (off + ranges[i].start, off + ranges[i].end.max(ranges[j - 1].end));
        body.push_str(&with_src(&html, a, b));
        i = j;
    }
    Rendered { kind: Kind::Markdown, title, summary, body, problems, front }
}

/// Reads and checks a Markdown page: raw HTML turned into text, unsafe links neutralised, local files checked, and
/// the title and summary found.
pub(crate) fn parse<'a>(src: &'a str, space: &Path, page: &Path) -> Parsed<'a> {
    let mut problems = vec![];
    let mut raw_html = false;
    let (front, off) = split_front(src);
    let body_src = &src[off..];

    // First pass: neutralise raw HTML and unsafe links, check local files. `ranges[i]` is where `events[i]` is in the
    // body.
    let mut events: Vec<Event> = vec![];
    let mut ranges: Vec<std::ops::Range<usize>> = vec![];
    // Inside a link, an image's alt text or a code block, a bare address stays text.
    let mut no_autolink = 0usize;
    // Each local image's width and height, by the address the page uses for it, so the page reserves its space.
    let mut sizes: HashMap<String, (usize, usize)> = HashMap::new();
    let mut files: HashMap<String, PathBuf> = HashMap::new();
    // For each open image, whether it was dropped: an image or media file that isn't the page's own (refused,
    // elsewhere, outside the folder) shows as its caption's text, never as an element or a link to where it points.
    let mut dropped: Vec<bool> = vec![];
    for (ev, range) in TextMergeWithOffset::new(Parser::new_ext(body_src, options()).into_offset_iter()) {
        no_autolink =
            (no_autolink + usize::from(opens_no_autolink(&ev))).saturating_sub(usize::from(closes_no_autolink(&ev)));
        let ev = match ev {
            Event::Text(t) if no_autolink == 0 => {
                for e in autolinked(t) {
                    events.push(e);
                    ranges.push(range.clone());
                }
                continue;
            }
            Event::Html(h) | Event::InlineHtml(h) => {
                raw_html = true;
                Event::Text(h)
            }
            Event::Start(Tag::Link { link_type, dest_url, title, id }) => match classify(&dest_url, page) {
                Dest::External => Event::Start(Tag::Link { link_type, dest_url, title, id }),
                Dest::Local(rel) => {
                    // A link to a folder (another page) needs no file check beyond existing.
                    let meta = check_local(space, &rel, "link", &dest_url, false, &mut problems);
                    let dest_url = versioned(dest_url, meta);
                    Event::Start(Tag::Link { link_type, dest_url, title, id })
                }
                Dest::Outside => {
                    problems.push(Problem::new(format!("The link {dest_url} points outside your pages folder.")));
                    Event::Start(Tag::Link { link_type, dest_url, title, id })
                }
                Dest::Refused => {
                    problems.push(Problem::new(format!(
                        "The link {dest_url} isn't allowed (http, https, mailto or a relative path only)."
                    )));
                    Event::Start(Tag::Link { link_type, dest_url: CowStr::Borrowed("#"), title, id })
                }
            },
            Event::Start(Tag::Image { link_type, dest_url, title, id }) => {
                match classify(&dest_url, page) {
                    Dest::Local(rel) => {
                        // Audio and video play in place: the 5 MB cap is for images (sc-12387).
                        let media = media_kind(&dest_url).is_some();
                        let what = if media { "file" } else { "image" };
                        let meta = check_local(space, &rel, what, &dest_url, !media, &mut problems);
                        let file = meta.as_ref().is_some_and(std::fs::Metadata::is_file);
                        let dest_url = versioned(dest_url, meta);
                        if file && let Ok(d) = imagesize::size(space.join(&rel)) {
                            sizes.insert(dest_url.to_string(), (d.width, d.height));
                        }
                        if file {
                            files.insert(dest_url.to_string(), rel);
                        }
                        dropped.push(false);
                        events.push(Event::Start(Tag::Image { link_type, dest_url, title, id }));
                        ranges.push(range);
                        continue;
                    }
                    Dest::External => problems.push(Problem::new(format!(
                        "The image {dest_url} is on another site, so it isn't loaded: put it in the page's folder."
                    ))),
                    Dest::Outside => {
                        problems.push(Problem::new(format!("The image {dest_url} is outside your pages folder.")))
                    }
                    Dest::Refused => problems.push(Problem::new(format!("The image {dest_url} isn't allowed."))),
                }
                let _ = (link_type, title, id);
                dropped.push(true);
                continue;
            }
            Event::End(TagEnd::Image) => {
                if dropped.pop().unwrap_or(false) {
                    continue;
                }
                Event::End(TagEnd::Image)
            }
            e => e,
        };
        events.push(ev);
        ranges.push(range);
    }
    if raw_html {
        problems.push(Problem::new("The page has raw HTML, which is shown as text: use Markdown only."));
    }

    // The title: a level-one heading as the first block.
    let mut title = None;
    let mut start = 0;
    if let Some(Event::Start(Tag::Heading { level: HeadingLevel::H1, .. })) = events.first() {
        let mut t = String::new();
        let mut i = 1;
        while i < events.len() {
            match &events[i] {
                Event::End(TagEnd::Heading(_)) => break,
                Event::Text(s) | Event::Code(s) => t.push_str(s),
                _ => {}
            }
            i += 1;
        }
        title = Some(t.trim().to_string()).filter(|t| !t.is_empty());
        start = i + 1;
    }
    if title.is_none() {
        problems.insert(0, Problem::new("The first line should be the page's title: `# Title`."));
    }

    // The summary: the first block after the title, when it's a paragraph of text (not only images).
    let mut summary = None;
    if title.is_some() {
        if let Some(Event::Start(Tag::Paragraph)) = events.get(start) {
            let end =
                events[start..].iter().position(|e| matches!(e, Event::End(TagEnd::Paragraph))).map(|p| start + p);
            if let Some(end) = end
                && only_images(&events[start + 1..end]).is_none()
            {
                let mut s = String::new();
                for e in &events[start + 1..end] {
                    match e {
                        Event::Text(t) | Event::Code(t) => s.push_str(t),
                        Event::SoftBreak | Event::HardBreak => s.push(' '),
                        _ => {}
                    }
                }
                summary = Some(s.trim().to_string());
                start = end + 1;
            }
        }
        if summary.is_none() {
            problems.insert(
                1.min(problems.len()),
                Problem::new(
                    "There's no summary: the paragraph after the title says what the page shows, from when and where.",
                ),
            );
        }
    }

    Parsed { events, ranges, off, sizes, files, title, summary, start, problems, front }
}

/// The index just past the top-level block that starts at `i`: its matching end, or `i + 1` for an event that is a
/// block of its own (a rule, text left from raw HTML).
pub(crate) fn block_end(events: &[Event], i: usize) -> usize {
    if !matches!(events[i], Event::Start(_)) {
        return i + 1;
    }
    let mut depth = 0usize;
    for (k, e) in events.iter().enumerate().skip(i) {
        match e {
            Event::Start(_) => depth += 1,
            Event::End(_) => {
                depth -= 1;
                if depth == 0 {
                    return k + 1;
                }
            }
            _ => {}
        }
    }
    events.len()
}

/// One block's HTML, with image-only paragraphs as figures and galleries, and every image opening in the lightbox.
fn block_html(rest: &[Event], sizes: &HashMap<String, (usize, usize)>) -> String {
    let mut body = String::new();
    let mut i = 0;
    let mut pending: Vec<Event> = vec![];
    let mut in_media = false;
    while i < rest.len() {
        if let Event::Start(Tag::Paragraph) = &rest[i]
            && let Some(len) = rest[i..].iter().position(|e| matches!(e, Event::End(TagEnd::Paragraph)))
            && let Some(imgs) = only_images(&rest[i + 1..i + len])
        {
            pulldown_cmark::html::push_html(&mut body, pending.drain(..));
            if imgs.iter().all(|m| media_kind(&m.src) == Some(Media::Audio)) {
                // Audio lines together: a column of labelled players, not a gallery.
                body.push_str(r#"<div class="players">"#);
                for img in &imgs {
                    body.push_str(&figure(img, "player", sizes));
                }
                body.push_str("</div>");
            } else if imgs.len() == 1 {
                body.push_str(&figure(&imgs[0], "single", sizes));
            } else {
                body.push_str(r#"<div class="gallery">"#);
                for img in &imgs {
                    body.push_str(&figure(img, "shot", sizes));
                }
                body.push_str("</div>");
            }
            body.push('\n');
            i += len + 1;
            continue;
        }
        // An image inside a sentence: a lightbox link around it too. Audio or video there is a link to its file, its
        // caption the link's text: no player in the middle of a sentence.
        match &rest[i] {
            Event::Start(Tag::Image { dest_url, .. }) if media_kind(dest_url).is_some() => {
                pending.push(Event::InlineHtml(CowStr::from(format!(r#"<a href="{}">"#, esc(dest_url)))));
                in_media = true;
            }
            Event::End(TagEnd::Image) if in_media => {
                pending.push(Event::InlineHtml(CowStr::Borrowed("</a>")));
                in_media = false;
            }
            Event::Start(Tag::Image { dest_url, .. }) => {
                pending.push(Event::InlineHtml(CowStr::from(format!(r#"<a class="lb" href="{}">"#, esc(dest_url)))));
                pending.push(rest[i].clone());
            }
            Event::End(TagEnd::Image) => {
                pending.push(rest[i].clone());
                pending.push(Event::InlineHtml(CowStr::Borrowed("</a>")));
            }
            e => pending.push(e.clone()),
        }
        i += 1;
    }
    pulldown_cmark::html::push_html(&mut body, pending.into_iter());
    body
}

/// `html` with `data-src="<a>-<b>"` on its first element, or wrapped in a paragraph that carries it.
fn with_src(html: &str, a: usize, b: usize) -> String {
    let attr = format!(r#" data-src="{a}-{b}""#);
    let bytes = html.as_bytes();
    if bytes.first() == Some(&b'<') && bytes.get(1).is_some_and(u8::is_ascii_alphabetic) {
        let name_end = 1 + html[1..].find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(html.len() - 1);
        let mut out = String::with_capacity(html.len() + attr.len());
        out.push_str(&html[..name_end]);
        out.push_str(&attr);
        out.push_str(&html[name_end..]);
        return out;
    }
    if html.trim().is_empty() {
        return html.to_string();
    }
    format!("<p{attr}>{html}</p>\n")
}

/// Where a quote is in a Markdown file: its lines (1-based) and the heading it's under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Located {
    pub first_line: usize,
    pub last_line: usize,
    pub heading: Option<String>,
    /// The quote was found word for word in the block (else the place is the block's).
    pub exact: bool,
}

/// Finds `quote` (text selected in the browser) inside the block at `src[a..b]`, as rendered text: Markdown marks,
/// link targets and line breaks don't count, and runs of white space are one space. `hint` is the selection's offset in
/// the block's text, to choose between repeats. None when the range isn't a block of this file (the page changed).
pub fn locate(src: &str, a: usize, b: usize, quote: &str, hint: Option<usize>) -> Option<Located> {
    let (_, off) = split_front(src);
    if a < off || b > src.len() || a >= b || !src.is_char_boundary(a) || !src.is_char_boundary(b) {
        return None;
    }
    let body = &src[off..];
    let (ba, bb) = (a - off, b - off);
    let mut heading: Option<String> = None;
    let mut in_heading: Option<String> = None;
    let mut is_block = false;
    // The block's text, and where each piece of it came from.
    let mut plain = String::new();
    let mut pieces: Vec<(usize, std::ops::Range<usize>)> = vec![];
    for (ev, r) in Parser::new_ext(body, options()).into_offset_iter() {
        if r.start < ba {
            match &ev {
                Event::Start(Tag::Heading { level, .. }) if *level != HeadingLevel::H1 => {
                    in_heading = Some(String::new())
                }
                Event::Text(t) | Event::Code(t) => {
                    if let Some(h) = in_heading.as_mut() {
                        h.push_str(t)
                    }
                }
                Event::End(TagEnd::Heading(_)) => {
                    if let Some(h) = in_heading.take() {
                        heading = Some(h.trim().to_string()).filter(|h| !h.is_empty());
                    }
                }
                _ => {}
            }
        }
        if r.start == ba && r.end == bb {
            is_block = true;
        }
        if r.start >= ba && r.end <= bb {
            match &ev {
                Event::Text(t) | Event::Code(t) => {
                    pieces.push((plain.len(), r.clone()));
                    plain.push_str(t);
                }
                Event::SoftBreak | Event::HardBreak => plain.push(' '),
                Event::End(TagEnd::Paragraph | TagEnd::Item | TagEnd::TableCell | TagEnd::Heading(_)) => {
                    plain.push(' ')
                }
                _ => {}
            }
        }
    }
    if !is_block {
        return None;
    }
    let line_of = |at: usize| src.as_bytes()[..at.min(src.len())].iter().filter(|&&c| c == b'\n').count() + 1;
    let block = |exact| Located {
        first_line: line_of(a),
        last_line: line_of(b.saturating_sub(1).max(a)),
        heading: heading.clone(),
        exact,
    };
    // White space collapsed, with each kept character's place in `plain`.
    let (norm, map) = collapse(&plain);
    let (q, _) = collapse(quote.trim());
    if q.is_empty() {
        return Some(block(false));
    }
    let mut found: Vec<usize> = norm.match_indices(&q).map(|(i, _)| i).collect();
    if found.is_empty() {
        return Some(block(false));
    }
    if let Some(h) = hint {
        found.sort_by_key(|&i| map.get(i).copied().unwrap_or(0).abs_diff(h));
    }
    let start = map[found[0]];
    let end = map[(found[0] + q.len()).saturating_sub(1).min(map.len() - 1)];
    let to_src = |p: usize| {
        let i = pieces.partition_point(|(s, _)| *s <= p).saturating_sub(1);
        pieces.get(i).map_or(ba, |(s, r)| (r.start + (p - s)).min(r.end.saturating_sub(1)).max(r.start))
    };
    Some(Located {
        first_line: line_of(off + to_src(start)),
        last_line: line_of(off + to_src(end)),
        heading,
        exact: true,
    })
}

/// `s` with runs of white space as one space, and for each byte of the result, the byte of `s` it came from.
fn collapse(s: &str) -> (String, Vec<usize>) {
    let mut out = String::with_capacity(s.len());
    let mut map = Vec::with_capacity(s.len());
    let mut space = false;
    for (i, ch) in s.char_indices() {
        if ch.is_whitespace() {
            if !space && !out.is_empty() {
                out.push(' ');
                map.push(i);
            }
            space = true;
            continue;
        }
        space = false;
        let mut buf = [0u8; 4];
        for _ in ch.encode_utf8(&mut buf).bytes() {
            map.push(i);
        }
        out.push(ch);
    }
    if out.ends_with(' ') {
        out.pop();
        map.pop();
    }
    (out, map)
}

/// Finds the text of the first `<tag ...>…</tag>`, case-insensitively.
fn element_text(html: &str, tag: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let open = lower.find(&format!("<{tag}"))?;
    let gt = open + lower[open..].find('>')? + 1;
    let close = gt + lower[gt..].find(&format!("</{tag}"))?;
    Some(decode_entities(html[gt..close].trim())).filter(|s| !s.is_empty())
}

fn decode_entities(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&")
}

/// The `content` of `<meta name="description">`.
fn meta_description(html: &str) -> Option<String> {
    meta_named(html, "description")
}

/// The `content` of `<meta name="<name>">`.
fn meta_named(html: &str, name: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut from = 0;
    while let Some(p) = lower[from..].find("<meta") {
        let at = from + p;
        let end = at + lower[at..].find('>')?;
        let tag = &lower[at..end];
        if tag.contains(&format!("name=\"{name}\"")) || tag.contains(&format!("name='{name}'")) {
            let raw = &html[at..end];
            let lraw = &lower[at..end];
            let c = lraw.find("content=")? + "content=".len();
            let q = raw[c..].chars().next()?;
            if q == '"' || q == '\'' {
                let rest = &raw[c + 1..];
                let close = rest.find(q)?;
                return Some(decode_entities(rest[..close].trim())).filter(|s| !s.is_empty());
            }
            return None;
        }
        from = end;
    }
    None
}

/// The values of `src=` and `href=` attributes (and `url(...)` in styles), for checking local files.
pub(crate) fn references(html: &str) -> Vec<String> {
    let mut out = vec![];
    let lower = html.to_ascii_lowercase();
    for attr in ["src=", "href="] {
        let mut from = 0;
        while let Some(p) = lower[from..].find(attr) {
            let at = from + p;
            // Only a whole attribute name: `data-src=` and `xhref=` don't count.
            let before = lower[..at].chars().last();
            from = at + attr.len();
            if !matches!(before, Some(c) if c.is_whitespace()) {
                continue;
            }
            let rest = &html[from..];
            let value = match rest.chars().next() {
                Some(q @ ('"' | '\'')) => rest[1..].split(q).next().unwrap_or_default(),
                _ => rest.split(|c: char| c.is_whitespace() || c == '>').next().unwrap_or_default(),
            };
            out.push(decode_entities(value));
        }
    }
    let mut from = 0;
    while let Some(p) = lower[from..].find("url(") {
        let at = from + p + 4;
        from = at;
        if let Some(close) = html[at..].find(')') {
            out.push(html[at..at + close].trim().trim_matches(['"', '\'']).to_string());
        }
    }
    out
}

/// Checks an `index.html` mock-up: its title, summary and anything that would need a script or another site.
pub fn html(src: &str, space: &Path, page: &Path) -> Rendered {
    let mut problems = vec![];
    let lower = src.to_ascii_lowercase();
    let title = element_text(src, "title");
    if title.is_none() {
        problems.push(Problem::new("The mock-up has no <title>: it's the page's name in the list."));
    }
    if lower.contains("<script") {
        problems.push(Problem::new("The mock-up has a <script>, which never runs here: use HTML and CSS only."));
    }
    if has_event_handler(&lower) {
        problems.push(Problem::new("The mock-up has an on…= attribute (a script), which never runs here."));
    }
    if has_rel_opener(&lower) {
        problems.push(Problem::new(
            "The mock-up has a rel=\"opener\" link, which lets the site it opens change this page: remove it.",
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for r in references(src) {
        if !seen.insert(r.clone()) {
            continue;
        }
        let l = r.trim().to_ascii_lowercase();
        if l.starts_with("javascript:") {
            problems.push(Problem::new("The mock-up has a javascript: link, which never runs here."));
            continue;
        }
        if l.starts_with("data:") {
            continue;
        }
        match classify(&r, page) {
            Dest::External if l.starts_with("http") && !l.starts_with("#") => {
                // Links to other sites are fine; files loaded from them aren't. We can't tell which an href is for
                // a <link rel=stylesheet>, so flag stylesheets, fonts and images by extension.
                if is_asset(&l) {
                    problems.push(Problem::new(format!(
                        "The mock-up loads {r} from another site, which is blocked: put the file in the page's folder."
                    )));
                }
            }
            Dest::External => {}
            Dest::Local(rel) => {
                check_local(space, &rel, "file", &r, is_image(&l), &mut problems);
            }
            Dest::Outside => {
                problems.push(Problem::new(format!("The mock-up refers to {r}, outside your pages folder.")))
            }
            Dest::Refused => problems.push(Problem::new(format!("The mock-up refers to {r}, which isn't allowed."))),
        }
    }
    let mut front = meta_named(src, "fleetlayer-session")
        .map(|v| Front { session: meta_session(&v), chat_off: false })
        .unwrap_or_default();
    front.chat_off = meta_named(src, "fleetlayer-chat").is_some_and(|v| matches!(v.trim(), "off" | "false" | "no"));
    Rendered { kind: Kind::Html, title, summary: meta_description(src), body: String::new(), problems, front }
}

/// The address in `<meta name="fleetlayer-session">`: `<tab>@<node>`, maybe followed by a session ID. A tab's name
/// can hold spaces (`fleetlayer architecture@agents`), so the address ends at the first space after its last `@`.
fn meta_session(v: &str) -> Option<String> {
    let v = v.trim();
    let end = match v.rfind('@') {
        Some(at) => v[at..].find(char::is_whitespace).map_or(v.len(), |i| at + i),
        None => v.find(char::is_whitespace).unwrap_or(v.len()),
    };
    Some(v[..end].to_string()).filter(|s| !s.is_empty())
}

/// The files inside the page's folder that `src` refers to (Markdown links and images; `src=`, `href=` and `url()` in
/// HTML, SVG and CSS), relative to the page's folder. `at` is the folder of the file `src` came from, relative to the
/// space; `page` is the page's folder, relative to the space.
pub fn local_refs(src: &str, kind: RefKind, at: &Path, page: &Path) -> Vec<PathBuf> {
    let dests: Vec<String> = match kind {
        RefKind::Markdown => {
            let (_, off) = split_front(src);
            Parser::new_ext(&src[off..], options())
                .filter_map(|e| match e {
                    Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => {
                        Some(dest_url.to_string())
                    }
                    _ => None,
                })
                .collect()
        }
        RefKind::Html => references(src),
    };
    dests
        .iter()
        .filter_map(|d| match classify(d, at) {
            Dest::Local(rel) => rel.strip_prefix(page).ok().map(Path::to_path_buf),
            _ => None,
        })
        .filter(|r| !r.as_os_str().is_empty())
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefKind {
    Markdown,
    /// HTML, SVG or CSS: anything `references` reads.
    Html,
}

pub(crate) fn has_event_handler(lower: &str) -> bool {
    let b = lower.as_bytes();
    let mut i = 0;
    while let Some(p) = lower[i..].find(" on") {
        let at = i + p + 3;
        let mut j = at;
        while j < b.len() && b[j].is_ascii_alphabetic() {
            j += 1;
        }
        if j > at && j < b.len() {
            let mut k = j;
            while k < b.len() && b[k] == b' ' {
                k += 1;
            }
            if k < b.len() && b[k] == b'=' {
                // Only inside a tag: the last '<' before it comes after the last '>'.
                let lt = lower[..at].rfind('<');
                let gt = lower[..at].rfind('>');
                if lt.is_some() && (gt.is_none() || lt > gt) {
                    return true;
                }
            }
        }
        i = at;
    }
    false
}

/// Whether a tag in `lower` (the page in lower case) has a `rel` naming `opener` among its words (sc-12823). A link
/// opened in a new tab gets no `window.opener` unless it asks for one, and with it the site it opens could send the
/// mock-up's frame elsewhere. `noopener` and `noreferrer` are other words, never this one. It's a hint to the page's
/// author (the frame's sandbox is the control): `rel=opener` inside another attribute's value is flagged too.
pub(crate) fn has_rel_opener(lower: &str) -> bool {
    let b = lower.as_bytes();
    let mut i = 0;
    while let Some(p) = lower[i..].find("rel") {
        let at = i + p;
        i = at + 3;
        // An attribute of its own: after a space (a tab or line break too) or straight after another attribute's closing
        // quote, which browsers read the same way, and inside a tag.
        if at == 0 || !(b[at - 1].is_ascii_whitespace() || matches!(b[at - 1], b'"' | b'\'')) {
            continue;
        }
        let (lt, gt) = (lower[..at].rfind('<'), lower[..at].rfind('>'));
        if lt.is_none() || gt > lt {
            continue;
        }
        let mut k = i;
        while k < b.len() && b[k].is_ascii_whitespace() {
            k += 1;
        }
        if b.get(k) != Some(&b'=') {
            continue;
        }
        k += 1;
        while k < b.len() && b[k].is_ascii_whitespace() {
            k += 1;
        }
        let value = match b.get(k) {
            Some(&q @ (b'"' | b'\'')) => {
                let rest = &lower[k + 1..];
                &rest[..rest.find(q as char).unwrap_or(rest.len())]
            }
            _ => {
                let rest = &lower[k..];
                &rest[..rest.find(|c: char| c.is_ascii_whitespace() || c == '>').unwrap_or(rest.len())]
            }
        };
        if value.split_ascii_whitespace().any(|w| w == "opener") {
            return true;
        }
    }
    false
}

fn ext(l: &str) -> &str {
    let path = l.split(['#', '?']).next().unwrap_or_default();
    path.rsplit_once('.').map(|(_, e)| e).unwrap_or_default()
}

fn is_image(l: &str) -> bool {
    matches!(ext(l), "jpg" | "jpeg" | "png" | "gif" | "webp" | "avif" | "svg")
}

pub(crate) fn is_asset(l: &str) -> bool {
    is_image(l) || matches!(ext(l), "css" | "woff" | "woff2" | "ttf" | "otf" | "js")
}

/// The largest `index.md` or `index.html` read, and the largest stylesheet or HTML file read for its references.
pub const MAX_SOURCE: u64 = 4 * 1024 * 1024;

/// Renders whatever is in a page's folder. Neither the folder nor its `index.md` or `index.html` is read through a
/// symbolic link: an agent that could write the space could otherwise show a file only the pages service reads (its
/// keys, its state).
pub fn page(space: &Path, page: &Path) -> Rendered {
    let folder = page.to_string_lossy();
    let read = |name: &str| crate::space::read_beneath(space, &format!("{folder}/{name}"), MAX_SOURCE);
    if let Some(src) = read("index.md") {
        return markdown(&src, space, page);
    }
    if let Some(src) = read("index.html") {
        return html(&src, space, page);
    }
    empty()
}

/// A folder with no page in it.
pub fn empty() -> Rendered {
    Rendered {
        kind: Kind::Empty,
        title: None,
        summary: None,
        body: String::new(),
        problems: vec![Problem::new("The folder has neither index.md nor index.html.")],
        front: Front::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn space() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("p/img")).unwrap();
        std::fs::write(d.path().join("p/img/a.jpg"), b"x").unwrap();
        std::fs::write(d.path().join("p/img/b.jpg"), b"x").unwrap();
        std::fs::create_dir_all(d.path().join("other")).unwrap();
        d
    }

    fn md(src: &str) -> Rendered {
        let d = space();
        markdown(src, d.path(), Path::new("p"))
    }

    #[test]
    fn the_title_and_summary_come_from_the_first_heading_and_paragraph() {
        let r = md("# Signing QA\n\nWhat this shows,\nfrom today.\n\n## Desktop\n\nText.\n");
        assert_eq!(r.title.as_deref(), Some("Signing QA"));
        assert_eq!(r.summary.as_deref(), Some("What this shows, from today."));
        assert!(r.problems.is_empty(), "{:?}", r.problems);
        assert!(!r.body.contains("Signing QA"));
        assert!(!r.body.contains("What this shows"));
        assert!(r.body.contains(">Desktop</h2>"));
    }

    #[test]
    fn a_missing_title_and_summary_are_problems() {
        let r = md("Just text.\n");
        assert!(r.title.is_none());
        assert!(r.problems[0].message.contains("title"));
        let r = md("# T\n\n## Straight to a heading\n");
        assert!(r.summary.is_none());
        assert!(r.problems.iter().any(|p| p.message.contains("summary")));
    }

    /// An image line pointing at audio or video plays in place: audio lines together are a column of labelled
    /// players, a video is a figure, neither plays by itself, and inside a sentence either is a plain link (sc-12387).
    #[test]
    fn audio_and_video_lines_become_players() {
        let d = space();
        for f in ["calm.mp3", "bright.m4a"] {
            std::fs::write(d.path().join("p").join(f), b"x").unwrap();
        }
        // A video over the images' 5 MB cap is fine: the cap is for images.
        std::fs::File::create(d.path().join("p").join("demo.mp4")).unwrap().set_len(MAX_IMAGE + 1).unwrap();
        let src = "# Voices\n\nPick one.\n\n![Calm & slow](calm.mp3)\n![Bright](bright.m4a)\n\n\
            ![The demo](demo.mp4)\n\nOr hear [it](calm.mp3) and ![this one](bright.m4a) inline.\n";
        let r = markdown(src, d.path(), Path::new("p"));
        assert!(r.problems.is_empty(), "{:?}", r.problems);
        let b = &r.body;
        assert!(b.contains(r#"<div data-src="#) && b.contains(r#" class="players"><figure class="player"><figcaption>Calm &amp; slow</figcaption><audio controls preload="metadata" src="calm.mp3?v="#), "{b}");
        assert_eq!(b.matches("<audio controls").count(), 2, "{b}");
        assert!(b.contains(r#"aria-label="Bright""#), "{b}");
        assert!(
            b.contains(r#"<figure data-src="#)
                && b.contains(
                    r#" class="single video"><video controls playsinline preload="metadata" src="demo.mp4?v="#
                ),
            "{b}"
        );
        assert!(b.contains(r#"<figcaption>The demo</figcaption><a class="btn btn-sm save" href="demo.mp4?v="#), "{b}");
        assert!(!b.contains("autoplay") && !b.contains("<img"), "{b}");
        assert!(b.contains(r#" and <a href="bright.m4a?v="#) && b.contains(r#"">this one</a> inline."#), "{b}");
        assert_eq!(media_kind("clip.MOV?v=3"), Some(Media::Video));
        // One that isn't the page's own is its caption's text: no player, no image, no link to where it points.
        for dest in ["javascript:alert(1)", "https://example.com/a.mp3", "../../outside.mp3", "/etc/a.jpg"] {
            let r = markdown(
                &format!("# T\n\nS.\n\nHear ![the clip]({dest}) now.\n\n![Alone]({dest})\n"),
                d.path(),
                Path::new("p"),
            );
            assert!(!r.problems.is_empty(), "{dest}");
            assert!(
                !r.body.contains(dest)
                    && !r.body.contains("<a ")
                    && !r.body.contains("<audio")
                    && !r.body.contains("<img"),
                "{dest}: {}",
                r.body
            );
            assert!(r.body.contains("Hear the clip now.") && r.body.contains("Alone"), "{dest}: {}", r.body);
        }
        assert_eq!(media_kind("a.jpg"), None);
    }

    #[test]
    fn consecutive_images_make_a_gallery_with_captions() {
        let r = md("# T\n\nS.\n\n![Light](img/a.jpg)\n![Dark](img/b.jpg)\n");
        assert!(r.body.contains(r#" class="gallery">"#), "{}", r.body);
        assert_eq!(r.body.matches(r#"<figure class="shot">"#).count(), 2);
        assert!(r.body.contains("<figcaption>Light</figcaption>"));
        assert!(r.body.contains(r#"<a class="lb" href="img/a.jpg?v="#), "{}", r.body);
        assert!(r.problems.is_empty(), "{:?}", r.problems);
    }

    #[test]
    fn a_figure_carries_its_image_size_so_its_space_is_kept_while_it_loads() {
        let d = space();
        // A PNG's signature and header chunk: 390 wide, 844 high.
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13];
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&390u32.to_be_bytes());
        png.extend_from_slice(&844u32.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        std::fs::write(d.path().join("p/img/phone.png"), png).unwrap();
        let r = markdown("# T\n\nS.\n\n![Phone](img/phone.png)\n", d.path(), Path::new("p"));
        assert!(r.body.contains(r#" width="390" height="844" "#), "{}", r.body);
        // An image whose size can't be read is shown as before, without one.
        let r = markdown("# T\n\nS.\n\n![One](img/a.jpg)\n", d.path(), Path::new("p"));
        assert!(!r.body.contains(" width="), "{}", r.body);
    }

    #[test]
    fn an_image_on_its_own_is_a_single_figure_and_inline_stays_inline() {
        let r = md("# T\n\nS.\n\n![One](img/a.jpg)\n\nSee ![tiny](img/b.jpg) here.\n");
        assert!(r.body.contains(r#" class="single">"#));
        let d = space();
        let v = file_version(&std::fs::metadata(d.path().join("p/img/b.jpg")).unwrap());
        let r = markdown("# T\n\nS.\n\nSee ![tiny](img/b.jpg) here.\n", d.path(), Path::new("p"));
        assert!(
            r.body.contains(&format!(
                r#">See <a class="lb" href="img/b.jpg?v={v}"><img src="img/b.jpg?v={v}" alt="tiny" />"#
            )),
            "{}",
            r.body
        );
    }

    #[test]
    fn links_to_the_page_s_files_carry_a_version_that_changes_with_the_file() {
        let d = space();
        let src = "# T\n\nS.\n\n![A](img/a.jpg)\n![B](img/b.jpg)\n\n[shot](img/a.jpg#top) [q](img/a.jpg?x=1) [other](../other/)\n";
        let before = markdown(src, d.path(), Path::new("p"));
        let v = file_version(&std::fs::metadata(d.path().join("p/img/a.jpg")).unwrap());
        assert!(before.body.contains(&format!(r#"src="img/a.jpg?v={v}""#)), "{}", before.body);
        assert!(before.body.contains(&format!(r#"href="img/a.jpg?v={v}#top""#)), "{}", before.body);
        assert!(before.body.contains(&format!(r#"href="img/a.jpg?x=1&amp;v={v}""#)), "{}", before.body);
        // A folder is another page: no version.
        assert!(before.body.contains(r#"href="../other/""#), "{}", before.body);
        // Same name, new contents: a new URL for that file only.
        std::fs::write(d.path().join("p/img/a.jpg"), b"a new screenshot").unwrap();
        let after = markdown(src, d.path(), Path::new("p"));
        let v2 = file_version(&std::fs::metadata(d.path().join("p/img/a.jpg")).unwrap());
        assert_ne!(v, v2);
        assert!(after.body.contains(&format!(r#"src="img/a.jpg?v={v2}""#)), "{}", after.body);
        assert!(!after.body.contains(&format!("img/a.jpg?v={v}")), "{}", after.body);
        let vb = file_version(&std::fs::metadata(d.path().join("p/img/b.jpg")).unwrap());
        assert!(before.body.contains(&format!("img/b.jpg?v={vb}")));
        assert!(after.body.contains(&format!("img/b.jpg?v={vb}")));
        // A missing file isn't versioned.
        let r = markdown("# T\n\nS.\n\n![gone](img/nope.jpg)\n", d.path(), Path::new("p"));
        assert!(r.body.contains(r#"src="img/nope.jpg""#), "{}", r.body);
    }

    #[test]
    fn a_version_goes_before_the_fragment() {
        assert_eq!(with_version("a.jpg", "1"), "a.jpg?v=1");
        assert_eq!(with_version("a.jpg?x=2", "1"), "a.jpg?x=2&v=1");
        assert_eq!(with_version("a.pdf#page=2", "1"), "a.pdf?v=1#page=2");
    }

    #[test]
    fn raw_html_is_shown_as_text_and_flagged() {
        let r = md("# T\n\nS.\n\n<script>alert(1)</script>\n\nHi <b>there</b>.\n");
        assert!(!r.body.contains("<script>"));
        assert!(r.body.contains("&lt;script&gt;"));
        assert!(!r.body.contains("<b>"));
        assert!(r.problems.iter().any(|p| p.message.contains("raw HTML")));
    }

    #[test]
    fn unsafe_links_are_neutralised() {
        let r = md("# T\n\nS.\n\n[x](javascript:alert(1)) [y](data:text/html,hi) [z](//evil.example/)\n");
        assert!(!r.body.contains("javascript:"));
        assert!(!r.body.contains("data:text"));
        assert!(!r.body.contains("//evil"));
        assert_eq!(r.problems.len(), 3, "{:?}", r.problems);
    }

    #[test]
    fn broken_and_escaping_paths_are_problems() {
        let r = md("# T\n\nS.\n\n![gone](img/nope.jpg)\n\n[up](../../etc/passwd) [ok](../other/) [hidden](.secret)\n");
        let m: Vec<_> = r.problems.iter().map(|p| p.message.as_str()).collect();
        assert!(m.iter().any(|p| p.contains("img/nope.jpg") && p.contains("isn't in")), "{m:?}");
        assert!(m.iter().any(|p| p.contains("outside your pages folder")), "{m:?}");
        assert!(m.iter().any(|p| p.contains("hidden")), "{m:?}");
        assert!(!m.iter().any(|p| p.contains("../other/")), "{m:?}");
    }

    #[test]
    fn external_images_are_flagged_and_safe_links_pass() {
        let r = md(
            "# T\n\nS.\n\n![x](https://example.com/a.png)\n\n[site](https://example.com) [mail](mailto:a@b.c) [top](#t)\n",
        );
        assert_eq!(r.problems.len(), 1, "{:?}", r.problems);
        assert!(r.body.contains(r#"href="https://example.com""#));
    }

    #[test]
    fn callouts_tables_and_task_lists_render() {
        let r = md("# T\n\nS.\n\n> [!WARNING]\n> Careful.\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n- [x] done\n");
        assert!(r.body.contains("markdown-alert-warning"), "{}", r.body);
        assert!(r.body.contains("<table data-src="));
        assert!(r.body.contains("checkbox"));
    }

    #[test]
    fn mock_ups_are_checked_for_scripts_titles_and_files() {
        let d = space();
        let r = html(
            r#"<html><head><title>Editor &amp; mock</title><meta name="description" content="Two layouts.">
            <link rel="stylesheet" href="style.css"><link rel="stylesheet" href="https://cdn.example/x.css"></head>
            <body onload="x()"><script>1</script><img src="img/a.jpg"><a href="javascript:x()">x</a>
            <div data-src="nothing"></div></body></html>"#,
            d.path(),
            Path::new("p"),
        );
        assert_eq!(r.title.as_deref(), Some("Editor & mock"));
        assert_eq!(r.summary.as_deref(), Some("Two layouts."));
        let m: Vec<_> = r.problems.iter().map(|p| p.message.as_str()).collect();
        assert!(m.iter().any(|p| p.contains("<script>")), "{m:?}");
        assert!(m.iter().any(|p| p.contains("on…=")), "{m:?}");
        assert!(m.iter().any(|p| p.contains("javascript:")), "{m:?}");
        assert!(m.iter().any(|p| p.contains("style.css") && p.contains("isn't in")), "{m:?}");
        assert!(m.iter().any(|p| p.contains("cdn.example")), "{m:?}");
        assert!(!m.iter().any(|p| p.contains("img/a.jpg")), "{m:?}");
        assert!(!m.iter().any(|p| p.contains("nothing")), "{m:?}");
    }

    /// Bare web addresses become links as on GitHub (sc-8810): trailing punctuation and an unmatched `)` stay out,
    /// `www.` gets `http://`, and nothing in code, in a link already, or with another scheme becomes one.
    #[test]
    fn bare_addresses_become_links_as_on_github() {
        let links = |s: &str| {
            fleetlayer_web::markdown::bare_links(s)
                .into_iter()
                .map(|(a, b, h)| (s[a..b].to_string(), h))
                .collect::<Vec<_>>()
        };
        let one = |s: &str, text: &str, href: &str| assert_eq!(links(s), [(text.to_string(), href.to_string())], "{s}");
        one(
            "see https://github.com/o/r/pull/340",
            "https://github.com/o/r/pull/340",
            "https://github.com/o/r/pull/340",
        );
        one("It's at https://example.com/a.", "https://example.com/a", "https://example.com/a");
        one("Done (https://example.com/x).", "https://example.com/x", "https://example.com/x");
        one(
            "https://en.wikipedia.org/wiki/Rust_(programming_language))",
            "https://en.wikipedia.org/wiki/Rust_(programming_language)",
            "https://en.wikipedia.org/wiki/Rust_(programming_language)",
        );
        one("go to www.example.com, then", "www.example.com", "http://www.example.com");
        one("HTTP://Example.com/Q?a=1&b=2!", "HTTP://Example.com/Q?a=1&b=2", "HTTP://Example.com/Q?a=1&b=2");
        one("http://localhost:5150/mcp", "http://localhost:5150/mcp", "http://localhost:5150/mcp");
        for none in [
            "javascript:alert(1)",
            "xhttps://example.com",
            "https://",
            "www.",
            "mailto:a@b.c",
            "data:text/html,x",
            "https://-/../",
        ] {
            assert!(links(none).is_empty(), "{none}: {:?}", links(none));
        }
        one("https://exa mple", "https://exa", "https://exa");
        assert_eq!(
            links("a https://a.io b http://b.io/c"),
            [("https://a.io".into(), "https://a.io".into()), ("http://b.io/c".into(), "http://b.io/c".into())]
        );

        let d = space();
        let src = "# T\n\nSummary https://s.example/1.\n\nPR: https://github.com/o/r/pull/340, and `https://code.example` and [x](https://linked.example/) and <https://angle.example> and javascript:alert(1)\n\n```\nhttps://block.example\n```\n";
        let r = markdown(src, d.path(), Path::new("p"));
        assert!(
            r.body.contains(r#"<a href="https://github.com/o/r/pull/340">https://github.com/o/r/pull/340</a>,"#),
            "{}",
            r.body
        );
        assert!(r.body.contains("<code>https://code.example</code>"), "{}", r.body);
        assert!(r.body.contains(r#"<a href="https://linked.example/">x</a>"#), "{}", r.body);
        assert_eq!(r.body.matches("angle.example").count(), 2, "one link, not two: {}", r.body);
        assert!(
            !r.body.contains(r#"href="https://block.example"#) && r.body.contains("https://block.example"),
            "{}",
            r.body
        );
        assert!(!r.body.contains("href=\"javascript"), "{}", r.body);
        assert_eq!(r.summary.as_deref(), Some("Summary https://s.example/1."));
        assert!(r.problems.is_empty(), "{:?}", r.problems);

        let h = chat_html("Merged: https://github.com/o/r/pull/340. Not `https://c.example`.");
        assert!(h.contains(r#"<a href="https://github.com/o/r/pull/340">https://github.com/o/r/pull/340</a>."#), "{h}");
        assert!(h.contains("<code>https://c.example</code>"), "{h}");
    }

    /// A link asking for `window.opener` is a problem (sc-12823); `noopener`, `noreferrer`, `data-rel`, a `rel` in the
    /// page's text, and `rel="stylesheet"` are not.
    #[test]
    fn a_link_asking_for_its_opener_is_a_problem() {
        for bad in [
            r#"<a href="https://x.example/" target="_blank" rel="opener">x</a>"#,
            "<a href=https://x.example/ rel=opener>x</a>",
            "<a href=\"https://x.example/\"\n   REL = 'noreferrer Opener'>x</a>",
            "<area rel=\"opener\" href=\"https://x.example/\">",
            r#"<a href="https://x.example/"rel="opener">x</a>"#,
        ] {
            assert!(has_rel_opener(&bad.to_ascii_lowercase()), "{bad}");
        }
        for fine in [
            r#"<a href="https://x.example/" target="_blank" rel="noopener noreferrer">x</a>"#,
            r#"<link rel="stylesheet" href="s.css"><p>rel="opener" in the text</p>"#,
            r#"<a data-rel="opener" href="x.html">x</a>"#,
        ] {
            assert!(!has_rel_opener(&fine.to_ascii_lowercase()), "{fine}");
        }
        let d = space();
        let r = html(r#"<title>M</title><a href="https://x.example/" rel="opener">x</a>"#, d.path(), Path::new("p"));
        assert!(r.problems.iter().any(|p| p.message.contains("rel=\"opener\"")), "{:?}", r.problems);
    }

    #[test]
    fn a_clean_mock_up_has_no_problems() {
        let d = space();
        let r = html("<title>M</title><p style=\"color:red\">Online now</p>", d.path(), Path::new("p"));
        assert!(r.problems.is_empty(), "{:?}", r.problems);
    }

    #[test]
    fn hidden_and_private_paths_are_not_servable() {
        assert!(servable(Path::new("p/img/a.jpg")));
        assert!(!servable(Path::new(".fleetlayer-space")));
        assert!(!servable(Path::new("p/.git/config")));
        assert!(!servable(Path::new("_drafts/x")));
        assert!(!servable(Path::new("../x")));
    }

    #[test]
    fn percent_encoded_paths_resolve() {
        assert_eq!(classify("img/my%20shot.jpg", Path::new("p")), Dest::Local(PathBuf::from("p/img/my shot.jpg")));
        assert_eq!(classify("a%2", Path::new("p")), Dest::Local(PathBuf::from("p/a%2")));
    }

    #[test]
    fn frontmatter_names_the_session_and_isnt_shown() {
        let src = "---\nsession: review@agents\nsession_id: \"4f0c-9a\"\nother: x\n---\n# T\n\nS.\n\nBody.\n";
        let r = md(src);
        assert_eq!(r.front.session.as_deref(), Some("review@agents"));
        assert_eq!(r.title.as_deref(), Some("T"), "the title is the first line after the frontmatter");
        assert!(r.problems.is_empty(), "{:?}", r.problems);
        assert!(!r.body.contains("review@agents"));
        // No closing line: not frontmatter.
        assert_eq!(split_front("---\nsession: a@b\n# T\n").1, 0);
        let h = html(
            "<title>M</title><meta name=\"fleetlayer-session\" content=\"mock@laptop abc-1\">",
            Path::new("/x"),
            Path::new("p"),
        );
        assert_eq!(h.front.session.as_deref(), Some("mock@laptop"));
        // A tab's name can hold spaces.
        for (content, want) in [
            ("fleetlayer architecture@agents", "fleetlayer architecture@agents"),
            ("ds seo / aeo@agents-box-2 abc-1", "ds seo / aeo@agents-box-2"),
        ] {
            let src = format!("<title>M</title><meta name=\"fleetlayer-session\" content=\"{content}\">");
            let h = html(&src, Path::new("/x"), Path::new("p"));
            assert_eq!(h.front.session.as_deref(), Some(want));
        }
    }

    #[test]
    fn every_top_level_block_carries_its_place_in_the_file() {
        let src = "---\nsession: a@b\n---\n# T\n\nS.\n\n## Part\n\nOne **two** three.\n\n---\n\n- a\n- b\n";
        let r = md(src);
        let spans: Vec<(usize, usize)> = r
            .body
            .match_indices("data-src=\"")
            .map(|(i, m)| {
                let rest = &r.body[i + m.len()..];
                let v = &rest[..rest.find('"').unwrap()];
                let (a, b) = v.split_once('-').unwrap();
                (a.parse().unwrap(), b.parse().unwrap())
            })
            .collect();
        assert_eq!(spans.len(), 4, "{}", r.body);
        assert!(src[spans[0].0..spans[0].1].starts_with("## Part"));
        assert!(src[spans[1].0..spans[1].1].starts_with("One **two**"));
        assert!(src[spans[3].0..spans[3].1].starts_with("- a"));
    }

    #[test]
    fn a_quote_is_found_in_its_block_across_markdown_marks() {
        let src = "# T\n\nS.\n\n## The answers\n\nToday every **MFA** method\nis good. And [a link](https://x.example) here.\n\nOther.\n";
        let r = md(src);
        let span = r
            .body
            .match_indices("data-src=\"")
            .map(|(i, m)| {
                let rest = &r.body[i + m.len()..];
                let (a, b) = rest[..rest.find('"').unwrap()].split_once('-').unwrap();
                (a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap())
            })
            .find(|(a, _)| src[*a..].starts_with("Today"))
            .unwrap();
        let (a, b) = span;
        let at = locate(src, a, b, "every MFA method is good", None).unwrap();
        assert_eq!((at.first_line, at.last_line, at.exact), (7, 8, true));
        assert_eq!(at.heading.as_deref(), Some("The answers"));
        let at = locate(src, a, b, "a link here", None).unwrap();
        assert_eq!(at.first_line, 8);
        // Not found word for word: the block's place.
        let at = locate(src, a, b, "nowhere in it", None).unwrap();
        assert_eq!((at.first_line, at.last_line, at.exact), (7, 8, false));
        // A range that isn't a block of this file: the page changed.
        assert!(locate(src, a + 1, b, "every", None).is_none());
        assert!(locate(src, a, src.len() + 5, "every", None).is_none());
    }

    #[test]
    fn a_chat_reply_renders_without_html_scripts_or_images() {
        let h = chat_html(
            "Done: **bold** <script>x</script> [ok](https://a.example) [no](javascript:alert(1)) ![pic](https://t.example/p.png)",
        );
        assert!(h.contains("<strong>bold</strong>"));
        assert!(h.contains("&lt;script&gt;"));
        assert!(h.contains(r#"href="https://a.example""#));
        assert!(!h.contains("javascript:"));
        assert!(!h.contains("<img"));
        assert!(h.contains("[image: pic]"), "{h}");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_image_is_a_problem() {
        let d = space();
        std::os::unix::fs::symlink(d.path().join("p/img/a.jpg"), d.path().join("p/img/linked.jpg")).unwrap();
        let r = markdown("# T\n\nS.\n\n![x](img/linked.jpg)\n", d.path(), Path::new("p"));
        assert!(r.problems.iter().any(|p| p.message.contains("is a symbolic link")), "{:?}", r.problems);
    }
}
