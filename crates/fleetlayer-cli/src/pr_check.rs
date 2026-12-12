//! `subscribe --pr`'s check that the pull request exists in the repository it resolved (sc-12572).

/// Refuses a `--pr` the repository resolved from here doesn't have (sc-12572): run from another repository's checkout,
/// a subscription for a PR there would wait silently for events that never come. One `gh` call; when `gh` can't answer
/// (not installed, not signed in, offline), the subscription goes ahead as before.
pub(crate) fn pr_exists(repo: &str, n: u64) -> anyhow::Result<()> {
    let Ok(out) = std::process::Command::new("gh")
        .args(["pr", "view", &n.to_string(), "--repo", repo, "--json", "number"])
        .stdin(std::process::Stdio::null())
        .output()
    else {
        return Ok(());
    };
    let err = String::from_utf8_lossy(&out.stderr);
    anyhow::ensure!(
        out.status.success() || !pr_not_found(&err),
        "{repo} has no pull request #{n} ({repo} is the repository of this folder's push remote): run this from the \
         PR's own checkout, or name its remote with --remote"
    );
    Ok(())
}

/// Whether `gh pr view`'s error says the pull request doesn't exist, rather than that gh couldn't ask.
fn pr_not_found(stderr: &str) -> bool {
    stderr.contains("Could not resolve to a PullRequest")
        || stderr.contains("Could not resolve to an issue or pull request")
}

#[cfg(test)]
mod tests {
    use super::pr_not_found;

    #[test]
    fn only_a_missing_pull_request_refuses() {
        assert!(pr_not_found(
            "GraphQL: Could not resolve to a PullRequest with the number of 1557. (repository.pullRequest)"
        ));
        assert!(!pr_not_found(
            "gh: To use GitHub CLI in a GitHub Actions workflow, set the GH_TOKEN environment variable."
        ));
        assert!(!pr_not_found("error connecting to api.github.com"));
    }
}
