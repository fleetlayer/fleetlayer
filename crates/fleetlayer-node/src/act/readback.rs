//! Reading a say's text back off Claude Code's input box: whether the box shows exactly what was typed (however it
//! wrapped, or as the pills Claude Code puts in place of a paste), and how many backspaces take it out again.

/// An input box that reads `line`, split at its last `n` picture pills (`[Image #N]`, with whatever spaces and wraps
/// between them): what comes before, the pills' numbers left to right, and how many spaces were between and before
/// them. None when it doesn't end with `n` pills.
pub(crate) fn split_pills(line: &str, n: usize) -> Option<(&str, Vec<u32>, usize)> {
    let mut rest = line.trim_end();
    let (mut numbers, mut spaces) = (vec![], 0);
    for _ in 0..n {
        let at = rest.rfind("[Image #")?;
        let digits = rest[at + "[Image #".len()..].strip_suffix(']')?;
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        numbers.push(digits.parse().ok()?);
        let before = &rest[..at];
        let kept = before.trim_end_matches([' ', '\n']);
        spaces += before[kept.len()..].chars().filter(|c| *c == ' ').count();
        rest = kept;
    }
    numbers.reverse();
    Some((rest, numbers, spaces))
}

/// What's left of `line` once its last `n` picture pills are taken off its end.
pub(crate) fn strip_pills(line: &str, n: usize) -> Option<&str> {
    split_pills(line, n).map(|(rest, _, _)| rest)
}

/// Whether the box holds exactly `text` (letter for letter) followed by exactly the picture pills `pills` (by number,
/// as this say read them back), and nothing else.
pub(crate) fn holds(line: &str, text: &str, pills: &[u32]) -> bool {
    match split_pills(line, pills.len()) {
        Some((_, seen, _)) if seen != pills => false,
        Some((base, _, _)) if text.is_empty() => base.trim().is_empty(),
        Some((base, _, _)) => wrapped_eq(base, text),
        None => false,
    }
}

/// How many backspaces empty an input box that reads `line` (as [`input_line`] gives it) when it holds exactly what
/// typing `text` put there, or None when it holds anything else. A paste pill counts only with `pill_ok`.
pub(crate) fn backspaces_for(line: &str, text: &str, pill_ok: bool, pills: &[u32]) -> Option<usize> {
    // Picture pills after the text, exactly the ones this say read back: one backspace takes each pill and one each
    // space seen around them (Claude Code 2.1.332), plus one per pill for a space a wrapped line hides. Extra ones on
    // an emptied box do nothing; the box is read again to be sure it's empty.
    if !pills.is_empty() {
        let (base, seen, spaces) = split_pills(line, pills.len())?;
        if seen != pills {
            return None;
        }
        let typed = if text.is_empty() {
            if !base.trim().is_empty() {
                return None;
            }
            0
        } else {
            backspaces_for(base, text, pill_ok, &[])?
        };
        return Some(typed + pills.len() + spaces + pills.len());
    }
    if wrapped_eq(line, text) {
        return backspaces(text);
    }
    if !pill_ok {
        return None;
    }
    let pill = |p: &str| pasted_placeholder(p.trim());
    match text.split_once('\n') {
        // One long line, collapsed into a pill: one backspace.
        None => (pill(line) && reads_as(line, text)).then_some(1),
        Some((first, rest)) => {
            let rest = format!("\n{rest}");
            if !pasted_reads_as(line, first, &rest) {
                return None;
            }
            // The first line collapsed into a pill (a long line Claude Code read in one go), then the rest: one for
            // that pill, then one for the rest's pill or one per character of the rest shown in full.
            if collapsible(first)
                && let Some(end) = line.find(']').map(|i| i + 1)
                && bare_pill(&line[..end])
            {
                let after = &line[end..];
                return if pill(after) {
                    Some(2)
                } else if wrapped_eq(after.trim_start_matches(' '), &rest) {
                    backspaces(&rest).map(|n| n + 1)
                } else {
                    None
                };
            }
            // The first line typed, the rest pasted as a pill after it: one for the pill, one per character before it.
            let at = line.rfind("[Pasted text #")?;
            let (head, tail) = line.split_at(at);
            (pill(tail) && wrapped_eq(head, first)).then(|| backspaces(first).map(|n| n + 1)).flatten()
        }
    }
}

/// Whether an input box that reads `line` (its screen lines trimmed and joined with `\n`) shows exactly `text`: every
/// character the same, spaces included, except where the box wrapped or `text` has a line break, where any run of
/// spaces and line breaks in `text` may stand for one break on screen.
pub(crate) fn wrapped_eq(line: &str, text: &str) -> bool {
    let mut rest = text;
    for (i, part) in line.split('\n').enumerate() {
        if i > 0 {
            rest = rest.trim_start_matches([' ', '\n']);
        }
        match rest.strip_prefix(part) {
            Some(r) => rest = r,
            None => return false,
        }
    }
    rest.is_empty()
}

/// Whether the input box shows `typed` and nothing else, however it wrapped, or the placeholder Claude Code puts in
/// place of a long paste (`[Pasted text #1 +3 lines]`) and nothing else: the box was empty just before.
pub(crate) fn reads_as(input: &str, typed: &str) -> bool {
    let squash = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    // Only text long enough to be collapsed counts: a short command never shows as a paste.
    let long = typed.len() >= 200 || typed.lines().count() > 2;
    squash(input) == squash(typed)
        || (long && pill_counts(input.trim(), typed, Lines::BreaksOrLines))
        || (!typed.contains('\n') && first_shown(&squash(input), typed))
}

/// Whether `shown` (the box squashed) is how Claude Code draws `first`, one line just typed into an empty box: letter
/// for letter, or (a long line) its first part collapsed into bare pills and the rest of it typed out after them. A
/// busy terminal hands a long line over in pieces, and Claude Code takes the first pieces as a paste
/// (`[Pasted text #10]to a corner and then click the pile of leaves`, seen on 17 Dec 2026, sc-13270).
fn first_shown(shown: &str, first: &str) -> bool {
    let whole = squashed(first);
    if shown == whole {
        return true;
    }
    if !collapsible(first) {
        return false;
    }
    let mut rest = shown;
    let mut pills = 0;
    while let Some(p) = rest.strip_prefix("[Pastedtext#") {
        let digits = p.find(|c: char| !c.is_ascii_digit()).unwrap_or(p.len());
        let Some(after) = p[digits..].strip_prefix(']').filter(|_| digits > 0) else { return false };
        rest = after;
        pills += 1;
    }
    pills > 0 && rest.len() < whole.len() && whole.ends_with(rest)
}

/// How a `+N lines` pill may count `pasted`: by its line breaks (a paste that starts with one, after a typed first
/// line), or, for text pasted whole, by its breaks or its lines.
#[derive(Clone, Copy)]
enum Lines {
    Breaks,
    BreaksOrLines,
}

/// Whether `pill` is exactly a paste pill that could stand for `pasted` and nothing else: Claude Code's bare
/// `[Pasted text #3]` (with `lines` BreaksOrLines: a whole text collapsed, count unknown), its `[Pasted text #3 +4
/// lines]` counting `pasted`'s lines, or the Antigravity CLI's `[Pasted text #1 1542 chars]` counting its length.
/// Each part is read as a word of its own, so the pill's number can never lend digits to its count.
fn pill_counts(pill: &str, pasted: &str, lines: Lines) -> bool {
    let pill = pill.replace('\n', " ");
    let Some(inner) = pill.strip_prefix("[Pasted text #").and_then(|r| r.strip_suffix(']')) else { return false };
    let number = |n: &str| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit());
    let breaks = pasted.matches('\n').count();
    match inner.split_whitespace().collect::<Vec<_>>()[..] {
        [n] => number(n) && matches!(lines, Lines::BreaksOrLines),
        [n, k, "lines"] => {
            let k = k.strip_prefix('+').filter(|k| number(k)).and_then(|k| k.parse::<usize>().ok());
            number(n)
                && k.is_some_and(|k| {
                    k == breaks || (matches!(lines, Lines::BreaksOrLines) && k == pasted.lines().count())
                })
        }
        [n, k, "chars"] => {
            number(n) && number(k) && k.parse::<usize>().is_ok_and(|k| pasted_counts(pasted).contains(&k))
        }
        _ => false,
    }
}

pub(crate) fn squashed(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Whether typing `line` (one line, no break) may show as Claude Code's pill for a paste. A busy Claude Code reads a
/// typed line in one go, and takes anything that long arriving at once as a paste: `[Pasted text #N]` with no line
/// count (seen on Claude Code 2.1.336 for lines of 815 characters and more, never for one under 200).
pub(crate) fn collapsible(line: &str) -> bool {
    line.chars().count() >= 200
}

/// Claude Code's pill for a paste with no line break in it: `[Pasted text #3]`, with nothing after the number (not
/// agy's `[Pasted text #1 1542 chars]`, which stands for a paste, never for a typed line).
pub(crate) fn bare_pill(s: &str) -> bool {
    s.strip_prefix("[Pasted text #")
        .and_then(|r| r.strip_suffix(']'))
        .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

/// Whether the box shows `first` (one line, just typed into an empty box): letter for letter however it wrapped, or,
/// a long line, the bare pill Claude Code collapsed it into.
pub(crate) fn first_reads(line: &str, first: &str) -> bool {
    first_shown(&squashed(line), first)
}

/// How many backspaces take `text` out again, one for each character, or None when a backspace may take more than
/// one of its characters at once (an emoji made of several, a letter with a combining mark): counting those wrong
/// would eat into someone else's text beside it, so such text is left for the person to clear.
pub(crate) fn backspaces(text: &str) -> Option<usize> {
    let joined = |c: char| {
        fleetlayer_protocol::plain::is_hidden(c) || matches!(c as u32, 0x0300..=0x036F | 0x20D0..=0x20FF | 0x1F000..)
    };
    (!text.chars().any(joined)).then(|| text.chars().count())
}

/// Whether the input box shows `first` and then the pasted `rest` (which starts with a newline) and nothing else:
/// the lines in full, however they wrapped, or `first` followed by the placeholder Claude Code puts in place of a
/// paste of several lines, counting exactly the newlines pasted (`From the phone: one[Pasted text #1 +4 lines]`).
pub(crate) fn pasted_reads_as(input: &str, first: &str, rest: &str) -> bool {
    let squash = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let shown = squash(input);
    if rest.is_empty() {
        return false;
    }
    // The first line as the box draws it (letter for letter, or a long one's pills and the rest of it), then the
    // pasted lines in full.
    if shown.strip_suffix(&squash(rest)).is_some_and(|head| first_shown(head, first)) {
        return true;
    }
    // The pill after the first line, read from the box as it shows (not squashed, so its number and count stay apart):
    // Claude Code counts the paste's line breaks (`+4 lines`); the Antigravity CLI its length (`1542 chars`, seen on
    // 15 Dec 2026), which only the paste we made has.
    let Some(at) = input.replace('\n', " ").rfind("[Pasted text #") else { return false };
    let pill = input[at..].trim_end();
    shown.strip_suffix(&squash(pill)).is_some_and(|head| first_shown(head, first))
        && pill_counts(pill, rest, Lines::Breaks)
}

/// The lengths the Antigravity CLI may give a paste of `rest` in its pill: characters, UTF-16 units or bytes.
fn pasted_counts(rest: &str) -> [usize; 3] {
    [rest.chars().count(), rest.encode_utf16().count(), rest.len()]
}

/// Whether the input box ends with `typed`, however it wrapped.
pub(crate) fn ends_with(input: &str, typed: &str) -> bool {
    let squash = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let typed = squash(typed);
    !typed.is_empty() && squash(input).ends_with(&typed)
}

pub(crate) fn pasted_placeholder(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("[Pasted text #").and_then(|r| r.strip_suffix(']')) else { return false };
    let (n, count) = rest.split_once(' ').unwrap_or((rest, ""));
    let digits = |d: &str| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit());
    // Claude Code's `+3 lines`, or the Antigravity CLI's `1542 chars`.
    digits(n)
        && (count.is_empty()
            || count.strip_prefix('+').and_then(|l| l.strip_suffix(" lines")).is_some_and(digits)
            || count.strip_suffix(" chars").is_some_and(digits))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Nathan's first paragraph, as long as the one that failed on 6 Dec 2026.
    fn long_paragraph() -> String {
        "damn it even the process of selecting a big block of text from a message is broken! ".repeat(10).trim().into()
    }

    #[test]
    fn typed_text_reads_back_however_it_wrapped_or_as_the_paste_placeholder() {
        assert!(reads_as("From the Work tab: a long\nanswer", "From the Work tab: a long answer"));
        let long = "a very long answer ".repeat(20);
        assert!(reads_as("[Pasted text #1]", &long));
        assert!(reads_as("[Pasted text #12 +3 lines]", "one\ntwo\nthree"));
        assert!(!reads_as("[Pasted text #1] and more", &long), "someone typed after it");
        assert!(!reads_as("[Pasted text #1]", "/compact"), "someone else's paste");
        // A pill that counts lines or characters reads as ours only when the count is our text's (hosted audit).
        assert!(reads_as(&format!("[Pasted text #2 {} chars]", long.chars().count()), &long));
        assert!(!reads_as("[Pasted text #2 999 chars]", &long), "someone else's agy paste");
        assert!(!reads_as("[Pasted text #12 +9 lines]", "one\ntwo\nthree"), "someone else's paste");
        assert!(!reads_as("[Pasted text #1 +2 lines]", &long), "a line count for a text with no breaks");
        assert!(!reads_as("h/compact", "/compact"));
    }

    #[test]
    fn a_first_line_and_its_pasted_lines_read_back_in_full_or_as_a_counted_placeholder() {
        let (first, rest) = ("From the phone: two things:", "\n  1. rebase\n2. push");
        assert!(pasted_reads_as("From the phone: two things:\n1. rebase\n2. push", first, rest));
        assert!(pasted_reads_as("From the phone: two\nthings:[Pasted text #3 +2 lines]", first, rest));
        // The Antigravity CLI's pill counts the paste's characters, its leading line breaks included.
        let rest_len = rest.chars().count();
        assert!(pasted_reads_as(&format!("From the phone: two things:[Pasted text #1 {rest_len} chars]"), first, rest));
        assert!(!pasted_reads_as("From the phone: two things:[Pasted text #1 999 chars]", first, rest), "not ours");
        assert!(!pasted_reads_as("From the phone: two things:[Pasted text #1 1 chars]", first, rest));
        assert!(!bare_pill("[Pasted text #1 1542 chars]"), "a paste, never a collapsed typed line");
        assert!(bare_pill("[Pasted text #3]"));
        assert!(!pasted_reads_as("From the phone: two things:[Pasted text #3 +50 lines]", first, rest), "not ours");
        assert!(!pasted_reads_as("[Pasted text #1 +2 lines]", first, rest), "the first line is gone");
        assert!(!pasted_reads_as("From the phone: two things:[Pasted text #1 +2 lines] and more", first, rest));
        assert!(!pasted_reads_as("From the phone: two things:[Pasted text # +2 lines]", first, rest));
        assert!(!pasted_reads_as("From the phone: two things:", first, rest), "the paste never landed");
    }

    #[test]
    fn text_is_taken_back_only_when_each_backspace_takes_one_character() {
        assert_eq!(backspaces("From the phone: ok, déjà vu\nnext"), Some(32));
        assert_eq!(backspaces("From the phone: ok \u{2764}\u{fe0f}"), None, "a heart with its variation selector");
        assert_eq!(backspaces("From the phone: \u{1f468}\u{200d}\u{1f469}"), None);
        assert_eq!(backspaces("e\u{301}"), None, "a combining accent");
    }

    #[test]
    fn only_text_at_the_end_of_the_line_is_taken_back() {
        assert!(ends_with("half a thought/compact", "/compact"));
        assert!(ends_with("half a\nthought /compact", "/compact"));
        assert!(!ends_with("/compact half a thought", "/compact"), "their text is after it: leave the line alone");
    }

    #[test]
    fn a_long_first_line_collapsed_into_a_pill_still_reads_as_ours() {
        let first = long_paragraph();
        let rest = "\n\ndoes every mobile app invent all these primitives from scratch?";
        // The first line alone, as the pill Claude Code made of it: the box is live and held nothing else.
        assert!(first_reads("[Pasted text #4]", &first));
        assert!(first_reads(&first, &first));
        assert!(!first_reads("[Pasted text #4 +2 lines]", &first), "a paste with lines isn't one line typed");
        assert!(!first_reads("[Pasted text #4]", "look at the footer"), "a short line is never collapsed");
        assert!(!first_reads("[Pasted text #4] and more", &first));
        // Then the rest pasted after it: as its own counted pill, or in full (blank lines aren't rows on screen).
        assert!(pasted_reads_as("[Pasted text #4][Pasted text #5 +3 lines]", &first, &format!("\n{rest}")));
        assert!(pasted_reads_as(
            "[Pasted text #4]\ndoes every mobile app invent all these primitives from scratch?",
            &first,
            rest
        ));
        assert!(!pasted_reads_as("[Pasted text #4][Pasted text #5 +9 lines]", &first, rest), "not our paste");
        assert!(!pasted_reads_as("[Pasted text #4]hi[Pasted text #5 +2 lines]", &first, rest), "typed between");
        assert!(!pasted_reads_as("[Pasted text #4][Pasted text #5 +2 lines]", "look", rest), "short line");
        // And taken back with a backspace per pill, or per character of a rest shown in full.
        let text = format!("{first}{rest}");
        assert_eq!(backspaces_for("[Pasted text #4][Pasted text #5 +2 lines]", &text, true, &[]), Some(2));
        let full = "[Pasted text #4]\ndoes every mobile app invent all these primitives from scratch?";
        assert_eq!(backspaces_for(full, &text, true, &[]), Some(1 + rest.chars().count()));
        assert_eq!(backspaces_for("[Pasted text #4][Pasted text #5 +2 lines]", &text, false, &[]), None);
        assert_eq!(backspaces_for("x[Pasted text #4][Pasted text #5 +2 lines]", &text, true, &[]), None);
    }

    #[test]
    fn what_a_say_left_in_the_box_is_known_exactly() {
        // Its own text, however the box wrapped it.
        assert_eq!(backspaces_for("look at the\nfooter", "look at the footer", true, &[]), Some(18));
        // Not someone's text beside it, nor spaces that differ inside it.
        assert_eq!(backspaces_for("look at the footer!", "look at the footer", true, &[]), None);
        assert_eq!(backspaces_for("look at thefooter", "look at the footer", true, &[]), None);
        assert_eq!(backspaces_for("look  at the footer", "look at the footer", true, &[]), None);
        // A long line collapsed into a pill: one backspace takes it.
        let long = "word ".repeat(60);
        assert_eq!(backspaces_for("[Pasted text #1]", long.trim(), true, &[]), Some(1));
        assert_eq!(
            backspaces_for("[Pasted text #1]", long.trim(), false, &[]),
            None,
            "a pill counts only right after typing"
        );
        assert_eq!(backspaces_for("[Pasted text #1] and more", long.trim(), true, &[]), None);
        // The first line typed, the rest a pill: the pill, then the first line.
        let text = "From the phone: two things\n1. rebase\n2. push\n3. tag";
        assert_eq!(backspaces_for("From the phone: two things[Pasted text #2 +3 lines]", text, true, &[]), Some(27));
        assert_eq!(
            backspaces_for("From the phone: two things[Pasted text #2 +9 lines]", text, true, &[]),
            None,
            "not our paste"
        );
        assert_eq!(backspaces_for("[Pasted text #2 +3 lines]", text, true, &[]), None, "the first line is gone");
    }

    /// Nathan's message on 17 Dec 2026 (sc-13270): a long line handed over in pieces, the first pieces collapsed into
    /// a pill and the rest typed out after it. All of it went in, so Enter is pressed.
    #[test]
    fn a_long_line_shown_as_pills_and_the_rest_of_it_reads_as_whole() {
        let text = format!("{} to a corner and then click the pile of leaves", long_paragraph());
        assert!(reads_as("[Pasted text #10]to a corner and then click the pile of leaves", &text));
        assert!(reads_as("[Pasted text #10][Pasted text #11]and then click the pile\nof leaves", &text), "two pills");
        assert!(reads_as("[Pasted text #10]", &text), "all of it in the pill");
        assert!(first_reads("[Pasted text #10]the pile of leaves", &text));
        assert!(!reads_as("[Pasted text #10]to a corner and more", &text), "not the end of our text");
        assert!(!reads_as("[Pasted text #10]to a corner and then click the pile of leaves!", &text));
        assert!(!reads_as("[Pasted text #]the pile of leaves", &text));
        assert!(!reads_as("[Pasted text #3]of leaves", "a short line of leaves"), "too short to collapse");
        assert!(!reads_as("[Pasted text #3 +2 lines]of leaves", &text), "a counted pill is a paste");
        // The first line drawn that way, then the rest pasted: in full or as its counted pill.
        let (first, rest) = (text.as_str(), "\n\nand the rest");
        assert!(pasted_reads_as("[Pasted text #10]the pile of leaves\n\nand the rest", first, rest));
        assert!(pasted_reads_as("[Pasted text #10]the pile of leaves[Pasted text #11 +2 lines]", first, rest));
        assert!(!pasted_reads_as("[Pasted text #10]the pile of beans[Pasted text #11 +2 lines]", first, rest));
    }

    /// factgraph codex's 1,540-character review request to an idle agy session (15 Dec 2026): the header typed, the
    /// rest pasted and shown by agy as one pill counting its characters. The read-back didn't know that pill, so
    /// Enter was never pressed and the message sat in the box.
    #[test]
    fn agy_shows_a_long_paste_as_a_pill_counting_its_characters() {
        let first = "Message from factgraph codex (nathans-mac) via Fleetlayer:";
        let rest = format!("\n\n{}", "x".repeat(1540));
        let line = format!("{first}[Pasted text #1 1542 chars]");
        assert!(pasted_reads_as(&line, first, &rest));
        assert!(!first_reads("[Pasted text #1 1542 chars]", first), "the header never collapses");
        assert_eq!(backspaces_for(&line, &format!("{first}{rest}"), true, &[]), backspaces(first).map(|n| n + 1));
        assert_eq!(backspaces_for(&line, &format!("{first}{rest}"), false, &[]), None, "not ours unless just typed");
        assert!(!pasted_reads_as(&format!("{first}[Pasted text #1 1542 chars] more"), first, &rest));
        // The pill's number never lends digits to its count (hosted audit, sc-13053): "#1 542 chars" isn't 42.
        let short = format!("\n\n{}", "y".repeat(40));
        assert!(pasted_reads_as(&format!("{first}[Pasted text #1 42 chars]"), first, &short));
        for theirs in ["[Pasted text #1 542 chars]", "[Pasted text #3 142 chars]", "[Pasted text #10 42chars]"] {
            assert!(!pasted_reads_as(&format!("{first}{theirs}"), first, &short), "{theirs}");
        }
        // A wrap between the pill's words still reads.
        assert!(pasted_reads_as(&format!("{first}[Pasted text #1\n42 chars]"), first, &short));
        // Non-ASCII text: whichever unit the CLI counts in, only this paste's length matches.
        let rest = "\n\nnaïve 😀 text".to_string();
        for count in [rest.chars().count(), rest.encode_utf16().count(), rest.len()] {
            assert!(pasted_reads_as(&format!("{first}[Pasted text #2 {count} chars]"), first, &rest));
        }
    }
}
