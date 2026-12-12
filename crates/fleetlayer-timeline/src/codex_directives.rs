//! Codex's directives in an agent message, made readable (sc-12605). Codex writes some of what it did as markers in its
//! Markdown, for its own apps to draw: a visualization it made (`U+E200 visualize U+E202 {"path":…} U+E201`, or
//! `::codex-inline-vis{file="…"}`), git receipts (`::git-push{cwd="…" branch="…"}`), review comments
//! (`::code-comment{title="…" body="…" file="…" start=3}`), file citations and follow-ups. Shown as they are, a phone
//! draws the private-use characters as boxes and the rest as noise. Each becomes the plain Markdown Codex's own terminal
//! shows in its place; code blocks and anything that isn't a whole directive are left as they were.

use std::borrow::Cow;
use std::collections::BTreeMap;

const VIS_OPEN: &str = "\u{e200}visualize\u{e202}";
const VIS_CLOSE: char = '\u{e201}';
const VIS_DIRECTIVE: &str = "::codex-inline-vis{";

/// `text` with Codex's directives replaced by what they mean, or `text` itself when it has none.
pub fn readable(text: &str) -> Cow<'_, str> {
    if !text.contains(VIS_OPEN) && !text.contains(":codex-") && !text.contains("::git-") && !text.contains("::code-") {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut fence: Option<&str> = None;
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let trimmed = line.trim();
        if let Some(f) = fence {
            if trimmed.starts_with(f) {
                fence = None;
            }
            out.push_str(line);
            continue;
        }
        if let Some(f) = ["```", "~~~"].into_iter().find(|f| trimmed.starts_with(f)) {
            fence = Some(f);
            out.push_str(line);
            continue;
        }
        out.push_str(&rewrite_line(line));
    }
    Cow::Owned(out)
}

fn rewrite_line(line: &str) -> String {
    let content = line.trim_start_matches([' ', '\t']);
    let indent = &line[..line.len() - content.len()];
    if let Some(file) = visualization(content.trim_end()) {
        let name = file.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or(&file);
        return format!("{indent}Visualization: `{name}`");
    }
    if let Some((d, rest)) = parse(content) {
        if d.name == "code-comment" {
            if let Some(comment) = review_comment(&d) {
                let (rest, receipts) = strip_inline(rest);
                let mut s = format!("{indent}- {}\n{indent}  {}{rest}", comment.0, comment.1);
                for r in receipts {
                    s.push_str(&format!("\n{indent}{r}"));
                }
                return s;
            }
        }
    }
    let (visible, receipts) = strip_inline(content);
    let mut s = String::new();
    if !visible.trim().is_empty() {
        s.push_str(indent);
        s.push_str(visible.trim_end());
    }
    for r in receipts {
        if !s.is_empty() {
            s.push('\n');
        }
        s.push_str(indent);
        s.push_str(&r);
    }
    if s.is_empty() { line.to_string() } else { s }
}

/// The file a visualization directive names: either form, alone on its line.
fn visualization(line: &str) -> Option<String> {
    if let Some(attrs) = line.strip_prefix(VIS_DIRECTIVE) {
        let file = attrs.strip_suffix('}')?.trim().strip_prefix("file=\"")?.strip_suffix('"')?;
        return (!file.is_empty() && !file.contains('"')).then(|| file.to_string());
    }
    let payload = line.strip_prefix(VIS_OPEN)?.strip_suffix(VIS_CLOSE)?;
    let v: serde_json::Value = serde_json::from_str(payload).ok()?;
    v.get("path")?.as_str().filter(|p| !p.is_empty()).map(str::to_string)
}

/// A review comment as Codex's terminal shows it: `[P1] title — file:3-5`, then its body.
fn review_comment(d: &Directive) -> Option<(String, String)> {
    let (title, body, file) = (d.attrs.get("title")?.trim(), d.attrs.get("body")?.trim(), d.attrs.get("file")?.trim());
    if title.is_empty() || body.is_empty() || file.is_empty() {
        return None;
    }
    let num = |k: &str| d.attrs.get(k).and_then(|v| v.parse::<u64>().ok());
    let start = num("start").unwrap_or(1).max(1);
    let end = num("end").unwrap_or(start).max(start);
    let prioritised = title.len() >= 4 && title.starts_with("[P") && title.as_bytes()[2].is_ascii_digit();
    let title = match num("priority") {
        Some(p @ 0..=3) if !prioritised => format!("[P{p}] {title}"),
        _ => title.to_string(),
    };
    let at = if start == end { format!("{file}:{start}") } else { format!("{file}:{start}-{end}") };
    Some((format!("{title} — {at}"), body.to_string()))
}

/// `line` without its git receipts (each returned as a line of its own), and with each follow-up shown as its label
/// and each file citation as its path.
fn strip_inline(line: &str) -> (String, Vec<String>) {
    let mut visible = String::with_capacity(line.len());
    let mut receipts = vec![];
    let mut rest = line;
    while let Some(at) = rest.find(':') {
        let (before, from) = rest.split_at(at);
        // A directive starts at a run of one to three colons: never inside a word's own colon (`http://`).
        if before.ends_with(':') || before.ends_with(|c: char| c.is_ascii_alphanumeric()) {
            visible.push_str(before);
            visible.push(':');
            rest = &from[1..];
            continue;
        }
        match parse(from) {
            Some((d, after)) => {
                if let Some(r) = receipt(&d) {
                    receipts.push(r);
                    visible.push_str(before.trim_end());
                } else if d.name == "codex-followup" && d.label.is_some() {
                    visible.push_str(before);
                    visible.push_str(d.label.unwrap_or_default());
                } else if let Some(path) = d.attrs.get("path").filter(|_| d.name == "codex-file-citation") {
                    visible.push_str(before);
                    visible.push('`');
                    visible.push_str(path);
                    visible.push('`');
                } else {
                    visible.push_str(&rest[..rest.len() - after.len()]);
                }
                rest = after;
            }
            None => {
                visible.push_str(before);
                visible.push(':');
                rest = &from[1..];
            }
        }
    }
    visible.push_str(rest);
    (visible, receipts)
}

/// What a git directive did, as a short line.
fn receipt(d: &Directive) -> Option<String> {
    d.attrs.get("cwd")?;
    let branch = d.attrs.get("branch").map(|b| format!(" `{b}`")).unwrap_or_default();
    Some(match d.name {
        "git-stage" => "Staged changes".into(),
        "git-commit" => "Committed".into(),
        "git-create-branch" => format!("Created branch{branch}"),
        "git-push" => format!("Pushed{branch}"),
        "git-create-pr" => {
            let what =
                if d.attrs.get("isDraft").is_some_and(|v| v == "true") { "draft pull request" } else { "pull request" };
            match d.attrs.get("url").filter(|u| u.starts_with("https://")) {
                Some(url) => format!("Opened a [{what}]({url})"),
                None => format!("Opened a {what}{branch}"),
            }
        }
        _ => return None,
    })
}

struct Directive<'a> {
    name: &'a str,
    label: Option<&'a str>,
    attrs: BTreeMap<&'a str, String>,
}

/// One directive at the start of `s` (`:name[label]{key="value" key=value}`, one to three colons), and what follows
/// it. Quoted values may hold `\"`; a directive never spans lines.
fn parse(s: &str) -> Option<(Directive<'_>, &str)> {
    let rest = s.trim_start_matches(':');
    if !(1..=3).contains(&(s.len() - rest.len())) {
        return None;
    }
    let name_len = rest.bytes().take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')).count();
    let (name, mut rest) = rest.split_at(name_len);
    if !name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
        return None;
    }
    let mut label = None;
    if let Some(l) = rest.strip_prefix('[') {
        let end = l.find(']').filter(|e| !l[..*e].contains('\n'))?;
        label = Some(&l[..end]);
        rest = &l[end + 1..];
    }
    let mut rest = rest.strip_prefix('{')?;
    let mut attrs = BTreeMap::new();
    loop {
        rest = rest.trim_start_matches([' ', '\t']);
        if let Some(after) = rest.strip_prefix('}') {
            return Some((Directive { name, label, attrs }, after));
        }
        let key_len = rest.bytes().take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')).count();
        if key_len == 0 {
            return None;
        }
        let (key, after) = rest.split_at(key_len);
        let after = after.trim_start_matches([' ', '\t']).strip_prefix('=')?.trim_start_matches([' ', '\t']);
        let (value, after) = match after.as_bytes().first() {
            Some(&q @ (b'"' | b'\'')) => {
                let q = q as char;
                let body = &after[1..];
                let mut value = String::new();
                let mut chars = body.char_indices();
                let end = loop {
                    let (i, c) = chars.next()?;
                    match c {
                        '\n' | '\r' => return None,
                        '\\' if body[i + 1..].starts_with(q) => {
                            value.push(q);
                            chars.next();
                        }
                        c if c == q => break i,
                        c => value.push(c),
                    }
                };
                (value, &body[end + 1..])
            }
            _ => {
                let end = after.find([' ', '\t', '}', '\n', '\r']).unwrap_or(after.len());
                if end == 0 {
                    return None;
                }
                (after[..end].to_string(), &after[end..])
            }
        };
        attrs.insert(key, value);
        rest = after;
    }
}

#[cfg(test)]
mod tests {
    use super::readable;

    #[test]
    fn a_visualization_is_named_not_drawn_as_boxes() {
        let raw =
            "Here it is:\n\n\u{e200}visualize\u{e202}{\"path\":\"/Users/n/out/lalande-cutoff.html\"}\u{e201}\n\nDone.";
        assert_eq!(readable(raw), "Here it is:\n\nVisualization: `lalande-cutoff.html`\n\nDone.");
        assert_eq!(readable("::codex-inline-vis{file=\"/tmp/a/chart.html\"}"), "Visualization: `chart.html`");
    }

    #[test]
    fn git_receipts_become_lines_of_their_own() {
        let raw = "Pushed the fix. ::git-push{cwd=\"/repo\" branch=\"fix-ci\"}\n::git-create-pr{cwd=\"/repo\" branch=\"fix-ci\" url=\"https://github.com/o/r/pull/7\" isDraft=true}";
        assert_eq!(
            readable(raw),
            "Pushed the fix.\nPushed `fix-ci`\nOpened a [draft pull request](https://github.com/o/r/pull/7)"
        );
        assert_eq!(readable("::git-stage{cwd=\"/r\"} ::git-commit{cwd=\"/r\"}"), "Staged changes\nCommitted");
    }

    #[test]
    fn a_review_comment_reads_as_codex_shows_it() {
        let raw = "::code-comment{title=\"Off by one\" body=\"Use \\\"<=\\\" here.\" file=\"src/a.rs\" start=3 end=5 priority=1}";
        assert_eq!(readable(raw), "- [P1] Off by one — src/a.rs:3-5\n  Use \"<=\" here.");
    }

    #[test]
    fn follow_ups_show_their_label_and_citations_their_path() {
        assert_eq!(readable("Next: :codex-followup[Run the tests]{id=\"f1\"}."), "Next: Run the tests.");
        assert_eq!(readable("See :codex-file-citation{path=\"src/main.rs\"}."), "See `src/main.rs`.");
    }

    #[test]
    fn code_blocks_urls_and_plain_text_are_left_alone() {
        let code = "```\n::git-push{cwd=\"/r\" branch=\"b\"}\n```";
        assert_eq!(readable(code), code);
        for plain in ["See https://example.com:8080/x", "Ratio 3:4, time 10:30", "a ::not-closed{x=\"y\"", "Just text."]
        {
            assert_eq!(readable(plain), plain);
        }
    }
}
