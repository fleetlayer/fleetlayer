//! Everything the sign-in service keeps, in one folder (`dir`, made 0700): `people.json` (each person's passkeys),
//! `keys/signing.pem` (the token-signing key) and `sessions.json` (who is signed in on which browser, by the SHA-256
//! of the cookie). Copy the folder and the settings file to move the service; nothing else holds state.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use webauthn_rs::prelude::{Passkey, Uuid};

/// One passkey, with what the person sees about it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredPasskey {
    pub passkey: Passkey,
    /// The WebAuthn user handle this passkey carries (a recovery adds one with a new handle to the same person).
    pub user_id: Uuid,
    pub added_at: i64,
    #[serde(default)]
    pub last_used_at: Option<i64>,
    /// What the person calls it ("work laptop"), shown on their passkeys page and in their emails.
    #[serde(default)]
    pub name: Option<String>,
    /// Added through an invite to someone this service already knew, or to a workload admin: it signs in, but counts
    /// for nothing an admin vouches with (confirming node keys, step-up approvals, approver devices, the admins list)
    /// until the operator approves it on this machine (`fleetlayer-signin passkeys approve`). The control plane's
    /// invite alone never makes someone's passkey (sc-9080). A passkey added with a held one is held too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub held: bool,
    /// How it was added, for the operator deciding whether to approve a held one ("a recovery invite to t_…").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub how: Option<String>,
}

/// A person's credentials. Who they are and where they belong is the control plane's; this is only how they prove it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Credentials {
    /// The user handle for passkeys they add while signed in.
    pub user_id: Uuid,
    #[serde(default)]
    pub passkeys: Vec<StoredPasskey>,
    /// Accounts at upstream providers that sign them in (their issuer and subject, never an email).
    #[serde(default)]
    pub links: Vec<Link>,
}

/// An upstream identity linked to a person.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Link {
    pub upstream: String,
    pub iss: String,
    pub sub: String,
    pub added_at: i64,
    /// When its groups were last read successfully (step 4b): the grace period and expiry count from here.
    #[serde(default)]
    pub teams_read_at: Option<i64>,
    /// The email the provider last said it verified, given to services that ask for the `email` scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct People {
    /// By person ID (`p_…`).
    #[serde(default)]
    pub people: BTreeMap<String, Credentials>,
}

impl People {
    /// Whether the passkey `id` (`passkeys::id_of`) of `person` may vouch for admin actions: theirs, and not held
    /// (or held and approved by the operator). Unknown counts as held (fails closed).
    /// `dir` is the sign-in folder, where the operator's approvals of held passkeys are (`approved.rs`).
    /// Exactly one passkey anywhere may carry that ID, and it must be this person's: a second registration of
    /// someone's credential ID (a software authenticator picks its own) never borrows their unheld one (sc-9080).
    pub fn vouches(&self, dir: &Path, person: &str, id: Option<&str>) -> bool {
        let Some(id) = id else { return false };
        let mut with_id = self
            .people
            .iter()
            .flat_map(|(p, c)| c.passkeys.iter().map(move |k| (p, k)))
            .filter(|(_, k)| crate::passkeys::id_of(&k.passkey) == id);
        match (with_id.next(), with_id.next()) {
            (Some((p, k)), None) => p == person && (!k.held || crate::approved::approved(dir, person, id)),
            _ => false,
        }
    }

    /// Whether a credential ID is registered here already, to anyone.
    pub fn has_credential(&self, cred_id: &[u8]) -> bool {
        self.people.values().flat_map(|c| &c.passkeys).any(|k| AsRef::<[u8]>::as_ref(k.passkey.cred_id()) == cred_id)
    }
}

/// A browser's sign-in.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub person: String,
    pub created_at: i64,
    pub expires_at: i64,
    /// When they last proved it with a passkey: changes that can't be undone easily ask again after ten minutes.
    #[serde(default)]
    pub verified_at: i64,
    /// The passkey that last verified it (`passkeys::id_of`): removing that passkey ends this session.
    #[serde(default)]
    pub passkey: Option<String>,
    /// Signed in through an upstream provider: the one tenant it signs in for (its ID).
    #[serde(default)]
    pub via_tenant: Option<String>,
    /// The services it signed in to, which are sent a logout when it ends.
    #[serde(default)]
    pub clients: BTreeSet<String>,
    /// Forward-auth cookies it set (their SHA-256): they work while it lasts.
    #[serde(default)]
    pub forward: BTreeSet<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Sessions {
    /// By the SHA-256 of the cookie's value, so the file holds no cookie.
    #[serde(default)]
    pub sessions: BTreeMap<String, Session>,
}

pub struct Store {
    pub dir: PathBuf,
    pub people: Mutex<People>,
    pub sessions: Mutex<Sessions>,
    /// Sign-outs still to deliver to services (`logouts.json`).
    pub logouts: Mutex<crate::logout::Outbox>,
}

/// A clock pinned by `demo`, so its pages show the same dates on every run (for screenshots).
/// In tests it holds for the thread that set it only (each `#[tokio::test]` runs on a thread of its own), so the demo's
/// test never moves the clock under the crate's other tests.
#[cfg(not(test))]
static FROZEN: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
#[cfg(test)]
thread_local! {
    static FROZEN: std::cell::Cell<Option<i64>> = const { std::cell::Cell::new(None) };
}

pub fn freeze(ms: i64) {
    #[cfg(not(test))]
    let _ = FROZEN.set(ms);
    #[cfg(test)]
    FROZEN.with(|f| f.set(Some(ms)));
}

#[cfg(not(test))]
fn frozen() -> Option<i64> {
    FROZEN.get().copied()
}

#[cfg(test)]
fn frozen() -> Option<i64> {
    FROZEN.with(|f| f.get())
}

pub fn now_ms() -> i64 {
    frozen().unwrap_or_else(|| jiff::Timestamp::now().as_millisecond())
}

/// The time zone pages say days in: UTC with a pinned clock (the demo and its screenshots, the same on every
/// machine), this machine's otherwise.
pub fn zone() -> jiff::tz::TimeZone {
    if frozen().is_some() { jiff::tz::TimeZone::UTC } else { jiff::tz::TimeZone::system() }
}

pub fn sha256_hex(s: &str) -> String {
    hex::encode(Sha256::digest(s.as_bytes()))
}

/// Write a file whole or not at all (a temporary file, then a rename), readable by this user only.
pub fn write_private(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let tmp = path.with_extension("tmp");
    {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn read_json<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> anyhow::Result<T> {
    match std::fs::read(path) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| anyhow::anyhow!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(anyhow::anyhow!("{}: {e}", path.display())),
    }
}

impl Store {
    pub fn open(dir: &Path) -> anyhow::Result<Store> {
        std::fs::create_dir_all(dir.join("keys"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let people = read_json(&dir.join("people.json"))?;
        let sessions = read_json(&dir.join("sessions.json"))?;
        let logouts = read_json(&dir.join("logouts.json"))?;
        Ok(Store {
            dir: dir.to_path_buf(),
            people: Mutex::new(people),
            sessions: Mutex::new(sessions),
            logouts: Mutex::new(logouts),
        })
    }

    pub fn save_people(&self, people: &People) -> anyhow::Result<()> {
        write_private(&self.dir.join("people.json"), &serde_json::to_vec_pretty(people)?)
    }

    pub fn save_sessions(&self, sessions: &Sessions) -> anyhow::Result<()> {
        write_private(&self.dir.join("sessions.json"), &serde_json::to_vec_pretty(sessions)?)
    }

    pub fn save_logouts(&self, out: &crate::logout::Outbox) -> anyhow::Result<()> {
        write_private(&self.dir.join("logouts.json"), &serde_json::to_vec_pretty(out)?)
    }

    /// Whether the folder can still be written (for `/healthz`).
    pub fn writable(&self) -> bool {
        let probe = self.dir.join(".probe");
        let ok = std::fs::write(&probe, b"ok").is_ok();
        let _ = std::fs::remove_file(&probe);
        ok
    }
}
