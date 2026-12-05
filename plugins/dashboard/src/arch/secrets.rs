//! Secrets: where every credential is kept and how it moves. Each source (1Password, the browser's cookies, the AI
//! auth hub's sign-ins) on the left, the node that sends it (its own Unix user), the control plane in the middle, and
//! the nodes that receive it on the right. Every delivery crosses the control plane sealed to the receiving node's key,
//! so the plane carries only ciphertext; the ones that wait for the person's approval each time are dashed.

use std::fmt::Write as _;

use super::{Fleet, Svg, clip};

const W: f64 = 1440.0;
const TOP: f64 = 128.0;
const FLOW_H: f64 = 76.0;
const FLOW_GAP: f64 = 22.0;
const KEPT_X: f64 = 32.0;
const KEPT_W: f64 = 260.0;
const SRC_X: f64 = 330.0;
const SRC_W: f64 = 250.0;
const CP_X: f64 = 640.0;
const CP_W: f64 = 230.0;
const DST_X: f64 = 930.0;
const DST_W: f64 = 486.0;
const LINE: f64 = 22.0;
/// Where the rows start: below the control plane's title, so no line crosses it.
const ROWS: f64 = TOP + 44.0;

/// A line from a sending node, sealed through the control plane, to a receiving node, with a lock where it crosses.
fn sealed(lines: &mut Svg, locks: &mut Svg, (y0, y1): (f64, f64), ask: bool, at: f64) {
    let (a, b) = (SRC_X + SRC_W, CP_X);
    let (c, d) = (CP_X + CP_W, DST_X);
    lines.path(
        &format!("M{a} {y0:.1}C{m:.1} {y0:.1} {m:.1} {y0:.1} {b} {y0:.1}L{c} {y1:.1}C{n:.1} {y1:.1} {n:.1} {y1:.1} {d} {y1:.1}", m = (a + b) / 2.0, n = (c + d) / 2.0),
        if ask { "e e-ask" } else { "e e-sealed" },
    );
    let x = b + (c - b) * at;
    let y = y0 + (y1 - y0) * at;
    let _ = write!(locks.o, r#"<g class="a-seal">"#);
    locks.lock(x, y);
    locks.o.push_str("</g>");
}

pub fn draw(f: &Fleet, title: &str) -> (String, f64, f64) {
    let mut s = Svg::new();
    let mut lines = Svg::new();
    let mut locks = Svg::new();
    s.text(32.0, 44.0, "a-title", &format!("{title}: where secrets are kept and how they move"));
    if f.secrets.is_empty() {
        s.text(
            32.0,
            70.0,
            "a-sub",
            "No secrets source reports here yet: the 1Password plugin's grants, the cookies plugin's shares and the AI auth hub show up once they run.",
        );
        return (s.o, W, 110.0);
    }
    s.text(
        32.0,
        66.0,
        "a-sub",
        "Secrets cross the control plane only sealed to one node's key, and it stores none of them.",
    );
    for (x, label) in [
        (KEPT_X, "WHERE IT'S KEPT"),
        (SRC_X, "SENT BY (ITS OWN UNIX USER)"),
        (CP_X, "CONTROL PLANE"),
        (DST_X, "NODES THAT RECEIVE IT"),
    ] {
        s.text(x, 104.0, "a-col", label);
    }

    // The receiving nodes, in the order they first appear, each with every delivery it gets.
    let mut dests: Vec<(&str, Vec<(String, bool)>)> = vec![];
    for fl in &f.secrets {
        for d in &fl.deliveries {
            let what = format!("{} · {}", d.what, fl.brand.name);
            match dests.iter_mut().find(|(n, _)| *n == d.node) {
                Some((_, v)) => v.push((what, d.ask)),
                None => dests.push((&d.node, vec![(what, d.ask)])),
            }
        }
    }
    let mut dest_y = vec![];
    let mut y = ROWS;
    for (node, items) in &dests {
        let h = 34.0 + items.len() as f64 * LINE;
        s.rect(DST_X, y, DST_W, h, 8.0, "a-card");
        s.text(DST_X + 14.0, y + 22.0, "a-mono", &clip(node, 40));
        for (k, (what, ask)) in items.iter().enumerate() {
            let ly = y + 42.0 + k as f64 * LINE;
            s.circle(DST_X + 20.0, ly - 4.0, 4.0, if *ask { "a-dot d-ask" } else { "a-dot d-sealed" });
            s.text(DST_X + 32.0, ly, "a-small", &clip(what, 62));
        }
        dest_y.push((node.to_string(), y + 18.0));
        y += h + 12.0;
    }
    let dest_bottom = y;

    // Each source and the node that sends it, with a line to every node it reaches.
    let mut fy = ROWS;
    let mut n = 0usize;
    for fl in &f.secrets {
        s.rect(KEPT_X, fy, KEPT_W, FLOW_H - 12.0, 8.0, "a-card");
        s.logo(fl.brand.logo, KEPT_X + 14.0, fy + 18.0, 24.0, false);
        s.text(KEPT_X + 50.0, fy + 28.0, "a-name", &clip(&fl.brand.name, 26));
        s.text(KEPT_X + 50.0, fy + 46.0, "a-meta", &clip(&fl.about, 34));
        s.rect(SRC_X, fy, SRC_W, FLOW_H - 12.0, 8.0, "a-tile");
        s.text(SRC_X + 14.0, fy + 26.0, "a-meta", "sent by");
        s.text(SRC_X + 14.0, fy + 45.0, "a-mono", &clip(&fl.source_node, 30));
        let mid = fy + (FLOW_H - 12.0) / 2.0;
        lines.path(&format!("M{} {mid:.1}H{SRC_X}", KEPT_X + KEPT_W), "e e-link");
        let mut seen: Vec<(&str, bool)> = vec![];
        for d in &fl.deliveries {
            if seen.contains(&(d.node.as_str(), d.ask)) {
                continue;
            }
            seen.push((d.node.as_str(), d.ask));
            let Some((_, dy)) = dest_y.iter().find(|(name, _)| *name == d.node) else { continue };
            let off = if d.ask { 5.0 } else { 0.0 };
            sealed(&mut lines, &mut locks, (mid + off, dy + off), d.ask, 0.3 + (n % 5) as f64 * 0.1);
            n += 1;
        }
        fy += FLOW_H + FLOW_GAP;
    }

    // The control plane, under the lines that cross it: it relays the sealed bundles and can't open them.
    let bottom = fy.max(dest_bottom);
    let cp_h = (bottom - TOP + 8.0).max(160.0);
    let mut cp = Svg::new();
    cp.rect(CP_X, TOP - 8.0, CP_W, cp_h, 12.0, "a-cp");
    cp.logo("fleetlayer", CP_X + 14.0, TOP + 6.0, 22.0, false);
    cp.text(CP_X + 44.0, TOP + 22.0, "a-name", "Control plane");
    cp.text(CP_X + 14.0, TOP - 8.0 + cp_h - 40.0, "a-small", "relays sealed bundles;");
    cp.text(CP_X + 14.0, TOP - 8.0 + cp_h - 22.0, "a-small", "can't open them");

    // The legend.
    let ly = bottom + 36.0;
    s.text(32.0, ly, "a-col", "LEGEND");
    let mut legend = Svg::new();
    let items = [
        ("e e-sealed", "sealed to one node's key and delivered ahead"),
        ("e e-ask", "sealed for one use, after the person approves"),
        ("e e-link", "inside one machine"),
    ];
    let mut x = 32.0;
    for (class, about) in items {
        legend.path(&format!("M{x} {:.1}h40", ly + 22.0), class);
        legend.text(x + 50.0, ly + 26.0, "a-meta", about);
        x += 50.0 + super::text_w(about, 6.0) + 50.0;
    }
    (format!("{}{}{}{}{}", cp.o, lines.o, locks.o, s.o, legend.o), W, ly + 48.0)
}
