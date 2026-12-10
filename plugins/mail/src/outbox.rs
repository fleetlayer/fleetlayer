//! The outbox: each email waiting to go out is one file (`outbox/<key>.json`, 0600 in a 0700 folder), named by the
//! event it came from, so an event delivered twice queues one email. Once sent (or given up on) the file is deleted and
//! only a line `<time> <key> <kind> <status>` stays in `sent.log`: no address, no subject, no body.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// How long an email keeps being retried before it's given up on and reported.
pub const GIVE_UP_AFTER_MS: i64 = 24 * 3600 * 1000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mail {
    /// The event's ID and kind: the idempotency key at the provider too.
    pub key: String,
    pub kind: String,
    pub to: String,
    pub subject: String,
    pub text: String,
    pub html: String,
    pub queued_at: i64,
    #[serde(default)]
    pub tries: u32,
    #[serde(default)]
    pub next_at: i64,
    #[serde(default)]
    pub last_error: Option<String>,
    /// For an email about shares or mentions: the notices it carries, rendered again as more are folded in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub people: Option<crate::people::Batch>,
    /// Images the HTML shows as `cid:<cid>` (a page sent as an email).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inline: Vec<fleetlayer_protocol::ext::MailInline>,
}

pub struct Outbox {
    dir: PathBuf,
    log: PathBuf,
}

fn private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

/// A key as a file name: letters, digits, `-`, `_` and `.` only.
fn file_name(key: &str) -> String {
    key.chars().map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '_' }).collect()
}

impl Outbox {
    pub fn open(state_dir: &Path) -> std::io::Result<Outbox> {
        private_dir(state_dir)?;
        let dir = state_dir.join("outbox");
        private_dir(&dir)?;
        Ok(Outbox { dir, log: state_dir.join("sent.log") })
    }

    fn path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{}.json", file_name(key)))
    }

    /// Queue `mail`, unless one with its key is waiting or was already sent. True when queued now.
    pub fn put(&self, mail: &Mail) -> std::io::Result<bool> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        if self.done(&mail.key) {
            return Ok(false);
        }
        let path = self.path(&mail.key);
        let tmp = path.with_extension("tmp");
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        f.write_all(serde_json::to_string(mail).map_err(std::io::Error::other)?.as_bytes())?;
        f.sync_all()?;
        match std::fs::hard_link(&tmp, &path) {
            Ok(()) => {
                let _ = std::fs::remove_file(&tmp);
                Ok(true)
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let _ = std::fs::remove_file(&tmp);
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }

    /// Rewrite a waiting email (after a failed try).
    pub fn update(&self, mail: &Mail) -> std::io::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let path = self.path(&mail.key);
        let tmp = path.with_extension("tmp");
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        f.write_all(serde_json::to_string(mail).map_err(std::io::Error::other)?.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, &path)
    }

    /// The waiting email with this key, as it is now.
    pub fn get(&self, key: &str) -> Option<Mail> {
        serde_json::from_slice(&std::fs::read(self.path(key)).ok()?).ok()
    }

    /// Every waiting email, oldest first.
    pub fn waiting(&self) -> Vec<Mail> {
        let mut out: Vec<Mail> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| serde_json::from_slice(&std::fs::read(e.path()).ok()?).ok())
            .collect();
        out.sort_by_key(|m| m.queued_at);
        out
    }

    /// The email is finished (`sent`, or `gave up: <why>`): its file goes, and one line without its content stays.
    pub fn finish(&self, mail: &Mail, status: &str, now: i64) -> std::io::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let status: String = status.chars().filter(|c| !c.is_control()).take(200).collect();
        let mut f = std::fs::OpenOptions::new().append(true).create(true).mode(0o600).open(&self.log)?;
        writeln!(f, "{now} {} {} {status}", file_name(&mail.key), file_name(&mail.kind))?;
        std::fs::remove_file(self.path(&mail.key))
    }

    /// Whether an email with this key went out already (or was given up on): a redelivered event sends nothing.
    pub fn done(&self, key: &str) -> bool {
        let name = file_name(key);
        std::fs::read_to_string(&self.log)
            .map(|l| l.lines().any(|line| line.split(' ').nth(1) == Some(name.as_str())))
            .unwrap_or(false)
    }

    /// The last successful send's time, from the log (for health).
    pub fn last_sent(&self) -> Option<i64> {
        std::fs::read_to_string(&self.log)
            .ok()?
            .lines()
            .rev()
            .find(|l| l.split(' ').nth(3) == Some("sent"))
            .and_then(|l| l.split(' ').next()?.parse().ok())
    }
}

/// When to try again after `tries` failed tries: 30 s, doubling, at most an hour.
pub fn backoff_ms(tries: u32) -> i64 {
    (30_000i64 << tries.min(7)).min(3_600_000)
}
