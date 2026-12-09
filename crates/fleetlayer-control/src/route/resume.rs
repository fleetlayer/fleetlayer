//! Resuming a session as a person, with or without their words as its first prompt.

use super::*;

/// A signed-in person resumes a session by its ID (`POST /v1/sessions/resume`, a delegate token naming them, as a
/// page's chat sends): checked as their `start` on `<session ID>@<node>`, like any resume, audited as
/// them. Nothing is typed in, and nobody is told when it's done: the person's page watches its status.
pub async fn resume_as_person(
    app: &App,
    tenant: &str,
    person: &str,
    node: &str,
    session_id: &str,
) -> Result<l::SessionStarted, RpcError> {
    resume_as_person_with(app, tenant, person, node, session_id, None, "").await
}

/// [`resume_as_person`] with `prompt`, the person's own words, typed in as its first prompt and trusted as their
/// typing (a follow-up on something they answered, sc-11953): checked as a say is, with the line naming them (and
/// `via`) in front on a node they don't own, as [`start_as_person`]'s first prompt.
pub async fn resume_as_person_with(
    app: &App,
    tenant: &str,
    person: &str,
    node: &str,
    session_id: &str,
    prompt: Option<&str>,
    via: &str,
) -> Result<l::SessionStarted, RpcError> {
    let ok_id = |s: &str| {
        !s.is_empty() && s.len() <= 128 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
    if !ok_id(session_id) {
        return Err(RpcError::invalid_params("a session ID is letters, digits, - and _ (at most 128)"));
    }
    if node.is_empty() || node.len() > 128 || node.contains('@') || node.chars().any(char::is_control) {
        return Err(RpcError::invalid_params("say which node"));
    }
    let mut spec =
        l::StartSpec { resume: Some(session_id.to_string()), notify: Some(l::Notify::Off), ..Default::default() };
    let via = Some(via).filter(|v| !v.is_empty());
    persons_first_prompt(app, tenant, person, node, prompt, via, &mut spec).await?;
    let t = person_start(node, spec);
    start_checked(app, tenant, person, t, "resume", None).await
}
