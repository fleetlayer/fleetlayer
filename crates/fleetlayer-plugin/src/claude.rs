//! Claude Code's session registry (`<claude dir>/sessions/<pid>.json`), as the plugins that find which session a
//! terminal shows read it.

/// The session a Claude Code process shows, from its registration: its own ID (`own`) and the background job it
/// parked its conversation as (`parked`, the registration's `parkedJobId`).
///
/// Claude Code can park a conversation as a background job (its agents view): the process in the terminal keeps its
/// own session ID in the registry and names the job by the first characters of the job's session ID, and the job runs
/// on as a `--fork-session` resume of that conversation under a new ID. The terminal then shows the job, so it's the
/// job that a message or a transcript by the terminal's tab is for (sc-9354). `known` are the session IDs to find the
/// job's among (other registrations, the session manager's own word). Without a parked job, or when no one known ID
/// is the job's, it's `own`.
pub fn shown_session<'a>(own: &'a str, parked: Option<&str>, known: impl IntoIterator<Item = &'a str>) -> &'a str {
    let Some(prefix) = parked.map(str::trim).filter(|p| !p.is_empty()) else { return own };
    let mut found = known.into_iter().filter(|id| *id != own && id.starts_with(prefix));
    let Some(job) = found.next() else { return own };
    // Two different IDs could be the job: neither is picked. One known twice (registered and reported) is one.
    if found.any(|other| other != job) { own } else { job }
}

/// One entry of Claude Code's session registry: the process and the session it runs.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Registration {
    pub pid: u32,
    pub session_id: String,
    /// The background job this session parked its conversation as (the first characters of the job's session ID).
    #[serde(default)]
    pub parked_job_id: Option<String>,
    /// What started it: `cli` for a terminal, `t3-code` for a T3 Code thread, and so on.
    #[serde(default)]
    pub entrypoint: Option<String>,
}

/// Every registration in `dir` (`<claude dir>/sessions`); files that aren't one are skipped.
pub async fn registrations(dir: &std::path::Path) -> Vec<Registration> {
    read_registrations(dir).await
}

/// Every registration in `dir`, read as `T` (a plugin that reads more of each entry than [`Registration`] does).
pub async fn read_registrations<T: serde::de::DeserializeOwned>(dir: &std::path::Path) -> Vec<T> {
    let mut out = vec![];
    let Ok(mut rd) = tokio::fs::read_dir(dir).await else { return out };
    while let Ok(Some(entry)) = rd.next_entry().await {
        let p = entry.path();
        if p.extension().is_some_and(|e| e == "json")
            && let Ok(bytes) = tokio::fs::read(&p).await
            && let Ok(r) = serde_json::from_slice::<T>(&bytes)
        {
            out.push(r);
        }
    }
    out
}

/// The screens before Claude Code takes input that wait for a person, by kind: the names a start's refusal gives in
/// `data.screen` (sc-12890), so an app can put it in its own words.
pub const FIRST_RUN: &str = "first-run";
pub const LOGIN: &str = "login";
pub const TRUST: &str = "trust";

/// Which of those screens a Claude Code pane shows, with what it is (for the first-run setup): [`LOGIN`],
/// [`FIRST_RUN`] or [`TRUST`]. None for anything else.
fn waiting(screen: &str) -> Option<(&'static str, &'static str)> {
    let has = |s: &str| screen.contains(s);
    let first_run = [
        ("Choose the text style", "its theme picker"),
        ("Let's get started", "its welcome screen"),
        ("Security notes", "its security notes"),
        ("Use Claude Code's terminal setup", "its terminal setup question"),
        ("Detected a custom API key", "its API key question"),
    ];
    if has("Select login method") || has("Claude account with subscription") || has("/login") && has("Not logged in") {
        return Some((LOGIN, ""));
    }
    if let Some((_, what)) = first_run.iter().find(|(m, _)| has(m)) {
        return Some((FIRST_RUN, what));
    }
    if has("Is this a project you created or one you trust?") || has("Do you trust the files in this folder?") {
        return Some((TRUST, ""));
    }
    None
}

/// The kind of screen a Claude Code pane waits for a person at ([`LOGIN`], [`FIRST_RUN`] or [`TRUST`]), if it does.
pub fn waiting_screen(screen: &str) -> Option<&'static str> {
    waiting(screen).map(|(kind, _)| kind)
}

/// What a Claude Code pane that waits for a person before it takes input shows, as a reason anyone can act on: its
/// login screen, its first-run setup, or the folder trust question. None for anything else. Shared by the session
/// managers that open sessions, so a start stops as soon as one of these shows instead of waiting out its time.
pub fn waits_for_person(screen: &str) -> Option<String> {
    let user = std::env::var("USER").unwrap_or_else(|_| "the node's user".into());
    Some(match waiting(screen)? {
        (LOGIN, _) => format!(
            "Claude Code isn't signed in for {user} here: it shows its login screen. Sign it in once (run claude as \
             {user} and log in), or give this machine a Claude token (the Claude accounts guide)"
        ),
        (FIRST_RUN, what) => format!(
            "Claude Code is showing its first-run setup for {user} here ({what}), so it waits for a person: run claude \
             once as {user} and finish it, or set \"hasCompletedOnboarding\": true in {user}'s ~/.claude.json"
        ),
        _ => format!(
            "Claude Code asks whether to trust this folder, and waits for a person: run claude there once as {user} \
             and trust it, or start in a folder it already trusts"
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::shown_session;

    #[test]
    fn a_parked_conversation_is_shown_as_its_job() {
        let ids = ["34c5e6a0-67a6", "c1013b23-e1d4", "77aa"];
        assert_eq!(shown_session("34c5e6a0-67a6", Some("c1013b23"), ids), "c1013b23-e1d4");
        assert_eq!(shown_session("34c5e6a0-67a6", None, ids), "34c5e6a0-67a6", "nothing parked");
        assert_eq!(shown_session("34c5e6a0-67a6", Some(""), ids), "34c5e6a0-67a6", "an empty job name");
        assert_eq!(shown_session("34c5e6a0-67a6", Some("ffff"), ids), "34c5e6a0-67a6", "a job no one knows");
        assert_eq!(shown_session("a1", Some("c1"), ["c1x", "c1y"]), "a1", "two IDs could be the job");
        assert_eq!(shown_session("c1x", Some("c1"), ["c1x"]), "c1x", "never itself");
        assert_eq!(shown_session("a1", Some("c1"), ["c1x", "a1", "c1x"]), "c1x", "one ID known twice");
    }

    #[test]
    fn a_screen_that_waits_for_a_person_says_why() {
        let r = |screen: &str| super::waits_for_person(screen).unwrap_or_default();
        let theme = " Welcome to Claude Code\n\n Let's get started.\n\n Choose the text style that looks best with your \
                     terminal\n ❯ 1. Dark mode ✔\n   2. Light mode";
        assert!(r(theme).contains("first-run setup") && r(theme).contains("(its theme picker)"), "{}", r(theme));
        assert!(r(theme).contains("\"hasCompletedOnboarding\": true"), "{}", r(theme));
        let login = " Select login method:\n ❯ 1. Claude account with subscription · Pro, Max, Team, or Enterprise";
        assert!(r(login).contains("isn't signed in"), "{}", r(login));
        let notes = " Security notes:\n 1. Claude can make mistakes";
        assert!(r(notes).contains("(its security notes)"), "{}", r(notes));
        let trust = " Quick safety check: Is this a project you created or one you trust? (Like your own code, …)";
        assert!(r(trust).contains("asks whether to trust this folder"), "{}", r(trust));
        assert_eq!(super::waits_for_person("nathan@host:~$ "), None);
        // The theme picker as Claude Code showed it on a computer where it never ran (14 Dec 2026): no numbered menu.
        let picker = " Let's get started.\n\n Choose the text style that looks best with your terminal\n To change this \
                      later, run /theme\n\n ❯ ✔ Auto (match terminal)\n     Dark mode\n     Light mode";
        assert_eq!(super::waiting_screen(picker), Some(super::FIRST_RUN));
        assert_eq!(super::waiting_screen(login), Some(super::LOGIN));
        assert_eq!(super::waiting_screen(trust), Some(super::TRUST));
        assert_eq!(super::waiting_screen("> \n  ? for shortcuts"), None);
        assert_eq!(super::waits_for_person("> \n  ? for shortcuts"), None, "ready for input");
    }
}
