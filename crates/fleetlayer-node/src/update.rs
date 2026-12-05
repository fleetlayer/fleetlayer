//! Self-update from Fleetlayer's GitHub releases.
//!
//! ```yaml
//! update:
//!   mode: auto        # auto | notify | off (default: auto when installed by the installer, else notify)
//!   every_hours: 6
//!   verify_signature: false   # true: install only a release whose SHA256SUMS carries the release workflow's cosign signature
//!   cosign: /usr/local/bin/cosign   # optional; else cosign is looked for on PATH and in the usual install folders
//! ```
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

const REPO: &str = "fleetlayer/fleetlayer";
pub const BINARIES: &[&str] = &[
    "fleetlayer",
    "fleetlayer-node",
    "fleetlayer-herdr",
    "fleetlayer-rex",
    "fleetlayer-tmux",
    "fleetlayer-claude-code",
    "fleetlayer-harness",
    "fleetlayer-acp",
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
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Auto,
    #[default]
    Notify,
    Off,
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
}

impl Default for UpdateConfig {
    fn default() -> Self {
        UpdateConfig { mode: None, every_hours: six(), verify_signature: false, cosign: None }
    }
}

fn six() -> u64 {
    6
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

/// Why updates are being refused, for the heartbeat and the node's status.
pub fn problem() -> Option<String> {
    PROBLEM.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The identity a release's signature must name: the release workflow, run for that tag.
fn signer(tag: &str) -> String {
    format!("https://github.com/{REPO}/.github/workflows/release.yml@refs/tags/{tag}")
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
    let run = tokio::process::Command::new(cosign)
        .arg("verify-blob")
        .arg("--bundle")
        .arg(&bundle_path)
        .arg("--certificate-identity")
        .arg(signer(tag))
        .arg("--certificate-oidc-issuer")
        .arg(OIDC_ISSUER)
        .arg(&sums_path)
        .kill_on_drop(true)
        .output();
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

#[derive(Debug, Deserialize)]
struct Release {
    tag_name: String,
    assets: Vec<Asset>,
}

#[derive(Debug, Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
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
    let mode = cfg.mode.unwrap_or(if installed { Mode::Auto } else { Mode::Notify });
    if mode == Mode::Off {
        return;
    }
    let installs = mode == Mode::Auto && installed;
    // Looked for again every round, so installing cosign clears the problem without a restart.
    let cosign_missing =
        || cfg.verify_signature && installs && find_cosign(cfg.cosign.as_deref(), &node.home).is_none();
    // Said at once, not only when a release comes out: the check is on and can't run.
    set_problem(judge_round(0, Round::Quiet, cosign_missing()).1);
    let mut failures = 0;
    let client = match reqwest::Client::builder()
        .user_agent(concat!("fleetlayer-node/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(120))
        .build()
    {
        Ok(c) => c,
        Err(e) => return tracing::error!("update: {e}"),
    };
    tokio::time::sleep(Duration::from_secs(300)).await;
    loop {
        let round = match check(&client).await {
            Ok(Some(release)) if installs => {
                let cosign = find_cosign(cfg.cosign.as_deref(), &node.home);
                let check = cfg.verify_signature.then_some(cosign.as_deref());
                match install(&client, &node.home, &release, check).await {
                    Ok(()) => {
                        set_problem(None);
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
            Ok(Some(release)) => {
                tracing::info!(
                    version = %release.tag_name,
                    "a newer Fleetlayer release is out; this node was installed some other way, so update it there"
                );
                Round::Quiet
            }
            Ok(None) => Round::Quiet,
            Err(e) => {
                tracing::warn!("update check: {e}");
                Round::Quiet
            }
        };
        let (n, problem) = judge_round(failures, round, cosign_missing());
        failures = n;
        set_problem(problem);
        tokio::time::sleep(Duration::from_secs(cfg.every_hours.max(1) * 3600)).await;
    }
}

/// The latest release, when it's newer than this binary.
async fn check(client: &reqwest::Client) -> anyhow::Result<Option<Release>> {
    let r: Release = client
        .get(format!("https://api.github.com/repos/{REPO}/releases/latest"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(newer(&r.tag_name, env!("CARGO_PKG_VERSION")).then_some(r))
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
) -> Result<(), Refused> {
    let target = target().ok_or_else(|| anyhow::anyhow!("no release is built for this platform"))?;
    let tarball = format!("fleetlayer-{}-{target}.tar.gz", release.tag_name);
    let asset = |name: &str| {
        release
            .assets
            .iter()
            .find(|a| a.name == name)
            .map(|a| a.browser_download_url.clone())
            .ok_or_else(|| anyhow::anyhow!("the release has no {name}"))
    };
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
    let expected = sums
        .lines()
        .find_map(|l| l.split_once("  ").filter(|(_, n)| *n == tarball).map(|(h, _)| h.to_string()))
        .ok_or_else(|| anyhow::anyhow!("SHA256SUMS lists no {tarball}"))?;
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
    Ok(activate(&lib, &dest, &release.tag_name, &home.join(".local/bin"))?)
}

/// Make the release unpacked in `release` (`<lib>/versions/<tag>/`) the live one: copy each binary into `lib` under a
/// temporary name and rename it over the live file, so every binary keeps its path and is never half-written; swap
/// the skills folder; write `VERSION`; point `bin`'s symlinks at the live binaries; keep the newest two releases
/// under `versions/`.
pub fn activate(lib: &Path, release: &Path, tag: &str, bin: &Path) -> anyhow::Result<()> {
    for b in BINARIES {
        anyhow::ensure!(release.join(b).is_file(), "the release has no {b}");
    }
    for b in BINARIES {
        let tmp = lib.join(format!(".{b}.new"));
        let _ = std::fs::remove_file(&tmp);
        std::fs::copy(release.join(b), &tmp)?;
        std::fs::rename(&tmp, lib.join(b))?;
    }
    let (skills, new, old) = (lib.join("skills"), lib.join(".skills.new"), lib.join(".skills.old"));
    let _ = std::fs::remove_dir_all(&new);
    let _ = std::fs::remove_dir_all(&old);
    if release.join("skills").is_dir() {
        copy_dir(&release.join("skills"), &new)?;
    }
    if skills.symlink_metadata().is_ok() {
        std::fs::rename(&skills, &old)?;
    }
    if new.is_dir() {
        std::fs::rename(&new, &skills)?;
    }
    let _ = std::fs::remove_dir_all(&old);
    let tmp = lib.join(".VERSION.new");
    std::fs::write(&tmp, format!("{tag}\n"))?;
    std::fs::rename(&tmp, lib.join("VERSION"))?;
    link_binaries(lib, bin)?;
    prune_versions(&lib.join("versions"), tag);
    Ok(())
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

/// Keep the live release and the newest other one under `versions/`, and delete the rest.
fn prune_versions(versions: &Path, live: &str) {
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
        assert_eq!(after("--bundle"), dir.path().join(BUNDLE).to_str().unwrap());
        assert_eq!(*args.last().unwrap(), dir.path().join("SHA256SUMS").to_str().unwrap());
        assert_eq!(std::fs::read_to_string(dir.path().join("SHA256SUMS")).unwrap(), "abc  x.tar.gz\n");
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
