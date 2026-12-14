//! A CircleCI workflow that's green and waiting at an approval job (sc-12570). CircleCI sends no webhook while a
//! workflow waits at an approval job, so a commit's subscribers heard nothing until their deadline, while a deploy
//! queue's turn went by. But CircleCI posts each job of the commit to GitHub as a commit status, an approval job as
//! `pending`, "Your job is on hold on CircleCI!". Once a job is on hold and every other CircleCI job of the commit has
//! passed, with nothing failed and no other run going, the commit's subscribers hear at once that it's green and
//! waiting at the approval. That's the result they waited for: their subscriptions end, as with a summary.

use std::collections::HashSet;

use fleetlayer_protocol::ext::Event;
use serde_json::Value;

use crate::App;
use crate::db;

/// The context prefix CircleCI's commit statuses carry: `ci/circleci: <job>`, or `<workflow>/<job>` for an approval.
const CIRCLECI: &str = "ci/circleci: ";

/// The commit of a GitHub commit status that may make a CircleCI workflow green at its approval: a CircleCI job's,
/// on hold or passed (the last job before the approval may pass after the approval's status came). `(repo, sha)`.
pub fn status_of(e: &Event) -> Option<(String, String)> {
    let s = |k: &str| e.body.get(k).and_then(Value::as_str);
    let maybe = e.kind == "github.status"
        && s("context").is_some_and(|c| c.starts_with(CIRCLECI))
        && (s("state") == Some("success") || (s("state") == Some("pending") && s("description").is_some_and(on_hold)));
    maybe.then(|| Some((s("repository")?.to_string(), s("sha")?.to_string()))).flatten()
}

fn on_hold(description: &str) -> bool {
    description.to_ascii_lowercase().contains("on hold")
}

fn approved(description: &str) -> bool {
    description.to_ascii_lowercase().contains("approved")
}

/// What the commit's CircleCI statuses say: the approval jobs on hold, and whether every other job has passed.
#[derive(Debug, PartialEq)]
pub struct Statuses {
    pub holds: Vec<String>,
    pub passed: usize,
    pub all_passed: bool,
}

/// Read [`Statuses`] from the statuses (`context`, `state`, `description`), oldest first. An approval job is on hold
/// from its "on hold" status until one says it was approved or it fails, whatever else its status shows meanwhile (a
/// pipeline may patch a hold's status to success so the pull request's checks read green). Every other job counts by
/// its newest status.
pub fn read(statuses: &[(String, String, String)]) -> Statuses {
    struct Job<'a> {
        name: &'a str,
        state: &'a str,
        held: bool,
        approved: bool,
    }
    let mut jobs: Vec<Job> = vec![];
    for (context, state, description) in statuses {
        let Some(name) = context.strip_prefix(CIRCLECI) else { continue };
        let i = match jobs.iter().position(|j| j.name == name) {
            Some(i) => i,
            None => {
                jobs.push(Job { name, state, held: false, approved: false });
                jobs.len() - 1
            }
        };
        let j = &mut jobs[i];
        j.state = state;
        j.held |= state == "pending" && on_hold(description);
        j.approved |= approved(description);
    }
    let hold = |j: &Job| j.held && !j.approved && matches!(j.state, "pending" | "success");
    let holds: Vec<String> = jobs.iter().filter(|j| hold(j)).map(|j| j.name.to_string()).collect();
    let others: Vec<&Job> = jobs.iter().filter(|j| !hold(j)).collect();
    Statuses {
        passed: others.iter().filter(|j| j.state == "success").count(),
        all_passed: others.iter().all(|j| j.state == "success"),
        holds,
    }
}

/// The words the commit's subscribers hear.
pub fn text(channel: &str, repo: &str, sha: &str, st: &Statuses) -> String {
    let short = &sha[..7.min(sha.len())];
    // A status's context is the sender's words: one line each, cut short.
    let names: Vec<String> =
        st.holds.iter().map(|h| fleetlayer_protocol::ext::one_line(h).chars().take(100).collect()).collect();
    let (n, at) = match names.as_slice() {
        [one] => ("an approval job".to_string(), one.clone()),
        many => (format!("{} approval jobs", many.len()), many.join(", ")),
    };
    format!(
        "{channel} for {repo}@{short} is green and waiting at {n}: {at}. Every other CircleCI job so far passed ({}), \
         and CircleCI sends nothing more until someone approves. This subscription has ended; after the approval, \
         subscribe again (fleetlayer subscribe {channel} --commit {short}) to hear the rest.",
        st.passed
    )
}

/// The commits with a check waiting for the commits lock, as `<tenant> <channel> <repo@sha>`. A CircleCI pipeline
/// posts a status for every job as it starts and ends, dozens in a minute for one commit: while a check waits its turn,
/// the statuses after it leave the work to it, since it reads every status stored before it starts.
#[derive(Default)]
pub struct Waiting(std::sync::Mutex<HashSet<String>>);

/// A commit's place in [`Waiting`], given up when its check starts (or never runs).
struct Turn<'a> {
    waiting: &'a Waiting,
    key: Option<String>,
}

impl Waiting {
    /// A turn for the commit's check, or none when one already waits.
    fn join(&self, key: String) -> Option<Turn<'_>> {
        let new = self.0.lock().unwrap_or_else(|e| e.into_inner()).insert(key.clone());
        // `then`, not `then_some`: a turn made and dropped would give up the waiting check's place.
        new.then(|| Turn { waiting: self, key: Some(key) })
    }
}

impl Turn<'_> {
    /// The check starts reading: a status stored from now on needs a check of its own.
    fn start(&mut self) {
        if let Some(key) = self.key.take() {
            self.waiting.0.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
        }
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.start();
    }
}

/// After a CircleCI job's status for `repo@sha` was stored ([`status_of`]): tell the commit's subscribers it's green and
/// waiting, and end their subscriptions, when every other CircleCI job passed, no workflow or job failed, and no run
/// other than CircleCI's is still going. A subscriber that couldn't be told keeps its subscription, whose deadline then
/// says it's most likely on hold.
pub async fn tell_green_at_hold(app: &App, tenant: &str, channel: &str, repo: &str, sha: &str) {
    let commit = format!("{repo}@{sha}");
    // Most statuses are for a commit nobody waits on: those never take the commits lock.
    match db::gathering_subscriptions(&app.db, tenant, channel, &commit).await {
        Ok(targets) if targets.is_empty() => return,
        Ok(_) => {}
        Err(e) => return tracing::warn!(%commit, "reading who waits on a commit: {e}"),
    }
    let Some(mut turn) = app.hook_limits.holds.join(format!("{tenant} {channel} {commit}")) else { return };
    let _one_at_a_time = app.hook_limits.commits.lock().await;
    turn.start();
    let told = async {
        let targets = db::gathering_subscriptions(&app.db, tenant, channel, &commit).await?;
        if targets.is_empty() {
            return anyhow::Ok(vec![]);
        }
        let (pending, done) = db::commit_state(&app.db, tenant, channel, repo, sha).await?;
        if !pending.is_empty() && !db::pending_only_circleci(&app.db, tenant, channel, repo, sha).await? {
            return Ok(vec![]);
        }
        if !db::failed_jobs_of_pending(&app.db, tenant, channel, repo, sha).await?.is_empty() {
            return Ok(vec![]);
        }
        let (list, _) = crate::commit_summary::summary(app, tenant, channel, repo, sha, &done).await?;
        if list.iter().any(|o| o.conclusion != "success") {
            return Ok(vec![]);
        }
        let st = read(&db::commit_statuses(&app.db, tenant, channel, repo, sha).await?);
        if st.holds.is_empty() || !st.all_passed {
            return Ok(vec![]);
        }
        let words = text(channel, repo, sha, &st);
        let mut untold = vec![];
        // Its own delivery ID, new each time: the summary after the approval (or a later approval's hold) comes within
        // the node's ten minutes of remembering IDs, and must not be taken for this one (sc-12581).
        let id = format!("commit-hold-{channel}-{commit}-{}", db::now_ms());
        for target in &targets {
            let id = format!("{id}-{target}");
            if !crate::commit_summary::tell_as(app, tenant, &id, channel, &commit, target, &words).await {
                untold.push(target.clone());
            }
        }
        let retry_at = db::now_ms() + super::COMMIT_RETRY_SECS * 1000;
        db::end_commit_subscriptions(&app.db, tenant, channel, &commit, &untold, retry_at).await
    };
    match told.await {
        Ok(t) if !t.is_empty() => {
            tracing::info!(%commit, ?t, "green and waiting at an approval; its subscriptions ended")
        }
        Ok(_) => {}
        Err(e) => tracing::warn!(%commit, "telling a commit's subscribers it waits at an approval: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(c: &str, s: &str, d: &str) -> (String, String, String) {
        (format!("{CIRCLECI}{c}"), s.into(), d.into())
    }

    #[test]
    fn green_with_a_hold_is_read_from_each_jobs_newest_status() {
        let hold = "Your job is on hold on CircleCI!";
        let mut list = vec![
            st("rspec", "pending", "CircleCI is running your tests"),
            st("lint", "pending", "CircleCI is running your tests"),
            st("rspec", "success", "Job succeeded on CircleCI"),
            st("lint", "success", "Job succeeded on CircleCI"),
            st("test_build_deploy/approve_deploy_staging", "pending", hold),
            ("visualci".into(), "pending".into(), "someone else's".into()),
        ];
        let r = read(&list);
        assert_eq!(
            r,
            Statuses { holds: vec!["test_build_deploy/approve_deploy_staging".into()], passed: 2, all_passed: true }
        );
        assert_eq!(
            text("ci", "org/app", "86e961a801a2", &r),
            "ci for org/app@86e961a is green and waiting at an approval job: test_build_deploy/approve_deploy_staging. \
             Every other CircleCI job so far passed (2), and CircleCI sends nothing more until someone approves. This \
             subscription has ended; after the approval, subscribe again (fleetlayer subscribe ci --commit 86e961a) \
             to hear the rest."
        );
        // A job still running isn't green yet
        list.push(st("slack_ci_passed", "pending", "CircleCI is running your tests"));
        assert!(!read(&list).all_passed);
        list.push(st("slack_ci_passed", "failure", "Your tests failed on CircleCI"));
        assert!(!read(&list).all_passed, "a failure");
        // A hold's status patched to success is still a hold; an approval someone gave isn't
        list.push(st("slack_ci_passed", "success", "Job succeeded on CircleCI"));
        let patched = "Patched pending state, please visit CircleCI to start the approval.";
        list.push(st("test_build_deploy/approve_deploy_staging", "success", patched));
        assert_eq!(read(&list).holds, ["test_build_deploy/approve_deploy_staging"]);
        assert!(read(&list).all_passed);
        list.push(st("test_build_deploy/approve_deploy_staging", "success", "Your job was approved on CircleCI!"));
        assert!(read(&list).holds.is_empty());
    }

    #[test]
    fn a_circleci_jobs_hold_or_pass_may_make_the_commit_green_at_its_approval() {
        let ev = |state: &str, context: &str, description: &str| Event {
            channel: "ci".into(),
            kind: "github.status".into(),
            subject: None,
            at: jiff::Timestamp::now(),
            dedupe_key: None,
            summary: String::new(),
            body: serde_json::json!({"repository": "org/app", "sha": "a".repeat(40), "state": state,
                "context": context, "description": description}),
        };
        let hold = "Your job is on hold on CircleCI!";
        let commit = Some(("org/app".to_string(), "a".repeat(40)));
        assert_eq!(status_of(&ev("pending", "ci/circleci: wf/approve", hold)), commit);
        assert_eq!(status_of(&ev("success", "ci/circleci: rspec", "Job succeeded on CircleCI")), commit);
        assert!(status_of(&ev("pending", "ci/circleci: rspec", "CircleCI is running your tests")).is_none());
        assert!(status_of(&ev("failure", "ci/circleci: rspec", "Your tests failed on CircleCI")).is_none());
        assert!(status_of(&ev("pending", "ci/other: approve", hold)).is_none());
    }

    /// A GitHub commit status for the commit, through the webhook as GitHub sends it.
    async fn status(
        app: &std::sync::Arc<App>,
        ep: &db::Endpoint,
        n: u32,
        context: &str,
        state: &str,
        description: &str,
    ) {
        let mut h = axum::http::HeaderMap::new();
        h.insert("x-github-event", "status".parse().unwrap());
        h.insert("x-github-delivery", format!("status-{n}").parse().unwrap());
        let body = serde_json::json!({"sha": SHA, "state": state, "description": description,
            "context": format!("{CIRCLECI}{context}"), "repository": {"full_name": "org/app"},
            "target_url": "https://circleci.com/gh/org/app/1"});
        let e = super::super::to_event("ci", &h, &Default::default(), body.to_string().as_bytes());
        super::super::handle(app.clone(), "default".into(), ep.clone(), e, "github webhook".into()).await;
    }

    const SHA: &str = "86e961a801a2affb5bfb88e38ef3bcfddf37eea2";
    const HOLD: &str = "Your job is on hold on CircleCI!";

    /// A commit whose last job passes after its workflow reached the approval: its subscriber hears it's green and
    /// waiting as soon as both are true, once, and the subscription ends. Before that (a job still running), nothing.
    #[tokio::test]
    async fn the_subscriber_hears_green_at_the_approval_once_every_job_passed() {
        use super::super::tests::commits::{fleet, taken};
        let (app, inbox, ep) = fleet().await;
        let sub = db::Subscription {
            channel: "ci".into(),
            subject: Some(format!("org/app@{SHA}")),
            target: "pusher@laptop".into(),
            ..Default::default()
        };
        super::super::subscribe(&app, "default", &sub, None).await.unwrap();
        status(&app, &ep, 1, "rspec", "pending", "CircleCI is running your tests").await;
        status(&app, &ep, 2, "lint", "pending", "CircleCI is running your tests").await;
        status(&app, &ep, 3, "rspec", "success", "Job succeeded on CircleCI").await;
        status(&app, &ep, 4, "test_build_deploy/approve_deploy_staging", "pending", HOLD).await;
        assert!(taken(&inbox).await.is_empty(), "lint is still running");
        assert_eq!(db::subscriptions(&app.db, "default").await.unwrap().len(), 1);

        status(&app, &ep, 5, "lint", "success", "Job succeeded on CircleCI").await;
        let got = taken(&inbox).await;
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(
            got[0].1.starts_with(
                "ci for org/app@86e961a is green and waiting at an approval job: \
                 test_build_deploy/approve_deploy_staging. Every other CircleCI job so far passed (2)"
            ),
            "{}",
            got[0].1
        );
        assert!(db::subscriptions(&app.db, "default").await.unwrap().is_empty(), "the result it waited for");
        status(&app, &ep, 6, "test_build_deploy/approve_deploy_us", "pending", HOLD).await;
        assert!(taken(&inbox).await.is_empty(), "told once");
    }

    /// A job that failed keeps the commit from reading green at its approval.
    #[tokio::test]
    async fn a_failed_job_is_never_green_at_the_approval() {
        use super::super::tests::commits::{fleet, taken};
        let (app, inbox, ep) = fleet().await;
        let sub = db::Subscription {
            channel: "ci".into(),
            subject: Some(format!("org/app@{SHA}")),
            target: "pusher@laptop".into(),
            ..Default::default()
        };
        super::super::subscribe(&app, "default", &sub, None).await.unwrap();
        status(&app, &ep, 1, "rspec", "failure", "Your tests failed on CircleCI").await;
        status(&app, &ep, 2, "test_build_deploy/approve_deploy_staging", "pending", HOLD).await;
        assert!(taken(&inbox).await.iter().all(|(_, t)| !t.contains("green")));
        assert_eq!(db::subscriptions(&app.db, "default").await.unwrap().len(), 1, "still waiting");
    }

    /// Told it's green at the approval, the session subscribes again; someone approves and the workflow ends within the
    /// node's ten minutes of remembering delivery IDs. The summary still arrives (sc-12581).
    #[tokio::test]
    async fn the_summary_after_a_hold_reaches_the_session_that_subscribed_again() {
        use super::super::tests::commits::{fleet, taken};
        let (app, inbox, ep) = fleet().await;
        let sub = db::Subscription {
            channel: "ci".into(),
            subject: Some(format!("org/app@{SHA}")),
            target: "pusher@laptop".into(),
            ..Default::default()
        };
        super::super::subscribe(&app, "default", &sub, None).await.unwrap();
        status(&app, &ep, 1, "rspec", "success", "Job succeeded on CircleCI").await;
        status(&app, &ep, 2, "test_build_deploy/approve_deploy_staging", "pending", HOLD).await;
        assert_eq!(taken(&inbox).await.len(), 1, "green at the approval");

        super::super::subscribe(&app, "default", &sub, None).await.unwrap();
        status(
            &app,
            &ep,
            3,
            "test_build_deploy/approve_deploy_staging",
            "success",
            "Your job was approved on CircleCI!",
        )
        .await;
        let done = serde_json::json!({"workflow": {"id": "6a7b8c9d-0e1f-4a2b-8c3d-4e5f60718293", "name": "test_build_deploy",
            "status": "success", "url": "https://app.circleci.com/pipelines/github/org/app/1/workflows/6a7b8c9d"},
            "pipeline": {"id": "3f0c2f6e-91c4-4a8e-a5d1-7d5b0e9a6c21", "number": 1,
                "vcs": {"revision": SHA, "branch": "feature", "commit": {"subject": "a change"}}},
            "project": {"slug": "github/org/app", "name": "app"}, "type": "workflow-completed", "id": "w-done"});
        let mut h = axum::http::HeaderMap::new();
        h.insert("circleci-event-type", "workflow-completed".parse().unwrap());
        let mut cci = ep.clone();
        cci.config.reader = Some(crate::readers::Reader::Circleci);
        for e in crate::readers::circleci_events("ci", &h, &Default::default(), done.to_string().as_bytes()).unwrap() {
            super::super::handle(app.clone(), "default".into(), cci.clone(), e, "circleci webhook".into()).await;
        }
        let later = db::now_ms() + super::super::CIRCLECI_SETTLE_SECS * 1000 + 1000;
        super::super::expire_commit_subscriptions(&app, later).await.unwrap();
        let got = taken(&inbox).await;
        assert_eq!(got.len(), 1, "the summary: {got:?}");
        assert!(got[0].1.contains("is done: passed: test_build_deploy."), "{}", got[0].1);
    }

    /// A status for a commit nobody waits on never waits for the commits lock, which a workflow run or a slow lookup
    /// may hold: before, every CircleCI status queued behind it (the memory alarm of 14 Dec 2026).
    #[tokio::test]
    async fn a_status_nobody_waits_on_never_takes_the_commits_lock() {
        use super::super::tests::commits::fleet;
        let (app, _inbox, ep) = fleet().await;
        let _held = app.hook_limits.commits.lock().await;
        let done = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            status(&app, &ep, 1, "test_build_deploy/approve_deploy_staging", "pending", HOLD),
        )
        .await;
        assert!(done.is_ok(), "handled without the lock");
        assert!(app.hook_limits.holds.0.lock().unwrap().is_empty());
    }

    /// A burst of statuses for one commit runs one check: while a check waits for the lock, the statuses after it
    /// leave the work to it, and it reads them all.
    #[tokio::test]
    async fn a_burst_of_statuses_for_one_commit_runs_one_check() {
        use super::super::tests::commits::{fleet, taken};
        let (app, inbox, ep) = fleet().await;
        let sub = db::Subscription {
            channel: "ci".into(),
            subject: Some(format!("org/app@{SHA}")),
            target: "pusher@laptop".into(),
            ..Default::default()
        };
        super::super::subscribe(&app, "default", &sub, None).await.unwrap();
        let held = app.hook_limits.commits.lock().await;
        let first = tokio::spawn({
            let (app, ep) = (app.clone(), ep.clone());
            async move { status(&app, &ep, 1, "test_build_deploy/approve_deploy_staging", "pending", HOLD).await }
        });
        let waiting = async {
            while app.hook_limits.holds.0.lock().unwrap().is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), waiting).await.expect("the first check waits");
        // The rest come while it waits: each is stored and leaves the check to it.
        for (n, job) in [(2, "rspec"), (3, "lint")] {
            let later = status(&app, &ep, n, job, "success", "Job succeeded on CircleCI");
            tokio::time::timeout(std::time::Duration::from_secs(5), later).await.expect("left to the waiting check");
        }
        drop(held);
        first.await.unwrap();
        let got = taken(&inbox).await;
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(
            got[0].1.contains("Every other CircleCI job so far passed (2)"),
            "it read the later statuses: {}",
            got[0].1
        );
        assert!(app.hook_limits.holds.0.lock().unwrap().is_empty());
    }
}
