//! Where the update check reads GitHub from, without its API (sc-12166). api.github.com allows 60 unauthenticated
//! requests an hour per address, shared with everything else behind the same NAT: a fleet's nodes checking together
//! used them up and stayed on an old build for half a day. So:
//!
//! - the latest release is where `github.com/<repo>/releases/latest` redirects (drafts and prereleases left out, as the
//!   API leaves them), read from its `Location` without following it;
//! - main builds are the newest entries of `releases.atom` (about ten, in no reliable order: sorted by height after),
//!   and each build's files are its release download URLs, which a specific tag is fetched by directly;
//! - whether one commit is before another on main, and how far, comes from a bare clone of main without file contents
//!   (`--filter=tree:0`, its whole history: about 2 MB), fetched each round. Without git, GitHub's compare API is
//!   asked instead, as before.

use std::path::{Path, PathBuf};

use anyhow::Context;

pub(crate) const REPO: &str = "fleetlayer/fleetlayer";

/// A release file's download URL: not the API, and not counted against its limit.
pub(crate) fn download_url(tag: &str, name: &str) -> String {
    format!("https://github.com/{REPO}/releases/download/{tag}/{name}")
}

/// The latest release's tag: where `releases/latest` redirects. `client` must not follow redirects (the page it would
/// land on is HTML nobody needs).
pub(crate) async fn latest_tag(client: &reqwest::Client) -> anyhow::Result<String> {
    let r = client.get(format!("https://github.com/{REPO}/releases/latest")).send().await?;
    let location = r
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|l| l.to_str().ok())
        .with_context(|| format!("github.com answered {} for the latest release, with no redirect", r.status()))?;
    tag_in(location).with_context(|| format!("the latest release redirects to {location}, which names no tag"))
}

/// The tag a release page's address names (`…/releases/tag/<tag>`).
fn tag_in(url: &str) -> Option<String> {
    let tag = url.split("/releases/tag/").nth(1)?.split(['?', '#', '"']).next()?;
    let ok =
        !tag.is_empty() && tag.len() <= 64 && tag.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b));
    ok.then(|| tag.to_string())
}

/// The newest releases' tags, as `releases.atom` lists them: about ten, main builds and releases alike, in no order to
/// rely on.
pub(crate) async fn feed(client: &reqwest::Client) -> anyhow::Result<Vec<String>> {
    let atom =
        client.get(format!("https://github.com/{REPO}/releases.atom")).send().await?.error_for_status()?.text().await?;
    Ok(feed_tags(&atom))
}

fn feed_tags(atom: &str) -> Vec<String> {
    let mut tags: Vec<String> = vec![];
    for entry in atom.split("<entry>").skip(1) {
        let Some(t) = entry.split("href=\"").skip(1).find_map(tag_in) else { continue };
        if !tags.contains(&t) {
            tags.push(t);
        }
    }
    tags
}

/// Main's history, without file contents, kept in the node's state folder for every round.
pub(crate) struct History {
    dir: PathBuf,
}

impl History {
    /// Main's history fetched now: cloned the first time, then brought up to date. None when git isn't installed
    /// (GitHub's compare is asked then); Err when it can't be fetched.
    pub(crate) async fn fetched(home: &Path) -> anyhow::Result<Option<History>> {
        if !git_installed().await {
            return Ok(None);
        }
        let dir = home.join(".local/state/fleetlayer/main-history.git");
        History::synced(dir, &format!("https://github.com/{REPO}.git"), "never").await.map(Some)
    }

    /// The clone in `dir` brought up to date from `url`, or cloned afresh when it can't be. `file_protocol` is
    /// git's `protocol.file.allow`: never for GitHub, always only in tests, which clone a local repository.
    async fn synced(dir: PathBuf, url: &str, file_protocol: &str) -> anyhow::Result<History> {
        let h = History { dir };
        let file = format!("protocol.file.allow={file_protocol}");
        if h.dir.join("HEAD").exists() {
            // Through origin, the clone's promisor remote, with its filter. Fetched by its URL instead, git takes
            // the new commits as complete and stops on the first tree they reach that it never fetched ("did not
            // send all necessary objects"), every round (sc-12166). A bare clone has no fetch refspec: name main,
            // or only FETCH_HEAD moves.
            let fetched = async {
                h.git(&["config", "remote.origin.url", url]).await?;
                let refspec = "+refs/heads/main:refs/heads/main";
                h.git(&["-c", &file, "fetch", "--quiet", "--filter=tree:0", "origin", refspec]).await
            }
            .await;
            match fetched {
                Ok(_) => return Ok(h),
                // A clone that can't be brought up to date is only a cache: clone it again (about 2 MB).
                Err(e) => tracing::warn!("main's history couldn't be fetched, so it's cloned again: {e:#}"),
            }
        }
        let _ = std::fs::remove_dir_all(&h.dir);
        if let Some(parent) = h.dir.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let dir = h.dir.to_string_lossy().to_string();
        // Its whole history (never --depth, which breaks counting), without trees or files.
        let args = [
            "-c",
            &file,
            "clone",
            "--quiet",
            "--bare",
            "--filter=tree:0",
            "--single-branch",
            "--branch",
            "main",
            url,
            &dir,
        ];
        run_git(None, &args).await?;
        Ok(h)
    }

    async fn git(&self, args: &[&str]) -> anyhow::Result<std::process::Output> {
        run_git(Some(&self.dir), args).await
    }

    /// Whether `commit` is on main at or before `later`. None when either isn't in main's history here (a commit newer
    /// than this fetch, or one GitHub serves under the repository's name from a fork).
    pub(crate) async fn at_or_before(&self, commit: &str, later: &str) -> Option<bool> {
        if !self.known(commit).await || !self.known(later).await {
            return None;
        }
        let out = tokio::process::Command::new("git")
            .arg("-C")
            .arg(&self.dir)
            .args(["-c", "core.hooksPath=/dev/null", "merge-base", "--is-ancestor", commit, later])
            .output()
            .await
            .ok()?;
        // 0: it is; 1: it isn't; anything else: git couldn't tell, so it isn't taken as before.
        Some(out.status.success())
    }

    /// How many commits `head` is after `base` on main, when `base` is before it. None when it isn't, or either isn't
    /// known here.
    pub(crate) async fn ahead_by(&self, base: &str, head: &str) -> Option<u64> {
        if self.at_or_before(base, head).await != Some(true) {
            return None;
        }
        let out = self.git(&["rev-list", "--count", &format!("{base}..{head}")]).await.ok()?;
        String::from_utf8_lossy(&out.stdout).trim().parse().ok()
    }

    /// Whether `commit` names a commit on main here.
    async fn known(&self, commit: &str) -> bool {
        if !crate::update::commit_ok(commit) {
            return false;
        }
        let Ok(out) = self.git(&["merge-base", "--is-ancestor", commit, "main"]).await else { return false };
        out.status.success()
    }
}

async fn git_installed() -> bool {
    tokio::process::Command::new("git").arg("--version").output().await.is_ok_and(|o| o.status.success())
}

/// `git` in `dir` with `args`, its output when it exits 0.
async fn run_git(dir: Option<&Path>, args: &[&str]) -> anyhow::Result<std::process::Output> {
    let mut c = tokio::process::Command::new("git");
    if let Some(d) = dir {
        c.arg("-C").arg(d);
    }
    // No hooks, whatever the clone's config says: the updater has no reason to run any.
    c.args(["-c", "core.hooksPath=/dev/null"]);
    c.args(args).env("GIT_TERMINAL_PROMPT", "0").kill_on_drop(true);
    let out = tokio::time::timeout(std::time::Duration::from_secs(300), c.output())
        .await
        .context("git took over five minutes")??;
    // Named by its command, past any -c settings ("git fetch: …", not "git -c: …").
    let command = args.iter().enumerate().find(|(i, a)| **a != "-c" && (*i == 0 || args[i - 1] != "-c"));
    anyhow::ensure!(
        out.status.success(),
        "git {}: {}",
        command.map(|(_, a)| *a).unwrap_or_default(),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `git` in the test's work tree, as a fixed author; its output, trimmed.
    fn git_in(work: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(work)
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    #[test]
    fn tags_come_from_the_feeds_links() {
        let atom = r#"<feed><entry><id>tag:github.com,2008:Repository/1/main-feb0ce3ca61d</id>
<link rel="alternate" type="text/html" href="https://github.com/fleetlayer/fleetlayer/releases/tag/main-feb0ce3ca61d"/>
<updated>2026-12-10T01:23:00Z</updated></entry>
<entry><link rel="alternate" type="text/html" href="https://github.com/fleetlayer/fleetlayer/releases/tag/v0.4.30"/></entry>
<entry><link rel="alternate" href="https://github.com/fleetlayer/fleetlayer/releases/tag/bad tag"/></entry>
<entry><link href="https://github.com/fleetlayer/fleetlayer/releases/tag/main-feb0ce3ca61d"/></entry></feed>"#;
        assert_eq!(feed_tags(atom), vec!["main-feb0ce3ca61d", "v0.4.30"]);
        assert_eq!(feed_tags(""), Vec::<String>::new());
    }

    #[test]
    fn the_latest_release_is_read_from_where_it_redirects() {
        assert_eq!(tag_in("https://github.com/fleetlayer/fleetlayer/releases/tag/v0.4.30").as_deref(), Some("v0.4.30"));
        assert_eq!(tag_in("https://github.com/fleetlayer/fleetlayer/releases"), None);
        assert_eq!(tag_in("https://github.com/fleetlayer/fleetlayer/releases/tag/"), None);
        assert_eq!(
            download_url("v0.4.30", "SHA256SUMS"),
            "https://github.com/fleetlayer/fleetlayer/releases/download/v0.4.30/SHA256SUMS"
        );
    }

    /// Ancestry and counts from a real repository: three commits on main, and one that isn't in it.
    #[tokio::test]
    async fn main_history_answers_before_and_how_far() {
        crate::test_watchdog::watch();
        if !git_installed().await {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let work = tmp.path().join("work");
        let git = |args: &[&str]| git_in(&work, args);
        std::fs::create_dir_all(&work).unwrap();
        git(&["init", "--quiet", "--initial-branch=main"]);
        let mut commits = vec![];
        for n in 0..3 {
            git(&["commit", "--quiet", "--allow-empty", "-m", &format!("c{n}")]);
            commits.push(git(&["rev-parse", "HEAD"]));
        }
        let dir = tmp.path().join("main.git");
        run_git(None, &["clone", "--quiet", "--bare", work.to_str().unwrap(), dir.to_str().unwrap()]).await.unwrap();
        let h = History { dir };
        assert_eq!(h.at_or_before(&commits[0], &commits[2]).await, Some(true));
        assert_eq!(h.at_or_before(&commits[2], &commits[0]).await, Some(false));
        assert_eq!(h.ahead_by(&commits[0], &commits[2]).await, Some(2));
        assert_eq!(h.ahead_by(&commits[2], &commits[0]).await, None, "not before it");
        let stranger = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(h.at_or_before(stranger, &commits[2]).await, None, "not in main's history here");
        assert_eq!(h.at_or_before(&commits[0], "not-a-commit").await, None);
    }

    /// The partial clone is brought up to date round after round, and cloned again when it's broken. Sixty
    /// commits that each change a file two folders down: enough objects that git keeps them as a pack and checks
    /// it, which fetching by URL failed (sc-12166).
    #[tokio::test]
    async fn main_history_is_fetched_round_after_round() {
        crate::test_watchdog::watch();
        if !git_installed().await {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let work = tmp.path().join("work");
        let git = |args: &[&str]| git_in(&work, args);
        std::fs::create_dir_all(work.join("a/b")).unwrap();
        git(&["init", "--quiet", "--initial-branch=main"]);
        git(&["config", "uploadpack.allowFilter", "true"]);
        let commit = |n: usize| {
            std::fs::write(work.join(format!("a/b/f{n}")), n.to_string()).unwrap();
            std::fs::write(work.join(format!("top{n}")), n.to_string()).unwrap();
            git(&["add", "-A"]);
            git(&["commit", "--quiet", "-m", &format!("c{n}")]);
            git(&["rev-parse", "HEAD"])
        };
        let first = commit(0);
        let url = format!("file://{}", work.display());
        let dir = tmp.path().join("main-history.git");

        let h = History::synced(dir.clone(), &url, "always").await.unwrap();
        assert_eq!(h.ahead_by(&first, &first).await, Some(0));
        let mut last = first.clone();
        for n in 1..=60 {
            last = commit(n);
        }
        let h = History::synced(dir.clone(), &url, "always").await.unwrap();
        assert_eq!(h.at_or_before(&first, &last).await, Some(true));
        assert_eq!(h.ahead_by(&first, &last).await, Some(60));

        // A broken clone is cloned again.
        std::fs::write(dir.join("HEAD"), "not a ref").unwrap();
        let newest = commit(61);
        let h = History::synced(dir.clone(), &url, "always").await.unwrap();
        assert_eq!(h.ahead_by(&first, &newest).await, Some(61));

        // The file protocol stays off for GitHub's clone.
        let refused = History::synced(tmp.path().join("other.git"), &url, "never").await;
        assert!(refused.is_err());
    }
}
