//! Network & exposure: what each machine is (physical, a VM or a container, and what it runs on), the networks it's on
//! and the ports reachable over each. One vertical line per network (the internet, the tailnet, each VPN and LAN), one
//! row per machine, and on each network a machine is on, the ports it opens there. From each node's `placement` in its
//! `node.status` reading. VMs and containers sit under the machine they run on.

use super::{AMachine, Fleet, Svg, clip, count, text_w};

const W: f64 = 1440.0;
const TOP: f64 = 150.0;
const CARD_X: f64 = 32.0;
const CARD_W: f64 = 380.0;
const BUS_X: f64 = 460.0;
const ROW: f64 = 62.0;
const INDENT: f64 = 26.0;

/// One network column: its kind, its heading, and the networks (by CIDR) it gathers.
struct Bus {
    kind: &'static str,
    name: String,
    about: String,
    cidr: Option<String>,
}

/// The networks across the fleet: the internet (every public address), the tailnet, then each VPN and LAN by prefix.
fn buses(machines: &[&AMachine]) -> Vec<Bus> {
    let nets: Vec<_> = machines.iter().filter_map(|m| m.placement.as_ref()).flat_map(|p| &p.networks).collect();
    let mut out = vec![];
    if nets.iter().any(|n| n.kind == "public") {
        out.push(Bus { kind: "public", name: "Internet".into(), about: "public addresses".into(), cidr: None });
    }
    if nets.iter().any(|n| n.kind == "tailnet") {
        out.push(Bus { kind: "tailnet", name: "Tailnet".into(), about: "Tailscale".into(), cidr: None });
    }
    for (kind, name) in [("vpn", "VPN"), ("lan", "LAN")] {
        let mut cidrs: Vec<&str> = nets.iter().filter(|n| n.kind == kind).map(|n| n.cidr.as_str()).collect();
        cidrs.sort();
        cidrs.dedup();
        for c in cidrs {
            out.push(Bus { kind, name: name.into(), about: c.to_string(), cidr: Some(c.to_string()) });
        }
    }
    out
}

/// A port's usual service, for the ones people know by name.
fn service(port: u16) -> Option<&'static str> {
    Some(match port {
        22 => "ssh",
        25 => "smtp",
        53 => "dns",
        80 => "http",
        443 => "https",
        445 => "smb",
        3306 => "mysql",
        3389 => "rdp",
        5432 => "postgres",
        5900 => "vnc",
        6379 => "redis",
        8006 => "proxmox",
        9100 => "metrics",
        _ => return None,
    })
}

/// The ports a machine opens on a network: those on every address, and those bound to that kind of network.
fn reachable(m: &AMachine, bus: &Bus) -> Option<Vec<u16>> {
    let p = m.placement.as_ref()?;
    let on = p.networks.iter().any(|n| n.kind == bus.kind && bus.cidr.as_ref().is_none_or(|c| *c == n.cidr));
    if !on {
        return None;
    }
    let mut ports: Vec<u16> =
        p.listening.iter().filter(|l| l.on == "all" || l.on == bus.kind).map(|l| l.port).collect();
    ports.sort();
    ports.dedup();
    Some(ports)
}

/// "22 ssh · 443 https", cut to fit `chars` with "+n" for the rest.
fn ports_label(ports: &[u16], chars: usize) -> String {
    if ports.is_empty() {
        return "no open ports".into();
    }
    let words: Vec<String> = ports.iter().map(|p| service(*p).map_or(p.to_string(), |s| format!("{p} {s}"))).collect();
    let mut out = String::new();
    for (i, w) in words.iter().enumerate() {
        let more = words.len() - i;
        let next = if out.is_empty() { w.clone() } else { format!("{out} · {w}") };
        let tail = if more > 1 { format!(" +{}", more - 1) } else { String::new() };
        if next.chars().count() + tail.chars().count() > chars && !out.is_empty() {
            return format!("{out} +{more}");
        }
        out = next;
    }
    out
}

/// The machines in their rows: each host, then the VMs and containers that name it as their host.
fn ordered(f: &Fleet) -> Vec<(&AMachine, bool)> {
    let host_of = |m: &AMachine| m.placement.as_ref().and_then(|p| p.host.clone());
    let names: Vec<&str> = f.machines.iter().map(|m| m.name.as_str()).collect();
    let is_guest = |m: &AMachine| host_of(m).is_some_and(|h| h != m.name && names.contains(&h.as_str()));
    let mut out = vec![];
    for m in f.machines.iter().filter(|m| !is_guest(m)) {
        out.push((m, false));
        for g in f.machines.iter().filter(|g| is_guest(g) && host_of(g).as_deref() == Some(m.name.as_str())) {
            out.push((g, true));
        }
    }
    out
}

pub fn draw(f: &Fleet, title: &str) -> (String, f64, f64) {
    let mut s = Svg::new();
    let mut lines = Svg::new();
    s.text(32.0, 44.0, "a-title", &format!("{title}: networks and exposure"));
    let rows = ordered(f);
    let all: Vec<&AMachine> = rows.iter().map(|(m, _)| *m).collect();
    let buses = buses(&all);
    if buses.is_empty() {
        s.text(
            32.0,
            70.0,
            "a-sub",
            "No node reports its networks yet: nodes say where they run in their status from this version on.",
        );
        return (s.o, W, 110.0);
    }
    s.text(
        32.0,
        66.0,
        "a-sub",
        &format!(
            "{} on {}: the ports each one opens on every network it's on, from the nodes' own reports",
            count(rows.len(), "machine", "machines"),
            count(buses.len(), "network", "networks")
        ),
    );
    let cw = ((W - 32.0 - BUS_X) / buses.len() as f64).min(240.0);
    let bus_x = |k: usize| BUS_X + cw * k as f64 + cw / 2.0;
    s.text(CARD_X, 104.0, "a-col", "MACHINE");
    for (k, b) in buses.iter().enumerate() {
        let x = bus_x(k);
        s.text_mid(x, TOP - 30.0, "a-th", &b.name);
        s.text_mid(x, TOP - 15.0, "a-meta", &b.about);
    }
    let bottom = TOP + rows.len() as f64 * ROW;
    for (k, b) in buses.iter().enumerate() {
        let x = bus_x(k);
        lines.path(&format!("M{x:.1} {:.1}V{:.1}", TOP - 6.0, bottom), &format!("n-bus n-{}", b.kind));
    }

    let chars = ((cw - 24.0) / 6.0) as usize;
    let mut host_y: Option<f64> = None;
    for (i, (m, guest)) in rows.iter().enumerate() {
        let y = TOP + i as f64 * ROW;
        let x = CARD_X + if *guest { INDENT } else { 0.0 };
        let w = CARD_W - if *guest { INDENT } else { 0.0 };
        let mid = y + (ROW - 10.0) / 2.0;
        if *guest {
            if let Some(hy) = host_y {
                lines.path(&format!("M{:.1} {hy:.1}V{mid:.1}H{x:.1}", CARD_X + 12.0), "n-host");
            }
        } else {
            host_y = Some(y + ROW - 10.0);
        }
        s.rect(x, y, w, ROW - 10.0, 8.0, if m.online() { "a-card" } else { "a-card a-off" });
        s.logo(m.os.unwrap_or("linux"), x + 12.0, y + 13.0, 22.0, true);
        s.text(x + 44.0, y + 22.0, "a-name", &clip(&m.name, 30));
        let nodes: Vec<&str> = m.nodes.iter().map(|n| n.name.as_str()).collect();
        let about = match m.kind_label() {
            Some(k) => format!("{k} · {}", nodes.join(", ")),
            None => "doesn't report where it runs yet".into(),
        };
        s.text(x + 44.0, y + 39.0, "a-meta", &clip(&about, ((w - 56.0) / 6.0) as usize));

        // A line from the card across to the last network it's on, and on each one a pill with its ports there.
        let on: Vec<(usize, Vec<u16>)> =
            buses.iter().enumerate().filter_map(|(k, b)| reachable(m, b).map(|p| (k, p))).collect();
        if let Some((last, _)) = on.last() {
            lines.path(&format!("M{:.1} {mid:.1}H{:.1}", x + w, bus_x(*last)), "n-row");
        }
        for (k, ports) in on {
            let label = ports_label(&ports, chars);
            let pw = text_w(&label, 6.0) + 18.0;
            let class = match (buses[k].kind, ports.is_empty()) {
                (_, true) => "n-pill n-closed",
                ("public", _) => "n-pill n-public",
                ("lan", _) => "n-pill n-lan",
                _ => "n-pill n-private",
            };
            s.rect(bus_x(k) - pw / 2.0, mid - 11.0, pw, 22.0, 11.0, class);
            s.text_mid(bus_x(k), mid + 4.0, &format!("n-pill-t {}", class.trim_start_matches("n-pill ")), &label);
        }
    }

    // The legend, and what this does and doesn't show.
    let ly = bottom + 30.0;
    s.text(32.0, ly, "a-col", "LEGEND");
    let items = [
        ("n-pill n-public", "22 ssh", "open to the internet"),
        ("n-pill n-lan", "3000", "open to everyone on the LAN"),
        ("n-pill n-private", "22 ssh", "open to the tailnet or a VPN only"),
        ("n-pill n-closed", "no open ports", "on the network, nothing listening"),
    ];
    let mut x = 32.0;
    for (class, word, about) in items {
        let pw = text_w(word, 6.0) + 18.0;
        s.rect(x, ly + 14.0, pw, 22.0, 11.0, class);
        s.text_mid(x + pw / 2.0, ly + 29.0, &format!("n-pill-t {}", class.trim_start_matches("n-pill ")), word);
        s.text(x + pw + 10.0, ly + 29.0, "a-meta", about);
        x += pw + 10.0 + text_w(about, 6.0) + 36.0;
    }
    s.text(
        32.0,
        ly + 62.0,
        "a-meta",
        "The ports each machine listens on, beyond its own loopback, as its node reports them. A firewall in front of it can close more: this is what the machine opens, not what a scan from outside finds.",
    );
    s.text(
        32.0,
        ly + 80.0,
        "a-meta",
        "Nodes need no open port for Fleetlayer: each dials out to the control plane over an encrypted link.",
    );
    (format!("{}{}", lines.o, s.o), W, ly + 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_are_named_and_cut_to_fit() {
        assert_eq!(ports_label(&[], 30), "no open ports");
        assert_eq!(ports_label(&[22, 443], 30), "22 ssh · 443 https");
        assert_eq!(ports_label(&[22, 80, 443, 5432, 6379], 24), "22 ssh · 80 http +3");
        assert_eq!(ports_label(&[4321], 30), "4321");
    }
}
