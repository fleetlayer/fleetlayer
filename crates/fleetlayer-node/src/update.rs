//! Self-update from Fleetlayer's GitHub releases.
//!
//! ```yaml
//! update:
//!   mode: auto        # auto | notify | off (default: auto when installed by the installer, else notify)
//!   every_hours: 6
//!   verify_signature: false   # true: install only a release whose SHA256SUMS carries the release workflow's cosign signature
//!   cosign: /usr/local/bin/cosign   # optional; else cosign is looked for on PATH and in the usual install folders
//!   channel: releases  # releases | main: every commit on main that passed CI (main-<sha12> builds)
//!   min_age_minutes: 30  # main: only a build published at least this long ago
//! ```
//!
//! **The main channel** (`channel: main`, sc-10184) follows the main builds `.github/workflows/main-build.yml`
//! publishes: prereleases tagged `main-<sha12>`, with a `build.json` (its commit, version and height, the number of
//! commits on main) covered by `SHA256SUMS`, signed by that workflow on main; the signature is always checked on this
//! channel (cosign must be installed). The node takes the highest published build (by height) at least
//! `min_age_minutes` old, only if it's above its own (the last main build it installed, `~/.local/lib/fleetlayer/build.json`,
//! or its commit's main build; from a release, a main build after that release), and only at or before its control
//! plane's commit (named in the plane's welcome; GitHub's compare says which commits come before it): the plane goes
//! first. A node with a control plane waits until the plane names its commit.
//!
//! **Trial and rollback** (`crate::update_trial`): a build the node updated itself to must link to its control plane
//! within ten minutes of starting, and not crash three times at start, or the node goes back to the build it replaced
//! and holds that one (a day, then for good after a second failure). Updates wait while a build is on trial and while
//! the node isn't linked.
//!
//! Every `every_hours` the node reads the latest release. When it's newer than this binary, it downloads the
//! tarball for this platform and checks it against the release's `SHA256SUMS`, installs it, and exits so the service
//! manager starts the new version. It replaces only an install it made itself (binaries under
//! `~/.local/lib/fleetlayer/`): a node installed some other way (a package, Ansible) only logs that a release is out,
//! and its owner updates it.
//!
//! The install's layout, the same as `install.sh` makes:
//!
//! ```text
//! ~/.local/lib/fleetlayer/<binary>          the live binaries: each replaced by a rename, at a path that never changes
//! ~/.local/lib/fleetlayer/skills/           the live release's skills
//! ~/.local/lib/fleetlayer/VERSION           the live release's tag
//! ~/.local/lib/fleetlayer/versions/<tag>/   each release as it was unpacked, the newest two: copy one back to go back
//! ~/.local/bin/<binary>                     symlinks to the live binaries
//! ```
//!
//! The path matters on macOS, which files a privacy permission (Files and Folders, Local Network) under the real path
//! of the program that asked: a signed build at an unchanged path keeps the answer, where a new path would be a new
//! program and the person would be asked again (docs/releasing.md).
//!
//! With `verify_signature: true`, the node first checks the release's `SHA256SUMS.sigstore.json` with cosign: a keyless
//! Sigstore signature whose certificate names `.github/workflows/release.yml` at the release's tag. That happens before
//! the tarball is downloaded or anything is unpacked, so a refused update leaves the live install exactly as it was.
//! A refusal (no signature, a signature that doesn't match, no cosign) is logged and reported as a problem in the
//! node's heartbeat and status, and the node tries again at its next check. Off by default.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::Node;

use crate::update_source::REPO;
/// Every binary a release ships: the same as release.yml's `BINARIES` (and main-macos.yml's, which main-build.yml
/// reads too), which a test checks. One missing here is never updated (sc-10501: mail, plane-signer and cells stayed at
/// their first-installed version).
pub const BINARIES: &[&str] = &[
    "fleetlayer",
    "fleetlayer-node",
    "fleetlayer-herdr",
    "fleetlayer-rex",
    "fleetlayer-orca",
    "fleetlayer-t3code",
    "fleetlayer-tmux",
    "fleetlayer-claude-code",
    "fleetlayer-harness",
    "fleetlayer-acp",
    "fleetlayer-inbox",
    "fleetlayer-summaries",
    "fleetlayer-file-sync",
    "fleetlayer-ai-auth",
    "fleetlayer-claude-accounts",
    "fleetlayer-control",
    "fleetlayer-gateway",
    "fleetlayer-pages",
    "fleetlayer-signin",
    "fleetlayer-shared-folders",
    "fleetlayer-scheduler",
    "fleetlayer-leases",
    "fleetlayer-machines",
    "fleetlayer-presence",
    "fleetlayer-questions",
    "fleetlayer-mail",
    "fleetlayer-plane-signer",
    "fleetlayer-capacity",
    "fleetlayer-spend",
    "fleetlayer-herdr-fleet",
    "fleetlayer-cookies",
    "fleetlayer-1password",
    "fleetlayer-egress",
    "fleetlayer-dashboard",
    "fleetlayer-matrix",
    "fleetlayer-slack",
    "fleetlayer-approve-mac",
    "fleetlayer-cells",
    "fleetlayer-sync-server",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Auto,
    #[default]
    Notify,
    Off,
}

/// Which builds a node follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    /// Version tags (`v0.4.30`): GitHub's latest release.
    #[default]
    Releases,
    /// Every commit on main that passed CI (`main-<sha12>` prereleases).
    Main,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateConfig {
    pub mode: Option<Mode>,
    #[serde(default = "six")]
    pub every_hours: u64,
    /// Install only a release whose `SHA256SUMS` carries the release workflow's cosign signature.
    #[serde(default)]
    pub verify_signature: bool,
    /// The cosign to run; else it's looked for on PATH and in the usual install folders.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cosign: Option<PathBuf>,
    #[serde(default)]
    pub channel: Channel,
    /// On the main channel, only a build published at least this long ago.
    #[serde(default = "thirty")]
    pub min_age_minutes: u64,
}

impl Default for UpdateConfig {
    fn default() -> Self {
        UpdateConfig {
            mode: None,
            every_hours: six(),
            verify_signature: false,
            cosign: None,
            channel: Channel::Releases,
            min_age_minutes: thirty(),
        }
    }
}

fn six() -> u64 {
    6
}

fn thirty() -> u64 {
    30
}

/// The issuer of the certificates GitHub Actions' workflows sign with.
const OIDC_ISSUER: &str = "https://token.actions.githubusercontent.com";
/// The release's signature over `SHA256SUMS`.
const BUNDLE: &str = "SHA256SUMS.sigstore.json";

/// Why the last update was refused for its signature, until an update succeeds.
static PROBLEM: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

fn set_problem(p: Option<String>) {
    *PROBLEM.lock().unwrap_or_else(|e| e.into_inner()) = p;
}

/// Why an update a stopped node left half done couldn't be finished, until the node restarts.
static RECOVER_PROBLEM: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Why the main channel has been waiting on the control plane for over a day (sc-10229), from the last round.
static HELD: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Since when the control plane hasn't named its build, while it hasn't.
static PLANE_MISSING_SINCE: std::sync::Mutex<Option<i64>> = std::sync::Mutex::new(None);

/// Where [`PLANE_MISSING_SINCE`] is kept across restarts, so a plane can't restart the three days by making the node
/// restart (sc-10787).
fn missing_since_path(home: &Path) -> PathBuf {
    home.join(".local/state/fleetlayer/plane-build-missing-since")
}

/// Since when the plane hasn't named its build: kept from before, else now (and kept from now on).
fn plane_missing_since(home: &Path, now: i64) -> i64 {
    let mut kept = PLANE_MISSING_SINCE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(since) = *kept {
        return since;
    }
    let path = missing_since_path(home);
    let since = std::fs::read_to_string(&path).ok().and_then(|t| t.trim().parse().ok()).filter(|s| *s <= now);
    let since = since.unwrap_or_else(|| {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(e) = std::fs::write(&path, now.to_string()) {
            tracing::warn!("keeping since when the control plane hasn't named its build: {e}");
        }
        now
    });
    *kept = Some(since);
    since
}

/// The plane named its build again.
fn plane_named(home: &Path) {
    *PLANE_MISSING_SINCE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let _ = std::fs::remove_file(missing_since_path(home));
}

/// How long the main channel waits on the control plane before the node says so.
const HOLD_AFTER_SECS: i64 = 24 * 3600;

/// How long a control plane the node doesn't trust (`control.untrusted`) can hold the main channel back: past it, the
/// node takes the newest signed build without waiting for that plane (sc-10787). Builds are still checked as always
/// (the release workflow's signature, main's height); only the plane's say on when is dropped.
const UNTRUSTED_HOLD_SECS: i64 = 3 * 24 * 3600;

/// Whether a wait on an untrusted plane that began at `since` has gone on too long.
fn overrules(untrusted: bool, since: i64, now: i64) -> bool {
    untrusted && now - since >= UNTRUSTED_HOLD_SECS
}

/// Why updates are being refused or the install needs repair, for the heartbeat and the node's status.
pub fn problem() -> Option<String> {
    let recover = RECOVER_PROBLEM.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let update = PROBLEM.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let rolled = crate::update_trial::problem(&lib_dir(&crate::config::home()), jiff::Timestamp::now().as_second());
    let held = HELD.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let all: Vec<String> = [recover, update, rolled, held].into_iter().flatten().collect();
    (!all.is_empty()).then(|| all.join("; "))
}

/// At the node's start, before its plugins: finish an activation a stopped process left under way (a crash, a reboot
/// mid-update), then exit so the service manager starts every process from the one release. Only for an install the
/// installer made.
pub fn recover_at_start(home: &Path) {
    if !self_installed(home) {
        return;
    }
    match recover(&lib_dir(home), &home.join(".local/bin")) {
        Ok(Some(tag)) => {
            tracing::warn!(version = %tag, "finished an update a stopped node left half done; restarting into it");
            std::process::exit(0);
        }
        Ok(None) => {}
        Err(e) => {
            tracing::error!("finishing an update a stopped node left half done: {e}");
            *RECOVER_PROBLEM.lock().unwrap_or_else(|p| p.into_inner()) = Some(format!(
                "an update was left half done and couldn't be finished ({e}): rerun the installer to repair it"
            ));
        }
    }
}

/// At the very start of `fleetlayer-node run`, before its config is read: count a start on trial, and go back to the
/// build before when this one keeps failing (`crate::update_trial`). Only for an install the installer made.
pub fn trial_at_start(home: &Path) {
    if self_installed(home) && crate::update_trial::at_start(&lib_dir(home), &home.join(".local/bin")) {
        // Back on the build the failed one replaced: start every process from it.
        std::process::exit(0);
    }
}

/// The identity a release's signature must name: the release workflow, run for that tag; for a main build, the main
/// build workflow on main.
fn signer(tag: &str) -> String {
    if is_main_tag(tag) {
        format!("https://github.com/{REPO}/.github/workflows/main-build.yml@refs/heads/main")
    } else {
        format!("https://github.com/{REPO}/.github/workflows/release.yml@refs/tags/{tag}")
    }
}

/// What else the certificate must say about the run that signed (sc-10227): the repository, the event that started it
/// and the ref it ran on, as cosign's `--certificate-github-workflow-*` flags check them.
fn signer_run(tag: &str) -> [(&'static str, String); 3] {
    let (trigger, git_ref) = if is_main_tag(tag) {
        ("workflow_run", "refs/heads/main".to_string())
    } else {
        ("push", format!("refs/tags/{tag}"))
    };
    [
        ("--certificate-github-workflow-repository", REPO.to_string()),
        ("--certificate-github-workflow-trigger", trigger.to_string()),
        ("--certificate-github-workflow-ref", git_ref),
    ]
}

/// `main-<12 hex>`.
fn is_main_tag(tag: &str) -> bool {
    tag.strip_prefix("main-")
        .is_some_and(|h| h.len() == 12 && h.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
}

/// The cosign to run: the configured one, else the first on PATH or in the folders installers put it in (a service's
/// PATH is often short).
fn find_cosign(configured: Option<&Path>, home: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    // An executable file: a half-downloaded or empty `cosign` earlier on PATH doesn't hide a working one later.
    let is_exec = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
    if let Some(c) = configured {
        return is_exec(c).then(|| c.to_path_buf());
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .chain([home.join(".local/bin"), "/usr/local/bin".into(), "/opt/homebrew/bin".into(), "/usr/bin".into()])
        .map(|d| d.join("cosign"))
        .find(|c| is_exec(c))
}

/// How many failed installs in a row (a missing asset, a bad checksum, a full disk) before the heartbeat says so: one
/// can be a blip, two checks apart is a node being left behind. A signature refusal is reported at once.
const FAILURES_BEFORE_PROBLEM: u32 = 2;

/// The problem the update loop reports after a round, from what it saw.
#[derive(Debug)]
enum Round {
    /// Nothing newer, or the check itself failed (the network): only a missing cosign is worth saying.
    Quiet,
    Refused {
        tag: String,
        why: String,
    },
    Failed {
        tag: String,
        why: String,
    },
}

/// The problem to report, and the failures in a row so far, after `round`.
fn judge_round(failures: u32, round: Round, cosign_missing: bool) -> (u32, Option<String>) {
    let missing = cosign_missing.then(|| {
        "update.verify_signature is on and cosign isn't installed as an executable file (or update.cosign is wrong): \
         this node won't update until it is"
            .to_string()
    });
    let current = env!("CARGO_PKG_VERSION");
    match round {
        Round::Quiet => (0, missing),
        Round::Refused { tag, why } => {
            (
                0,
                Some(missing.unwrap_or_else(|| {
                    format!("the update to {tag} was refused, so this node stays on {current}: {why}")
                })),
            )
        }
        Round::Failed { tag, why } => {
            let n = failures + 1;
            let p = (n >= FAILURES_BEFORE_PROBLEM).then(|| {
                format!("the update to {tag} has failed {n} times in a row, so this node stays on {current}: {why}")
            });
            (n, missing.or(p))
        }
    }
}

/// Check `sums` (the release's `SHA256SUMS`) against `bundle` with cosign: the signature must be the release
/// workflow's, for `tag`. Both files are written to `dir` first.
async fn verify_signature(cosign: &Path, dir: &Path, tag: &str, sums: &str, bundle: &[u8]) -> anyhow::Result<()> {
    let (sums_path, bundle_path) = (dir.join("SHA256SUMS"), dir.join(BUNDLE));
    std::fs::write(&sums_path, sums)?;
    std::fs::write(&bundle_path, bundle)?;
    let mut command = tokio::process::Command::new(cosign);
    command
        .arg("verify-blob")
        .arg("--bundle")
        .arg(&bundle_path)
        .arg("--certificate-identity")
        .arg(signer(tag))
        .arg("--certificate-oidc-issuer")
        .arg(OIDC_ISSUER);
    for (flag, value) in signer_run(tag) {
        command.arg(flag).arg(value);
    }
    let run = command.arg(&sums_path).kill_on_drop(true).output();
    let out = tokio::time::timeout(Duration::from_secs(120), run)
        .await
        .map_err(|_| anyhow::anyhow!("cosign took over two minutes"))??;
    anyhow::ensure!(
        out.status.success(),
        "cosign refused {tag}'s signature: {}",
        String::from_utf8_lossy(&out.stderr).trim().lines().last().unwrap_or("no reason given")
    );
    Ok(())
}

/// This build's target triple, as the release's tarballs name it.
pub fn target() -> Option<&'static str> {
    match (std::env::consts::ARCH, std::env::consts::OS) {
        ("x86_64", "linux") => Some("x86_64-unknown-linux-gnu"),
        ("aarch64", "linux") => Some("aarch64-unknown-linux-gnu"),
        ("aarch64", "macos") => Some("aarch64-apple-darwin"),
        ("x86_64", "macos") => Some("x86_64-apple-darwin"),
        _ => None,
    }
}

/// `v0.2.10` → (0, 2, 10).
pub fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let mut it = v.trim_start_matches('v').split(['.', '-']).take(3).map(|p| p.parse::<u64>().ok());
    Some((it.next()??, it.next()??, it.next()??))
}

pub fn newer(latest: &str, current: &str) -> bool {
    match (parse_version(latest), parse_version(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

fn lib_dir(home: &Path) -> PathBuf {
    home.join(".local/lib/fleetlayer")
}

/// Whether this binary was installed by the installer (it lives under `~/.local/lib/fleetlayer/`).
pub fn self_installed(home: &Path) -> bool {
    std::env::current_exe()
        .and_then(|p| p.canonicalize())
        .is_ok_and(|p| p.starts_with(lib_dir(home).canonicalize().unwrap_or_else(|_| lib_dir(home))))
}

/// A release or main build to update to: its files are its download URLs (`update_source::download_url`).
#[derive(Debug, Clone)]
struct Release {
    tag_name: String,
    draft: bool,
    /// When it was published (a main build: its `builtAt`).
    published_at: Option<String>,
}

/// A main build's `build.json`.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Build {
    pub tag: String,
    pub commit: String,
    pub version: String,
    pub height: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub migrations: Option<u64>,
    /// When main-build built it (RFC 3339): how old it is, for `min_age_minutes`.
    #[serde(default, rename = "builtAt", skip_serializing_if = "Option::is_none")]
    pub built_at: Option<String>,
}

pub async fn run(node: Arc<Node>, cfg: UpdateConfig) {
    let installed = self_installed(&node.home);
    // The node that installed this release linked only the binaries it knew of: link any this one ships that it
    // didn't (a new plugin or tool), so they're on PATH from the first start. Only for the installer's releases: a
    // node installed some other way (a package, Ansible) has its binaries put on PATH by that.
    if installed
        && let Some(dir) = std::env::current_exe()
            .ok()
            .and_then(|p| p.canonicalize().ok())
            .and_then(|p| p.parent().map(Path::to_path_buf))
        && let Err(e) = link_missing(&dir, &node.home.join(".local/bin"))
    {
        tracing::warn!("linking this release's binaries into ~/.local/bin: {e}");
    }
    if installed {
        tokio::spawn(crate::update_trial::watch(node.clone(), lib_dir(&node.home)));
    }
    let mode = cfg.mode.unwrap_or(if installed { Mode::Auto } else { Mode::Notify });
    if mode == Mode::Off {
        return;
    }
    let installs = mode == Mode::Auto && installed;
    // The main channel always checks signatures: its tags are free-form, so only the signature says main-build made it.
    let verify = cfg.verify_signature || cfg.channel == Channel::Main;
    // Looked for again every round, so installing cosign clears the problem without a restart.
    let cosign_missing = || verify && installs && find_cosign(cfg.cosign.as_deref(), &node.home).is_none();
    // Said at once, not only when a release comes out: the check is on and can't run.
    set_problem(judge_round(0, Round::Quiet, cosign_missing()).1);
    let mut failures = 0;
    let builder = || {
        reqwest::Client::builder()
            .user_agent(concat!("fleetlayer-node/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(120))
    };
    // The latest release is where github.com redirects: read from the redirect, never followed (sc-12166).
    let (client, no_redirect) = match (builder().build(), builder().redirect(reqwest::redirect::Policy::none()).build())
    {
        (Ok(c), Ok(n)) => (c, n),
        (Err(e), _) | (_, Err(e)) => return tracing::error!("update: {e}"),
    };
    let interval = Duration::from_secs(cfg.every_hours.max(1) * 3600);
    // Nodes that start together don't check together (sc-12166): the first check comes at a random point of the first
    // interval, after five minutes.
    tokio::time::sleep(Duration::from_secs(300) + interval.mul_f64(random_fraction())).await;
    let mut checks = Checks::default();
    loop {
        // Nothing new while a build is on trial, nor while the node isn't linked to its plane: a build that then can't
        // link was most likely the cause, and the build before it is the one that's known to work.
        let lib = lib_dir(&node.home);
        let waiting = crate::update_trial::on_trial(&lib) || (node.has_control && node.link.peer().await.is_none());
        let found = match cfg.channel {
            _ if waiting && installs => Ok(None),
            Channel::Releases => check(&no_redirect, &node.home).await.map(|r| r.map(|r| (r, None))),
            Channel::Main => {
                let plane = node.link.plane_commit().await;
                let untrusted = crate::hosted::untrusted(&node).then_some(&*node);
                check_main(&client, &node.home, cfg.min_age_minutes, node.has_control, plane.as_deref(), untrusted)
                    .await
                    .map(|r| r.map(|(r, b)| (r, Some(b))))
            }
        };
        let round = match found {
            Ok(Some((release, build))) if installs => {
                let cosign = find_cosign(cfg.cosign.as_deref(), &node.home);
                let check = verify.then_some(cosign.as_deref());
                let previous = std::fs::read_to_string(lib.join("VERSION")).ok().map(|v| v.trim().to_string());
                match install(&client, &node.home, &release, check, build.as_ref()).await {
                    Ok(()) => {
                        set_problem(None);
                        // On trial from its first start: rolled back unless it links within ten minutes.
                        let mut running = vec![];
                        for p in &node.plugins {
                            if matches!(p.status().await.state, crate::plugins::State::Running { .. }) {
                                running.push(p.name().to_string());
                            }
                        }
                        if let Some(p) = previous.filter(|p| !p.is_empty() && *p != release.tag_name)
                            && let Err(e) = crate::update_trial::begin(
                                &lib,
                                &release.tag_name,
                                &p,
                                running,
                                crate::update_trial::node_keys(&node),
                            )
                        {
                            tracing::warn!("putting the new build on trial (it won't be rolled back if it fails): {e}");
                        }
                        tracing::info!(version = %release.tag_name, "updated; restarting into the new version");
                        // The service manager starts the new binary.
                        std::process::exit(0);
                    }
                    Err(Refused::Signature(e)) => {
                        tracing::error!(version = %release.tag_name, "update refused, staying on this version: {e}");
                        Round::Refused { tag: release.tag_name, why: e.to_string() }
                    }
                    Err(Refused::Other(e)) => {
                        tracing::error!(version = %release.tag_name, "update failed: {e}");
                        Round::Failed { tag: release.tag_name, why: e.to_string() }
                    }
                }
            }
            Ok(Some((release, _))) => {
                tracing::info!(
                    version = %release.tag_name,
                    "a newer Fleetlayer release is out; this node was installed some other way, so update it there"
                );
                Round::Quiet
            }
            Ok(None) => {
                checks.passed();
                Round::Quiet
            }
            Err(e) => {
                tracing::warn!("update check: {e}");
                checks.failed(e.to_string(), jiff::Timestamp::now().as_second());
                Round::Quiet
            }
        };
        if !matches!(round, Round::Quiet) {
            checks.passed();
        }
        let (n, problem) = judge_round(failures, round, cosign_missing());
        failures = n;
        set_problem(problem.or_else(|| checks.problem(interval, jiff::Timestamp::now().as_second())));
        tokio::time::sleep(checks.next_wait(interval, random_fraction())).await;
    }
}

/// The first retry after a failed check, doubled each time it fails again, up to the interval.
const RETRY_FIRST: Duration = Duration::from_secs(300);

/// Failed update checks in a row (sc-12166): retried soon, and a problem in the node's health once they've failed for
/// longer than one interval, so a node falling behind is heard about, not found half a day later.
#[derive(Debug, Default)]
struct Checks {
    /// When the first of these failures was (seconds), and the last one's error.
    failing: Option<(i64, String)>,
    retry: Option<Duration>,
}

impl Checks {
    fn passed(&mut self) {
        *self = Checks::default();
    }

    fn failed(&mut self, why: String, now: i64) {
        let since = self.failing.as_ref().map_or(now, |(t, _)| *t);
        self.failing = Some((since, why));
    }

    fn problem(&self, interval: Duration, now: i64) -> Option<String> {
        let (since, why) = self.failing.as_ref()?;
        let hours = (now - since) / 3600;
        (now - since >= interval.as_secs() as i64).then(|| {
            format!("this node's update checks have failed for {hours} hours, so it may be falling behind: {why}")
        })
    }

    /// How long to wait for the next check: soon after a failure (backing off), else about an interval (±10%,
    /// `fraction` from 0 to 1), so nodes drift apart.
    fn next_wait(&mut self, interval: Duration, fraction: f64) -> Duration {
        if self.failing.is_some() {
            let wait = self.retry.unwrap_or(RETRY_FIRST).min(interval);
            self.retry = Some((wait * 2).min(interval));
            return wait;
        }
        interval.mul_f64(0.9 + 0.2 * fraction)
    }
}

/// A random number from 0 to 1.
fn random_fraction() -> f64 {
    let mut b = [0u8; 8];
    if getrandom::fill(&mut b).is_err() {
        return 0.5;
    }
    (u64::from_le_bytes(b) >> 11) as f64 / (1u64 << 53) as f64
}

/// The latest release, when it's newer than this binary and wasn't rolled back here. `client` doesn't follow
/// redirects: the latest release is where github.com redirects (`update_source::latest_tag`), not GitHub's API.
async fn check(client: &reqwest::Client, home: &Path) -> anyhow::Result<Option<Release>> {
    let tag = crate::update_source::latest_tag(client).await?;
    let held = crate::update_trial::is_held(&lib_dir(home), &tag);
    let r = Release { tag_name: tag, draft: false, published_at: None };
    Ok((newer(&r.tag_name, env!("CARGO_PKG_VERSION")) && !held).then_some(r))
}

/// The main build this node runs: the last one it installed, when this binary is that build.
fn own_build(lib: &Path) -> Option<Build> {
    let b: Build = serde_json::from_str(&std::fs::read_to_string(lib.join("build.json")).ok()?).ok()?;
    let me = fleetlayer_protocol::build::commit()?;
    b.commit.starts_with(me).then_some(b)
}

/// `0.4.30-12-gabc…` → (0, 4, 30, 12); a release's `0.4.30` → (0, 4, 30, 0).
fn describe_order(v: &str) -> Option<(u64, u64, u64, u64)> {
    let (x, y, z) = parse_version(v)?;
    let n = v.trim_start_matches('v').split('-').nth(1).and_then(|n| n.parse().ok()).unwrap_or(0);
    Some((x, y, z, n))
}

/// Whether `b` is newer than what this node runs: by height when this node's own build is known (`own`), else by its
/// describe-style version against this binary's release (a main build after the release, never the release's own
/// commit).
fn newer_build(b: &Build, own: Option<&Build>) -> bool {
    match own {
        Some(o) => b.height > o.height,
        None => {
            let same = fleetlayer_protocol::build::commit().is_some_and(|c| b.commit.starts_with(c));
            let me = describe_order(env!("CARGO_PKG_VERSION"));
            !same && matches!((describe_order(&b.version), me), (Some(v), Some(c)) if v > c)
        }
    }
}

/// The main builds published at least `min_age` minutes ago, leaving out those held here.
fn ripe<'a>(list: &'a [Release], lib: &Path, min_age: u64, now: jiff::Timestamp) -> Vec<&'a Release> {
    let cutoff = now.as_second() - (min_age as i64) * 60;
    list.iter()
        .filter(|r| !r.draft && is_main_tag(&r.tag_name) && !crate::update_trial::is_held(lib, &r.tag_name))
        .filter(|r| {
            r.published_at
                .as_deref()
                .and_then(|p| p.parse::<jiff::Timestamp>().ok())
                .is_some_and(|t| t.as_second() <= cutoff)
        })
        .collect()
}

/// A main build's `build.json`, from its download URL (a draft's, still being built, isn't there yet).
async fn fetch_build(client: &reqwest::Client, tag: &str) -> anyhow::Result<Build> {
    let url = crate::update_source::download_url(tag, "build.json");
    let b: Build = client.get(&url).send().await?.error_for_status()?.json().await?;
    anyhow::ensure!(b.tag == tag, "{tag}'s build.json names {}", b.tag);
    Ok(b)
}

/// Whether commit `build` is the plane's commit or one before it on main: from main's history here, else GitHub's
/// compare (the plane at or ahead). None when they can't be compared: neither, and no sign the plane is behind.
async fn at_or_before(
    client: &reqwest::Client,
    history: Option<&crate::update_source::History>,
    build: &str,
    plane: &str,
) -> anyhow::Result<Option<bool>> {
    if let Some(h) = history {
        return Ok(h.at_or_before(build, plane).await);
    }
    let v = compare(client, build, plane).await?;
    Ok(v.map(|v| matches!(v["status"].as_str(), Some("ahead" | "identical"))))
}

/// GitHub's compare of `base...head` on main's repository. None when GitHub can't compare them (404 or 422: a commit
/// it doesn't know, or one with no history in common): that pair is skipped, so one odd build can't end every round
/// (sc-10229). Anything else (a rate limit, the network) ends the round.
async fn compare(client: &reqwest::Client, base: &str, head: &str) -> anyhow::Result<Option<serde_json::Value>> {
    let r = client.get(format!("https://api.github.com/repos/{REPO}/compare/{base}...{head}")).send().await?;
    if matches!(r.status().as_u16(), 404 | 422) {
        tracing::warn!("GitHub can't compare {base} with {head} ({}): skipping it", r.status());
        return Ok(None);
    }
    Ok(Some(r.error_for_status()?.json().await?))
}

/// Whether `b`'s height is what main says: as many commits after `own`'s as GitHub counts from `own.commit` to
/// `b.commit` (sc-10227). A build.json with a made-up height, signed or not, would otherwise rank above every real build
/// and stop a node updating for good.
async fn height_holds(
    client: &reqwest::Client,
    history: Option<&crate::update_source::History>,
    own: &Build,
    b: &Build,
) -> anyhow::Result<bool> {
    if let Some(h) = history {
        let ahead = h.ahead_by(&own.commit, &b.commit).await;
        return Ok(ahead.is_some_and(|n| Some(n) == b.height.checked_sub(own.height)));
    }
    let v = compare(client, &own.commit, &b.commit).await?;
    Ok(v.is_some_and(|v| height_matches(&v, own, b)))
}

fn height_matches(compare: &serde_json::Value, own: &Build, b: &Build) -> bool {
    compare["status"].as_str() == Some("ahead")
        && compare["ahead_by"].as_u64().is_some_and(|n| Some(n) == b.height.checked_sub(own.height))
}

/// A commit as a plane names it: 12 to 40 lower-case hex.
pub fn commit_ok(c: &str) -> bool {
    (12..=40).contains(&c.len()) && c.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// How many builds a round reads (each a `build.json`; the feed lists about ten), and how many it compares with the
/// plane's commit.
const READ_BUILDS: usize = 20;
/// As many main builds as the releases feed usually holds: all of them too new means the feed is too thin to choose from.
const THIN_FEED: usize = 8;
const COMPARE_BUILDS: usize = 8;

/// The main build to update to: the highest ripe one (by its `build.json` height) that's newer than this node's and
/// at or before its control plane's commit, so the plane goes first. A node with a control plane waits until the plane
/// names its commit. Heights read here only choose; `install` checks the signed `build.json` is the one chosen.
async fn check_main(
    client: &reqwest::Client,
    home: &Path,
    min_age: u64,
    has_control: bool,
    plane: Option<&str>,
    untrusted: Option<&Node>,
) -> anyhow::Result<Option<(Release, Build)>> {
    let plane = plane.filter(|c| commit_ok(c));
    let now = jiff::Timestamp::now();
    // An untrusted plane that hasn't named its build for too long has no more say on when (sc-10787): the builds
    // below are then chosen as with no plane.
    if has_control && plane.is_none() {
        let since = plane_missing_since(home, now.as_second());
        if let Some(node) = untrusted.filter(|_| overrules(true, since, now.as_second())) {
            crate::hosted::refuse_notice(
                node,
                "a hold on the node's updates past three days",
                "it hasn't named its build for three days, so the main channel no longer waits for it",
            );
        } else {
            tracing::info!("the control plane hasn't named its build: the main channel waits for it");
            set_held(hold_problem(Some(since), None, now.as_second()));
            return Ok(None);
        }
    } else {
        plane_named(home);
    }
    // The newest builds from the releases feed, each by its build.json (sc-12166: never GitHub's API).
    let lib = lib_dir(home);
    let mut fetched: Vec<(Release, Build)> = vec![];
    let tags = crate::update_source::feed(client).await?;
    for tag in tags.iter().filter(|t| is_main_tag(t) && !crate::update_trial::is_held(&lib, t)).take(READ_BUILDS) {
        match fetch_build(client, tag).await {
            Ok(b) => {
                fetched.push((Release { tag_name: tag.clone(), draft: false, published_at: b.built_at.clone() }, b))
            }
            Err(e) => tracing::warn!("skipping a main build: {e}"),
        }
    }
    let list: Vec<Release> = fetched.iter().map(|(r, _)| r.clone()).collect();
    let ripe_tags: Vec<String> = ripe(&list, &lib, min_age, now).into_iter().map(|r| r.tag_name.clone()).collect();
    let mut builds: Vec<(Build, &Release)> =
        fetched.iter().filter(|(r, _)| ripe_tags.contains(&r.tag_name)).map(|(r, b)| (b.clone(), r)).collect();
    // The feed lists only the newest ten or so: when main publishes faster than min_age, none of those may be old enough,
    // and an older one isn't in it. Said, so it isn't silent (sc-12166).
    if builds.is_empty() && fetched.len() >= THIN_FEED {
        set_held(Some(format!(
            "the {} newest main builds are all under {min_age} minutes old, and the releases feed lists no older one, \
             so this node waits until main slows down",
            fetched.len()
        )));
        return Ok(None);
    }
    builds.sort_by_key(|(b, _)| std::cmp::Reverse(b.height));
    // This node's own build: the one it installed, else its commit's main build when there is one.
    let own = match own_build(&lib) {
        Some(b) => Some(b),
        None => match fleetlayer_protocol::build::commit() {
            Some(c) => fetch_build(client, &format!("main-{c}")).await.ok(),
            None => None,
        },
    };
    // Main's history, to compare commits without GitHub's API; GitHub's compare only where git isn't installed.
    let history = if builds.is_empty() { None } else { crate::update_source::History::fetched(home).await? };
    let mut compared = 0;
    // The oldest newer build passed over because the plane isn't on it yet, by when it was published.
    let mut behind: Option<(String, i64)> = None;
    for (b, r) in builds {
        if !newer_build(&b, own.as_ref()) {
            break;
        }
        if let Some(p) = plane {
            if compared == COMPARE_BUILDS {
                break;
            }
            compared += 1;
            match at_or_before(client, history.as_ref(), &b.commit, p).await? {
                Some(true) => {}
                // A build GitHub can't compare with the plane's commit: skipped, and no plane update would fix it.
                None => continue,
                Some(false) => {
                    let at = r.published_at.as_deref().and_then(|t| t.parse::<jiff::Timestamp>().ok());
                    // A build an untrusted plane has kept back for too long is taken anyway (sc-10787).
                    if let Some(node) = untrusted
                        && at.is_some_and(|t| overrules(true, t.as_second(), now.as_second()))
                    {
                        crate::hosted::refuse_notice(
                            node,
                            "a hold on the node's updates past three days",
                            &format!(
                                "{} has been out three days and it isn't on it, so the node takes it anyway",
                                b.tag
                            ),
                        );
                    } else {
                        if let Some(at) = at.map(|t| t.as_second())
                            && behind.as_ref().is_none_or(|(_, t)| at < *t)
                        {
                            behind = Some((b.tag.clone(), at));
                        }
                        continue;
                    }
                }
            }
        }
        if let Some(o) = own.as_ref().filter(|o| commit_ok(&o.commit)) {
            if compared == COMPARE_BUILDS {
                break;
            }
            compared += 1;
            if !height_holds(client, history.as_ref(), o, &b).await? {
                tracing::warn!(
                    "skipping {}: its height ({}) isn't main's count from this node's build",
                    b.tag,
                    b.height
                );
                continue;
            }
        }
        set_held(None);
        return Ok(Some(((*r).clone(), b)));
    }
    set_held(hold_problem(None, behind.as_ref().map(|(t, at)| (t.as_str(), *at)), now.as_second()));
    Ok(None)
}

fn set_held(p: Option<String>) {
    *HELD.lock().unwrap_or_else(|e| e.into_inner()) = p;
}

/// What to say when the main channel has waited on the control plane for over a day: it hasn't named its build since
/// `missing_since`, or a build it isn't on yet (`behind`: its tag and when it was published) has been out that long.
/// The plane goes first by design, so a plane that's stuck, or kept back on purpose, holds every node back with it,
/// security fixes included: the heartbeat says so.
fn hold_problem(missing_since: Option<i64>, behind: Option<(&str, i64)>, now: i64) -> Option<String> {
    let days = |since: i64| (now - since) as f64 / 86400.0;
    if let Some(since) = missing_since.filter(|s| now - s >= HOLD_AFTER_SECS) {
        return Some(format!(
            "the control plane hasn't named its build for {:.1} days, and the main channel updates nodes only after \
             their control plane: update the control plane",
            days(since)
        ));
    }
    let (tag, at) = behind.filter(|(_, at)| now - at >= HOLD_AFTER_SECS)?;
    Some(format!(
        "{tag} has been out {:.1} days and the control plane isn't on it yet, and the main channel updates nodes only \
         after their control plane: update the control plane",
        days(at)
    ))
}

/// Why `install` stopped: the signature check (reported as a problem) or anything else (logged).
#[derive(Debug)]
enum Refused {
    Signature(anyhow::Error),
    Other(anyhow::Error),
}

impl From<anyhow::Error> for Refused {
    fn from(e: anyhow::Error) -> Self {
        Refused::Other(e)
    }
}

impl From<reqwest::Error> for Refused {
    fn from(e: reqwest::Error) -> Self {
        Refused::Other(e.into())
    }
}

impl From<std::io::Error> for Refused {
    fn from(e: std::io::Error) -> Self {
        Refused::Other(e.into())
    }
}

async fn install(
    client: &reqwest::Client,
    home: &Path,
    release: &Release,
    cosign: Option<Option<&Path>>,
    build: Option<&Build>,
) -> Result<(), Refused> {
    let target = target().ok_or_else(|| anyhow::anyhow!("no release is built for this platform"))?;
    let tarball = format!("fleetlayer-{}-{target}.tar.gz", release.tag_name);
    let asset =
        |name: &str| -> anyhow::Result<String> { Ok(crate::update_source::download_url(&release.tag_name, name)) };
    let sums = client.get(asset("SHA256SUMS")?).send().await?.error_for_status()?.text().await?;
    let lib = lib_dir(home);
    let staging = lib.join(format!(".staging-{}", release.tag_name));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;
    // Before the tarball is downloaded: a refusal here leaves nothing behind but the staging folder.
    if let Some(cosign) = cosign {
        let checked = async {
            let cosign = cosign.ok_or_else(|| {
                anyhow::anyhow!("update.verify_signature is on, and cosign isn't installed (or update.cosign is wrong)")
            })?;
            let url = asset(BUNDLE).map_err(|_| anyhow::anyhow!("{} has no signature ({BUNDLE})", release.tag_name))?;
            let bundle = client.get(url).send().await?.error_for_status()?.bytes().await?;
            verify_signature(cosign, &staging, &release.tag_name, &sums, &bundle).await
        }
        .await;
        if let Err(e) = checked {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(Refused::Signature(e));
        }
    }
    let sum_of = |name: &str| {
        sums.lines().find_map(|l| l.split_once("  ").filter(|(_, n)| *n == name).map(|(h, _)| h.to_string()))
    };
    // A main build: the build.json SHA256SUMS covers (signed, when the signature was checked) must be the build chosen.
    let signed_build = match build {
        Some(chosen) => {
            let checked = async {
                let want =
                    sum_of("build.json").ok_or_else(|| anyhow::anyhow!("SHA256SUMS doesn't cover build.json"))?;
                let bytes = client.get(asset("build.json")?).send().await?.error_for_status()?.bytes().await?;
                anyhow::ensure!(hex::encode(Sha256::digest(&bytes)) == want, "build.json doesn't match SHA256SUMS");
                let b: Build = serde_json::from_slice(&bytes)?;
                anyhow::ensure!(
                    b.tag == release.tag_name
                        && b.height == chosen.height
                        && b.commit == chosen.commit
                        && b.built_at == chosen.built_at,
                    "the signed build.json isn't the build chosen ({} at height {}, not {} at {}; or built at another \
                     time than the one its soak was counted from)",
                    b.tag,
                    b.height,
                    chosen.tag,
                    chosen.height
                );
                Ok(bytes)
            }
            .await;
            match checked {
                Ok(b) => Some(b),
                Err(e) => {
                    let _ = std::fs::remove_dir_all(&staging);
                    return Err(Refused::Signature(e));
                }
            }
        }
        None => None,
    };
    let expected = sum_of(&tarball).ok_or_else(|| anyhow::anyhow!("SHA256SUMS lists no {tarball}"))?;
    let bytes = client.get(asset(&tarball)?).send().await?.error_for_status()?.bytes().await?;
    let actual = hex::encode(Sha256::digest(&bytes));
    if actual != expected {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(anyhow::anyhow!("{tarball}'s checksum is {actual}, and SHA256SUMS says {expected}").into());
    }
    let archive = staging.join(&tarball);
    std::fs::write(&archive, &bytes)?;
    let out = tokio::process::Command::new("tar").arg("-xzf").arg(&archive).arg("-C").arg(&staging).output().await?;
    if !out.status.success() {
        return Err(anyhow::anyhow!("tar: {}", String::from_utf8_lossy(&out.stderr).trim()).into());
    }
    let unpacked = staging.join(tarball.trim_end_matches(".tar.gz"));
    for b in BINARIES {
        if !unpacked.join(b).is_file() {
            return Err(anyhow::anyhow!("the release has no {b}").into());
        }
    }
    let dest = lib.join("versions").join(&release.tag_name);
    std::fs::create_dir_all(lib.join("versions"))?;
    let _ = std::fs::remove_dir_all(&dest);
    std::fs::rename(&unpacked, &dest)?;
    let _ = std::fs::remove_dir_all(&staging);
    if let Some(b) = &signed_build {
        std::fs::write(dest.join("build.json"), b)?;
    }
    activate(&lib, &dest, &release.tag_name, &home.join(".local/bin"))?;
    Ok(())
}

/// The journal of an activation under way: written once every new file is staged beside the live one, removed once
/// they're all in place. A node that starts and finds it finishes the activation (`recover`).
const JOURNAL: &str = ".activating";

/// Make the release unpacked in `release` (`<lib>/versions/<tag>/`) the live one, never leaving a mix of two releases:
///
/// 1. Stage: copy every binary to `.<name>.new` and the skills to `.skills.new` beside the live ones. Copying is what
///    a full disk or a killed process stops; if it fails, the staged files are removed and nothing live has changed.
/// 2. Write the journal (`.activating`, naming the tag).
/// 3. Commit: rename each staged file over the live one (a rename on the same disk needs no space), swap the skills,
///    write `VERSION`, link the binaries into `bin`, and remove the journal.
///
/// If the process dies during the commit, the next node to start finds the journal and finishes it from the staged
/// files (`recover`). Every binary keeps its path, so macOS keeps the permissions given to it.
pub fn activate(lib: &Path, release: &Path, tag: &str, bin: &Path) -> anyhow::Result<()> {
    for b in BINARIES {
        anyhow::ensure!(release.join(b).is_file(), "the release has no {b}");
    }
    // An earlier activation's journal: finish that one first, so this stage never overwrites files a journal names.
    recover(lib, bin).map_err(|e| e.context("finishing an earlier update that was left half done"))?;
    if let Err(e) = stage(lib, release) {
        unstage(lib);
        return Err(e.context("staging the new release beside the live one (nothing live has changed)"));
    }
    let tmp = lib.join(format!("{JOURNAL}.new"));
    std::fs::write(&tmp, format!("{tag}\n"))?;
    std::fs::rename(&tmp, lib.join(JOURNAL))?;
    let replaced = std::fs::read_to_string(lib.join("VERSION")).ok().map(|v| v.trim().to_string());
    commit(lib, tag, bin)?;
    // The live main build's build.json (none for a release): what the main channel compares against.
    match std::fs::read(release.join("build.json")) {
        Ok(b) => {
            let tmp = lib.join(".build.json.new");
            std::fs::write(&tmp, b)?;
            std::fs::rename(&tmp, lib.join("build.json"))?;
        }
        Err(_) => {
            let _ = std::fs::remove_file(lib.join("build.json"));
        }
    }
    prune_versions(&lib.join("versions"), tag, replaced.as_deref());
    Ok(())
}

/// Copy the release's binaries and skills beside the live ones, under temporary names.
fn stage(lib: &Path, release: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(lib)?;
    unstage(lib);
    for b in BINARIES {
        let staged = lib.join(format!(".{b}.new"));
        std::fs::copy(release.join(b), &staged)?;
        // On disk before the journal names it: after a power cut, a journal must never point at empty files.
        std::fs::File::open(&staged)?.sync_all()?;
    }
    // A release without skills still replaces the live ones (with none), as the installer does.
    let skills = lib.join(".skills.new");
    if release.join("skills").is_dir() {
        copy_dir(&release.join("skills"), &skills)?;
    } else {
        std::fs::create_dir_all(&skills)?;
    }
    sync_tree(&skills)?;
    std::fs::File::open(lib)?.sync_all()?;
    Ok(())
}

/// Flush a folder's files and the folder itself to disk.
fn sync_tree(dir: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            sync_tree(&entry.path())?;
        } else {
            std::fs::File::open(entry.path())?.sync_all()?;
        }
    }
    std::fs::File::open(dir)?.sync_all()
}

/// Remove whatever a stage left: staged binaries and skills, an old journal's temporary file.
fn unstage(lib: &Path) {
    for b in BINARIES {
        let _ = std::fs::remove_file(lib.join(format!(".{b}.new")));
    }
    let _ = std::fs::remove_dir_all(lib.join(".skills.new"));
    let _ = std::fs::remove_dir_all(lib.join(".skills.old"));
    let _ = std::fs::remove_file(lib.join(format!("{JOURNAL}.new")));
}

/// Put every staged file in place and remove the journal. A staged binary that's already gone was renamed into place
/// by an earlier commit that didn't finish, so committing twice is safe.
fn commit(lib: &Path, tag: &str, bin: &Path) -> anyhow::Result<()> {
    for b in BINARIES {
        let staged = lib.join(format!(".{b}.new"));
        if staged.exists() {
            std::fs::rename(&staged, lib.join(b))?;
        }
    }
    let (skills, new, old) = (lib.join("skills"), lib.join(".skills.new"), lib.join(".skills.old"));
    if new.is_dir() {
        let _ = std::fs::remove_dir_all(&old);
        if skills.symlink_metadata().is_ok() {
            std::fs::rename(&skills, &old)?;
        }
        std::fs::rename(&new, &skills)?;
    }
    let _ = std::fs::remove_dir_all(&old);
    let tmp = lib.join(".VERSION.new");
    std::fs::write(&tmp, format!("{tag}\n"))?;
    std::fs::rename(&tmp, lib.join("VERSION"))?;
    link_binaries(lib, bin)?;
    std::fs::remove_file(lib.join(JOURNAL))?;
    Ok(())
}

/// Finish an activation a stopped process left under way: the journal names its release, and the staged files are
/// still beside the live ones. Returns the tag it finished, or None when there was nothing to do.
pub fn recover(lib: &Path, bin: &Path) -> anyhow::Result<Option<String>> {
    let journal = lib.join(JOURNAL);
    let Ok(text) = std::fs::read_to_string(&journal) else { return Ok(None) };
    let tag = text.trim().to_string();
    anyhow::ensure!(
        !tag.is_empty() && !tag.contains('/'),
        "the activation journal {} names no release",
        journal.display()
    );
    commit(lib, &tag, bin)?;
    Ok(Some(tag))
}

/// Copy a folder of plain files and folders. Anything else in it (a symbolic link) is left out.
fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let (kind, dest) = (entry.file_type()?, to.join(entry.file_name()));
        if kind.is_dir() {
            copy_dir(&entry.path(), &dest)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), &dest)?;
        }
    }
    Ok(())
}

/// Keep the live release and the one it replaced under `versions/` (what a rollback goes back to), else the newest
/// other one, and delete the rest.
fn prune_versions(versions: &Path, live: &str, replaced: Option<&str>) {
    if let Some(keep) = replaced.filter(|r| *r != live && versions.join(r).is_dir()) {
        let Ok(entries) = std::fs::read_dir(versions) else { return };
        for e in entries.flatten() {
            let name = e.file_name();
            if e.file_type().is_ok_and(|t| t.is_dir()) && name != live && name != keep {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
        return;
    }
    let Ok(entries) = std::fs::read_dir(versions) else { return };
    let mut others: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()) && e.file_name() != live)
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    others.sort();
    others.pop();
    for (_, dir) in others {
        if let Err(e) = std::fs::remove_dir_all(&dir) {
            tracing::warn!(dir = %dir.display(), "removing an old release: {e}");
        }
    }
}

/// Point `<bin>/<name>` at `<dir>/<name>` for every binary, each swapped atomically (a new symlink renamed over the
/// old one).
pub fn link_binaries(dir: &Path, bin: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(bin)?;
    for b in BINARIES {
        let tmp = bin.join(format!(".{b}.new"));
        let _ = std::fs::remove_file(&tmp);
        std::os::unix::fs::symlink(dir.join(b), &tmp)?;
        std::fs::rename(&tmp, bin.join(b))?;
    }
    Ok(())
}

/// Link `<bin>/<name>` to `<dir>/<name>` for each binary `dir` has that `bin` has no link to yet (or a dangling one).
/// Leaves existing links alone: a person who pointed one elsewhere keeps it.
pub fn link_missing(dir: &Path, bin: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(bin)?;
    for b in BINARIES {
        let (src, link) = (dir.join(b), bin.join(b));
        if !src.is_file() || link.exists() {
            continue;
        }
        let tmp = bin.join(format!(".{b}.new"));
        let _ = std::fs::remove_file(&tmp);
        std::os::unix::fs::symlink(&src, &tmp)?;
        std::fs::rename(&tmp, &link)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rel(tag: &str, published: &str, draft: bool) -> Release {
        Release { tag_name: tag.into(), draft, published_at: Some(published.into()) }
    }

    #[test]
    fn main_builds_are_signed_by_the_main_build_workflow_on_main() {
        assert!(is_main_tag("main-0123456789ab"));
        for bad in ["main-0123456789a", "main-0123456789AB", "main-0123456789abc", "v0.5.0", "main-"] {
            assert!(!is_main_tag(bad), "{bad}");
        }
        assert!(signer("main-0123456789ab").ends_with("/.github/workflows/main-build.yml@refs/heads/main"));
        assert!(signer("v0.5.0").ends_with("/.github/workflows/release.yml@refs/tags/v0.5.0"));
        let c: UpdateConfig = yaml_serde::from_str("channel: main\nmin_age_minutes: 45").unwrap();
        assert_eq!((c.channel, c.min_age_minutes), (Channel::Main, 45));
        assert_eq!(UpdateConfig::default().channel, Channel::Releases);
        assert_eq!(UpdateConfig::default().min_age_minutes, 30);
    }

    #[test]
    fn only_published_main_builds_old_enough_and_not_held_are_ripe() {
        let lib = tempfile::tempdir().unwrap();
        let now: jiff::Timestamp = "2026-12-06T12:00:00Z".parse().unwrap();
        let list = vec![
            rel("main-aaaaaaaaaaaa", "2026-12-06T11:00:00Z", false),
            rel("main-bbbbbbbbbbbb", "2026-12-06T11:50:00Z", false), // ten minutes old: not yet
            rel("main-cccccccccccc", "2026-12-06T11:20:00Z", true),  // a draft: still being built
            rel("v0.4.30", "2026-12-06T10:00:00Z", false),
            rel("main-dddddddddddd", "2026-12-06T11:15:00Z", false),
        ];
        let tags: Vec<&str> = ripe(&list, lib.path(), 30, now).into_iter().map(|r| r.tag_name.as_str()).collect();
        assert_eq!(tags, ["main-aaaaaaaaaaaa", "main-dddddddddddd"]);
    }

    #[test]
    fn a_main_build_is_newer_by_height_or_after_the_release_this_node_runs() {
        let b = |h, v: &str| Build {
            tag: "main-x".into(),
            commit: "f".repeat(40),
            version: v.into(),
            height: h,
            migrations: None,
            built_at: None,
        };
        let own = b(100, "0.1.0-3-gabc");
        assert!(newer_build(&b(101, "0.0.1"), Some(&own)));
        assert!(!newer_build(&b(100, "9.9.9"), Some(&own)), "the same height");
        assert!(!newer_build(&b(99, "9.9.9"), Some(&own)), "a downgrade");
        // From a release: any main build at or past this version.
        let me = env!("CARGO_PKG_VERSION");
        assert!(newer_build(&b(1, &format!("{me}-4-gabcdef012345")), None));
        assert!(!newer_build(&b(1, "0.0.1-4-gabcdef012345"), None), "a build from before this release");
        assert!(!newer_build(&b(1, me), None), "the release's own commit");
        assert_eq!(describe_order("0.4.30-12-gabc"), Some((0, 4, 30, 12)));
        assert_eq!(describe_order("0.4.30"), Some((0, 4, 30, 0)));
        assert!(commit_ok("0123456789ab") && !commit_ok("0123456789") && !commit_ok("0123456789aé"));
    }

    #[test]
    fn signature_check_is_off_unless_asked_for() {
        let c: UpdateConfig = yaml_serde::from_str("mode: auto").unwrap();
        assert!(!c.verify_signature);
        assert_eq!(c.every_hours, 6);
        assert!(!UpdateConfig::default().verify_signature);
        let c: UpdateConfig = yaml_serde::from_str("verify_signature: true\ncosign: /opt/cosign").unwrap();
        assert!(c.verify_signature);
        assert_eq!(c.cosign.as_deref(), Some(Path::new("/opt/cosign")));
    }

    #[test]
    fn the_signer_is_the_release_workflow_at_the_tag() {
        assert_eq!(
            signer("v0.5.0"),
            "https://github.com/fleetlayer/fleetlayer/.github/workflows/release.yml@refs/tags/v0.5.0"
        );
    }

    #[test]
    fn a_configured_cosign_must_be_an_executable_file() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        assert_eq!(find_cosign(Some(&home.path().join("nope")), home.path()), None);
        let c = home.path().join("cosign");
        std::fs::write(&c, "").unwrap();
        assert_eq!(find_cosign(Some(&c), home.path()), None, "not executable");
        std::fs::set_permissions(&c, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(find_cosign(Some(&c), home.path()), Some(c));
    }

    #[test]
    fn a_refused_signature_is_a_problem_at_once_and_other_failures_from_the_second() {
        let refused = || Round::Refused { tag: "v0.5.0".into(), why: "no signature".into() };
        let failed = || Round::Failed { tag: "v0.5.0".into(), why: "disk full".into() };
        let (n, p) = judge_round(0, refused(), false);
        assert_eq!(n, 0);
        assert!(p.unwrap().contains("v0.5.0 was refused"));
        let (n, p) = judge_round(0, failed(), false);
        assert_eq!((n, p), (1, None), "one failure can be a blip");
        let (n, p) = judge_round(n, failed(), false);
        assert_eq!(n, 2);
        assert!(p.unwrap().contains("failed 2 times in a row"));
        assert_eq!(judge_round(n, Round::Quiet, false), (0, None), "nothing newer: clear");
    }

    #[test]
    fn a_missing_cosign_is_said_every_round_and_clears_once_its_there() {
        let p = judge_round(0, Round::Quiet, true).1.unwrap();
        assert!(p.contains("cosign isn't installed"), "{p}");
        let refused = Round::Refused { tag: "v0.5.0".into(), why: "x".into() };
        assert!(judge_round(0, refused, true).1.unwrap().contains("cosign isn't installed"));
        assert_eq!(judge_round(0, Round::Quiet, false).1, None);
    }

    /// A stand-in cosign that records its arguments and answers as told.
    fn fake_cosign(dir: &Path, exit: i32) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let c = dir.join("cosign");
        std::fs::write(
            &c,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > {}/args\necho 'Error: none of the expected identities matched' >&2\nexit {exit}\n",
                dir.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&c, std::fs::Permissions::from_mode(0o755)).unwrap();
        c
    }

    #[tokio::test]
    async fn cosign_is_asked_for_the_release_workflows_signature_at_the_tag() {
        crate::test_watchdog::watch();
        let dir = tempfile::tempdir().unwrap();
        let cosign = fake_cosign(dir.path(), 0);
        verify_signature(&cosign, dir.path(), "v0.5.0", "abc  x.tar.gz\n", b"{}").await.unwrap();
        let args = std::fs::read_to_string(dir.path().join("args")).unwrap();
        let args: Vec<&str> = args.lines().collect();
        assert_eq!(args[0], "verify-blob");
        let after = |flag: &str| args[args.iter().position(|a| *a == flag).unwrap() + 1];
        assert_eq!(after("--certificate-identity"), signer("v0.5.0"));
        assert_eq!(after("--certificate-oidc-issuer"), OIDC_ISSUER);
        assert_eq!(after("--certificate-github-workflow-repository"), REPO);
        assert_eq!(after("--certificate-github-workflow-trigger"), "push");
        assert_eq!(after("--certificate-github-workflow-ref"), "refs/tags/v0.5.0");
        assert_eq!(after("--bundle"), dir.path().join(BUNDLE).to_str().unwrap());
        assert_eq!(*args.last().unwrap(), dir.path().join("SHA256SUMS").to_str().unwrap());
        assert_eq!(std::fs::read_to_string(dir.path().join("SHA256SUMS")).unwrap(), "abc  x.tar.gz\n");
    }

    #[test]
    fn a_main_build_is_pinned_to_its_trigger_and_ref() {
        let run = signer_run("main-0123456789ab");
        assert_eq!(run[1].1, "workflow_run");
        assert_eq!(run[2].1, "refs/heads/main");
    }

    #[test]
    fn since_when_the_plane_hasnt_named_its_build_outlives_a_restart() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(plane_missing_since(home.path(), 100), 100);
        *PLANE_MISSING_SINCE.lock().unwrap() = None; // a restart
        assert_eq!(plane_missing_since(home.path(), 500), 100, "kept on disk");
        plane_named(home.path());
        assert_eq!(plane_missing_since(home.path(), 900), 900, "named, then missing again: from then");
        plane_named(home.path());
    }

    #[test]
    fn an_untrusted_plane_holds_updates_back_three_days_at_most() {
        let day = 24 * 3600;
        assert!(!overrules(true, 0, 3 * day - 1));
        assert!(overrules(true, 0, 3 * day));
        assert!(!overrules(false, 0, 30 * day), "a control plane the node trusts decides when, however long");
    }

    #[test]
    fn a_plane_holding_the_main_channel_back_for_a_day_is_said() {
        let now = 1_000_000_000;
        let day = 86_400;
        // Under a day: the plane goes first by design, nothing to say.
        assert_eq!(hold_problem(Some(now - day + 60), None, now), None);
        assert_eq!(hold_problem(None, Some(("main-0123456789ab", now - 3600)), now), None);
        assert_eq!(hold_problem(None, None, now), None);
        // A plane that hasn't named its build for a day.
        let p = hold_problem(Some(now - 2 * day), None, now).unwrap();
        assert!(p.contains("hasn't named its build for 2.0 days"), "{p}");
        assert!(p.contains("update the control plane"), "{p}");
        // A plane behind a build that's been out a day and a half.
        let p = hold_problem(None, Some(("main-0123456789ab", now - day - day / 2)), now).unwrap();
        assert!(p.starts_with("main-0123456789ab has been out 1.5 days"), "{p}");
    }

    /// A failed check is tried again soon, backing off up to the interval; once checks have failed for an interval it's a
    /// problem in the node's health; a check that works ends both (sc-12166).
    #[test]
    fn failed_checks_are_retried_soon_and_said_after_an_interval() {
        let hour = Duration::from_secs(3600);
        let interval = 3 * hour;
        let mut c = Checks::default();
        let wait = c.next_wait(interval, 0.5);
        assert!((interval.mul_f64(0.9)..=interval.mul_f64(1.1)).contains(&wait), "about an interval: {wait:?}");
        assert_eq!(c.next_wait(interval, 0.0), interval.mul_f64(0.9));
        c.failed("403 rate limit exceeded".into(), 1_000);
        let waits: Vec<u64> = (0..7).map(|_| c.next_wait(interval, 0.5).as_secs()).collect();
        assert_eq!(waits, [300, 600, 1200, 2400, 4800, 9600, 10800], "backing off to the interval");
        assert_eq!(c.problem(interval, 1_000 + 3600), None, "not yet: under an interval");
        c.failed("403 rate limit exceeded".into(), 1_000 + 3 * 3600);
        let p = c.problem(interval, 1_000 + 3 * 3600).unwrap();
        assert!(p.contains("failed for 3 hours") && p.contains("403"), "{p}");
        c.passed();
        assert_eq!(c.problem(interval, 1_000 + 4 * 3600), None);
        assert_eq!(c.next_wait(interval, 1.0), interval.mul_f64(1.1));
        let r = random_fraction();
        assert!((0.0..1.0).contains(&r), "{r}");
    }

    #[test]
    fn a_height_must_match_mains_count_of_commits() {
        let b = |h: u64| Build {
            tag: format!("main-{h:012x}"),
            commit: format!("{h:040x}"),
            version: "0.4.29-1-gabc".into(),
            height: h,
            migrations: None,
            built_at: None,
        };
        let cmp = |status: &str, n: u64| serde_json::json!({"status": status, "ahead_by": n});
        assert!(height_matches(&cmp("ahead", 5), &b(100), &b(105)));
        assert!(!height_matches(&cmp("ahead", 5), &b(100), &b(1_000_000)), "a made-up height");
        assert!(!height_matches(&cmp("diverged", 5), &b(100), &b(105)), "not after this node's build");
        assert!(!height_matches(&cmp("ahead", 5), &b(100), &b(50)), "lower than this node's");
    }

    #[tokio::test]
    async fn a_signature_cosign_refuses_is_an_error_with_its_reason() {
        crate::test_watchdog::watch();
        let dir = tempfile::tempdir().unwrap();
        let cosign = fake_cosign(dir.path(), 1);
        let e = verify_signature(&cosign, dir.path(), "v0.5.0", "", b"{}").await.unwrap_err().to_string();
        assert!(e.contains("refused v0.5.0's signature"), "{e}");
        assert!(e.contains("none of the expected identities matched"), "{e}");
    }

    #[test]
    fn versions_compare_numerically() {
        assert!(newer("v0.2.0", "0.1.9"));
        assert!(newer("v0.10.0", "0.9.0"));
        assert!(!newer("v0.1.0", "0.1.0"));
        assert!(!newer("v0.1.0", "0.2.0"));
        assert!(!newer("nightly", "0.1.0"));
        assert_eq!(parse_version("v1.2.3-rc1"), Some((1, 2, 3)));
    }

    /// The binaries a node updates are the ones a release ships (sc-10501), so a new one can't be left out again.
    #[test]
    fn binaries_match_the_release_workflows() {
        let ours: std::collections::BTreeSet<&str> = BINARIES.iter().copied().collect();
        assert_eq!(ours.len(), BINARIES.len(), "a binary is named twice");
        for (name, yml) in [
            ("release.yml", include_str!("../../../.github/workflows/release.yml")),
            ("main-macos.yml", include_str!("../../../.github/workflows/main-macos.yml")),
        ] {
            let doc: serde_json::Value = yaml_serde::from_str(yml).unwrap();
            let list = doc["jobs"]["build"]["env"]["BINARIES"]
                .as_str()
                .unwrap_or_else(|| panic!("{name}: jobs.build.env.BINARIES"));
            let theirs: std::collections::BTreeSet<&str> = list.split_whitespace().collect();
            assert_eq!(ours, theirs, "update.rs's BINARIES and {name}'s differ");
        }
        // install.sh installs the same set (it skips one an older release doesn't have yet).
        let install = include_str!("../../../install.sh");
        let line = install.lines().find_map(|l| l.strip_prefix("binaries=\"")).expect("install.sh: binaries=\"…\"");
        let theirs: std::collections::BTreeSet<&str> = line.trim_end_matches('"').split_whitespace().collect();
        assert_eq!(ours, theirs, "update.rs's BINARIES and install.sh's differ");
    }

    fn release(dir: &Path, content: &str, skill: Option<&str>) {
        std::fs::create_dir_all(dir).unwrap();
        for b in BINARIES {
            std::fs::write(dir.join(b), content).unwrap();
        }
        if let Some(s) = skill {
            std::fs::create_dir_all(dir.join("skills").join(s)).unwrap();
            std::fs::write(dir.join("skills").join(s).join("SKILL.md"), content).unwrap();
        }
    }

    #[test]
    fn an_update_replaces_the_binaries_at_the_same_path() {
        let d = tempfile::tempdir().unwrap();
        let (lib, bin) = (d.path().join("lib"), d.path().join("bin"));
        for (tag, skill) in [("v1", "one"), ("v2", "two"), ("v3", "two")] {
            release(&lib.join("versions").join(tag), tag, Some(skill));
            activate(&lib, &lib.join("versions").join(tag), tag, &bin).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let node = lib.join("fleetlayer-node");
        assert_eq!(std::fs::read_to_string(&node).unwrap(), "v3");
        assert_eq!(std::fs::read_link(bin.join("fleetlayer-node")).unwrap(), node, "the link names the live path");
        assert_eq!(std::fs::read_to_string(lib.join("VERSION")).unwrap(), "v3\n");
        assert!(lib.join("skills/two/SKILL.md").is_file());
        assert!(!lib.join("skills/one").exists(), "a skill the new release doesn't ship is gone");
        assert!(!lib.join("versions/v1").exists(), "only the live release and the one before are kept");
        assert!(lib.join("versions/v2/fleetlayer-node").is_file());
        assert!(lib.join("versions/v3/fleetlayer-node").is_file());
        let left: Vec<_> = std::fs::read_dir(&lib).unwrap().flatten().map(|e| e.file_name()).collect();
        assert!(left.iter().all(|n| !n.to_string_lossy().starts_with('.')), "no temporary file is left: {left:?}");
    }

    #[test]
    fn a_release_with_a_binary_missing_changes_nothing() {
        let d = tempfile::tempdir().unwrap();
        let (lib, bin) = (d.path().join("lib"), d.path().join("bin"));
        release(&lib.join("versions/v1"), "v1", None);
        activate(&lib, &lib.join("versions/v1"), "v1", &bin).unwrap();
        release(&lib.join("versions/v2"), "v2", None);
        std::fs::remove_file(lib.join("versions/v2/fleetlayer-cookies")).unwrap();
        assert!(activate(&lib, &lib.join("versions/v2"), "v2", &bin).is_err());
        assert_eq!(std::fs::read_to_string(lib.join("fleetlayer")).unwrap(), "v1");
        assert_eq!(std::fs::read_to_string(lib.join("VERSION")).unwrap(), "v1\n");
    }

    #[test]
    fn a_stage_that_fails_changes_nothing_live() {
        let d = tempfile::tempdir().unwrap();
        let (lib, bin) = (d.path().join("lib"), d.path().join("bin"));
        release(&lib.join("versions/v1"), "v1", Some("one"));
        activate(&lib, &lib.join("versions/v1"), "v1", &bin).unwrap();
        release(&lib.join("versions/v2"), "v2", Some("two"));
        // A staged file that can't be written (as a full disk would stop it), after earlier ones were copied.
        let last = BINARIES.last().unwrap();
        std::fs::create_dir_all(lib.join(format!(".{last}.new")).join("in-the-way")).unwrap();
        assert!(activate(&lib, &lib.join("versions/v2"), "v2", &bin).is_err());
        for b in BINARIES {
            assert_eq!(std::fs::read_to_string(lib.join(b)).unwrap(), "v1", "{b} is still v1");
        }
        assert_eq!(std::fs::read_to_string(lib.join("VERSION")).unwrap(), "v1\n");
        assert!(lib.join("skills/one").is_dir());
        assert!(!lib.join(JOURNAL).exists());
        assert!(!lib.join(".fleetlayer.new").exists(), "the staged copies are removed");
    }

    #[test]
    fn a_commit_cut_short_is_finished_by_the_next_node() {
        let d = tempfile::tempdir().unwrap();
        let (lib, bin) = (d.path().join("lib"), d.path().join("bin"));
        release(&lib.join("versions/v1"), "v1", Some("one"));
        activate(&lib, &lib.join("versions/v1"), "v1", &bin).unwrap();
        assert_eq!(recover(&lib, &bin).unwrap(), None, "nothing under way");
        release(&lib.join("versions/v2"), "v2", Some("two"));
        // What a process killed halfway through the commit leaves: staged, journalled, the first binaries renamed.
        stage(&lib, &lib.join("versions/v2")).unwrap();
        std::fs::write(lib.join(JOURNAL), "v2\n").unwrap();
        for b in &BINARIES[..3] {
            std::fs::rename(lib.join(format!(".{b}.new")), lib.join(b)).unwrap();
        }
        assert_eq!(std::fs::read_to_string(lib.join(BINARIES[0])).unwrap(), "v2");
        assert_eq!(std::fs::read_to_string(lib.join(BINARIES[5])).unwrap(), "v1", "a mix, as the crash left it");
        assert_eq!(recover(&lib, &bin).unwrap().as_deref(), Some("v2"));
        for b in BINARIES {
            assert_eq!(std::fs::read_to_string(lib.join(b)).unwrap(), "v2", "{b} is v2");
        }
        assert_eq!(std::fs::read_to_string(lib.join("VERSION")).unwrap(), "v2\n");
        assert!(lib.join("skills/two").is_dir() && !lib.join("skills/one").exists());
        assert!(!lib.join(JOURNAL).exists());
        assert_eq!(recover(&lib, &bin).unwrap(), None, "finished once");
        let left: Vec<_> = std::fs::read_dir(&lib).unwrap().flatten().map(|e| e.file_name()).collect();
        assert!(left.iter().all(|n| !n.to_string_lossy().starts_with('.')), "no temporary file is left: {left:?}");
    }

    #[test]
    fn a_new_update_finishes_a_journalled_one_before_staging_over_it() {
        let d = tempfile::tempdir().unwrap();
        let (lib, bin) = (d.path().join("lib"), d.path().join("bin"));
        release(&lib.join("versions/v1"), "v1", Some("one"));
        activate(&lib, &lib.join("versions/v1"), "v1", &bin).unwrap();
        // v2's commit stopped after one rename, and the node carried on.
        release(&lib.join("versions/v2"), "v2", Some("two"));
        stage(&lib, &lib.join("versions/v2")).unwrap();
        std::fs::write(lib.join(JOURNAL), "v2\n").unwrap();
        std::fs::rename(lib.join(format!(".{}.new", BINARIES[0])), lib.join(BINARIES[0])).unwrap();
        // v3 comes out: v2 is finished first, then v3 goes in whole.
        release(&lib.join("versions/v3"), "v3", None);
        activate(&lib, &lib.join("versions/v3"), "v3", &bin).unwrap();
        for b in BINARIES {
            assert_eq!(std::fs::read_to_string(lib.join(b)).unwrap(), "v3", "{b} is v3");
        }
        assert_eq!(std::fs::read_to_string(lib.join("VERSION")).unwrap(), "v3\n");
        assert!(!lib.join(JOURNAL).exists());
        assert!(
            lib.join("skills").is_dir() && std::fs::read_dir(lib.join("skills")).unwrap().next().is_none(),
            "v3 ships no skills"
        );
    }

    #[test]
    fn symlinks_swap_to_the_new_version() {
        let d = tempfile::tempdir().unwrap();
        let (v1, v2, bin) = (d.path().join("v1"), d.path().join("v2"), d.path().join("bin"));
        for v in [&v1, &v2] {
            std::fs::create_dir_all(v).unwrap();
            for b in BINARIES {
                std::fs::write(v.join(b), "x").unwrap();
            }
        }
        link_binaries(&v1, &bin).unwrap();
        link_binaries(&v2, &bin).unwrap();
        assert_eq!(std::fs::read_link(bin.join("fleetlayer-node")).unwrap(), v2.join("fleetlayer-node"));
    }

    #[test]
    fn a_binary_the_old_node_didnt_link_is_linked_on_start() {
        let d = tempfile::tempdir().unwrap();
        let (v, bin) = (d.path().join("v2"), d.path().join("bin"));
        std::fs::create_dir_all(&v).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        for b in BINARIES {
            std::fs::write(v.join(b), "x").unwrap();
        }
        std::fs::write(d.path().join("mine"), "x").unwrap();
        std::os::unix::fs::symlink(d.path().join("mine"), bin.join("fleetlayer")).unwrap();
        link_missing(&v, &bin).unwrap();
        assert_eq!(std::fs::read_link(bin.join("fleetlayer")).unwrap(), d.path().join("mine"), "left alone");
        assert_eq!(
            std::fs::read_link(bin.join("fleetlayer-claude-accounts")).unwrap(),
            v.join("fleetlayer-claude-accounts")
        );
    }

    #[test]
    fn this_platform_has_a_target() {
        assert!(target().is_some());
    }
}
