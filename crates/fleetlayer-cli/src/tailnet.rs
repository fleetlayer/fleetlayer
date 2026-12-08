//! Serving the control plane on the machine's tailnet name, so a phone on the same tailnet reaches it over https with
//! nothing to set up (sc-11018): `fleetlayer up` finds Tailscale and runs `tailscale serve` in front of the control
//! plane's local port. Private to the tailnet (`serve`, never `funnel`): only the person's own devices reach it.

use std::process::Command;

/// What `tailscale status --json` says about this machine.
#[derive(Debug, PartialEq)]
pub struct Tailnet {
    /// The machine's name on the tailnet, without the trailing dot (`laptop.tail1234.ts.net`).
    pub name: String,
    /// Whether the tailnet hands out https certificates (HTTPS turned on in its DNS settings).
    pub certificates: bool,
    /// Whether a phone (iOS or Android) is already on the tailnet, so `up` needn't say to sign it in.
    pub phone: bool,
}

/// Why Tailscale can't serve the control plane here, in the words `up` shows.
#[derive(Debug, PartialEq)]
pub enum NotHere {
    /// No `tailscale` command.
    Missing,
    /// Installed, but signed out or stopped (`BackendState` other than `Running`).
    NotRunning,
    /// Running, but the tailnet has no MagicDNS name for this machine.
    NoName,
}

/// Read `tailscale status --json`.
pub fn parse_status(json: &str) -> Result<Tailnet, NotHere> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|_| NotHere::NotRunning)?;
    if v["BackendState"].as_str() != Some("Running") {
        return Err(NotHere::NotRunning);
    }
    let name = v["Self"]["DNSName"].as_str().unwrap_or("").trim_end_matches('.').to_ascii_lowercase();
    if name.is_empty() || !name.contains('.') {
        return Err(NotHere::NoName);
    }
    let certificates = v["CertDomains"].as_array().is_some_and(|d| {
        d.iter().any(|c| c.as_str().is_some_and(|c| c.trim_end_matches('.').eq_ignore_ascii_case(&name)))
    });
    let phone = v["Peer"].as_object().into_iter().flatten().any(|(_, p)| {
        p["OS"].as_str().is_some_and(|os| os.eq_ignore_ascii_case("ios") || os.eq_ignore_ascii_case("android"))
    });
    Ok(Tailnet { name, certificates, phone })
}

pub fn detect() -> Result<Tailnet, NotHere> {
    let out = Command::new("tailscale").args(["status", "--json"]).output().map_err(|_| NotHere::Missing)?;
    parse_status(&String::from_utf8_lossy(&out.stdout))
}

/// The https port that should front `local` (`http://127.0.0.1:<port>`), given `tailscale serve status --json`, and
/// whether it already does (so running `up` again changes nothing). A new one is 443 when that's free, otherwise the
/// first free port from 8443.
pub fn pick_port(serve_json: &str, name: &str, local: u16) -> Option<(u16, bool)> {
    let v: serde_json::Value = serde_json::from_str(serve_json).unwrap_or_default();
    let target = format!("http://127.0.0.1:{local}");
    let mut taken = std::collections::BTreeSet::new();
    for (port, _) in v["TCP"].as_object().into_iter().flatten() {
        if let Ok(p) = port.parse::<u16>() {
            taken.insert(p);
        }
    }
    for (host, web) in v["Web"].as_object().into_iter().flatten() {
        let Some((h, port)) = host.rsplit_once(':') else { continue };
        let Ok(port) = port.parse::<u16>() else { continue };
        let ours = web["Handlers"]["/"]["Proxy"].as_str().is_some_and(|p| {
            let p = p.trim_end_matches('/');
            p == target || p == format!("http://localhost:{local}")
        });
        if ours && h.eq_ignore_ascii_case(name) {
            return Some((port, true));
        }
    }
    std::iter::once(443).chain(8443..9443).find(|p| !taken.contains(p)).map(|p| (p, false))
}

/// The address the phone uses for a port: no `:443`.
pub fn address(name: &str, port: u16) -> String {
    if port == 443 { format!("https://{name}") } else { format!("https://{name}:{port}") }
}

/// Serve `http://127.0.0.1:<local>` on the tailnet name, in the background (it outlives this command and comes back
/// after a restart). Answers the address. An error says what the person does next.
pub fn serve(t: &Tailnet, local: u16) -> anyhow::Result<String> {
    let status = Command::new("tailscale").args(["serve", "status", "--json"]).output()?;
    let (port, already) = pick_port(&String::from_utf8_lossy(&status.stdout), &t.name, local)
        .ok_or_else(|| anyhow::anyhow!("every port from 8443 to 9442 is already served on this machine"))?;
    let addr = address(&t.name, port);
    if already {
        return Ok(addr);
    }
    let out = Command::new("tailscale")
        .args(["serve", "--bg", "--yes", &format!("--https={port}"), &format!("http://127.0.0.1:{local}")])
        .output()?;
    if !out.status.success() {
        let err = format!("{}{}", String::from_utf8_lossy(&out.stderr), String::from_utf8_lossy(&out.stdout));
        anyhow::bail!("{}", explain(&err));
    }
    Ok(addr)
}

/// What to do about a refusal from `tailscale serve`.
pub fn explain(err: &str) -> String {
    let lower = err.to_ascii_lowercase();
    if lower.contains("access denied") || lower.contains("operator") {
        return "Tailscale needs your permission to serve this machine. Run this once, then fleetlayer up again:\n  \
                sudo tailscale set --operator=$USER"
            .into();
    }
    if let Some(link) = err.split_whitespace().find(|w| w.starts_with("https://login.tailscale.com/")) {
        return format!("Turn on HTTPS for your tailnet here, then run fleetlayer up again:\n  {link}");
    }
    format!("tailscale serve didn't start: {}", err.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_machine_name_and_whether_certificates_are_on() {
        let on = r#"{"BackendState":"Running","Self":{"DNSName":"Laptop.tail1234.ts.net."},"CertDomains":["laptop.tail1234.ts.net"]}"#;
        assert_eq!(
            parse_status(on),
            Ok(Tailnet { name: "laptop.tail1234.ts.net".into(), certificates: true, phone: false })
        );
        let with_phone = r#"{"BackendState":"Running","Self":{"DNSName":"l.t.ts.net."},"Peer":{"k":{"OS":"iOS"}}}"#;
        assert!(parse_status(with_phone).unwrap().phone);
        let off = r#"{"BackendState":"Running","Self":{"DNSName":"laptop.tail1234.ts.net."},"CertDomains":null}"#;
        assert!(!parse_status(off).unwrap().certificates);
        assert_eq!(parse_status(r#"{"BackendState":"NeedsLogin","Self":{}}"#), Err(NotHere::NotRunning));
        assert_eq!(parse_status(r#"{"BackendState":"Running","Self":{"DNSName":""}}"#), Err(NotHere::NoName));
        assert_eq!(parse_status("not json"), Err(NotHere::NotRunning));
    }

    #[test]
    fn keeps_a_port_already_serving_the_control_plane_and_otherwise_takes_a_free_one() {
        let ours = r#"{"TCP":{"8443":{"HTTPS":true}},"Web":{"laptop.t.ts.net:8443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:7600"}}}}}"#;
        assert_eq!(pick_port(ours, "laptop.t.ts.net", 7600), Some((8443, true)), "running up again changes nothing");
        assert_eq!(
            pick_port("{}", "laptop.t.ts.net", 7600),
            Some((443, false)),
            "nothing served: the plain https port"
        );
        let other = r#"{"TCP":{"443":{"HTTPS":true},"8443":{}},"Web":{"laptop.t.ts.net:443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:3000"}}}}}"#;
        assert_eq!(pick_port(other, "laptop.t.ts.net", 7600), Some((8444, false)), "443 and 8443 are someone else's");
    }

    #[test]
    fn addresses_leave_out_the_default_port() {
        assert_eq!(address("laptop.t.ts.net", 443), "https://laptop.t.ts.net");
        assert_eq!(address("laptop.t.ts.net", 8443), "https://laptop.t.ts.net:8443");
    }

    #[test]
    fn a_refusal_becomes_the_next_step() {
        assert!(explain("Access denied: serve config denied").contains("--operator=$USER"));
        let certs = "Serve requires HTTPS. To enable, visit:\n\n  https://login.tailscale.com/f/serve?node=abc\n";
        assert!(explain(certs).contains("https://login.tailscale.com/f/serve?node=abc"));
    }
}
