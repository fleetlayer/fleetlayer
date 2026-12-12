//! The phone's way in (sc-11018): the end of `fleetlayer up`, and `fleetlayer phone`, which prints a fresh code. The
//! control plane is served on the machine's tailnet name ([`crate::tailnet`]) or, without Tailscale, at a name the
//! relay gives it (docs/relay.md), and a QR code carries that address and a one-time pairing code
//! (`fleetlayer-control device pair`) to the phone's camera. Scanning it opens the app on "Connect to <machine>?", or
//! the App Store when the app isn't there yet.

use std::path::Path;
use std::process::Command;

use crate::tailnet::{self, NotHere, Tailnet};
use crate::up;

/// How a phone reaches this machine's control plane.
pub enum Reach {
    /// Served on the tailnet at this address; and whether a phone is on the tailnet already.
    Tailnet(String, bool),
    /// Served at this address through the relay, with the pin of the control plane's certificate key
    /// (`fleetlayer_tls::pin`), which the link carries so the phone talks only to this machine.
    Relay(String, Option<String>),
    /// Not reachable from a phone yet: what to do, in the reader's words.
    Not(String),
}

const TAILSCALE: &str = "https://tailscale.com/download";

/// Serve the control plane on the tailnet when Tailscale is here, and say how a phone reaches it.
pub fn reach(control_port: u16, serve: bool) -> Reach {
    match tailnet::detect() {
        Err(NotHere::Missing) => Reach::Not(format!(
            "To answer your agents from your phone, install Tailscale on this computer and on your phone, then run \
             fleetlayer up again: {TAILSCALE}"
        )),
        Err(NotHere::NotRunning) => {
            Reach::Not("Tailscale is installed but not signed in. Run tailscale up, then fleetlayer up again.".into())
        }
        Err(NotHere::NoName) => Reach::Not(
            "Turn on MagicDNS for your tailnet (in Tailscale's admin console, under DNS), then run fleetlayer up \
             again."
                .into(),
        ),
        Ok(t) if serve => match tailnet::serve(&t, control_port) {
            Ok(addr) => Reach::Tailnet(addr, t.phone),
            Err(e) => Reach::Not(certificates_first(&t, &e.to_string())),
        },
        Ok(t) => match served(&t, control_port) {
            Some(addr) => Reach::Tailnet(addr, t.phone),
            None => Reach::Not("Your phone can't reach this computer yet: run fleetlayer up first.".into()),
        },
    }
}

fn certificates_first(t: &Tailnet, err: &str) -> String {
    if !t.certificates && !err.contains("https://") {
        return "Turn on HTTPS certificates for your tailnet (in Tailscale's admin console, under DNS), then run \
                fleetlayer up again."
            .into();
    }
    err.to_string()
}

/// The address the control plane is already served at on the tailnet, if it is.
fn served(t: &Tailnet, control_port: u16) -> Option<String> {
    let out = Command::new("tailscale").args(["serve", "status", "--json"]).output().ok()?;
    match tailnet::pick_port(&String::from_utf8_lossy(&out.stdout), &t.name, control_port)? {
        (port, true) => Some(tailnet::address(&t.name, port)),
        _ => None,
    }
}

/// Fleetlayer's public relay.
pub const RELAY: &str = "https://fleetlayer.link";

/// The relay address `control.yaml` serves (`tls.relay`, and the name under it in `tls.names`), if it has one.
pub fn relay_address(control_yaml: &str) -> Option<String> {
    let v: serde_json::Value = yaml_serde::from_str(control_yaml).ok()?;
    let relay = v["tls"]["relay"].as_str()?;
    let host = relay.trim_start_matches("https://").trim_end_matches('/');
    let name =
        v["tls"]["names"].as_array()?.iter().filter_map(|n| n.as_str()).find(|n| n.ends_with(&format!(".{host}")))?;
    Some(format!("https://{name}"))
}

/// Whether `control.yaml` has TLS settings, or can't be read as YAML (then it's left alone too).
fn has_tls(control_yaml: &str) -> bool {
    yaml_serde::from_str::<serde_json::Value>(control_yaml).map_or(true, |v| !v["tls"].is_null())
}

/// The file that remembers `up` already chose about the relay for this computer: `added` once it added the block,
/// `off` after `--no-relay`. Either way `up` never claims again, so a block the person removed stays removed.
pub fn relay_choice(config: &Path) -> std::path::PathBuf {
    config.join("relay-choice")
}

/// The host in what `relay claim` printed, only if it's exactly `https://<label>.<relay's host>` with a label the
/// relay hands out (10 of a–z and 2–7): what goes into `control.yaml` is built from that, never copied.
fn claimed_host(printed: &str) -> Option<String> {
    let relay_host = RELAY.strip_prefix("https://")?;
    let label = printed.trim().strip_prefix("https://")?.strip_suffix(relay_host)?.strip_suffix('.')?;
    (label.len() == 10 && label.bytes().all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b)))
        .then(|| format!("{label}.{relay_host}"))
}

/// The block `up` adds to `control.yaml` for the relay: the name, a TLS listener only the tunnel reaches, the relay.
pub fn relay_block(host: &str, tls_port: u16) -> String {
    format!(
        "\n# The relay gives this computer an https address for your phone and passes connections through without\n\
         # opening them (fleetlayer.ai/docs/relay). Remove this block to stop using it: fleetlayer up won't add it again.\n\
         tls:\n  names: [{host}]\n  listen: 127.0.0.1:{tls_port}\n  relay: {RELAY}\n"
    )
}

/// Without Tailscale: gets this computer's name from the relay and adds it to `control.yaml`, so the control plane
/// serves it when it (re)starts. The address, or none when `control.yaml` has TLS settings of its own or `up` chose
/// before ([`relay_choice`]).
pub fn use_relay(
    control_bin: &Path,
    db: &Path,
    control_yaml: &Path,
    control_port: u16,
) -> anyhow::Result<Option<String>> {
    let text = std::fs::read_to_string(control_yaml)?;
    if let Some(addr) = relay_address(&text) {
        return Ok(Some(addr));
    }
    let choice = relay_choice(control_yaml.parent().unwrap_or(Path::new(".")));
    if has_tls(&text) || choice.exists() {
        return Ok(None);
    }
    let out = up::run(Command::new(control_bin).arg("--db").arg(db).args(["relay", "claim", "--url", RELAY]))?;
    let host = claimed_host(&out)
        .ok_or_else(|| anyhow::anyhow!("the relay answered with an address that isn't one of its names"))?;
    let addr = format!("https://{host}");
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().append(true).open(control_yaml)?;
    f.write_all(relay_block(&host, control_port.saturating_add(2)).as_bytes())?;
    std::fs::write(&choice, "added\n")?;
    Ok(Some(addr))
}

/// Waits (up to two and a half minutes) until the control plane's tunnel is open and it has its certificate.
pub async fn wait_for_relay(control_port: u16, addr: &str) -> Reach {
    let host = addr.trim_start_matches("https://");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(150);
    while std::time::Instant::now() < deadline {
        if let Some(body) = up::local_get(control_port, "127.0.0.1", "/healthz").await
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(&body)
            && v["relay"]["connected"] == true
            && v["tls"]["state"] == "ready"
        {
            return Reach::Relay(addr.to_owned(), v["tls"]["pin"].as_str().map(str::to_owned));
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
    Reach::Not(format!(
        "{host} isn't ready yet: its certificate is still on its way. Run fleetlayer phone in a minute for the code."
    ))
}

/// A new one-time code that pairs a phone with this fleet's owner, made by the control plane's own command next to its
/// database. On a fleet nobody has joined yet, the owner is made first, named after this Unix user.
pub fn pair_code(control_bin: &Path, db: &Path) -> anyhow::Result<String> {
    let owner = owner_handle(&std::env::var("USER").unwrap_or_default());
    let out = up::run(Command::new(control_bin).arg("--db").arg(db).args(["device", "pair", "--owner", &owner]))?;
    let code = out.trim();
    anyhow::ensure!(code.starts_with("flp_"), "fleetlayer-control device pair printed no code");
    Ok(code.to_string())
}

/// A handle from a Unix user name: lowercase letters, digits, `.`, `_` and `-`, starting with a letter or digit.
pub fn owner_handle(user: &str) -> String {
    let h: String = user
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
        .take(64)
        .collect();
    let h = h.trim_start_matches(['.', '_', '-']).to_string();
    if h.is_empty() { "owner".into() } else { h }
}

/// The link in the QR code. An https link, so a phone without the app lands on a page with the App Store, and the
/// code rides in the fragment, which never reaches fleetlayer.ai's server.
/// With the control plane's own certificate (the relay's way), the link pins its key: the app then refuses a server
/// that answers for the name with any other key, so whoever runs the relay can't sit in the middle (sc-11359).
pub fn connect_link(address: &str, code: &str, pin: Option<&str>) -> String {
    let host = address.trim_start_matches("https://").trim_end_matches('/');
    match pin {
        Some(pin) => format!("https://fleetlayer.ai/connect#fleet={host}&pair={code}&pin={pin}"),
        None => format!("https://fleetlayer.ai/connect#fleet={host}&pair={code}"),
    }
}

/// The last thing `up` and `phone` print: the machine, its address, the QR code and what to do with it.
pub fn print(machine: &str, reach: &Reach, code: Option<&str>) -> anyhow::Result<()> {
    println!("Fleetlayer is running on {machine}.");
    match (reach, code) {
        (Reach::Tailnet(addr, _) | Reach::Relay(addr, _), Some(code)) => {
            println!("{addr}");
            if let Reach::Relay(..) = reach {
                println!("(through Fleetlayer's relay: fleetlayer.ai/docs/relay)");
            }
            println!();
            if let Reach::Tailnet(_, false) = reach {
                println!("First, install Tailscale on your phone and sign in with the same account.");
            }
            let tty = std::io::IsTerminal::is_terminal(&std::io::stdout());
            let pin = match reach {
                Reach::Relay(_, pin) => pin.as_deref(),
                _ => None,
            };
            for line in crate::qr::render(&connect_link(addr, code, pin))? {
                println!("  {}", if tty { crate::qr::colour(&line) } else { line });
            }
            println!();
            println!("Scan this with your phone's camera to connect your phone.");
            println!("The code works once, for 10 minutes. `fleetlayer phone` makes a new one.");
        }
        (Reach::Tailnet(addr, _) | Reach::Relay(addr, _), None) => println!("{addr}"),
        (Reach::Not(what), _) => {
            println!();
            println!("{what}");
        }
    }
    println!();
    println!("See what's running: fleetlayer status");
    Ok(())
}

/// `fleetlayer phone --json`: what the QR code carries, for an agent or a phone's SSH app to hand on. `link` is the
/// QR code's link: opened on the phone, it pairs as the scan does. When the phone can't reach this computer yet,
/// `ready` is false and `message` says what to do.
pub fn json(machine: &str, reach: &Reach, code: Option<&str>) -> serde_json::Value {
    match (reach, code) {
        (Reach::Tailnet(addr, _) | Reach::Relay(addr, _), Some(code)) => {
            let pin = match reach {
                Reach::Relay(_, pin) => pin.as_deref(),
                _ => None,
            };
            let mut v = serde_json::json!({
                "ready": true,
                "machine": machine,
                "address": addr,
                "via": if matches!(reach, Reach::Relay(..)) { "relay" } else { "tailnet" },
                "link": connect_link(addr, code, pin),
                "code": code,
                "expiresInSeconds": 600,
            });
            if let Reach::Tailnet(_, phone) = reach {
                v["phoneOnTailnet"] = (*phone).into();
            }
            v
        }
        (Reach::Tailnet(addr, _) | Reach::Relay(addr, _), None) => {
            serde_json::json!({"ready": false, "machine": machine, "address": addr})
        }
        (Reach::Not(what), _) => serde_json::json!({"ready": false, "machine": machine, "message": what}),
    }
}

/// `fleetlayer phone`: a new code for the phone, on the machine whose control plane `up` started.
pub async fn phone(token: bool, control_port: Option<u16>, as_json: bool) -> anyhow::Result<()> {
    let db = up::state_dir().join("control/control.db");
    anyhow::ensure!(
        db.exists(),
        "This computer doesn't run your fleet. Run fleetlayer phone on the computer where you ran fleetlayer up."
    );
    let control_bin = up::find_bin("fleetlayer-control")?;
    let default_port = if fleetlayer_protocol::local::instance().is_some() { 7700 } else { 7600 };
    let control_port = control_port.unwrap_or(default_port);
    let yaml = std::fs::read_to_string(up::config_dir().join("control.yaml")).unwrap_or_default();
    let reach = match relay_address(&yaml) {
        // Waiting for the tunnel and the certificate, as `up` does: the link needs the certificate's pin.
        // Awaited, never block_on: the CLI's main already runs a runtime, and a second one panics.
        Some(addr) => wait_for_relay(control_port, &addr).await,
        None => reach(control_port, false),
    };
    if token {
        return print_token(&reach, &control_bin, &db, as_json);
    }
    let code = match &reach {
        Reach::Tailnet(..) | Reach::Relay(..) => Some(pair_code(&control_bin, &db)?),
        Reach::Not(_) => None,
    };
    if as_json {
        println!("{}", json(&machine_name(), &reach, code.as_deref()));
        return Ok(());
    }
    print(&machine_name(), &reach, code.as_deref())
}

/// `fleetlayer phone --token` on a machine reached through the relay.
const RELAY_NEEDS_PIN: &str = "The Fleetlayer app can't pair with this computer yet: it connects through fleetlayer.link, and \
    today's app can't confirm it's really talking to this computer there. Connect it with Tailscale instead: \
    https://fleetlayer.ai/docs/guides/your-phone/. Once the app's next update is out, scan the code `fleetlayer phone` prints.";

/// `fleetlayer phone --token`: the address and a device token for the owner, typed into today's App Store app (its
/// first screen, then "Device token"). Goes once the app that pairs by code is out (sc-11310).
fn print_token(reach: &Reach, control_bin: &Path, db: &Path, as_json: bool) -> anyhow::Result<()> {
    let addr = match reach {
        Reach::Tailnet(addr, _) => addr,
        // Today's app takes an address and a token and trusts any publicly valid certificate: through the relay, whose
        // operator could get one for this name, that's no check at all. Only the QR's pin is (sc-11359).
        Reach::Relay(..) => anyhow::bail!(RELAY_NEEDS_PIN),
        Reach::Not(what) => {
            if as_json {
                println!("{}", serde_json::json!({"ready": false, "message": what}));
            } else {
                println!("{what}");
            }
            return Ok(());
        }
    };
    let owner = owner_handle(&std::env::var("USER").unwrap_or_default());
    let mut cmd = Command::new(control_bin);
    cmd.arg("--db").arg(db).args(["device", "add", "--owner", &owner, "--label", "Phone"]);
    let out = cmd.output()?;
    let said = String::from_utf8_lossy(&out.stderr).trim().to_string();
    anyhow::ensure!(out.status.success(), "fleetlayer-control device add: {said}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let token = stdout.trim();
    anyhow::ensure!(token.starts_with("fld_"), "fleetlayer-control device add printed no token");
    // "Device … added for <handle>. …": who it signs in as, the fleet's first admin.
    let who = said.split(" added for ").nth(1).and_then(|r| r.split('.').next()).unwrap_or(&owner).to_string();
    if as_json {
        println!("{}", serde_json::json!({"ready": true, "address": addr, "token": token, "signsInAs": who}));
        return Ok(());
    }
    println!("In the Fleetlayer app on your phone, enter this address:");
    println!();
    println!("  {addr}");
    println!();
    println!("Then, on the same screen, turn on Device token and paste this. It's shown only once, and it signs in as");
    println!("{who}, so keep it to yourself:");
    println!();
    println!("  {token}");
    println!();
    Ok(())
}

/// This computer's name as people know it (its host name, without a domain).
pub fn machine_name() -> String {
    let out = Command::new("hostname").output().ok();
    let name = out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    let name = name.split('.').next().unwrap_or("").to_string();
    if name.is_empty() { "this computer".into() } else { name }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_carries_the_qr_codes_link_or_says_what_to_do() {
        let code = "flp_abc";
        let v = json("mac", &Reach::Tailnet("https://mac.tail1.ts.net".into(), true), Some(code));
        assert_eq!(v["ready"], true);
        assert_eq!(v["via"], "tailnet");
        assert_eq!(v["link"], "https://fleetlayer.ai/connect#fleet=mac.tail1.ts.net&pair=flp_abc");
        assert_eq!((v["code"].as_str(), v["phoneOnTailnet"].as_bool()), (Some(code), Some(true)));
        let pin = "A".repeat(43);
        let v = json("mac", &Reach::Relay("https://k7.fleetlayer.link".into(), Some(pin.clone())), Some(code));
        assert_eq!(v["via"], "relay");
        assert_eq!(v["link"], format!("https://fleetlayer.ai/connect#fleet=k7.fleetlayer.link&pair=flp_abc&pin={pin}"));
        assert!(v.get("phoneOnTailnet").is_none());
        let v = json("mac", &Reach::Not("Run fleetlayer up first.".into()), None);
        assert_eq!((v["ready"].as_bool(), v["message"].as_str()), (Some(false), Some("Run fleetlayer up first.")));
        assert!(v.get("link").is_none());
    }

    #[test]
    fn the_relay_block_round_trips_and_existing_tls_is_left_alone() {
        let base = "db: x\nlisten: 127.0.0.1:7600\n";
        let with = format!("{base}{}", relay_block("k7m2qx4fpa.fleetlayer.link", 7602));
        assert_eq!(relay_address(&with).as_deref(), Some("https://k7m2qx4fpa.fleetlayer.link"));
        assert!(has_tls(&with));
        assert_eq!(relay_address(base), None);
        assert!(!has_tls(base));
        let own = format!("{base}tls:\n  names: [fleet.example.com]\n  listen: 0.0.0.0:7443\n");
        assert!(has_tls(&own) && relay_address(&own).is_none());
        assert!(has_tls("db: [unclosed\n"), "a control.yaml that isn't YAML is left alone");
    }

    #[test]
    fn only_a_name_the_relay_hands_out_goes_into_control_yaml() {
        assert_eq!(claimed_host("https://k7m2qx4fpa.fleetlayer.link\n").as_deref(), Some("k7m2qx4fpa.fleetlayer.link"));
        for bad in [
            "https://k7m2qx4fpa.fleetlayer.link]\n  relay: https://evil",
            "https://k7m2qx9fp1.fleetlayer.link",
            "https://k7m2qx4fpaa.fleetlayer.link",
            "https://a.k7m2qx4fpa.fleetlayer.link",
            "https://k7m2qx4fpa.evilfleetlayer.link",
            "http://k7m2qx4fpa.fleetlayer.link",
            "https://K7M2QX4FPA.fleetlayer.link",
        ] {
            assert_eq!(claimed_host(bad), None, "{bad}");
        }
    }

    /// Prints what `up` ends with, for a person to look at: `cargo test -p fleetlayer-cli show_the_end -- --ignored
    /// --nocapture`.
    #[test]
    #[ignore = "prints output for review"]
    fn show_the_end() {
        let code = "flp_abcdefghijklmnopqrstuvwxyz234567";
        print("studio", &Reach::Relay("https://k7m2qx4fpa.fleetlayer.link".into(), Some("p".repeat(43))), Some(code))
            .unwrap();
        println!("----");
        print("studio", &Reach::Tailnet("https://studio.tail1234.ts.net".into(), false), Some(code)).unwrap();
    }

    #[test]
    fn the_token_route_is_refused_through_the_relay() {
        let reach = Reach::Relay("https://k7m2qx4fpa.fleetlayer.link".into(), Some("p".repeat(43)));
        let err = print_token(&reach, Path::new("/nonexistent"), Path::new("/nonexistent"), false).unwrap_err();
        assert!(err.to_string().contains("Connect it with Tailscale instead"), "{err}");
    }

    #[test]
    fn the_owner_is_named_after_the_unix_user() {
        assert_eq!(owner_handle("nathan"), "nathan");
        assert_eq!(owner_handle("Sam.Lee"), "sam.lee");
        assert_eq!(owner_handle("_svc"), "svc");
        assert_eq!(owner_handle("名前"), "owner");
        assert_eq!(owner_handle(""), "owner");
    }

    #[test]
    fn the_link_carries_the_address_and_code_in_its_fragment() {
        assert_eq!(
            connect_link("https://laptop.tail1234.ts.net:8443", "flp_abc", None),
            "https://fleetlayer.ai/connect#fleet=laptop.tail1234.ts.net:8443&pair=flp_abc"
        );
        assert_eq!(
            connect_link("https://laptop.tail1234.ts.net", "flp_abc", None),
            "https://fleetlayer.ai/connect#fleet=laptop.tail1234.ts.net&pair=flp_abc"
        );
        let pin = "AbCd".repeat(10) + "e-_";
        assert_eq!(
            connect_link("https://k7m2qx4fpa.fleetlayer.link", "flp_abc", Some(&pin)),
            format!("https://fleetlayer.ai/connect#fleet=k7m2qx4fpa.fleetlayer.link&pair=flp_abc&pin={pin}")
        );
    }
}
