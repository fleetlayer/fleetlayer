//! A Markdown page as an email (sc-12226): the same page, laid out for mail apps. Tables for layout and every style
//! written on its element, since most mail apps drop a style sheet; a dark-mode block for the apps that read one.
//! The page's own JPEG, PNG and GIF images go inside the email, up to [`MAX_INLINE_BYTES`]; any other image, and
//! any past that, becomes a link to the page. Links to the page's files and to other pages become full addresses.
//!
//! Fonts: Inter first, then a web-safe stack. Mail apps don't load Fleetlayer's faces, so a page's rule against
//! naming system fonts (`fleetlayer_web::check_page`) doesn't apply to an email: AGENTS.md says so where the rule is.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use base64::Engine;
use fleetlayer_protocol::ext::MailInline;
use pulldown_cmark::{CowStr, Event, Tag, TagEnd};

use crate::render::{self, Dest, block_end, esc};

/// The most an email's images may weigh, decoded (the mail plugin refuses more: Postmark takes 10 MB per message,
/// and base64 makes images a third bigger).
pub const MAX_INLINE_BYTES: u64 = 7 * 1024 * 1024;
/// The width of the email's text column, in pixels: images are shown no wider.
const COLUMN: usize = 536;

const SANS: &str = "Inter,'Helvetica Neue',Helvetica,Arial,sans-serif";
const DISPLAY: &str = "'Space Grotesk',Inter,'Helvetica Neue',Helvetica,Arial,sans-serif";
const MONO: &str = "'JetBrains Mono',Menlo,Consolas,monospace";

// The palette of web/fleetlayer.css, in hex (mail apps don't read oklch).
const PAPER: &str = "#f8fafd";
const SURFACE: &str = "#ffffff";
const SURFACE_2: &str = "#f1f4f7";
const INK: &str = "#192029";
const INK_2: &str = "#3c434c";
const INK_3: &str = "#60676f";
const RULE: &str = "#e0e3e8";
const ACCENT: &str = "#0061d8";
const WARN: &str = "#e19b34";
const BAD: &str = "#c52c2a";
const OK: &str = "#2e9052";

/// The same palette in dark mode, for the mail apps that read `prefers-color-scheme` (Apple Mail, Outlook on a Mac).
const DARK: &str = "@media (prefers-color-scheme: dark){\
.bg{background:#0d1116!important}.card{background:#14171d!important;border-color:#262a32!important}\
.t{color:#eceff2!important}.t2{color:#bdc1c7!important}.t3{color:#90969e!important}.a{color:#61a6ff!important}\
.rule{border-color:#262a32!important}.code{background:#1b1f27!important;color:#eceff2!important}}";

/// Who the email is from and where its page lives.
pub struct Opts<'a> {
    /// The space's address, ending in `/` (`https://pages.example/personal/`).
    pub space_url: &'a str,
    /// The session that sent it, as people see it (`qa on build-server`).
    pub sent_by: &'a str,
    /// Where the person turns page emails off, if anywhere.
    pub settings_url: Option<&'a str>,
    /// A subject in place of the page's title.
    pub subject: Option<&'a str>,
}

/// A page made into an email.
#[derive(Debug)]
pub struct Email {
    pub subject: String,
    pub text: String,
    pub html: String,
    pub inline: Vec<MailInline>,
    /// Images that are links to the page instead of inside the email, and why.
    pub linked: Vec<String>,
}

/// Page `folder` of the space at `root` as an email, or why it can't be one.
pub fn email(root: &Path, folder: &str, o: &Opts) -> Result<Email, String> {
    if !crate::space::valid_folder(folder) {
        return Err(format!("{folder:?} isn't a page's folder name"));
    }
    if crate::space::open_beneath(root, &format!("{folder}/index.html")).is_some() {
        return Err("a page made of HTML can't go as an email: send its link instead".into());
    }
    let src = crate::space::read_beneath(root, &format!("{folder}/index.md"), 1024 * 1024)
        .ok_or_else(|| format!("{folder} has no index.md (or it's over 1 MB)"))?;
    let page = PathBuf::from(folder);
    let p = render::parse(&src, root, &page);
    let title = p.title.clone().ok_or("the page has no title (`# Title` as its first line)")?;
    let page_url = format!("{}{folder}/", o.space_url);

    let mut b = Builder {
        root,
        page: &page,
        space_url: o.space_url,
        page_url: &page_url,
        files: &p.files,
        sizes: &p.sizes,
        cids: HashMap::new(),
        inline: vec![],
        linked: vec![],
        budget: MAX_INLINE_BYTES,
    };
    let events = &p.events[p.start..];
    let mut body = String::new();
    let mut i = 0;
    while i < events.len() {
        let j = block_end(events, i);
        body.push_str(&b.block(&events[i..j]));
        i = j;
    }
    let text = plain(&title, p.summary.as_deref(), events, &b, &page_url, o);
    let html = layout(&title, p.summary.as_deref(), &body, &page_url, o);
    Ok(Email { subject: o.subject.map_or(title, str::to_string), text, html, inline: b.inline, linked: b.linked })
}

/// `_fleetlayer.dev/pages/email`: a page the control plane allowed to go as an email, made into one. Links in it need
/// the site's own address (`base_url`).
pub fn serve(
    app: &crate::web::App,
    req: fleetlayer_protocol::link::PagesEmailServe,
) -> Result<fleetlayer_protocol::link::PagesEmailRendered, fleetlayer_protocol::rpc::RpcError> {
    use fleetlayer_protocol::rpc::RpcError;
    let cfg = app.spaces.get(&req.space).ok_or_else(|| RpcError::not_here(format!("no space {}", req.space)))?;
    let base = app.base_url.as_deref().ok_or_else(|| {
        RpcError::refused("this pages service has no address of its own (base_url), which an email's links need")
    })?;
    let space_url = format!("{}/{}/", base.trim_end_matches('/'), req.space);
    let o = Opts {
        space_url: &space_url,
        sent_by: &req.sent_by,
        settings_url: req.settings_url.as_deref(),
        subject: req.subject.as_deref(),
    };
    let e = email(&cfg.dir, &req.folder, &o).map_err(RpcError::refused)?;
    tracing::info!(space = %req.space, folder = %req.folder, caller = %req.caller, images = e.inline.len(),
        linked = e.linked.len(), "a page made into an email");
    Ok(fleetlayer_protocol::link::PagesEmailRendered {
        subject: e.subject,
        text: e.text,
        html: e.html,
        inline: e.inline,
        linked: e.linked,
    })
}

/// The email's HTML with each image's content ID swapped for the image itself, for a browser to show.
pub fn preview(e: &Email) -> String {
    let mut html = e.html.clone();
    for i in &e.inline {
        html = html.replace(&format!("cid:{}", i.cid), &format!("data:{};base64,{}", i.content_type, i.data));
    }
    html
}

struct Builder<'a> {
    root: &'a Path,
    page: &'a Path,
    space_url: &'a str,
    page_url: &'a str,
    files: &'a HashMap<String, PathBuf>,
    sizes: &'a HashMap<String, (usize, usize)>,
    /// Each image already inside the email, by its address in the page: the same image twice goes once.
    cids: HashMap<String, String>,
    inline: Vec<MailInline>,
    linked: Vec<String>,
    budget: u64,
}

impl Builder<'_> {
    /// A link's or image's address as a full one: a page's file or another page under the space's address.
    fn absolute(&self, dest: &str) -> String {
        match render::classify(dest, self.page) {
            Dest::Local(rel) => {
                let tail = dest.find(['?', '#']).map_or("", |i| &dest[i..]);
                let rel = rel.to_string_lossy();
                let slash = if dest.split(['?', '#']).next().unwrap_or_default().ends_with('/') { "/" } else { "" };
                format!("{}{rel}{slash}{tail}", self.space_url)
            }
            Dest::External if dest.starts_with('#') => format!("{}{dest}", self.page_url),
            _ => dest.to_string(),
        }
    }

    /// The image at `src` (an address in the page) inside the email: its content ID, or why it's a link instead.
    fn attach(&mut self, src: &str) -> Result<String, String> {
        if let Some(cid) = self.cids.get(src) {
            return Ok(cid.clone());
        }
        let rel = self.files.get(src).ok_or("it isn't one of the page's files")?;
        let name = rel.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let lower = name.to_ascii_lowercase();
        let content_type = match lower.rsplit('.').next() {
            Some("jpg" | "jpeg") => "image/jpeg",
            Some("png") => "image/png",
            Some("gif") => "image/gif",
            _ => return Err("mail apps show only JPEG, PNG and GIF".into()),
        };
        let (f, m) = crate::space::open_beneath(self.root, &rel.to_string_lossy()).ok_or("it couldn't be read")?;
        if m.len() > self.budget {
            return Err(format!("the email's images are limited to {} MB", MAX_INLINE_BYTES / (1024 * 1024)));
        }
        let mut bytes = Vec::with_capacity(m.len() as usize);
        f.take(self.budget).read_to_end(&mut bytes).map_err(|e| format!("it couldn't be read: {e}"))?;
        self.budget -= bytes.len() as u64;
        let safe: String =
            name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect();
        let cid = format!("img{}-{safe}", self.inline.len() + 1);
        self.inline.push(MailInline {
            cid: cid.clone(),
            content_type: content_type.into(),
            name: safe,
            data: base64::engine::general_purpose::STANDARD.encode(&bytes),
        });
        self.cids.insert(src.to_string(), cid.clone());
        Ok(cid)
    }

    /// An image as the email shows it: inside it at the column's width, or a link to it on the page.
    fn image(&mut self, src: &str, alt: &str) -> String {
        // Audio and video play on the page: an email gets a link to it, never the file attached.
        let attached = if crate::render::media_kind(src).is_some() {
            Err("it plays on the page".to_string())
        } else {
            self.attach(src)
        };
        match attached {
            Ok(cid) => {
                let (w, h) = self.sizes.get(src).copied().unwrap_or((COLUMN, 0));
                let width = w.min(COLUMN);
                let height = if h > 0 && w > 0 { format!(r#" height="{}""#, h * width / w) } else { String::new() };
                format!(
                    r#"<img src="cid:{cid}" alt="{alt}" width="{width}"{height} style="display:block;width:100%;max-width:{width}px;height:auto;border:1px solid {RULE};border-radius:8px" class="rule">"#,
                    alt = esc(alt),
                )
            }
            Err(why) => {
                let label = if alt.is_empty() { src.split(['?', '#']).next().unwrap_or(src) } else { alt };
                self.linked.push(format!("{label}: {why}"));
                format!(
                    r#"<a href="{href}" class="a" style="color:{ACCENT};text-decoration:underline">{label}</a> <span class="t3" style="color:{INK_3}">(on the page)</span>"#,
                    href = esc(&self.absolute(src)),
                    label = esc(label),
                )
            }
        }
    }

    /// One top-level block of the page, styled for mail apps.
    fn block(&mut self, events: &[Event]) -> String {
        // A paragraph of only images: each image in turn, its alt text as a caption.
        if let Some(Event::Start(Tag::Paragraph)) = events.first()
            && let Some(imgs) = render::only_images(&events[1..events.len() - 1])
        {
            let mut out = String::new();
            for img in imgs {
                out.push_str(&format!(
                    r#"<div class="t" style="margin:0 0 20px;font:15px/24px {SANS};color:{INK}">{}"#,
                    self.image(&img.src, &img.alt)
                ));
                if !img.alt.is_empty() && self.cids.contains_key(&img.src) {
                    out.push_str(&format!(
                        r#"<p class="t3" style="margin:8px 0 0;font:13px/18px {SANS};color:{INK_3}">{}</p>"#,
                        esc(&img.alt)
                    ));
                }
                out.push_str("</div>");
            }
            return out;
        }
        let mut evs: Vec<Event> = vec![];
        // Each open list item: whether it's a task, whose row it closes.
        let mut items: Vec<bool> = vec![];
        let mut i = 0;
        while i < events.len() {
            match &events[i] {
                Event::Start(Tag::Image { dest_url, .. }) => {
                    let mut alt = String::new();
                    i += 1;
                    while i < events.len() && !matches!(events[i], Event::End(TagEnd::Image)) {
                        if let Event::Text(t) | Event::Code(t) = &events[i] {
                            alt.push_str(t);
                        }
                        i += 1;
                    }
                    evs.push(Event::InlineHtml(CowStr::from(self.image(dest_url, &alt))));
                }
                Event::Start(Tag::Link { link_type, dest_url, title, id }) => {
                    evs.push(Event::Start(Tag::Link {
                        link_type: *link_type,
                        dest_url: CowStr::from(self.absolute(dest_url)),
                        title: title.clone(),
                        id: id.clone(),
                    }));
                }
                Event::Start(Tag::Item) => {
                    items.push(false);
                    evs.push(events[i].clone());
                }
                Event::End(TagEnd::Item) => {
                    // A task's row closes before its item does.
                    if items.pop() == Some(true) {
                        evs.push(Event::InlineHtml(CowStr::from(TASK_END)));
                    }
                    evs.push(events[i].clone());
                }
                Event::TaskListMarker(done) => {
                    // A row of two cells, the mark and the text, so a wrapped line starts under the text in every
                    // mail app (a negative text-indent doesn't hold in Outlook).
                    if let Some(task) = items.last_mut() {
                        *task = true;
                    }
                    let (mark, color) = if *done { ("&#10003;", OK) } else { ("&#9744;", INK_3) };
                    evs.push(Event::InlineHtml(CowStr::from(format!(
                        r#"<table data-task role="presentation" cellpadding="0" cellspacing="0"><tr><td width="20" valign="top" style="width:20px;font:600 15px/24px {SANS};color:{color}">{mark}</td><td valign="top" class="t" style="font:15px/24px {SANS};color:{INK}">"#
                    ))));
                }
                e => evs.push(e.clone()),
            }
            i += 1;
        }
        let mut html = String::new();
        pulldown_cmark::html::push_html(&mut html, evs.into_iter());
        // Raw HTML in the page comes through as text of its own: a paragraph of text here too.
        if !html.trim().is_empty() && !html.starts_with('<') {
            html = format!("<p>{}</p>\n", html.trim_end());
        }
        styled(&html)
    }
}

/// Where a task's row closes, until the data tables' wrappers are closed (`styled`). Markup a page's text can't
/// produce: its `<` is always escaped, raw HTML included.
const TASK_END: &str = "<!--task-end-->";

/// pulldown-cmark's plain tags with the email's styles written on them.
fn styled(html: &str) -> String {
    let text = format!("margin:0 0 16px;font:15px/24px {SANS};color:{INK}");
    let h = |size: u32, line: u32, font: &str| {
        format!(
            "margin:28px 0 12px;font-family:{font};font-size:{size}px;line-height:{line}px;font-weight:600;color:{INK}"
        )
    };
    let alert = |kind: &str, label: &str, color: &str| {
        (
            format!("<blockquote class=\"markdown-alert-{kind}\">"),
            format!(
                r#"<blockquote style="margin:0 0 16px;padding:12px 16px 1px;border-left:3px solid {color};background:{SURFACE_2};border-radius:0 8px 8px 0" class="code"><p class="t" style="margin:0 0 4px;font:600 13px/18px {SANS};color:{INK}">{label}</p>"#
            ),
        )
    };
    let mut out = html.to_string();
    // pulldown-cmark's own tags first, before the markup added below brings tags of its own.
    for (tag, style, class) in [
        ("p", text.clone(), "t"),
        ("h1", h(22, 28, DISPLAY), "t"),
        ("h2", h(19, 26, DISPLAY), "t"),
        ("h3", h(16, 22, DISPLAY), "t"),
        ("h4", h(15, 22, SANS), "t"),
        ("h5", h(15, 22, SANS), "t"),
        ("h6", h(15, 22, SANS), "t"),
        ("ul", format!("margin:0 0 16px;padding:0 0 0 22px;font:15px/24px {SANS};color:{INK}"), "t"),
        ("ol", format!("margin:0 0 16px;padding:0 0 0 22px;font:15px/24px {SANS};color:{INK}"), "t"),
        ("li", "margin:0 0 4px".to_string(), ""),
        (
            "blockquote",
            format!("margin:0 0 16px;padding:0 0 0 14px;border-left:3px solid {RULE};color:{INK_2}"),
            "rule t2",
        ),
        ("strong", "font-weight:600".to_string(), ""),
    ] {
        let attrs = if class.is_empty() {
            format!(r#" style="{style}""#)
        } else {
            format!(r#" class="{class}" style="{style}""#)
        };
        // Tags with attributes first: the plain ones, once styled, have attributes too.
        if tag != "blockquote" {
            // A blockquote with attributes is a callout, styled above.
            out = out.replace(&format!("<{tag} "), &format!("<{tag}{attrs} "));
        }
        out = out.replace(&format!("<{tag}>"), &format!("<{tag}{attrs}>"));
    }
    for (from, to) in [
        alert("note", "Note", ACCENT),
        alert("tip", "Tip", OK),
        alert("important", "Important", ACCENT),
        alert("warning", "Warning", WARN),
        alert("caution", "Caution", BAD),
    ] {
        out = out.replace(&from, &to);
    }
    let pre = format!(
        r#"<pre class="code" style="margin:0 0 16px;padding:12px 14px;background:{SURFACE_2};border-radius:8px;overflow-x:auto;font:13px/20px {MONO};color:{INK};white-space:pre-wrap;word-break:break-word"><code style="font:inherit">"#
    );
    out = out.replace("<pre><code>", &pre);
    while let Some(i) = out.find("<pre><code class=\"") {
        let end = out[i..].find("\">").map_or(out.len(), |e| i + e + 2);
        out.replace_range(i..end, &pre);
    }
    let code = format!(
        r#"<code class="code" style="padding:1px 5px;background:{SURFACE_2};border-radius:4px;font:13px {MONO};color:{INK}">"#
    );
    // Code inside a block keeps the block's look: only inline code gets the chip.
    out = out.replace("<code>", &code);
    let cell = |weight: u32| {
        format!(
            "padding:8px 10px;border-bottom:1px solid {RULE};font:{weight} 14px/20px {SANS};color:{INK};text-align:left;vertical-align:top"
        )
    };
    // A task's mark stands in for the bullet.
    out = out.replace(
        "<li style=\"margin:0 0 4px\"><table data-task",
        "<li style=\"margin:0 0 4px;list-style:none;margin-left:-18px\"><table data-task",
    );
    // A list item that holds paragraphs keeps them tight.
    out = out.replace(
        "<li style=\"margin:0 0 4px\">\n<p class=\"t\" style=\"margin:0 0 16px",
        "<li style=\"margin:0 0 4px\">\n<p class=\"t\" style=\"margin:0 0 4px",
    );
    out = out.replace(
        "<table>",
        r#"<div style="overflow-x:auto;margin:0 0 16px"><table role="table" cellpadding="0" cellspacing="0" style="border-collapse:collapse;width:100%">"#,
    );
    out = out.replace("</table>", "</table></div>");
    // A task's row isn't a data table: no wrapper to close.
    out = out.replace(TASK_END, "</td></tr></table>");
    for (tag, weight) in [("th", 600), ("td", 400)] {
        let style = cell(weight);
        out = out.replace(&format!("<{tag}>"), &format!(r#"<{tag} class="rule t" style="{style}">"#));
        out = out.replace(&format!("<{tag} style=\""), &format!(r#"<{tag} class="rule t" style="{style};"#));
    }
    out = out
        .replace("<hr />", &format!(r#"<hr class="rule" style="border:0;border-top:1px solid {RULE};margin:24px 0">"#));
    out = out.replace("<a href=", &format!(r#"<a class="a" style="color:{ACCENT};text-decoration:underline" href="#));
    out
}

/// The whole email around the page's body: title, summary, the body, one button to the page, and who sent it.
fn layout(title: &str, summary: Option<&str>, body: &str, page_url: &str, o: &Opts) -> String {
    let summary_html = summary.map_or(String::new(), |s| {
        format!(r#"<p class="t2" style="margin:0 0 24px;font:16px/24px {SANS};color:{INK_2}">{}</p>"#, esc(s))
    });
    let preheader = summary.map_or(String::new(), |s| {
        format!(r#"<div style="display:none;max-height:0;overflow:hidden;opacity:0">{}</div>"#, esc(s))
    });
    let stop = o.settings_url.map_or(String::new(), |u| {
        format!(
            r#" &middot; <a href="{}" class="t3" style="color:{INK_3};text-decoration:underline">Stop page emails</a>"#,
            esc(u)
        )
    });
    format!(
        r#"<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<meta name="color-scheme" content="light dark"><meta name="supported-color-schemes" content="light dark">
<title>{title}</title><style>{DARK}</style></head>
<body class="bg" style="margin:0;padding:0;background:{PAPER};-webkit-text-size-adjust:100%">{preheader}
<table role="presentation" class="bg" width="100%" cellpadding="0" cellspacing="0" style="background:{PAPER}"><tr><td align="center" style="padding:24px 12px">
<table role="presentation" width="100%" cellpadding="0" cellspacing="0" style="max-width:600px">
<tr><td class="card" style="background:{SURFACE};border:1px solid {RULE};border-radius:10px;padding:28px 24px 32px">
<h1 class="t" style="margin:0 0 8px;font-family:{DISPLAY};font-size:24px;line-height:30px;font-weight:600;color:{INK}">{title}</h1>
{summary_html}{body}
<table role="presentation" cellpadding="0" cellspacing="0" style="margin:8px 0 0"><tr><td style="border-radius:6px;background:{ACCENT}">
<a href="{url}" style="display:inline-block;padding:11px 20px;font:600 15px/20px {SANS};color:#ffffff;text-decoration:none;border-radius:6px">Open the page</a>
</td></tr></table>
</td></tr>
<tr><td class="t3" style="padding:16px 8px 0;font:13px/20px {SANS};color:{INK_3}">Sent by {by}{stop}</td></tr>
</table></td></tr></table></body></html>
"#,
        title = esc(title),
        url = esc(page_url),
        by = esc(o.sent_by),
    )
}

/// The email's plain-text part: the same words, links written after their text.
fn plain(title: &str, summary: Option<&str>, events: &[Event], b: &Builder, page_url: &str, o: &Opts) -> String {
    let mut s = format!("{title}\n\n");
    if let Some(sum) = summary {
        s.push_str(sum);
        s.push_str("\n\n");
    }
    let mut links: Vec<String> = vec![];
    let mut lists: Vec<Option<u64>> = vec![];
    for e in events {
        match e {
            Event::Text(t) | Event::Code(t) => s.push_str(t),
            Event::SoftBreak => s.push(' '),
            Event::HardBreak => s.push('\n'),
            Event::TaskListMarker(done) => s.push_str(if *done { "[x] " } else { "[ ] " }),
            Event::Start(Tag::List(start)) => lists.push(*start),
            Event::End(TagEnd::List(_)) => {
                lists.pop();
                if lists.is_empty() {
                    s.push('\n');
                }
            }
            Event::Start(Tag::Item) => {
                s.push_str(&"  ".repeat(lists.len().saturating_sub(1)));
                match lists.last_mut() {
                    Some(Some(n)) => {
                        s.push_str(&format!("{n}. "));
                        *n += 1;
                    }
                    _ => s.push_str("- "),
                }
            }
            Event::End(TagEnd::Item) => s.push('\n'),
            Event::Start(Tag::Link { dest_url, .. }) => links.push(b.absolute(dest_url)),
            Event::End(TagEnd::Link) => {
                if let Some(u) = links.pop() {
                    s.push_str(&format!(" ({u})"));
                }
            }
            Event::Start(Tag::Image { .. }) => s.push_str("[Image: "),
            Event::End(TagEnd::Image) => s.push(']'),
            Event::End(TagEnd::Paragraph) if lists.is_empty() => s.push_str("\n\n"),
            Event::End(TagEnd::Heading(_) | TagEnd::CodeBlock | TagEnd::BlockQuote(_) | TagEnd::Table) => {
                s.push_str("\n\n")
            }
            Event::End(TagEnd::TableCell) => s.push_str("  "),
            Event::End(TagEnd::TableHead | TagEnd::TableRow) => s.push('\n'),
            _ => {}
        }
    }
    let mut out = s.trim_end().to_string();
    out.push_str(&format!("\n\nOpen the page: {page_url}\n\nSent by {}", o.sent_by));
    if let Some(u) = o.settings_url {
        out.push_str(&format!(". Stop page emails: {u}"));
    }
    out.push('\n');
    out
}

/// A made-up page with a screenshot, a table, a callout, a task list and an image that can't go inside an email,
/// written under `root/demo/`: what `email-preview --demo` shows, the same every time.
pub fn demo_page(root: &Path) -> std::io::Result<()> {
    let dir = root.join("demo/2026-11-28-signing-qa");
    std::fs::create_dir_all(dir.join("img"))?;
    std::fs::write(
        dir.join("index.md"),
        "# Signing flow: QA on the new editor\n\n\
What passed and what didn't on the staging build, desktop and phone. Ready for review.\n\n\
## Desktop\n\n\
- [x] Fields keep their place when the PDF zooms\n\
- [x] The signature box fits at 125%\n\
- [ ] The date field's picker opens off screen\n\n\
![The editor at full width](img/desktop.png)\n\n\
## Phone\n\n\
> [!NOTE]\n> Checked on a 390-pixel screen in light and dark.\n\n\
| Screen | Light | Dark |\n| --- | --- | --- |\n| Editor | Passed | Passed |\n| Sign | Passed | Date picker |\n\n\
The full run is in the [earlier QA page](../2026-11-27-signing-qa/) and the log is `qa/run-41.log`.\n\n\
![The flow as a diagram](img/flow.svg)\n",
    )?;
    std::fs::write(dir.join("img/desktop.png"), demo_png(1080, 640))?;
    std::fs::write(
        dir.join("img/flow.svg"),
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="400" height="120"><rect width="400" height="120" fill="#e8ecf4"/></svg>"##,
    )?;
    std::fs::create_dir_all(root.join("demo/2026-11-27-signing-qa"))?;
    std::fs::write(root.join("demo/2026-11-27-signing-qa/index.md"), "# Signing flow: first QA\n\nThe first run.\n")
}

/// A PNG of a made-up editor screen: a toolbar, a page and two fields, in the product's greys and blue.
fn demo_png(w: u32, h: u32) -> Vec<u8> {
    let rects: [(u32, u32, u32, u32, [u8; 3]); 6] = [
        (0, 0, w, h, [0xf1, 0xf4, 0xf7]),
        (0, 0, w, 56, [0xff, 0xff, 0xff]),
        (24, 16, 180, 24, [0xc9, 0xce, 0xd4]),
        (w / 2 - 260, 88, 520, h - 120, [0xff, 0xff, 0xff]),
        (w / 2 - 220, 140, 300, 36, [0xe3, 0xf0, 0xff]),
        (w / 2 - 220, 420, 220, 44, [0x00, 0x61, 0xd8]),
    ];
    let mut raw = Vec::with_capacity(((w * 3 + 1) * h) as usize);
    for y in 0..h {
        raw.push(0);
        for x in 0..w {
            let c = rects
                .iter()
                .rev()
                .find(|(rx, ry, rw, rh, _)| x >= *rx && x < rx + rw && y >= *ry && y < ry + rh)
                .map_or([0, 0, 0], |r| r.4);
            raw.extend_from_slice(&c);
        }
    }
    let mut z = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::best());
    std::io::Write::write_all(&mut z, &raw).expect("writing to memory");
    let idat = z.finish().expect("writing to memory");
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8], data: &[u8]| {
        png.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut crc = flate2::Crc::new();
        crc.update(kind);
        crc.update(data);
        png.extend_from_slice(kind);
        png.extend_from_slice(data);
        png.extend_from_slice(&crc.sum().to_be_bytes());
    };
    let mut ihdr = vec![];
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &idat);
    chunk(b"IEND", &[]);
    png
}

/// `fleetlayer-pages email-preview (--demo | <space folder> <page folder>) [--space-url <url>] [--from <name>]`: the
/// email a page becomes, as HTML a browser shows (images inside it), on standard output.
pub fn preview_main(args: &[String]) -> Result<String, String> {
    let mut demo = false;
    let mut pos = vec![];
    let mut space_url = "https://pages.example/demo/".to_string();
    let mut from = "qa on build-server".to_string();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--demo" => demo = true,
            "--space-url" => space_url = it.next().ok_or("--space-url needs an address")?.clone(),
            "--from" => from = it.next().ok_or("--from needs a name")?.clone(),
            _ => pos.push(a.clone()),
        }
    }
    let tmp;
    let (root, folder) = if demo {
        tmp = std::env::temp_dir().join(format!("fleetlayer-email-demo-{}", std::process::id()));
        demo_page(&tmp).map_err(|e| e.to_string())?;
        (tmp.join("demo"), "2026-11-28-signing-qa".to_string())
    } else {
        match pos.as_slice() {
            [root, folder] => (PathBuf::from(root), folder.clone()),
            _ => return Err("email-preview takes --demo, or a space's folder and a page's folder".into()),
        }
    };
    if !space_url.ends_with('/') {
        space_url.push('/');
    }
    let o = Opts {
        space_url: &space_url,
        sent_by: &from,
        settings_url: Some("https://fleet.example/settings"),
        subject: None,
    };
    let e = email(&root, &folder, &o);
    if demo {
        let _ = std::fs::remove_dir_all(root.parent().unwrap_or(&root));
    }
    let e = e?;
    for l in &e.linked {
        eprintln!("linked, not inside: {l}");
    }
    Ok(preview(&e))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts() -> Opts<'static> {
        Opts {
            space_url: "https://pages.example/sam/",
            sent_by: "qa on build-server",
            settings_url: Some("https://fleet.example/settings"),
            subject: None,
        }
    }

    #[test]
    fn a_page_becomes_an_email_with_its_images_inside() {
        let d = tempfile::tempdir().unwrap();
        demo_page(d.path()).unwrap();
        let root = d.path().join("demo");
        let e = email(&root, "2026-11-28-signing-qa", &opts()).unwrap();
        assert_eq!(e.subject, "Signing flow: QA on the new editor");
        assert_eq!(e.inline.len(), 1, "the PNG goes inside");
        assert_eq!((e.inline[0].cid.as_str(), e.inline[0].content_type.as_str()), ("img1-desktop.png", "image/png"));
        assert!(e.html.contains(r#"src="cid:img1-desktop.png""#), "{}", e.html);
        assert!(e.html.contains(r#"width="536" height="317""#), "shown at the column's width: {}", e.html);
        assert_eq!(e.linked.len(), 1, "{:?}", e.linked);
        assert!(e.linked[0].contains("JPEG, PNG and GIF"), "{:?}", e.linked);
        assert!(
            e.html.contains("https://pages.example/sam/2026-11-28-signing-qa/img/flow.svg?v="),
            "the SVG is a link"
        );
        assert!(e.html.contains(r#"href="https://pages.example/sam/2026-11-27-signing-qa/""#), "{}", e.html);
        assert!(
            e.html.contains(r#"href="https://pages.example/sam/2026-11-28-signing-qa/""#),
            "one button to the page"
        );
        assert!(e.html.contains(">Note</p>") && e.html.contains("Sent by qa on build-server"));
        assert!(e.html.contains("Stop page emails"));
        assert_eq!(e.html.matches("list-style:none").count(), 3, "the three tasks have marks, not bullets");
        assert_eq!(e.html.matches("</td></tr></table></li>").count(), 3, "each task's row closes in its item");
        assert!(e.html.contains("&#9744;</td>"), "an open task is an empty box");
        assert!(e.html.contains(r#"<div class="t" style="margin:0 0 20px;font:15px/24px Inter"#), "{}", e.html);
        assert!(!e.html.contains("<p>") && !e.html.contains("<td>"), "every tag styled: {}", e.html);
        for tag in e.html.split('<') {
            let tag = tag.split('>').next().unwrap_or_default();
            assert!(tag.matches("style=").count() <= 1 && tag.matches("class=").count() <= 1, "{tag}");
        }
        assert!(
            e.text.contains("- [x] Fields keep their place") && e.text.contains("[ ] The date field"),
            "{}",
            e.text
        );
        assert!(e.text.contains("earlier QA page (https://pages.example/sam/2026-11-27-signing-qa/)"), "{}", e.text);
        assert!(e.text.ends_with("Stop page emails: https://fleet.example/settings\n"), "{}", e.text);
        let p = preview(&e);
        assert!(p.contains("data:image/png;base64,") && !p.contains("cid:"));
    }

    #[test]
    fn raw_html_stays_text_and_an_html_page_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let page = d.path().join("2026-12-01-x");
        std::fs::create_dir_all(&page).unwrap();
        std::fs::write(
            page.join("index.md"),
            "# T\n\nS.\n\n<script>alert(1)</script>\n\nA [link](javascript:alert(1)).\n",
        )
        .unwrap();
        let e = email(d.path(), "2026-12-01-x", &opts()).unwrap();
        assert!(!e.html.contains("<script>") && e.html.contains("&lt;script&gt;"), "{}", e.html);
        assert!(!e.html.contains("javascript:") && e.html.contains(r##"2026-12-01-x/#">link</a>"##), "{}", e.html);
        assert!(
            e.html.contains(r#"<p class="t" style="margin:0 0 16px;font:15px/24px Inter"#),
            "raw HTML is a paragraph"
        );
        // Nothing a page writes becomes the marker a task's row closes at.
        std::fs::write(page.join("index.md"), "# T\n\nS.\n\n<!--task-end--> and \u{1}task-end\u{1}\n").unwrap();
        let e = email(d.path(), "2026-12-01-x", &opts()).unwrap();
        assert!(e.html.contains("&lt;!--task-end--&gt; and \u{1}task-end\u{1}</p>"), "both stay text: {}", e.html);
        std::fs::write(page.join("index.html"), "<p>hi</p>").unwrap();
        assert!(email(d.path(), "2026-12-01-x", &opts()).unwrap_err().contains("send its link"));
        assert!(email(d.path(), "../etc", &opts()).is_err());
    }

    #[test]
    fn images_past_the_limit_are_links_and_one_image_twice_goes_once() {
        let d = tempfile::tempdir().unwrap();
        let page = d.path().join("2026-12-01-x");
        std::fs::create_dir_all(&page).unwrap();
        std::fs::write(page.join("a.jpg"), vec![0u8; 4 * 1024 * 1024]).unwrap();
        std::fs::write(page.join("b.jpg"), vec![0u8; 4 * 1024 * 1024]).unwrap();
        std::fs::write(page.join("index.md"), "# T\n\nS.\n\n![A](a.jpg)\n\n![B](b.jpg)\n\nAgain ![A](a.jpg)\n")
            .unwrap();
        let e = email(d.path(), "2026-12-01-x", &opts()).unwrap();
        assert_eq!(e.inline.len(), 1, "{:?}", e.linked);
        assert_eq!(e.html.matches("cid:img1-a.jpg").count(), 2);
        assert!(
            e.linked.len() == 1 && e.linked[0].starts_with("B: the email's images are limited to 7 MB"),
            "{:?}",
            e.linked
        );
    }
}
