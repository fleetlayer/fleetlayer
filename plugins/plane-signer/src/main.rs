//! fleetlayer-plane-signer: holds a control plane's federation key, on a node of its own Unix user, and signs the
//! plane's card when the control plane asks (`docs/plugins/plane-signer.md`, design in federation-stages-1-2).
//!
//! The key never leaves this program's state directory (`keys.json`, 0600 in a 0700 folder), and the control plane
//! never sees it. The signer builds the card itself, from its own keys and history, so a control plane taken over
//! can't make it say anything else. Rotation is a command on this machine, never a request.
//!
//! Commands:
//! - `init --recovery-out <file>`: make the plane's keys. The recovery key and a self-revocation of the first key,
//!   made now, go into `<file>` (created 0600, never read again) for the person to move into their password manager.
//! - `show`: the plane's ID and keys.
//! - `rotate [--compromised]`: a new key, signed by the current one; with `--compromised` the old one ends at once.
//! - no command: the plugin, under a node with the `plane.sign` grant.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use clap::{Parser, Subcommand};
use fleetlayer_plane as plane;
use fleetlayer_plugin::{Handler, Peer, answer, params};
use fleetlayer_protocol::acp::{self, Capabilities, Implementation, InitializeRequest, InitializeResponse};
use fleetlayer_protocol::ext::{self, NodeMeta, PluginMeta, Roles, meta_key};
use fleetlayer_protocol::rpc::RpcError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Mutex;

/// The most cards signed in an hour; past it the signer refuses and says so.
const CARDS_PER_HOUR: usize = 30;
/// The most join proofs signed in an hour.
const JOINS_PER_HOUR: usize = 5;

#[derive(Parser, Debug)]
#[command(
    name = "fleetlayer-plane-signer",
    version,
    about = "Holds a control plane's federation key and signs its card"
)]
struct Args {
    /// The state directory (default ~/.local/state/fleetlayer/plane-signer).
    #[arg(long, global = true)]
    state_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Make the plane's keys, once. The recovery key goes only into --recovery-out.
    Init {
        #[arg(long)]
        recovery_out: PathBuf,
    },
    /// The plane's ID and its keys.
    Show,
    /// Make a new key, signed by the current one.
    Rotate {
        /// The current key may be in someone else's hands: it stops being accepted at once.
        #[arg(long)]
        compromised: bool,
    },
}

/// What the signer keeps: its keys' seeds and the plane's history. Never leaves this machine.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Keys {
    id: String,
    genesis: String,
    recovery_hash: String,
    /// Seeds of the keys it holds, newest last.
    seeds: Vec<String>,
    history: Vec<plane::Signed>,
}

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

fn b64(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn seed_of(s: &str) -> anyhow::Result<[u8; 32]> {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(s)?
        .try_into()
        .map_err(|_| anyhow::anyhow!("a key seed is 32 bytes"))
}

/// The state directory, made if needed, 0700, and never a symbolic link (which could point it somewhere others read).
fn private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if std::fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(std::io::Error::other(format!("{} is a symbolic link: refused", dir.display())));
    }
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

/// Write a file only this user may read: whole or not at all.
fn write_private(path: &Path, bytes: &[u8], new_only: bool) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if new_only {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
        f.write_all(bytes)?;
        return f.sync_all();
    }
    // A fresh temporary file every time, never one that's there already (a link someone left would be followed).
    let tmp = path.with_extension("tmp");
    if std::fs::symlink_metadata(&tmp).is_ok() {
        std::fs::remove_file(&tmp)?;
    }
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

fn keys_path(dir: &Path) -> PathBuf {
    dir.join("keys.json")
}

fn load(dir: &Path) -> anyhow::Result<Keys> {
    use std::os::unix::fs::MetadataExt;
    anyhow::ensure!(
        !std::fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_symlink()),
        "{} is a symbolic link: refused",
        dir.display()
    );
    let path = keys_path(dir);
    let meta = std::fs::metadata(&path)
        .map_err(|e| anyhow::anyhow!("{}: {e} (run fleetlayer-plane-signer init first)", path.display()))?;
    anyhow::ensure!(meta.mode() & 0o077 == 0, "{} can be read by others: chmod 600 it", path.display());
    Ok(serde_json::from_slice(&std::fs::read(&path)?)?)
}

fn save(dir: &Path, k: &Keys) -> anyhow::Result<()> {
    write_private(&keys_path(dir), &serde_json::to_vec_pretty(k)?, false)?;
    Ok(())
}

/// Append one line to the signer's own log of what it signed and refused.
fn log(dir: &Path, what: Value) {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut line = what;
    line["at"] = json!(jiff::Timestamp::now().to_string());
    let written = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(dir.join("signer.log"))
        .and_then(|mut f| writeln!(f, "{line}"));
    if let Err(e) = written {
        tracing::warn!("writing the signer's log: {e}");
    }
}

fn init(dir: &Path, recovery_out: &Path) -> anyhow::Result<String> {
    private_dir(dir)?;
    anyhow::ensure!(!keys_path(dir).exists(), "this signer has keys already: {}", keys_path(dir).display());
    let genesis = plane::Key::generate().map_err(|e| anyhow::anyhow!(e))?;
    let recovery = plane::Key::generate().map_err(|e| anyhow::anyhow!(e))?;
    let id = plane::plane_id(&genesis.public(), &recovery.public());
    let revocation = plane::revocation(&id, &genesis, 0, 0);
    // The recovery material first, so a failure leaves no keys without it. Its copies in memory are wiped after.
    let mut recovery_seed = recovery.seed();
    let mut recovery_b64 = b64(&recovery_seed);
    let recovery_doc = json!({
        "plane": id,
        "what": "The recovery key of this Fleetlayer plane, and a revocation of its first key made at setup. Keep both \
                 in a password manager; the signer doesn't keep them. The recovery key replaces every key of the \
                 plane if they're lost or stolen; the revocation ends the first key if it's stolen.",
        "recovery_seed": recovery_b64.clone(),
        "recovery_public": plane::public_b64(&recovery.public()),
        "self_revocation": revocation,
    });
    let mut bytes = serde_json::to_vec_pretty(&recovery_doc)?;
    let written = write_private(recovery_out, &bytes, true);
    {
        use zeroize::Zeroize;
        bytes.zeroize();
        recovery_seed.zeroize();
        recovery_b64.zeroize();
    }
    drop(recovery_doc);
    written.map_err(|e| {
        anyhow::anyhow!("{}: {e} (it must not exist yet, and isn't followed if it's a link)", recovery_out.display())
    })?;
    let k = Keys {
        id: id.clone(),
        genesis: plane::public_b64(&genesis.public()),
        recovery_hash: plane::recovery_hash_b64(&recovery.public()),
        seeds: vec![b64(&genesis.seed())],
        history: vec![],
    };
    save(dir, &k)?;
    log(dir, json!({"event": "init", "plane": id}));
    Ok(id)
}

fn current_keys(k: &Keys) -> anyhow::Result<Vec<plane::KeyState>> {
    let genesis = plane::public_from_b64(&k.genesis).map_err(|e| anyhow::anyhow!(e))?;
    let rh = {
        use base64::Engine;
        base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&k.recovery_hash)?
    };
    plane::replay(&genesis, &rh, &k.history, now()).map_err(|e| anyhow::anyhow!(e))
}

/// The newest key the signer holds that's still live.
fn signing_key(k: &Keys, at: i64) -> anyhow::Result<plane::Key> {
    let live = current_keys(k)?;
    for seed in k.seeds.iter().rev() {
        let key = plane::Key::from_seed(&seed_of(seed)?);
        if live.iter().any(|s| s.kid == key.kid() && s.until.is_none_or(|u| u > at)) {
            return Ok(key);
        }
    }
    anyhow::bail!("no key this signer holds is live: the plane needs its recovery key (docs/plane-identity.md)")
}

fn rotate(dir: &Path, compromised: bool) -> anyhow::Result<String> {
    let mut k = load(dir)?;
    let at = now();
    let old = signing_key(&k, at)?;
    let new = plane::Key::generate().map_err(|e| anyhow::anyhow!(e))?;
    let seq = k.history.iter().filter_map(|s| s.payload["seq"].as_u64()).max().unwrap_or(0) + 1;
    k.history.push(plane::rotation(&k.id, &old, &new.public(), seq, at, compromised));
    k.seeds.push(b64(&new.seed()));
    if compromised {
        // The old seed is no use any more, and shouldn't sit beside the new one.
        k.seeds.retain(|s| seed_of(s).map(|x| plane::Key::from_seed(&x).kid() != old.kid()).unwrap_or(false));
    }
    current_keys(&k)?;
    prune(&mut k)?;
    save(dir, &k)?;
    log(dir, json!({"event": "rotate", "old": old.kid(), "new": new.kid(), "seq": seq, "compromised": compromised}));
    Ok(new.kid())
}

/// Drop the seeds of keys that have ended (a rotation's overlap over, revoked, replaced): they can't sign anything
/// any more, and shouldn't sit on disk.
fn prune(k: &mut Keys) -> anyhow::Result<()> {
    let live = current_keys(k)?;
    let at = now();
    k.seeds.retain(|s| {
        seed_of(s).is_ok_and(|x| {
            let id = plane::Key::from_seed(&x).kid();
            live.iter().any(|l| l.kid == id && l.until.is_none_or(|u| u > at))
        })
    });
    Ok(())
}

/// The public card, freshly signed: built here from this signer's own keys and history, nothing from the caller.
fn card(k: &Keys, at: i64) -> anyhow::Result<plane::Signed> {
    let keys = current_keys(k)?;
    let c = plane::Card {
        v: 1,
        id: k.id.clone(),
        genesis: k.genesis.clone(),
        recovery_hash: k.recovery_hash.clone(),
        history: k.history.clone(),
        keys,
        issued: at,
        expires: at + plane::CARD_LIFE_SECS,
    };
    Ok(signing_key(k, at)?.sign(plane::DOMAIN_CARD, &serde_json::to_value(c)?))
}

/// The planes this signer has signed a join proof for: its own list, which a control plane can't edit. Link proofs
/// (later in stage 2) are signed only for planes on it, so a control plane taken over can't connect to a plane nobody
/// joined. Each entry is the plane ID and when it was first joined.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Peers {
    peers: std::collections::BTreeMap<String, PeerEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PeerEntry {
    first_joined: i64,
    joins: u32,
}

fn peers_path(dir: &Path) -> PathBuf {
    dir.join("peers.json")
}

fn load_peers(dir: &Path) -> anyhow::Result<Peers> {
    match std::fs::read(peers_path(dir)) {
        Ok(b) => Ok(serde_json::from_slice(&b)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Peers::default()),
        Err(e) => Err(e.into()),
    }
}

/// What the control plane asks a join proof for. Unknown fields are refused.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct JoinAsk {
    peer: String,
    role: plane::join::Role,
    transcript: String,
}

/// Sign a join proof for `ask`, recording its peer on this signer's own list first (a proof is never out without its
/// entry). Returns the proof and whether the peer is new to the list.
fn join_proof(dir: &Path, k: &Keys, ask: &JoinAsk, at: i64) -> anyhow::Result<(plane::Signed, bool)> {
    use base64::Engine;
    anyhow::ensure!(ask.peer.starts_with("fp_") && ask.peer.len() == 29, "the peer isn't a plane ID");
    anyhow::ensure!(ask.peer != k.id, "a plane doesn't join itself");
    let t: [u8; 32] = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(&ask.transcript)?
        .try_into()
        .map_err(|_| anyhow::anyhow!("a transcript is 32 bytes"))?;
    let key = signing_key(k, at)?;
    let mut peers = load_peers(dir)?;
    let new = !peers.peers.contains_key(&ask.peer);
    let e = peers.peers.entry(ask.peer.clone()).or_insert(PeerEntry { first_joined: at, joins: 0 });
    e.joins += 1;
    write_private(&peers_path(dir), &serde_json::to_vec_pretty(&peers)?, false)?;
    let proof = key.sign(plane::join::DOMAIN_JOIN, &plane::join::join_proof_payload(&k.id, &ask.peer, ask.role, &t));
    Ok((proof, new))
}

/// The last hour's signatures of one kind, and whether one more is allowed.
async fn allow(times: &Mutex<VecDeque<i64>>, at: i64, limit: usize) -> bool {
    let mut times = times.lock().await;
    times.retain(|t| at - *t < 3600);
    if times.len() >= limit {
        return false;
    }
    times.push_back(at);
    true
}

#[derive(Default)]
struct Signer {
    dir: Mutex<Option<PathBuf>>,
    cards: Mutex<VecDeque<i64>>,
    joins: Mutex<VecDeque<i64>>,
}

struct SignerHandler(Arc<Signer>);

fn node_meta(p: Value) -> Result<NodeMeta, RpcError> {
    let req: InitializeRequest = params(p)?;
    ext::get_meta(req.client_capabilities.meta.as_ref(), meta_key::NODE)
        .map_err(RpcError::invalid_params)?
        .ok_or_else(|| RpcError::refused("fleetlayer-plane-signer runs under a Fleetlayer node"))
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    state_dir: Option<PathBuf>,
}

fn default_dir(home: &Path) -> PathBuf {
    home.join(".local/state/fleetlayer/plane-signer")
}

fn expand(home: &Path, p: &Path) -> PathBuf {
    p.strip_prefix("~").map(|r| home.join(r)).unwrap_or_else(|_| p.to_path_buf())
}

#[async_trait]
impl Handler for SignerHandler {
    async fn request(&self, _peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
        match method {
            acp::method::INITIALIZE => {
                let node = node_meta(p)?;
                let home = PathBuf::from(&node.home);
                let c: Config = match &node.config {
                    Value::Null => Config::default(),
                    v => serde_json::from_value(v.clone()).map_err(RpcError::invalid_params)?,
                };
                let dir = c.state_dir.as_deref().map_or_else(|| default_dir(&home), |d| expand(&home, d));
                load(&dir).map_err(|e| RpcError::invalid_params(e.to_string()))?;
                *self.0.dir.lock().await = Some(dir);
                let meta = PluginMeta { protocol: fleetlayer_protocol::PROTOCOL, roles: Roles::default() };
                answer(&InitializeResponse {
                    protocol_version: fleetlayer_protocol::ACP_PROTOCOL,
                    agent_capabilities: Capabilities {
                        meta: Some(ext::meta_with(meta_key::PLUGIN, &meta)),
                        ..Default::default()
                    },
                    agent_info: Some(Implementation {
                        name: "fleetlayer-plane-signer".into(),
                        title: Some("Plane signer".into()),
                        version: env!("CARGO_PKG_VERSION").into(),
                    }),
                    auth_methods: vec![],
                })
            }
            ext::method::PING => Ok(json!({})),
            ext::method::PLANE_CARD => {
                let Some(dir) = self.0.dir.lock().await.clone() else {
                    return Err(RpcError::refused("the signer isn't set up"));
                };
                let at = now();
                if !allow(&self.0.cards, at, CARDS_PER_HOUR).await {
                    log(&dir, json!({"event": "refused", "kind": "card", "why": "rate limit"}));
                    return Err(RpcError::new(
                        fleetlayer_protocol::rpc::code::BUSY,
                        format!("more than {CARDS_PER_HOUR} cards asked for in an hour"),
                    ));
                }
                let mut k = load(&dir).map_err(|e| RpcError::internal(e.to_string()))?;
                let held = k.seeds.len();
                prune(&mut k).map_err(|e| RpcError::internal(e.to_string()))?;
                if k.seeds.len() != held {
                    save(&dir, &k).map_err(|e| RpcError::internal(e.to_string()))?;
                    log(&dir, json!({"event": "pruned", "seeds": held - k.seeds.len()}));
                }
                let signed = card(&k, at).map_err(|e| RpcError::refused(e.to_string()))?;
                log(&dir, json!({"event": "signed", "kind": "card", "kid": signed.kid}));
                Ok(json!({"card": signed}))
            }
            ext::method::PLANE_JOIN_PROOF => {
                let Some(dir) = self.0.dir.lock().await.clone() else {
                    return Err(RpcError::refused("the signer isn't set up"));
                };
                let ask: JoinAsk = params(p)?;
                let at = now();
                if !allow(&self.0.joins, at, JOINS_PER_HOUR).await {
                    log(&dir, json!({"event": "refused", "kind": "join", "peer": ask.peer, "why": "rate limit"}));
                    return Err(RpcError::new(
                        fleetlayer_protocol::rpc::code::BUSY,
                        format!("more than {JOINS_PER_HOUR} join proofs asked for in an hour"),
                    ));
                }
                let k = load(&dir).map_err(|e| RpcError::internal(e.to_string()))?;
                let (proof, new) = join_proof(&dir, &k, &ask, at).map_err(|e| {
                    log(&dir, json!({"event": "refused", "kind": "join", "peer": ask.peer, "why": e.to_string()}));
                    RpcError::refused(e.to_string())
                })?;
                log(
                    &dir,
                    json!({"event": "signed", "kind": "join", "peer": ask.peer, "role": ask.role, "new_peer": new}),
                );
                if new {
                    tracing::warn!(peer = %ask.peer, "a new peer plane on this signer's list: joined");
                }
                Ok(json!({"proof": proof}))
            }
            _ => Err(RpcError::method_not_found(method)),
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
    let dir = args.state_dir.as_deref().map_or_else(|| default_dir(&home), |d| expand(&home, d));
    match args.command {
        None => {
            tracing_subscriber::fmt()
                .with_writer(std::io::stderr)
                .with_env_filter(
                    tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
                )
                .init();
            fleetlayer_plugin::serve_stdio(Arc::new(SignerHandler(Arc::new(Signer::default())))).await;
            Ok(())
        }
        Some(Command::Init { recovery_out }) => {
            let id = init(&dir, &recovery_out)?;
            println!("Plane {id}: keys made in {}.", dir.display());
            println!(
                "Its recovery key and a revocation of its first key are in {} (readable only by this user). Move \
                 them into your password manager, then shred the file (shred -u): this signer won't show them again.",
                recovery_out.display()
            );
            Ok(())
        }
        Some(Command::Show) => {
            let k = load(&dir)?;
            println!("Plane {}", k.id);
            for s in current_keys(&k)? {
                let state = match s.until {
                    Some(u) if u <= now() => "retired".to_string(),
                    Some(u) => {
                        format!("until {}", jiff::Timestamp::from_second(u).map(|t| t.to_string()).unwrap_or_default())
                    }
                    None => "current".into(),
                };
                println!("  key {} ({state})", s.kid);
            }
            Ok(())
        }
        Some(Command::Rotate { compromised }) => {
            let kid = rotate(&dir, compromised)?;
            println!(
                "New key {kid}. {}",
                if compromised { "The old key stops being accepted now." } else { "The old key stays for seven days." }
            );
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_makes_keys_and_hands_out_the_recovery_once() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("signer");
        let out = d.path().join("recovery.json");
        let id = init(&dir, &out).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&dir), mode(&keys_path(&dir)), mode(&out)), (0o700, 0o600, 0o600));
        let rec: Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
        assert_eq!(rec["plane"], id.as_str());
        let kept = std::fs::read_to_string(keys_path(&dir)).unwrap();
        assert!(!kept.contains(rec["recovery_seed"].as_str().unwrap()), "the signer never keeps the recovery key");
        assert!(init(&dir, &d.path().join("again.json")).is_err(), "once");
        // An existing --recovery-out, or one that's a link, is refused (nothing is written through it).
        let d2 = tempfile::tempdir().unwrap();
        let exists = d2.path().join("there.json");
        std::fs::write(&exists, "x").unwrap();
        assert!(init(&d2.path().join("s1"), &exists).is_err());
        let target = d2.path().join("target");
        let link = d2.path().join("link.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(init(&d2.path().join("s2"), &link).is_err());
        assert!(!target.exists(), "never followed");
        // A state directory that's a link is refused.
        let real = d2.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let linked = d2.path().join("linked");
        std::os::unix::fs::symlink(&real, &linked).unwrap();
        assert!(init(&linked, &d2.path().join("r3.json")).is_err());
        // The recovery key in the file makes the plane's ID with the genesis key.
        let k = load(&dir).unwrap();
        let recovery = plane::Key::from_seed(&seed_of(rec["recovery_seed"].as_str().unwrap()).unwrap());
        assert_eq!(plane::plane_id(&plane::public_from_b64(&k.genesis).unwrap(), &recovery.public()), id);
        // Its self-revocation is accepted by the history.
        let mut with: Vec<plane::Signed> = k.history.clone();
        with.push(serde_json::from_value(rec["self_revocation"].clone()).unwrap());
        let genesis = plane::public_from_b64(&k.genesis).unwrap();
        let rh = base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, &k.recovery_hash).unwrap();
        assert_eq!(plane::replay(&genesis, &rh, &with, now()).unwrap()[0].until, Some(0));
    }

    #[test]
    fn the_card_checks_out_and_rotation_carries_it_on() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("signer");
        let id = init(&dir, &d.path().join("r.json")).unwrap();
        let at = now();
        let c = card(&load(&dir).unwrap(), at).unwrap();
        assert_eq!(plane::check_card(&c, at).unwrap().id, id);
        let first = c.kid.clone();
        rotate(&dir, false).unwrap();
        let c2 = card(&load(&dir).unwrap(), at + 1).unwrap();
        let checked = plane::check_card(&c2, at + 1).unwrap();
        assert_eq!((checked.id.as_str(), checked.keys.len()), (id.as_str(), 2));
        assert_ne!(c2.kid, first, "signed by the new key");
        // Compromised: the old key ends, and its seed is gone.
        rotate(&dir, true).unwrap();
        let k = load(&dir).unwrap();
        assert_eq!(k.seeds.len(), 2, "the compromised key's seed is dropped");
        let c3 = card(&k, now() + 2).unwrap();
        assert!(plane::check_card(&c3, now() + 2).is_ok());
        let log = std::fs::read_to_string(dir.join("signer.log")).unwrap();
        assert!(log.contains("\"rotate\"") && !log.contains("seed"), "{log}");
    }

    /// A join proof names this plane, the peer, the role and the transcript, checks out against the card, and puts
    /// the peer on the signer's own list (0600) before it's handed out; nonsense is refused and listed nowhere.
    #[tokio::test]
    async fn a_join_proof_records_its_peer_and_is_limited() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("signer");
        let id = init(&dir, &d.path().join("r.json")).unwrap();
        let k = load(&dir).unwrap();
        let at = now();
        let peer = "fp_abcdefghijklmnopqrstuvwxyz".to_string();
        let t = [5u8; 32];
        let ask = JoinAsk { peer: peer.clone(), role: plane::join::Role::Joiner, transcript: b64(&t) };
        let (proof, new) = join_proof(&dir, &k, &ask, at).unwrap();
        assert!(new);
        let card = plane::check_card(&card(&k, at).unwrap(), at).unwrap();
        plane::join::check_join_proof(&card, &proof, &peer, plane::join::Role::Joiner, &t, at).unwrap();
        assert_eq!(card.id, id);
        let peers = load_peers(&dir).unwrap();
        assert_eq!(peers.peers[&peer].joins, 1);
        assert_eq!(std::fs::metadata(peers_path(&dir)).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(!join_proof(&dir, &k, &ask, at).unwrap().1, "known now");
        for bad in [
            JoinAsk { peer: "fp_short".into(), role: plane::join::Role::Joiner, transcript: b64(&t) },
            JoinAsk { peer: id.clone(), role: plane::join::Role::Joiner, transcript: b64(&t) },
            JoinAsk {
                peer: "fp_bcdefghijklmnopqrstuvwxyza".into(),
                role: plane::join::Role::Joiner,
                transcript: b64(&[1u8; 8]),
            },
        ] {
            assert!(join_proof(&dir, &k, &bad, at).is_err(), "{bad:?}");
        }
        assert_eq!(load_peers(&dir).unwrap().peers.len(), 1, "refusals list nobody");
        // Unknown fields in the ask are refused.
        let extra = json!({"peer": peer, "role": "joiner", "transcript": b64(&t), "plane": "fp_other"});
        assert!(serde_json::from_value::<JoinAsk>(extra).is_err());
        // Five an hour.
        let times = Mutex::new(VecDeque::new());
        for _ in 0..JOINS_PER_HOUR {
            assert!(allow(&times, at, JOINS_PER_HOUR).await);
        }
        assert!(!allow(&times, at, JOINS_PER_HOUR).await);
        assert!(allow(&times, at + 3600, JOINS_PER_HOUR).await, "an hour later");
    }
}
