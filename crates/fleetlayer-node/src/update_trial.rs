//! A build the node updated itself to runs on trial until it proves healthy, and is rolled back if it doesn't
//! (sc-10184): the self-update (`crate::update`) writes `.trial` beside the live install before it restarts into the
//! new build, naming the build and the one it replaced.
//!
//! - **Healthy** means still running at the end of [`TRIAL`], linked to the control plane (welcomed) within it when the
//!   node has one, having run every plugin that ran on the build before (sc-10229). Then `.trial` is removed.
//! - **Can't judge yet**: not linked by then because the control plane refuses the node's keys (sc-10329): no build
//!   would link, so the trial waits until the refusal clears (a join token or `node add`) and starts again. Only while
//!   the node presents the keys it had on the build before (recorded in `.trial`): a build that changed them is not
//!   healthy.
//! - **Not healthy**: not linked by then, a plugin that ran before never running on it, or started more than [`MAX_STARTS`]
//!   times on trial (a build that crashes, even at start before it reads node.yaml: counted first thing in
//!   `fleetlayer-node run`). The node activates the build it replaced again (kept under `versions/`), holds the failed
//!   one in `held.json`, says so in its heartbeat, and exits for the service manager to start the old build.
//!
//! The self-update installs only while the node is linked, so a build that can't link soon after was most likely the
//! cause; still, a control plane that went down at that moment would fail a good build, so a hold lasts a day and the
//! build is tried once more after it, then held for good on a second failure. A newer build is taken meanwhile.
//!
//! A build that failed only because node.yaml didn't load, on it or on the build before (the config's fault, not the
//! build's), is held with node.yaml's hash instead (sc-13323): until node.yaml changes, then tried again at once, and
//! never held for good. On 18 Dec a bad line held each of a dozen builds in turn, until held.json was edited by hand.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::Node;

/// How long a new build has to link to its control plane.
pub const TRIAL: Duration = Duration::from_secs(600);
/// How many starts on trial before the build counts as crashing.
pub const MAX_STARTS: u32 = 3;
/// How long the heartbeat says a build was rolled back, and how long a first hold lasts.
const SAY_FOR: i64 = 24 * 3600;
/// Failures after which a build is held for good.
const HOLD_FOR_GOOD: u32 = 2;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Trial {
    /// The build on trial.
    pub tag: String,
    /// The build it replaced, under `versions/`.
    pub previous: String,
    #[serde(default)]
    pub starts: u32,
    /// The plugins that were running on the build before: each must be running at the trial's end.
    #[serde(default)]
    pub plugins: Vec<String>,
    /// The public keys the node presented on the build before (its age, post-quantum and sign keys): a key refusal
    /// during the trial is the build's fault when the keys changed (sc-10329). Empty in a trial from an older node.
    #[serde(default)]
    pub keys: Vec<String>,
    /// Why its last start failed, when it failed before it could run (its node.yaml didn't load, say): named in the
    /// rollback's reason, since the node's log may be out of reach (sc-13294).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// node.yaml as it was when the last start failed because neither this build nor the one before could load it:
    /// the config's fault (sc-13323). None after any other failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<ConfigAt>,
}

/// A node.yaml as a failed start found it: where it is, and a hash of what it said.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigAt {
    pub path: PathBuf,
    pub sha256: String,
}

impl ConfigAt {
    pub fn of(path: &Path) -> Self {
        ConfigAt { path: path.to_path_buf(), sha256: file_hash(path) }
    }

    /// Whether the file says something else now (or is gone, or back).
    pub fn changed(&self) -> bool {
        file_hash(&self.path) != self.sha256
    }
}

fn file_hash(path: &Path) -> String {
    std::fs::read(path).map_or_else(|_| "missing".into(), |b| hex::encode(Sha256::digest(&b)))
}

/// A build rolled back, never to be installed again.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Held {
    pub tag: String,
    pub why: String,
    /// When (Unix seconds).
    pub at: i64,
    /// How many times it failed its trial.
    #[serde(default = "one")]
    pub failures: u32,
    /// Whether the node went back to the build before (false: there was none to go back to, and it still runs).
    #[serde(default = "yes")]
    pub rolled_back: bool,
    /// It failed only by not linking to a control plane the node doesn't trust (`control.untrusted`): never held for
    /// good, since that plane could fail every build that way to keep the node on an old one (sc-10787).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plane_only: bool,
    /// It failed only because this node.yaml didn't load on it or the build before: held until the file changes, and
    /// never for good (sc-13323).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<ConfigAt>,
}

impl Held {
    /// Whether it's never tried again.
    pub fn for_good(&self) -> bool {
        self.failures >= HOLD_FOR_GOOD && !self.plane_only && self.config.is_none()
    }

    /// Whether it still holds at `now`: a config's hold until node.yaml changes, any other for good or for a day.
    fn holds(&self, now: i64) -> bool {
        match &self.config {
            Some(c) => !c.changed(),
            None => self.for_good() || now - self.at < SAY_FOR,
        }
    }
}

fn one() -> u32 {
    1
}

fn yes() -> bool {
    true
}

fn trial_path(lib: &Path) -> PathBuf {
    lib.join(".trial")
}

fn held_path(lib: &Path) -> PathBuf {
    lib.join("held.json")
}

pub fn read(lib: &Path) -> Option<Trial> {
    serde_json::from_str(&std::fs::read_to_string(trial_path(lib)).ok()?).ok()
}

fn write(lib: &Path, t: &Trial) -> std::io::Result<()> {
    let tmp = lib.join(".trial.new");
    std::fs::write(&tmp, serde_json::to_vec(t).map_err(std::io::Error::other)?)?;
    std::fs::rename(&tmp, trial_path(lib))
}

/// Put `tag` on trial, replacing `previous`: before the node restarts into it. `plugins`: the ones running now.
pub fn begin(lib: &Path, tag: &str, previous: &str, plugins: Vec<String>, keys: Vec<String>) -> std::io::Result<()> {
    write(
        lib,
        &Trial { tag: tag.into(), previous: previous.into(), starts: 0, plugins, keys, last_error: None, config: None },
    )
}

/// The public keys `node` presents at its hello: its age key, its post-quantum key, and its sign key when it has one.
pub fn node_keys(node: &Node) -> Vec<String> {
    let mut keys = vec![node.public_key.clone(), node.pq_public_key.clone()];
    keys.extend(node.audit.sign_key());
    keys
}

/// Why a trial whose node is refused for its keys fails, or None while it can't judge (sc-10329): the control plane
/// refusing the keys the node had before isn't the build's doing, but a build that presents other keys (a changed
/// path, a key it couldn't read and made anew) broke them. A trial with no keys recorded (an older node began it)
/// can't tell, so it waits.
fn keys_changed(before: &[String], now: &[String]) -> Option<String> {
    (!before.is_empty() && before != now)
        .then(|| "its keys differ from the previous build's, and the control plane refuses them".to_string())
}

/// How often the trial looks at the link and the plugins.
const LOOK_EVERY: Duration = Duration::from_secs(15);

/// The plugins that ran before the update (`before`) and failed on the new build: never seen running during the trial
/// (`seen`), or broken (won't be restarted) at its end. A plugin that ran and then crashed once, and is restarting at
/// the end, passes: a crash something outside triggers (a message it relays, a laptop asleep) mustn't roll back a good
/// build. A plugin that wasn't running before doesn't count either: a broken setting mustn't fail a good build.
fn failed_plugins(
    before: &[String],
    seen: &std::collections::BTreeSet<String>,
    broken: &std::collections::BTreeSet<String>,
) -> Vec<String> {
    before.iter().filter(|n| !seen.contains(*n) || broken.contains(*n)).cloned().collect()
}

/// Every held build.
pub fn held(lib: &Path) -> Vec<Held> {
    std::fs::read_to_string(held_path(lib)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// Whether `tag` is held: failed its trial twice, or once within the last day; or failed on a node.yaml that hasn't
/// changed since.
pub fn is_held(lib: &Path, tag: &str) -> bool {
    let now = jiff::Timestamp::now().as_second();
    held(lib).iter().any(|h| h.tag == tag && h.holds(now))
}

fn hold(lib: &Path, tag: &str, why: &str, rolled_back: bool, plane_only: bool, config: Option<ConfigAt>) {
    let mut all = held(lib);
    // A failure that was the config's fault isn't the build's: it doesn't count towards holding it for good.
    let failures =
        all.iter().find(|h| h.tag == tag && h.config.is_none()).map_or(0, |h| h.failures) + u32::from(config.is_none());
    all.retain(|h| h.tag != tag);
    let at = jiff::Timestamp::now().as_second();
    all.push(Held { tag: tag.into(), why: why.into(), at, failures, rolled_back, plane_only, config });
    // The newest hundred: enough to never retry a recent one.
    let skip = all.len().saturating_sub(100);
    let text = serde_json::to_string(&all[skip..]).unwrap_or_default();
    let tmp = lib.join(".held.new");
    if let Err(e) = std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, held_path(lib))) {
        tracing::error!("recording that {tag} was rolled back: {e}");
    }
}

/// Forget every hold (`fleetlayer-node retry-updates`), answering the builds that were held.
pub fn clear(lib: &Path) -> std::io::Result<Vec<String>> {
    let tags = held(lib).into_iter().map(|h| h.tag).collect();
    match std::fs::remove_file(held_path(lib)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(tags),
    }
}

/// What the heartbeat says about a recent rollback, for a day.
pub fn problem(lib: &Path, now: i64) -> Option<String> {
    let h = held(lib).into_iter().filter(|h| now - h.at < SAY_FOR && h.holds(now)).max_by_key(|h| h.at)?;
    let again = if h.config.is_some() {
        "will be tried again once node.yaml changes"
    } else if h.for_good() {
        "won't be installed again"
    } else {
        "will be tried once more tomorrow"
    };
    Some(if h.rolled_back {
        format!("the update to {} was rolled back ({}), and {again}", h.tag, h.why)
    } else {
        format!(
            "the update to {} failed its health check ({}), and wasn't rolled back: rerun the installer to repair it, or \
             install a newer build",
            h.tag, h.why
        )
    })
}

/// A kept build's newest control plane migration, from its `build.json` (a release has none).
fn migrations(lib: &Path, tag: &str) -> Option<u64> {
    let b = std::fs::read(lib.join("versions").join(tag).join("build.json")).ok()?;
    serde_json::from_slice::<crate::update::Build>(&b).ok()?.migrations
}

/// Whether going back from `t` could put an older control plane on a database the newer one has migrated (sc-10229):
/// on a machine that runs a control plane (it has `control.yaml`), unless both builds name the same newest migration.
/// An older control plane refuses to start on a database migrated past it.
fn crosses_a_migration(lib: &Path, t: &Trial) -> bool {
    // lib is <home>/.local/lib/fleetlayer.
    let runs_control = lib.ancestors().nth(3).is_some_and(|home| home.join(".config/fleetlayer/control.yaml").exists());
    runs_control && !matches!((migrations(lib, &t.tag), migrations(lib, &t.previous)), (Some(a), Some(b)) if a == b)
}

/// Go back to the build `t` replaced, and hold `t`'s.
fn roll_back(lib: &Path, bin: &Path, t: &Trial, why: &str, plane_only: bool) -> anyhow::Result<()> {
    let previous = lib.join("versions").join(&t.previous);
    let done = if crosses_a_migration(lib, t) {
        Err(anyhow::anyhow!(
            "it may have migrated this machine's control plane database past what {} can open, so it stays: \
             install a newer build or repair this one",
            t.previous
        ))
    } else if previous.is_dir() {
        crate::update::activate(lib, &previous, &t.previous, bin)
    } else {
        Err(anyhow::anyhow!("{} isn't kept under versions/, so there's nothing to go back to", t.previous))
    };
    let why = match &done {
        Err(e) => format!("{why}; {e}"),
        Ok(()) => why.to_string(),
    };
    hold(lib, &t.tag, &why, done.is_ok(), plane_only, t.config.clone());
    if done.is_ok() {
        let _ = std::fs::remove_dir_all(lib.join("versions").join(&t.tag));
    }
    let _ = std::fs::remove_file(trial_path(lib));
    done
}

/// The trial, when it's for the build that's live: one left by another install (the installer run by hand) is dropped.
fn current(lib: &Path) -> Option<Trial> {
    let t = read(lib)?;
    let live = std::fs::read_to_string(lib.join("VERSION")).unwrap_or_default();
    if live.trim() == t.tag {
        Some(t)
    } else {
        let _ = std::fs::remove_file(trial_path(lib));
        None
    }
}

/// Whether a build is on trial now (the self-update waits until it's proven).
pub fn on_trial(lib: &Path) -> bool {
    current(lib).is_some()
}

/// The first line of an error, cut to a length a heartbeat can carry.
fn one_line(e: &str) -> String {
    let line = e.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    match line.char_indices().nth(300) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line.to_string(),
    }
}

/// A start on trial failed before the node could run: note why, for the rollback's reason (sc-13294).
pub fn start_failed(lib: &Path, error: &str) {
    let Some(mut t) = current(lib) else { return };
    t.last_error = Some(one_line(error));
    t.config = None;
    if let Err(e) = write(lib, &t) {
        tracing::warn!("noting why a start on trial failed: {e}");
    }
}

/// A build on trial that can't load the node's config, when the build it replaced can (`previous_loads`): the new build
/// is at fault (it dropped a setting the config still names), and restarting won't change that, so it's rolled back at
/// once with the config error as the reason. When the previous build can't load it either, the config is at fault:
/// the start is noted with node.yaml's hash, so a hold that follows lasts only until the file changes (sc-13323).
/// Answers whether it rolled back.
pub fn config_failed(
    lib: &Path,
    bin: &Path,
    config: &Path,
    error: &str,
    previous_loads: impl FnOnce(&Path) -> bool,
) -> bool {
    let Some(t) = current(lib) else { return false };
    start_failed(lib, error);
    if !previous_loads(&lib.join("versions").join(&t.previous)) {
        if let Some(mut t) = current(lib) {
            t.config = Some(ConfigAt::of(config));
            if let Err(e) = write(lib, &t) {
                tracing::warn!("noting a node.yaml no build loads: {e}");
            }
        }
        return false;
    }
    let t = current(lib).unwrap_or(t);
    let why = format!(
        "the new build can't read this node's node.yaml, though {} can. Error: {}",
        t.previous,
        one_line(error)
    );
    match roll_back(lib, bin, &t, &why, false) {
        Ok(()) => {
            tracing::error!(version = %t.tag, previous = %t.previous, "rolled back an update: {why}");
            true
        }
        Err(e) => {
            tracing::error!(version = %t.tag, "an update {why}, and it couldn't be rolled back: {e}");
            false
        }
    }
}

/// At start, before anything else runs: count this start, and roll back a build that keeps crashing. Answers whether
/// it rolled back (the caller exits so the service manager starts the old build).
pub fn at_start(lib: &Path, bin: &Path) -> bool {
    let Some(mut t) = current(lib) else { return false };
    t.starts += 1;
    if t.starts <= MAX_STARTS {
        if let Err(e) = write(lib, &t) {
            tracing::warn!("counting a start on trial: {e}");
        }
        return false;
    }
    let why = match &t.last_error {
        Some(e) => format!("it started {MAX_STARTS} times without becoming healthy. Last error: {e}"),
        None => format!("it started {MAX_STARTS} times without becoming healthy"),
    };
    match roll_back(lib, bin, &t, &why, false) {
        Ok(()) => {
            tracing::error!(version = %t.tag, previous = %t.previous, "rolled back an update: {why}");
            true
        }
        Err(e) => {
            tracing::error!(version = %t.tag, "an update {why}, and it couldn't be rolled back: {e}");
            false
        }
    }
}

/// While a build is on trial: wait for it to prove healthy, or roll it back and exit.
pub async fn watch(node: Arc<Node>, lib: PathBuf) {
    let Some(t) = current(&lib) else { return };
    tracing::info!(version = %t.tag, "this build is on trial for {} minutes", TRIAL.as_secs() / 60);
    let mut seen = std::collections::BTreeSet::new();
    let mut broken = std::collections::BTreeSet::new();
    let outcome: Result<bool, String> = loop {
        // The whole trial, even once linked: a crash meanwhile restarts the node, and `at_start` counts those.
        let end = tokio::time::Instant::now() + TRIAL;
        let mut linked = false;
        seen.clear();
        loop {
            linked = linked || (node.link.welcomed().await.is_some() && node.link.peer().await.is_some());
            broken.clear();
            for p in &node.plugins {
                match p.status().await.state {
                    crate::plugins::State::Running { .. } => {
                        seen.insert(p.name().to_string());
                    }
                    crate::plugins::State::Broken { .. } => {
                        broken.insert(p.name().to_string());
                    }
                    _ => {}
                }
            }
            if tokio::time::Instant::now() >= end {
                break;
            }
            tokio::time::sleep(LOOK_EVERY.min(end - tokio::time::Instant::now())).await;
        }
        // Unlinked because the control plane refuses this node's keys (sc-10329): no build would link, so the trial
        // can't judge this one. It stays on trial until the refusal clears (a join or `node add`), then has a whole
        // trial of its own.
        if !(node.has_control && !linked && node.link.key_refused()) {
            break Ok(linked);
        }
        if let Some(why) = keys_changed(&t.keys, &node_keys(&node)) {
            break Err(why);
        }
        tracing::warn!(
            version = %t.tag,
            "the control plane refuses this node's keys, so this build's trial waits until it's let in again"
        );
        while node.link.key_refused() {
            tokio::time::sleep(LOOK_EVERY).await;
        }
    };
    let minutes = TRIAL.as_secs() / 60;
    let failed = failed_plugins(&t.plugins, &seen, &broken);
    // Failed only by not linking, to a plane the node doesn't trust: that plane could do it to every build (sc-10787).
    let plane_only = outcome == Ok(false) && node.has_control && failed.is_empty() && crate::hosted::untrusted(&node);
    let why = if let Err(why) = &outcome {
        Some(why.clone())
    } else if node.has_control && outcome == Ok(false) {
        Some(format!("it didn't link to the control plane within {minutes} minutes"))
    } else {
        (!failed.is_empty()).then(|| {
            format!("plugins that ran before it didn't run on it within {minutes} minutes: {}", failed.join(", "))
        })
    };
    let Some(why) = why else {
        let _ = std::fs::remove_file(trial_path(&lib));
        tracing::info!(version = %t.tag, "the new build is healthy");
        return;
    };
    match roll_back(&lib, &node.home.join(".local/bin"), &t, &why, plane_only) {
        Ok(()) => {
            tracing::error!(version = %t.tag, previous = %t.previous, "rolled back an update: {why}");
            std::process::exit(0);
        }
        Err(e) => {
            tracing::error!(version = %t.tag, "an update failed its health check ({why}), and rolling back failed: {e}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A trial refused for the node's keys waits while the node presents the keys it had before, and fails when the
    /// build changed them; a trial from an older node, with none recorded, waits (sc-10329).
    #[test]
    fn a_key_refusal_fails_the_trial_only_when_the_build_changed_the_keys() {
        let before = vec!["age1a".to_string(), "age1pq1a".to_string(), "sign-a".to_string()];
        assert_eq!(keys_changed(&before, &before.clone()), None, "the same keys: can't judge, it waits");
        let fresh = vec!["age1a".to_string(), "age1pq1a".to_string(), "sign-b".to_string()];
        assert!(keys_changed(&before, &fresh).unwrap().contains("keys differ"), "a new sign key: rolled back");
        let lost = vec!["age1a".to_string(), "age1pq1a".to_string()];
        assert!(keys_changed(&before, &lost).is_some(), "a sign key it couldn't load: rolled back");
        assert_eq!(keys_changed(&[], &fresh), None, "nothing recorded: it waits");
        // A trial file from before keys were recorded still reads.
        let t: Trial = serde_json::from_str(r#"{"tag":"b","previous":"a","starts":0}"#).unwrap();
        assert!(t.keys.is_empty());
    }

    fn release(lib: &Path, tag: &str) -> PathBuf {
        let dir = lib.join("versions").join(tag);
        std::fs::create_dir_all(&dir).unwrap();
        for b in crate::update::BINARIES {
            std::fs::write(dir.join(b), format!("{tag} {b}")).unwrap();
        }
        dir
    }

    #[test]
    fn only_plugins_that_ran_before_the_update_must_run_after_it() {
        let set = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<std::collections::BTreeSet<_>>();
        let before = vec!["herdr".to_string(), "pages".to_string()];
        // Both seen running; one that wasn't running before (mail) never seen: healthy.
        assert!(failed_plugins(&before, &set(&["herdr", "pages"]), &set(&["mail"])).is_empty());
        // Ran, then crashed once and is restarting at the end: still healthy.
        assert!(failed_plugins(&before, &set(&["herdr", "pages"]), &set(&[])).is_empty());
        // Never seen running on the new build, or gone from the config.
        assert_eq!(failed_plugins(&before, &set(&["herdr"]), &set(&[])), vec!["pages"]);
        // Ran, but broken (won't be restarted) at the end.
        assert_eq!(failed_plugins(&before, &set(&["herdr", "pages"]), &set(&["pages"])), vec!["pages"]);
        // A trial written before plugins were recorded checks none.
        assert!(failed_plugins(&[], &set(&[]), &set(&["herdr"])).is_empty());
    }

    #[test]
    fn a_build_that_keeps_crashing_is_rolled_back_and_held() {
        let home = tempfile::tempdir().unwrap();
        let (lib, bin) = (home.path().join("lib"), home.path().join("bin"));
        let old = release(&lib, "main-aaaaaaaaaaaa");
        crate::update::activate(&lib, &old, "main-aaaaaaaaaaaa", &bin).unwrap();
        let new = release(&lib, "main-bbbbbbbbbbbb");
        crate::update::activate(&lib, &new, "main-bbbbbbbbbbbb", &bin).unwrap();
        begin(&lib, "main-bbbbbbbbbbbb", "main-aaaaaaaaaaaa", vec![], vec![]).unwrap();
        for _ in 0..MAX_STARTS {
            assert!(!at_start(&lib, &bin));
        }
        assert!(at_start(&lib, &bin), "the fourth start rolls back");
        assert_eq!(std::fs::read_to_string(lib.join("VERSION")).unwrap().trim(), "main-aaaaaaaaaaaa");
        assert_eq!(std::fs::read_to_string(lib.join("fleetlayer-node")).unwrap(), "main-aaaaaaaaaaaa fleetlayer-node");
        assert!(is_held(&lib, "main-bbbbbbbbbbbb") && read(&lib).is_none());
        assert!(!lib.join("versions/main-bbbbbbbbbbbb").exists(), "the failed build's folder goes");
        let p = problem(&lib, jiff::Timestamp::now().as_second()).unwrap();
        assert!(p.contains("main-bbbbbbbbbbbb") && p.contains("rolled back"), "{p}");
        assert!(problem(&lib, jiff::Timestamp::now().as_second() + SAY_FOR + 1).is_none());
        // Nothing on trial: a start is just a start.
        assert!(!at_start(&lib, &bin));
    }

    /// A trial on `main-bbbbbbbbbbbb` that replaced `main-aaaaaaaaaaaa`, both kept.
    fn b_on_trial(home: &Path) -> (PathBuf, PathBuf) {
        let (lib, bin) = (home.join("lib"), home.join("bin"));
        let old = release(&lib, "main-aaaaaaaaaaaa");
        crate::update::activate(&lib, &old, "main-aaaaaaaaaaaa", &bin).unwrap();
        let new = release(&lib, "main-bbbbbbbbbbbb");
        crate::update::activate(&lib, &new, "main-bbbbbbbbbbbb", &bin).unwrap();
        begin(&lib, "main-bbbbbbbbbbbb", "main-aaaaaaaaaaaa", vec![], vec![]).unwrap();
        (lib, bin)
    }

    /// A build whose starts fail before it runs names the last failure when it's rolled back, so the heartbeat says
    /// why without the node's log (sc-13294: a node.yaml naming a removed setting).
    #[test]
    fn a_rollback_names_why_the_last_start_failed() {
        let home = tempfile::tempdir().unwrap();
        let (lib, bin) = b_on_trial(home.path());
        for _ in 0..MAX_STARTS {
            assert!(!at_start(&lib, &bin));
            start_failed(&lib, "binding the socket: address in use\n\nCaused by: os error 98");
        }
        assert!(at_start(&lib, &bin));
        let p = problem(&lib, jiff::Timestamp::now().as_second()).unwrap();
        assert!(
            p.contains("started 3 times without becoming healthy. Last error: binding the socket: address in use"),
            "{p}"
        );
        assert!(!p.contains("Caused by"), "one line: {p}");
        // Nothing on trial: a failed start isn't noted anywhere.
        start_failed(&lib, "anything");
        assert!(read(&lib).is_none());
    }

    /// A config only the new build rejects rolls it back at the first start, saying why; one the build before rejects
    /// too is the config's fault, so the trial only notes it (sc-13294).
    #[test]
    fn a_config_only_the_new_build_rejects_rolls_it_back_at_once() {
        let home = tempfile::tempdir().unwrap();
        let (lib, bin) = b_on_trial(home.path());
        let error = "update: unknown field `cosign`, expected one of `mode`, `every_hours`";
        assert!(!at_start(&lib, &bin));
        let config = home.path().join("node.yaml");
        std::fs::write(&config, "update: {cosign: true}\n").unwrap();
        assert!(!config_failed(&lib, &bin, &config, error, |_| false), "the build before can't load it either");
        assert_eq!(read(&lib).unwrap().last_error.as_deref(), Some(error));
        assert!(!at_start(&lib, &bin));
        let mut asked = None;
        assert!(config_failed(&lib, &bin, &config, error, |build| {
            asked = Some(build.to_path_buf());
            true
        }));
        assert_eq!(asked.unwrap(), lib.join("versions/main-aaaaaaaaaaaa"), "the kept build before is asked");
        assert_eq!(std::fs::read_to_string(lib.join("VERSION")).unwrap().trim(), "main-aaaaaaaaaaaa");
        let p = problem(&lib, jiff::Timestamp::now().as_second()).unwrap();
        assert!(
            p.contains("the new build can't read this node's node.yaml, though main-aaaaaaaaaaaa can. Error: update:"),
            "{p}"
        );
        assert!(p.contains("unknown field `cosign`"), "{p}");
    }

    /// A long error is cut to one short line.
    #[test]
    fn a_noted_error_is_one_short_line() {
        assert_eq!(one_line("\n  first line  \nsecond"), "first line");
        let long = "x".repeat(400);
        assert_eq!(one_line(&long).chars().count(), 301);
    }

    #[test]
    fn a_machine_with_a_control_plane_never_rolls_back_across_a_migration() {
        let home = tempfile::tempdir().unwrap();
        let (lib, bin) = (home.path().join(".local/lib/fleetlayer"), home.path().join("bin"));
        std::fs::create_dir_all(home.path().join(".config/fleetlayer")).unwrap();
        std::fs::write(home.path().join(".config/fleetlayer/control.yaml"), "db: x\n").unwrap();
        let build = |dir: &Path, tag: &str, m: u64| {
            let b = serde_json::json!({"tag": tag, "commit": "a".repeat(40), "version": "0.4.29-1-gaaa", "height": m, "migrations": m});
            std::fs::write(dir.join("build.json"), b.to_string()).unwrap();
        };
        let old = release(&lib, "main-aaaaaaaaaaaa");
        build(&old, "main-aaaaaaaaaaaa", 40);
        crate::update::activate(&lib, &old, "main-aaaaaaaaaaaa", &bin).unwrap();
        let new = release(&lib, "main-bbbbbbbbbbbb");
        build(&new, "main-bbbbbbbbbbbb", 41);
        crate::update::activate(&lib, &new, "main-bbbbbbbbbbbb", &bin).unwrap();
        begin(&lib, "main-bbbbbbbbbbbb", "main-aaaaaaaaaaaa", vec![], vec![]).unwrap();
        for _ in 0..=MAX_STARTS {
            assert!(!at_start(&lib, &bin));
        }
        assert_eq!(std::fs::read_to_string(lib.join("VERSION")).unwrap().trim(), "main-bbbbbbbbbbbb", "it stays");
        assert!(is_held(&lib, "main-bbbbbbbbbbbb") && read(&lib).is_none());
        // The same newest migration on both: back it goes.
        build(&lib.join("versions/main-bbbbbbbbbbbb"), "main-bbbbbbbbbbbb", 40);
        begin(&lib, "main-bbbbbbbbbbbb", "main-aaaaaaaaaaaa", vec![], vec![]).unwrap();
        for _ in 0..MAX_STARTS {
            assert!(!at_start(&lib, &bin));
        }
        assert!(at_start(&lib, &bin));
        assert_eq!(std::fs::read_to_string(lib.join("VERSION")).unwrap().trim(), "main-aaaaaaaaaaaa");
    }

    #[test]
    fn with_nothing_kept_to_go_back_to_the_trial_ends_and_the_build_is_held() {
        let home = tempfile::tempdir().unwrap();
        let lib = home.path().join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("VERSION"), "main-bbbbbbbbbbbb\n").unwrap();
        begin(&lib, "main-bbbbbbbbbbbb", "v0.1.0", vec![], vec![]).unwrap();
        let t = read(&lib).unwrap();
        assert!(roll_back(&lib, &home.path().join("bin"), &t, "x", false).is_err());
        assert!(is_held(&lib, "main-bbbbbbbbbbbb") && read(&lib).is_none());
        let p = problem(&lib, jiff::Timestamp::now().as_second()).unwrap();
        assert!(p.contains("nothing to go back to") && p.contains("wasn't rolled back"), "{p}");
    }

    #[test]
    fn a_hold_lasts_a_day_the_first_time_and_for_good_the_second() {
        let home = tempfile::tempdir().unwrap();
        let lib = home.path().join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        hold(&lib, "main-cccccccccccc", "x", true, false, None);
        assert!(is_held(&lib, "main-cccccccccccc"));
        // A day later it's tried again.
        let mut all = held(&lib);
        all[0].at -= SAY_FOR + 1;
        std::fs::write(held_path(&lib), serde_json::to_string(&all).unwrap()).unwrap();
        assert!(!is_held(&lib, "main-cccccccccccc"));
        hold(&lib, "main-cccccccccccc", "x", true, false, None);
        let mut all = held(&lib);
        assert_eq!(all[0].failures, 2);
        all[0].at -= SAY_FOR + 1;
        std::fs::write(held_path(&lib), serde_json::to_string(&all).unwrap()).unwrap();
        assert!(is_held(&lib, "main-cccccccccccc"), "held for good after a second failure");
    }

    /// A build that only failed to link to a plane the node doesn't trust is tried again each day, never held for good.
    #[test]
    fn an_untrusted_plane_cant_hold_a_build_for_good() {
        let home = tempfile::tempdir().unwrap();
        let lib = home.path().join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        for _ in 0..3 {
            hold(&lib, "main-dddddddddddd", "x", true, true, None);
            assert!(is_held(&lib, "main-dddddddddddd"), "for a day");
            let mut all = held(&lib);
            all[0].at -= SAY_FOR + 1;
            std::fs::write(held_path(&lib), serde_json::to_string(&all).unwrap()).unwrap();
            assert!(!is_held(&lib, "main-dddddddddddd"), "then tried again, failures {}", all[0].failures);
        }
        assert!(problem(&lib, held(&lib)[0].at + 1).unwrap().contains("tried once more tomorrow"));
    }

    /// A build that failed only because node.yaml loads on no build is the config's fault: held until node.yaml
    /// changes, then taken again at once, and never held for good however often it happens (sc-13323).
    #[test]
    fn a_build_held_for_a_node_yaml_no_build_loads_is_tried_again_once_it_changes() {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join("node.yaml");
        std::fs::write(&config, "update: {cosign: true}\n").unwrap();
        for round in 0..3 {
            let (lib, bin) = b_on_trial(home.path());
            for _ in 0..MAX_STARTS {
                assert!(!at_start(&lib, &bin));
                assert!(!config_failed(&lib, &bin, &config, "update: unknown field `cosign`", |_| false));
            }
            assert!(at_start(&lib, &bin), "rolled back");
            assert!(is_held(&lib, "main-bbbbbbbbbbbb"), "while node.yaml is as it was");
            let h = held(&lib).into_iter().find(|h| h.tag == "main-bbbbbbbbbbbb").unwrap();
            assert!(!h.for_good(), "round {round}: {h:?}");
            assert_eq!(h.failures, 0, "the config's failures aren't the build's");
            let p = problem(&lib, jiff::Timestamp::now().as_second()).unwrap();
            assert!(p.contains("will be tried again once node.yaml changes"), "{p}");
            // Still held a day later: nothing has changed.
            let mut all = held(&lib);
            all.iter_mut().for_each(|h| h.at -= SAY_FOR + 1);
            std::fs::write(held_path(&lib), serde_json::to_string(&all).unwrap()).unwrap();
            assert!(is_held(&lib, "main-bbbbbbbbbbbb"));
        }
        let lib = home.path().join("lib");
        std::fs::write(&config, "update: {mode: auto}\n").unwrap();
        assert!(!is_held(&lib, "main-bbbbbbbbbbbb"), "node.yaml changed: tried again");
        assert!(problem(&lib, jiff::Timestamp::now().as_second()).is_none());
        // A failure of the build's own after that counts once, as a first.
        hold(&lib, "main-bbbbbbbbbbbb", "x", true, false, None);
        assert_eq!(held(&lib).iter().find(|h| h.tag == "main-bbbbbbbbbbbb").unwrap().failures, 1);
    }

    /// Any other failed start clears the config's blame: the build's own failure holds it as before.
    #[test]
    fn a_later_failure_of_the_builds_own_isnt_blamed_on_the_config() {
        let home = tempfile::tempdir().unwrap();
        let (lib, bin) = b_on_trial(home.path());
        let config = home.path().join("node.yaml");
        std::fs::write(&config, "x: 1\n").unwrap();
        assert!(!at_start(&lib, &bin));
        assert!(!config_failed(&lib, &bin, &config, "bad", |_| false));
        assert!(read(&lib).unwrap().config.is_some());
        start_failed(&lib, "binding the socket: address in use");
        assert!(read(&lib).unwrap().config.is_none());
    }

    #[test]
    fn retry_updates_clears_every_hold() {
        let home = tempfile::tempdir().unwrap();
        let lib = home.path().join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        assert!(clear(&lib).unwrap().is_empty());
        hold(&lib, "main-cccccccccccc", "x", true, false, None);
        hold(&lib, "main-cccccccccccc", "x", true, false, None);
        assert_eq!(clear(&lib).unwrap(), vec!["main-cccccccccccc".to_string()]);
        assert!(!is_held(&lib, "main-cccccccccccc") && held(&lib).is_empty());
    }

    #[test]
    fn a_trial_for_a_build_that_isnt_live_is_dropped() {
        let home = tempfile::tempdir().unwrap();
        let lib = home.path().join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("VERSION"), "v0.9.0\n").unwrap();
        begin(&lib, "main-bbbbbbbbbbbb", "main-aaaaaaaaaaaa", vec![], vec![]).unwrap();
        assert!(!at_start(&lib, &home.path().join("bin")) && read(&lib).is_none());
    }
}
