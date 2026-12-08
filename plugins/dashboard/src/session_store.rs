//! The dashboard's sign-in sessions, kept in its state directory (`sessions.json`) so a restart or a deploy signs
//! nobody out.
//!
//! - **Only a hash is kept.** A session is filed under the SHA-256 of its ID, never the ID, and its CSRF token is
//!   derived from the ID (`csrf_for`), so the file holds nothing a browser could present. It's written whole (a
//!   temporary file, then a rename), readable by this Unix user only.
//! - **Sliding, with a ceiling.** A session lasts [`IDLE_MS`] after it was last used, renewed on every page (the live
//!   view's poll counts), and never past [`CAP_MS`] after it started, nor past [`CAP_MS`] after the person last used their
//!   passkey: the sign-in service's own session lasts 14 days, and a dashboard session never outlives the sign-in
//!   that vouched for it by more than that. Use is written down at most every [`SAVE_USE_MS`], so the file isn't
//!   rewritten on every request; a restart can forget at most that much of the idle time.
//! - **Nothing here is a decision.** Whether a session's person may still look is asked on each page as before (the
//!   node's access check, a browser key's status), so taking someone's access away still takes effect within a
//!   minute. When the file can't be written (a read-only home), sessions live in memory as they used to, and that's
//!   logged once.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use fleetlayer_oidc::Person;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const HOUR_MS: i64 = 3_600_000;
/// How long a session lasts after it was last used.
pub const IDLE_MS: i64 = 12 * HOUR_MS;
/// The most a session lasts, from its start and from the passkey's use: the sign-in service's session.
pub const CAP_MS: i64 = 14 * 24 * HOUR_MS;
/// How stale the kept "last used" may get before it's written again.
const SAVE_USE_MS: i64 = 5 * 60_000;

pub fn hash(sid: &str) -> String {
    hex::encode(Sha256::digest(sid.as_bytes()))
}

/// A session's CSRF token: from its ID, so it's never stored, and the stored hash doesn't give it away.
pub fn csrf_for(sid: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"fleetlayer-dashboard csrf\0");
    h.update(sid.as_bytes());
    hex::encode(h.finalize())
}

/// One session, as kept. `person` is None for the login key's holder.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<KeptPerson>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_time: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_key: Option<String>,
    pub started_ms: i64,
    pub used_ms: i64,
    /// The `used_ms` last written to the file.
    #[serde(skip)]
    saved_used_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KeptPerson {
    pub sub: String,
    pub tenant: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sid: Option<String>,
}

impl From<&Person> for KeptPerson {
    fn from(p: &Person) -> Self {
        KeptPerson {
            sub: p.sub.clone(),
            tenant: p.tenant.clone(),
            handle: p.handle.clone(),
            name: p.name.clone(),
            sid: p.sid.clone(),
        }
    }
}

impl From<&KeptPerson> for Person {
    fn from(p: &KeptPerson) -> Self {
        Person {
            sub: p.sub.clone(),
            tenant: p.tenant.clone(),
            handle: p.handle.clone(),
            name: p.name.clone(),
            sid: p.sid.clone(),
        }
    }
}

impl Session {
    pub fn new(person: Option<&Person>, auth_time: Option<i64>, browser_key: Option<String>, now: i64) -> Session {
        Session {
            person: person.map(KeptPerson::from),
            auth_time,
            browser_key,
            started_ms: now,
            used_ms: now,
            saved_used_ms: now,
        }
    }

    /// When it ends, unless it's used again before then.
    pub fn ends_ms(&self) -> i64 {
        let mut end = (self.used_ms + IDLE_MS).min(self.started_ms + CAP_MS);
        if let Some(t) = self.auth_time {
            end = end.min(t.saturating_mul(1000) + CAP_MS);
        }
        end
    }

    pub fn live(&self, now: i64) -> bool {
        now < self.ends_ms()
    }

    pub fn person(&self) -> Option<Person> {
        self.person.as_ref().map(Person::from)
    }
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    /// By the SHA-256 of the session's ID (hex).
    sessions: HashMap<String, Session>,
}

/// The sessions, by the hash of their IDs, and where they're kept (None: memory only, the demo's and tests').
#[derive(Default)]
pub struct Sessions {
    map: HashMap<String, Session>,
    path: Option<PathBuf>,
    warned: AtomicBool,
}

impl Sessions {
    /// The sessions kept in `dir` (created if missing), the ones that have ended left out. A file that can't be read
    /// starts the dashboard with none, and says why.
    pub fn open(dir: &Path, now: i64) -> Sessions {
        let path = dir.join("sessions.json");
        let mut s = Sessions { path: Some(path.clone()), ..Default::default() };
        match std::fs::read(&path) {
            Ok(b) => match serde_json::from_slice::<File>(&b) {
                Ok(f) => {
                    s.map = f
                        .sessions
                        .into_iter()
                        .filter(|(_, x)| x.live(now))
                        .map(|(k, mut x)| {
                            x.saved_used_ms = x.used_ms;
                            (k, x)
                        })
                        .collect();
                }
                Err(e) => tracing::warn!("{} isn't readable, so everyone signs in again: {e}", path.display()),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!("reading {}: {e}; sessions are kept in memory only", path.display()),
        }
        s
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    #[cfg(test)]
    pub fn contains(&self, sid: &str) -> bool {
        self.map.contains_key(&hash(sid))
    }

    pub fn insert(&mut self, sid: &str, session: Session, now: i64) {
        self.map.retain(|_, x| x.live(now));
        self.map.insert(hash(sid), session);
        self.save();
    }

    /// The session for `sid`, if it's still live, renewed as used now.
    pub fn touch(&mut self, sid: &str, now: i64) -> Option<Session> {
        let key = hash(sid);
        let x = self.map.get_mut(&key)?;
        if !x.live(now) {
            self.map.remove(&key);
            self.save();
            return None;
        }
        x.used_ms = now;
        let stale = now - x.saved_used_ms >= SAVE_USE_MS;
        let out = x.clone();
        if stale {
            self.save();
        }
        Some(out)
    }

    pub fn remove(&mut self, sid: &str) -> Option<Session> {
        let x = self.map.remove(&hash(sid));
        if x.is_some() {
            self.save();
        }
        x
    }

    /// Ends every session `keep` says no to; how many ended.
    pub fn retain(&mut self, keep: impl Fn(&Session) -> bool) -> usize {
        let before = self.map.len();
        self.map.retain(|_, x| keep(x));
        let ended = before - self.map.len();
        if ended > 0 {
            self.save();
        }
        ended
    }

    fn save(&mut self) {
        let Some(path) = &self.path else { return };
        let file = File { sessions: self.map.clone() };
        match write(path, &file) {
            Ok(()) => {
                for x in self.map.values_mut() {
                    x.saved_used_ms = x.used_ms;
                }
                self.warned.store(false, Ordering::Relaxed);
            }
            Err(e) => {
                if !self.warned.swap(true, Ordering::Relaxed) {
                    tracing::warn!(
                        "keeping the sign-in sessions in {}: {e:#}; they last until the dashboard restarts",
                        path.display()
                    );
                }
            }
        }
    }
}

/// Written whole or not at all, readable by this Unix user only, in a folder only it may open.
fn write(path: &Path, file: &File) -> anyhow::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        let mut b = std::fs::DirBuilder::new();
        b.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            b.mode(0o700);
        }
        b.create(dir)?;
    }
    let bytes = serde_json::to_vec(file)?;
    let tmp = path.with_extension("json.tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp)?;
    f.write_all(&bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dashboard-sessions-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn alice() -> Person {
        Person { sub: "p_1".into(), tenant: "home".into(), handle: Some("alice".into()), name: None, sid: None }
    }

    #[test]
    fn a_session_outlives_a_restart_and_only_its_hash_is_written() {
        let d = dir("restart");
        let now = 1_800_000_000_000;
        let mut s = Sessions::open(&d, now);
        s.insert("the-secret-id", Session::new(Some(&alice()), Some(now / 1000), None, now), now);
        let text = std::fs::read_to_string(d.join("sessions.json")).unwrap();
        assert!(!text.contains("the-secret-id"), "{text}");
        assert!(!text.contains(&csrf_for("the-secret-id")), "{text}");
        assert!(text.contains(&hash("the-secret-id")), "{text}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(d.join("sessions.json")).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        let mut again = Sessions::open(&d, now + HOUR_MS);
        let x = again.touch("the-secret-id", now + HOUR_MS).expect("kept across the restart");
        assert_eq!(x.person().unwrap(), alice());
        assert!(again.touch("another-id", now + HOUR_MS).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn use_slides_the_session_up_to_its_ceiling() {
        let d = dir("slide");
        let t0 = 1_800_000_000_000;
        let mut s = Sessions::open(&d, t0);
        s.insert("id", Session::new(Some(&alice()), Some(t0 / 1000), None, t0), t0);
        // Used every 11 hours: alive past the first 12, written down along the way.
        let mut t = t0;
        while t + 11 * HOUR_MS < t0 + CAP_MS {
            t += 11 * HOUR_MS;
            assert!(s.touch("id", t).is_some(), "at {}h", (t - t0) / HOUR_MS);
        }
        // A restart remembers the last use.
        let mut after = Sessions::open(&d, t + HOUR_MS);
        assert!(after.touch("id", t + HOUR_MS).is_some());
        // But never past 14 days from the passkey, however it's used.
        assert!(after.touch("id", t0 + CAP_MS).is_none());
        assert_eq!(Sessions::open(&d, t0 + CAP_MS).len(), 0, "and it's gone from the file");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_idle_session_ends_and_an_old_passkey_caps_it() {
        let t0 = 1_800_000_000_000;
        let x = Session::new(Some(&alice()), Some(t0 / 1000), None, t0);
        assert!(x.live(t0 + IDLE_MS - 1));
        assert!(!x.live(t0 + IDLE_MS));
        // A sign-in whose passkey was used 13 days 23 hours ago lasts an hour, not 12.
        let old = Session::new(Some(&alice()), Some((t0 - CAP_MS + HOUR_MS) / 1000), None, t0);
        assert!(old.live(t0 + HOUR_MS - 1));
        assert!(!old.live(t0 + HOUR_MS));
        // The login key's lasts 14 days from its start at most.
        let mut key = Session::new(None, None, None, t0);
        key.used_ms = t0 + CAP_MS - 1;
        assert!(!key.live(t0 + CAP_MS));
    }

    #[test]
    fn ended_sessions_leave_the_file() {
        let d = dir("end");
        let t0 = 1_800_000_000_000;
        let mut s = Sessions::open(&d, t0);
        s.insert("a", Session::new(Some(&alice()), None, None, t0), t0);
        s.insert("b", Session::new(Some(&alice()), None, Some("k1".into()), t0), t0);
        assert!(s.remove("a").is_some());
        assert_eq!(s.retain(|x| x.browser_key.as_deref() != Some("k1")), 1);
        assert_eq!(Sessions::open(&d, t0).len(), 0);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_file_that_cant_be_read_or_written_never_stops_sign_in() {
        let d = dir("broken");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("sessions.json"), b"not json").unwrap();
        let t0 = 1_800_000_000_000;
        let mut s = Sessions::open(&d, t0);
        assert_eq!(s.len(), 0);
        // A folder where the file should be: writes fail, sessions still work in memory.
        std::fs::remove_file(d.join("sessions.json")).unwrap();
        std::fs::create_dir(d.join("sessions.json")).unwrap();
        s.insert("x", Session::new(None, None, None, t0), t0);
        assert!(s.touch("x", t0 + 1).is_some());
        let _ = std::fs::remove_dir_all(&d);
    }
}
