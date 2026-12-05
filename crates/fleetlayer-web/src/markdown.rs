//! Markdown for chat: an agent's reply as HTML that's safe to show in a page (raw HTML shown as text, links only to
//! http, https and mailto, nothing loaded from a reply), and bare web addresses made links as GitHub does. Shared by
//! every page that shows what agents say (the pages chat, the dashboard's session page).

use pulldown_cmark::{CowStr, Event, LinkType, Options, Parser, Tag, TagEnd, TextMergeStream};

/// An agent's chat reply as HTML: Markdown with raw HTML shown as text, links only to http, https and mailto, and
/// images shown as their alt text (nothing is loaded from a reply).
pub fn chat_html(src: &str) -> String {
    let mut no_autolink = 0usize;
    let parsed = TextMergeStream::new(Parser::new_ext(src, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH));
    let events = parsed.flat_map(|ev| {
        no_autolink =
            (no_autolink + usize::from(opens_no_autolink(&ev))).saturating_sub(usize::from(closes_no_autolink(&ev)));
        match ev {
            Event::Text(t) if no_autolink == 0 => autolinked(t),
            e => vec![e],
        }
    });
    let events = events.map(|ev| match ev {
        Event::Html(h) | Event::InlineHtml(h) => Event::Text(h),
        Event::Start(Tag::Link { link_type, dest_url, title, id }) => {
            let l = dest_url.trim().to_ascii_lowercase();
            let ok = l.starts_with("https://") || l.starts_with("http://") || l.starts_with("mailto:");
            let dest_url = if ok { dest_url } else { CowStr::Borrowed("#") };
            Event::Start(Tag::Link { link_type, dest_url, title, id })
        }
        Event::Start(Tag::Image { .. }) => Event::Text(CowStr::Borrowed("[image: ")),
        Event::End(TagEnd::Image) => Event::Text(CowStr::Borrowed("]")),
        e => e,
    });
    let mut out = String::new();
    pulldown_cmark::html::push_html(&mut out, events);
    out
}

/// Whether an event opens a part where bare addresses stay text (a link, an image, a code block).
pub fn opens_no_autolink(ev: &Event) -> bool {
    matches!(ev, Event::Start(Tag::Link { .. } | Tag::Image { .. } | Tag::CodeBlock(_)))
}

/// Whether an event closes a part `opens_no_autolink` opened.
pub fn closes_no_autolink(ev: &Event) -> bool {
    matches!(ev, Event::End(TagEnd::Link | TagEnd::Image | TagEnd::CodeBlock))
}

/// A text event with its bare web addresses made links, as GitHub does (GFM's autolink extension): `http://` and
/// `https://` addresses and `www.` ones (linked as `http://`), each starting a word (or after `(`, `*`, `_`, `~`),
/// up to the next space or `<`, without trailing punctuation (`?!.,:;*_~'"`) or a `)` that has no `(` in the
/// address. Only http and https, so nothing else (`javascript:`) ever becomes a link.
pub fn autolinked(t: CowStr<'_>) -> Vec<Event<'_>> {
    let found = bare_links(&t);
    if found.is_empty() {
        return vec![Event::Text(t)];
    }
    let mut out = vec![];
    let mut at = 0;
    for (a, b, href) in found {
        if a > at {
            out.push(Event::Text(CowStr::from(t[at..a].to_string())));
        }
        let link = Tag::Link {
            link_type: LinkType::Autolink,
            dest_url: CowStr::from(href),
            title: CowStr::Borrowed(""),
            id: CowStr::Borrowed(""),
        };
        out.extend([Event::Start(link), Event::Text(CowStr::from(t[a..b].to_string())), Event::End(TagEnd::Link)]);
        at = b;
    }
    if at < t.len() {
        out.push(Event::Text(CowStr::from(t[at..].to_string())));
    }
    out
}

/// Where the bare addresses in `s` are: `(start, end, href)` in bytes.
pub fn bare_links(s: &str) -> Vec<(usize, usize, String)> {
    let mut out = vec![];
    let lower = s.to_ascii_lowercase();
    let mut i = 0;
    while i < s.len() {
        let rest = &lower[i..];
        let scheme = ["https://", "http://", "www."].into_iter().find(|p| rest.starts_with(p));
        let starts_word = s[..i].chars().next_back().is_none_or(|c| c.is_whitespace() || "(*_~".contains(c));
        let Some(scheme) = scheme.filter(|_| starts_word) else {
            i += s[i..].chars().next().map_or(1, char::len_utf8);
            continue;
        };
        let end = i + s[i..].find(|c: char| c.is_whitespace() || c == '<').unwrap_or(s.len() - i);
        let mut b = end;
        loop {
            let cand = &s[i..b];
            match cand.chars().next_back() {
                Some(c) if "?!.,:;*_~'\"".contains(c) => b -= c.len_utf8(),
                Some(')') if cand.matches(')').count() > cand.matches('(').count() => b -= 1,
                _ => break,
            }
        }
        let host_start = i + scheme.len();
        if b <= host_start {
            i = end.max(i + 1);
            continue;
        }
        let host_end = host_start + s[host_start..b].find(['/', '?', '#']).unwrap_or(b - host_start);
        let host = &s[if scheme == "www." { i } else { host_start }..host_end];
        let host_ok = host.split(':').next().is_some_and(|h| {
            h.starts_with(char::is_alphanumeric)
                && h.chars().all(|c| c.is_alphanumeric() || "-_.".contains(c))
                && h.split('.').all(|seg| !seg.is_empty())
                && (scheme != "www." || h.contains('.'))
        });
        if host_ok {
            let text = &s[i..b];
            let href = if scheme == "www." { format!("http://{text}") } else { text.to_string() };
            out.push((i, b, href));
        }
        i = end.max(i + 1);
    }
    out
}
