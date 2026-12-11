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
pub enum KeyLogCommand {
    /// Check the key transparency log as its owner's monitor (docs/access-control.md, "The key log's monitor"): its
    /// checkpoint vouched for, cosigned by the witnesses you pin and grown from the last one this device checked; every
    /// subject's newest record logged with nothing after it and no unexplained gap; every leaf the control plane says
    /// it logged late or again; no leaf it can't explain. Run it on a schedule: on a fleet-key admin's device, or on an
    /// unattended machine that pinned the fleet key (`show --root`) with a key-log token. Writes nothing to the control
    /// plane. Exits 0 when clean, 1 on a finding, 2 when it couldn't check.
    Check {
        #[arg(long)]
        url: String,
        /// A key-log token's file, for unattended runs: any machine that pinned the fleet key may check with one.
        /// Without it, this device's admin key signs for each read, asking for its passphrase.
        #[arg(long, value_name = "FILE", alias = "admin-token-file")]
        token_file: Option<PathBuf>,
        /// A witness that must cosign. `<name>+<id>+<key>`, repeatable, pinned on the first run.
        #[arg(long = "witness", value_name = "KEY")]
        witnesses: Vec<String>,
        /// How many of the witnesses must cosign (all of them when not given).
        #[arg(long)]
        quorum: Option<usize>,
        /// Replace the pinned witnesses.
        #[arg(long)]
        rewitness: bool,
        /// Pin no witnesses, for a log that has none. Each run then says so.
        #[arg(long, conflicts_with = "witnesses")]
        no_witnesses: bool,
        /// Take a log with findings as checked. After you've looked into each; asks at the terminal.
        #[arg(long)]
        accept: bool,
        /// A saved checkpoint to start from. The first run checks the log against it.
        #[arg(long, value_name = "FILE")]
        checkpoint: Option<PathBuf>,
        /// How often you run it, in hours: the device's health warns when no clean run is twice as old.
        #[arg(long, default_value_t = 24)]
        every: u32,
    },
}

#[derive(Subcommand)]
pub enum RootCommand {
    /// For the control plane's operator: a one-time setup code for making the fleet key (30 minutes, used once), asked
    /// for with the control plane's admin token. Give it to the person who makes the fleet key.
    SetupCode {
        /// The control plane's address (https://…).
        #[arg(long)]
        url: String,
        /// The control plane's admin token file.
        #[arg(long, value_name = "FILE")]
        admin_token_file: PathBuf,
    },
    /// Make the fleet key on this device: this device becomes its first admin, and a recovery kit is written to
    /// `--kit-out`. Asks for the setup code from the control plane's operator (or reads `FLEETLAYER_SETUP_CODE`), and
    /// for a passphrase to seal this device's key with. A control plane that waits for its owner (a hosted cell) is set
    /// up first, around the same kit, as the phone app does; then your account confirms the control plane this setup
    /// code belongs to before the fleet key is made (it waits up to 3 minutes for the control plane's cell to report
    /// its ID).
    Init {
        /// The control plane's address (https://…).
        #[arg(long)]
        url: String,
        /// The control plane's ID (`fp_…`) as its page or operator gives it. Without it: for a control plane this
        /// device sets up, your account confirms the ID; for one set up already, you're asked to check the ID shown.
        #[arg(long)]
        plane: Option<String>,
        /// Another account service that gave the setup code. Use it for a staging one; the default is Fleetlayer's
        /// hosted one.
        #[arg(
            long,
            env = "FLEETLAYER_ACCOUNT_URL",
            default_value = crate::plane_account::HOSTED_ACCOUNT_URL,
            value_name = "URL",
            hide_default_value = true
        )]
        account_url: String,
        /// A self-hosted control plane that waits for its owner. No account service is behind its setup code: set it up
        /// without checking its ID anywhere else. Use it only for a control plane you run, at an address you typed
        /// yourself.
        #[arg(long)]
        self_hosted: bool,
        /// Where to write the recovery kit. Must not exist yet. Print it or move it into your own password manager,
        /// then delete the file.
        #[arg(long)]
        kit_out: PathBuf,
        /// Pin a new control plane at this address. It showed another before, which its operator replaced. Asks you to
        /// type the new control plane's ID.
        #[arg(long)]
        repin: bool,
    },
    /// Show the fleet key: its ID, version and admins, checked from version 1 against the fleet key pinned here.
    Show {
        #[arg(long)]
        url: String,
        /// The fleet key's ID (`fr_…`) as you noted it when you made the fleet key, to pin on this device instead of
        /// trusting what the control plane serves the first time.
        #[arg(long)]
        root: Option<String>,
        /// Pin a new control plane at this address. It showed another before, which its operator replaced, or this
        /// control plane moved here. Needs `--root`, and asks you to type the control plane's ID. The old control
        /// plane's pin is kept, without this address.
        #[arg(long, requires = "root")]
        repin: bool,
    },
    /// Publish this device's sealing key again (it's sent after `init` and `recover`), so envelopes can be sealed to
    /// it. Asks for the device's passphrase.
    SealKey {
        #[arg(long)]
        url: String,
    },
    /// Vouch for the control plane's key log key. This admin device signs it, and nodes then check records against
    /// that key transparency log. `init` sends it by itself; run it after `recover`, when the control plane's key log key
    /// changes, or when the admin who vouched for it leaves the fleet key's admins. It shows the key's ID, and the key an
    /// earlier binding named, and asks you to type the ID before it signs a key no binding names yet. Asks for the
    /// device's passphrase.
    #[command(args_conflicts_with_subcommands = true)]
    KeyLog {
        #[arg(long)]
        url: Option<String>,
        /// Vouch without asking, for a script: only when you know the key the control plane serves is the one you chose.
        #[arg(long)]
        yes: bool,
        #[command(subcommand)]
        action: Option<KeyLogCommand>,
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
        /// The policy's tenant ID (`fleetlayer admin tenant list`).
        #[arg(long, default_value = "default")]
        tenant: String,
        /// The newest version's hash, to sign on top of. Needed when this device didn't sign it.
        #[arg(long)]
        on: Option<String>,
        /// Write the signed version to this file (JSON) instead of sending it, for a control plane that reads its
        /// policy from a file kept in git (`--policy-file`): commit it there, and the control plane checks and takes
        /// it.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Sign over versions by people no longer admins. Those are versions since the one this device checked, and
        /// this signs without asking. For scripts only: check those versions with the other admins first.
        #[arg(long)]
        accept_removed_signers: bool,
        /// Sign without a key log check. Only for a control plane that serves none and that
        /// this device never saw serve one; it says so in the output, and holds for this run only.
        #[arg(long)]
        unlogged_root: bool,
    },
    /// `fleetlayer recover`, by the name kits saved before it print (hidden).
    #[command(hide = true)]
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

/// One control plane's pin on this device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pin {
    pub root: String,
    pub version: u64,
    /// The hash of that version, so a chain that forks before it (signed by a key removed since) is caught.
    pub hash: String,
    /// The address the pin was made at; empty once another control plane is re-pinned there.
    pub url: String,
    /// This device's admin key ID for the control plane, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// The control plane has served this device a key log: from then on `sign-policy --unlogged-root` is refused for
    /// it, even if the key log monitor's state is gone (sc-12165).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub served_key_log: bool,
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
pub(crate) fn write_pins(dir: &Path, pins: &std::collections::BTreeMap<String, Pin>) -> anyhow::Result<()> {
    let tmp = dir.join(format!(".plane-roots.json.{}.{}", std::process::id(), now()));
    create_private(&tmp, serde_json::to_string_pretty(pins)?.as_bytes())?;
    std::fs::rename(&tmp, pins_path(dir))?;
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// Check a chain against this device's pin for the control plane ([`root::check_pin`]).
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

/// The control planes this device pinned at `base` other than `id`: a card there with another ID is another control
/// control plane put in the pinned one's place, whose root no pin would check.
fn pinned_elsewhere<'a>(pins: &'a std::collections::BTreeMap<String, Pin>, base: &str, id: &str) -> Vec<&'a str> {
    let at = address_key(base);
    pins.iter().filter(|(p, pin)| p.as_str() != id && address_key(&pin.url) == at).map(|(p, _)| p.as_str()).collect()
}

/// Refuse a control plane at an address this device pinned for another, unless the person re-pins it by typing the
/// control plane's ID (as its operator gave it: neither prompt nor refusal shows the ID served). `--repin` also moves a
/// control plane's pin to a new address, the only way a pinned address changes. `Ok(true)` when the person re-pinned.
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
            "{base} now shows a control plane other than the {old} this device pinned there: the control plane may \
             have been taken over. Don't act on it; check with your fleet's other admin devices. If its operator \
             replaced the control plane, pin the new one with --repin and the new fleet key's ID (--root)"
        );
    }
    let answer = match typed {
        Some(t) => t.to_string(),
        None => ask(&format!("Type the control plane's ID, as its operator gave it, to pin it at {base}: "), false)?,
    };
    if answer.trim() != id {
        bail!("that isn't the control plane {base} shows: nothing was re-pinned");
    }
    Ok(true)
}

/// `pins` with `pin` for control plane `id`. A pin keeps the address it was made at, so a control plane shown at
/// another address (a copy of its public card and chain) can't take that address off it; a re-pin moves it to `base`,
/// taking `base` off every other control plane's pin (each keeps its fleet key, for wherever that control plane turns
/// up).
pub(crate) fn place(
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
    // Once a control plane has served a key log it stays marked, whichever command moves its pin (sc-12165).
    if let Some(old) = pins.get(id) {
        pin.served_key_log |= old.served_key_log;
    }
    pins.insert(id.to_string(), pin);
    pins
}

/// A pin for where a chain stands now.
pub(crate) fn pin_for(s: &root::State, url: &str, device: Option<String>) -> Pin {
    Pin {
        root: s.root.clone(),
        version: s.version,
        hash: s.hash.clone(),
        url: url.to_string(),
        device,
        served_key_log: false,
    }
}

pub fn device_path(dir: &Path, plane: &str) -> PathBuf {
    dir.join("devices").join(format!("{plane}.age"))
}

/// A folder only its owner can open.
pub(crate) fn private_dir(p: &Path) -> anyhow::Result<()> {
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

/// This device's keys for one control plane: the admin key that signs, and the sealing key envelopes are sealed to.
pub struct DeviceKeys {
    pub sign: Key,
    pub seal: age::pq::Identity,
}

impl DeviceKeys {
    pub(crate) fn generate() -> anyhow::Result<DeviceKeys> {
        Ok(DeviceKeys { sign: Key::generate().map_err(|e| anyhow!(e))?, seal: age::pq::Identity::generate() })
    }

    /// This admin device's binding of the key log's key `key` to fleet key `root`.
    fn key_log_binding(&self, root: &str, key: &str, at: i64) -> anyhow::Result<fleetlayer_plane::key_log::Binding> {
        let admin = Admin::new(Alg::EdDSA, &self.sign.public()).map_err(|e| anyhow!(e))?;
        let signer = Borrowed { key: &self.sign, admin };
        fleetlayer_plane::key_log::Binding::make(root, key, &signer, at).map_err(|e| anyhow!(e))
    }

    /// The sealing key's binding to the admin key for fleet key `root`, signed by it.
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

/// Proofs for reading `GET /v1/key-log/subjects` on the control plane `plane` of `root` as this device's admin key
/// (sc-12342): one fresh proof a call, good for that one request. The key is opened at the first call, asking for the
/// passphrase then, so a run that never gets that far never asks.
pub(crate) fn key_log_reader(
    dir: &Path,
    id: &str,
    root: &str,
    plane: &str,
) -> impl FnMut() -> anyhow::Result<String> + Send + use<> {
    let (path, root, plane) = (device_path(dir, id), root.to_string(), plane.to_string());
    let mut keys: Option<DeviceKeys> = None;
    move || {
        let k = match keys.take() {
            Some(k) => k,
            None => {
                let sealed = std::fs::read(&path)
                    .with_context(|| format!("this device has no key for control plane {plane}"))?;
                let passphrase = match env_passphrase() {
                    Some(p) => Secret::new(p),
                    None => Secret::new(ask("This device's passphrase: ", true)?),
                };
                open_device_key(&sealed, &passphrase)?.0
            }
        };
        let k = keys.insert(k);
        let admin = Admin::new(Alg::EdDSA, &k.sign.public()).map_err(|e| anyhow!(e))?;
        let signer = Borrowed { key: &k.sign, admin };
        let route = (fleetlayer_plane::key_log_read::METHOD, fleetlayer_plane::key_log_read::SUBJECTS);
        let p = fleetlayer_plane::key_log_read::ReadProof::make(&root, &plane, route, &signer, now())
            .map_err(|e| anyhow!(e))?;
        Ok(p.to_header())
    }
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

/// The scrypt work factor (N = 2^18) every device key is sealed at, on every machine (sc-12326): about half a second
/// on a recent Mac, under three on a Raspberry Pi 4, 256 MiB. age would otherwise time it on the sealing machine, so a
/// key sealed on a fast one could be refused by a slower one. Hosted audit agreed the number against offline guessing
/// of a stolen key file, whose real defence is the passphrase.
pub const SEAL_LOG_N: u8 = 18;

/// The least work any machine will spend opening a device key (N = 2^21, 2 GiB): enough for every key a machine sealed
/// by timing before [`SEAL_LOG_N`], and no more than a 4 GB Pi can allocate. A machine whose own measure allows more
/// (age's: a second here, times 16) takes that instead.
pub const OPEN_LOG_N: u8 = 21;

/// Seal a device's keys with a passphrase: the admin key's seed (base64url) and the sealing key, a line each.
pub fn seal_device_key(keys: &DeviceKeys, passphrase: &str) -> anyhow::Result<Vec<u8>> {
    use age::secrecy::ExposeSecret;
    let mut r = age::scrypt::Recipient::new(age::secrecy::SecretString::from(passphrase.to_string()));
    r.set_work_factor(SEAL_LOG_N);
    let seed = zeroize::Zeroizing::new(keys.sign.seed());
    let seed_b64 = zeroize::Zeroizing::new(base64::Engine::encode(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
        seed.as_slice(),
    ));
    let text = zeroize::Zeroizing::new(format!("{}\n{}\n", seed_b64.as_str(), keys.seal.to_string().expose_secret()));
    age::encrypt(&r, text.as_bytes()).map_err(|e| anyhow!("sealing the device key: {e}"))
}

/// The plain bytes of a sealed device key, spending up to the larger of [`OPEN_LOG_N`] and age's own measure of this
/// machine. A key sealed with more work than that is refused as such, never as a wrong passphrase.
fn open_sealed(sealed: &[u8], passphrase: &str) -> anyhow::Result<Vec<u8>> {
    let identity = |max: Option<u8>| {
        let mut i = age::scrypt::Identity::new(age::secrecy::SecretString::from(passphrase.to_string()));
        if let Some(max) = max {
            i.set_max_work_factor(max);
        }
        i
    };
    let explain = |e: age::DecryptError, ceiling: u8| match e {
        age::DecryptError::ExcessiveWork { required, .. } => anyhow!(
            "this device's key was sealed with more work (2^{required}) than this machine will spend opening it \
             (2^{ceiling}): open it on the machine that sealed it, or a faster one"
        ),
        _ => anyhow!("that passphrase doesn't open this device's key"),
    };
    match age::decrypt(&identity(None), sealed) {
        Ok(plain) => Ok(plain),
        Err(age::DecryptError::ExcessiveWork { required, target }) => {
            let ceiling = OPEN_LOG_N.max(target.saturating_add(4));
            if required > ceiling {
                return Err(explain(age::DecryptError::ExcessiveWork { required, target }, ceiling));
            }
            age::decrypt(&identity(Some(ceiling)), sealed).map_err(|e| explain(e, ceiling))
        }
        Err(e) => Err(explain(e, OPEN_LOG_N)),
    }
}

/// Open a device's sealed keys. A file from before sealing keys (the admin key's 32-byte seed alone) opens with a new
/// sealing key and `true`, for the caller to write back.
pub fn open_device_key(sealed: &[u8], passphrase: &str) -> anyhow::Result<(DeviceKeys, bool)> {
    use std::str::FromStr;
    let plain = zeroize::Zeroizing::new(open_sealed(sealed, passphrase)?);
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

/// Publish this device's sealing key binding, and with `vouch` its binding of the key log's key. Neither is fatal:
/// `seal-key` and `key-log` send them again.
///
/// Only `init` vouches by itself: a new fleet key has no earlier binding the control plane could hide, so trusting the
/// key it serves is trust on first use. After `recover` the fleet existed before, and a control plane that swapped its
/// log key and stopped serving the old bindings would get this device to vouch for a key nobody chose: catching that is
/// what the binding is for. So `recover` leaves it to the person, with `key-log`.
async fn publish_binding(client: &reqwest::Client, base: &str, root: &str, keys: &DeviceKeys, vouch: bool) {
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
    if !vouch {
        return;
    }
    if let Err(e) = bind_key_log(client, base, root, keys, None).await {
        eprintln!(
            "fleetlayer: the plane's key log key wasn't vouched for ({e}): run `fleetlayer plane root key-log --url {base}`"
        );
    }
}

/// The key log key the plane serves, and the key the newest binding for `root` names (any signer's: it shows what was
/// vouched for before, not whether that still counts).
async fn served_key_log(client: &reqwest::Client, base: &str, root: &str) -> anyhow::Result<(String, Option<String>)> {
    let url = format!("{base}/.well-known/fleetlayer-key-log");
    let (status, served) = get(client, &url).await?;
    if status != 200 {
        bail!("{url}: {status} {served}");
    }
    let key = served["key"].as_str().ok_or_else(|| anyhow!("{url}: no key in {served}"))?.to_string();
    let earlier = served["bindings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|b| b["root"].as_str() == Some(root))
        .max_by_key(|b| b["at"].as_i64().unwrap_or(i64::MIN))
        .and_then(|b| b["key"].as_str().map(str::to_string));
    Ok((key, earlier))
}

/// A key log key's short ID, as the phone shows it: its key hash (`<name>+<hash>+<key>`), or the whole key.
fn key_log_id(key: &str) -> String {
    key.split('+').nth(1).filter(|h| !h.is_empty()).unwrap_or(key).to_string()
}

/// Vouch for the key log key the plane serves, as this admin device. Answers the key. With `expect`, refuses when the
/// plane serves another key by now: nothing is signed that the person wasn't shown.
async fn bind_key_log(
    client: &reqwest::Client,
    base: &str,
    root: &str,
    keys: &DeviceKeys,
    expect: Option<&str>,
) -> anyhow::Result<String> {
    let (key, _) = served_key_log(client, base, root).await?;
    if expect.is_some_and(|e| e != key) {
        bail!("your control plane's key log key changed while you looked: run this again");
    }
    let b = keys.key_log_binding(root, &key, now())?;
    match post(client, &format!("{base}/v1/key-log/bindings"), None, None, serde_json::to_string(&b)?).await {
        Sent::Taken(_) => Ok(key),
        Sent::Refused(e) | Sent::Unknown(e) => Err(e),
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

/// `FLEETLAYER_DEVICE_PASSPHRASE`, for tests and scripted test fleets only: honoured only beside
/// `FLEETLAYER_TEST_INSECURE_PASSPHRASE=1`, and with a warning each time. Every program the shell starts can read it, an
/// agent running as the person included, so it must never be set where agents run; the marker keeps it from being
/// left set by accident.
pub(crate) fn env_passphrase() -> Option<String> {
    let (p, warning) = passphrase_from(
        std::env::var("FLEETLAYER_DEVICE_PASSPHRASE").ok(),
        std::env::var("FLEETLAYER_TEST_INSECURE_PASSPHRASE").ok().as_deref(),
    );
    if let Some(w) = warning {
        eprintln!("{w}");
    }
    p
}

fn passphrase_from(var: Option<String>, marker: Option<&str>) -> (Option<String>, Option<&'static str>) {
    match (var, marker) {
        (None, _) => (None, None),
        (Some(p), Some("1")) => (
            Some(p),
            Some(
                "Using the device passphrase from FLEETLAYER_DEVICE_PASSPHRASE: for tests only. Never set it where agents run.",
            ),
        ),
        (Some(_), _) => (
            None,
            Some(
                "Ignoring FLEETLAYER_DEVICE_PASSPHRASE: it's honoured only in tests, beside FLEETLAYER_TEST_INSECURE_PASSPHRASE=1. \
                 Unset it: any program you run can read it.",
            ),
        ),
    }
}

/// The passphrase for a new device key: [`env_passphrase`] in tests, else asked twice.
pub(crate) fn new_passphrase(given: Option<&str>) -> anyhow::Result<Secret> {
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
    /// The control plane ID typed to confirm a re-pin.
    repin: Option<String>,
    /// The key log key's ID typed to confirm vouching for a key no binding names (`key-log`).
    key_log_id: Option<String>,
    /// How long to wait for the account service to confirm a control plane just set up (`plane_account::WAIT` when
    /// unset).
    account_wait: Option<std::time::Duration>,
    /// The command line's state folder, where the key log monitor keeps its files (`up::state_dir` when unset: tests
    /// leave it unset and get one inside their config folder).
    state: Option<PathBuf>,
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

/// How a POST went: taken, refused (a 4xx: the control plane read it and said no), or unknown (no answer, a 5xx, a
/// broken reply), when the version may have been stored all the same.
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
        return Sent::Refused(anyhow!("{url}: {} {}", status.as_u16(), crate::plane_policy::shown(&text)));
    }
    if !status.is_success() {
        return Sent::Unknown(anyhow!("{url}: {} {}", status.as_u16(), crate::plane_policy::shown(&text)));
    }
    Sent::Taken(serde_json::from_str(&text).unwrap_or(Value::Null))
}

/// Send a version (version 1 with its kit proof, `fleetlayer_plane::kit`); when the answer is unknown, look whether the
/// control plane stored it after all. `Ok(true)` taken, `Ok(false)` refused, `Err` still unknown.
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
    if let Ok(Some((versions, _, _))) = fetch_chain(client, base).await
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

/// The control plane's signed card, checked.
async fn plane_card(client: &reqwest::Client, base: &str) -> anyhow::Result<fleetlayer_plane::Card> {
    let (status, v) = get(client, &format!("{base}/.well-known/fleetlayer-plane")).await?;
    if status != 200 {
        bail!("{base} has no control plane card ({status}): its control plane signer isn't set up yet");
    }
    let signed: fleetlayer_plane::Signed =
        serde_json::from_value(v["card"].clone()).context("the control plane's card")?;
    fleetlayer_plane::check_card(&signed, now()).map_err(|e| anyhow!("the control plane's card: {e}"))
}

/// The served chain, checked from version 1, and the kit proof served with it; none before a fleet key is made.
pub(crate) async fn fetch_chain(client: &reqwest::Client, base: &str) -> anyhow::Result<Option<Served>> {
    let (status, v) = get(client, &format!("{base}/.well-known/fleetlayer-plane-root")).await?;
    if status == 404 {
        return Ok(None);
    }
    if status != 200 {
        bail!("{base}: {status} {}", crate::plane_policy::shown(&v.to_string()));
    }
    let versions: Vec<Version> = serde_json::from_value(v["versions"].clone()).context("the fleet key")?;
    let state = root::replay(&versions, None, now()).map_err(|e| anyhow!("the fleet key doesn't check out: {e}"))?;
    let proof = match v.get("kit_proof") {
        None | Some(Value::Null) => None,
        Some(p) => Some(serde_json::from_value(p.clone()).context("the kit proof served with the fleet key")?),
    };
    Ok(Some((versions, state, proof)))
}

/// A control plane's served chain, where it leaves the fleet key, and the kit proof served with it.
type Served = (Vec<Version>, root::State, Option<fleetlayer_plane::kit::Proof>);

/// The served chain, checked from version 1 and against the control plane's card: the fleet key must name the control
/// control plane whose card this address serves, so a fleet key naming another control plane can't dodge that control
/// control plane's pin, and the card must show the control plane this device pinned at the address (or one the person
/// re-pins: `check_address`). On a control plane its owner's app set up (the card says `recovery: "kit"`), version 1
/// must come with a kit proof that checks against the card (sc-10810).
pub(crate) async fn fetch_for(
    client: &reqwest::Client,
    base: &str,
    pins: &std::collections::BTreeMap<String, Pin>,
    given: Option<&str>,
    repin: bool,
    typed: Option<&str>,
) -> anyhow::Result<(String, Vec<Version>, root::State, bool)> {
    let card = plane_card(client, base).await?;
    let id = card.id.clone();
    let (versions, s, proof) =
        fetch_chain(client, base).await?.ok_or_else(|| anyhow!("{base} has no fleet key yet"))?;
    // Neither refusal names the card's plane: a re-pin asks for its ID as the operator gave it.
    if s.plane != id {
        bail!(
            "{base} serves a fleet key for control plane {}, not the control plane its card shows: don't act on it",
            s.plane
        );
    }
    if let Some(g) = given
        && g != s.root
    {
        bail!("this control plane serves fleet key {}, not the {g} you gave: don't act on it", s.root);
    }
    fleetlayer_plane::kit::check_served(&card, &versions, proof.as_ref())
        .map_err(|e| anyhow!("{base}: {e}: don't act on it"))?;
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
    println!("Control plane: {}\nFleet key:     {}\nVersion:       {}", s.plane, s.root, s.version);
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

/// Whether `command` may unlock this device's key with the test-only passphrase from the environment. Signing the
/// access policy never does: it widens what agents may do as much as adding a device that decides, so it asks at the
/// terminal. `init` and `recover` make new keys, and `seal-key` only publishes one.
fn env_passphrase_unlocks(command: &RootCommand) -> bool {
    !matches!(command, RootCommand::SignPolicy { .. })
}

pub async fn run(command: RootCommand, json_out: bool) -> anyhow::Result<()> {
    let inputs = Inputs {
        passphrase: env_passphrase().filter(|_| env_passphrase_unlocks(&command)),
        setup_code: std::env::var("FLEETLAYER_SETUP_CODE").ok(),
        repin: None,
        key_log_id: None,
        account_wait: None,
        state: Some(crate::up::state_dir()),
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
                        None => {
                            Secret::new(ask("The setup code from your control plane's account page (frs_…): ", true)?)
                        }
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
                    "this device pinned control plane {id}'s fleet key {} (version {}): don't make another. If the \
                     control plane says it has no fleet key, its control plane may have been taken over; check with \
                     your fleet's other admin devices",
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
                Some(p) if p != id => bail!("{base} is control plane {id}, not {p}: don't make a fleet key there"),
                Some(_) => {}
                // sc-10896: the page can't show the ID of a plane set up just now, so the account checks it instead
                None if set_up_here && self_hosted => {
                    let code = match (&early_code, &inputs.setup_code) {
                        (Some(c), _) => c.clone(),
                        (None, Some(c)) => Secret::new(c.clone()),
                        (None, None) => {
                            Secret::new(ask("The setup code from your control plane's operator (frs_…): ", true)?)
                        }
                    };
                    crate::plane_account::check_code(code.as_str(), self_hosted)?;
                    early_code = Some(code);
                    if !json_out {
                        println!("{base} is control plane {id} (self-hosted: not checked with an account service).");
                    }
                }
                None if set_up_here => {
                    let code = match (&early_code, &inputs.setup_code) {
                        (Some(c), _) => c.clone(),
                        (None, Some(c)) => Secret::new(c.clone()),
                        (None, None) => {
                            Secret::new(ask("The setup code from your control plane's account page (frs_…): ", true)?)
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
                        println!(
                            "{base} is control plane {id}. Checking with your account ({account}) that it's yours…"
                        );
                    }
                    let wait = inputs.account_wait.unwrap_or(crate::plane_account::WAIT);
                    crate::plane_account::confirm(&client, &account, code.as_str(), &id, wait).await?;
                    early_code = Some(code);
                }
                None => {
                    let answer = ask(
                        &format!(
                            "{base} is control plane {id}. Is that the ID your control plane's page shows? [y/N] "
                        ),
                        false,
                    )?;
                    if !answer.eq_ignore_ascii_case("y") && !answer.eq_ignore_ascii_case("yes") {
                        bail!("stopped: nothing was made");
                    }
                }
            }
            if let Some((_, s, _)) = fetch_chain(&client, &base).await? {
                bail!(
                    "control plane {id} has a fleet key already ({}), made by someone else's device or an earlier run",
                    s.root
                );
            }
            if device_path(&dir, &id).exists() {
                bail!(
                    "{} exists: this device has a key for control plane {id} already",
                    device_path(&dir, &id).display()
                );
            }
            let code = match (early_code, &inputs.setup_code) {
                (Some(c), _) => c,
                (None, Some(c)) => Secret::new(c.clone()),
                (None, None) => Secret::new(ask("The setup code from your control plane's operator (frs_…): ", true)?),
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
                    bail!("the control plane didn't take the fleet key; nothing was kept");
                }
                Err(e) => {
                    return Err(e.context(format!(
                        "the control plane's answer was lost, so the fleet key may or may not have been made. The kit \
                         ({}) and this device's key are kept: run `fleetlayer plane root show --url {base}` and look \
                         for root {root_id}",
                        kit_out.display()
                    )));
                }
            }
            crate::plane_init::forget_seed(&dir, &base);
            let s = root::check(None, &v1, now()).map_err(|e| anyhow!(e))?;
            let pin = pin_for(&s, &base, Some(admin.kid.clone()));
            publish_binding(&client, &base, &s.root, &keys, true).await;
            write_pins(&dir, &place(read_pins(&dir)?, &base, &id, pin.clone(), repinned))?;
            print_state(&s, Some(&pin), json_out);
            if !json_out {
                println!(
                    "\nNote the fleet key's ID, {}: give it to your other devices and nodes (`show --root`) rather \
                     than letting them trust what the control plane serves the first time.\nThe recovery kit is in {}. \
                     Print it or move it into your own password manager, then delete the file. Nobody can recover this \
                     control plane without it or one of its admin devices.",
                    s.root,
                    kit_out.display()
                );
            }
        }
        RootCommand::Show { url, root: given, repin } => {
            let base = base_url(&url)?;
            if repin && given.is_none() {
                bail!(
                    "--repin needs --root fr_…, the new fleet key's ID as you noted it, so the re-pin vouches for the \
                        fleet key too"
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
                .with_context(|| format!("this device has no key for control plane {id}"))?;
            let passphrase = match &inputs.passphrase {
                Some(p) => Secret::new(p.clone()),
                None => Secret::new(ask("This device's passphrase: ", true)?),
            };
            let (keys, upgraded) = open_device_key(&sealed, &passphrase)?;
            let b = keys.binding(&s.root, now())?;
            if !s.admins.contains(&b.signer) {
                bail!("this device ({}) isn't one of the fleet key's admins any more", b.signer.kid);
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
        RootCommand::KeyLog {
            action:
                Some(KeyLogCommand::Check {
                    url,
                    token_file,
                    witnesses,
                    quorum,
                    rewitness,
                    no_witnesses,
                    accept,
                    checkpoint,
                    every,
                }),
            ..
        } => {
            let ask = crate::key_log_check::Ask {
                url,
                token_file,
                witnesses,
                quorum,
                rewitness,
                no_witnesses,
                accept,
                checkpoint,
                every: i64::from(every) * 3600,
            };
            let o = crate::key_log_check::check(&dir, &crate::up::state_dir(), &ask, now()).await?;
            std::process::exit(crate::key_log_check::show(&o, json_out));
        }
        RootCommand::KeyLog { url, yes, action: None } => {
            let url = url.ok_or_else(|| anyhow!("--url is needed"))?;
            let base = base_url(&url)?;
            let pins = read_pins(&dir)?;
            let (id, versions, s, _) = fetch_for(&client, &base, &pins, None, false, None).await?;
            check_pin(pins.get(&id), &versions, &s)?;
            let sealed = std::fs::read(device_path(&dir, &id))
                .with_context(|| format!("this device has no key for control plane {id}"))?;
            let passphrase = match &inputs.passphrase {
                Some(p) => Secret::new(p.clone()),
                None => Secret::new(ask("This device's passphrase: ", true)?),
            };
            let (keys, _) = open_device_key(&sealed, &passphrase)?;
            let admin = Admin::new(Alg::EdDSA, &keys.sign.public()).map_err(|e| anyhow!(e))?;
            if !s.admins.contains(&admin) {
                bail!("this device ({}) isn't one of the fleet key's admins any more", admin.kid);
            }
            let (served, earlier) = served_key_log(&client, &base, &s.root).await?;
            println!("Your control plane's key log key is {}.", key_log_id(&served));
            match &earlier {
                Some(old) if *old == served => println!("An earlier binding names the same key."),
                Some(old) => println!(
                    "It replaced {}. Vouch only if you or whoever runs your control plane changed it.",
                    key_log_id(old)
                ),
                None => println!("No binding names a key log key for this fleet key yet."),
            }
            if earlier.as_ref() != Some(&served) && !yes {
                let typed = match &inputs.key_log_id {
                    Some(t) => t.clone(),
                    None => ask(&format!("Type {} to vouch for the key log's key: ", key_log_id(&served)), false)?,
                };
                if typed.trim() != key_log_id(&served) {
                    bail!("nothing was vouched for: that isn't the key's ID");
                }
            }
            let key = bind_key_log(&client, &base, &s.root, &keys, Some(&served)).await?;
            println!("Vouched for the control plane's key log key ({}).", key_log_id(&key));
        }
        RootCommand::SignPolicy { url, policy, tenant, on, out, accept_removed_signers, unlogged_root } => {
            use crate::plane_policy::{Kept, Pending, PlaneHead, base, keep, kept};
            let base_url = base_url(&url)?;
            let pins = read_pins(&dir)?;
            let (id, versions, s, _) = fetch_for(&client, &base_url, &pins, None, false, None).await?;
            check_pin(pins.get(&id), &versions, &s)?;
            // The root the plane served is the key log's newest (sc-11099): otherwise a plane could keep this device on
            // an older root, in which an admin since removed still is one.
            let served_before = pins.get(&id).is_some_and(|p| p.served_key_log);
            let (logged, served) = crate::key_log_check::check_root(
                &client,
                &base_url,
                &inputs.state.clone().unwrap_or_else(|| dir.join("state")),
                &s,
                (unlogged_root, served_before),
                now(),
            )
            .await?;
            for n in &logged {
                eprintln!("{n}");
            }
            // The pin moves on with the root, so a plane can't later show this device an older root (one in which an
            // admin since removed was still one) to vouch for a version that admin signed. It marks that the plane
            // served a key log (`place` keeps an earlier mark).
            let mut pin = pin_for(&s, &base_url, pins.get(&id).and_then(|p| p.device.clone()));
            pin.served_key_log = served;
            write_pins(&dir, &place(pins.clone(), &base_url, &id, pin, false))?;
            if !json_out {
                eprintln!("Checked against version {} of fleet key {}.", s.version, s.root);
            }
            let text = std::fs::read_to_string(&policy).with_context(|| policy.display().to_string())?;
            rules_in(&policy)?;
            let mut head_url = reqwest::Url::parse(&format!("{base_url}/v1/policy/head"))?;
            head_url.query_pairs_mut().append_pair("tenant", &tenant);
            let head_url = head_url.to_string();
            let (status, head) = get(&client, &head_url).await?;
            if status != 200 {
                bail!("{head_url}: {status} {}", crate::plane_policy::shown(&head.to_string()));
            }
            let plane = PlaneHead {
                version: head["version"].as_u64().ok_or_else(|| anyhow!("{head_url}: no version in its answer"))?,
                hash: head["hash"].as_str().map(str::to_string),
            };
            let mut plane_at = head["at"].as_i64().unwrap_or(0);
            if plane_at > now() + fleetlayer_plane::policy::SKEW_S {
                bail!(
                    "the control plane says its newest version was signed in the future ({plane_at}): not signing on \
                        top of it"
                );
            }
            let mine = kept(&dir, &s.root, &tenant)?;
            let sealed = std::fs::read(device_path(&dir, &id))
                .with_context(|| format!("this device has no key for control plane {id}"))?;
            let passphrase = match &inputs.passphrase {
                Some(p) => Secret::new(p.clone()),
                None => Secret::new(ask("This device's passphrase: ", true)?),
            };
            let (keys, _) = open_device_key(&sealed, &passphrase)?;
            let admin = Admin::new(Alg::EdDSA, &keys.sign.public()).map_err(|e| anyhow!(e))?;
            if !s.admins.contains(&admin) {
                bail!("this device ({}) isn't one of the fleet key's admins any more", admin.kid);
            }
            let signer = Borrowed { key: &keys.sign, admin };
            // A head this device didn't sign: replay every version since the one it checked and show who signed each,
            // before anything is asked of the person (`--on`, or signing on top of a removed admin's version).
            let at_plane = |v: u64, h: &str| v == plane.version && Some(h) == plane.hash.as_deref();
            let checked = mine.as_ref().is_some_and(|k| {
                at_plane(k.version, &k.hash) || k.pending.as_ref().is_some_and(|p| at_plane(p.version, &p.hash))
            });
            let mut removed = false;
            if plane.version > 0 && !checked {
                let after = mine.as_ref().map_or(0, |k| k.version.saturating_sub(1));
                let proof = || {
                    fleetlayer_plane::policy_read::ReadProof::make(&s.root, &tenant, &signer, now())
                        .map_err(|e| anyhow!(e))
                };
                let fetched = crate::plane_policy::fetch(&client, &base_url, &tenant, after, proof).await?;
                let roots =
                    fleetlayer_plane::chain::root_states(&versions, Some(&s.root), now()).map_err(|e| anyhow!(e))?;
                let rows = crate::plane_policy::review(&tenant, mine.as_ref(), &plane, &fetched, &roots, now())?;
                let (shown, any_removed) = crate::plane_policy::describe(&tenant, &rows, &signer.admin.kid);
                eprint!("{shown}");
                removed = any_removed;
                // The newest version's own time, as signed, rather than the one the plane's head names.
                if let Some(last) = fetched.last() {
                    plane_at = last.at;
                }
            }
            let (version, prev) = base(&tenant, mine.as_ref(), &plane, on.as_deref())?;
            if removed && !accept_removed_signers {
                let answer = ask("Sign on top of these versions? [y/N] ", false)?;
                if !answer.trim().eq_ignore_ascii_case("y") {
                    bail!("not signed: check those versions with the other admins first");
                }
            }
            if plane.version > 0 && !checked {
                let hash = plane.hash.clone().unwrap_or_default();
                keep(
                    &dir,
                    Kept { root: s.root.clone(), tenant: tenant.clone(), version: plane.version, hash, pending: None },
                )?;
            }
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
                    println!(
                        "{}",
                        serde_json::json!({"tenant": tenant, "version": version, "hash": signed.hash(), "out": out})
                    );
                } else {
                    println!(
                        "Signed {} as version {version} of tenant {tenant}'s access policy ({}) into {}. Put that file \
                         where the control plane reads its policy file; it decides once the control plane takes it.",
                        policy.display(),
                        signed.hash(),
                        out.display()
                    );
                }
                return Ok(());
            }
            match post(&client, &format!("{base_url}/v1/policy"), None, None, serde_json::to_string(&signed)?).await {
                Sent::Taken(_) => {
                    keep(
                        &dir,
                        Kept {
                            root: s.root.clone(),
                            tenant: tenant.clone(),
                            version,
                            hash: signed.hash(),
                            pending: None,
                        },
                    )?;
                    if json_out {
                        println!(
                            "{}",
                            serde_json::json!({"tenant": tenant, "version": version, "hash": signed.hash()})
                        );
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
                bail!("that recovery code isn't this control plane's current one (it may have been used already)");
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
                    bail!("the control plane didn't take the recovery; your old kit still works");
                }
                Err(e) => {
                    return Err(e.context(format!(
                        "the control plane's answer was lost, so the recovery may or may not have been taken. Keep \
                         both kits: the new one ({}) works if it was, and this device's new key is in {}. Run \
                         `fleetlayer plane root show --url {base}`: version {} means it was taken",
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
            publish_binding(&client, &base, &s2.root, &keys, false).await;
            write_pins(&dir, &place(read_pins(&dir)?, &base, &id, pin.clone(), false))?;
            print_state(&s2, Some(&pin), json_out);
            if !json_out {
                println!(
                    "\nThis device is now the control plane's only admin, and the old kit no longer works. The new kit \
                     is in {}: print it or move it into your password manager, then delete the file.\nThis device \
                     hasn't vouched for the control plane's key log key yet: `fleetlayer plane root key-log --url \
                     {base}` shows the key and asks you to confirm it.",
                    kit_out.display()
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "plane_root_tests.rs"]
mod tests;
