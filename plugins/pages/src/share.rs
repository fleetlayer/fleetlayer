//! Pages shared with anyone who has the link: one unguessable link per page, made and taken back by a person in the
//! page's Share pane, served by the public listener (`public.rs`).
//!
//! Each link is `<public base>/s/<token>/`, the token 32 random bytes in base64url (256 bits). Only the token's
//! SHA-256 is kept, in `shares.json` in the service's state folder, so a copy of that folder doesn't open any page;
//! the link is shown once, when it's made. Every share and unshare is appended to `shares.log` beside it, and the
//! access check that allowed it is in the control plane's audit log.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The longest expiry the pane offers.
pub const MAX_DAYS: u32 = 365;

/// One shared page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Share {
    /// A short ID for the log and the pane (not the token, and no use without it).
    pub id: String,
    /// SHA-256 of the token, hex.
    pub hash: String,
    pub space: String,
    pub folder: String,
    /// Who shared it: `person:<handle>`, or the person's ID.
    pub by: String,
    /// The sharer's ID (the sign-in's `sub`) and tenant: whose `share` on the page keeps the link alive.
    #[serde(default)]
    pub sub: String,
    #[serde(default)]
    pub tenant: String,
    /// When, in seconds since 1970.
    pub at: i64,
    /// When the link stops working, in seconds since 1970; never when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<i64>,
}

impl Share {
    pub fn live(&self, now: i64) -> bool {
        self.expires.is_none_or(|e| now < e)
    }
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    shares: Vec<Share>,
}

pub struct Shares {
    path: PathBuf,
    log: PathBuf,
    /// The public listener's address (`https://share.example.com`), without a trailing slash.
    pub base_url: String,
    list: Mutex<Vec<Share>>,
}

/// Who shares: their name for the log, their ID and tenant.
#[derive(Debug, Clone)]
pub struct Sharer {
    pub by: String,
    pub sub: String,
    pub tenant: String,
}

/// `path` belongs to this service's user and nobody else may write it.
fn private_to_me(path: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::symlink_metadata(path).map_err(|e| anyhow::anyhow!("reading {}: {e}", path.display()))?;
        let me = rustix::process::getuid().as_raw();
        anyhow::ensure!(!m.file_type().is_symlink(), "{} is a symbolic link: use the real path", path.display());
        anyhow::ensure!(
            m.uid() == me,
            "{} belongs to another user (uid {}), so it could add links to any page: it must be this service's own",
            path.display(),
            m.uid()
        );
        anyhow::ensure!(
            m.mode() & 0o022 == 0,
            "{} can be written by others (mode {:o}), so they could add links to any page: chmod go-w it",
            path.display(),
            m.mode() & 0o7777
        );
    }
    Ok(())
}

pub fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

fn hash(token: &str) -> String {
    hex::encode(Sha256::digest(format!("fleetlayer-pages-share-link:{token}").as_bytes()))
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn base64url(b: &[u8]) -> String {
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n =
            (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        let chars = c.len() + 1;
        for i in 0..chars {
            out.push(B64[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

fn random(n: usize) -> Vec<u8> {
    use std::io::Read;
    let mut b = vec![0u8; n];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).expect("reading /dev/urandom");
    b
}

/// A token's shape: 43 base64url characters. Anything else is looked up nowhere.
pub fn valid_token(t: &str) -> bool {
    t.len() == 43 && t.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

/// Written to a fresh temporary file (never through a link planted at its name, never keeping an old file's mode),
/// then moved into place.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    match std::fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600).custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
        }
        let mut f = o.open(&tmp)?;
        std::io::Write::write_all(&mut f, bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

impl Shares {
    /// The shares kept in `state`. A file that can't be read stops the service: dropping it silently would forget
    /// which links exist (they'd stop working, the safe way), but also lose their record.
    pub fn open(state: &Path, base_url: &str) -> anyhow::Result<Shares> {
        std::fs::create_dir_all(state).map_err(|e| anyhow::anyhow!("making {}: {e}", state.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(state, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| anyhow::anyhow!("making {} private: {e}", state.display()))?;
        }
        let path = state.join("shares.json");
        // Whoever can write the file can add a link of their own to any page: only this service's user may.
        private_to_me(state)?;
        if std::fs::symlink_metadata(&path).is_ok() {
            private_to_me(&path)?;
        }
        let list = match std::fs::read(&path) {
            Ok(b) => {
                serde_json::from_slice::<File>(&b)
                    .map_err(|e| anyhow::anyhow!("reading {}: {e}", path.display()))?
                    .shares
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
            Err(e) => anyhow::bail!("reading {}: {e}", path.display()),
        };
        // A record without its sharer's ID (damaged, or written by hand) is never re-checked: drop it, and keep the rest,
        // rather than show the page as shared or refuse the whole file.
        let (list, old): (Vec<Share>, Vec<Share>) = list.into_iter().partition(|s| !s.sub.is_empty());
        let shares = Shares {
            path,
            log: state.join("shares.log"),
            base_url: base_url.trim_end_matches('/').to_string(),
            list: Mutex::new(list),
        };
        if !old.is_empty() {
            let kept = shares.list.lock().unwrap().clone();
            shares.save(&kept)?;
            for o in &old {
                shares.record("unshare", o, "a record without its sharer's ID");
            }
        }
        Ok(shares)
    }

    /// Stops the links that `keep` says no (their folder is gone, their sharer lost the right), recorded `by` that.
    pub fn prune(&self, by: &str, keep: impl Fn(&Share) -> bool) -> anyhow::Result<usize> {
        let mut list = self.list.lock().unwrap();
        let now = now();
        let (kept, gone): (Vec<Share>, Vec<Share>) = list.iter().cloned().partition(|s| s.live(now) && keep(s));
        if gone.is_empty() {
            return Ok(0);
        }
        self.save(&kept)?;
        *list = kept;
        drop(list);
        for g in &gone {
            self.record("unshare", g, by);
        }
        Ok(gone.len())
    }

    /// Every live share.
    pub fn all(&self) -> Vec<Share> {
        let now = now();
        self.list.lock().unwrap().iter().filter(|s| s.live(now)).cloned().collect()
    }

    fn save(&self, list: &[Share]) -> anyhow::Result<()> {
        let bytes = serde_json::to_vec_pretty(&File { shares: list.to_vec() })?;
        write_private(&self.path, &bytes).map_err(|e| anyhow::anyhow!("writing {}: {e}", self.path.display()))
    }

    fn record(&self, action: &str, s: &Share, by: &str) {
        let line = serde_json::json!({
            "at": jiff::Timestamp::now().to_string(),
            "action": action,
            "id": s.id,
            "page": format!("{}/{}", s.space, s.folder),
            "by": by,
            "expires": s.expires.and_then(|e| jiff::Timestamp::from_second(e).ok()).map(|t| t.to_string()),
        });
        let res = (|| {
            let mut o = std::fs::OpenOptions::new();
            o.append(true).create(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
            std::io::Write::write_all(&mut o.open(&self.log)?, format!("{line}\n").as_bytes())
        })();
        if let Err(e) = res {
            tracing::error!("writing {}: {e}", self.log.display());
        }
        tracing::info!(page = %format!("{}/{}", s.space, s.folder), %by, id = %s.id, "{action}");
    }

    /// A new link for the page, replacing any it had (that one stops working). Returns the share and its link.
    pub fn create(
        &self,
        space: &str,
        folder: &str,
        who: &Sharer,
        days: Option<u32>,
    ) -> anyhow::Result<(Share, String)> {
        let by = who.by.as_str();
        let token = base64url(&random(32));
        let at = now();
        let s = Share {
            id: hex::encode(random(6)),
            hash: hash(&token),
            space: space.into(),
            folder: folder.into(),
            by: by.into(),
            sub: who.sub.clone(),
            tenant: who.tenant.clone(),
            at,
            expires: days.map(|d| at + i64::from(d.min(MAX_DAYS)) * 86_400),
        };
        let mut list = self.list.lock().unwrap();
        let mut next: Vec<Share> =
            list.iter().filter(|x| x.live(at) && !(x.space == space && x.folder == folder)).cloned().collect();
        next.push(s.clone());
        self.save(&next)?;
        let replaced: Vec<Share> = list.iter().filter(|x| x.space == space && x.folder == folder).cloned().collect();
        *list = next;
        drop(list);
        for r in &replaced {
            self.record("unshare", r, by);
        }
        self.record("share", &s, by);
        Ok((s, format!("{}/s/{token}/", self.base_url)))
    }

    /// Stops the page's link. Returns the share that was stopped, if there was one.
    pub fn revoke(&self, space: &str, folder: &str, by: &str) -> anyhow::Result<Option<Share>> {
        let mut list = self.list.lock().unwrap();
        let Some(old) = list.iter().find(|x| x.space == space && x.folder == folder).cloned() else { return Ok(None) };
        let next: Vec<Share> = list.iter().filter(|x| !(x.space == space && x.folder == folder)).cloned().collect();
        self.save(&next)?;
        *list = next;
        drop(list);
        self.record("unshare", &old, by);
        Ok(Some(old))
    }

    /// The live share a token opens.
    pub fn find(&self, token: &str) -> Option<Share> {
        if !valid_token(token) {
            return None;
        }
        let h = hash(token);
        let now = now();
        self.list.lock().unwrap().iter().find(|s| s.hash == h && s.live(now)).cloned()
    }

    /// The page's live share.
    pub fn for_page(&self, space: &str, folder: &str) -> Option<Share> {
        let now = now();
        self.list.lock().unwrap().iter().find(|s| s.space == space && s.folder == folder && s.live(now)).cloned()
    }

    /// Whether the state file can still be read: the public listener's health.
    pub fn readable(&self) -> bool {
        match std::fs::metadata(&self.path) {
            Ok(_) => std::fs::read(&self.path).is_ok(),
            Err(e) => e.kind() == std::io::ErrorKind::NotFound && self.path.parent().is_some_and(Path::is_dir),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn alice() -> Sharer {
        Sharer { by: "person:alice".into(), sub: "p_1".into(), tenant: "home".into() }
    }

    #[cfg(unix)]
    #[test]
    fn a_state_folder_or_file_others_can_write_stops_the_service() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        Shares::open(d.path(), "https://share.example.com").unwrap();
        std::fs::write(d.path().join("shares.json"), r#"{"shares":[]}"#).unwrap();
        std::fs::set_permissions(d.path().join("shares.json"), std::fs::Permissions::from_mode(0o666)).unwrap();
        let e = Shares::open(d.path(), "https://share.example.com").err().unwrap().to_string();
        assert!(e.contains("can be written by others"), "{e}");
        std::fs::remove_file(d.path().join("shares.json")).unwrap();
        let other = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(other.path().join("x.json"), d.path().join("shares.json")).unwrap();
        std::fs::write(other.path().join("x.json"), r#"{"shares":[]}"#).unwrap();
        assert!(Shares::open(d.path(), "https://share.example.com").is_err());
    }

    #[test]
    fn a_record_without_a_sharer_s_id_is_dropped_when_the_store_opens() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("shares.json"),
            r#"{"shares":[{"id":"a","hash":"h","space":"personal","folder":"p","by":"person:alice","at":1}]}"#,
        )
        .unwrap();
        let s = Shares::open(d.path(), "https://share.example.com").unwrap();
        assert!(s.for_page("personal", "p").is_none());
        assert!(!std::fs::read_to_string(d.path().join("shares.json")).unwrap().contains(r#""id": "a""#));
    }

    #[cfg(unix)]
    #[test]
    fn a_state_file_another_user_owns_stops_the_service() {
        // /etc/passwd belongs to root: a test run as root (in a build container) can't show this.
        if rustix::process::getuid().is_root() {
            return;
        }
        let e = private_to_me(Path::new("/etc/passwd")).err().unwrap().to_string();
        assert!(e.contains("belongs to another user"), "{e}");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_planted_at_the_temporary_file_s_name_is_not_written_through() {
        let d = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("victim"), "keep").unwrap();
        let s = Shares::open(d.path(), "https://share.example.com").unwrap();
        std::os::unix::fs::symlink(outside.path().join("victim"), d.path().join("shares.json.tmp")).unwrap();
        s.create("personal", "p", &alice(), None).unwrap();
        assert_eq!(std::fs::read_to_string(outside.path().join("victim")).unwrap(), "keep");
    }

    #[test]
    fn prune_stops_the_links_it_is_told_to() {
        let d = tempfile::tempdir().unwrap();
        let s = Shares::open(d.path(), "https://share.example.com").unwrap();
        s.create("personal", "a", &alice(), None).unwrap();
        s.create("personal", "b", &alice(), None).unwrap();
        assert_eq!(s.prune("folder gone", |x| x.folder != "a").unwrap(), 1);
        assert!(s.for_page("personal", "a").is_none() && s.for_page("personal", "b").is_some());
        assert_eq!(s.for_page("personal", "b").unwrap().sub, "p_1");
    }

    #[test]
    fn base64url_matches_the_standard_alphabet_without_padding() {
        assert_eq!(base64url(b""), "");
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foo"), "Zm9v");
        assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
        assert_eq!(base64url(&[0u8; 32]).len(), 43);
    }

    #[test]
    fn a_share_is_kept_hashed_found_by_its_token_and_replaced_or_revoked() {
        let d = tempfile::tempdir().unwrap();
        let s = Shares::open(d.path(), "https://share.example.com/").unwrap();
        let (a, link) = s.create("personal", "2026-11-30-qa", &alice(), None).unwrap();
        assert!(link.starts_with("https://share.example.com/s/") && link.ends_with('/'), "{link}");
        let token = link.trim_end_matches('/').rsplit('/').next().unwrap().to_string();
        assert!(valid_token(&token), "{token}");
        let file = std::fs::read_to_string(d.path().join("shares.json")).unwrap();
        assert!(!file.contains(&token), "only the token's hash is kept");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(d.path().join("shares.json")).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "{mode:o}");
        }
        assert_eq!(s.find(&token), Some(a.clone()));
        // Kept across a restart.
        let again = Shares::open(d.path(), "https://share.example.com").unwrap();
        assert_eq!(again.find(&token), Some(a));
        // A new link replaces the old one.
        let (_, link2) = s.create("personal", "2026-11-30-qa", &alice(), Some(7)).unwrap();
        let token2 = link2.trim_end_matches('/').rsplit('/').next().unwrap().to_string();
        assert!(s.find(&token).is_none());
        assert!(s.find(&token2).unwrap().expires.is_some());
        assert!(s.revoke("personal", "2026-11-30-qa", "person:alice").unwrap().is_some());
        assert!(s.find(&token2).is_none());
        assert!(s.for_page("personal", "2026-11-30-qa").is_none());
        let log = std::fs::read_to_string(d.path().join("shares.log")).unwrap();
        assert_eq!(log.lines().count(), 4, "{log}");
        assert!(!log.contains(&token) && !log.contains(&token2));
        assert!(s.find("short").is_none());
        assert!(s.find(&"a".repeat(43)).is_none());
    }

    #[test]
    fn an_expired_share_opens_nothing() {
        let d = tempfile::tempdir().unwrap();
        let s = Shares::open(d.path(), "https://share.example.com").unwrap();
        let (_, link) = s.create("personal", "p", &alice(), None).unwrap();
        let token = link.trim_end_matches('/').rsplit('/').next().unwrap().to_string();
        s.list.lock().unwrap()[0].expires = Some(now() - 1);
        assert!(s.find(&token).is_none());
        assert!(s.for_page("personal", "p").is_none());
    }

    #[test]
    fn a_damaged_file_stops_the_service() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("shares.json"), "{not json").unwrap();
        assert!(Shares::open(d.path(), "https://share.example.com").is_err());
    }
}
