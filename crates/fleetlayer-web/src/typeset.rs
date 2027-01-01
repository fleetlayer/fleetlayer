//! Typographic quotes on Fleetlayer's web pages (sc-13341): straight apostrophes and quotes in prose drawn as ’ ‘ “ ”,
//! as DESIGN.md asks of every surface that draws prose. Sources (the copy deck, templates, messages) stay straight,
//! and so do code, commands, paths and everything a person copies; the curling happens when a page is sent.
//!
//! - [`typeset`]: one piece of text, the same rules as the phone apps' `typeset()` (apps/mobile/shared/…/ui/Typeset.kt).
//! - [`typeset_html`]: a whole page or fragment: only its text, never a tag, an attribute, or what's in `<code>`,
//!   `<pre>`, `<kbd>`, `<samp>`, `<textarea>`, `<script>` or `<style>`.
//! - [`typeset_pages`]: a layer that sends a service's HTML responses through [`typeset_html`]. Opt-in, for services
//!   whose pages are Fleetlayer's own: never one that serves pages people wrote (pages, apps).

use axum::body::Body;
use axum::extract::Request;
use axum::http::header;
use axum::middleware::Next;
use axum::response::Response;

/// `text` as a page draws it: straight apostrophes and quotes curled, code left straight. Code is a `backtick` span, a
/// ``` block, the rest of a line from a `fleetlayer` command on, and any word that looks like code (holding one of
/// `{}[]<>=/\|$`, or starting with `-`): paths, flags and JSON. `before` is the character drawn just before the text,
/// for a piece of a longer line: it decides whether a quote at the start opens or closes.
pub fn typeset(text: &str, before: Option<char>) -> String {
    if !text.contains(['\'', '"']) {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let starts = |i: usize, s: &str| s.chars().enumerate().all(|(k, c)| chars.get(i + k) == Some(&c));
    let mut out = String::with_capacity(text.len() + 8);
    let (mut code, mut fence, mut command) = (false, false, false);
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if starts(i, "```") {
            if !code || fence {
                code = !code;
                fence = code;
            }
            out.push_str("```");
            i += 3;
            continue;
        }
        if c == '`' && !fence {
            code = !code;
        } else if c == '\n' {
            command = false;
        } else if !code
            && !command
            && starts(i, "fleetlayer ")
            && word_start(&chars, i)
            && chars.get(i + 11).is_some_and(|c| c.is_lowercase())
        {
            command = true;
        }
        let quote = c == '\'' || c == '"';
        out.push(if quote && !code && !command && !code_word(&chars, i) { curl(&chars, i, before) } else { c });
        i += 1;
    }
    out
}

fn word_start(chars: &[char], i: usize) -> bool {
    i == 0 || chars[i - 1].is_whitespace() || "(“\"'".contains(chars[i - 1])
}

/// The quote at `i` as it should be drawn, from what's before it.
fn curl(chars: &[char], i: usize, start: Option<char>) -> char {
    let before = if i == 0 { start } else { Some(chars[i - 1]) };
    let opens = before.is_none_or(|b| b.is_whitespace() || "([{—–-/“‘".contains(b));
    if chars[i] == '"' {
        return if opens { '“' } else { '”' };
    }
    // An apostrophe after a letter (don't, fleet's), or a closing quote after anything else.
    if opens && chars.get(i + 1).is_some_and(|c| !c.is_whitespace()) { '‘' } else { '’' }
}

/// Whether the whitespace-separated word around `i` looks like code.
fn code_word(chars: &[char], i: usize) -> bool {
    let mut start = i;
    while start > 0 && !chars[start - 1].is_whitespace() {
        start -= 1;
    }
    let mut end = i;
    while end < chars.len() && !chars[end].is_whitespace() {
        end += 1;
    }
    let word = &chars[start..end];
    word.first() == Some(&'-') || word.iter().any(|c| "{}[]<>=/\\|$".contains(*c))
}

/// Elements whose text is never curled: code, and what isn't prose.
const RAW: [&str; 7] = ["code", "pre", "kbd", "samp", "textarea", "script", "style"];

/// Elements inside a line of text: the character before one still decides how a quote after it opens. Any other tag
/// starts afresh (a new paragraph, a cell, a line break).
const INLINE: [&str; 14] =
    ["a", "b", "strong", "em", "i", "span", "small", "abbr", "time", "mark", "u", "s", "sub", "sup"];

/// `html` with the quotes in its text curled ([`typeset`]); tags, attributes and [`RAW`] elements as they were. A quote
/// the page escaped (`&quot;`, `&#39;`) is read as the quote it is; one left straight (in a code-like word) keeps its
/// escape.
pub fn typeset_html(html: &str) -> String {
    if !html.contains(['\'', '"']) && !html.contains("&quot;") && !html.contains("&#39;") {
        return html.to_string();
    }
    let mut out = String::with_capacity(html.len() + 64);
    let mut raw: Vec<&'static str> = vec![];
    let mut before: Option<char> = None;
    let mut rest = html;
    while !rest.is_empty() {
        let Some(lt) = rest.find('<') else {
            text_run(rest, &raw, &mut before, &mut out);
            break;
        };
        text_run(&rest[..lt], &raw, &mut before, &mut out);
        rest = &rest[lt..];
        // A comment, or a tag to its closing `>` (a `>` inside a quoted attribute value doesn't end it).
        let end = if rest.starts_with("<!--") { rest.find("-->").map_or(rest.len(), |e| e + 3) } else { tag_end(rest) };
        let tag = &rest[..end];
        out.push_str(tag);
        rest = &rest[end..];
        let (closing, name) = tag_name(tag);
        if let Some(r) = RAW.iter().find(|r| r.eq_ignore_ascii_case(&name)) {
            if closing {
                if raw.last() == Some(r) {
                    raw.pop();
                }
            } else if !tag.ends_with("/>") {
                raw.push(r);
            }
        }
        if !INLINE.iter().any(|t| t.eq_ignore_ascii_case(&name)) {
            before = None;
        }
    }
    out
}

/// Where the tag at the start of `s` ends, after its `>`.
fn tag_end(s: &str) -> usize {
    let mut quote: Option<char> = None;
    for (i, c) in s.char_indices().skip(1) {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => return i + 1,
            _ => {}
        }
    }
    s.len()
}

/// Whether the tag closes an element, and its name in lower case.
fn tag_name(tag: &str) -> (bool, String) {
    let t = tag.trim_start_matches('<');
    let (closing, t) = match t.strip_prefix('/') {
        Some(t) => (true, t),
        None => (false, t),
    };
    (closing, t.chars().take_while(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase())
}

/// One run of text between tags, curled unless it's in a [`RAW`] element.
fn text_run(text: &str, raw: &[&str], before: &mut Option<char>, out: &mut String) {
    if text.is_empty() {
        return;
    }
    if !raw.is_empty() {
        out.push_str(text);
        return;
    }
    let plain = text.replace("&quot;", "\"").replace("&#39;", "'").replace("&#x27;", "'").replace("&apos;", "'");
    let curled = typeset(&plain, *before);
    // A quote left straight goes back to its escape; curled ones need none.
    out.push_str(&curled.replace('"', "&quot;").replace('\'', "&#39;"));
    if let Some(c) = plain.chars().last() {
        *before = Some(c);
    }
}

/// The layer: an HTML response's text curled ([`typeset_html`]), its length recomputed. Other responses (JSON, event
/// streams, files) and bodies too big to hold pass as they are.
pub async fn typeset_pages(req: Request, next: Next) -> Response {
    let res = next.run(req).await;
    let html = res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|t| t.starts_with("text/html"));
    if !html {
        return res;
    }
    let (mut parts, body) = res.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, 16 * 1024 * 1024).await else {
        return Response::from_parts(parts, Body::empty());
    };
    let body = match std::str::from_utf8(&bytes) {
        Ok(s) => Body::from(typeset_html(s)),
        Err(_) => Body::from(bytes),
    };
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> String {
        typeset(s, None)
    }

    // The phone app's TypesetTests, ported.
    #[test]
    fn apostrophes_and_quotes_curl() {
        assert_eq!(t("Don't ask again for the fleet's address."), "Don’t ask again for the fleet’s address.");
        assert_eq!(t("It said \"ready\" and 'done'."), "It said “ready” and ‘done’.");
        assert_eq!(t("(\"quoted\")"), "(“quoted”)");
        assert_eq!(t("The agents' tabs"), "The agents’ tabs");
        assert_eq!(t("Nothing to curl here"), "Nothing to curl here");
    }

    #[test]
    fn code_stays_straight() {
        assert_eq!(
            t("It's ready: run `git commit -m 'fix'` and I'll push."),
            "It’s ready: run `git commit -m 'fix'` and I’ll push."
        );
        assert_eq!(
            t("Here's the script:\n```sh\necho 'it's done' > \"out.txt\"\n```\nThat's all."),
            "Here’s the script:\n```sh\necho 'it's done' > \"out.txt\"\n```\nThat’s all."
        );
        assert_eq!(
            t("Send it: fleetlayer msg send --to 'ci@studio' \"hi\"\nThat's it."),
            "Send it: fleetlayer msg send --to 'ci@studio' \"hi\"\nThat’s it."
        );
        assert_eq!(t("Open ~/it's/here and don't move it."), "Open ~/it's/here and don’t move it.");
        assert_eq!(t("Pass --name='x' once."), "Pass --name='x' once.");
        assert_eq!(t("It sent {\"ok\":true} back."), "It sent {\"ok\":true} back.");
    }

    #[test]
    fn a_piece_is_typeset_after_whats_drawn_before_it() {
        assert_eq!(typeset("'s fleet", Some('m')), "’s fleet");
        assert_eq!(typeset("\"quoted\"", Some(' ')), "“quoted”");
    }

    /// A page: its text curled, escaped quotes included; tags, attributes, code and scripts as they were.
    #[test]
    fn a_page_curls_its_text_only() {
        let html = r#"<p class="x" title="it's">Everything's running. <b>Sam</b>&#39;s &quot;ci&quot; tab.</p><code>a 'b'</code><pre>it's</pre><script>let a = 'b';</script><p>'Hi' <input value="it's"></p><textarea>it's</textarea><!-- it's -->"#;
        assert_eq!(
            typeset_html(html),
            r#"<p class="x" title="it's">Everything’s running. <b>Sam</b>’s “ci” tab.</p><code>a 'b'</code><pre>it's</pre><script>let a = 'b';</script><p>‘Hi’ <input value="it's"></p><textarea>it's</textarea><!-- it's -->"#
        );
        // A quote a code-like word keeps straight keeps its escape.
        assert_eq!(typeset_html("<p>Set --name=&#39;x&#39;.</p>"), "<p>Set --name=&#39;x&#39;.</p>");
        // A new paragraph opens afresh: the quote after it opens.
        assert_eq!(typeset_html("<p>one</p><p>\"two\"</p>"), "<p>one</p><p>“two”</p>");
        // A `>` in an attribute value doesn't end the tag.
        assert_eq!(typeset_html(r#"<a title="a > b">it's</a>"#), r#"<a title="a > b">it’s</a>"#);
    }
}
