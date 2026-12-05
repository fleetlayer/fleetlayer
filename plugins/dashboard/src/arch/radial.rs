//! Radial: the least detail, for a glance or the top of a report. The control plane in the middle, the machines on
//! an inner ring (a dot for each of their nodes), the services that send webhooks on the top of an outer ring and the
//! services the fleet calls on its bottom.

use std::f64::consts::PI;

use super::{Fleet, Role, Svg, clip, guard_class, legend};

const W: f64 = 1440.0;

/// `n` angles spread evenly from `a0` to `a1` degrees (one in the middle of the span when n is 1).
fn spread(n: usize, a0: f64, a1: f64) -> Vec<f64> {
    if n == 1 {
        return vec![(a0 + a1) / 2.0];
    }
    (0..n).map(|i| a0 + (a1 - a0) * i as f64 / (n - 1) as f64).collect()
}

fn at(cx: f64, cy: f64, r: f64, deg: f64) -> (f64, f64) {
    let a = deg * PI / 180.0;
    (cx + r * a.cos(), cy + r * a.sin())
}

pub fn draw(f: &Fleet, title: &str) -> (String, f64, f64) {
    let mut s = Svg::new();
    let mut lines = Svg::new();
    let (cx, cy) = (W / 2.0, 500.0);
    let (r1, r2) = (225.0, 390.0);
    s.text(32.0, 44.0, "a-title", title);
    s.text(
        32.0,
        66.0,
        "a-sub",
        &format!(
            "{} machines on the inner ring, the services that send webhooks above, the ones it calls below",
            f.machines.len()
        ),
    );
    for r in [r1, r2] {
        s.circle(cx, cy, r, "a-ring-guide");
    }

    // Machines on the inner ring's lower half.
    let ma = spread(
        f.machines.len(),
        if f.machines.len() > 5 { 0.0 } else { 15.0 },
        if f.machines.len() > 5 { 180.0 } else { 165.0 },
    );
    let mut mpos = vec![];
    for (m, a) in f.machines.iter().zip(&ma) {
        let (x, y) = at(cx, cy, r1, *a);
        mpos.push((x, y));
        lines.path(&format!("M{cx:.1} {cy:.1}L{x:.1} {y:.1}"), if m.online() { "e e-link" } else { "e e-link e-off" });
        s.circle(x, y, 34.0, if m.online() { "a-node-disc" } else { "a-node-disc a-off" });
        s.logo(m.os.unwrap_or("linux"), x - 11.0, y - 19.0, 22.0, true);
        s.text_mid(x, y + 14.0, "a-meta-s", &super::count(m.nodes.len(), "node", "nodes"));
        s.text_mid(x, y + 54.0, "a-name", &clip(&m.name, 22));
        if m.nodes.len() > 1 {
            let k = m.nodes.len() as f64;
            let step = (150.0 / k).min(20.0);
            for (j, nd) in m.nodes.iter().enumerate() {
                let b = a + (j as f64 - (k - 1.0) / 2.0) * step;
                let (dx, dy) = at(x, y, 50.0, b);
                let class = match (nd.online, nd.role) {
                    (false, _) => "a-pip a-off",
                    (true, Role::Agents) => "a-pip a-agents",
                    (true, Role::Service) => "a-pip",
                };
                s.circle(dx, dy, 4.5, class);
            }
        }
    }

    // Senders across the top of the outer ring, each line into the control plane.
    for (x, a) in f.senders.iter().zip(spread(f.senders.len(), 195.0, 345.0)) {
        let (px, py) = at(cx, cy, r2, a);
        lines.path(&format!("M{px:.1} {py:.1}L{cx:.1} {cy:.1}"), &format!("e {}", guard_class(x.guard)));
        let (gx, gy) = (px + (cx - px) * 0.3, py + (cy - py) * 0.3);
        s.guard_mark(x.guard, gx, gy);
        s.circle(px, py, 26.0, "a-node-disc");
        s.logo(x.brand.logo, px - 12.0, py - 12.0, 24.0, false);
        s.text_mid(px, py + 44.0, "a-small", &clip(&x.brand.name, 22));
    }

    // Outside services along the bottom of the outer ring, each line from the machines that call it.
    for (o, a) in f.outbound.iter().zip(spread(f.outbound.len(), 30.0, 150.0)) {
        let (px, py) = at(cx, cy, r2, a);
        for (m, (mx, my)) in f.machines.iter().zip(&mpos) {
            if m.nodes.iter().any(|n| o.from.contains(&n.name)) {
                lines.path(&format!("M{mx:.1} {my:.1}L{px:.1} {py:.1}"), "e e-out");
            }
        }
        s.circle(px, py, 26.0, "a-node-disc");
        s.logo(o.brand.logo, px - 12.0, py - 12.0, 24.0, false);
        s.text_mid(px, py + 44.0, "a-small", &o.brand.name);
    }

    // The control plane last, over the lines.
    s.circle(cx, cy, 66.0, "a-cp");
    s.logo("fleetlayer", cx - 16.0, cy - 32.0, 32.0, false);
    s.text_mid(cx, cy + 16.0, "a-name", "Control plane");
    s.text_mid(cx, cy + 32.0, "a-meta", &super::count(f.senders.len(), "endpoint", "endpoints"));

    let bottom = cy + r2 + 60.0;
    let lh = legend(&mut s, f, 32.0, bottom, W - 64.0);
    (format!("{}{}", lines.o, s.o), W, bottom + lh + 20.0)
}
