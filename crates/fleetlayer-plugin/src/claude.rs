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
}
