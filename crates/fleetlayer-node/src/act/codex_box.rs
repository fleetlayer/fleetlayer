//! Codex's input box (sc-12680): the band of shaded rows from its bold `›`, read off a screen with its styles.

use super::styles::{Cell, styled_lines};

/// The text typed in some rows of an input box: what isn't dim, each row trimmed, empty rows left out.
pub(super) fn typed(rows: &[Vec<Cell>]) -> String {
    let typed = |l: &[Cell]| l.iter().filter(|c| !c.dim).map(|c| c.ch).collect::<String>().trim().to_string();
    rows.iter().map(|l| typed(l)).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
}

/// The rows of Codex's input box: its last row whose first character is a `›` on a shaded background, from after
/// the mark, and the shaded rows below it (a draft's further lines). Only a screen with its styles shows the shading:
/// Codex's menus mark their chosen option with a `›` too, on no background, so a plain-text screen reads as no box.
pub(super) fn input_rows(screen: &str) -> Option<Vec<Vec<Cell>>> {
    let lines = styled_lines(screen);
    let first = |l: &[Cell]| l.iter().position(|c| !c.ch.is_whitespace());
    let at = lines.iter().rposition(|l| first(l).is_some_and(|i| l[i].ch == '›' && l[i].bg))?;
    let mark = first(&lines[at])?;
    let mut rows = vec![lines[at][mark + 1..].to_vec()];
    rows.extend(lines[at + 1..].iter().take_while(|l| l.first().is_some_and(|c| c.bg)).cloned());
    Some(rows)
}

#[cfg(test)]
mod tests {
    use super::super::input_state;
    use fleetlayer_protocol::ext;

    /// Codex's input box from screens captured off Codex 0.177.3 through herdr (`--format ansi`): a band of shaded rows
    /// from its bold `›`, with its placeholder dim. Its menus' `›` has no shading, and plain text shows no box
    /// (sc-12680).
    #[test]
    fn codex_s_input_box_reads_as_empty_or_draft() {
        use ext::InputState::*;
        let shade = "\u{1b}[48;2;49;52;57m";
        let band = |row: &str| format!("\u{1b}[0m{shade}{row:<60}\u{1b}[0m");
        let mark = format!("\u{1b}[0m\u{1b}[1m{shade}›\u{1b}[0m");
        let footer = "  \u{1b}[0m\u{1b}[38;2;246;226;183mGPT-6.3-Astra default\u{1b}[0m\u{1b}[38;2;140;142;144m · \u{1b}[0m~/code/x\n  \
                      \u{1b}[1m←\u{1b}[0m\u{1b}[38;2;140;142;144m for agents · ? for shortcuts\u{1b}[0m";
        let screen = |box_rows: &[String]| {
            format!(
                "› an earlier message of the person's\n\n• Done.\n\n{}\n{}\n{}\n{footer}\n",
                band(""),
                box_rows.join("\n"),
                band("")
            )
        };
        let placeholder =
            format!("{mark}{shade} \u{1b}[0m\u{1b}[2m{shade}Ask Codex to do anything\u{1b}[0m{shade}\u{1b}[0m");
        assert_eq!(input_state(&screen(std::slice::from_ref(&placeholder)), "codex"), Some((Empty, String::new())));
        let draft = format!("{mark}{shade} half typed draft words\u{1b}[0m");
        assert_eq!(
            input_state(&screen(std::slice::from_ref(&draft)), "codex"),
            Some((Draft, "half typed draft words".into()))
        );
        let more = band("  second line here");
        assert_eq!(
            input_state(&screen(&[draft, more]), "codex"),
            Some((Draft, "half typed draft words\nsecond line here".into()))
        );
        // While it works, the status line sits above the box, which still reads.
        let working = format!(
            "\u{1b}[1m• \u{1b}[0mWorking \u{1b}[2m(9s • esc to interrupt)\u{1b}[0m\n{}",
            screen(&[placeholder])
        );
        assert_eq!(input_state(&working, "codex").unwrap().0, Empty);
        // A menu's chosen option, on no background, is no box; nor is anything in plain text.
        let menu = "Would you like to run the following command?\n\n› 1. Yes, proceed (y)\n  2. No (esc)\n";
        assert_eq!(input_state(menu, "codex"), None);
        assert_eq!(input_state("› half typed\n\n  GPT-6.3-Astra default · ~/code/x\n", "codex"), None);
        // Claude Code's reader never takes Codex's box, nor Codex's Claude's.
        assert_eq!(input_state(&screen(&[format!("{mark}{shade} x\u{1b}[0m")]), "claude"), None);
        assert_eq!(input_state(super::super::tests::DIALOG_SCREEN, "codex"), None);
    }
}
