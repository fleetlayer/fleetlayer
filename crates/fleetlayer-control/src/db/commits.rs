//! A commit's workflow runs, and the subscriptions waiting on them (`fleetlayer subscribe --commit`).

use super::*;

/// How long runs and commit subscriptions are kept.
pub const COMMIT_KEEP_MS: i64 = 24 * 3600 * 1000;

/// A workflow run's state, as GitHub's last action for it said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitRun {
    pub repo: String,
    pub sha: String,
    pub run_id: i64,
    pub workflow: String,
    pub attempt: i64,
    pub status: String,
}

pub async fn record_run(db: &Db, tenant: &str, channel: &str, r: &CommitRun, event: Option<i64>) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO commit_runs (tenant, channel, repo, sha, run_id, workflow, attempt, status, event_id, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (tenant, channel, repo, run_id) DO UPDATE SET sha = excluded.sha, workflow = excluded.workflow,
           attempt = excluded.attempt, status = excluded.status, event_id = excluded.event_id,
           updated_at = excluded.updated_at
         -- GitHub doesn't promise order: a late 'in_progress' never undoes 'completed' of the same attempt.
         WHERE excluded.attempt > commit_runs.attempt
            OR (excluded.attempt = commit_runs.attempt AND commit_runs.status != 'completed')",
    )
    .bind(tenant)
    .bind(channel)
    .bind(&r.repo)
    .bind(&r.sha)
    .bind(r.run_id)
    .bind(&r.workflow)
    .bind(r.attempt)
    .bind(&r.status)
    .bind(event)
    .bind(now_ms())
    .execute(db)
    .await?;
    Ok(())
}

/// A run known to be going that no run event told of: one a node read from GitHub's own record as not finished
/// (sc-11846), or a CircleCI workflow a job's result belongs to (sc-10706). Recorded as pending unless the run is known
/// already, so what a run's own event said always wins. Whether it was new.
pub async fn seed_run(db: &Db, tenant: &str, channel: &str, r: &CommitRun) -> anyhow::Result<bool> {
    let done = sqlx::query(
        "INSERT INTO commit_runs (tenant, channel, repo, sha, run_id, workflow, attempt, status, event_id, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, NULL, ?)
         ON CONFLICT (tenant, channel, repo, run_id) DO NOTHING",
    )
    .bind(tenant)
    .bind(channel)
    .bind(&r.repo)
    .bind(&r.sha)
    .bind(r.run_id)
    .bind(&r.workflow)
    .bind(r.attempt)
    .bind(&r.status)
    .bind(now_ms())
    .execute(db)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Whether the commit has a completed run of the same workflow other than `r` (a CircleCI rerun's earlier attempt,
/// or the same workflow of another pipeline on the commit).
pub async fn repeats_workflow(db: &Db, tenant: &str, channel: &str, r: &CommitRun) -> anyhow::Result<bool> {
    let n: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM commit_runs WHERE tenant = ? AND channel = ? AND repo = ? AND sha = ? AND workflow = ?
           AND run_id != ? AND status = 'completed'",
    )
    .bind(tenant)
    .bind(channel)
    .bind(&r.repo)
    .bind(&r.sha)
    .bind(&r.workflow)
    .bind(r.run_id)
    .fetch_one(db)
    .await?;
    Ok(n > 0)
}

/// When each workflow of the commit's CircleCI pipeline `pipeline` (its ID) that succeeded stopped, as its result said
/// (`workflowStoppedAt`), leaving out `r`'s own.
pub async fn pipeline_successes_stopped(
    db: &Db,
    tenant: &str,
    channel: &str,
    r: &CommitRun,
    pipeline: &str,
) -> anyhow::Result<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT json_extract(e.body, '$.workflowStoppedAt') FROM commit_runs r
           JOIN events e ON e.tenant = r.tenant AND e.id = r.event_id
         WHERE r.tenant = ? AND r.channel = ? AND r.repo = ? AND r.sha = ? AND r.run_id != ? AND r.status = 'completed'
           AND e.kind = 'circleci.workflow-completed' AND json_extract(e.body, '$.pipelineId') = ?
           AND json_extract(e.body, '$.status') = 'success'
           AND json_extract(e.body, '$.workflowStoppedAt') IS NOT NULL",
    )
    .bind(tenant)
    .bind(channel)
    .bind(&r.repo)
    .bind(&r.sha)
    .bind(r.run_id)
    .bind(pipeline)
    .fetch_all(db)
    .await?)
}

/// A commit's runs: the workflows still pending, and the stored events of those completed (oldest first).
pub async fn commit_state(
    db: &Db,
    tenant: &str,
    channel: &str,
    repo: &str,
    sha: &str,
) -> anyhow::Result<(Vec<String>, Vec<i64>)> {
    let rows = sqlx::query(
        "SELECT workflow, status, event_id FROM commit_runs WHERE tenant = ? AND channel = ? AND repo = ? AND sha = ?
         ORDER BY updated_at, run_id",
    )
    .bind(tenant)
    .bind(channel)
    .bind(repo)
    .bind(sha)
    .fetch_all(db)
    .await?;
    let (mut pending, mut done) = (vec![], vec![]);
    for r in rows {
        let (workflow, status, event): (String, String, Option<i64>) = (r.get(0), r.get(1), r.get(2));
        if status == "completed" {
            done.extend(event);
        } else {
            pending.push(workflow);
        }
    }
    Ok((pending, done))
}

/// Whether every run of the commit still pending is a CircleCI workflow's (their run IDs are negative, from the
/// workflow's or pipeline's UUID), and at least one is.
pub async fn pending_only_circleci(
    db: &Db,
    tenant: &str,
    channel: &str,
    repo: &str,
    sha: &str,
) -> anyhow::Result<bool> {
    let (pending, circleci): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COALESCE(SUM(run_id < 0), 0) FROM commit_runs
         WHERE tenant = ? AND channel = ? AND repo = ? AND sha = ? AND status != 'completed'",
    )
    .bind(tenant)
    .bind(channel)
    .bind(repo)
    .bind(sha)
    .fetch_one(db)
    .await?;
    Ok(pending > 0 && pending == circleci)
}

/// The CircleCI jobs of the commit that failed in a workflow that hasn't reported its own result, as
/// `<workflow>/<job>`, oldest first and each once (sc-12555). Such a workflow may never report: one that waits at an
/// approval job stays pending though its jobs failed. Read from the stored job results of the last [`COMMIT_KEEP_MS`].
pub async fn failed_jobs_of_pending(
    db: &Db,
    tenant: &str,
    channel: &str,
    repo: &str,
    sha: &str,
) -> anyhow::Result<Vec<String>> {
    type Job = (Option<String>, Option<String>, Option<String>, Option<String>);
    let jobs: Vec<Job> = sqlx::query_as(JOBS_OF_COMMIT)
        .bind(tenant)
        .bind(channel)
        .bind(now_ms() - COMMIT_KEEP_MS)
        .bind(repo)
        .bind(sha)
        .fetch_all(db)
        .await?;
    let completed: Vec<i64> = sqlx::query_scalar(
        "SELECT run_id FROM commit_runs
         WHERE tenant = ? AND channel = ? AND repo = ? AND sha = ? AND run_id < 0 AND status = 'completed'",
    )
    .bind(tenant)
    .bind(channel)
    .bind(repo)
    .bind(sha)
    .fetch_all(db)
    .await?;
    let mut out: Vec<String> = vec![];
    for (workflow, job, id, status) in jobs {
        if !status.as_deref().is_some_and(|st| crate::readers::CIRCLECI_FAILURES.contains(&st)) {
            continue;
        }
        // A workflow that reported speaks for its jobs: a job that failed and passed on a retry is no failure.
        if id.as_deref().and_then(crate::hooks::circleci_run_id).is_some_and(|r| completed.contains(&r)) {
            continue;
        }
        let name = format!("{}/{}", workflow.as_deref().unwrap_or("workflow"), job.as_deref().unwrap_or("job"));
        if !out.contains(&name) {
            out.push(name);
        }
    }
    Ok(out)
}

// The lookups of a commit's stored events below read only their own kind's events of the last day, from the index
// `events_kind_at` (tenant, channel, kind, at). They run on every CircleCI commit status for a commit someone waits on;
// before that index each walked every event on the channel and parsed its body (seconds on a production database),
// holding the commits lock meanwhile. The tests pin the plan.

/// [`failed_jobs_of_pending`]'s query: tenant, channel, since, repo, sha.
pub(crate) const JOBS_OF_COMMIT: &str =
    "SELECT json_extract(body, '$.workflow'), json_extract(body, '$.job'), json_extract(body, '$.workflowId'),
       json_extract(body, '$.status')
     FROM events WHERE tenant = ? AND channel = ? AND at >= ? AND kind = 'circleci.job-completed'
       AND json_extract(body, '$.project') = ? AND json_extract(body, '$.sha') = ?
     ORDER BY id";

/// [`commit_statuses`]'s query: tenant, channel, since, repo, sha.
pub(crate) const STATUSES_OF_COMMIT: &str =
    "SELECT json_extract(body, '$.context'), json_extract(body, '$.state'), json_extract(body, '$.description')
     FROM events WHERE tenant = ? AND channel = ? AND at >= ? AND kind = 'github.status'
       AND json_extract(body, '$.repository') = ? AND json_extract(body, '$.sha') = ?
     ORDER BY id";

/// The commit's GitHub commit statuses stored in the last [`COMMIT_KEEP_MS`], oldest first: `(context, state,
/// description)` (sc-12570).
pub async fn commit_statuses(
    db: &Db,
    tenant: &str,
    channel: &str,
    repo: &str,
    sha: &str,
) -> anyhow::Result<Vec<(String, String, String)>> {
    let rows: Vec<(Option<String>, Option<String>, Option<String>)> = sqlx::query_as(STATUSES_OF_COMMIT)
        .bind(tenant)
        .bind(channel)
        .bind(now_ms() - COMMIT_KEEP_MS)
        .bind(repo)
        .bind(sha)
        .fetch_all(db)
        .await?;
    Ok(rows.into_iter().filter_map(|(c, s, d)| Some((c?, s?, d.unwrap_or_default()))).collect())
}

/// End the subscriptions to a commit whose runs all completed: each is removed, except those of `keep` (targets its
/// last result didn't reach), which get the deadline `retry_at` instead. Answers the targets removed.
pub async fn end_commit_subscriptions(
    db: &Db,
    tenant: &str,
    channel: &str,
    subject: &str,
    keep: &[String],
    retry_at: i64,
) -> anyhow::Result<Vec<String>> {
    let keep = serde_json::to_string(keep)?;
    sqlx::query(
        "UPDATE subscriptions SET expires_at = ? WHERE tenant = ? AND channel = ? AND subject = ?
         AND target IN (SELECT value FROM json_each(?))",
    )
    .bind(retry_at)
    .bind(tenant)
    .bind(channel)
    .bind(subject)
    .bind(&keep)
    .execute(db)
    .await?;
    let rows = sqlx::query(
        "DELETE FROM subscriptions WHERE tenant = ? AND channel = ? AND subject = ?
         AND target NOT IN (SELECT value FROM json_each(?)) RETURNING target",
    )
    .bind(tenant)
    .bind(channel)
    .bind(subject)
    .bind(&keep)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|r| r.get(0)).collect())
}

/// The targets of a commit's subscriptions that gather their results into one summary (sc-10358).
pub async fn gathering_subscriptions(
    db: &Db,
    tenant: &str,
    channel: &str,
    subject: &str,
) -> anyhow::Result<Vec<String>> {
    let rows = sqlx::query(
        "SELECT target FROM subscriptions WHERE tenant = ? AND channel = ? AND subject = ?
         AND each_result = 0 ORDER BY target",
    )
    .bind(tenant)
    .bind(channel)
    .bind(subject)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|r| r.get(0)).collect())
}

/// Record whether a commit subscription's summary is still owed to its session.
pub async fn set_summarized(
    db: &Db,
    tenant: &str,
    channel: &str,
    subject: &str,
    target: &str,
    summarized: bool,
) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE subscriptions SET summarized = ? WHERE tenant = ? AND channel = ? AND subject = ? AND target = ?",
    )
    .bind(summarized)
    .bind(tenant)
    .bind(channel)
    .bind(subject)
    .bind(target)
    .execute(db)
    .await?;
    Ok(())
}

/// The push that usually replaced a cancelled run: of the commits on `branch` of `repo` with a workflow run heard after
/// `since` (ms), the one pushed last, and only one pushed after `sha`. Pushed later means its first run has a higher run
/// ID: GitHub's run IDs only grow, and a rerun keeps its run's ID, so a run started again on an older commit (heard
/// late) never makes that commit look newer. The control plane can't ask git which commit contains which; on a branch
/// that's only pushed to, the later push is the descendant.
pub async fn newer_commit(
    db: &Db,
    tenant: &str,
    channel: &str,
    repo: &str,
    branch: &str,
    sha: &str,
    since: i64,
) -> anyhow::Result<Option<String>> {
    // The commits heard on the branch are read from the events of the last hour or so by their subject (a workflow run's
    // is `<repo>@<branch>`), not by parsing every body of the channel for each commit: that was 2.3 s on a production
    // copy (265,000 events on `ci`), 0.15 s this way (sc-10629), and from `events_kind_at` only that kind's.
    let row = sqlx::query(NEWER_COMMIT)
        .bind(tenant)
        .bind(channel)
        .bind(repo)
        .bind(sha)
        .bind(branch)
        .bind(since)
        .fetch_optional(db)
        .await?;
    Ok(row.and_then(|r| r.get(0)))
}

/// [`newer_commit`]'s query, its parameters numbered: tenant, channel, repo, sha, branch, since.
pub(crate) const NEWER_COMMIT: &str = "WITH firsts AS (SELECT sha, MIN(run_id) AS first FROM commit_runs
       WHERE tenant = ?1 AND channel = ?2 AND repo = ?3 GROUP BY sha),
     heard AS (SELECT DISTINCT json_extract(e.body, '$.sha') AS sha FROM events e
       WHERE e.at >= ?6 AND e.tenant = ?1 AND e.channel = ?2 AND e.kind = 'github.workflow_run'
         AND e.subject = ?3 || '@' || ?5
         AND json_extract(e.body, '$.repository') = ?3 AND json_extract(e.body, '$.branch') = ?5)
     SELECT f.sha FROM firsts f JOIN heard h ON h.sha = f.sha
     WHERE f.sha != ?4 AND f.first > COALESCE((SELECT first FROM firsts WHERE sha = ?4), 0)
     ORDER BY f.first DESC LIMIT 1";

/// Of the events `ids`, those whose delivery to `target` failed and never got through since: `(id, at)`.
pub async fn undelivered(db: &Db, tenant: &str, target: &str, ids: &[i64]) -> anyhow::Result<Vec<(i64, i64)>> {
    let rows = sqlx::query(
        "SELECT e.id, e.at FROM events e WHERE e.tenant = ? AND e.id IN (SELECT value FROM json_each(?))
           AND EXISTS (SELECT 1 FROM json_each(e.deliveries) d WHERE json_extract(d.value, '$.target') = ?)
           AND NOT EXISTS (SELECT 1 FROM json_each(e.deliveries) d WHERE json_extract(d.value, '$.target') = ?
                           AND json_extract(d.value, '$.ok'))
         ORDER BY e.id",
    )
    .bind(tenant)
    .bind(serde_json::to_string(ids)?)
    .bind(target)
    .bind(target)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|r| (r.get(0), r.get(1))).collect())
}

/// Record that event `id` reached `target` after all (a later try): its delivery says ok, with no error.
pub async fn mark_delivered(db: &Db, id: i64, target: &str) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE events SET deliveries = (SELECT json_group_array(CASE WHEN json_extract(d.value, '$.target') = ?
             THEN json_remove(json_set(d.value, '$.ok', json('true')), '$.error') ELSE json(d.value) END)
           FROM json_each(events.deliveries) d) WHERE id = ?",
    )
    .bind(target)
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// Remove every subscription to `subject` on `channel`: the targets it had.
pub async fn drop_subject(db: &Db, tenant: &str, channel: &str, subject: &str) -> anyhow::Result<Vec<String>> {
    let rows =
        sqlx::query("DELETE FROM subscriptions WHERE tenant = ? AND channel = ? AND subject = ? RETURNING target")
            .bind(tenant)
            .bind(channel)
            .bind(subject)
            .fetch_all(db)
            .await?;
    Ok(rows.into_iter().map(|r| r.get(0)).collect())
}

/// Give a commit subscription its deadline: it ends at `expires_at` (ms), told so unless every run had completed;
/// `within_secs` is how far a run starting again moves it on.
pub async fn set_commit_deadline(
    db: &Db,
    tenant: &str,
    s: &Subscription,
    expires_at: i64,
    within_secs: u64,
) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE subscriptions SET expires_at = ?, within_secs = ?
         WHERE tenant = ? AND channel = ? AND subject IS ? AND target = ?",
    )
    .bind(expires_at)
    .bind(within_secs as i64)
    .bind(tenant)
    .bind(&s.channel)
    .bind(&s.subject)
    .bind(&s.target)
    .execute(db)
    .await?;
    Ok(())
}

/// One of a commit's runs started (a re-run too): its subscriptions wait their whole time again from now.
pub async fn extend_commit_deadlines(db: &Db, tenant: &str, channel: &str, subject: &str) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE subscriptions SET expires_at = MAX(expires_at, ? + within_secs * 1000)
         WHERE tenant = ? AND channel = ? AND subject = ? AND expires_at IS NOT NULL AND within_secs IS NOT NULL",
    )
    .bind(now_ms())
    .bind(tenant)
    .bind(channel)
    .bind(subject)
    .execute(db)
    .await?;
    Ok(())
}

/// A subscription that reached its deadline, removed.
pub struct Expired {
    pub tenant: String,
    pub channel: String,
    pub subject: String,
    pub target: String,
    pub within: i64,
    /// It gathers its results into one summary (sc-10358), and whether that summary was told.
    pub gathers: bool,
    pub summarized: bool,
}

/// Remove the subscriptions past their deadline at `now` (ms).
pub async fn take_expired_subscriptions(db: &Db, now: i64) -> anyhow::Result<Vec<Expired>> {
    let rows = sqlx::query(
        "DELETE FROM subscriptions WHERE expires_at IS NOT NULL AND expires_at <= ?
         RETURNING tenant, channel, subject, target, within_secs, each_result, summarized",
    )
    .bind(now)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let subject: Option<String> = r.get(2);
            let within: Option<i64> = r.get(4);
            let each: bool = r.get(5);
            let subject = subject.unwrap_or_default();
            let gathers = !each && crate::hooks::commit_subject(&subject).is_some();
            Expired {
                tenant: r.get(0),
                channel: r.get(1),
                subject,
                target: r.get(3),
                within: within.unwrap_or(0),
                gathers,
                summarized: r.get(6),
            }
        })
        .collect())
}

/// Forget runs, and subscriptions to commits (`<repo>@<40 hex>`), older than a day.
pub async fn prune_commits(db: &Db) -> anyhow::Result<()> {
    let before = now_ms() - COMMIT_KEEP_MS;
    sqlx::query("DELETE FROM commit_runs WHERE updated_at < ?").bind(before).execute(db).await?;
    let sha = format!("*@{}", "[0-9a-f]".repeat(40));
    sqlx::query("DELETE FROM subscriptions WHERE created_at < ? AND subject GLOB ?")
        .bind(before)
        .bind(sha)
        .execute(db)
        .await?;
    Ok(())
}
