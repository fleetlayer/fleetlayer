//! `fleetlayer plane root`: make a plane's root document on this device, show it, and recover it with the recovery
//! kit (`docs/plane-root.md`). The control plane only stores what's signed here.
//!
//! This device's admin key is an Ed25519 key in `~/.config/fleetlayer/devices/<plane>.age`, sealed with a passphrase
//! (age's scrypt), so a copy of the file alone signs nothing. The Fleetlayer app keeps its key in the Secure Enclave
//! instead; the CLI is for people without it and for servers they administer by hand. Each plane's root ID is pinned
//! in `~/.config/fleetlayer/plane-roots.json` the first time this device sees it, with the highest version seen, so a
//! control plane that later serves another root, or rolls the chain back, is caught. Each pin keeps the address it was
//! made at, and an address that shows another plane's card is refused until the person re-pins it (`--repin`), so a
//! taken-over control plane can't put a new plane, with a root of its own, in the pinned one's place.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail};
use clap::Subcommand;
use fleetlayer_plane::Key;
use fleetlayer_plane::envelope::Binding;
use fleetlayer_plane::root::{self, Admin, Alg, Version};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Subcommand)]
pub enum RootCommand {
    /// For the plane's operator: a one-time setup code for making the root (30 minutes, used once), asked for with
    /// the control plane's admin token. Give it to the person who makes the root.
    SetupCode {
        /// The control plane's address (https://…).
        #[arg(long)]
        url: String,
        /// The control plane's admin token file.
        #[arg(long)]
        admin_token_file: PathBuf,
    },
    /// Make the plane's root on this device: this device becomes its first admin, and a recovery kit is written to
    /// `--kit-out`. Asks for the setup code from the plane's operator (or reads `FLEETLAYER_SETUP_CODE`), and for a
    /// passphrase to seal this device's key with. A plane that waits for its owner (a hosted cell) is set up first,
    /// around the same kit, as the phone app does; then your account confirms the plane this setup code belongs to
    /// before the root is made (it waits up to 3 minutes for the plane's cell to report its ID).
    Init {
        /// The control plane's address (https://…).
        #[arg(long)]
        url: String,
        /// The plane's ID (`fp_…`) as its page or operator gives it. Without it: for a plane this device sets up, your
        /// account confirms the ID; for one set up already, you're asked to check the ID shown.
        #[arg(long)]
        plane: Option<String>,
        /// The account service that gave the setup code, when it isn't Fleetlayer's hosted one (a staging one).
        #[arg(long, env = "FLEETLAYER_ACCOUNT_URL", default_value = crate::plane_account::HOSTED_ACCOUNT_URL)]
        account_url: String,
        /// A self-hosted plane that waits for its owner, with no account service behind its setup code: set it up
        /// without checking its ID anywhere else. Use it only for a plane you run, at an address you typed yourself.
        #[arg(long)]
        self_hosted: bool,
        /// Where to write the recovery kit. Must not exist yet. Print it or move it into your own password manager,
        /// then delete the file.
        #[arg(long)]
        kit_out: PathBuf,
        /// This address showed another plane before, and its operator replaced that plane: pin the new one here.
        /// Asks you to type the new plane's ID.
        #[arg(long)]
        repin: bool,
    },
    /// Show the plane's root: its ID, version and admins, checked from version 1 against the root pinned here.
    Show {
        #[arg(long)]
        url: String,
        /// The root's ID (`fr_…`) as you noted it when you made the root, to pin on this device instead of trusting
        /// what the plane serves the first time.
        #[arg(long)]
        root: Option<String>,
        /// This address showed another plane before, and its operator replaced that plane (or this plane moved here):
        /// pin it at this address. Needs `--root`, and asks you to type the plane's ID. The old plane's pin is kept,
        /// without this address.
        #[arg(long, requires = "root")]
        repin: bool,
    },
    /// Publish this device's sealing key again (it's sent after `init` and `recover`), so envelopes can be sealed to
    /// it. Asks for the device's passphrase.
    SealKey {
        #[arg(long)]
        url: String,
    },
    /// Sign the access policy (`--policy`, the whole file) as the tenant's next version, on top of the version this
    /// device signed last there, or the one `--on` names by hash after you've checked it with the admin who signed it
    /// (docs/access-control.md, "Signed policy"). From the first signed version on, the policy changes only this way.
    /// Asks for the device's passphrase.
    SignPolicy {
        #[arg(long)]
        url: String,
        #[arg(long)]
        policy: std::path::PathBuf,
        /// The tenant whose policy it is, by its ID (`fleetlayer-control tenant list`).
        #[arg(long, default_value = "default")]
        tenant: String,
        /// The hash of the plane's newest version, to sign on top of when this device didn't sign it.
        #[arg(long)]
        on: Option<String>,
        /// Write the signed version to this file (JSON) instead of sending it, for a plane that reads its policy from
        /// a file kept in git (`--policy-file`): commit it there, and the plane checks and takes it.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Every admin device lost, or one stolen: use the recovery kit to make this device the only admin. Writes a new
    /// kit to `--kit-out`; the old one stops working.
    Recover {
        #[arg(long)]
        url: String,
        /// The recovery kit file. Without it you're asked to type the recovery code.
        #[arg(long)]
        kit: Option<PathBuf>,
        /// Where to write the new recovery kit. Must not exist yet.
        #[arg(long)]
        kit_out: PathBuf,
    },
}

/// One plane's pin on this device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pin {
    pub root: String,
    pub version: u64,
    /// The hash of that version, so a chain that forks before it (signed by a key removed since) is caught.
    pub hash: String,
    /// The address the pin was made at; empty once another plane is re-pinned there.
    pub url: String,
    /// This device's admin key ID for the plane, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
}

pub(crate) fn config_dir() -> PathBuf {
    crate::up::config_dir()
}

fn pins_path(dir: &Path) -> PathBuf {
    dir.join("plane-roots.json")
}

pub fn read_pins(dir: &Path) -> anyhow::Result<std::collections::BTreeMap<String, Pin>> {
    match std::fs::read_to_string(pins_path(dir)) {
        Ok(s) => serde_json::from_str(&s).with_context(|| format!("{}", pins_path(dir).display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
fn write_pin(dir: &Path, plane: &str, pin: Pin) -> anyhow::Result<()> {
    let mut pins = read_pins(dir)?;
    pins.insert(plane.to_string(), pin);
    write_pins(dir, &pins)
}

/// Write every pin at once, so a re-pin moves an address in one step.
fn write_pins(dir: &Path, pins: &std::collections::BTreeMap<String, Pin>) -> anyhow::Result<()> {
    let tmp = dir.join(format!(".plane-roots.json.{}.{}", std::process::id(), now()));
    create_private(&tmp, serde_json::to_string_pretty(pins)?.as_bytes())?;
    std::fs::rename(&tmp, pins_path(dir))?;
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// Check a chain against this device's pin for the plane ([`root::check_pin`]).
pub fn check_pin(pin: Option<&Pin>, versions: &[Version], s: &root::State) -> anyhow::Result<()> {
    let Some(p) = pin else { return Ok(()) };
    root::check_pin((&p.root, p.version, &p.hash), versions, s).map_err(|e| anyhow!(e))
}

/// An address as a pin compares it: the host in lower case, without the default port or a trailing slash.
pub(crate) fn address_key(url: &str) -> String {
    match reqwest::Url::parse(url) {
        Ok(u) => u.as_str().trim_end_matches('/').to_string(),
        Err(_) => url.trim_end_matches('/').to_ascii_lowercase(),
    }
}

/// The planes this device pinned at `base` other than `id`: a card there with another ID is another plane put in the
/// pinned one's place, whose root no pin would check.
fn pinned_elsewhere<'a>(pins: &'a std::collections::BTreeMap<String, Pin>, base: &str, id: &str) -> Vec<&'a str> {
    let at = address_key(base);
    pins.iter().filter(|(p, pin)| p.as_str() != id && address_key(&pin.url) == at).map(|(p, _)| p.as_str()).collect()
}

/// Refuse a plane at an address this device pinned for another, unless the person re-pins it by typing the plane's ID
/// (as its operator gave it: neither prompt nor refusal shows the ID served). `--repin` also moves a plane's pin to a
/// new address, the only way a pinned address changes. `Ok(true)` when the person re-pinned.
fn check_address(
    pins: &std::collections::BTreeMap<String, Pin>,
    base: &str,
    id: &str,
    repin: bool,
    typed: Option<&str>,
) -> anyhow::Result<bool> {
    let others = pinned_elsewhere(pins, base, id);
    let moved = pins.get(id).is_some_and(|p| !p.url.is_empty() && address_key(&p.url) != address_key(base));
    if others.is_empty() && !(repin && moved) {
        return Ok(false);
    }
    if let Some(old) = others.first()
        && !repin
    {
        bail!(
            "{base} now shows a plane other than the {old} this device pinned there: the control plane may have been \
             taken over. Don't act on it; check with your plane's other admins. If its operator replaced the plane, \
             pin the new one with --repin and the new root's ID (--root)"
        );
    }
    let answer = match typed {
        Some(t) => t.to_string(),
        None => ask(&format!("Type the plane's ID, as its operator gave it, to pin it at {base}: "), false)?,
    };
    if answer.trim() != id {
        bail!("that isn't the plane {base} shows: nothing was re-pinned");
    }
    Ok(true)
}

/// `pins` with `pin` for plane `id`. A pin keeps the address it was made at, so a plane shown at another address (a
/// copy of its public card and chain) can't take that address off it; a re-pin moves it to `base`, taking `base` off
/// every other plane's pin (each keeps its root, for wherever that plane turns up).
fn place(
    mut pins: std::collections::BTreeMap<String, Pin>,
    base: &str,
    id: &str,
    mut pin: Pin,
    repinned: bool,
) -> std::collections::BTreeMap<String, Pin> {
    let at = address_key(base);
    if repinned {
        for (p, old) in pins.iter_mut() {
            if p != id && address_key(&old.url) == at {
                old.url.clear();
            }
        }
        pin.url = base.to_string();
    } else if let Some(old) = pins.get(id)
        && !old.url.is_empty()
    {
        pin.url = old.url.clone();
    }
    pins.insert(id.to_string(), pin);
    pins
}

/// A pin for where a chain stands now.
fn pin_for(s: &root::State, url: &str, device: Option<String>) -> Pin {
    Pin { root: s.root.clone(), version: s.version, hash: s.hash.clone(), url: url.to_string(), device }
}

pub fn device_path(dir: &Path, plane: &str) -> PathBuf {
    dir.join("devices").join(format!("{plane}.age"))
}

/// A folder only its owner can open.
fn private_dir(p: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(p)?;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// A name beside `path` that isn't taken: `path` with `ext`, or with the time added when that exists.
fn free_name(path: &Path, ext: &str) -> PathBuf {
    let first = path.with_extension(ext);
    if !first.exists() { first } else { path.with_extension(format!("{ext}-{}", now())) }
}

/// Create a file only if it doesn't exist (never through a link), readable by its owner alone.
pub(crate) fn create_private(path: &Path, contents: &[u8]) -> anyhow::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("{} (it must not exist yet)", path.display()))?;
    f.write_all(contents)?;
    f.sync_all()?;
    Ok(())
}

/// This device's keys for one plane: the admin key that signs, and the sealing key envelopes are sealed to.
pub struct DeviceKeys {
    pub sign: Key,
    pub seal: age::pq::Identity,
}

impl DeviceKeys {
    fn generate() -> anyhow::Result<DeviceKeys> {
        Ok(DeviceKeys { sign: Key::generate().map_err(|e| anyhow!(e))?, seal: age::pq::Identity::generate() })
    }

    /// The sealing key's binding to the admin key for plane root `root`, signed by it.
    fn binding(&self, root: &str, at: i64) -> anyhow::Result<Binding> {
        let admin = Admin::new(Alg::EdDSA, &self.sign.public()).map_err(|e| anyhow!(e))?;
        let signer = Borrowed { key: &self.sign, admin };
        Binding::make(root, &signer, &self.seal.to_public().to_string(), at).map_err(|e| anyhow!(e))
    }
}

/// The rules for single sessions in the policy file `path`, shown before they're signed.
fn rules_in(path: &Path) -> anyhow::Result<fleetlayer_protocol::session_rules::Rules> {
    let text = std::fs::read_to_string(path).with_context(|| path.display().to_string())?;
    let v: serde_json::Value =
        yaml_serde::from_str(&text).with_context(|| format!("{} isn't a policy file", path.display()))?;
    let rules = fleetlayer_protocol::session_rules::extract(&v).map_err(|e| anyhow!("{}: {e}", path.display()))?;
    if rules.is_empty() {
        println!("{} has no rules for single sessions: signing that, so nodes drop any they kept.", path.display());
    } else {
        println!("The rules for single sessions in {}, which nodes will check:", path.display());
        for r in rules.deny.iter().chain(&rules.only).chain(&rules.allow) {
            let to = r.to.as_ref().map_or_else(|| "anyone".to_string(), |t| t.join(", "));
            let except = if r.except.is_empty() { String::new() } else { format!(" except {}", r.except.join(", ")) };
            println!("  {}: {}{except} -> {to}", r.at, r.who.join(", "));
        }
    }
    Ok(rules)
}

/// The admin key as a signer, borrowed so its seed isn't copied.
struct Borrowed<'a> {
    key: &'a Key,
    admin: Admin,
}

impl fleetlayer_plane::envelope::Signer for Borrowed<'_> {
    fn admin(&self) -> &Admin {
        &self.admin
    }
    fn sign(&self, msg: &[u8]) -> Vec<u8> {
        self.key.sign_raw(msg).to_vec()
    }
}

/// Seal a device's keys with a passphrase: the admin key's seed (base64url) and the sealing key, a line each.
pub fn seal_device_key(keys: &DeviceKeys, passphrase: &str) -> anyhow::Result<Vec<u8>> {
    use age::secrecy::ExposeSecret;
    let r = age::scrypt::Recipient::new(age::secrecy::SecretString::from(passphrase.to_string()));
    let seed = zeroize::Zeroizing::new(keys.sign.seed());
    let seed_b64 = zeroize::Zeroizing::new(base64::Engine::encode(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
        seed.as_slice(),
    ));
    let text = zeroize::Zeroizing::new(format!("{}\n{}\n", seed_b64.as_str(), keys.seal.to_string().expose_secret()));
    age::encrypt(&r, text.as_bytes()).map_err(|e| anyhow!("sealing the device key: {e}"))
}

/// Open a device's sealed keys. A file from before sealing keys (the admin key's 32-byte seed alone) opens with a new
/// sealing key and `true`, for the caller to write back.
pub fn open_device_key(sealed: &[u8], passphrase: &str) -> anyhow::Result<(DeviceKeys, bool)> {
    use std::str::FromStr;
    let i = age::scrypt::Identity::new(age::secrecy::SecretString::from(passphrase.to_string()));
    let plain = zeroize::Zeroizing::new(
        age::decrypt(&i, sealed).map_err(|_| anyhow!("that passphrase doesn't open this device's key"))?,
    );
    if let Ok(seed) = <[u8; 32]>::try_from(plain.as_slice()) {
        let seed = zeroize::Zeroizing::new(seed);
        return Ok((DeviceKeys { sign: Key::from_seed(&seed), seal: age::pq::Identity::generate() }, true));
    }
    let text = std::str::from_utf8(&plain).map_err(|_| anyhow!("the device key file is damaged"))?;
    let mut lines = text.lines();
    let damaged = || anyhow!("the device key file is damaged");
    let seed = zeroize::Zeroizing::new(
        base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, lines.next().ok_or_else(damaged)?)
            .map_err(|_| damaged())?,
    );
    let seed: [u8; 32] = seed.as_slice().try_into().map_err(|_| damaged())?;
    let seal = age::pq::Identity::from_str(lines.next().ok_or_else(damaged)?.trim()).map_err(|_| damaged())?;
    let seed = zeroize::Zeroizing::new(seed);
    Ok((DeviceKeys { sign: Key::from_seed(&seed), seal }, false))
}

/// Publish this device's sealing key binding. Not fatal: `seal-key` sends it again.
async fn publish_binding(client: &reqwest::Client, base: &str, root: &str, keys: &DeviceKeys) {
    let sent = match keys.binding(root, now()) {
        Ok(b) => {
            post(client, &format!("{base}/v1/seal-keys"), None, None, serde_json::to_string(&b).unwrap_or_default())
                .await
        }
        Err(e) => Sent::Refused(e),
    };
    if let Sent::Refused(e) | Sent::Unknown(e) = sent {
        eprintln!(
            "fleetlayer: this device's sealing key wasn't published ({e}): run `fleetlayer plane root seal-key --url {base}`"
        );
    }
}

/// Read a line from the terminal, without echo when `hidden`. Never from stdin, so a pipe can't answer for the person.
pub(crate) fn ask(prompt: &str, hidden: bool) -> anyhow::Result<String> {
    use nix::sys::termios::{LocalFlags, SetArg, tcgetattr, tcsetattr};
    let tty = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .context("this needs a terminal: run it yourself, not from a script or an agent")?;
    let mut out = &tty;
    write!(out, "{prompt}")?;
    out.flush()?;
    let saved = if hidden {
        let t = tcgetattr(&tty)?;
        let mut quiet = t.clone();
        quiet.local_flags.remove(LocalFlags::ECHO);
        tcsetattr(&tty, SetArg::TCSANOW, &quiet)?;
        Some(t)
    } else {
        None
    };
    let mut line = String::new();
    let read = std::io::BufReader::new(&tty).read_line(&mut line);
    if let Some(t) = saved {
        tcsetattr(&tty, SetArg::TCSANOW, &t)?;
        writeln!(out)?;
    }
    read?;
    Ok(line.trim_end_matches(['\n', '\r']).to_string())
}

pub(crate) type Secret = zeroize::Zeroizing<String>;

/// The passphrase for a new device key: `FLEETLAYER_DEVICE_PASSPHRASE` for scripts and tests, else asked twice.
fn new_passphrase(given: Option<&str>) -> anyhow::Result<Secret> {
    if let Some(p) = given {
        return check_passphrase(Secret::new(p.to_string()));
    }
    let p = Secret::new(ask("A passphrase for this device's admin key: ", true)?);
    if *Secret::new(ask("The same again: ", true)?) != *p {
        bail!("the two passphrases differ");
    }
    check_passphrase(p)
}

fn check_passphrase(p: Secret) -> anyhow::Result<Secret> {
    if p.chars().count() < 10 {
        bail!("a device passphrase is at least 10 characters");
    }
    Ok(p)
}

/// What a command reads from the environment or the terminal, passed in so tests can give it.
#[derive(Default)]
struct Inputs {
    passphrase: Option<String>,
    setup_code: Option<String>,
    /// The plane ID typed to confirm a re-pin.
    repin: Option<String>,
    /// How long to wait for the account service to confirm a plane just set up (`plane_account::WAIT` when unset).
    account_wait: Option<std::time::Duration>,
}

/// A control plane's address: https, or http only on this machine; a host, a port and a path, nothing else.
pub fn base_url(url: &str) -> anyhow::Result<String> {
    let u = url.trim_end_matches('/');
    let parsed = reqwest::Url::parse(u).map_err(|_| anyhow!("{url} isn't an address"))?;
    let host = parsed.host_str().unwrap_or("");
    let local = parsed.scheme() == "http" && matches!(host, "127.0.0.1" | "localhost" | "[::1]");
    if parsed.scheme() != "https" && !local {
        bail!("the control plane's address must be https:// (http only on this machine)");
    }
    if host.is_empty()
        || host.ends_with('.')
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        bail!("the control plane's address is https://host, with a port or a path if it needs them, and nothing else");
    }
    Ok(parsed.as_str().trim_end_matches('/').to_string())
}

async fn get(client: &reqwest::Client, url: &str) -> anyhow::Result<(u16, Value)> {
    let r = client.get(url).send().await.with_context(|| url.to_string())?;
    let status = r.status().as_u16();
    let text = r.text().await?;
    Ok((status, serde_json::from_str(&text).unwrap_or(Value::String(text))))
}

/// How a POST went: taken, refused (a 4xx: the plane read it and said no), or unknown (no answer, a 5xx, a broken
/// reply), when the version may have been stored all the same.
pub(crate) enum Sent {
    Taken(Value),
    Refused(anyhow::Error),
    Unknown(anyhow::Error),
}

pub(crate) async fn post(
    client: &reqwest::Client,
    url: &str,
    bearer: Option<&str>,
    proof: Option<&str>,
    body: String,
) -> Sent {
    let mut req = client.post(url).header("content-type", "application/json").body(body);
    if let Some(b) = bearer {
        req = req.bearer_auth(b);
    }
    if let Some(p) = proof {
        req = req.header(fleetlayer_plane::kit::HTTP_HEADER, p);
    }
    let r = match req.send().await {
        Ok(r) => r,
        Err(e) => return Sent::Unknown(anyhow!("{url}: {e}")),
    };
    let status = r.status();
    let text = match r.text().await {
        Ok(t) => t,
        Err(e) => return Sent::Unknown(anyhow!("{url}: {e}")),
    };
    if status.is_client_error() {
        return Sent::Refused(anyhow!("{url}: {} {}", status.as_u16(), text.trim()));
    }
    if !status.is_success() {
        return Sent::Unknown(anyhow!("{url}: {} {}", status.as_u16(), text.trim()));
    }
    Sent::Taken(serde_json::from_str(&text).unwrap_or(Value::Null))
}

/// Send a version (version 1 with its kit proof, `fleetlayer_plane::kit`); when the answer is unknown, look whether the
/// plane stored it after all. `Ok(true)` taken, `Ok(false)` refused, `Err` still unknown.
async fn send_version(
    client: &reqwest::Client,
    base: &str,
    bearer: Option<&str>,
    proof: Option<&fleetlayer_plane::kit::Proof>,
    v: &Version,
) -> anyhow::Result<bool> {
    let proof = proof.map(fleetlayer_plane::kit::to_header);
    let url = format!("{base}/v1/plane/root");
    let lost = match post(client, &url, bearer, proof.as_deref(), serde_json::to_string(v)?).await {
        Sent::Taken(_) => return Ok(true),
        Sent::Refused(e) => {
            eprintln!("fleetlayer: {e}");
            return Ok(false);
        }
        Sent::Unknown(e) => e,
    };
    let wanted = root::hash(&v.draft.bytes());
    if let Ok(Some((versions, _))) = fetch_chain(client, base).await
        && versions.iter().any(|x| x.draft.version == v.draft.version && root::hash(&x.draft.bytes()) == wanted)
    {
        return Ok(true);
    }
    Err(lost)
}

pub(crate) fn client() -> anyhow::Result<reqwest::Client> {
    // No redirects: one could send the card and the chain to another host, or from https to plain http, while the pin
    // records the address given.
    Ok(reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}

pub(crate) fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

/// The plane's ID, from its signed card.
async fn plane_id(client: &reqwest::Client, base: &str) -> anyhow::Result<String> {
    let (status, v) = get(client, &format!("{base}/.well-known/fleetlayer-plane")).await?;
    if status != 200 {
        bail!("{base} has no plane card ({status}): its plane signer isn't set up yet");
    }
    let signed: fleetlayer_plane::Signed = serde_json::from_value(v["card"].clone()).context("the plane's card")?;
    let card = fleetlayer_plane::check_card(&signed, now()).map_err(|e| anyhow!("the plane's card: {e}"))?;
    Ok(card.id)
}

/// The served chain, checked from version 1; none before a root is made.
async fn fetch_chain(client: &reqwest::Client, base: &str) -> anyhow::Result<Option<(Vec<Version>, root::State)>> {
    let (status, v) = get(client, &format!("{base}/.well-known/fleetlayer-plane-root")).await?;
    if status == 404 {
        return Ok(None);
    }
    if status != 200 {
        bail!("{base}: {status} {v}");
    }
    let versions: Vec<Version> = serde_json::from_value(v["versions"].clone()).context("the plane's root")?;
    let state = root::replay(&versions, None, now()).map_err(|e| anyhow!("the plane's root doesn't check out: {e}"))?;
    Ok(Some((versions, state)))
}

/// The served chain, checked from version 1 and against the plane's card: the root must name the plane whose card this
/// address serves, so a root naming another plane can't dodge that plane's pin, and the card must show the plane this
/// device pinned at the address (or one the person re-pins: `check_address`).
pub(crate) async fn fetch_for(
    client: &reqwest::Client,
    base: &str,
    pins: &std::collections::BTreeMap<String, Pin>,
    given: Option<&str>,
    repin: bool,
    typed: Option<&str>,
) -> anyhow::Result<(String, Vec<Version>, root::State, bool)> {
    let id = plane_id(client, base).await?;
    let (versions, s) = fetch_chain(client, base).await?.ok_or_else(|| anyhow!("{base} has no root yet"))?;
    // Neither refusal names the card's plane: a re-pin asks for its ID as the operator gave it.
    if s.plane != id {
        bail!("{base} serves a root for plane {}, not the plane its card shows: don't act on it", s.plane);
    }
    if let Some(g) = given
        && g != s.root
    {
        bail!("this plane serves root {}, not the {g} you gave: don't act on it", s.root);
    }
    let repinned = check_address(pins, base, &id, repin, typed)?;
    Ok((id, versions, s, repinned))
}

fn print_state(s: &root::State, pin: Option<&Pin>, json_out: bool) {
    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({"root": s.root, "plane": s.plane, "version": s.version,
            "admins": s.admins, "recovered": s.recovered, "thisDevice": pin.and_then(|p| p.device.clone())}))
            .unwrap_or_default()
        );
        return;
    }
    println!("Plane:   {}\nRoot:    {}\nVersion: {}", s.plane, s.root, s.version);
    if s.recovered {
        println!("         (made with the recovery kit)");
    }
    println!("Admins:");
    for a in &s.admins {
        let me = pin.and_then(|p| p.device.as_deref()) == Some(a.kid.as_str());
        println!("  {} {}{}", a.kid, a.alg.name(), if me { "  (this device)" } else { "" });
    }
}

fn today() -> String {
    jiff::Timestamp::now().strftime("%Y-%m-%d").to_string()
}

pub async fn run(command: RootCommand, json_out: bool) -> anyhow::Result<()> {
    let inputs = Inputs {
        passphrase: std::env::var("FLEETLAYER_DEVICE_PASSPHRASE").ok(),
        setup_code: std::env::var("FLEETLAYER_SETUP_CODE").ok(),
        repin: None,
        account_wait: None,
    };
    run_in(&config_dir(), command, json_out, inputs).await
}

/// `run` with this device's config folder and the inputs given, for tests.
async fn run_in(dir: &Path, command: RootCommand, json_out: bool, inputs: Inputs) -> anyhow::Result<()> {
    let dir = dir.to_path_buf();
    let client = client()?;
    match command {
        RootCommand::SetupCode { url, admin_token_file } => {
            let base = base_url(&url)?;
            let token =
                std::fs::read_to_string(&admin_token_file).with_context(|| admin_token_file.display().to_string())?;
            let v = match post(&client, &format!("{base}/v1/plane/root/setup"), Some(token.trim()), None, "{}".into())
                .await
            {
                Sent::Taken(v) => v,
                Sent::Refused(e) | Sent::Unknown(e) => return Err(e),
            };
            if json_out {
                println!("{v}");
            } else {
                let until = jiff::Timestamp::from_second(v["expiresAt"].as_i64().unwrap_or(0))?;
                println!("{}\nWorks once, until {until}.", v["code"].as_str().unwrap_or(""));
            }
        }
        RootCommand::Init { url, plane, kit_out, repin, account_url, self_hosted } => {
            let base = base_url(&url)?;
            let account = base_url(&account_url)?;
            crate::plane_account::check_flags(&base, &account, self_hosted)?;
            // A plane that waits for its owner (a hosted cell) is set up first, around this run's kit
            // (`plane_init.rs`), with the same setup code the root takes next.
            let mut early_code = None;
            let (id, card, set_up_kit) = match crate::plane_init::card(&client, &base).await? {
                crate::plane_init::Card::Ready(c) => (c.id.clone(), Some(c), None),
                crate::plane_init::Card::Waiting => {
                    if !json_out {
                        println!("{base} waits for its owner to set it up: this device sets it up now.");
                    }
                    let code = match &inputs.setup_code {
                        Some(c) => Secret::new(c.clone()),
                        None => Secret::new(ask("The setup code from your plane's account page (frs_…): ", true)?),
                    };
                    crate::plane_account::check_code(code.as_str(), self_hosted)?;
                    let (id, kit) = crate::plane_init::set_up(&client, &base, &dir, code.as_str()).await?;
                    early_code = Some(code);
                    (id, None, Some(kit))
                }
            };
            let pins = read_pins(&dir)?;
            if let Some(p) = pins.get(&id) {
                // A plane whose root this device has seen: one served as missing now is hidden, not gone.
                bail!(
                    "this device pinned plane {id}'s root {} (version {}): don't make another. If the plane says it \
                     has no root, its control plane may have been taken over; check with your plane's other admins",
                    p.root,
                    p.version
                );
            }
            let repinned = check_address(&pins, &base, &id, repin, inputs.repin.as_deref())?;
            // Set up by this device: now, or by an earlier run that stopped before the root (its seed is kept)
            let kept = match &card {
                Some(c) => crate::plane_init::kept_kit_for(&dir, &base, c)?,
                None => None,
            };
            let set_up_here = set_up_kit.is_some() || kept.is_some();
            match plane {
                Some(p) if p != id => bail!("{base} is plane {id}, not {p}: don't make a root there"),
                Some(_) => {}
                // sc-10896: the page can't show the ID of a plane set up just now, so the account checks it instead
                None if set_up_here && self_hosted => {
                    let code = match (&early_code, &inputs.setup_code) {
                        (Some(c), _) => c.clone(),
                        (None, Some(c)) => Secret::new(c.clone()),
                        (None, None) => Secret::new(ask("The setup code from your plane's operator (frs_…): ", true)?),
                    };
                    crate::plane_account::check_code(code.as_str(), self_hosted)?;
                    early_code = Some(code);
                    if !json_out {
                        println!("{base} is plane {id} (self-hosted: not checked with an account service).");
                    }
                }
                None if set_up_here => {
                    let code = match (&early_code, &inputs.setup_code) {
                        (Some(c), _) => c.clone(),
                        (None, Some(c)) => Secret::new(c.clone()),
                        (None, None) => {
                            Secret::new(ask("The setup code from your plane's account page (frs_…): ", true)?)
                        }
                    };
                    if account != crate::plane_account::HOSTED_ACCOUNT_URL {
                        eprintln!(
                            "fleetlayer: warning: checking with the account service at {account}, not Fleetlayer's ({}). \
                             Use only one you run yourself",
                            crate::plane_account::HOSTED_ACCOUNT_URL
                        );
                    }
                    if !json_out {
                        println!("{base} is plane {id}. Checking with your account ({account}) that it's yours…");
                    }
                    let wait = inputs.account_wait.unwrap_or(crate::plane_account::WAIT);
                    crate::plane_account::confirm(&client, &account, code.as_str(), &id, wait).await?;
                    early_code = Some(code);
                }
                None => {
                    let answer =
                        ask(&format!("{base} is plane {id}. Is that the ID your plane's page shows? [y/N] "), false)?;
                    if !answer.eq_ignore_ascii_case("y") && !answer.eq_ignore_ascii_case("yes") {
                        bail!("stopped: nothing was made");
                    }
                }
            }
            if let Some((_, s)) = fetch_chain(&client, &base).await? {
                bail!("plane {id} has a root already ({}), made by someone else's device or an earlier run", s.root);
            }
            if device_path(&dir, &id).exists() {
                bail!("{} exists: this device has a key for plane {id} already", device_path(&dir, &id).display());
            }
            let code = match (early_code, &inputs.setup_code) {
                (Some(c), _) => c,
                (None, Some(c)) => Secret::new(c.clone()),
                (None, None) => Secret::new(ask("The setup code from your plane's operator (frs_…): ", true)?),
            };
            let passphrase = new_passphrase(inputs.passphrase.as_deref())?;
            let keys = DeviceKeys::generate()?;
            // The kit the plane was set up with, by this run or an earlier one that stopped before the root (its seed is
            // kept), so one kit recovers both; else a new one.
            let recovery = match set_up_kit.or(kept) {
                Some(k) => k,
                None => Key::generate().map_err(|e| anyhow!(e))?,
            };
            let admin = Admin::new(Alg::EdDSA, &keys.sign.public()).map_err(|e| anyhow!(e))?;
            let v1 = root::first(&id, &admin, &recovery.public(), now()).sign(&keys.sign);
            let root_id = root::root_id(&v1.draft.bytes());
            // The kit and the sealed key are written before the root is sent, so a root never exists without them.
            let kit = Secret::new(root::kit_text(&id, &root_id, &base, &recovery, &today()));
            create_private(&kit_out, kit.as_bytes())?;
            private_dir(&dir.join("devices"))?;
            if let Err(e) = create_private(&device_path(&dir, &id), &seal_device_key(&keys, &passphrase)?) {
                let _ = std::fs::remove_file(&kit_out);
                return Err(e);
            }
            // The proof ties the root's recovery key to the plane signer's, both from this kit: a plane its owner's app
            // set up takes the root only with it, and others ignore it.
            let proof = fleetlayer_plane::kit::prove(&v1, &recovery);
            match send_version(&client, &base, Some(code.as_str()), Some(&proof), &v1).await {
                Ok(true) => {}
                Ok(false) => {
                    let _ = std::fs::remove_file(&kit_out);
                    let _ = std::fs::remove_file(device_path(&dir, &id));
                    bail!("the plane didn't take the root; nothing was kept");
                }
                Err(e) => {
                    return Err(e.context(format!(
                        "the plane's answer was lost, so the root may or may not have been made. The kit ({}) and this \
                         device's key are kept: run `fleetlayer plane root show --url {base}` and look for root {root_id}",
                        kit_out.display()
                    )));
                }
            }
            crate::plane_init::forget_seed(&dir, &base);
            let s = root::check(None, &v1, now()).map_err(|e| anyhow!(e))?;
            let pin = pin_for(&s, &base, Some(admin.kid.clone()));
            publish_binding(&client, &base, &s.root, &keys).await;
            write_pins(&dir, &place(read_pins(&dir)?, &base, &id, pin.clone(), repinned))?;
            print_state(&s, Some(&pin), json_out);
            if !json_out {
                println!(
                    "\nNote the root's ID, {}: give it to your other devices and nodes (`show --root`) rather than \
                     letting them trust what the plane serves the first time.\nThe recovery kit is in {}. Print it or \
                     move it into your own password manager, then delete the file. Nobody can recover this plane without \
                     it or one of its admin devices.",
                    s.root,
                    kit_out.display()
                );
            }
        }
        RootCommand::Show { url, root: given, repin } => {
            let base = base_url(&url)?;
            if repin && given.is_none() {
                bail!(
                    "--repin needs --root fr_…, the new root's ID as you noted it, so the re-pin vouches for the root too"
                );
            }
            let pins = read_pins(&dir)?;
            let (id, versions, s, repinned) =
                fetch_for(&client, &base, &pins, given.as_deref(), repin, inputs.repin.as_deref()).await?;
            let pin = pins.get(&id);
            check_pin(pin, &versions, &s)?;
            let pin = pin_for(&s, &base, pin.and_then(|p| p.device.clone()));
            write_pins(&dir, &place(pins.clone(), &base, &id, pin.clone(), repinned))?;
            print_state(&s, Some(&pin), json_out);
        }
        RootCommand::SealKey { url } => {
            let base = base_url(&url)?;
            let pins = read_pins(&dir)?;
            let (id, versions, s, _) = fetch_for(&client, &base, &pins, None, false, None).await?;
            check_pin(pins.get(&id), &versions, &s)?;
            let sealed = std::fs::read(device_path(&dir, &id))
                .with_context(|| format!("this device has no key for plane {id}"))?;
            let passphrase = match &inputs.passphrase {
                Some(p) => Secret::new(p.clone()),
                None => Secret::new(ask("This device's passphrase: ", true)?),
            };
            let (keys, upgraded) = open_device_key(&sealed, &passphrase)?;
            let b = keys.binding(&s.root, now())?;
            if !s.admins.contains(&b.signer) {
                bail!("this device ({}) isn't one of the root's admins any more", b.signer.kid);
            }
            if upgraded {
                // A key file from before sealing keys: keep the new sealing key beside the admin key, in its place.
                let path = device_path(&dir, &id);
                let staged = free_name(&path, "new");
                create_private(&staged, &seal_device_key(&keys, &passphrase)?)?;
                std::fs::rename(&staged, &path).with_context(|| format!("replacing {}", path.display()))?;
                println!("Made this device a sealing key, kept with its admin key.");
            }
            match post(&client, &format!("{base}/v1/seal-keys"), None, None, serde_json::to_string(&b)?).await {
                Sent::Taken(_) => println!("Published this device's sealing key ({}).", keys.seal.to_public()),
                Sent::Refused(e) | Sent::Unknown(e) => return Err(e),
            }
        }
        RootCommand::SignPolicy { url, policy, tenant, on, out } => {
            use crate::plane_policy::{Kept, Pending, PlaneHead, base, keep, kept};
            let base_url = base_url(&url)?;
            let pins = read_pins(&dir)?;
            let (id, versions, s, _) = fetch_for(&client, &base_url, &pins, None, false, None).await?;
            check_pin(pins.get(&id), &versions, &s)?;
            let text = std::fs::read_to_string(&policy).with_context(|| policy.display().to_string())?;
            rules_in(&policy)?;
            let mut head_url = reqwest::Url::parse(&format!("{base_url}/v1/policy/head"))?;
            head_url.query_pairs_mut().append_pair("tenant", &tenant);
            let head_url = head_url.to_string();
            let (status, head) = get(&client, &head_url).await?;
            if status != 200 {
                bail!("{head_url}: {status} {head}");
            }
            let plane = PlaneHead {
                version: head["version"].as_u64().ok_or_else(|| anyhow!("{head_url}: no version in {head}"))?,
                hash: head["hash"].as_str().map(str::to_string),
            };
            let plane_at = head["at"].as_i64().unwrap_or(0);
            if plane_at > now() + fleetlayer_plane::policy::SKEW_S {
                bail!("the plane says its newest version was signed in the future ({plane_at}): not signing on top of it");
            }
            let mine = kept(&dir, &s.root, &tenant)?;
            let (version, prev) = base(&tenant, mine.as_ref(), &plane, on.as_deref())?;
            let sealed = std::fs::read(device_path(&dir, &id))
                .with_context(|| format!("this device has no key for plane {id}"))?;
            let passphrase = match &inputs.passphrase {
                Some(p) => Secret::new(p.clone()),
                None => Secret::new(ask("This device's passphrase: ", true)?),
            };
            let (keys, _) = open_device_key(&sealed, &passphrase)?;
            let admin = Admin::new(Alg::EdDSA, &keys.sign.public()).map_err(|e| anyhow!(e))?;
            if !s.admins.contains(&admin) {
                bail!("this device ({}) isn't one of the root's admins any more", admin.kid);
            }
            let signer = Borrowed { key: &keys.sign, admin };
            let at = now().max(plane_at);
            let draft = fleetlayer_plane::policy::Draft {
                root: &s.root,
                tenant: &tenant,
                version,
                prev: prev.as_deref(),
                at,
                root_version: s.version,
                policy: &text,
            };
            let signed = fleetlayer_plane::policy::SignedPolicy::make(&draft, &signer).map_err(|e| anyhow!(e))?;
            if let Some(out) = &out {
                std::fs::write(out, serde_json::to_string_pretty(&signed)? + "\n")
                    .with_context(|| out.display().to_string())?;
                // The head checked now stays the base until the plane shows it took the file's version.
                let checked = Kept {
                    root: s.root.clone(),
                    tenant: tenant.clone(),
                    version: version - 1,
                    hash: prev.clone().unwrap_or_default(),
                    pending: Some(Pending { version, hash: signed.hash() }),
                };
                keep(&dir, checked)?;
                if json_out {
                    println!("{}", serde_json::json!({"tenant": tenant, "version": version, "hash": signed.hash(), "out": out}));
                } else {
                    println!(
                        "Signed {} as version {version} of tenant {tenant}'s access policy ({}) into {}. Put that file \
                         where the plane reads its policy file; it decides once the plane takes it.",
                        policy.display(),
                        signed.hash(),
                        out.display()
                    );
                }
                return Ok(());
            }
            match post(&client, &format!("{base_url}/v1/policy"), None, None, serde_json::to_string(&signed)?).await {
                Sent::Taken(_) => {
                    keep(&dir, Kept { root: s.root.clone(), tenant: tenant.clone(), version, hash: signed.hash(), pending: None })?;
                    if json_out {
                        println!("{}", serde_json::json!({"tenant": tenant, "version": version, "hash": signed.hash()}));
                    } else {
                        println!(
                            "Signed {} as version {version} of tenant {tenant}'s access policy ({}). It decides now.",
                            policy.display(),
                            signed.hash()
                        );
                    }
                }
                Sent::Refused(e) | Sent::Unknown(e) => return Err(e),
            }
        }
        RootCommand::Recover { url, kit, kit_out } => {
            let base = base_url(&url)?;
            let pins = read_pins(&dir)?;
            let (id, versions, s, _) = fetch_for(&client, &base, &pins, None, false, None).await?;
            check_pin(pins.get(&id), &versions, &s)?;
            let code = match &kit {
                Some(path) => {
                    let text = Secret::new(std::fs::read_to_string(path).with_context(|| path.display().to_string())?);
                    Secret::new(
                        text.lines()
                            .find_map(|l| l.trim().strip_prefix("Recovery code:").map(|c| c.trim().to_string()))
                            .unwrap_or_else(|| text.trim().to_string()),
                    )
                }
                None => Secret::new(ask("The recovery code (FLR1-…): ", true)?),
            };
            let recovery = root::parse_recovery_code(&code).map_err(|e| anyhow!(e))?;
            if root::recovery_hash(&recovery.public()) != s.recovery {
                bail!("that recovery code isn't this plane's current one (it may have been used already)");
            }
            let passphrase = new_passphrase(inputs.passphrase.as_deref())?;
            let keys = DeviceKeys::generate()?;
            let next_recovery = Key::generate().map_err(|e| anyhow!(e))?;
            let admin = Admin::new(Alg::EdDSA, &keys.sign.public()).map_err(|e| anyhow!(e))?;
            let v =
                root::next_by_recovery(&s, &recovery, vec![admin.clone()], &next_recovery.public(), now().max(s.at))
                    .sign(&recovery);
            let path = device_path(&dir, &id);
            private_dir(&dir.join("devices"))?;
            let staged = free_name(&path, &format!("age.v{}", v.draft.version));
            let kit = Secret::new(root::kit_text(&id, &s.root, &base, &next_recovery, &today()));
            create_private(&kit_out, kit.as_bytes())?;
            if let Err(e) = create_private(&staged, &seal_device_key(&keys, &passphrase)?) {
                let _ = std::fs::remove_file(&kit_out);
                return Err(e);
            }
            match send_version(&client, &base, None, None, &v).await {
                Ok(true) => {}
                Ok(false) => {
                    let _ = std::fs::remove_file(&kit_out);
                    let _ = std::fs::remove_file(&staged);
                    bail!("the plane didn't take the recovery; your old kit still works");
                }
                Err(e) => {
                    return Err(e.context(format!(
                        "the plane's answer was lost, so the recovery may or may not have been taken. Keep both kits: \
                         the new one ({}) works if it was, and this device's new key is in {}. Run `fleetlayer plane \
                         root show --url {base}`: version {} means it was taken",
                        kit_out.display(),
                        staged.display(),
                        v.draft.version
                    )));
                }
            }
            // An earlier key for this plane on this device is kept beside the new one, renamed, never deleted.
            if path.exists() {
                std::fs::rename(&path, free_name(&path, &format!("age.before-v{}", v.draft.version)))?;
            }
            std::fs::rename(&staged, &path)?;
            let s2 = root::check(Some(&s), &v, now().max(s.at)).map_err(|e| anyhow!(e))?;
            let pin = pin_for(&s2, &base, Some(admin.kid.clone()));
            publish_binding(&client, &base, &s2.root, &keys).await;
            write_pins(&dir, &place(read_pins(&dir)?, &base, &id, pin.clone(), false))?;
            print_state(&s2, Some(&pin), json_out);
            if !json_out {
                println!(
                    "\nThis device is now the plane's only admin, and the old kit no longer works. The new kit is in \
                     {}: print it or move it into your password manager, then delete the file.",
                    kit_out.display()
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pin_catches_another_root_a_rollback_and_a_fork() {
        let (k1, k2) = (Key::from_seed(&[1; 32]), Key::from_seed(&[2; 32]));
        let (a1, a2) = (Admin::new(Alg::EdDSA, &k1.public()).unwrap(), Admin::new(Alg::EdDSA, &k2.public()).unwrap());
        let plane = "fp_abcdefghijklmnopqrstuvwxyz";
        let v1 = root::first(plane, &a1, &Key::from_seed(&[9; 32]).public(), 100).sign(&k1);
        let s1 = root::check(None, &v1, 100).unwrap();
        let v2 = root::next_by_admin(&s1, &a1.kid, vec![a1.clone(), a2.clone()], 101).sign(&k1);
        let s2 = root::check(Some(&s1), &v2, 101).unwrap();
        let chain = vec![v1.clone(), v2];
        let pin = pin_for(&s2, "https://x", None);
        assert!(check_pin(Some(&pin), &chain, &s2).is_ok());
        assert!(check_pin(None, &chain, &s2).is_ok());
        // Rolled back to version 1.
        let err = check_pin(Some(&pin), &chain[..1], &s1).unwrap_err().to_string();
        assert!(err.contains("rolled-back"), "{err}");
        // Another root altogether.
        let other = Pin { root: "fr_other".into(), ..pin.clone() };
        assert!(check_pin(Some(&other), &chain, &s2).unwrap_err().to_string().contains("taken over"));
        // A fork from version 1, as long or longer, signed by a key that was an admin there.
        let f2 = root::next_by_admin(&s1, &a1.kid, vec![a1.clone()], 102).sign(&k1);
        let fs2 = root::check(Some(&s1), &f2, 102).unwrap();
        let f3 = root::next_by_admin(&fs2, &a1.kid, vec![a1.clone()], 103).sign(&k1);
        let fs3 = root::check(Some(&fs2), &f3, 103).unwrap();
        let fork = vec![v1, f2, f3];
        let err = check_pin(Some(&pin), &fork, &fs3).unwrap_err().to_string();
        assert!(err.contains("forked"), "{err}");
    }

    #[test]
    fn pins_are_kept_per_plane() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_pins(dir.path()).unwrap().is_empty());
        let pin = Pin {
            root: "fr_a".into(),
            version: 1,
            hash: "h".into(),
            url: "https://x".into(),
            device: Some("k".into()),
        };
        write_pin(dir.path(), "fp_one", pin.clone()).unwrap();
        write_pin(dir.path(), "fp_two", Pin { root: "fr_b".into(), ..pin.clone() }).unwrap();
        let pins = read_pins(dir.path()).unwrap();
        assert_eq!(pins["fp_one"], pin);
        assert_eq!(pins["fp_two"].root, "fr_b");
    }

    #[test]
    fn a_device_key_opens_only_with_its_passphrase() {
        let k = DeviceKeys::generate().unwrap();
        let sealed = seal_device_key(&k, "correct horse battery").unwrap();
        let (back, upgraded) = open_device_key(&sealed, "correct horse battery").unwrap();
        assert!(!upgraded);
        assert_eq!(back.sign.public(), k.sign.public());
        assert_eq!(back.seal.to_public().to_string(), k.seal.to_public().to_string());
        assert!(open_device_key(&sealed, "wrong passphrase").is_err());
    }

    #[test]
    fn private_files_are_never_overwritten() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("kit.txt");
        create_private(&p, b"one").unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(create_private(&p, b"two").is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"one");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(dir.path().join("elsewhere"), &link).unwrap();
        assert!(create_private(&link, b"x").is_err());
        assert!(!dir.path().join("elsewhere").exists());
    }

    #[test]
    fn addresses_are_https_except_on_this_machine() {
        assert_eq!(base_url("https://plane.example/").unwrap(), "https://plane.example");
        assert!(base_url("http://127.0.0.1:7600").is_ok());
        assert!(base_url("http://localhost").is_ok());
        assert!(base_url("http://plane.example").is_err());
        assert!(base_url("http://localhost.evil.example").is_err());
        assert!(base_url("http://[::1]:7600").is_ok());
        // Another host dressed as this machine, and the parts a pin's address can't compare.
        for bad in [
            "http://localhost:@evil.example",
            "http://127.0.0.1:1@evil.example",
            "https://user@plane.example",
            "https://plane.example?a=1",
            "https://plane.example#x",
            "https://plane.example.",
            "plane.example",
        ] {
            assert!(base_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn short_passphrases_are_refused() {
        assert!(check_passphrase(Secret::new("short".into())).is_err());
        assert!(check_passphrase(Secret::new("long enough now".into())).is_ok());
    }

    #[test]
    fn a_kit_holds_a_code_that_parses_back() {
        let k = Key::generate().unwrap();
        let text = root::kit_text("fp_abcdefghijklmnopqrstuvwxyz", "fr_x", "https://p", &k, "2026-12-05");
        let code = text.lines().find_map(|l| l.trim().strip_prefix("Recovery code:")).unwrap().trim();
        assert_eq!(root::parse_recovery_code(code).map(|k| k.public()).unwrap(), k.public());
    }

    /// A stand-in control plane: the card, the root's chain and the one setup code, with the same paths, shapes and
    /// rules as `fleetlayer-control`'s `plane_root.rs` (whose own tests cover its storage).
    fn id_root(fake: &std::sync::Arc<std::sync::Mutex<Fake>>) -> String {
        root::replay(&fake.lock().unwrap().versions, None, i64::MAX / 2).unwrap().root
    }

    struct Fake {
        card: Value,
        versions: Vec<Version>,
        code: Option<String>,
        /// Store the next version, then answer 500 as if the reply were lost.
        fail_after_store: bool,
        bindings: Vec<Binding>,
        /// The kit proof sent with version 1.
        proof: Option<String>,
        /// A plane waiting for its owner: its genesis key, until `/v1/plane/init` sets it up (then `card` is made).
        waiting: Option<Key>,
        /// The signer's recovery key's hash once set up by init: version 1 then needs a kit proof that checks out.
        init_recovery: Option<Vec<u8>>,
        /// Answer the next init with a 503 after setting the plane up, as if the answer were lost.
        lose_init_answer: bool,
        /// One device chain's links (`plane_chain`), taken with the chain's own checks.
        chain: Vec<fleetlayer_plane::chain::Link>,
        /// Nodes' cards under chain invites, by the invite's ID; the node proves with the seed-5 key.
        cards: std::collections::BTreeMap<String, Value>,
        /// The account service's answer about a setup code (`plane_account.rs`): its status and body.
        account: (u16, Value),
        /// The setup code hashes the account service was asked about.
        account_asked: Vec<String>,
    }

    async fn serve(fake: std::sync::Arc<std::sync::Mutex<Fake>>) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        tokio::spawn(async move {
            loop {
                let (mut sock, _) = listener.accept().await.unwrap();
                let fake = fake.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let (head, body) = loop {
                        let n = sock.read(&mut chunk).await.unwrap();
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&buf[..at]).to_string();
                            let len = head
                                .lines()
                                .find_map(|l| {
                                    l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().to_string())
                                })
                                .and_then(|v| v.parse::<usize>().ok())
                                .unwrap_or(0);
                            while buf.len() < at + 4 + len {
                                let n = sock.read(&mut chunk).await.unwrap();
                                buf.extend_from_slice(&chunk[..n]);
                            }
                            break (head, buf[at + 4..at + 4 + len].to_vec());
                        }
                    };
                    let first = head.lines().next().unwrap_or("").to_string();
                    let bearer = head.lines().find_map(|l| {
                        l.strip_prefix("authorization: Bearer ").or_else(|| l.strip_prefix("Authorization: Bearer "))
                    });
                    let proof = head.lines().find_map(|l| {
                        let (name, value) = l.split_once(':')?;
                        name.eq_ignore_ascii_case(fleetlayer_plane::kit::HTTP_HEADER).then(|| value.trim().to_string())
                    });
                    let (status, answer) = {
                        let mut f = fake.lock().unwrap();
                        if first.starts_with("POST /v1/plane/root ") && f.versions.is_empty() {
                            f.proof = proof;
                        }
                        handle(&mut f, &first, bearer, &body)
                    };
                    let reply = format!(
                        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                        answer.len()
                    );
                    let _ = sock.write_all(reply.as_bytes()).await;
                });
            }
        });
        url
    }

    fn handle(f: &mut Fake, first: &str, bearer: Option<&str>, body: &[u8]) -> (u16, String) {
        let at = jiff::Timestamp::now().as_second();
        match first.split(' ').take(2).collect::<Vec<_>>()[..] {
            ["GET", "/.well-known/fleetlayer-plane"] if f.waiting.is_some() => {
                (503, json!({"state": "waiting", "message": "no keys yet"}).to_string())
            }
            ["GET", "/.well-known/fleetlayer-plane"] => (200, json!({"card": f.card}).to_string()),
            ["GET", path] if path.starts_with("/api/v1/planes/by-setup-code/") => {
                f.account_asked.push(path.rsplit('/').next().unwrap_or_default().to_string());
                (f.account.0, f.account.1.to_string())
            }
            ["POST", "/v1/plane/init"] => {
                let ask: Value = serde_json::from_slice(body).unwrap();
                if ask["setup_code"].as_str() != f.code.as_deref() {
                    return (401, json!({"error": "that setup code is wrong, used or expired"}).to_string());
                }
                let public = fleetlayer_plane::public_from_b64(ask["recovery_public"].as_str().unwrap()).unwrap();
                use sha2::Digest;
                let hash = sha2::Sha256::digest(public).to_vec();
                if let Some(g) = f.waiting.take() {
                    let (_, card) = card_for(&g, &public);
                    f.card = card;
                    f.init_recovery = Some(hash.clone());
                } else if f.init_recovery.as_deref() != Some(hash.as_slice()) {
                    return (409, json!({"error": "another recovery key made the plane"}).to_string());
                }
                if std::mem::take(&mut f.lose_init_answer) {
                    return (503, json!({"error": "the plane signer didn't answer in time"}).to_string());
                }
                let id = f.card["payload"]["id"].as_str().unwrap().to_string();
                (200, json!({"plane_id": id}).to_string())
            }
            ["GET", "/.well-known/fleetlayer-plane-root"] if f.versions.is_empty() => (404, "\"no root\"".into()),
            ["GET", "/.well-known/fleetlayer-plane-root"] => {
                let s = root::replay(&f.versions, None, at).unwrap();
                (200, json!({"root": s.root, "version": s.version, "versions": f.versions}).to_string())
            }
            ["POST", "/v1/plane/root"] => {
                let v: Version = serde_json::from_slice(body).unwrap();
                let before = if f.versions.is_empty() {
                    if bearer.is_none() || bearer != f.code.as_deref() {
                        return (403, "\"wrong setup code\"".into());
                    }
                    // As the control plane does: a plane set up by init takes only a root from the same kit.
                    if let Some(hash) = &f.init_recovery {
                        let proof = f.proof.as_deref().map(fleetlayer_plane::kit::from_header);
                        match proof {
                            Some(Ok(p)) if fleetlayer_plane::kit::check(&p, &v, hash).is_ok() => {}
                            _ => return (403, json!("a recovery kit this device doesn't hold").to_string()),
                        }
                    }
                    None
                } else {
                    Some(root::replay(&f.versions, None, at).unwrap())
                };
                match root::check(before.as_ref(), &v, at) {
                    Ok(_) => {
                        f.code = None;
                        f.versions.push(v);
                        if std::mem::take(&mut f.fail_after_store) {
                            return (500, "\"lost\"".into());
                        }
                        (200, "{}".into())
                    }
                    Err(e) => (400, json!(e).to_string()),
                }
            }
            ["POST", "/v1/seal-keys"] => {
                let b: Binding = serde_json::from_slice(body).unwrap();
                let s = root::replay(&f.versions, None, at).unwrap();
                if !s.admins.contains(&b.signer) || b.check(&s.root, &b.signer).is_err() {
                    return (403, "\"no\"".into());
                }
                f.bindings.push(b);
                (200, "{}".into())
            }
            [method, path] if path.starts_with("/v1/chains") => chain_route(f, method, path, bearer, body, at),
            _ => (404, "\"no\"".into()),
        }
    }

    /// The device-chain routes, as `fleetlayer-control`'s `chains.rs` answers them, for one chain.
    fn chain_route(
        f: &mut Fake,
        method: &str,
        path: &str,
        bearer: Option<&str>,
        body: &[u8],
        at: i64,
    ) -> (u16, String) {
        use fleetlayer_plane::chain;
        const CHALLENGE: &str = "Y2hhbGxlbmdlLWNoYWxsZW5nZS1jaGFsbGVuZ2UtMzI";
        let roots = chain::root_states(&f.versions, None, at).unwrap();
        let state =
            |links: &[chain::Link]| (!links.is_empty()).then(|| chain::replay(links, &roots, None, at).unwrap());
        match (method, path) {
            ("POST", "/v1/chains") => {
                let v: Value = serde_json::from_slice(body).unwrap();
                let l: chain::Link = serde_json::from_value(v["link"].clone()).unwrap();
                match chain::check(state(&f.chain).as_ref(), &l, &roots, at) {
                    Ok(s) => {
                        f.chain.push(l);
                        (200, json!({"chain": s.chain, "seq": s.seq}).to_string())
                    }
                    Err(e) => (403, json!(e.message).to_string()),
                }
            }
            ("POST", "/v1/chains/challenge") => (200, json!({"challenge": CHALLENGE}).to_string()),
            ("POST", "/v1/chains/verify") => {
                let v: Value = serde_json::from_slice(body).unwrap();
                let Some(s) = state(&f.chain) else { return (403, "\"no chain\"".into()) };
                let sig = {
                    use base64::Engine;
                    base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(v["sig"].as_str().unwrap()).unwrap()
                };
                let (kid, label) = (v["kid"].as_str().unwrap(), v["label"].as_str().unwrap());
                if v["challenge"] != CHALLENGE || chain::check_login(&s, kid, CHALLENGE, label, &sig).is_err() {
                    return (403, "\"doesn't verify\"".into());
                }
                let chain::Owner::Person { id } = &s.owner else { return (403, "\"no\"".into()) };
                (200, json!({"token": "chain-token", "person": id}).to_string())
            }
            ("GET", p) if p.starts_with("/v1/chains/cards/") => match f.cards.get(&p["/v1/chains/cards/".len()..]) {
                Some(c) => (200, c.to_string()),
                None => (404, "\"no card\"".into()),
            },
            ("POST", "/v1/chains/pending") => {
                // The node's part, here: prove the link with its key (the node checks it first: its own tests).
                let v: Value = serde_json::from_slice(body).unwrap();
                if !f.cards.contains_key(v["invite"].as_str().unwrap_or_default()) {
                    return (404, "\"no card under that invite\"".into());
                }
                let mut l: chain::Link = serde_json::from_value(v["link"].clone()).unwrap();
                let proof = Key::from_seed(&[5; 32]).sign_raw(&l.link.bytes());
                l.proof = Some({
                    use base64::Engine;
                    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(proof)
                });
                match chain::check(state(&f.chain).as_ref(), &l, &roots, at) {
                    Ok(s) => {
                        f.chain.push(l);
                        f.cards.clear();
                        (200, json!({"chain": s.chain, "seq": s.seq}).to_string())
                    }
                    Err(e) => (403, json!(e.message).to_string()),
                }
            }
            ("GET", _) if bearer != Some("chain-token") => (401, "\"a token\"".into()),
            ("GET", _) => (200, json!({"links": f.chain}).to_string()),
            _ => (404, "\"no\"".into()),
        }
    }

    fn fake_plane() -> (String, std::sync::Arc<std::sync::Mutex<Fake>>) {
        let (id, card) = fake_card(1, 2);
        let fake = Fake {
            card,
            versions: vec![],
            code: Some("frs_good".into()),
            fail_after_store: false,
            bindings: vec![],
            proof: None,
            waiting: None,
            init_recovery: None,
            lose_init_answer: false,
            chain: vec![],
            cards: Default::default(),
            account: (404, json!({})),
            account_asked: vec![],
        };
        (id, std::sync::Arc::new(std::sync::Mutex::new(fake)))
    }

    /// A plane's signed card, from its genesis and recovery keys' seeds.
    fn fake_card(genesis: u8, recovery: u8) -> (String, Value) {
        card_for(&Key::from_seed(&[genesis; 32]), &Key::from_seed(&[recovery; 32]).public())
    }

    /// A plane's signed card, from its genesis key and its recovery key's public half.
    fn card_for(g: &Key, recovery: &[u8; 32]) -> (String, Value) {
        let id = fleetlayer_plane::plane_id(&g.public(), recovery);
        let now = jiff::Timestamp::now().as_second();
        let card = fleetlayer_plane::Card {
            v: 1,
            id: id.clone(),
            genesis: fleetlayer_plane::public_b64(&g.public()),
            recovery_hash: fleetlayer_plane::recovery_hash_b64(recovery),
            history: vec![],
            keys: vec![fleetlayer_plane::KeyState {
                kid: g.kid(),
                ed25519: fleetlayer_plane::public_b64(&g.public()),
                since: 0,
                until: None,
            }],
            issued: now,
            expires: now + 3600,
        };
        let signed = g.sign(fleetlayer_plane::DOMAIN_CARD, &serde_json::to_value(card).unwrap());
        (id, serde_json::to_value(signed).unwrap())
    }

    const PASS: &str = "a passphrase long enough";

    /// An account service nobody answers at, for runs that never ask one (`--plane` given).
    const NO_ACCOUNT: &str = "http://127.0.0.1:9";

    /// sc-10763: a plane that waits for its owner is set up from the CLI as the phone does, around the kit the root is
    /// then made with; a lost answer is asked again with the same key; and a plane someone else set up refuses a root
    /// from another kit.
    #[tokio::test]
    async fn init_sets_up_a_waiting_plane_with_one_kit() {
        let (_, fake) = fake_plane();
        fake.lock().unwrap().waiting = Some(Key::from_seed(&[1; 32]));
        let url = serve(fake.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let (cfg, kit) = (dir.path().join("cfg"), dir.path().join("kit.txt"));
        let inputs = |code: &str| Inputs {
            passphrase: Some(PASS.into()),
            setup_code: Some(code.into()),
            repin: None,
            account_wait: None,
        };
        let init = || RootCommand::Init {
            url: url.clone(),
            plane: None,
            kit_out: kit.clone(),
            repin: false,
            account_url: NO_ACCOUNT.into(),
            self_hosted: false,
        };

        let wrong = run_in(&cfg, init(), false, inputs("frs_bad")).await.unwrap_err().to_string();
        assert!(wrong.contains("wrong, used or expired"), "{wrong}");
        assert!(fake.lock().unwrap().waiting.is_some(), "not set up");
        // Set up, but the answer is lost: asking again is safe, and sends the same key.
        fake.lock().unwrap().lose_init_answer = true;
        let lost = run_in(&cfg, init(), false, inputs("frs_good")).await.unwrap_err().to_string();
        assert!(lost.contains("run the same command again"), "{lost}");
        let base = base_url(&url).unwrap();
        let seed = crate::plane_init::kept_seed(&cfg, &base).unwrap().expect("the seed is kept until the root");
        let id = fake.lock().unwrap().card["payload"]["id"].as_str().unwrap().to_string();
        // The plane ID it asks to confirm is the set-up plane's: `plane: Some(id)` stands in for the person's "yes".
        let init = || RootCommand::Init {
            url: url.clone(),
            plane: Some(id.clone()),
            kit_out: kit.clone(),
            repin: false,
            account_url: NO_ACCOUNT.into(),
            self_hosted: false,
        };
        run_in(&cfg, init(), false, inputs("frs_good")).await.unwrap();
        assert_eq!(read_pins(&cfg).unwrap()[&id].version, 1);
        assert!(crate::plane_init::kept_seed(&cfg, &base).unwrap().is_none(), "the kit file holds it now");
        // One kit: the root's recovery key is the kept seed, and the signer's was derived from it.
        let text = std::fs::read_to_string(&kit).unwrap();
        let code = text.lines().find_map(|l| l.trim().strip_prefix("Recovery code:")).unwrap().trim();
        assert_eq!(root::parse_recovery_code(code).unwrap().seed(), seed);
        let card = fake.lock().unwrap().card.clone();
        let signer = root::signer_recovery_key(&seed);
        assert_eq!(card["payload"]["recovery_hash"], json!(fleetlayer_plane::recovery_hash_b64(&signer.public())));

        // A plane another device set up (its kit isn't here): this device's fresh kit is refused, nothing is kept.
        let (_, other) = fake_plane();
        {
            let mut f = other.lock().unwrap();
            let theirs = root::signer_recovery_key(&[9; 32]).public();
            let (_, card) = card_for(&Key::from_seed(&[1; 32]), &theirs);
            use sha2::Digest;
            f.init_recovery = Some(sha2::Sha256::digest(theirs).to_vec());
            f.card = card;
        }
        let url2 = serve(other.clone()).await;
        let other_id = other.lock().unwrap().card["payload"]["id"].as_str().unwrap().to_string();
        let (cfg2, kit2) = (dir.path().join("cfg2"), dir.path().join("kit2.txt"));
        let init2 = RootCommand::Init {
            url: url2.clone(),
            plane: Some(other_id),
            kit_out: kit2.clone(),
            repin: false,
            account_url: NO_ACCOUNT.into(),
            self_hosted: false,
        };
        assert!(run_in(&cfg2, init2, false, inputs("frs_good")).await.is_err());
        assert!(other.lock().unwrap().versions.is_empty() && !kit2.exists());
    }

    /// sc-10896: a plane this device sets up is confirmed by the account that gave the setup code, by the code's hash,
    /// before anything is made or pinned: another plane's ID, a code it never gave and no answer in time each stop the
    /// run, and a rerun (the plane set up, its seed kept) is checked the same way; `--self-hosted` checks nothing.
    #[tokio::test]
    async fn the_account_confirms_a_plane_just_set_up_before_its_root() {
        let (_, fake) = fake_plane();
        fake.lock().unwrap().waiting = Some(Key::from_seed(&[1; 32]));
        let url = serve(fake.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let (cfg, kit) = (dir.path().join("cfg"), dir.path().join("kit.txt"));
        let inputs = || Inputs {
            passphrase: Some(PASS.into()),
            setup_code: Some("frs_good".into()),
            repin: None,
            account_wait: Some(std::time::Duration::ZERO),
        };
        // The fake plane answers as the account service too
        let init = || RootCommand::Init {
            url: url.clone(),
            plane: None,
            kit_out: kit.clone(),
            repin: false,
            account_url: url.clone(),
            self_hosted: false,
        };
        let nothing_made = |cfg: &Path| {
            assert!(fake.lock().unwrap().versions.is_empty() && !kit.exists());
            assert!(read_pins(cfg).unwrap().is_empty());
        };

        // Another plane's ID: stopped loudly, after the set-up (kept) and before the root
        fake.lock().unwrap().account = (200, json!({"plane_id": "fp_bbbbbbbbbbbbbbbbbbbbbbbbbb"}));
        let err = run_in(&cfg, init(), false, inputs()).await.unwrap_err().to_string();
        assert!(err.contains("STOPPED") && err.contains("fp_bbbbbbbbbbbbbbbbbbbbbbbbbb"), "{err}");
        nothing_made(&cfg);
        let base = base_url(&url).unwrap();
        assert!(crate::plane_init::kept_seed(&cfg, &base).unwrap().is_some(), "the set-up is kept for a rerun");
        use sha2::Digest;
        let hash: String = sha2::Sha256::digest(b"frs_good").iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(fake.lock().unwrap().account_asked, vec![hash], "asked by the code's hash, never the code");

        // A code the account never gave, and no answer in time: stopped, nothing made
        fake.lock().unwrap().account = (404, json!({}));
        let err = run_in(&cfg, init(), false, inputs()).await.unwrap_err().to_string();
        assert!(err.contains("didn't give this setup code"), "{err}");
        fake.lock().unwrap().account = (200, json!({"plane_id": null}));
        let err = run_in(&cfg, init(), false, inputs()).await.unwrap_err().to_string();
        assert!(err.contains("hasn't confirmed") && err.contains("--plane"), "{err}");
        nothing_made(&cfg);

        // The account confirms it: the rerun makes the root with the kit the plane was set up with
        let id = fake.lock().unwrap().card["payload"]["id"].as_str().unwrap().to_string();
        fake.lock().unwrap().account = (200, json!({"plane_id": id}));
        run_in(&cfg, init(), false, inputs()).await.unwrap();
        assert_eq!(read_pins(&cfg).unwrap()[&id].version, 1);

        // A self-hosted waiting plane with no account: set up and rooted without asking one
        let (_, own) = fake_plane();
        own.lock().unwrap().waiting = Some(Key::from_seed(&[3; 32]));
        let own_url = serve(own.clone()).await;
        let (cfg2, kit2) = (dir.path().join("cfg2"), dir.path().join("kit2.txt"));
        let init2 = RootCommand::Init {
            url: own_url.clone(),
            plane: None,
            kit_out: kit2,
            repin: false,
            account_url: NO_ACCOUNT.into(),
            self_hosted: true,
        };
        run_in(&cfg2, init2, false, inputs()).await.unwrap();
        assert!(own.lock().unwrap().account_asked.is_empty() && own.lock().unwrap().versions.len() == 1);
    }

    #[tokio::test]
    async fn init_then_recover_against_a_plane() {
        let (id, fake) = fake_plane();
        let url = serve(fake.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let (cfg, kit, kit2) = (dir.path().join("cfg"), dir.path().join("kit.txt"), dir.path().join("kit2.txt"));
        let inputs = |code: &str| Inputs {
            passphrase: Some(PASS.into()),
            setup_code: Some(code.into()),
            repin: None,
            account_wait: None,
        };

        // A wrong setup code: refused, and nothing is left behind.
        let init = || RootCommand::Init {
            url: url.clone(),
            plane: Some(id.clone()),
            kit_out: kit.clone(),
            repin: false,
            account_url: NO_ACCOUNT.into(),
            self_hosted: false,
        };
        assert!(run_in(&cfg, init(), false, inputs("frs_bad")).await.is_err());
        assert!(!kit.exists() && !device_path(&cfg, &id).exists());
        // Another plane's ID: refused before anything is made.
        let wrong = RootCommand::Init {
            url: url.clone(),
            plane: Some("fp_bbbbbbbbbbbbbbbbbbbbbbbbbb".into()),
            kit_out: kit.clone(),
            repin: false,
            account_url: NO_ACCOUNT.into(),
            self_hosted: false,
        };
        assert!(run_in(&cfg, wrong, false, inputs("frs_good")).await.unwrap_err().to_string().contains("not fp_b"));

        run_in(&cfg, init(), false, inputs("frs_good")).await.unwrap();
        let pin = read_pins(&cfg).unwrap()[&id].clone();
        assert_eq!(pin.version, 1);
        // Version 1 went with a kit proof that ties it to the plane signer's recovery key from the same kit.
        let text = std::fs::read_to_string(&kit).unwrap();
        let code = text.lines().find_map(|l| l.trim().strip_prefix("Recovery code:")).unwrap().trim();
        let recovery = root::parse_recovery_code(code).unwrap();
        let signer = root::signer_recovery_key(&recovery.seed());
        let proof = fleetlayer_plane::kit::from_header(&fake.lock().unwrap().proof.clone().unwrap()).unwrap();
        let v1 = fake.lock().unwrap().versions[0].clone();
        use sha2::Digest;
        fleetlayer_plane::kit::check(&proof, &v1, &sha2::Sha256::digest(signer.public())).unwrap();
        let sealed = std::fs::read(device_path(&cfg, &id)).unwrap();
        let (device, _) = open_device_key(&sealed, PASS).unwrap();
        assert_eq!(pin.device.as_deref(), Some(device.sign.kid().as_str()));
        // Its sealing key was published, bound to its admin key.
        let bound = fake.lock().unwrap().bindings.clone();
        assert_eq!(bound.len(), 1);
        let admin = Admin::new(Alg::EdDSA, &device.sign.public()).unwrap();
        assert_eq!(bound[0].check(&id_root(&fake), &admin).unwrap().recipient(), device.seal.to_public().to_string());
        // `seal-key` publishes it again with the passphrase.
        run_in(&cfg, RootCommand::SealKey { url: url.clone() }, false, inputs("")).await.unwrap();
        assert_eq!(fake.lock().unwrap().bindings.len(), 2);
        // A key file from before sealing keys (the seed alone) gets one, kept in the file, and publishes it.
        let old = age::encrypt(
            &age::scrypt::Recipient::new(age::secrecy::SecretString::from(PASS.to_string())),
            &device.sign.seed(),
        )
        .unwrap();
        std::fs::write(device_path(&cfg, &id), old).unwrap();
        run_in(&cfg, RootCommand::SealKey { url: url.clone() }, false, inputs("")).await.unwrap();
        let (again, upgraded) = open_device_key(&std::fs::read(device_path(&cfg, &id)).unwrap(), PASS).unwrap();
        assert!(!upgraded);
        assert_eq!(again.sign.public(), device.sign.public());
        let last = fake.lock().unwrap().bindings.last().unwrap().clone();
        assert_eq!(last.recipient, again.seal.to_public().to_string());
        // A second init finds the root already made.
        assert!(run_in(&cfg, init(), false, inputs("frs_good")).await.is_err());

        // Recover with the kit: a new device key, a new kit, version 2, the same root.
        let recover = |from: &Path, to: &Path| RootCommand::Recover {
            url: url.clone(),
            kit: Some(from.to_path_buf()),
            kit_out: to.to_path_buf(),
        };
        run_in(&cfg, recover(&kit, &kit2), false, inputs("")).await.unwrap();
        let pin2 = read_pins(&cfg).unwrap()[&id].clone();
        assert_eq!((pin2.root.as_str(), pin2.version), (pin.root.as_str(), 2));
        assert_ne!(pin2.device, pin.device);
        assert!(device_path(&cfg, &id).with_extension("age.before-v2").exists());
        // The used kit is spent.
        let kit3 = dir.path().join("kit3.txt");
        let err = run_in(&cfg, recover(&kit, &kit3), false, inputs("")).await.unwrap_err().to_string();
        assert!(err.contains("isn't this plane's current one"), "{err}");
        assert!(!kit3.exists());

        // `show` checks the chain against the pin, and catches a rollback.
        let show =
            |root: Option<&str>| RootCommand::Show { url: url.clone(), root: root.map(str::to_string), repin: false };
        run_in(&cfg, show(None), true, Inputs::default()).await.unwrap();
        run_in(&cfg, show(Some(&pin.root)), true, Inputs::default()).await.unwrap();
        let err = run_in(&cfg, show(Some("fr_other")), true, Inputs::default()).await.unwrap_err().to_string();
        assert!(err.contains("not the fr_other"), "{err}");
        let popped = fake.lock().unwrap().versions.pop().unwrap();
        let err = run_in(&cfg, show(None), true, Inputs::default()).await.unwrap_err().to_string();
        assert!(err.contains("rolled-back"), "{err}");
        fake.lock().unwrap().versions.push(popped);

        // The plane stores a version and its answer is lost: the files stay, and the next look finds it was taken.
        fake.lock().unwrap().fail_after_store = true;
        let kit4 = dir.path().join("kit4.txt");
        run_in(&cfg, recover(&kit2, &kit4), false, inputs("")).await.unwrap();
        assert!(kit4.exists());
        assert_eq!(read_pins(&cfg).unwrap()[&id].version, 3);
    }

    #[test]
    fn addresses_compare_without_case_default_port_or_slash() {
        assert_eq!(address_key("https://Fleet.Example:443/"), address_key("https://fleet.example"));
        assert_ne!(address_key("https://fleet.example:8443"), address_key("https://fleet.example"));
        assert_ne!(address_key("https://fleet.example/a"), address_key("https://fleet.example/b"));
    }

    /// A taken-over control plane puts another plane at the pinned address, with a root of its own: every command
    /// refuses it, until the person re-pins by typing the new plane's ID and giving its root's.
    #[tokio::test]
    async fn a_root_admin_starts_shows_and_revokes_on_its_own_chain() {
        use crate::plane_chain::{ChainCommand, run_in as chain};
        let (id, fake) = fake_plane();
        let url = serve(fake.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let (cfg, kit) = (dir.path().join("cfg"), dir.path().join("kit.txt"));
        let inputs = Inputs { passphrase: Some(PASS.into()), setup_code: Some("frs_good".into()), repin: None };
        let init = RootCommand::Init { url: url.clone(), plane: Some(id.clone()), kit_out: kit, repin: false };
        run_in(&cfg, init, false, inputs).await.unwrap();

        let show = || ChainCommand::Show { url: url.clone(), person: None, plane: false };
        // No chain yet.
        assert!(chain(&cfg, show(), false, Some(PASS)).await.unwrap_err().to_string().contains("no chain"));
        let start = ChainCommand::Start {
            url: url.clone(),
            person: None,
            handle: Some("lee".into()),
            name: None,
            label: "laptop".into(),
        };
        chain(&cfg, start, false, Some(PASS)).await.unwrap();
        chain(&cfg, show(), false, Some(PASS)).await.unwrap();
        let link = fake.lock().unwrap().chain[0].clone();
        let mine = read_pins(&cfg).unwrap()[&id].device.clone().unwrap();
        // Revoking a device that isn't there is refused here; revoking this device ends its sign-ins.
        let revoke = |kid: &str, own: bool| ChainCommand::Revoke { url: url.clone(), kid: kid.into(), own };
        assert!(chain(&cfg, revoke("nobody0000000000", false), false, Some(PASS)).await.is_err());
        // This device's own key only with --self.
        assert!(chain(&cfg, revoke(&mine, false), false, Some(PASS)).await.unwrap_err().to_string().contains("--self"));
        assert_eq!(fake.lock().unwrap().chain.len(), 1);
        chain(&cfg, revoke(&mine, true), false, Some(PASS)).await.unwrap();
        assert_eq!(fake.lock().unwrap().chain.len(), 2);
        assert!(chain(&cfg, show(), false, Some(PASS)).await.is_err());
        // A plane that drops the revoke is caught by the pin.
        fake.lock().unwrap().chain = vec![link];
        let err = chain(&cfg, show(), false, Some(PASS)).await.unwrap_err().to_string();
        assert!(err.contains("changed a chain") || err.contains("verify"), "{err}");
    }

    #[tokio::test]
    async fn a_root_admin_invites_a_node_and_adds_it_to_its_own_chain() {
        use crate::plane_chain::{ChainCommand, run_in as chain};
        use fleetlayer_plane::chain_invite as ci;
        let (id, fake) = fake_plane();
        let url = serve(fake.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let (cfg, kit) = (dir.path().join("cfg"), dir.path().join("kit.txt"));
        let inputs = Inputs { passphrase: Some(PASS.into()), setup_code: Some("frs_good".into()), repin: None };
        run_in(
            &cfg,
            RootCommand::Init { url: url.clone(), plane: Some(id.clone()), kit_out: kit, repin: false },
            false,
            inputs,
        )
        .await
        .unwrap();
        let start = ChainCommand::Start {
            url: url.clone(),
            person: None,
            handle: Some("lee".into()),
            name: None,
            label: "laptop".into(),
        };
        chain(&cfg, start, false, Some(PASS)).await.unwrap();
        let token = dir.path().join("join");
        std::fs::write(&token, "not-a-join-token\n").unwrap();
        let invite = || ChainCommand::InviteNode { url: url.clone(), token_file: Some(token.clone()) };
        assert!(chain(&cfg, invite(), false, None).await.is_err());
        std::fs::write(&token, "flj_secret\n").unwrap();
        chain(&cfg, invite(), true, None).await.unwrap();
        let pins: Value =
            serde_json::from_str(&std::fs::read_to_string(cfg.join("device-chains.json")).unwrap()).unwrap();
        let (invite_id, held) =
            pins[&id]["invites"].as_object().unwrap().iter().next().map(|(k, v)| (k.clone(), v.clone())).unwrap();
        let key: [u8; 32] = {
            use base64::Engine;
            base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(held["key"].as_str().unwrap())
                .unwrap()
                .try_into()
                .unwrap()
        };
        assert_eq!(ci::invite_id(&key), invite_id);

        // The node's card, tagged by the node: a plane that swaps keys in can't tag it.
        #[allow(deprecated, reason = "a node still has a classic age key beside its post-quantum one")]
        let card = fleetlayer_plane::chain::Node {
            name: "home".into(),
            sign: Admin::new(Alg::EdDSA, &Key::from_seed(&[5; 32]).public()).unwrap(),
            x25519: age::x25519::Identity::generate().to_public().to_string(),
            pq: age::pq::Identity::generate().to_public().to_string(),
            rented: false,
        };
        let add = || ChainCommand::AddNode { url: url.clone(), invite: Some(invite_id.clone()), yes: true };
        let mut swapped = card.clone();
        swapped.pq = age::pq::Identity::generate().to_public().to_string();
        fake.lock()
            .unwrap()
            .cards
            .insert(invite_id.clone(), json!({"card": swapped, "tag": ci::card_tag(&key, &card)}));
        let err = chain(&cfg, add(), false, Some(PASS)).await.unwrap_err().to_string();
        assert!(err.contains("wasn't tagged by the node you invited"), "{err}");
        assert_eq!(fake.lock().unwrap().chain.len(), 1);
        fake.lock().unwrap().cards.insert(invite_id.clone(), json!({"card": card, "tag": ci::card_tag(&key, &card)}));
        chain(&cfg, add(), false, Some(PASS)).await.unwrap();
        let f = fake.lock().unwrap();
        assert_eq!(f.chain.len(), 2);
        assert!(matches!(&f.chain[1].link.op, fleetlayer_plane::chain::Op::Node { node } if *node == card));
        drop(f);
        // The invite is used.
        let pins: Value =
            serde_json::from_str(&std::fs::read_to_string(cfg.join("device-chains.json")).unwrap()).unwrap();
        assert!(pins[&id].get("invites").is_none(), "{pins}");
    }

    #[tokio::test]
    async fn another_plane_at_a_pinned_address_is_refused_until_re_pinned() {
        let (id, fake) = fake_plane();
        let url = serve(fake.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let (cfg, kit) = (dir.path().join("cfg"), dir.path().join("kit.txt"));
        let inputs = |code: &str, repin: Option<&str>| Inputs {
            passphrase: Some(PASS.into()),
            setup_code: Some(code.into()),
            repin: repin.map(str::to_string),
            account_wait: None,
        };
        let init = RootCommand::Init {
            url: url.clone(),
            plane: Some(id.clone()),
            kit_out: kit.clone(),
            repin: false,
            account_url: NO_ACCOUNT.into(),
            self_hosted: false,
        };
        run_in(&cfg, init, false, inputs("frs_good", None)).await.unwrap();
        let first = read_pins(&cfg).unwrap()[&id].clone();

        // The same plane shown at another address (a copy of its public card and chain) is checked against its pin,
        // and doesn't take the pinned address off it.
        let copy = serve(fake.clone()).await;
        let show_at = |at: &str, root: Option<&str>, repin: bool| RootCommand::Show {
            url: at.to_string(),
            root: root.map(str::to_string),
            repin,
        };
        run_in(&cfg, show_at(&copy, None, false), true, Inputs::default()).await.unwrap();
        assert_eq!(read_pins(&cfg).unwrap()[&id].url, url);

        // A plane this device has pinned, served as having no root (and taking any setup code): `init` won't make
        // another root for it, even from a device with no key of its own for it.
        let hidden = std::mem::take(&mut fake.lock().unwrap().versions);
        fake.lock().unwrap().code = Some("frs_again".into());
        std::fs::remove_file(device_path(&cfg, &id)).unwrap();
        let kit_again = dir.path().join("kit-again.txt");
        let again = RootCommand::Init {
            url: url.clone(),
            plane: Some(id.clone()),
            kit_out: kit_again.clone(),
            repin: true,
            account_url: NO_ACCOUNT.into(),
            self_hosted: false,
        };
        let err = run_in(&cfg, again, false, inputs("frs_again", Some(&id))).await.unwrap_err().to_string();
        assert!(err.contains("don't make another"), "{err}");
        assert!(!kit_again.exists());
        assert_eq!(read_pins(&cfg).unwrap()[&id], first);
        fake.lock().unwrap().versions = hidden;

        // The attacker's plane at the pinned address: another card, and a root its own key made.
        let (evil, card) = fake_card(3, 4);
        let attacker = Key::from_seed(&[5; 32]);
        let admin = Admin::new(Alg::EdDSA, &attacker.public()).unwrap();
        let evil_v1 =
            root::first(&evil, &admin, &Key::from_seed(&[6; 32]).public(), jiff::Timestamp::now().as_second())
                .sign(&attacker);
        let evil_root = root::root_id(&evil_v1.draft.bytes());
        let original = fake.lock().unwrap().versions.clone();
        {
            let mut f = fake.lock().unwrap();
            f.card = card;
            f.versions = vec![evil_v1.clone()];
        }
        // The same address written another way is still the pinned one.
        let alias = format!("{url}/");
        let refused = |e: anyhow::Error| {
            let e = e.to_string();
            assert!(e.contains(&format!("a plane other than the {id}")) && !e.contains(&evil), "{e}");
        };
        refused(run_in(&cfg, show_at(&alias, None, false), true, Inputs::default()).await.unwrap_err());
        refused(run_in(&cfg, RootCommand::SealKey { url: url.clone() }, false, inputs("", None)).await.unwrap_err());
        let kit2 = dir.path().join("kit2.txt");
        let recover = RootCommand::Recover { url: url.clone(), kit: Some(kit.clone()), kit_out: kit2.clone() };
        refused(run_in(&cfg, recover, false, inputs("", None)).await.unwrap_err());
        assert!(!kit2.exists());
        let untouched = read_pins(&cfg).unwrap();

        // A re-pin needs the root's ID, the plane's ID typed, and both right; otherwise nothing changes.
        let err = run_in(&cfg, show_at(&url, None, true), true, inputs("", Some(&evil))).await.unwrap_err().to_string();
        assert!(err.contains("needs --root"), "{err}");
        let err = run_in(&cfg, show_at(&url, Some(&evil_root), true), true, inputs("", Some(&id)))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("nothing was re-pinned"), "{err}");
        let err = run_in(&cfg, show_at(&url, Some("fr_other"), true), true, inputs("", Some(&evil)))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("not the fr_other"), "{err}");
        assert_eq!(read_pins(&cfg).unwrap(), untouched);

        run_in(&cfg, show_at(&alias, Some(&evil_root), true), true, inputs("", Some(&evil))).await.unwrap();
        let pins = read_pins(&cfg).unwrap();
        assert_eq!(address_key(&pins[&evil].url), address_key(&url));
        // The old plane keeps its root's pin, without the address.
        assert_eq!(pins[&id], Pin { url: String::new(), ..first.clone() });
        run_in(&cfg, show_at(&url, None, false), true, Inputs::default()).await.unwrap();

        // The old plane put back at the address is now the stranger there.
        fake.lock().unwrap().card = fake_card(1, 2).1;
        fake.lock().unwrap().versions = original;
        let err = run_in(&cfg, show_at(&url, None, false), true, Inputs::default()).await.unwrap_err().to_string();
        assert!(err.contains(&format!("a plane other than the {evil}")), "{err}");

        // A new plane at the address, with no root yet: `init` refuses it, and `init --repin` makes its root and pins
        // it there once its ID is typed.
        let (third, card) = fake_card(7, 8);
        {
            let mut f = fake.lock().unwrap();
            f.card = card;
            f.versions = vec![];
            f.code = Some("frs_third".into());
        }
        let kit3 = dir.path().join("kit3.txt");
        let init3 = |repin: bool| RootCommand::Init {
            url: url.clone(),
            plane: Some(third.clone()),
            kit_out: kit3.clone(),
            repin,
            account_url: NO_ACCOUNT.into(),
            self_hosted: false,
        };
        let err = run_in(&cfg, init3(false), false, inputs("frs_third", None)).await.unwrap_err().to_string();
        assert!(err.contains(&format!("a plane other than the {evil}")), "{err}");
        let err = run_in(&cfg, init3(true), false, inputs("frs_third", Some(&evil))).await.unwrap_err().to_string();
        assert!(err.contains("nothing was re-pinned"), "{err}");
        assert!(!kit3.exists() && !device_path(&cfg, &third).exists());
        run_in(&cfg, init3(true), false, inputs("frs_third", Some(&third))).await.unwrap();
        let pins = read_pins(&cfg).unwrap();
        assert_eq!(pins[&third].url, url);
        assert!(pins[&evil].url.is_empty() && pins[&id].url.is_empty());

        // The plane moves to another address: shown there it keeps its pinned address, until it's re-pinned there.
        let third_root = pins[&third].root.clone();
        run_in(&cfg, show_at(&copy, None, false), true, Inputs::default()).await.unwrap();
        assert_eq!(read_pins(&cfg).unwrap()[&third].url, url);
        let err = run_in(&cfg, show_at(&copy, Some(&third_root), true), true, inputs("", Some(&evil)))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("nothing was re-pinned"), "{err}");
        run_in(&cfg, show_at(&copy, Some(&third_root), true), true, inputs("", Some(&third))).await.unwrap();
        assert_eq!(read_pins(&cfg).unwrap()[&third].url, copy);
    }
}
