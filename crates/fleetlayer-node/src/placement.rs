//! Where a node runs, for the dashboard's Architecture page (its Network & exposure layout, and the Cloud layout's
//! machines nested in their hosts): what kind of machine it is (a physical machine, a virtual machine or a container,
//! and which hypervisor, container engine or cloud), the networks it's on and the TCP ports it listens on beyond its
//! own loopback. Sent in the `node.status` reading every minute, under `placement`.
//!
//! The node finds these itself; node.yaml's `placement:` corrects what it can't know (the machine a VM runs on) or gets
//! wrong, and `ports: false` leaves the ports out. IPv4 networks only: whether a global IPv6 address takes connections
//! from outside depends on a router the node can't see.

use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

/// `placement:` in node.yaml.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PlacementConfig {
    /// `machine`, `vm` or `container`, when the node's own guess is wrong.
    #[serde(default)]
    pub kind: Option<String>,
    /// The machine this one runs on (a VM's or container's host), as the fleet names that machine.
    #[serde(default)]
    pub host: Option<String>,
    /// The cloud or hosting company (`hetzner`, `aws`), when the node's own guess is wrong or missing.
    #[serde(default)]
    pub provider: Option<String>,
    /// Report the ports it listens on. Default true.
    #[serde(default = "yes")]
    pub ports: bool,
}

impl Default for PlacementConfig {
    fn default() -> Self {
        PlacementConfig { kind: None, host: None, provider: None, ports: true }
    }
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Placement {
    /// `machine`, `vm` or `container`.
    pub kind: String,
    /// The hypervisor or container engine (`kvm`, `lxc`, `docker`), when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    pub networks: Vec<Network>,
    pub listening: Vec<Listen>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Network {
    /// `tailnet` (Tailscale's 100.64.0.0/10), `vpn` (WireGuard, ZeroTier and other tunnels), `lan` (a private range)
    /// or `public`.
    pub kind: &'static str,
    pub interface: String,
    /// The network's prefix (`192.168.1.0/24`); for a public address, the address itself (`/32`).
    pub cidr: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Listen {
    pub port: u16,
    /// `all` (every address the machine has), or the kind of the one network it's bound to (`lan`, `tailnet`, …).
    pub on: String,
}

/// At most this many ports: a machine running many dev servers shouldn't fill the reading.
const MAX_PORTS: usize = 64;

/// Everything above, found now.
pub async fn detect(cfg: &PlacementConfig) -> Placement {
    let cfg = cfg.clone();
    tokio::task::spawn_blocking(move || detect_blocking(&cfg)).await.unwrap_or_default()
}

fn detect_blocking(cfg: &PlacementConfig) -> Placement {
    let (kind, engine, provider) = machine_kind();
    let networks = networks();
    let listening = if cfg.ports { listening(&networks) } else { vec![] };
    Placement {
        kind: cfg.kind.clone().unwrap_or(kind.to_string()),
        engine: if cfg.kind.is_some() { None } else { engine.map(String::from) },
        provider: cfg.provider.clone().or(provider.map(String::from)),
        host: cfg.host.clone(),
        networks,
        listening,
    }
}

// ------------------------------------------------------------------ what kind of machine

#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "used only on linux"))]
/// What a Linux machine says about itself: the markers a container leaves, its firmware's vendor and product.
#[derive(Debug, Default)]
struct Signs {
    dockerenv: bool,
    containerenv: bool,
    /// `/run/systemd/container`, or `container=` in PID 1's environment.
    container: Option<String>,
    cgroup: String,
    proc_version: String,
    sys_vendor: String,
    product: String,
    chassis_tag: String,
    hypervisor_type: String,
    cpu_hypervisor: bool,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "used only on linux"))]
fn read(path: &str) -> String {
    std::fs::read_to_string(path).map(|s| s.trim().to_string()).unwrap_or_default()
}

#[cfg(target_os = "linux")]
fn machine_kind() -> (&'static str, Option<&'static str>, Option<&'static str>) {
    let environ = std::fs::read("/proc/1/environ").unwrap_or_default();
    let from_environ = environ
        .split(|b| *b == 0)
        .find_map(|v| v.strip_prefix(b"container="))
        .map(|v| String::from_utf8_lossy(v).into_owned());
    let signs = Signs {
        dockerenv: std::path::Path::new("/.dockerenv").exists(),
        containerenv: std::path::Path::new("/run/.containerenv").exists(),
        container: Some(read("/run/systemd/container")).filter(|s| !s.is_empty()).or(from_environ),
        cgroup: read("/proc/self/cgroup"),
        proc_version: read("/proc/version"),
        sys_vendor: read("/sys/class/dmi/id/sys_vendor"),
        product: read("/sys/class/dmi/id/product_name"),
        chassis_tag: read("/sys/class/dmi/id/chassis_asset_tag"),
        hypervisor_type: read("/sys/hypervisor/type"),
        cpu_hypervisor: read("/proc/cpuinfo").lines().any(|l| l.starts_with("flags") && l.contains(" hypervisor")),
    };
    classify(&signs)
}

#[cfg(target_os = "macos")]
fn machine_kind() -> (&'static str, Option<&'static str>, Option<&'static str>) {
    let out = std::process::Command::new("sysctl").args(["-n", "kern.hv_vmm_present"]).output();
    let vm = out.is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "1");
    if vm { ("vm", None, None) } else { ("machine", None, None) }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn machine_kind() -> (&'static str, Option<&'static str>, Option<&'static str>) {
    ("machine", None, None)
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "used only on linux"))]
/// Kind, engine and provider from what the machine says. A container first (it sees its host's firmware), then a
/// hypervisor or cloud by the firmware's vendor and product.
fn classify(s: &Signs) -> (&'static str, Option<&'static str>, Option<&'static str>) {
    let container = |e: &'static str| ("container", Some(e), None);
    match s.container.as_deref() {
        Some("lxc") | Some("lxc-libvirt") => return container("lxc"),
        Some("docker") => return container("docker"),
        Some("podman") => return container("podman"),
        Some("systemd-nspawn") => return container("nspawn"),
        Some("oci") => return container("oci"),
        _ => {}
    }
    if s.cgroup.contains("kubepods") {
        return container("kubernetes");
    }
    if s.dockerenv {
        return container("docker");
    }
    if s.containerenv {
        return container("podman");
    }
    if s.proc_version.to_lowercase().contains("microsoft") {
        return ("vm", Some("wsl"), None);
    }
    let (v, p) = (s.sys_vendor.to_lowercase(), s.product.to_lowercase());
    let cloud: &[(&str, &'static str)] = &[
        ("amazon ec2", "aws"),
        ("google", "gcp"),
        ("digitalocean", "digitalocean"),
        ("hetzner", "hetzner"),
        ("linode", "linode"),
        ("akamai", "linode"),
        ("vultr", "vultr"),
        ("scaleway", "scaleway"),
        ("upcloud", "upcloud"),
        ("openstack", "openstack"),
        ("alibaba", "alibaba"),
        ("tencent", "tencent"),
    ];
    if let Some((_, provider)) = cloud.iter().find(|(w, _)| v.contains(w) || p.contains(w)) {
        return ("vm", None, Some(provider));
    }
    // Azure's VMs are Hyper-V's, with this asset tag.
    if s.chassis_tag == "7783-7084-3265-9085-8269-3286-77" {
        return ("vm", Some("hyperv"), Some("azure"));
    }
    let engines: &[(&str, &'static str)] = &[
        ("qemu", "kvm"),
        ("kvm", "kvm"),
        ("vmware", "vmware"),
        ("virtualbox", "virtualbox"),
        ("innotek", "virtualbox"),
        ("parallels", "parallels"),
        ("bochs", "kvm"),
        ("bhyve", "bhyve"),
        ("apple virtualization", "apple"),
    ];
    if let Some((_, e)) = engines.iter().find(|(w, _)| v.contains(w) || p.contains(w)) {
        return ("vm", Some(e), None);
    }
    if v.contains("microsoft") && p.contains("virtual machine") {
        return ("vm", Some("hyperv"), None);
    }
    if s.hypervisor_type == "xen" {
        return ("vm", Some("xen"), None);
    }
    if s.cpu_hypervisor {
        return ("vm", None, None);
    }
    ("machine", None, None)
}

// ------------------------------------------------------------------ networks

/// Interfaces left out: containers' and VMs' bridges and links inside the machine, which no other machine reaches
/// through. A Proxmox host's `vmbr*` bridges hold its own LAN address, so they stay.
const INSIDE: &[&str] = &[
    "lo", "docker", "br-", "veth", "virbr", "cni", "flannel", "cali", "lxcbr", "lxdbr", "podman", "kube-", "vnet",
    "tap", "fwbr", "fwpr", "fwln", "incusbr", "cilium", "weave", "vxlan", "bridge", "anpi", "awdl", "llw",
];

fn kind_of(interface: &str, ip: Ipv4Addr) -> Option<&'static str> {
    if ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() {
        return None;
    }
    let o = ip.octets();
    let tailnet = o[0] == 100 && (64..128).contains(&o[1]);
    if interface.starts_with("tailscale") || tailnet {
        return Some("tailnet");
    }
    if ["wg", "zt", "tun", "utun", "ppp", "nebula", "ipsec"].iter().any(|p| interface.starts_with(p)) {
        return Some("vpn");
    }
    if ip.is_private() {
        return Some("lan");
    }
    Some("public")
}

fn cidr(ip: Ipv4Addr, prefix: u32, kind: &str) -> String {
    if kind == "public" {
        return format!("{ip}/32");
    }
    let mask = if prefix == 0 { 0 } else { u32::MAX << (32 - prefix) };
    format!("{}/{prefix}", Ipv4Addr::from(u32::from(ip) & mask))
}

#[cfg(unix)]
fn networks() -> Vec<Network> {
    let mut out: Vec<Network> = vec![];
    let Ok(addrs) = nix::ifaddrs::getifaddrs() else { return out };
    for a in addrs {
        let name = a.interface_name;
        if INSIDE.iter().any(|p| name.starts_with(p)) {
            continue;
        }
        let Some(ip) = a.address.as_ref().and_then(|s| s.as_sockaddr_in()).map(|s| s.ip()) else { continue };
        let prefix = a.netmask.as_ref().and_then(|s| s.as_sockaddr_in()).map_or(32, |m| u32::from(m.ip()).count_ones());
        let Some(kind) = kind_of(&name, ip) else { continue };
        let n = Network { kind, interface: name.clone(), cidr: cidr(ip, prefix, kind) };
        if !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

#[cfg(not(unix))]
fn networks() -> Vec<Network> {
    vec![]
}

// ------------------------------------------------------------------ ports

/// One listening socket: its address (None: every address) and port.
type Bound = (Option<Ipv4Addr>, u16);

#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "used only on linux"))]
/// The listening sockets in `/proc/net/tcp` (IPv4) or `tcp6` (IPv6): loopback ones left out, IPv6 ones bound to a
/// specific address too (only IPv4 networks are reported), `::` and `0.0.0.0` as every address.
fn parse_proc_net(text: &str, v6: bool) -> Vec<Bound> {
    let mut out = vec![];
    for line in text.lines().skip(1) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 4 || f[3] != "0A" {
            continue;
        }
        let Some((addr, port)) = f[1].split_once(':') else { continue };
        let Ok(port) = u16::from_str_radix(port, 16) else { continue };
        if v6 {
            if addr.chars().all(|c| c == '0') {
                out.push((None, port));
            } else if let Some(v4) = addr.strip_prefix("0000000000000000FFFF0000") {
                // An IPv4 address mapped into IPv6.
                if let Ok(n) = u32::from_str_radix(v4, 16) {
                    let ip = Ipv4Addr::from(n.swap_bytes());
                    if !ip.is_loopback() {
                        out.push((Some(ip), port));
                    }
                }
            }
            continue;
        }
        let Ok(n) = u32::from_str_radix(addr, 16) else { continue };
        let ip = Ipv4Addr::from(n.swap_bytes());
        if ip.is_unspecified() {
            out.push((None, port));
        } else if !ip.is_loopback() {
            out.push((Some(ip), port));
        }
    }
    out
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "used only on macos"))]
/// The listening sockets in `netstat -an -p tcp` on macOS: `tcp4 0 0 *.22 *.* LISTEN`, `tcp46 … *.443 …`,
/// `tcp4 … 192.168.1.5.8080 …`.
fn parse_netstat(text: &str) -> Vec<Bound> {
    let mut out = vec![];
    for line in text.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 6 || !f[0].starts_with("tcp") || f[5] != "LISTEN" {
            continue;
        }
        let Some((addr, port)) = f[3].rsplit_once('.') else { continue };
        let Ok(port) = port.parse() else { continue };
        if addr == "*" {
            out.push((None, port));
        } else if let Ok(ip) = addr.parse::<Ipv4Addr>()
            && !ip.is_loopback()
        {
            out.push((Some(ip), port));
        }
    }
    out
}

/// Each port once, with where it listens: every address, or the kind of the network its address is on. A socket on an
/// address of a network left out (a container bridge) isn't reachable from another machine, so it's left out too.
fn listens(bound: Vec<Bound>, networks: &[Network]) -> Vec<Listen> {
    let mut out: Vec<Listen> = vec![];
    for (ip, port) in bound {
        let on = match ip {
            None => "all".to_string(),
            Some(ip) => match networks.iter().find(|n| contains(&n.cidr, ip)) {
                Some(n) => n.kind.to_string(),
                None => continue,
            },
        };
        match out.iter_mut().find(|l| l.port == port) {
            Some(l) if on == "all" => l.on = on,
            Some(_) => {}
            None => out.push(Listen { port, on }),
        }
    }
    out.sort();
    out.truncate(MAX_PORTS);
    out
}

fn contains(cidr: &str, ip: Ipv4Addr) -> bool {
    let Some((net, prefix)) = cidr.split_once('/') else { return false };
    let (Ok(net), Ok(prefix)) = (net.parse::<Ipv4Addr>(), prefix.parse::<u32>()) else { return false };
    let mask = if prefix == 0 { 0 } else { u32::MAX << (32 - prefix.min(32)) };
    u32::from(ip) & mask == u32::from(net) & mask
}

#[cfg(target_os = "linux")]
fn listening(networks: &[Network]) -> Vec<Listen> {
    let mut bound = parse_proc_net(&read("/proc/net/tcp"), false);
    bound.extend(parse_proc_net(&read("/proc/net/tcp6"), true));
    listens(bound, networks)
}

#[cfg(target_os = "macos")]
fn listening(networks: &[Network]) -> Vec<Listen> {
    let out = std::process::Command::new("netstat").args(["-an", "-p", "tcp"]).output();
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    listens(parse_netstat(&text), networks)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn listening(_: &[Network]) -> Vec<Listen> {
    vec![]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn containers_vms_and_clouds_are_told_apart() {
        let s = |f: fn(&mut Signs)| {
            let mut s = Signs::default();
            f(&mut s);
            classify(&s)
        };
        assert_eq!(s(|s| s.container = Some("lxc".into())), ("container", Some("lxc"), None));
        // A container sees its host's firmware: the container wins.
        assert_eq!(
            s(|s| {
                s.dockerenv = true;
                s.sys_vendor = "QEMU".into();
            }),
            ("container", Some("docker"), None)
        );
        assert_eq!(s(|s| s.cgroup = "0::/kubepods/burstable/pod1".into()).1, Some("kubernetes"));
        assert_eq!(s(|s| s.product = "Standard PC (Q35 + ICH9, 2009)".into()), ("machine", None, None));
        assert_eq!(s(|s| s.sys_vendor = "QEMU".into()), ("vm", Some("kvm"), None));
        assert_eq!(s(|s| s.sys_vendor = "Hetzner".into()), ("vm", None, Some("hetzner")));
        assert_eq!(s(|s| s.sys_vendor = "Amazon EC2".into()), ("vm", None, Some("aws")));
        assert_eq!(
            s(|s| {
                s.sys_vendor = "Microsoft Corporation".into();
                s.product = "Virtual Machine".into();
                s.chassis_tag = "7783-7084-3265-9085-8269-3286-77".into();
            }),
            ("vm", Some("hyperv"), Some("azure"))
        );
        assert_eq!(s(|s| s.cpu_hypervisor = true), ("vm", None, None));
        assert_eq!(s(|s| s.sys_vendor = "Dell Inc.".into()), ("machine", None, None));
    }

    #[test]
    fn networks_get_a_kind_and_a_prefix() {
        let ip = |s: &str| s.parse::<Ipv4Addr>().unwrap();
        assert_eq!(kind_of("tailscale0", ip("100.101.2.3")), Some("tailnet"));
        assert_eq!(kind_of("utun4", ip("100.101.2.3")), Some("tailnet"));
        assert_eq!(kind_of("wg0", ip("10.8.0.2")), Some("vpn"));
        assert_eq!(kind_of("eth0", ip("192.168.1.20")), Some("lan"));
        assert_eq!(kind_of("eth0", ip("203.0.113.7")), Some("public"));
        assert_eq!(kind_of("eth0", ip("169.254.1.1")), None);
        assert_eq!(cidr(ip("192.168.1.20"), 24, "lan"), "192.168.1.0/24");
        assert_eq!(cidr(ip("203.0.113.7"), 24, "public"), "203.0.113.7/32");
        assert!(contains("10.0.0.0/8", ip("10.1.2.3")) && !contains("10.0.0.0/24", ip("10.0.1.3")));
    }

    #[test]
    fn listening_sockets_are_read_and_loopback_left_out() {
        let tcp = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 00000000:0016 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 1 1 0 100 0 0 10 0
   1: 0100007F:0CEA 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 2 1 0 100 0 0 10 0
   2: 1401A8C0:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 3 1 0 100 0 0 10 0
   3: 1401A8C0:D2A4 0501A8C0:01BB 01 00000000:00000000 00:00000000 00000000  1000        0 4 1 0 100 0 0 10 0
";
        let ip = |s: &str| s.parse::<Ipv4Addr>().unwrap();
        assert_eq!(parse_proc_net(tcp, false), vec![(None, 22), (Some(ip("192.168.1.20")), 8080)]);
        let tcp6 = "  sl  local_address                         remote_address                        st
   0: 00000000000000000000000000000000:01BB 00000000000000000000000000000000:0000 0A
   1: 00000000000000000000000001000000:1F91 00000000000000000000000000000000:0000 0A
";
        assert_eq!(parse_proc_net(tcp6, true), vec![(None, 443)]);
        let netstat = "Active Internet connections (including servers)
Proto Recv-Q Send-Q  Local Address          Foreign Address        (state)
tcp4       0      0  *.22                   *.*                    LISTEN
tcp4       0      0  127.0.0.1.7680         *.*                    LISTEN
tcp46      0      0  *.443                  *.*                    LISTEN
tcp4       0      0  100.101.2.3.9000       *.*                    LISTEN
tcp4       0      0  192.168.1.5.50000      17.1.2.3.443           ESTABLISHED
";
        assert_eq!(parse_netstat(netstat), vec![(None, 22), (None, 443), (Some(ip("100.101.2.3")), 9000)]);
        let nets = vec![
            Network { kind: "lan", interface: "eth0".into(), cidr: "192.168.1.0/24".into() },
            Network { kind: "tailnet", interface: "tailscale0".into(), cidr: "100.101.2.3/32".into() },
        ];
        let l = listens(
            vec![
                (Some(ip("192.168.1.20")), 8080),
                (None, 22),
                (Some(ip("172.17.0.1")), 5000),
                (Some(ip("192.168.1.20")), 22),
            ],
            &nets,
        );
        assert_eq!(
            l,
            vec![Listen { port: 22, on: "all".into() }, Listen { port: 8080, on: "lan".into() }],
            "a container bridge's socket is left out; a port bound everywhere is `all`"
        );
    }

    #[test]
    fn the_config_corrects_what_the_node_guesses() {
        let cfg =
            PlacementConfig { kind: Some("vm".into()), host: Some("rack-1".into()), provider: None, ports: false };
        let p = detect_blocking(&cfg);
        assert_eq!((p.kind.as_str(), p.host.as_deref(), p.engine.as_deref()), ("vm", Some("rack-1"), None));
        assert!(p.listening.is_empty());
    }
}
