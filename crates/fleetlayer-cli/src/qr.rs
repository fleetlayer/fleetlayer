//! A QR code in the terminal, two rows of modules per line with half-block characters, so the phone's link (a 37-module
//! code) with its quiet zone fits in 41 columns and 21 lines (sc-11018: `fleetlayer up` ends with the phone's code).

use qrcode::{Color, EcLevel, QrCode};

/// The code for `text`, as lines of text: light modules (and the quiet zone around the code) are blocks, dark ones
/// spaces. Shown with [`colour`], it's black on white in any terminal.
pub fn render(text: &str) -> anyhow::Result<Vec<String>> {
    let code = QrCode::with_error_correction_level(text.as_bytes(), EcLevel::L)
        .map_err(|e| anyhow::anyhow!("a QR code for {} characters: {e}", text.len()))?;
    let w = code.width();
    let colors = code.to_colors();
    let quiet = 2usize;
    let size = w + 2 * quiet;
    let light = |x: usize, y: usize| -> bool {
        if x < quiet || y < quiet || x >= w + quiet || y >= w + quiet {
            return true;
        }
        colors[(y - quiet) * w + (x - quiet)] == Color::Light
    };
    let mut lines = vec![];
    for y in (0..size).step_by(2) {
        let mut line = String::with_capacity(size * 3);
        for x in 0..size {
            let top = light(x, y);
            let bottom = y + 1 < size && light(x, y + 1);
            line.push(match (top, bottom) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            });
        }
        lines.push(line);
    }
    Ok(lines)
}

/// A line of [`render`] in white on black, so the blocks are white and the gaps black whatever the terminal's own
/// colours: a light terminal would otherwise draw the code inverted, which not every phone reads.
pub fn colour(line: &str) -> String {
    format!("\x1b[97;40m{line}\x1b[0m")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_link_fits_in_about_33_columns() {
        let lines = render(
            "https://fleetlayer.ai/connect#fleet=laptop.tail1234.ts.net&setup=frs_abcdefghijklmnopqrstuvwxyz234567ab",
        )
        .unwrap();
        let width = lines[0].chars().count();
        assert!(lines.iter().all(|l| l.chars().count() == width), "every line the same width");
        assert!(width <= 45, "{width} columns");
        assert!(lines.len() <= 23, "{} lines", lines.len());
        assert!(lines[0].chars().all(|c| c == '█'), "the quiet zone is a solid band");
    }

    #[test]
    fn what_it_draws_decodes_back_to_the_link() {
        let link =
            "https://fleetlayer.ai/connect#fleet=laptop.tail1234.ts.net:8443&pair=flp_abcdefghijklmnopqrstuvwxyz234567";
        let lines = render(link).unwrap();
        // Back to modules: each character is two rows; a block's halves are light, so dark is where there's no ink.
        let rows: Vec<Vec<bool>> = lines
            .iter()
            .flat_map(|l| {
                let top: Vec<bool> = l.chars().map(|c| matches!(c, ' ' | '▄')).collect();
                let bottom: Vec<bool> = l.chars().map(|c| matches!(c, ' ' | '▀')).collect();
                [top, bottom]
            })
            .collect();
        let scale = 4;
        let (w, h) = (rows[0].len() * scale, rows.len() * scale);
        let mut img =
            rqrr::PreparedImage::prepare_from_greyscale(w, h, |x, y| if rows[y / scale][x / scale] { 0 } else { 255 });
        let grids = img.detect_grids();
        assert_eq!(grids.len(), 1, "one code found");
        let (_, text) = grids[0].decode().unwrap();
        assert_eq!(text, link);
    }
}
