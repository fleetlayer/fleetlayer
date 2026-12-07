//! `fleetlayer plane chain`: device chains from the command line (`docs/device-chains.md`). This device's root admin key
//! (made by `fleetlayer plane root init`, sealed with its passphrase) starts its own chain, shows chains and revokes
//! devices. Every chain it reads is checked here, from its first link, against the plane root pinned on this device, and
//! pinned itself (`device-chains.json`), so a plane that rolls a chain back or forks it is caught. Reading a chain needs
//! a token: this device gets one by signing in with its chain key, kept only for the command.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, anyhow, bail};
use clap::Subcommand;
use fleetlayer_plane::chain::{self, By, Device, Draft, Kind, Link, Op, Owner};
use fleetlayer_plane::root::{self, Admin, Alg, Version};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::plane_root::{
    DeviceKeys, Secret, Sent, ask, client, config_dir, create_private, device_path, fetch_for, now, open_device_key,
    post, read_pins,
};

#[derive(Subcommand)]
pub enum ChainCommand {
    /// Start your own device chain with this device's root admin key, which becomes its first device (a command
    /// line). Without `--person`, you're new on the plane: give `--handle`, and the plane makes you (an admin, since
    /// your key is a root admin's).
    Start {
        /// The control plane's address (https://…).
        #[arg(long)]
        url: String,
        /// Your person ID (`p_…`) when the plane has you already.
        #[arg(long)]
        person: Option<String>,
        /// Your handle, when the plane doesn't have you yet.
        #[arg(long, conflicts_with = "person")]
        handle: Option<String>,
        /// Your display name, when the plane doesn't have you yet.
        #[arg(long, requires = "handle")]
        name: Option<String>,
        /// What this device calls itself on the chain.
        #[arg(long, default_value = "command line")]
        label: String,
    },
    /// Show a chain, checked from its first link: your own, a person's (`--person`) or the plane's (`--plane`), with
    /// its devices and nodes and which of them an admin added.
    Show {
        #[arg(long)]
        url: String,
        #[arg(long)]
        person: Option<String>,
        #[arg(long, conflicts_with = "person")]
        plane: bool,
    },
    /// Revoke a device from your own chain by its key ID, signing with this device's key. Its sign-ins end at once,
    /// and its key never comes back.
    Revoke {
        #[arg(long)]
        url: String,
        /// The device's key ID, as `show` lists it.
        kid: String,
        /// Revoke this device's own key: it can't sign anything on the chain afterwards, and if it was the chain's
        /// last device, only a root admin can start the chain again.
        #[arg(long = "self")]
        own: bool,
    },
}

/// What this device keeps about device chains, per plane: its own chain, and the latest link it has seen of each chain.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChainPins {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mine: Option<String>,
    /// The person this device started its chain as: what it checks its own chain's owner against, never the plane's
    /// word.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
    #[serde(default)]
    pub seen: BTreeMap<String, Seen>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    pub seq: u64,
    pub hash: String,
}

fn pins_path(dir: &Path) -> std::path::PathBuf {
    dir.join("device-chains.json")
}

fn read_chain_pins(dir: &Path) -> anyhow::Result<BTreeMap<String, ChainPins>> {
    match std::fs::read_to_string(pins_path(dir)) {
        Ok(s) => serde_json::from_str(&s).with_context(|| pins_path(dir).display().to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(e.into()),
    }
}

fn write_chain_pins(dir: &Path, pins: &BTreeMap<String, ChainPins>) -> anyhow::Result<()> {
    let tmp = dir.join(format!(".device-chains.json.{}.{}", std::process::id(), now()));
    create_private(&tmp, serde_json::to_string_pretty(pins)?.as_bytes())?;
    std::fs::rename(&tmp, pins_path(dir))?;
    Ok(())
}

/// The person ID a root admin new on the plane takes: its key's ID, so it's the same however often the command runs.
pub fn person_for(admin: &Admin) -> String {
    format!("p_{}", admin.kid)
}

/// The first link of a root admin's own chain: its own key as a command-line device, signed by itself.
pub fn first_link(s: &root::State, keys: &DeviceKeys, person: &str, label: &str, at: i64) -> anyhow::Result<Link> {
    let admin = admin_of(keys)?;
    let d = Draft {
        plane: s.plane.clone(),
        root: s.root.clone(),
        owner: Owner::Person { id: person.into() },
        chain: None,
        seq: 1,
        prev: None,
        at,
        op: Op::Add { device: Device { key: admin.clone(), kind: Kind::Cli, label: label.into(), login: None } },
        by: By::Admin { kid: admin.kid, root_version: s.version },
    };
    let sig = keys.sign.sign_raw(&d.bytes());
    Ok(d.signed(&sig, None))
}

/// A link revoking `kid` from the chain at `before`, signed by this device.
pub fn revoke_link(before: &chain::State, keys: &DeviceKeys, kid: &str, at: i64) -> anyhow::Result<Link> {
    let me = admin_of(keys)?.kid;
    if before.device(&me).is_none() {
        bail!("this device ({me}) isn't on that chain");
    }
    if before.device(kid).is_none() {
        bail!("{kid} isn't a device on that chain");
    }
    let d = Draft {
        plane: before.plane.clone(),
        root: before.root.clone(),
        owner: before.owner.clone(),
        chain: Some(before.chain.clone()),
        seq: before.seq + 1,
        prev: Some(before.hash.clone()),
        at,
        op: Op::Revoke { kid: kid.into() },
        by: By::Device { kid: me },
    };
    let sig = keys.sign.sign_raw(&d.bytes());
    Ok(d.signed(&sig, None))
}

/// Check a served chain: from its first link, against the root's versions, as `owner`'s, and against this device's
/// pin for it, which moves forward.
pub fn checked(
    links: &[Link],
    roots: &[root::State],
    owner: &Owner,
    pins: &mut ChainPins,
    at: i64,
) -> anyhow::Result<chain::State> {
    let s = chain::replay_for(links, roots, owner, None, at).map_err(|e| anyhow!("that chain doesn't check out: {e}"))?;
    if let Some(seen) = pins.seen.get(&s.chain) {
        chain::check_pin((&s.chain, seen.seq, &seen.hash), links, &s)
            .map_err(|e| anyhow!("the plane changed a chain this device saw before: {e}. Don't act on it"))?;
    }
    pins.seen.insert(s.chain.clone(), Seen { seq: s.seq, hash: s.hash.clone() });
    Ok(s)
}

fn admin_of(keys: &DeviceKeys) -> anyhow::Result<Admin> {
    Admin::new(Alg::EdDSA, &keys.sign.public()).map_err(|e| anyhow!(e))
}

/// The root, checked against this device's pin, and this device's keys for it.
struct Plane {
    base: String,
    plane: String,
    versions: Vec<Version>,
    root: root::State,
    keys: DeviceKeys,
}

async fn context(dir: &Path, client: &reqwest::Client, url: &str, passphrase: Option<&str>) -> anyhow::Result<Plane> {
    let base = crate::plane_root::base_url(url)?;
    let pins = read_pins(dir)?;
    let (plane, versions, root, _) = fetch_for(client, &base, &pins, None, false, None).await?;
    crate::plane_root::check_pin(pins.get(&plane), &versions, &root)?;
    let sealed =
        std::fs::read(device_path(dir, &plane)).with_context(|| format!("this device has no key for plane {plane}"))?;
    let passphrase = match passphrase {
        Some(p) => Secret::new(p.to_string()),
        None => Secret::new(ask("This device's passphrase: ", true)?),
    };
    let (keys, _) = open_device_key(&sealed, &passphrase)?;
    Ok(Plane { base, plane, versions, root, keys })
}

impl Plane {
    fn roots(&self) -> anyhow::Result<Vec<root::State>> {
        chain::root_states(&self.versions, Some(&self.root.root), now()).map_err(|e| anyhow!(e))
    }
}

/// Sign in with this device's key on `chain_id`: a device token for the command, and the person it's for.
async fn sign_in(client: &reqwest::Client, c: &Plane, chain_id: &str, label: &str) -> anyhow::Result<(String, String)> {
    let kid = admin_of(&c.keys)?.kid;
    let asked = json!({"chain": chain_id, "kid": kid}).to_string();
    let ch = match post(client, &format!("{}/v1/chains/challenge", c.base), None, None, asked).await {
        Sent::Taken(v) => v,
        Sent::Refused(e) | Sent::Unknown(e) => return Err(e.context("signing in with this device's chain key")),
    };
    let challenge = ch["challenge"].as_str().ok_or_else(|| anyhow!("the plane sent no challenge"))?;
    let sig = c.keys.sign.sign_raw(&chain::login_bytes(&c.plane, &c.root.root, chain_id, &kid, challenge, label));
    let body = json!({"chain": chain_id, "kid": kid, "challenge": challenge, "label": label, "sig": b64(&sig)});
    let v = match post(client, &format!("{}/v1/chains/verify", c.base), None, None, body.to_string()).await {
        Sent::Taken(v) => v,
        Sent::Refused(e) | Sent::Unknown(e) => return Err(e.context("signing in with this device's chain key")),
    };
    let token = v["token"].as_str().ok_or_else(|| anyhow!("the plane sent no token"))?.to_string();
    let person = v["person"].as_str().unwrap_or_default().to_string();
    Ok((token, person))
}

fn b64(b: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

async fn fetch_links(client: &reqwest::Client, base: &str, token: &str, query: &str) -> anyhow::Result<Vec<Link>> {
    let url = format!("{base}/v1/chains{query}");
    let r = client.get(&url).bearer_auth(token).send().await.with_context(|| url.clone())?;
    let status = r.status();
    let v: Value = r.json().await.with_context(|| url.clone())?;
    if !status.is_success() {
        bail!("{url}: {} {v}", status.as_u16());
    }
    serde_json::from_value(v["links"].clone()).context("the chain's links")
}

pub async fn run(command: ChainCommand, json_out: bool) -> anyhow::Result<()> {
    let passphrase = std::env::var("FLEETLAYER_DEVICE_PASSPHRASE").ok();
    run_in(&config_dir(), command, json_out, passphrase.as_deref()).await
}

pub(crate) async fn run_in(dir: &Path, command: ChainCommand, json_out: bool, passphrase: Option<&str>) -> anyhow::Result<()> {
    let client = client()?;
    let mut all = read_chain_pins(dir)?;
    match command {
        ChainCommand::Start { url, person, handle, name, label } => {
            let c = context(dir, &client, &url, passphrase).await?;
            let admin = admin_of(&c.keys)?;
            if !c.root.admins.contains(&admin) {
                bail!("this device ({}) isn't one of the root's admins: only an admin starts a chain", admin.kid);
            }
            let person = person.unwrap_or_else(|| person_for(&admin));
            let link = first_link(&c.root, &c.keys, &person, &label, now())?;
            let mut body = json!({"link": link});
            if let Some(h) = handle {
                body["newPerson"] = json!({"handle": h, "name": name});
            }
            let v = match post(&client, &format!("{}/v1/chains", c.base), None, None, body.to_string()).await {
                Sent::Taken(v) => v,
                Sent::Refused(e) | Sent::Unknown(e) => return Err(e),
            };
            let chain_id = v["chain"].as_str().ok_or_else(|| anyhow!("the plane named no chain"))?.to_string();
            // The chain the plane took must be the one this device signed.
            let expected = chain::chain_id(&link.link.bytes());
            if chain_id != expected {
                bail!("the plane answered with chain {chain_id}, not the {expected} this device started: don't use it");
            }
            let pins = all.entry(c.plane.clone()).or_default();
            pins.mine = Some(chain_id.clone());
            pins.person = Some(person.clone());
            pins.seen.insert(chain_id.clone(), Seen { seq: 1, hash: link.hash() });
            write_chain_pins(dir, &all)?;
            sign_in(&client, &c, &chain_id, &label).await?;
            if json_out {
                println!("{}", json!({"chain": chain_id, "person": person}));
            } else {
                println!("Started chain {chain_id} for {person}, with this device ({}) on it. It signs in.", admin.kid);
            }
        }
        ChainCommand::Show { url, person, plane } => {
            let c = context(dir, &client, &url, passphrase).await?;
            let roots = c.roots()?;
            let pins = all.entry(c.plane.clone()).or_default();
            let (mine, me) = own_chain(pins, &c.plane)?;
            let (token, _) = sign_in(&client, &c, &mine, "command line").await?;
            let (owner, query) = match (person, plane) {
                (_, true) => (Owner::Plane {}, "?owner=plane".to_string()),
                (Some(p), false) => (Owner::Person { id: p.clone() }, format!("?person={p}")),
                (None, false) => (Owner::Person { id: me.clone() }, format!("/{mine}")),
            };
            let links = fetch_links(&client, &c.base, &token, &query).await?;
            let s = checked(&links, &roots, &owner, pins, now())?;
            if owner == (Owner::Person { id: me }) && s.chain != mine {
                bail!("the plane served chain {}, not this device's own chain {mine}: don't act on it", s.chain);
            }
            write_chain_pins(dir, &all)?;
            print_chain(&s, json_out);
        }
        ChainCommand::Revoke { url, kid, own } => {
            let c = context(dir, &client, &url, passphrase).await?;
            if kid == admin_of(&c.keys)?.kid && !own {
                bail!("{kid} is this device's own key: add --self to revoke it (then this device signs nothing more)");
            }
            let roots = c.roots()?;
            let pins = all.entry(c.plane.clone()).or_default();
            let (mine, me) = own_chain(pins, &c.plane)?;
            let owner = Owner::Person { id: me };
            let (token, _) = sign_in(&client, &c, &mine, "command line").await?;
            let links = fetch_links(&client, &c.base, &token, &format!("/{mine}")).await?;
            let before = checked(&links, &roots, &owner, pins, now())?;
            if before.chain != mine {
                bail!("the plane served chain {}, not this device's own chain {mine}: don't act on it", before.chain);
            }
            let link = revoke_link(&before, &c.keys, &kid, now())?;
            match post(&client, &format!("{}/v1/chains", c.base), None, None, json!({"link": link}).to_string()).await {
                Sent::Taken(_) => {}
                Sent::Refused(e) | Sent::Unknown(e) => return Err(e),
            }
            pins.seen.insert(mine.clone(), Seen { seq: before.seq + 1, hash: link.hash() });
            write_chain_pins(dir, &all)?;
            // Believe it once the chain shows it, not on the plane's word. A token from before still reads, since only
            // the revoked key's tokens end; after revoking this device's own key, it reads nothing more.
            if !own {
                let links = fetch_links(&client, &c.base, &token, &format!("/{mine}")).await?;
                let pins = all.entry(c.plane.clone()).or_default();
                let after = checked(&links, &roots, &owner, pins, now())?;
                write_chain_pins(dir, &all)?;
                if after.device(&kid).is_some() {
                    bail!("the plane answered as if it took the revoke, but {kid} is still on chain {mine}");
                }
            }
            println!("Revoked {kid} from chain {mine}: its sign-ins have ended.");
        }
    }
    Ok(())
}

/// This device's own chain and its person, as this device recorded them when it started the chain.
fn own_chain(pins: &ChainPins, plane: &str) -> anyhow::Result<(String, String)> {
    match (&pins.mine, &pins.person) {
        (Some(c), Some(p)) => Ok((c.clone(), p.clone())),
        _ => bail!("this device has no chain on plane {plane} yet: `fleetlayer plane chain start` makes it one"),
    }
}

fn print_chain(s: &chain::State, json_out: bool) {
    if json_out {
        println!("{}", serde_json::to_string_pretty(s).unwrap_or_default());
        return;
    }
    let owner = match &s.owner {
        Owner::Person { id } => id.clone(),
        Owner::Plane {} => "the plane".into(),
    };
    println!("Chain:   {}\nOwner:   {owner}\nLinks:   {}", s.chain, s.seq);
    println!("Devices:");
    for d in &s.devices {
        let mark = if d.by_admin { "  (added by an admin)" } else { "" };
        println!("  {} {:<6} {}{mark}", d.device.key.kid, d.device.kind.name(), d.device.label);
    }
    if !s.nodes.is_empty() {
        println!("Nodes:");
        for n in &s.nodes {
            let mark = if n.by_admin { "  (added by an admin)" } else { "" };
            println!("  {} {}{mark}", n.node.sign.kid, n.node.name);
        }
    }
}

#[cfg(test)]
#[path = "plane_chain_tests.rs"]
mod tests;
