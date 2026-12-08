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
//! - `peers`: the planes this signer joined, each pending one with the code to read to the other admin.
//! - `confirm <peer> <code>`: type the code the other plane's admin reads out. Only then does the signer sign link
//!   proofs for that plane: a control plane can't confirm a peer, since it can't run this command as this user.
//! - `forget <peer>`: drop a plane from the list.
//! - `door open <door>`, `door close <door>`, `doors`: the public doors this plane takes guests through (sc-9183). The
//!   signer answers a guest join only for a door on this list, so no door opens without this command, run as this
//!   user: not from the control plane, not after a restore of its database. The control plane may close a door here.
//! - `promote <plane>`: a guest here becomes a collaborator (sc-9183): no expiry, the collaborators' link limits,
//!   never confirmed. Only this command, run as this user, promotes: the control plane can't, whatever a guest says.
//!   At most [`MAX_COLLABORATORS`] at once. `demote <plane>` makes one a guest again (the control plane may too).
//! - no command: the plugin, under a node with the `plane.sign` grant.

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

mod promote;
mod storage;

/// The most cards signed in an hour; past it the signer refuses and says so.
const CARDS_PER_HOUR: usize = 30;
/// The most joins started in an hour (a `begin` or an `answer`), and the most answers.
const JOINS_PER_HOUR: usize = 5;
const ANSWERS_PER_HOUR: usize = 2;
/// The most link proofs signed in an hour, for one peer and in all.
const LINKS_PER_PEER_HOUR: usize = 12;
const LINKS_PER_HOUR: usize = 60;
/// Guest joins this signer finishes (as the inviter) or begins (as the joiner) in an hour, apart from coded joins.
/// Counted when the guest's proof checks out, so control planes that answer and never prove can't spend it.
const GUEST_JOINS_PER_HOUR: usize = 5;
/// Guest joins this signer answers in an hour (each holds a nonce until it's finished or five minutes pass).
const GUEST_ANSWERS_PER_HOUR: usize = 60;
/// Link proofs for guests and control planes joined as a guest: in all (enough for every guest's own allowance, so one
/// flapping guest can't starve the rest), and for one control plane, an hour.
const GUEST_LINKS_PER_HOUR: usize = 100;
const GUEST_LINKS_PER_PEER_HOUR: usize = 4;
/// How long a guest, or a control plane joined as one, lasts on this signer's own clock unless promoted.
const GUEST_SECS: i64 = 48 * 3600;
/// The most collaborators at once (promoted guests).
const MAX_COLLABORATORS: usize = 5;
/// Link proofs for collaborators: in all, and for one, an hour.
const COLLABORATOR_LINKS_PER_HOUR: usize = 40;
const COLLABORATOR_LINKS_PER_PEER_HOUR: usize = 12;
/// How long a joined control plane waits for its code to be typed here.
const PENDING_SECS: i64 = 3600;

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
    /// Make the control plane's keys, once. The recovery key goes only into --recovery-out.
    Init {
        #[arg(long)]
        recovery_out: PathBuf,
    },
    /// The control plane's ID and its keys.
    Show,
    /// Make a new key, signed by the current one.
    Rotate {
        /// The current key may be in someone else's hands: it stops being accepted at once.
        #[arg(long)]
        compromised: bool,
    },
    /// The control planes this signer joined, with each pending one's code.
    Peers,
    /// Type the code the other control plane's admin reads out, confirming that control plane.
    Confirm {
        peer: String,
        #[arg(required = true, num_args = 1..)]
        code: Vec<String>,
    },
    /// Drop a control plane from this signer's list: it signs nothing more for it.
    Forget { peer: String },
    /// Make a guest here a collaborator: it stops expiring and links with the collaborators' limits.
    Promote { peer: String },
    /// Make a collaborator a guest again, with 48 hours from now.
    Demote { peer: String },
    /// Open or close a public door: guest joins are answered only through a door open here.
    Door {
        #[command(subcommand)]
        action: DoorAction,
    },
    /// The doors open here.
    Doors,
    /// The approver devices that may promote a guest (`promote_approvers` in this node's node.yaml).
    Approvers {
        #[command(subcommand)]
        action: ApproversAction,
    },
}

#[derive(Subcommand, Debug)]
enum ApproversAction {
    /// Look up an approver device's key at the sign-in service and print the node.yaml entry that lets it promote,
    /// after you've compared its fingerprint with the one the device shows.
    Add {
        /// The device's key ID (`apk_…`), from the dashboard's Access page or the device's settings.
        key: String,
        /// The sign-in service (`promote_approvers.issuer`).
        #[arg(long)]
        issuer: String,
        /// A CA certificate (PEM) for a private sign-in service.
        #[arg(long)]
        ca_file: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
enum DoorAction {
    /// Take guests through this door (its settings are the control plane's: `fleetlayer admin peer guests open`).
    Open { door: String },
    /// Stop taking guests through it. Guests already joined stay.
    Close { door: String },
}

/// The doors open on this signer (`doors.json`), each with when it was opened.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Doors {
    doors: std::collections::BTreeMap<String, i64>,
}

fn doors_path(dir: &Path) -> PathBuf {
    dir.join("doors.json")
}

fn load_doors(dir: &Path) -> anyhow::Result<Doors> {
    match std::fs::read(doors_path(dir)) {
        Ok(b) => Ok(serde_json::from_slice(&b)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Doors::default()),
        Err(e) => Err(e.into()),
    }
}

/// Open or close a door. Opening is only ever this command's, as this user; closing is also the control plane's.
fn set_door(dir: &Path, door: &str, open: bool, by: &str, at: i64) -> anyhow::Result<bool> {
    anyhow::ensure!(
        plane::guest::door_ok(door),
        "{door:?}: a door's name is lower-case letters, digits and hyphens, starting with a letter"
    );
    let _lock = lock(dir)?;
    let mut d = load_doors(dir)?;
    let changed = if open { d.doors.insert(door.to_string(), at).is_none() } else { d.doors.remove(door).is_some() };
    if changed {
        write_private(&doors_path(dir), &serde_json::to_vec_pretty(&d)?, false)?;
        log(dir, json!({"event": if open { "door_opened" } else { "door_closed" }, "door": door, "by": by}));
    }
    Ok(changed)
}

/// The door a guest join's door address names (`<address>#<door>`), if it's open here.
fn door_open(dir: &Path, address: &str) -> anyhow::Result<()> {
    let door = address.rsplit_once('#').map_or("", |(_, d)| d);
    anyhow::ensure!(
        load_doors(dir)?.doors.contains_key(door),
        "the door {door:?} isn't open on this control plane's signer"
    );
    Ok(())
}

/// What the signer keeps: its keys' seeds and the control plane's history. Never leaves this machine.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Keys {
    id: String,
    genesis: String,
    recovery_hash: String,
    /// Seeds of the keys it holds, newest last.
    seeds: Vec<String>,
    history: Vec<plane::Signed>,
    /// Made around its owner's recovery key (`init_for_owner`): the key came from the owner's recovery kit, and the
    /// card says so (`recovery: "kit"`), so clients take the root only with its kit proof (sc-10810).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    kit: bool,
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
    // A fresh temporary file every time, with a name of its own (two writers never share one), never one that's there
    // already (a link someone left would be followed).
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{n}", std::process::id()));
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// An exclusive lock on the signer's state (`lock` in its folder), held while it reads and writes its files: the
/// plugin and the commands (`confirm`, `forget`, `rotate`) never interleave, so a confirmed or forgotten peer can't be
/// written back by a stale copy. The lock file is never followed through a link.
fn lock(dir: &Path) -> anyhow::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    #[cfg(target_os = "linux")]
    const NOFOLLOW: i32 = 0o400000;
    #[cfg(not(target_os = "linux"))]
    const NOFOLLOW: i32 = 0x0100;
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(NOFOLLOW)
        .open(dir.join("lock"))?;
    f.lock()?;
    Ok(f)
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
        "what": "The recovery key of this Fleetlayer control plane, and a revocation of its first key made at setup. Keep both in a password manager; the signer doesn't keep them. The recovery key replaces every key of the control plane if they're lost or stolen; the revocation ends the first key if it's stolen.",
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
        kit: false,
    };
    save(dir, &k)?;
    log(dir, json!({"event": "init", "plane": id}));
    Ok(id)
}

/// A signer waiting for its owner (`await_init`: a hosted cell, set up with nobody at its machine) makes the control
/// control plane's keys when asked, around the recovery key's public half the owner's app sent: the owner keeps the
/// private half, so nobody hosting the signer ever holds it. There's no self-revocation here (the recovery key replaces
/// a stolen key anyway). Asking again with the same key answers the same control plane, so an app that died midway can
/// ask again; another key is refused (`Ok(Err(why))`).
fn init_for_owner(dir: &Path, recovery_public: &[u8; 32]) -> anyhow::Result<Result<String, String>> {
    private_dir(dir)?;
    let _lock = lock(dir)?;
    if keys_path(dir).exists() {
        let k = load(dir)?;
        return Ok(if k.recovery_hash == plane::recovery_hash_b64(recovery_public) {
            Ok(k.id)
        } else {
            Err("this control plane's keys were made already, around another recovery key".to_string())
        });
    }
    let genesis = plane::Key::generate().map_err(|e| anyhow::anyhow!(e))?;
    let id = plane::plane_id_kit(&genesis.public(), recovery_public);
    let k = Keys {
        id: id.clone(),
        genesis: plane::public_b64(&genesis.public()),
        recovery_hash: plane::recovery_hash_b64(recovery_public),
        seeds: vec![b64(&genesis.seed())],
        history: vec![],
        kit: true,
    };
    save(dir, &k)?;
    log(dir, json!({"event": "init", "plane": id, "by": "owner's recovery key"}));
    Ok(Ok(id))
}

fn current_keys(k: &Keys) -> anyhow::Result<Vec<plane::KeyState>> {
    let genesis = plane::public_from_b64(&k.genesis).map_err(|e| anyhow::anyhow!(e))?;
    let rh = {
        use base64::Engine;
        base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&k.recovery_hash)?
    };
    plane::replay_for(&genesis, &rh, k.kit, &k.history, now()).map_err(|e| anyhow::anyhow!(e))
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
    anyhow::bail!("no key this signer holds is live: the control plane needs its recovery key (docs/plane-identity.md)")
}

fn rotate(dir: &Path, compromised: bool) -> anyhow::Result<String> {
    let _lock = lock(dir)?;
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
        recovery: k.kit.then(|| plane::RECOVERY_KIT.to_string()),
        history: k.history.clone(),
        keys,
        issued: at,
        expires: at + plane::CARD_LIFE_SECS,
    };
    Ok(signing_key(k, at)?.sign(plane::DOMAIN_CARD, &serde_json::to_value(c)?))
}

/// The control planes this signer has signed a join proof for: its own list, which a control plane can't edit. An entry
/// starts pending, holding the join's transcript and this side's role; it's confirmed only by `confirm` run here, as
/// this Unix user, with the code the other admin reads out. Link proofs are signed only for confirmed control planes,
/// so a control control plane taken over can't connect to a control plane no person confirmed.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Peers {
    peers: std::collections::BTreeMap<String, PeerEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum PeerState {
    Pending,
    Confirmed,
    /// A control plane that joined this one through a public door, with no codes (sc-9183): links accepted only, its
    /// own link limits, gone after 48 hours unless promoted.
    Guest,
    /// A control plane this one joined through its public door, as a guest: links dialled only, gone after 48 hours.
    Joined,
    /// A guest promoted here with `promote`, run as this user: links accepted only, no expiry, the collaborators' link
    /// limits. Never confirmed: nothing that checks for a confirmed control plane takes it.
    Collaborator,
    /// A join that ended (a wrong code, or nobody confirmed it within the hour): kept for a day, or until `forget`, so
    /// the control plane can't be joined again at once.
    Ended,
}

/// How long an ended join keeps its control plane from joining again.
const ENDED_SECS: i64 = 24 * 3600;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PeerEntry {
    state: PeerState,
    role: plane::join::Role,
    transcript: String,
    joined_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    confirmed_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ended_at: Option<i64>,
    /// When it was promoted, while it's a collaborator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    collaborator_since: Option<i64>,
    /// Wrong codes typed for this control plane, counted across its joins while the entry lasts.
    #[serde(default)]
    wrong_codes: u32,
    /// For a guest join: the door's address it came through and the name it asked for, both bound in its transcript.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    door: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    /// Who promoted it from a device (the person, device key and approval), while it's a collaborator promoted that
    /// way; None when the signer's command did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    promoted_by: Option<String>,
}

fn peers_path(dir: &Path) -> PathBuf {
    dir.join("peers.json")
}

/// The list as it stands at `at`: a pending join past its hour has ended, and an ended one past its day is gone.
fn load_peers(dir: &Path, at: i64) -> anyhow::Result<Peers> {
    let mut p: Peers = match std::fs::read(peers_path(dir)) {
        Ok(b) => serde_json::from_slice(&b)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Peers::default(),
        Err(e) => return Err(e.into()),
    };
    for e in p.peers.values_mut() {
        if e.state == PeerState::Pending && at - e.joined_at >= PENDING_SECS {
            e.state = PeerState::Ended;
            e.ended_at = Some(e.joined_at + PENDING_SECS);
        }
        // A guest's 48 hours, on this signer's clock whatever the control plane says; the tombstone keeps it out a day.
        if matches!(e.state, PeerState::Guest | PeerState::Joined) && at - e.joined_at >= GUEST_SECS {
            e.state = PeerState::Ended;
            e.ended_at = Some(e.joined_at + GUEST_SECS);
        }
    }
    p.peers.retain(|_, e| e.state != PeerState::Ended || e.ended_at.is_some_and(|t| at - t < ENDED_SECS));
    Ok(p)
}

fn save_peers(dir: &Path, p: &Peers) -> anyhow::Result<()> {
    write_private(&peers_path(dir), &serde_json::to_vec_pretty(p)?, false)?;
    Ok(())
}

fn transcript_of(s: &str) -> anyhow::Result<[u8; 32]> {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(s)?
        .try_into()
        .map_err(|_| anyhow::anyhow!("a transcript is 32 bytes"))
}

fn plane_id_ok(p: &str) -> bool {
    plane::is_plane_id(p)
}

/// This side's code and the one to expect from the other admin, for an entry with `peer`.
fn codes(us: &str, peer: &str, e: &PeerEntry) -> anyhow::Result<(String, String)> {
    let t = transcript_of(&e.transcript)?;
    let (inviter, joiner) = match e.role {
        plane::join::Role::Inviter => (us, peer),
        plane::join::Role::Joiner => (peer, us),
    };
    Ok((plane::join::code(e.role, inviter, joiner, &t), plane::join::code(e.role.other(), inviter, joiner, &t)))
}

/// A guest join's read-back code, for an entry that came from one (a guest here, or a control plane joined as one).
fn guest_code(us: &str, peer: &str, e: &PeerEntry) -> Option<String> {
    let (inviter, joiner) = match e.state {
        PeerState::Guest | PeerState::Collaborator => (us, peer),
        PeerState::Joined => (peer, us),
        _ => return None,
    };
    Some(plane::guest::code(inviter, joiner, &transcript_of(&e.transcript).ok()?))
}

/// Whether a join may start with `peer`: a control plane ID, not this control plane, and not on the list at all
/// (pending, confirmed, or ended in the last day: `forget` it first).
fn may_join(dir: &Path, us: &str, peer: &str, at: i64) -> anyhow::Result<()> {
    anyhow::ensure!(plane_id_ok(peer), "the peer isn't a control plane ID");
    anyhow::ensure!(peer != us, "a control plane doesn't join itself");
    let peers = {
        let _lock = lock(dir)?;
        load_peers(dir, at)?
    };
    if let Some(e) = peers.peers.get(peer) {
        let what = match e.state {
            PeerState::Confirmed => "joined and confirmed already",
            PeerState::Pending => "in a pending join already",
            PeerState::Guest | PeerState::Joined => "joined as a guest already",
            PeerState::Collaborator => "a collaborator already",
            PeerState::Ended => "in a join that ended in the last day",
        };
        anyhow::bail!("{peer} is {what}: `fleetlayer-plane-signer forget {peer}` first");
    }
    Ok(())
}

/// Record a finished join step's join on the list, pending, before its proof goes out: refused if the control plane is
/// on the list already or another entry holds the same transcript.
fn record_pending(
    dir: &Path,
    us: &str,
    peer: &str,
    role: plane::join::Role,
    t: &[u8; 32],
    at: i64,
) -> anyhow::Result<()> {
    record(dir, us, peer, role, t, PeerState::Pending, None, at)
}

/// Record a control plane on the list in `state`, with a guest join's door and name: refused if it's on the list
/// already or another entry holds the transcript.
fn record(
    dir: &Path,
    us: &str,
    peer: &str,
    role: plane::join::Role,
    t: &[u8; 32],
    state: PeerState,
    about: Option<(String, String)>,
    at: i64,
) -> anyhow::Result<()> {
    let _lock = lock(dir)?;
    let mut peers = load_peers(dir, at)?;
    anyhow::ensure!(plane_id_ok(peer) && peer != us, "the peer isn't another control plane's ID");
    anyhow::ensure!(!peers.peers.contains_key(peer), "{peer} is on this signer's list already: `forget` it first");
    let transcript = b64(t);
    anyhow::ensure!(!peers.peers.values().any(|e| e.transcript == transcript), "another join holds that transcript");
    peers.peers.insert(
        peer.to_string(),
        PeerEntry {
            state,
            role,
            transcript,
            joined_at: at,
            confirmed_at: None,
            ended_at: None,
            collaborator_since: None,
            wrong_codes: 0,
            door: about.as_ref().map(|(d, _)| d.clone()),
            name: about.map(|(_, n)| n),
            promoted_by: None,
        },
    );
    save_peers(dir, &peers)
}

/// `confirm`: the code the other admin read out must be the other side's code for the pending join (from both control
/// control plane IDs and the transcript). This side's own code is refused without changing anything; any other ends the
/// join here.
fn confirm(dir: &Path, us: &str, peer: &str, typed: &str, at: i64) -> anyhow::Result<()> {
    let _lock = lock(dir)?;
    let mut peers = load_peers(dir, at)?;
    let e = peers.peers.get(peer).ok_or_else(|| anyhow::anyhow!("no pending join with {peer} (`peers` lists them)"))?;
    anyhow::ensure!(e.state == PeerState::Pending, "{peer} isn't pending: {:?}", e.state);
    let (own, theirs) = codes(us, peer, e)?;
    let typed = plane::join::normalise_code(typed);
    if typed == own {
        anyhow::bail!("that's this side's own code: type the one the other control plane's admin reads out");
    }
    if typed != theirs {
        let e = peers.peers.get_mut(peer).expect("checked above");
        e.state = PeerState::Ended;
        e.ended_at = Some(at);
        e.wrong_codes += 1;
        save_peers(dir, &peers)?;
        log(dir, json!({"event": "refused", "kind": "confirm", "peer": peer, "why": "a wrong code"}));
        anyhow::bail!(
            "that code doesn't match: the join with {peer} is ended here. It can join again in a day, or after \
             `fleetlayer-plane-signer forget {peer}`, with a new invite"
        );
    }
    let e = peers.peers.get_mut(peer).expect("checked above");
    e.state = PeerState::Confirmed;
    e.confirmed_at = Some(at);
    save_peers(dir, &peers)?;
    log(dir, json!({"event": "confirmed", "peer": peer}));
    Ok(())
}

/// `forget`: drop a control plane from the list.
fn forget(dir: &Path, peer: &str, at: i64) -> anyhow::Result<()> {
    let _lock = lock(dir)?;
    let mut peers = load_peers(dir, at)?;
    anyhow::ensure!(peers.peers.remove(peer).is_some(), "{peer} isn't on this signer's list");
    save_peers(dir, &peers)?;
    log(dir, json!({"event": "forgot", "peer": peer}));
    Ok(())
}

/// `promote`: a guest here (a control plane that joined through a door) becomes a collaborator, past no other entry and
/// not past [`MAX_COLLABORATORS`]. Only this command does it, run as this user, or an approval from a device key pinned
/// in this node's config, which [`promote::approved`] checks itself first (`by` names it).
fn promote(dir: &Path, peer: &str, at: i64, by: Option<&str>) -> anyhow::Result<()> {
    let _lock = lock(dir)?;
    let mut peers = load_peers(dir, at)?;
    let held = peers.peers.values().filter(|e| e.state == PeerState::Collaborator).count();
    let e = peers.peers.get_mut(peer).ok_or_else(|| anyhow::anyhow!("{peer} isn't on this signer's list"))?;
    anyhow::ensure!(
        e.state == PeerState::Guest,
        "{peer} isn't a guest here ({:?}): only a control plane that joined through one of this control plane's doors \
            is promoted",
        e.state
    );
    anyhow::ensure!(
        held < MAX_COLLABORATORS,
        "{MAX_COLLABORATORS} collaborators is the most at once: `fleetlayer-plane-signer demote` one first"
    );
    e.state = PeerState::Collaborator;
    e.collaborator_since = Some(at);
    e.promoted_by = by.map(str::to_string);
    save_peers(dir, &peers)?;
    log(dir, json!({"event": "promoted", "peer": peer, "by": by.unwrap_or("the signer's command")}));
    Ok(())
}

/// `demote` here, or the control plane's request (narrowing, so allowed): a collaborator is a guest again, with 48
/// hours from now on this signer's clock.
fn demote(dir: &Path, peer: &str, by: &str, at: i64) -> anyhow::Result<()> {
    let _lock = lock(dir)?;
    let mut peers = load_peers(dir, at)?;
    let e = peers.peers.get_mut(peer).ok_or_else(|| anyhow::anyhow!("{peer} isn't on this signer's list"))?;
    anyhow::ensure!(e.state == PeerState::Collaborator, "{peer} isn't a collaborator here ({:?})", e.state);
    e.state = PeerState::Guest;
    e.collaborator_since = None;
    e.promoted_by = None;
    e.joined_at = at;
    save_peers(dir, &peers)?;
    log(dir, json!({"event": "demoted", "peer": peer, "by": by}));
    Ok(())
}

/// The control plane forgets a guest, or a control plane joined as one (a decline, a removal, silence): the entry ends
/// here and its tombstone keeps the control plane out for a day. With `keep_out` false (the control plane couldn't keep
/// a guest it had just joined, its own failure), an entry recorded in the last five minutes goes with no tombstone.
/// Never a confirmed or pending entry: a person forgets those.
fn forget_guest(dir: &Path, peer: &str, keep_out: bool, at: i64) -> anyhow::Result<()> {
    let _lock = lock(dir)?;
    let mut peers = load_peers(dir, at)?;
    let e = peers.peers.get_mut(peer).ok_or_else(|| anyhow::anyhow!("{peer} isn't on this signer's list"))?;
    anyhow::ensure!(
        matches!(e.state, PeerState::Guest | PeerState::Joined | PeerState::Collaborator),
        "{peer} isn't a guest here: a person forgets it with `fleetlayer-plane-signer forget`"
    );
    if !keep_out && at - e.joined_at < plane::guest::STEP_SECS {
        peers.peers.remove(peer);
    } else {
        e.state = PeerState::Ended;
        e.ended_at = Some(at);
    }
    save_peers(dir, &peers)?;
    log(dir, json!({"event": "forgot", "kind": "guest", "peer": peer, "keep_out": keep_out}));
    Ok(())
}

/// What the control plane asks a link proof for.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LinkAsk {
    peer: String,
    role: plane::link::Role,
    transcript: String,
}

/// Sign a link proof, only for a control plane confirmed here or a guest entry, counted against its kind's limits only
/// once the entry checks out: `confirmed` as its join side says; a `guest` accepted only; a control plane `joined` as a
/// guest dialled only, the last two under the guests' own limits.
fn link_proof(dir: &Path, k: &Keys, ask: &LinkAsk, at: i64) -> Result<plane::Signed, RpcError> {
    let refused = |e: String| RpcError::refused(e);
    if !plane_id_ok(&ask.peer) {
        return Err(refused("the peer isn't a control plane ID".into()));
    }
    let t = transcript_of(&ask.transcript).map_err(|e| refused(e.to_string()))?;
    let peers = {
        let _lock = lock(dir).map_err(|e| RpcError::internal(e.to_string()))?;
        load_peers(dir, at).map_err(|e| RpcError::internal(e.to_string()))?
    };
    let entry = peers.peers.get(&ask.peer).filter(|e| {
        matches!(e.state, PeerState::Confirmed | PeerState::Guest | PeerState::Joined | PeerState::Collaborator)
    });
    let Some(entry) = entry else {
        return Err(refused(format!(
            "{} isn't a control plane confirmed on this signer: a person confirms a join with `fleetlayer-plane-signer \
                confirm`",
            ask.peer
        )));
    };
    // The plane that joined dials the link and the inviter accepts it: a proof for the other role is refused.
    let side_ok = matches!(
        (ask.role, entry.role),
        (plane::link::Role::Dialler, plane::join::Role::Joiner)
            | (plane::link::Role::Acceptor, plane::join::Role::Inviter)
    );
    if !side_ok {
        return Err(refused(format!(
            "this control plane {} {}: it can't be the link's {}",
            if ask.role == plane::link::Role::Dialler { "invited" } else { "joined" },
            ask.peer,
            ask.role.as_str()
        )));
    }
    let (all, per_peer) = match entry.state {
        PeerState::Guest | PeerState::Joined => (
            ("link:guest".to_string(), GUEST_LINKS_PER_HOUR),
            (format!("link:guest:{}", ask.peer), GUEST_LINKS_PER_PEER_HOUR),
        ),
        PeerState::Collaborator => (
            ("link:collaborator".to_string(), COLLABORATOR_LINKS_PER_HOUR),
            (format!("link:collaborator:{}", ask.peer), COLLABORATOR_LINKS_PER_PEER_HOUR),
        ),
        _ => (("link".to_string(), LINKS_PER_HOUR), (format!("link:{}", ask.peer), LINKS_PER_PEER_HOUR)),
    };
    let kinds = [(all.0.as_str(), all.1), (per_peer.0.as_str(), per_peer.1)];
    if !allow(dir, &kinds, at).map_err(|e| RpcError::internal(e.to_string()))? {
        return Err(RpcError::new(fleetlayer_protocol::rpc::code::BUSY, "too many link proofs asked for in an hour"));
    }
    let key = signing_key(k, at).map_err(|e| refused(e.to_string()))?;
    Ok(key.sign(plane::link::DOMAIN_PROOF, &plane::link::proof_payload(&k.id, &ask.peer, ask.role, &t)))
}

/// One step of a guest join (`plane::guest::Step`). Its first step on either side counts toward the guest joins' own
/// limit, after the control plane is checked against the list (a control plane on it in any state is refused). `finish`
/// records a guest and `done` a control plane joined as one, before the answer goes out.
async fn guest_step(
    dir: &Path,
    k: &Keys,
    guests: &Mutex<plane::guest::Guests>,
    step: plane::guest::Step,
    at: i64,
) -> Result<Value, RpcError> {
    use plane::guest::Step;
    let peer = match &step {
        Step::Begin { peer, .. }
        | Step::Answer { peer, .. }
        | Step::Prove { peer, .. }
        | Step::Finish { peer, .. }
        | Step::Done { peer, .. } => peer.clone(),
    };
    let refused = |e: String| {
        log(dir, json!({"event": "refused", "kind": "guest", "peer": peer, "why": e}));
        RpcError::refused(e)
    };
    may_join(dir, &k.id, &peer, at).map_err(|e| refused(e.to_string()))?;
    // Answered only through a door open on this signer, whatever the control plane's database says.
    if let Step::Answer { door, .. } = &step {
        door_open(dir, door).map_err(|e| refused(e.to_string()))?;
    }
    let busy = |what: String| {
        log(dir, json!({"event": "refused", "kind": "guest", "peer": peer, "why": "rate limit", "pool": what}));
        RpcError::new(fleetlayer_protocol::rpc::code::BUSY, what)
    };
    let kinds: &[(&str, usize)] = match step {
        Step::Begin { .. } => &[("guest_begin", GUEST_JOINS_PER_HOUR)],
        Step::Answer { .. } => &[("guest_answer", GUEST_ANSWERS_PER_HOUR)],
        _ => &[],
    };
    if !kinds.is_empty() && !allow(dir, kinds, at).map_err(|e| RpcError::internal(e.to_string()))? {
        return Err(busy(format!("{} guest joins answered or begun in an hour", kinds[0].1)));
    }
    let own = card(k, at).map_err(|e| RpcError::refused(e.to_string()))?;
    let key = signing_key(k, at).map_err(|e| RpcError::refused(e.to_string()))?;
    let finish = matches!(step, Step::Finish { .. });
    let done = guests.lock().await.step(&k.id, &own, &key, step, at).map_err(refused)?;
    // The guest-join pool is spent only once a guest's proof has checked out: planes that answer and never prove, or
    // prove wrongly, can't use it up. Past it, the proof just signed is dropped and nothing is recorded.
    if finish
        && !allow(dir, &[("guest_join", GUEST_JOINS_PER_HOUR)], at).map_err(|e| RpcError::internal(e.to_string()))?
    {
        return Err(busy(format!("{GUEST_JOINS_PER_HOUR} guest joins in an hour: the guest pool is dry")));
    }
    if let Some((peer, role, t)) = &done.record {
        let state = if *role == plane::join::Role::Inviter { PeerState::Guest } else { PeerState::Joined };
        record(dir, &k.id, peer, *role, t, state.clone(), done.about.clone(), at)
            .map_err(|e| refused(e.to_string()))?;
        log(dir, json!({"event": "signed", "kind": "guest", "peer": peer, "state": state}));
    }
    Ok(done.answer)
}

/// One step of a join (`plane::join::Step`). A join's first step on either side (`begin`, `answer`) counts toward the
/// limit of 5 an hour; `begin` and `reveal` refuse a control plane already on the list. A step that ends with a proof
/// records the join on the list, pending, before the proof goes out.
async fn join_step(
    dir: &Path,
    k: &Keys,
    joins: &Mutex<plane::join::Joins>,
    step: plane::join::Step,
    at: i64,
) -> Result<Value, RpcError> {
    use plane::join::Step;
    let refused = |e: String, peer: &str| {
        log(dir, json!({"event": "refused", "kind": "join", "peer": peer, "why": e}));
        RpcError::refused(e)
    };
    let peer = match &step {
        Step::Begin { peer, .. } | Step::Reveal { peer, .. } | Step::Finish { peer, .. } => peer.clone(),
        Step::Answer { .. } => String::new(),
    };
    if matches!(step, Step::Begin { .. } | Step::Reveal { .. } | Step::Finish { .. }) {
        may_join(dir, &k.id, &peer, at).map_err(|e| refused(e.to_string(), &peer))?;
    }
    note_unfinished(dir, joins, at).await;
    let kinds: &[(&str, usize)] = match step {
        Step::Begin { .. } => &[("join", JOINS_PER_HOUR)],
        Step::Answer { .. } => &[("join", JOINS_PER_HOUR), ("answer", ANSWERS_PER_HOUR)],
        _ => &[],
    };
    if !kinds.is_empty() && !allow(dir, kinds, at).map_err(|e| RpcError::internal(e.to_string()))? {
        log(dir, json!({"event": "refused", "kind": "join", "peer": peer, "why": "rate limit"}));
        return Err(RpcError::new(
            fleetlayer_protocol::rpc::code::BUSY,
            format!("more than {JOINS_PER_HOUR} joins started in an hour"),
        ));
    }
    let own = card(k, at).map_err(|e| RpcError::refused(e.to_string()))?;
    let key = signing_key(k, at).map_err(|e| RpcError::refused(e.to_string()))?;
    let done = joins.lock().await.step(&k.id, &own, &key, step, at).map_err(|e| refused(e, &peer))?;
    if let Some((peer, role, t)) = &done.record {
        record_pending(dir, &k.id, peer, *role, t, at).map_err(|e| refused(e.to_string(), peer))?;
        log(dir, json!({"event": "signed", "kind": "join", "peer": peer, "role": role}));
        tracing::warn!(peer = %peer, "a join with a new control plane: pending until a person confirms it here");
    }
    Ok(done.answer)
}

/// Count answered joins that expired unfinished: each is a guess at the codes someone could have made and dropped. The
/// total goes in `unfinished.json` (`peers` shows it) and each one in the log.
async fn note_unfinished(dir: &Path, joins: &Mutex<plane::join::Joins>, at: i64) {
    let n = joins.lock().await.unfinished(at);
    record_unfinished(dir, n, at);
}

fn record_unfinished(dir: &Path, n: usize, at: i64) {
    if n == 0 {
        return;
    }
    log(dir, json!({"event": "unfinished", "kind": "join", "count": n}));
    tracing::warn!(count = n, "answered joins expired without a finish");
    let path = dir.join("unfinished.json");
    let written = lock(dir).and_then(|_lock| {
        let total = unfinished_total(dir) + n as u64;
        write_private(&path, &serde_json::to_vec(&json!({"total": total, "last": at}))?, false)?;
        Ok(())
    });
    if let Err(e) = written {
        tracing::warn!("recording unfinished joins: {e}");
    }
}

/// How many answered joins have expired unfinished on this signer, ever.
fn unfinished_total(dir: &Path) -> u64 {
    std::fs::read(dir.join("unfinished.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v["total"].as_u64())
        .unwrap_or(0)
}

/// Signatures of each kind in the last hour, kept on disk (`limits.json`) so a restart doesn't reset them.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Limits {
    #[serde(default)]
    times: std::collections::BTreeMap<String, Vec<i64>>,
}

/// Whether one more signature of each of `kinds` is allowed at `at` under its limit an hour, counting them if so. A
/// kind is `card`, `join`, `link` or `link:<plane ID>` (callers check the control plane ID first); one starting `day:`
/// is limited per day instead. A limits file that can't be read refuses everything until someone looks at it.
fn allow(dir: &Path, kinds: &[(&str, usize)], at: i64) -> anyhow::Result<bool> {
    let _lock = lock(dir)?;
    let path = dir.join("limits.json");
    let mut l: Limits = match std::fs::read(&path) {
        Ok(b) => serde_json::from_slice(&b)
            .map_err(|e| anyhow::anyhow!("{} can't be read ({e}): fix or remove it", path.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Limits::default(),
        Err(e) => return Err(e.into()),
    };
    for (k, v) in l.times.iter_mut() {
        let window = if k.starts_with("day:") { 86_400 } else { 3600 };
        v.retain(|t| at - *t < window);
    }
    l.times.retain(|_, v| !v.is_empty());
    if kinds.iter().any(|(k, limit)| l.times.get(*k).map_or(0, Vec::len) >= *limit) {
        write_private(&path, &serde_json::to_vec(&l)?, false)?;
        return Ok(false);
    }
    for (k, _) in kinds {
        l.times.entry((*k).to_string()).or_default().push(at);
    }
    write_private(&path, &serde_json::to_vec(&l)?, false)?;
    Ok(true)
}

#[derive(Default)]
struct Signer {
    dir: Mutex<Option<PathBuf>>,
    /// Joins between their steps (the commit-reveal the signer runs itself).
    joins: Mutex<plane::join::Joins>,
    /// Guest joins between their steps.
    guests: Mutex<plane::guest::Guests>,
    /// Who may promote a guest from a device (`promote_approvers`): None, only the command promotes.
    approvers: Mutex<Option<promote::Approvers>>,
    /// Promotions waiting for their approval.
    challenges: Mutex<promote::Challenges>,
    /// Set to wait for its owner's recovery key (`await_init`).
    await_init: std::sync::atomic::AtomicBool,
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
    promote_approvers: Option<promote::Approvers>,
    /// Start with no keys and make them when the control plane passes on the owner's recovery key
    /// (`_fleetlayer.dev/plane/init`). Only for a signer nobody sets up by hand: a hosted cell's.
    #[serde(default)]
    await_init: bool,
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
                if c.await_init && !keys_path(&dir).exists() {
                    tracing::info!("no keys yet: waiting for the owner's recovery key (await_init)");
                } else {
                    load(&dir).map_err(|e| RpcError::invalid_params(e.to_string()))?;
                }
                self.0.await_init.store(c.await_init, std::sync::atomic::Ordering::SeqCst);
                if let Some(a) = &c.promote_approvers {
                    a.check().map_err(RpcError::invalid_params)?;
                    let keys: Vec<&str> = a.keys.iter().map(|k| k.id.as_str()).collect();
                    tracing::info!(issuer = %a.issuer, ?keys, "guests may be promoted from these approver devices");
                }
                *self.0.approvers.lock().await = c.promote_approvers;
                *self.0.dir.lock().await = Some(dir);
                let meta = PluginMeta::new(Roles::default());
                answer(&InitializeResponse {
                    protocol_version: fleetlayer_protocol::ACP_PROTOCOL,
                    agent_capabilities: Capabilities {
                        meta: Some(ext::meta_with(meta_key::PLUGIN, &meta)),
                        ..Default::default()
                    },
                    agent_info: Some(Implementation {
                        name: "fleetlayer-plane-signer".into(),
                        title: Some("Control plane signer".into()),
                        version: env!("CARGO_PKG_VERSION").into(),
                    }),
                    auth_methods: vec![],
                })
            }
            ext::method::PING => Ok(json!({})),
            ext::method::PLANE_INIT => {
                if !self.0.await_init.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(RpcError::refused(
                        "this signer is set up by hand (fleetlayer-plane-signer init): it takes no recovery key from \
                         the control plane",
                    ));
                }
                let Some(dir) = self.0.dir.lock().await.clone() else {
                    return Err(RpcError::refused("the signer isn't set up"));
                };
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Ask {
                    recovery_public: String,
                }
                let ask: Ask = serde_json::from_value(p).map_err(RpcError::invalid_params)?;
                let recovery = plane::public_from_b64(&ask.recovery_public).map_err(RpcError::invalid_params)?;
                let _held = self.0.dir.lock().await;
                match init_for_owner(&dir, &recovery).map_err(|e| RpcError::internal(e.to_string()))? {
                    Ok(id) => Ok(json!({"plane": id})),
                    Err(why) => {
                        log(&dir, json!({"event": "refused", "kind": "init", "why": why}));
                        Err(RpcError::refused(why))
                    }
                }
            }
            ext::method::PLANE_STORAGE_KEY => {
                let Some(dir) = self.0.dir.lock().await.clone() else {
                    return Err(RpcError::refused("the signer isn't set up"));
                };
                #[derive(Deserialize)]
                struct Ask {
                    purpose: String,
                    to: String,
                }
                let ask: Ask = serde_json::from_value(p).map_err(RpcError::invalid_params)?;
                let _held = self.0.dir.lock().await;
                storage::answer(&dir, &ask.purpose, &ask.to)
            }
            ext::method::PLANE_CARD => {
                let Some(dir) = self.0.dir.lock().await.clone() else {
                    return Err(RpcError::refused("the signer isn't set up"));
                };
                if !keys_path(&dir).exists() {
                    return Err(RpcError::refused("waiting for its owner: the control plane has no keys yet"));
                }
                let at = now();
                let _held = self.0.dir.lock().await;
                if !allow(&dir, &[("card", CARDS_PER_HOUR)], at).map_err(|e| RpcError::internal(e.to_string()))? {
                    log(&dir, json!({"event": "refused", "kind": "card", "why": "rate limit"}));
                    return Err(RpcError::new(
                        fleetlayer_protocol::rpc::code::BUSY,
                        format!("more than {CARDS_PER_HOUR} cards asked for in an hour"),
                    ));
                }
                let _lock = lock(&dir).map_err(|e| RpcError::internal(e.to_string()))?;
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
            ext::method::PLANE_JOIN => {
                let Some(dir) = self.0.dir.lock().await.clone() else {
                    return Err(RpcError::refused("the signer isn't set up"));
                };
                let at = now();
                let k = load(&dir).map_err(|e| RpcError::internal(e.to_string()))?;
                // Guest joins and their forgetting travel as join steps with their own tags.
                match p["step"].as_str().unwrap_or_default() {
                    // The control plane may close a door (narrowing), never open one.
                    "door_close" => {
                        let door = p["door"].as_str().unwrap_or_default();
                        set_door(&dir, door, false, "the control plane", at)
                            .map_err(|e| RpcError::refused(e.to_string()))?;
                        Ok(json!({}))
                    }
                    "doors" => {
                        let d = load_doors(&dir).map_err(|e| RpcError::internal(e.to_string()))?;
                        Ok(json!({"doors": d.doors.keys().collect::<Vec<_>>()}))
                    }
                    // A promotion from the person's device: the signer checks the approval itself (promote.rs).
                    "promote_challenge" => {
                        let peer = p["peer"].as_str().unwrap_or_default();
                        let approvers = self.0.approvers.lock().await.clone();
                        let mut challenges = self.0.challenges.lock().await;
                        promote::challenge(&dir, &k.id, approvers.as_ref(), &mut challenges, peer, at)
                    }
                    "promote_approved" => {
                        let peer = p["peer"].as_str().unwrap_or_default().to_string();
                        let challenge = p["challenge"].as_str().unwrap_or_default().to_string();
                        let approval: promote::Approval =
                            serde_json::from_value(p["approval"].clone()).map_err(RpcError::invalid_params)?;
                        let approvers = self.0.approvers.lock().await.clone();
                        promote::approved(&dir, approvers.as_ref(), &self.0.challenges, &peer, &challenge, approval, at)
                            .await
                    }
                    // The control plane may demote a collaborator (narrowing); it promotes only with the person's
                    // device approval, checked here.
                    "collaborator_demote" => {
                        let peer = p["peer"].as_str().unwrap_or_default();
                        demote(&dir, peer, "the control plane", at).map_err(|e| RpcError::refused(e.to_string()))?;
                        Ok(json!({}))
                    }
                    "guest_forget" => {
                        let peer = p["peer"].as_str().unwrap_or_default();
                        let keep_out = p["keep_out"].as_bool().unwrap_or(true);
                        forget_guest(&dir, peer, keep_out, at).map_err(|e| RpcError::refused(e.to_string()))?;
                        Ok(json!({}))
                    }
                    s if s.starts_with("guest_") => {
                        let step: plane::guest::Step = params(p)?;
                        guest_step(&dir, &k, &self.0.guests, step, at).await
                    }
                    _ => {
                        let step: plane::join::Step = params(p)?;
                        join_step(&dir, &k, &self.0.joins, step, at).await
                    }
                }
            }
            ext::method::PLANE_LINK_PROOF => {
                let Some(dir) = self.0.dir.lock().await.clone() else {
                    return Err(RpcError::refused("the signer isn't set up"));
                };
                let ask: LinkAsk = params(p)?;
                if !plane_id_ok(&ask.peer) {
                    return Err(RpcError::invalid_params("the peer isn't a control plane ID"));
                }
                let at = now();
                let _held = self.0.dir.lock().await;
                let k = load(&dir).map_err(|e| RpcError::internal(e.to_string()))?;
                let proof = link_proof(&dir, &k, &ask, at).inspect_err(|e| {
                    log(&dir, json!({"event": "refused", "kind": "link", "peer": ask.peer, "why": e.message}));
                })?;
                log(&dir, json!({"event": "signed", "kind": "link", "peer": ask.peer, "role": ask.role}));
                Ok(json!({"proof": proof}))
            }
            ext::method::PLANE_PEERS => {
                let Some(dir) = self.0.dir.lock().await.clone() else {
                    return Err(RpcError::refused("the signer isn't set up"));
                };
                let peers = load_peers(&dir, now()).map_err(|e| RpcError::internal(e.to_string()))?;
                let k_id = load(&dir).map_err(|e| RpcError::internal(e.to_string()))?.id;
                let list: Vec<Value> = peers
                    .peers
                    .iter()
                    .map(|(id, e)| {
                        let mut v = json!({"peer": id, "state": e.state, "transcript": e.transcript});
                        if let Some(c) = guest_code(&k_id, id, e) {
                            v["code"] = json!(c);
                        }
                        if e.promoted_by.is_some() {
                            v["promotedBy"] = json!(e.promoted_by);
                        }
                        v
                    })
                    .collect();
                Ok(json!({"peers": list}))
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
                .with_ansi(false)
                .with_env_filter(
                    tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
                )
                .init();
            let signer = Arc::new(Signer::default());
            // Answered joins that expire unfinished are counted even when no further step comes.
            let sweeper = signer.clone();
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                    let dir = sweeper.dir.lock().await.clone();
                    if let Some(dir) = dir {
                        note_unfinished(&dir, &sweeper.joins, now()).await;
                    }
                }
            });
            fleetlayer_plugin::serve_stdio(Arc::new(SignerHandler(signer.clone()))).await;
            // Stopping: answered joins still open count as unfinished, so a restart can't hide them.
            let dir = signer.dir.lock().await.clone();
            if let Some(dir) = dir {
                let n = signer.joins.lock().await.close();
                record_unfinished(&dir, n, now());
            }
            Ok(())
        }
        Some(Command::Init { recovery_out }) => {
            let id = init(&dir, &recovery_out)?;
            println!("Control plane {id}: keys made in {}.", dir.display());
            println!(
                "Its recovery key and a revocation of its first key are in {} (readable only by this user). Move \
                 them into your password manager, then shred the file (shred -u): this signer won't show them again.",
                recovery_out.display()
            );
            Ok(())
        }
        Some(Command::Show) => {
            let k = load(&dir)?;
            println!("Control plane {}", k.id);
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
        Some(Command::Peers) => {
            let at = now();
            let us = load(&dir)?.id;
            let peers = load_peers(&dir, at)?;
            if peers.peers.is_empty() {
                println!("No control planes joined.");
            }
            let unfinished = unfinished_total(&dir);
            if unfinished > 0 {
                println!("{unfinished} join(s) answered here but never finished (see signer.log)");
            }
            for (id, e) in &peers.peers {
                match e.state {
                    PeerState::Confirmed => println!("{id}  confirmed"),
                    PeerState::Collaborator => {
                        let since = e
                            .collaborator_since
                            .and_then(|t| jiff::Timestamp::from_second(t).ok())
                            .map(|t| t.to_string())
                            .unwrap_or_default();
                        let by = e
                            .promoted_by
                            .as_deref()
                            .map(|b| format!(", promoted from a device by {b}"))
                            .unwrap_or_default();
                        println!("{id}  a collaborator here (since {since}{by})");
                    }
                    PeerState::Guest | PeerState::Joined => {
                        let left = (GUEST_SECS - (at - e.joined_at)) / 3600;
                        let what = if e.state == PeerState::Guest { "a guest here" } else { "joined as a guest" };
                        let mut about = String::new();
                        if let Some(n) = e.name.as_deref().filter(|n| !n.is_empty()) {
                            about.push_str(&format!(", \"{n}\""));
                        }
                        if let Some((_, d)) = e.door.as_deref().and_then(|d| d.rsplit_once('#')) {
                            about.push_str(&format!(", door {d}"));
                        }
                        if let Some(c) = guest_code(&us, id, e) {
                            about.push_str(&format!(", read-back code: {c}"));
                        }
                        println!("{id}  {what} ({left} h left{about})");
                    }
                    PeerState::Ended => {
                        let left = (ENDED_SECS - (at - e.ended_at.unwrap_or(at))) / 3600;
                        println!("{id}  ended (can join again in {left} h, or after `forget`)");
                    }
                    PeerState::Pending => {
                        let (own, _) = codes(&us, id, e)?;
                        let left = (PENDING_SECS - (at - e.joined_at)) / 60;
                        println!("{id}  pending ({left} min left)  your code: {own}");
                    }
                }
            }
            Ok(())
        }
        Some(Command::Confirm { peer, code }) => {
            let us = load(&dir)?.id;
            confirm(&dir, &us, &peer, &code.join(" "), now())?;
            println!(
                "{peer} is confirmed on this signer. The link starts once the other control plane's admin has typed \
                    your code."
            );
            Ok(())
        }
        Some(Command::Forget { peer }) => {
            forget(&dir, &peer, now())?;
            println!("{peer} is off this signer's list: it signs nothing more for it.");
            Ok(())
        }
        Some(Command::Promote { peer }) => {
            promote(&dir, &peer, now(), None)?;
            println!(
                "{peer} is a collaborator on this signer: it no longer expires. Its control plane sees it within a few \
                 seconds and lets it reach the agents opened to collaborators (`fleetlayer admin peer open`)."
            );
            Ok(())
        }
        Some(Command::Demote { peer }) => {
            demote(&dir, &peer, "the signer's command", now())?;
            println!("{peer} is a guest again on this signer, with 48 hours from now.");
            Ok(())
        }
        Some(Command::Door { action }) => {
            let (door, open) = match &action {
                DoorAction::Open { door } => (door, true),
                DoorAction::Close { door } => (door, false),
            };
            let changed = set_door(&dir, door, open, "the signer's command", now())?;
            match (open, changed) {
                (true, true) => println!(
                    "The door {door} is open on this signer: guest joins through it are answered, with the settings \
                     `fleetlayer admin peer guests open {door}` gave it."
                ),
                (true, false) => println!("The door {door} was open already."),
                (false, true) => println!("The door {door} is closed: no more guests join through it."),
                (false, false) => println!("The door {door} wasn't open."),
            }
            Ok(())
        }
        Some(Command::Doors) => {
            let d = load_doors(&dir)?;
            if d.doors.is_empty() {
                println!("No doors open.");
            }
            for (door, since) in &d.doors {
                let since = jiff::Timestamp::from_second(*since).map(|t| t.to_string()).unwrap_or_default();
                println!("{door}  open since {since}");
            }
            Ok(())
        }
        Some(Command::Approvers { action: ApproversAction::Add { key, issuer, ca_file } }) => {
            let a = promote::Approvers { issuer: issuer.clone(), tenant: String::new(), ca_file, keys: vec![] };
            anyhow::ensure!(promote::address_ok(&issuer), "{issuer} isn't https:// (or http:// to this machine)");
            let pin = promote::fetch(&a, &key).await.map_err(|e| anyhow::anyhow!(e))?;
            println!("{}", promote::add_text(&pin, &issuer)?);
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
    fn a_signer_waiting_for_its_owner_makes_keys_around_the_owners_recovery_key() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("signer");
        let recovery = plane::Key::generate().unwrap();
        let id = init_for_owner(&dir, &recovery.public()).unwrap().unwrap();
        let k = load(&dir).unwrap();
        assert_eq!(plane::plane_id_kit(&plane::public_from_b64(&k.genesis).unwrap(), &recovery.public()), id);
        let c = plane::check_card(&card(&k, now()).unwrap(), now()).expect("it signs its card from then on");
        assert_eq!(c.recovery.as_deref(), Some(plane::RECOVERY_KIT), "the card says the recovery key is the kit's");
        // Again with the same key (an app that died midway): the same plane, the same keys.
        assert_eq!(init_for_owner(&dir, &recovery.public()).unwrap().unwrap(), id);
        assert_eq!(load(&dir).unwrap().genesis, k.genesis);
        // Another key: refused, and nothing changes.
        let other = plane::Key::generate().unwrap();
        assert!(init_for_owner(&dir, &other.public()).unwrap().is_err());
        assert_eq!(load(&dir).unwrap().recovery_hash, k.recovery_hash);
    }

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

    /// Another control plane's keys and card, for the other side of a join.
    struct Other {
        g: plane::Key,
        r: plane::Key,
    }

    impl Other {
        fn new() -> Other {
            Other { g: plane::Key::generate().unwrap(), r: plane::Key::generate().unwrap() }
        }

        fn id(&self) -> String {
            plane::plane_id(&self.g.public(), &self.r.public())
        }

        fn card(&self, at: i64) -> plane::Signed {
            let rh = plane::recovery_hash_b64(&self.r.public());
            let raw = base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, &rh).unwrap();
            let c = plane::Card {
                v: 1,
                id: self.id(),
                genesis: plane::public_b64(&self.g.public()),
                recovery_hash: rh,
                recovery: None,
                history: vec![],
                keys: plane::replay(&self.g.public(), &raw, &[], at).unwrap(),
                issued: at,
                expires: at + plane::CARD_LIFE_SECS,
            };
            self.g.sign(plane::DOMAIN_CARD, &serde_json::to_value(c).unwrap())
        }
    }

    /// Run a whole join between this signer (as `role`, through `join_step`, as the plugin does) and `o`. Returns the
    /// transcript, or the first refusal.
    async fn join_with(
        dir: &Path,
        k: &Keys,
        joins: &Mutex<plane::join::Joins>,
        o: &Other,
        oj: &mut plane::join::Joins,
        role: plane::join::Role,
        at: i64,
    ) -> Result<[u8; 32], String> {
        use plane::join::Step;
        let sh = b64(&[4u8; 32]);
        let ours = |step| async { join_step(dir, k, joins, step, at).await.map_err(|e| e.message) };
        let get = |v: &Value, f: &str| v[f].as_str().unwrap_or_default().to_string();
        let signed = |v: &Value, f: &str| serde_json::from_value::<plane::Signed>(v[f].clone()).unwrap();
        let ocard = o.card(at);
        match role {
            plane::join::Role::Joiner => {
                let b = ours(Step::Begin { peer: o.id(), secret_hash: sh.clone() }).await?;
                let a = oj
                    .step(
                        &o.id(),
                        &ocard,
                        &o.g,
                        Step::Answer { commit: get(&b, "commit"), secret_hash: sh.clone() },
                        at,
                    )?
                    .answer;
                let r =
                    ours(Step::Reveal { peer: o.id(), peer_card: signed(&a, "card"), peer_nonce: get(&a, "nonce") })
                        .await?;
                let f = Step::Finish {
                    peer: k.id.clone(),
                    commit: get(&b, "commit"),
                    joiner_nonce: get(&r, "nonce"),
                    joiner_card: signed(&r, "card"),
                    joiner_proof: signed(&r, "proof"),
                };
                Ok(oj.step(&o.id(), &ocard, &o.g, f, at)?.record.unwrap().2)
            }
            plane::join::Role::Inviter => {
                let b = oj
                    .step(&o.id(), &ocard, &o.g, Step::Begin { peer: k.id.clone(), secret_hash: sh.clone() }, at)?
                    .answer;
                let a = ours(Step::Answer { commit: get(&b, "commit"), secret_hash: sh.clone() }).await?;
                let rv =
                    Step::Reveal { peer: k.id.clone(), peer_card: signed(&a, "card"), peer_nonce: get(&a, "nonce") };
                let r = oj.step(&o.id(), &ocard, &o.g, rv, at)?;
                let t = r.record.unwrap().2;
                ours(Step::Finish {
                    peer: o.id(),
                    commit: get(&b, "commit"),
                    joiner_nonce: get(&r.answer, "nonce"),
                    joiner_card: signed(&r.answer, "card"),
                    joiner_proof: signed(&r.answer, "proof"),
                })
                .await?;
                Ok(t)
            }
        }
    }

    /// A join leaves its peer pending on the signer's own list; link proofs are refused until a person types the
    /// other side's code here (`confirm`), which the plugin offers no method for. This side's own code changes
    /// nothing; a wrong code ends the join and keeps the control plane out for a day unless it's forgotten.
    #[tokio::test]
    async fn a_joined_plane_gets_link_proofs_only_once_confirmed_here() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("signer");
        let id = init(&dir, &d.path().join("r.json")).unwrap();
        let k = load(&dir).unwrap();
        let joins = Mutex::new(plane::join::Joins::default());
        let at = now();
        let p = Other::new();
        let peer = p.id();
        let t = join_with(&dir, &k, &joins, &p, &mut Default::default(), plane::join::Role::Joiner, at).await.unwrap();
        assert_eq!(std::fs::metadata(peers_path(&dir)).unwrap().permissions().mode() & 0o777, 0o600);
        let link = LinkAsk { peer: peer.clone(), role: plane::link::Role::Dialler, transcript: b64(&[6u8; 32]) };
        assert!(link_proof(&dir, &k, &link, at).unwrap_err().to_string().contains("isn't a control plane confirmed"));
        // A second join with the same plane, while one is pending, is refused before anything is made.
        let again = join_with(&dir, &k, &joins, &p, &mut Default::default(), plane::join::Role::Joiner, at).await;
        assert!(again.unwrap_err().contains("pending join"));

        // This side's own code is refused and changes nothing; the other side's confirms.
        let (own_code, theirs) = codes(&id, &peer, &load_peers(&dir, at).unwrap().peers[&peer]).unwrap();
        assert_eq!(own_code, plane::join::code(plane::join::Role::Joiner, &peer, &id, &t));
        assert!(confirm(&dir, &id, &peer, &own_code, at).unwrap_err().to_string().contains("own code"));
        assert!(link_proof(&dir, &k, &link, at).is_err());
        confirm(&dir, &id, &peer, &theirs.to_uppercase(), at).unwrap();
        let lp = link_proof(&dir, &k, &link, at).unwrap();
        // This side joined, so it dials: a proof as the acceptor is refused.
        let wrong = LinkAsk {
            role: plane::link::Role::Acceptor,
            ..LinkAsk { peer: peer.clone(), role: plane::link::Role::Dialler, transcript: b64(&[6u8; 32]) }
        };
        assert!(link_proof(&dir, &k, &wrong, at).unwrap_err().to_string().contains("can't be the link's acceptor"));
        let own = plane::check_card(&card(&k, at).unwrap(), at).unwrap();
        plane::link::check_proof(&own, &lp, &peer, plane::link::Role::Dialler, &[6u8; 32], at).unwrap();
        forget(&dir, &peer, at).unwrap();
        assert!(link_proof(&dir, &k, &link, at).is_err(), "forgotten");

        // A wrong code ends a join and keeps its plane out for a day, or until it's forgotten.
        let q = Other::new();
        join_with(&dir, &k, &joins, &q, &mut Default::default(), plane::join::Role::Inviter, at).await.unwrap();
        assert!(confirm(&dir, &id, &q.id(), "zoo zoo zoo zoo", at).unwrap_err().to_string().contains("ended"));
        let e = &load_peers(&dir, at).unwrap().peers[&q.id()];
        assert_eq!((e.state.clone(), e.wrong_codes), (PeerState::Ended, 1));
        let blocked = join_with(&dir, &k, &joins, &q, &mut Default::default(), plane::join::Role::Inviter, at).await;
        assert!(blocked.unwrap_err().contains("ended in the last day"));
        assert!(!load_peers(&dir, at + ENDED_SECS).unwrap().peers.contains_key(&q.id()), "a day later");
        // A pending join past its hour ends the same way.
        let r = Other::new();
        join_with(&dir, &k, &joins, &r, &mut Default::default(), plane::join::Role::Joiner, at).await.unwrap();
        assert_eq!(load_peers(&dir, at + PENDING_SECS).unwrap().peers[&r.id()].state, PeerState::Ended);
    }

    /// The control plane can't steer a join: the signer makes its own nonces, so it refuses a reveal it didn't begin, a
    /// finish for a commitment it never answered or with an opening that doesn't match, and a card for another control
    /// control plane than the one named. Each answer's nonce is fresh.
    #[tokio::test]
    async fn the_control_plane_cant_steer_a_join() {
        use plane::join::Step;
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("signer");
        init(&dir, &d.path().join("r.json")).unwrap();
        let k = load(&dir).unwrap();
        let joins = Mutex::new(plane::join::Joins::default());
        let at = now();
        let (p, c) = (Other::new(), Other::new());
        let sh = b64(&[4u8; 32]);
        let step = |s| async { join_step(&dir, &k, &joins, s, at).await.map_err(|e| e.message) };
        let reveal = Step::Reveal { peer: p.id(), peer_card: p.card(at), peer_nonce: b64(&[1u8; 32]) };
        assert!(step(reveal).await.is_err(), "a reveal it didn't begin");
        let mut oj = plane::join::Joins::default();
        let b = oj
            .step(&p.id(), &p.card(at), &p.g, Step::Begin { peer: k.id.clone(), secret_hash: sh.clone() }, at)
            .unwrap()
            .answer;
        let commit = b["commit"].as_str().unwrap().to_string();
        let finish = |peer: String, card: plane::Signed| Step::Finish {
            peer,
            commit: commit.clone(),
            joiner_nonce: b64(&[2u8; 32]),
            joiner_card: card,
            joiner_proof: p.g.sign(plane::join::DOMAIN_JOIN, &json!({})),
        };
        assert!(step(finish(p.id(), p.card(at))).await.is_err(), "a commitment it never answered");
        let a1 = step(Step::Answer { commit: commit.clone(), secret_hash: sh.clone() }).await.unwrap();
        assert!(step(finish(p.id(), p.card(at))).await.unwrap_err().contains("committed"), "a broken opening");
        let a2 = step(Step::Answer { commit: commit.clone(), secret_hash: sh.clone() }).await.unwrap();
        assert_ne!(a1["nonce"], a2["nonce"], "fresh nonces");
        assert!(step(finish(c.id(), c.card(at))).await.is_err(), "another control plane's card");
        assert!(load_peers(&dir, at).unwrap().peers.is_empty(), "nothing recorded");
    }

    /// The lock: a stale copy can't bring back a peer forgotten meanwhile, because every read-modify-write holds it.
    /// A guest join through `guest_step` (this signer the inviter): the guest gets accept-side link proofs only, under the
    /// guests' own limits, can't start a coded join, and ends after 48 hours or when the control plane forgets it.
    #[tokio::test]
    async fn a_guest_gets_accepted_links_only_and_ends_after_two_days() {
        use plane::guest::Step;
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("signer");
        init(&dir, &d.path().join("r.json")).unwrap();
        let k = load(&dir).unwrap();
        let guests = Mutex::new(plane::guest::Guests::default());
        let at = now();
        let o = Other::new();
        let ocard = o.card(at);
        let mut og = plane::guest::Guests::default();
        let door = plane::guest::door_address("wss://fleet.example.com/v1/peer/guest", "cigen");
        // Answered only through a door open on this signer, opened by its command.
        let ask = |x: &Other| Step::Answer {
            peer: x.id(),
            door: door.clone(),
            name: String::new(),
            peer_card: x.card(at),
            peer_nonce: b64(&[9u8; 32]),
        };
        let e = guest_step(&dir, &k, &guests, ask(&Other::new()), at).await.unwrap_err();
        assert!(e.message.contains("isn't open on this control plane's signer"), "{e:?}");
        assert!(set_door(&dir, "cigen", true, "test", at).unwrap());
        assert!(!set_door(&dir, "cigen", true, "test", at).unwrap(), "open already");
        assert!(set_door(&dir, "Cigen", true, "test", at).is_err());
        // Planes that are answered and never prove don't spend the guest-join pool (5 an hour).
        for _ in 0..GUEST_JOINS_PER_HOUR + 1 {
            let x = Other::new();
            let ask = Step::Answer {
                peer: x.id(),
                door: door.clone(),
                name: String::new(),
                peer_card: x.card(at),
                peer_nonce: b64(&[9u8; 32]),
            };
            guest_step(&dir, &k, &guests, ask, at).await.unwrap();
        }
        let b = og
            .step(
                &o.id(),
                &ocard,
                &o.g,
                Step::Begin { peer: k.id.clone(), door: door.clone(), name: "amber".into() },
                at,
            )
            .unwrap();
        let ask = Step::Answer {
            peer: o.id(),
            door: door.clone(),
            name: "amber".into(),
            peer_card: serde_json::from_value(b.answer["card"].clone()).unwrap(),
            peer_nonce: b.answer["nonce"].as_str().unwrap().into(),
        };
        let a = guest_step(&dir, &k, &guests, ask, at).await.unwrap();
        let p = og
            .step(
                &o.id(),
                &ocard,
                &o.g,
                Step::Prove {
                    peer: k.id.clone(),
                    peer_card: serde_json::from_value(a["card"].clone()).unwrap(),
                    peer_nonce: a["nonce"].as_str().unwrap().into(),
                },
                at,
            )
            .unwrap();
        let proof = serde_json::from_value(p.answer["proof"].clone()).unwrap();
        guest_step(&dir, &k, &guests, Step::Finish { peer: o.id(), proof }, at).await.unwrap();
        assert_eq!(load_peers(&dir, at).unwrap().peers[&o.id()].state, PeerState::Guest);

        // Accepted only, four an hour for this plane, counted only once the entry checks out.
        let ask = |role| LinkAsk { peer: o.id(), role, transcript: b64(&[6u8; 32]) };
        let e = link_proof(&dir, &k, &ask(plane::link::Role::Dialler), at).unwrap_err();
        assert!(e.message.contains("can't be the link's dialler"), "{}", e.message);
        for _ in 0..GUEST_LINKS_PER_PEER_HOUR {
            link_proof(&dir, &k, &ask(plane::link::Role::Acceptor), at).unwrap();
        }
        let e = link_proof(&dir, &k, &ask(plane::link::Role::Acceptor), at).unwrap_err();
        assert_eq!(e.code, fleetlayer_protocol::rpc::code::BUSY);
        // A plane nobody knows is refused without using up anyone's limits.
        let stranger =
            LinkAsk { peer: Other::new().id(), role: plane::link::Role::Acceptor, transcript: b64(&[6u8; 32]) };
        assert!(link_proof(&dir, &k, &stranger, at).unwrap_err().message.contains("isn't a control plane confirmed"));

        // A guest can't start a coded join (or another guest join) while it's on the list.
        let joins = Mutex::new(plane::join::Joins::default());
        let again = join_with(&dir, &k, &joins, &o, &mut Default::default(), plane::join::Role::Inviter, at).await;
        assert!(again.unwrap_err().contains("joined as a guest already"));

        // Two days on, it's ended on this signer's own clock.
        let later = at + GUEST_SECS;
        assert_eq!(load_peers(&dir, later).unwrap().peers[&o.id()].state, PeerState::Ended);
        assert!(link_proof(&dir, &k, &ask(plane::link::Role::Acceptor), later).is_err());

        // The control plane forgets a guest, never a confirmed plane.
        let q = Other::new();
        record(&dir, &k.id, &q.id(), plane::join::Role::Inviter, &[1u8; 32], PeerState::Guest, None, at).unwrap();
        forget_guest(&dir, &q.id(), true, at).unwrap();
        assert_eq!(load_peers(&dir, at).unwrap().peers[&q.id()].state, PeerState::Ended);
        // Our own failure right after a join leaves no tombstone; later, or keeping it out, it does.
        let u = Other::new();
        record(&dir, &k.id, &u.id(), plane::join::Role::Inviter, &[3u8; 32], PeerState::Guest, None, at).unwrap();
        forget_guest(&dir, &u.id(), false, at + 10).unwrap();
        assert!(!load_peers(&dir, at).unwrap().peers.contains_key(&u.id()));
        record(&dir, &k.id, &u.id(), plane::join::Role::Inviter, &[3u8; 32], PeerState::Guest, None, at).unwrap();
        forget_guest(&dir, &u.id(), false, at + plane::guest::STEP_SECS).unwrap();
        assert_eq!(load_peers(&dir, at + plane::guest::STEP_SECS).unwrap().peers[&u.id()].state, PeerState::Ended);
        let r = Other::new();
        record(&dir, &k.id, &r.id(), plane::join::Role::Inviter, &[2u8; 32], PeerState::Confirmed, None, at).unwrap();
        assert!(forget_guest(&dir, &r.id(), true, at).unwrap_err().to_string().contains("isn't a guest"));
    }

    /// A door closed (by the control plane or the command) stops answers through it; nothing but the command opens one.
    #[tokio::test]
    async fn a_closed_door_answers_nobody() {
        use plane::guest::Step;
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("signer");
        init(&dir, &d.path().join("r.json")).unwrap();
        let k = load(&dir).unwrap();
        let guests = Mutex::new(plane::guest::Guests::default());
        let at = now();
        let door = plane::guest::door_address("wss://fleet.example.com/v1/peer/guest", "cigen");
        let ask = |x: &Other| Step::Answer {
            peer: x.id(),
            door: door.clone(),
            name: String::new(),
            peer_card: x.card(at),
            peer_nonce: b64(&[9u8; 32]),
        };
        set_door(&dir, "cigen", true, "test", at).unwrap();
        guest_step(&dir, &k, &guests, ask(&Other::new()), at).await.unwrap();
        // Another door's name in the address doesn't count.
        let other = plane::guest::door_address("wss://fleet.example.com/v1/peer/guest", "other");
        let x = Other::new();
        let wrong = Step::Answer {
            peer: x.id(),
            door: other,
            name: String::new(),
            peer_card: x.card(at),
            peer_nonce: b64(&[9; 32]),
        };
        assert!(guest_step(&dir, &k, &guests, wrong, at).await.is_err());
        assert!(set_door(&dir, "cigen", false, "the control plane", at).unwrap());
        let e = guest_step(&dir, &k, &guests, ask(&Other::new()), at).await.unwrap_err();
        assert!(e.message.contains("isn't open"), "{e:?}");
        assert!(load_doors(&dir).unwrap().doors.is_empty());
    }

    #[test]
    fn the_state_lock_is_exclusive() {
        let d = tempfile::tempdir().unwrap();
        let held = lock(d.path()).unwrap();
        let other = std::fs::OpenOptions::new().write(true).open(d.path().join("lock")).unwrap();
        assert!(matches!(other.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
        drop(held);
        assert!(other.try_lock().is_ok());
    }

    /// Limits are per kind, per hour, and kept on disk: a restart (a fresh read) still counts them.
    #[test]
    fn rate_limits_survive_a_restart() {
        let d = tempfile::tempdir().unwrap();
        let at = 1_800_000_000;
        for _ in 0..JOINS_PER_HOUR {
            assert!(allow(d.path(), &[("join", JOINS_PER_HOUR)], at).unwrap());
        }
        assert!(!allow(d.path(), &[("join", JOINS_PER_HOUR)], at + 10).unwrap());
        assert!(allow(d.path(), &[("card", CARDS_PER_HOUR)], at + 10).unwrap(), "another kind");
        assert!(allow(d.path(), &[("join", JOINS_PER_HOUR)], at + 3600).unwrap(), "an hour later");
        // Both a per-peer and an overall limit: hitting either refuses, and counts nothing.
        for _ in 0..LINKS_PER_PEER_HOUR {
            assert!(allow(d.path(), &[("link", LINKS_PER_HOUR), ("link:a", LINKS_PER_PEER_HOUR)], at).unwrap());
        }
        assert!(!allow(d.path(), &[("link", LINKS_PER_HOUR), ("link:a", LINKS_PER_PEER_HOUR)], at).unwrap());
        assert!(allow(d.path(), &[("link", LINKS_PER_HOUR), ("link:b", LINKS_PER_PEER_HOUR)], at).unwrap());
        // A limits file that can't be read refuses (fails closed) rather than starting over.
        std::fs::write(d.path().join("limits.json"), "not json").unwrap();
        assert!(allow(d.path(), &[("card", CARDS_PER_HOUR)], at).is_err());
    }

    /// Only `promote` makes a collaborator, of a guest alone and at most five; a collaborator never expires, links as
    /// the acceptor under its own limits, passes no confirmed check, and the control plane may demote or forget it but
    /// has no step that promotes.
    #[tokio::test]
    async fn only_the_signers_command_promotes_a_guest() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("signer");
        init(&dir, &d.path().join("r.json")).unwrap();
        let k = load(&dir).unwrap();
        let at = now();
        let add = |state: PeerState, role, n: u8| {
            let o = Other::new();
            record(&dir, &k.id, &o.id(), role, &[n; 32], state, None, at).unwrap();
            o.id()
        };
        use plane::join::Role::{Inviter, Joiner};
        for (state, role, n) in
            [(PeerState::Pending, Inviter, 1), (PeerState::Confirmed, Inviter, 2), (PeerState::Joined, Joiner, 3)]
        {
            let id = add(state.clone(), role, n);
            assert!(promote(&dir, &id, at, None).unwrap_err().to_string().contains("isn't a guest here"), "{state:?}");
        }
        assert!(promote(&dir, &Other::new().id(), at, None).is_err(), "not on the list");
        let guest = add(PeerState::Guest, Inviter, 10);
        promote(&dir, &guest, at, None).unwrap();
        let e = &load_peers(&dir, at).unwrap().peers[&guest];
        assert_eq!((e.state.clone(), e.collaborator_since), (PeerState::Collaborator, Some(at)));
        assert!(e.confirmed_at.is_none(), "never confirmed");
        assert!(promote(&dir, &guest, at, None).is_err(), "once");
        // Past its 48 hours it's still there.
        let later = at + GUEST_SECS + 3600;
        assert_eq!(load_peers(&dir, later).unwrap().peers[&guest].state, PeerState::Collaborator);
        // Links: accepted only, under the collaborators' own limit.
        let ask = |role| LinkAsk { peer: guest.clone(), role, transcript: b64(&[6u8; 32]) };
        assert!(link_proof(&dir, &k, &ask(plane::link::Role::Dialler), later).is_err());
        for _ in 0..COLLABORATOR_LINKS_PER_PEER_HOUR {
            link_proof(&dir, &k, &ask(plane::link::Role::Acceptor), later).unwrap();
        }
        let e = link_proof(&dir, &k, &ask(plane::link::Role::Acceptor), later).unwrap_err();
        assert_eq!(e.code, fleetlayer_protocol::rpc::code::BUSY);
        // Five at once.
        for n in 0..(MAX_COLLABORATORS as u8 - 1) {
            let g = add(PeerState::Guest, Inviter, 20 + n);
            promote(&dir, &g, at, None).unwrap();
        }
        let sixth = add(PeerState::Guest, Inviter, 40);
        assert!(promote(&dir, &sixth, at, None).unwrap_err().to_string().contains("most at once"));
        // Demoted: a guest again, its 48 hours from now; then one more fits.
        demote(&dir, &guest, "test", at + 100).unwrap();
        let e = &load_peers(&dir, at + 100).unwrap().peers[&guest];
        assert_eq!((e.state.clone(), e.joined_at, e.collaborator_since), (PeerState::Guest, at + 100, None));
        assert!(demote(&dir, &guest, "test", at + 100).is_err(), "not a collaborator now");
        promote(&dir, &sixth, at + 100, None).unwrap();
        // The control plane may forget a collaborator.
        forget_guest(&dir, &sixth, true, at + 200).unwrap();
        assert_eq!(load_peers(&dir, at + 200).unwrap().peers[&sixth].state, PeerState::Ended);
        // And the plugin has no step that promotes: an unknown step is read as a coded join step and refused.
        let signer = Arc::new(Signer::default());
        *signer.dir.lock().await = Some(dir.clone());
        let s = Arc::new(SignerHandler(signer));
        let (a_end, _b_end) = tokio::io::duplex(1024);
        let (r, w) = tokio::io::split(a_end);
        let (peer, _task) = fleetlayer_plugin::connect(r, w, s.clone());
        let g = add(PeerState::Guest, Inviter, 50);
        for step in ["collaborator_promote", "promote"] {
            let r = s.request(&peer, ext::method::PLANE_JOIN, json!({"step": step, "peer": g})).await;
            assert!(r.is_err(), "{step}");
        }
        assert_eq!(load_peers(&dir, at).unwrap().peers[&g].state, PeerState::Guest);
        let r = s.request(&peer, ext::method::PLANE_JOIN, json!({"step": "collaborator_demote", "peer": g})).await;
        assert!(r.unwrap_err().message.contains("isn't a collaborator"), "demote takes only a collaborator");
    }
}
