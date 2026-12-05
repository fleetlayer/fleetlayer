//! Zones: horizontal trust zones, from the untrusted internet down to the machines, with each flow numbered and a
//! table of the flows under the picture (who talks to whom, how it's protected, over what). Made for an audit report:
//! colour only where it carries meaning.

use super::{Fleet, Guard, Svg, clip, guard_class, legend};

const W: f64 = 1440.0;

fn zone(s: &mut Svg, y: f64, h: f64, label: &str, about: &str) {
    s.rect(24.0, y, W - 48.0, h, 0.0, "a-zone");
    let w = super::text_w(label, 7.2) + 20.0;
    s.rect(24.0, y, w, 22.0, 0.0, "a-zone-tag");
    s.text(34.0, y + 15.0, "a-zone-t", label);
    // A strip of background behind the note, so a line crossing the zone's edge doesn't run through its words.
    let aw = super::text_w(about, 6.2) + 12.0;
    s.rect(W - 36.0 - aw + 6.0, y + 3.0, aw, 17.0, 0.0, "a-bg");
    s.text_end(W - 36.0, y + 15.0, "a-meta", about);
}

pub fn draw(f: &Fleet, title: &str) -> (String, f64, f64) {
    let mut s = Svg::new();
    let mut lines = Svg::new();
    s.text(32.0, 42.0, "a-title", &format!("{title}: zones and data flows"));

    // Zone 0: the services that send webhooks, and the ones the fleet calls.
    let per_row = 6usize;
    let card_w = (W - 48.0 - 36.0 - (per_row as f64 - 1.0) * 16.0) / per_row as f64;
    let sender_rows = f.senders.len().div_ceil(per_row).max(1) as f64;
    let z0 = 70.0;
    let z0h = 40.0 + sender_rows * 90.0 + 10.0;
    zone(&mut s, z0, z0h, "ZONE 0 · INTERNET", "outside the fleet, untrusted: the services that send it webhooks");
    let mut sender_at = vec![];
    for (i, x) in f.senders.iter().enumerate() {
        let cx = 42.0 + (i % per_row) as f64 * (card_w + 16.0);
        let cy = z0 + 40.0 + (i / per_row) as f64 * 90.0;
        s.rect(cx, cy, card_w, 50.0, 0.0, "a-card a-square");
        s.logo(x.brand.logo, cx + 10.0, cy + 12.0, 26.0, true);
        s.text(cx + 46.0, cy + 22.0, "a-name", &clip(&x.brand.name, 22));
        s.text(cx + 46.0, cy + 39.0, "a-mono-s", &clip(&format!("→ {}", x.endpoint), 26));
        sender_at.push((cx + card_w / 2.0, cy + 50.0));
    }
    // Zone 1: the control plane.
    let z1 = z0 + z0h + 16.0;
    let z1h = 170.0;
    zone(&mut s, z1, z1h, "ZONE 1 · CONTROL PLANE", "routes events and messages; keeps no credentials");
    let (cpx, cpw) = (W / 2.0 - 220.0, 440.0);
    s.rect(cpx, z1 + 36.0, cpw, 118.0, 0.0, "a-cp a-square");
    s.logo("fleetlayer", cpx + 14.0, z1 + 50.0, 22.0, false);
    s.text(cpx + 44.0, z1 + 66.0, "a-name", "Control plane (fleetlayer-control)");
    s.text(cpx + 14.0, z1 + 92.0, "a-mono-s", "webhook endpoints: one secret address each");
    s.text(cpx + 14.0, z1 + 110.0, "a-mono-s", "node links: every node dials out to it");
    s.text(cpx + 14.0, z1 + 128.0, "a-mono-s", "stores token hashes and the event log");

    // Flows from senders into the control plane, numbered.
    let n = f.senders.len().max(1) as f64;
    for (i, (x, (sx, sy))) in f.senders.iter().zip(&sender_at).enumerate() {
        let tx = cpx + 40.0 + (cpw - 80.0) * (i as f64 + 0.5) / n;
        let by = z1 - 8.0 - (i % per_row) as f64 * 0.0;
        lines.path(
            &format!("M{sx:.1} {sy:.1}V{by:.1}H{tx:.1}V{:.1}", z1 + 36.0),
            &format!("e {}", guard_class(x.guard)),
        );
        s.circle(*sx, sy + 14.0, 10.0, "a-num");
        s.text_mid(*sx, sy + 18.0, "a-num-t", &(i + 1).to_string());
        s.guard_mark(x.guard, *sx, (sy + 40.0).min(by - 8.0));
    }

    // Zone 2: the machines and their nodes.
    let z2 = z1 + z1h + 16.0;
    let per = 3usize;
    let mw = (W - 48.0 - 36.0 - (per as f64 - 1.0) * 18.0) / per as f64;
    let heights: Vec<f64> = f.machines.iter().map(|m| 44.0 + m.nodes.len().div_ceil(2) as f64 * 17.0 + 10.0).collect();
    let rows = f.machines.len().div_ceil(per);
    let row_h: Vec<f64> = (0..rows)
        .map(|r| heights[r * per..((r + 1) * per).min(heights.len())].iter().cloned().fold(0.0, f64::max))
        .collect();
    let z2h = 44.0 + row_h.iter().map(|h| h + 18.0).sum::<f64>();
    zone(&mut s, z2, z2h, "ZONE 2 · MACHINES", "one node per Unix user: each is its own trust boundary");
    let mut ry = z2 + 40.0;
    for (r, rh) in row_h.iter().enumerate() {
        for (k, m) in f.machines.iter().enumerate().skip(r * per).take(per) {
            let x = 42.0 + (k % per) as f64 * (mw + 18.0);
            s.rect(x, ry, mw, heights[k], 0.0, if m.online() { "a-card a-square" } else { "a-card a-square a-off" });
            if let Some(os) = m.os {
                s.logo(os, x + 12.0, ry + 10.0, 16.0, true);
            }
            s.text(x + if m.os.is_some() { 34.0 } else { 12.0 }, ry + 23.0, "a-name", &m.name);
            s.text_end(x + mw - 12.0, ry + 23.0, "a-meta", &super::count(m.nodes.len(), "node", "nodes"));
            for (j, nd) in m.nodes.iter().enumerate() {
                let nx = x + 12.0 + (j % 2) as f64 * (mw / 2.0 - 6.0);
                let ny = ry + 44.0 + (j / 2) as f64 * 17.0;
                s.text(nx, ny, "a-mono-s", &clip(&format!("{} ({})", nd.name, nd.user), 30));
            }
            lines.path(
                &format!("M{:.1} {ry:.1}V{:.1}H{:.1}V{:.1}", x + 20.0, z2 - 8.0, W / 2.0, z1 + 154.0),
                if m.online() { "e e-link" } else { "e e-link e-off" },
            );
        }
        ry += rh + 18.0;
    }

    // The outside services the fleet calls, below the machines that call them.
    let mut zb = z2 + z2h;
    if !f.outbound.is_empty() {
        let z3 = zb + 16.0;
        let rows = f.outbound.len().div_ceil(per_row) as f64;
        let z3h = 40.0 + rows * 66.0;
        zone(&mut s, z3, z3h, "ZONE 0 · INTERNET", "outside the fleet: the services its nodes call");
        for (i, o) in f.outbound.iter().enumerate() {
            let cx = 42.0 + (i % per_row) as f64 * (card_w + 16.0);
            let cy = z3 + 40.0 + (i / per_row) as f64 * 66.0;
            s.rect(cx, cy, card_w, 50.0, 0.0, "a-card a-square");
            s.logo(o.brand.logo, cx + 10.0, cy + 12.0, 26.0, true);
            s.text(cx + 46.0, cy + 22.0, "a-name", &o.brand.name);
            s.text(cx + 46.0, cy + 39.0, "a-meta", &clip(&o.why, 24));
        }
        zb = z3 + z3h;
    }

    // The table of flows.
    let ty = zb + 30.0;
    let cols =
        [(32.0, "#"), (72.0, "From"), (330.0, "To"), (620.0, "Channel"), (820.0, "Protection"), (1140.0, "Transport")];
    for (x, h) in cols {
        s.text(x, ty, "a-th", h);
    }
    s.path(&format!("M24 {:.1}H{:.1}", ty + 8.0, W - 24.0), "a-rule-strong");
    let mut rows: Vec<(String, String, String, String, String, &str, &str)> = vec![];
    for (i, x) in f.senders.iter().enumerate() {
        let prot = match x.guard {
            Guard::Signed => "signature checked, and the address's secret",
            Guard::UrlSecret => "the address's secret only",
        };
        rows.push((
            (i + 1).to_string(),
            x.brand.name.clone(),
            format!("/hooks/{}", x.endpoint),
            format!("#{}", x.channel),
            prot.into(),
            "HTTPS",
            guard_class(x.guard),
        ));
    }
    rows.push((
        String::new(),
        format!("{} nodes", f.node_count()),
        "control plane".into(),
        "—".into(),
        "node token, and its own key".into(),
        "encrypted, dialled out",
        "e-link",
    ));
    for o in &f.outbound {
        rows.push((
            String::new(),
            clip(&o.from.join(", "), 34),
            o.brand.name.clone(),
            "—".into(),
            "the plugin's own sign-in".into(),
            "HTTPS",
            "e-out",
        ));
    }
    let mut y = ty + 28.0;
    for (num, from, to, ch, prot, tr, class) in &rows {
        s.rect(24.0, y - 14.0, 4.0, 20.0, 0.0, &format!("a-mark {class}"));
        s.text(cols[0].0 + 8.0, y, "a-td", num);
        s.text(cols[1].0, y, "a-td", from);
        s.text(cols[2].0, y, "a-mono-s", &clip(to, 40));
        s.text(cols[3].0, y, "a-td", ch);
        s.text(cols[4].0, y, "a-td", prot);
        s.text(cols[5].0, y, "a-td", tr);
        s.path(&format!("M24 {:.1}H{:.1}", y + 9.0, W - 24.0), "a-rule");
        y += 26.0;
    }

    let lh = legend(&mut s, f, 32.0, y + 20.0, W - 64.0);
    (format!("{}{}", lines.o, s.o), W, y + 20.0 + lh + 20.0)
}
