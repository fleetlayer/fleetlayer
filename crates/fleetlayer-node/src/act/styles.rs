//! A screen's text with the styles the readers in `act` need: dim, and a background of its own.

/// One character of a screen, and whether it's drawn dim (SGR 2).
#[derive(Clone, Copy)]
pub(super) struct Cell {
    pub(super) ch: char,
    pub(super) dim: bool,
    /// On a background colour of its own (SGR 40-47, 48, 100-107), as Codex shades its input box.
    pub(super) bg: bool,
}

/// The styles a screen's text is drawn with, as far as the readers here need them.
#[derive(Clone, Copy, Default)]
struct Style {
    dim: bool,
    bg: bool,
}

/// A screen's lines without their escape sequences, each character marked dim or not. Dim starts at SGR 2 and ends
/// at SGR 0 (or an empty `ESC[m`) or 22, and carries over line ends. Colour arguments (`38;5;n`, `38;2;r;g;b`, and
/// the same for 48 and 58) are skipped, so their numbers are never read as codes. Other escape sequences (cursor
/// moves, OSC titles and links) and control characters are dropped. Plain text comes back as it is.
pub(super) fn styled_lines(screen: &str) -> Vec<Vec<Cell>> {
    let mut lines = vec![vec![]];
    let mut style = Style::default();
    let mut chars = screen.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\n' => lines.push(vec![]),
            '\u{1b}' => match chars.next() {
                Some('[') => {
                    let mut params = String::new();
                    let mut end = None;
                    for c in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&c) {
                            end = Some(c);
                            break;
                        }
                        params.push(c);
                    }
                    if end == Some('m') {
                        style = sgr(&params, style);
                    }
                }
                // OSC: up to BEL or ST (ESC \\).
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                // A character set (`ESC ( B`) takes one more character.
                Some('(' | ')' | '*' | '+') => {
                    chars.next();
                }
                _ => {}
            },
            c if c.is_control() && c != '\t' => {}
            c => lines.last_mut().expect("never empty").push(Cell { ch: c, dim: style.dim, bg: style.bg }),
        }
    }
    lines
}

/// The style after one SGR sequence's parameters (`2`, `0;2`, `38;5;244`, `48;2;49;52;57`...).
fn sgr(params: &str, mut style: Style) -> Style {
    if params.is_empty() {
        return Style::default();
    }
    let mut codes = params.split(';');
    while let Some(code) = codes.next() {
        // `38:2:r:g:b` keeps its arguments in one parameter; only its first number is the code.
        let n = code.split(':').next().unwrap_or("");
        match n {
            "" | "0" => style = Style::default(),
            "22" => style.dim = false,
            "2" => style.dim = true,
            "49" => style.bg = false,
            "38" | "48" | "58" => {
                if n == "48" {
                    style.bg = true;
                }
                if !code.contains(':') {
                    match codes.next() {
                        Some("5") => {
                            codes.next();
                        }
                        Some("2") => {
                            codes.nth(2);
                        }
                        _ => {}
                    }
                }
            }
            _ => {
                if let Ok(n) = n.parse::<u32>()
                    && ((40..=47).contains(&n) || (100..=107).contains(&n))
                {
                    style.bg = true;
                }
            }
        }
    }
    style
}
