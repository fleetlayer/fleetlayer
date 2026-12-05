//! Cloud: nested boxes like a cloud provider's architecture diagram. The internet's senders on the left, the control
//! plane, each machine as a group holding its nodes with their plugins, and the outside services on the right, with
//! square-cornered lines between them.

use super::{Fleet, Role, Svg, chips, clip, guard_class, legend, text_w};

const W: f64 = 1440.0;
const TOP: f64 = 100.0;

/// A labelled group box with a badge in its corner.
fn group(s: &mut Svg, (x, y, w, h): (f64, f64, f64, f64), label: &str, logo: Option<&str>, class: &str) {
    s.rect(x, y, w, h, 8.0, &format!("a-group {class}"));
    s.rect(x, y, 28.0, 28.0, 8.0, &format!("a-badge {class}"));
    if let Some(l) = logo {
        s.logo(l, x + 6.0, y + 6.0, 16.0, true);
    }
    s.text(x + 38.0, y + 19.0, "a-group-t", label);
}

struct Tile {
    h: f64,
}

/// A node's height inside a machine `w` wide: its header and its plugins' chips.
fn node_h(plugins: &[String], w: f64) -> f64 {
    let mut rows = 1.0;
    let mut x = 0.0;
    for p in plugins {
        let cw = text_w(p, 6.0) + 16.0;
        if x > 0.0 && x + cw > w - 20.0 {
            rows += 1.0;
            x = 0.0;
        }
        x += cw;
    }
    if plugins.is_empty() { 40.0 } else { 44.0 + rows * 20.0 }
}

pub fn draw(f: &Fleet, title: &str) -> (String, f64, f64) {
    let mut s = Svg::new();
    let mut lines = Svg::new();
    s.text(32.0, 44.0, "a-title", title);
    s.text(
        32.0,
        66.0,
        "a-sub",
        &format!("{} machines · {} nodes · {} webhook endpoints", f.machines.len(), f.node_count(), f.senders.len()),
    );

    // The internet: the services that post to the fleet's webhooks.
    let (ix, iw) = (24.0, 250.0);
    let ih = 52.0 + f.senders.len().max(1) as f64 * 70.0;
    group(&mut s, (ix, TOP, iw, ih), "Internet: webhook senders", None, "a-dashed");
    let mut sender_y = vec![];
    for (i, x) in f.senders.iter().enumerate() {
        let y = TOP + 44.0 + i as f64 * 70.0;
        s.rect(ix + 14.0, y, iw - 28.0, 52.0, 8.0, "a-card");
        s.logo(x.brand.logo, ix + 26.0, y + 13.0, 26.0, false);
        s.text(ix + 62.0, y + 22.0, "a-name", &clip(&x.brand.name, 20));
        s.text(ix + 62.0, y + 39.0, "a-meta", &format!("{} events", x.events));
        sender_y.push(y + 26.0);
    }

    // The control plane, with the endpoint each sender posts to.
    let (cx, cw) = (318.0, 240.0);
    let ch = (110.0 + f.senders.len() as f64 * 18.0 + 60.0).max(220.0);
    s.rect(cx, TOP + 40.0, cw, ch, 10.0, "a-cp");
    s.logo("fleetlayer", cx + 14.0, TOP + 54.0, 24.0, false);
    s.text(cx + 46.0, TOP + 66.0, "a-name", "Control plane");
    s.text(cx + 46.0, TOP + 82.0, "a-mono-s", "fleetlayer-control");
    s.text(cx + 14.0, TOP + 112.0, "a-col", "WEBHOOK ENDPOINTS");
    for (i, (x, sy)) in f.senders.iter().zip(&sender_y).enumerate() {
        let ty = TOP + 130.0 + i as f64 * 18.0;
        s.text(cx + 22.0, ty + 4.0, "a-mono-s", &clip(&format!("/hooks/{}", x.endpoint), 30));
        let mid = ix + iw + 18.0 + (i % 6) as f64 * 4.0;
        lines.path(
            &format!("M{:.1} {sy:.1}H{mid:.1}V{ty:.1}H{cx:.1}", ix + iw - 14.0),
            &format!("e {}", guard_class(x.guard)),
        );
        s.guard_mark(x.guard, ix + iw - 2.0, *sy);
    }
    let link_y = TOP + 40.0 + ch - 30.0;
    s.text(cx + 14.0, link_y, "a-col", "NODE LINKS");
    s.text(cx + 14.0, link_y + 16.0, "a-meta", "outbound from every node");

    // Machines in two columns, each a group of its nodes.
    let (mx0, mw) = (604.0, 276.0);
    let col_x = [mx0, mx0 + mw + 24.0];
    let mut col_y = [TOP, TOP];
    let mut placed = vec![];
    // A VM or container goes right under the machine it runs on, in the same column, and says so.
    let host_of = |m: &super::AMachine| m.placement.as_ref().and_then(|p| p.host.clone());
    let is_guest =
        |m: &super::AMachine| host_of(m).is_some_and(|h| h != m.name && f.machines.iter().any(|o| o.name == h));
    let mut order: Vec<usize> = vec![];
    for (i, m) in f.machines.iter().enumerate().filter(|(_, m)| !is_guest(m)) {
        order.push(i);
        order.extend(
            f.machines
                .iter()
                .enumerate()
                .filter(|(_, g)| is_guest(g) && host_of(g).as_deref() == Some(&m.name))
                .map(|(j, _)| j),
        );
    }
    let mut last_col = 0;
    for i in order {
        let m = &f.machines[i];
        let inner = mw - 24.0;
        let tiles: Vec<Tile> = m.nodes.iter().map(|n| Tile { h: node_h(&n.plugins, inner) }).collect();
        let kind = m.kind_label();
        let head = if kind.is_some() { 54.0 } else { 44.0 };
        let h = head + tiles.iter().map(|t| t.h + 8.0).sum::<f64>() + 4.0;
        let c = if is_guest(m) {
            last_col
        } else if col_y[0] <= col_y[1] {
            0
        } else {
            1
        };
        last_col = c;
        let (x, y) = (col_x[c], col_y[c]);
        col_y[c] += h + 16.0;
        group(
            &mut s,
            (x, y, mw, h),
            &clip(&m.name, 30),
            m.os,
            if m.online() { "a-machine" } else { "a-machine a-off" },
        );
        if let Some(k) = &kind {
            s.text(x + 38.0, y + 35.0, "a-meta", &clip(k, 38));
        }
        let mut ty = y + head - 4.0;
        for (n, t) in m.nodes.iter().zip(&tiles) {
            let class = match (n.online, n.role) {
                (false, _) => "a-tile a-off",
                (true, Role::Agents) => "a-tile a-agents",
                (true, Role::Service) => "a-tile",
            };
            s.rect(x + 12.0, ty, inner, t.h, 7.0, class);
            s.text(x + 22.0, ty + 17.0, "a-mono-s", &format!("user {}", clip(&n.user, 22)));
            let what = if n.sessions > 0 {
                format!("{} · {}", n.name, super::count(n.sessions, "session", "sessions"))
            } else {
                n.name.clone()
            };
            s.text(x + 22.0, ty + 33.0, "a-small", &clip(&what, 36));
            chips(&mut s, &n.plugins, x + 22.0, ty + 42.0, inner - 20.0, "");
            ty += t.h + 8.0;
        }
        placed.push((c, x, y, i));
    }
    // Node links: a spine down each column of machines, from the control plane.
    let spine = [mx0 - 18.0, col_x[1] - 12.0];
    let top_y = TOP - 14.0;
    let last = |c: usize| placed.iter().filter(|p| p.0 == c).map(|p| p.2 + 20.0).fold(f64::NAN, f64::max);
    lines.path(&format!("M{:.1} {link_y:.1}H{:.1}", cx + cw, spine[0]), "e e-link");
    if !last(0).is_nan() {
        lines.path(&format!("M{:.1} {top_y:.1}V{:.1}", spine[0], last(0).max(link_y)), "e e-link");
    }
    if !last(1).is_nan() {
        lines.path(&format!("M{:.1} {top_y:.1}H{:.1}V{:.1}", spine[0], spine[1], last(1)), "e e-link");
    }
    for (c, x, y, _) in &placed {
        lines.path(&format!("M{:.1} {:.1}H{x:.1}", spine[*c], y + 20.0), "e e-link");
    }

    // Outside services the nodes call.
    let ox = col_x[1] + mw + 40.0;
    let ow = W - ox - 24.0;
    let mut bottom = col_y[0].max(col_y[1]).max(TOP + ih).max(TOP + 40.0 + ch);
    if !f.outbound.is_empty() {
        let oh = 52.0 + f.outbound.len() as f64 * 74.0;
        group(&mut s, (ox, TOP, ow, oh), "Services it calls", None, "a-dashed");
        for (i, o) in f.outbound.iter().enumerate() {
            let y = TOP + 44.0 + i as f64 * 74.0;
            s.rect(ox + 12.0, y, ow - 24.0, 60.0, 8.0, "a-card");
            s.logo(o.brand.logo, ox + 22.0, y + 12.0, 22.0, false);
            s.text(ox + 52.0, y + 27.0, "a-name", &clip(&o.brand.name, 16));
            s.text(ox + 22.0, y + 50.0, "a-meta", &clip(&o.why, 26));
            for (c, x, my, j) in &placed {
                if f.machines[*j].nodes.iter().any(|n| o.from.contains(&n.name)) {
                    let gx = ox - 14.0 + (i % 4) as f64 * 3.0;
                    let from_y = my + 30.0 + i as f64 * 6.0;
                    // A machine in the left column goes up the gap between the columns and over the top, never
                    // across the machines on its right.
                    let route = if *c == 0 {
                        let lane = TOP - 26.0 - (i % 4) as f64 * 4.0;
                        format!("H{:.1}V{lane:.1}H{gx:.1}", x + mw + 4.0 + (i % 4) as f64 * 2.0)
                    } else {
                        format!("H{gx:.1}")
                    };
                    lines.path(
                        &format!("M{:.1} {from_y:.1}{route}V{:.1}H{:.1}", x + mw, y + 30.0, ox + 12.0),
                        "e e-out",
                    );
                }
            }
        }
        bottom = bottom.max(TOP + oh);
    }

    let lh = legend(&mut s, f, 32.0, bottom + 30.0, W - 64.0);
    (format!("{}{}", lines.o, s.o), W, bottom + 30.0 + lh + 24.0)
}
