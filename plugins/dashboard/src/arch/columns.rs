//! Columns: left to right in the order a delivery travels. The services that send webhooks, the control plane with
//! its endpoints, the machines with a tile per node, and the outside services the nodes call.

use super::{Fleet, Role, Svg, clip, guard_class, legend};

const W: f64 = 1440.0;
const TOP: f64 = 120.0;

/// A horizontal S-curve from one point to another.
pub fn bez(x1: f64, y1: f64, x2: f64, y2: f64) -> String {
    let mx = (x1 + x2) / 2.0;
    format!("M{x1:.1} {y1:.1}C{mx:.1} {y1:.1} {mx:.1} {y2:.1} {x2:.1} {y2:.1}")
}

pub fn draw(f: &Fleet, title: &str) -> (String, f64, f64) {
    let mut s = Svg::new();
    let mut lines = Svg::new();
    s.text(32.0, 46.0, "a-title", title);
    s.text(
        32.0,
        68.0,
        "a-sub",
        &format!("{} machines · {} nodes · {} webhook endpoints", f.machines.len(), f.node_count(), f.senders.len()),
    );
    let cols = [
        (24.0, 260.0, "Senders"),
        (320.0, 270.0, "Control plane"),
        (630.0, 460.0, "Machines"),
        (1130.0, 286.0, "Calls out to"),
    ];
    for (x, _, label) in cols {
        s.text(x + 4.0, 104.0, "a-col", &label.to_uppercase());
    }

    // Senders.
    let mut bottom: f64 = TOP;
    let cp_x = cols[1].0;
    let cp_w = cols[1].1;
    let hooks_top = TOP + 74.0;
    for (i, x) in f.senders.iter().enumerate() {
        let y = TOP + i as f64 * 64.0;
        s.rect(24.0, y, 260.0, 52.0, 9.0, "a-card");
        s.circle(50.0, y + 26.0, 16.0, "a-logo-disc");
        s.logo(x.brand.logo, 39.0, y + 15.0, 22.0, false);
        s.text(76.0, y + 22.0, "a-name", &clip(&x.brand.name, 22));
        s.text(76.0, y + 40.0, "a-mono-s", &format!("→ {}", clip(&x.endpoint, 24)));
        let ty = hooks_top + 14.0 + i as f64 * 16.0;
        lines.path(&bez(284.0, y + 26.0, cp_x, ty), &format!("e {}", guard_class(x.guard)));
        s.guard_mark(x.guard, 293.0, y + 26.0);
        bottom = bottom.max(y + 52.0);
    }

    // The control plane.
    let n = f.senders.len() as f64;
    let cp_h = (hooks_top - TOP + 24.0 + n * 16.0 + 90.0).max(200.0);
    s.rect(cp_x, TOP, cp_w, cp_h, 10.0, "a-cp");
    s.logo("fleetlayer", cp_x + 14.0, TOP + 14.0, 24.0, false);
    s.text(cp_x + 46.0, TOP + 32.0, "a-name", "Control plane");
    s.text(cp_x + 14.0, hooks_top, "a-col", "WEBHOOK ENDPOINTS");
    for (i, x) in f.senders.iter().enumerate() {
        let y = hooks_top + 18.0 + i as f64 * 16.0;
        s.circle(cp_x, y - 4.0, 3.0, &format!("a-dot {}", guard_class(x.guard)));
        s.text(cp_x + 14.0, y, "a-mono-s", &clip(&format!("{} → #{}", x.endpoint, x.channel), 38));
    }
    let ly = hooks_top + 30.0 + n * 16.0;
    s.text(cp_x + 14.0, ly, "a-col", "NODE LINKS");
    s.text(cp_x + 14.0, ly + 18.0, "a-meta", "each node dials out to it");
    bottom = bottom.max(TOP + cp_h);

    // Machines, each with a tile per node.
    let (mx, mw) = (cols[2].0, cols[2].1);
    let tile_w = (mw - 24.0 - 12.0) / 3.0;
    let mut y = TOP;
    let mut machine_y = vec![];
    for m in &f.machines {
        let rows = m.nodes.len().div_ceil(3) as f64;
        let h = 40.0 + rows * 46.0;
        s.rect(mx, y, mw, h, 9.0, if m.online() { "a-group" } else { "a-group a-off" });
        if let Some(os) = m.os {
            s.logo(os, mx + 12.0, y + 10.0, 14.0, true);
        }
        s.text(mx + if m.os.is_some() { 32.0 } else { 12.0 }, y + 22.0, "a-name", &m.name);
        for (i, nd) in m.nodes.iter().enumerate() {
            let tx = mx + 12.0 + (i % 3) as f64 * (tile_w + 6.0);
            let ty = y + 34.0 + (i / 3) as f64 * 46.0;
            let class = match (nd.online, nd.role) {
                (false, _) => "a-tile a-off",
                (true, Role::Agents) => "a-tile a-agents",
                (true, Role::Service) => "a-tile",
            };
            s.rect(tx, ty, tile_w, 40.0, 6.0, class);
            s.text(tx + 8.0, ty + 16.0, "a-mono-s", &clip(&nd.user, 19));
            let what = if nd.sessions > 0 {
                format!("{} · {}", nd.name, super::count(nd.sessions, "session", "sessions"))
            } else {
                nd.name.clone()
            };
            s.text(tx + 8.0, ty + 31.0, "a-meta-s", &clip(&what, 24));
        }
        lines.path(
            &bez(cp_x + cp_w, TOP + cp_h - 40.0, mx, y + 20.0),
            if m.online() { "e e-link" } else { "e e-link e-off" },
        );
        machine_y.push((y, h));
        y += h + 10.0;
    }
    bottom = bottom.max(y);

    // Outside services.
    let ox = cols[3].0;
    for (i, o) in f.outbound.iter().enumerate() {
        let oy = TOP + i as f64 * 64.0;
        s.rect(ox, oy, 286.0, 52.0, 9.0, "a-card");
        s.logo(o.brand.logo, ox + 14.0, oy + 15.0, 22.0, false);
        s.text(ox + 46.0, oy + 22.0, "a-name", &o.brand.name);
        s.text(ox + 46.0, oy + 40.0, "a-meta", &clip(&o.why, 34));
        for (m, (my, _)) in f.machines.iter().zip(&machine_y) {
            if m.nodes.iter().any(|n| o.from.contains(&n.name)) {
                lines.path(&bez(mx + mw, my + 20.0, ox, oy + 26.0), "e e-out");
            }
        }
        bottom = bottom.max(oy + 52.0);
    }

    let lh = legend(&mut s, f, 32.0, bottom + 40.0, W - 64.0);
    let h = bottom + 40.0 + lh + 24.0;
    (format!("{}{}", lines.o, s.o), W, h)
}
