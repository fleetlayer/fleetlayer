//! When a CI subscription ends with nothing heard (sc-8921): the control plane says no result came by its deadline,
//! and this node, before passing that on, asks GitHub once what became of the commit's runs, so a dropped webhook still
//! gives the session a real answer (2 Dec 2026: GitHub sent no workflow_run deliveries for four hours while CI ran
//! green). The control plane holds no credentials, so it's asked here: a public repository's runs need no token, and a
//! private one's use this machine's own `gh` sign-in when there is one. One request per subscription, never a loop:
//! every session shares one GitHub API limit.

use std::time::Duration;

use serde_json::Value;

/// How long the whole check may hold up the message.
const WITHIN: Duration = Duration::from_secs(8);

/// The repository and commit a commit subscription's repeat key names (`subscription:<channel>:<owner/repo>@<sha>`),
/// when they're plainly a GitHub repository and a commit.
pub fn commit_of(repeat_key: &str) -> Option<(String, String)> {
    let rest = repeat_key.strip_prefix("subscription:")?;
    let (_, subject) = rest.split_once(':')?;
    let (repo, sha) = subject.rsplit_once('@')?;
    let (owner, name) = repo.split_once('/')?;
    let part = |s: &str| {
        !s.is_empty() && s.len() <= 100 && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    let sha_ok = (7..=40).contains(&sha.len()) && sha.chars().all(|c| c.is_ascii_hexdigit());
    (part(owner) && part(name) && !name.contains("..") && sha_ok).then(|| (repo.to_string(), sha.to_string()))
}

/// One line on each of the commit's runs, as GitHub has them (newest attempt of each workflow).
pub fn describe(runs: &Value) -> String {
    let mut seen = std::collections::BTreeMap::new();
    for r in runs["workflow_runs"].as_array().into_iter().flatten() {
        let name: String =
            fleetlayer_protocol::ext::one_line(r["name"].as_str().unwrap_or("a workflow")).chars().take(60).collect();
        let state = match (r["status"].as_str(), r["conclusion"].as_str()) {
            (Some("completed"), Some(c)) => c.to_string(),
            (Some(s), _) => s.replace('_', " "),
            _ => "unknown".into(),
        };
        // The API lists newest first: the first of each name is its latest run.
        seen.entry(name).or_insert(state);
    }
    if seen.is_empty() {
        return "GitHub has no runs for this commit (none started: a path filter, or Actions didn't trigger).".into();
    }
    let parts: Vec<String> = seen.into_iter().map(|(n, s)| format!("{n}: {s}")).collect();
    format!("GitHub's own record, checked just now: {}.", parts.join(", "))
}

/// The commit's runs GitHub hasn't finished (newest attempt of each workflow), as the control plane's subscribe takes
/// them (`running`: `{runId, workflow, attempt, status}`).
pub fn unfinished(runs: &Value) -> Vec<Value> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = vec![];
    for r in runs["workflow_runs"].as_array().into_iter().flatten() {
        let Some(name) = r["name"].as_str() else { continue };
        // The API lists newest first: the first of each name is its latest run.
        if !seen.insert(name.to_string()) {
            continue;
        }
        let (Some(id), Some(status)) = (r["id"].as_i64(), r["status"].as_str()) else { continue };
        if status != "completed" {
            let workflow: String = fleetlayer_protocol::ext::one_line(name).chars().take(100).collect();
            out.push(serde_json::json!({"runId": id, "workflow": workflow,
                "attempt": r["run_attempt"].as_i64().unwrap_or(1), "status": status}));
        }
    }
    out
}

/// Runs the control plane never heard start (sc-11846: GitHub sends each run's "requested" once, and a delivery that
/// fails, as every one did while the control plane restarted, isn't sent again; a run queued behind another of its
/// workflow then says nothing until it starts). A commit subscription told nothing is pending, though some results
/// are in, asks GitHub once here; the runs it still has going are what to subscribe again with, so the subscription
/// waits for them. None when there's nothing to add or GitHub couldn't be asked.
pub async fn missed(answer: &Value) -> Option<Vec<Value>> {
    let c = &answer["commit"];
    let nothing_pending = c["pending"].as_array().is_some_and(Vec::is_empty);
    if !nothing_pending || c["rerunGrace"].as_bool() != Some(true) {
        return None;
    }
    let (repo, sha) = commit_of(&format!("subscription:-:{}", c["subject"].as_str()?))?;
    let runs = tokio::time::timeout(WITHIN, runs(&repo, &sha)).await.ok()?.ok()?;
    Some(unfinished(&runs)).filter(|u| !u.is_empty())
}

/// A commit subscription's summary of its results, told what GitHub still has going for the commit: the runs that
/// weren't waited for (their start never reached the control plane, or they started after the others finished) and
/// how to wait for them. Nothing when GitHub has none going, or couldn't be asked: the summary stands as it is.
pub async fn still_running(channel: &str, repo: &str, sha: &str) -> Option<String> {
    let runs = tokio::time::timeout(WITHIN, runs(repo, sha)).await.ok()?.ok()?;
    let going: Vec<String> = unfinished(&runs)
        .iter()
        .map(|r| {
            let status = r["status"].as_str().unwrap_or_default().replace('_', " ");
            format!("{} ({status})", r["workflow"].as_str().unwrap_or_default())
        })
        .collect();
    (!going.is_empty()).then(|| {
        format!(
            "GitHub still has {} going for this commit, which this subscription didn't wait for: wait for them with \
             fleetlayer subscribe {channel} --commit {sha}",
            going.join(", ")
        )
    })
}

/// What GitHub says of `repo`'s runs for `sha`: a line to add to the message, or why it couldn't be asked.
pub async fn summary(repo: &str, sha: &str) -> String {
    match tokio::time::timeout(WITHIN, runs(repo, sha)).await {
        Ok(Ok(v)) => describe(&v),
        Ok(Err(e)) => format!("GitHub couldn't be asked from here ({e}): check it yourself."),
        Err(_) => "GitHub didn't answer in time: check it yourself.".into(),
    }
}

async fn runs(repo: &str, sha: &str) -> Result<Value, String> {
    let path = format!("repos/{repo}/actions/runs?head_sha={sha}&per_page=50");
    // Anonymously first (a public repository); a private one answers 404, which this machine's `gh` may read.
    let anon = async {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .user_agent("fleetlayer-node")
            .build()
            .map_err(|e| e.to_string())?;
        let r = client
            .get(format!("https://api.github.com/{path}"))
            .header("accept", "application/vnd.github+json")
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = r.status();
        if !status.is_success() {
            return Err(format!("GitHub answered {status}"));
        }
        r.json::<Value>().await.map_err(|e| e.to_string())
    };
    match anon.await {
        Ok(v) => Ok(v),
        Err(first) => match gh(&path).await {
            Some(v) => Ok(v),
            None => Err(first),
        },
    }
}

/// `gh api <path>` with this machine's own sign-in, when `gh` is there and signed in.
async fn gh(path: &str) -> Option<Value> {
    let out = tokio::process::Command::new("gh")
        .args(["api", path])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .ok()?;
    out.status.success().then(|| serde_json::from_slice(&out.stdout).ok()).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The runs GitHub hasn't finished, newest attempt of each workflow, in the shape the control plane takes
    /// (sc-11846). An older run of a workflow (superseded, then re-run as a new run) doesn't count.
    #[test]
    fn only_each_workflows_newest_run_counts_and_only_when_unfinished() {
        let runs = json!({"workflow_runs": [
            {"id": 9, "name": "CI", "status": "queued", "run_attempt": 1},
            {"id": 8, "name": "main macOS build", "status": "pending"},
            {"id": 7, "name": "Lint", "status": "completed", "conclusion": "success"},
            {"id": 3, "name": "Lint", "status": "in_progress", "run_attempt": 2},
            {"id": 2, "name": "CI", "status": "completed", "conclusion": "cancelled"},
        ]});
        assert_eq!(
            unfinished(&runs),
            vec![
                json!({"runId": 9, "workflow": "CI", "attempt": 1, "status": "queued"}),
                json!({"runId": 8, "workflow": "main macOS build", "attempt": 1, "status": "pending"}),
            ]
        );
        assert!(unfinished(&json!({"workflow_runs": []})).is_empty());
    }

    #[test]
    fn a_commit_subscriptions_key_names_its_repository_and_commit_and_nothing_else_passes() {
        assert_eq!(
            commit_of("subscription:ci:fleetlayer/fleetlayer@b783df4b0b231f55be1df99d1031a38f157fd0b0"),
            Some(("fleetlayer/fleetlayer".into(), "b783df4b0b231f55be1df99d1031a38f157fd0b0".into()))
        );
        for bad in [
            "event:ci:fleetlayer/fleetlayer@b783df4",
            "subscription:ci:fleetlayer@b783df4",
            "subscription:ci:fleet/layer@not-a-sha",
            "subscription:ci:../../x@b783df4",
            "subscription:ci:a/b?x=1@b783df4",
            "subscription:ci:fleetlayer/fleetlayer@b78",
        ] {
            assert_eq!(commit_of(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_runs_read_as_one_line_each_newest_first() {
        let runs = json!({"workflow_runs": [
            {"name": "CI", "status": "completed", "conclusion": "success"},
            {"name": "CI", "status": "completed", "conclusion": "failure"},
            {"name": "macOS", "status": "in_progress", "conclusion": null},
            {"name": "Site\n", "status": "completed", "conclusion": "success"},
        ]});
        assert_eq!(
            describe(&runs),
            "GitHub's own record, checked just now: CI: success, Site\u{FFFD}: success, macOS: in progress."
        );
        assert!(describe(&json!({"workflow_runs": []})).starts_with("GitHub has no runs"));
    }
}
