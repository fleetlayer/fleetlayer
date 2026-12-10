//! Who said what: the line naming a person in front of their words in a session on a node they don't own, the name
//! and place the session's node is told (sc-10441), and a say sealed to that node, which this plane passes on unread
//! (sc-10486).

use super::*;

/// The page-chat grant for `person` saying something in `to` through `page`, as [`say_as_person_sealed`] checks it.
pub(super) async fn page_grant(
    app: &App,
    tenant: &str,
    person: &str,
    to: &str,
    page: Option<&str>,
) -> Result<Option<String>, RpcError> {
    let (Some(page), Some((session, node))) = (page, split_target(to)) else { return Ok(None) };
    let target = format!("{session}@{node}");
    if crate::shares::only_by_default(app, tenant, person, "attach", &target).await?
        && !crate::authz::denied_under_any_name(app, tenant, person, "attach", &target).await
    {
        return crate::shares::chat_opens(app, tenant, person, page, &target).await.map_err(RpcError::internal);
    }
    Ok(None)
}

/// A sealed say (sc-10486): nothing beside it in the clear, a message ID to bind it to, and no more than a say may
/// carry. The node is told who's speaking (their name and ID, never whether they own it: it checks that itself) and
/// gets the sealed words as they came.
#[allow(clippy::too_many_arguments, reason = "say_as_person_sealed's arguments, passed on")]
pub(super) async fn say_sealed(
    app: &App,
    tenant: &str,
    person: &str,
    to: &str,
    text: &str,
    id: Option<&str>,
    (images, files): (Vec<l::SayImage>, Vec<l::SayFile>),
    via: Option<&str>,
    page: Option<&str>,
    sealed: String,
) -> Result<l::SessionActed, RpcError> {
    if !text.is_empty() || !images.is_empty() || !files.is_empty() {
        return Err(RpcError::invalid_params("a sealed message carries its words, pictures and files inside the seal"));
    }
    if id.is_none() {
        return Err(RpcError::invalid_params("a sealed message needs its message ID (messageId)"));
    }
    if sealed.is_empty() || sealed.len() > l::SEALED_SAY_MAX {
        return Err(RpcError::invalid_params(format!("a sealed message is at most {} MB", l::SEALED_SAY_MAX >> 20)));
    }
    let grant = page_grant(app, tenant, person, to, page).await?;
    let (session, node) =
        split_target(to).ok_or_else(|| RpcError::invalid_params(format!("{to} isn't <tab>@<node>")))?;
    let speaker = speaker_named(app, tenant, person, via).await?.map(|s| s.told(person));
    let action = l::SessionAction::Say {
        text: String::new(),
        id: id.map(str::to_string),
        images: vec![],
        files: vec![],
        speaker,
        sealed: Some(sealed),
    };
    act_as_with(app, tenant, person, session, node, action, None, true, grant).await
}

/// The longest name in a speaker line, in characters.
pub(super) const SPEAKER_NAME_MAX: usize = 60;

/// One line of plain text from a name or a place: no control or hidden characters, spaces collapsed, at most `max`
/// characters.
pub(super) fn plain_line(s: &str, max: usize) -> String {
    let kept: String =
        s.chars().map(|c| if c.is_control() || fleetlayer_protocol::plain::is_hidden(c) { ' ' } else { c }).collect();
    let one: Vec<&str> = kept.split_whitespace().collect();
    one.join(" ").chars().take(max).collect()
}

/// The line naming a speaker, and its parts.
pub(super) struct Speaker {
    pub(super) line: String,
    pub(super) name: String,
    pub(super) via: String,
    /// The person's ID (`p_…`).
    pub(super) id: String,
}

impl Speaker {
    /// Who said it, as the session's node is told (sc-10441), to name them on its timeline inside a seal.
    pub(super) fn told(&self, person: &str) -> l::SaySpeaker {
        l::SaySpeaker {
            person: person.to_string(),
            name: self.name.clone(),
            via: self.via.clone(),
            id: self.id.clone(),
        }
    }
}

/// The line naming `person` (`person:<handle>`) in front of what they say in a session on `node`, or None when they
/// own the node (a person's own machine).
pub(super) async fn speaker_line(
    app: &App,
    tenant: &str,
    person: &str,
    node: &str,
    via: Option<&str>,
) -> Result<Option<Speaker>, RpcError> {
    let Some(s) = speaker_named(app, tenant, person, via).await? else { return Ok(None) };
    let fleet = app.authz.fleet(&app.db).await.map_err(RpcError::internal)?;
    if let Some(t) = fleet.tenant(tenant)
        && let Some(crate::people::Owner::Person(owner)) = t.owner_of_node(&fleet, node)
        && *owner == s.id
    {
        return Ok(None);
    }
    Ok(Some(s))
}

/// `person` (`person:<handle>`) named as a speaker, whoever owns the node: their name, where they wrote it and the
/// line a node puts in front of their words.
pub(super) async fn speaker_named(
    app: &App,
    tenant: &str,
    person: &str,
    via: Option<&str>,
) -> Result<Option<Speaker>, RpcError> {
    let fleet = app.authz.fleet(&app.db).await.map_err(RpcError::internal)?;
    let Some(t) = fleet.tenant(tenant) else { return Ok(None) };
    let handle = person.strip_prefix("person:").unwrap_or(person);
    let Some(p) = t.people.get(handle) else { return Ok(None) };
    let display = crate::people::people(&app.db)
        .await
        .map_err(RpcError::internal)?
        .into_iter()
        .find(|x| x.id == p.id)
        .map(|x| x.display_name)
        .unwrap_or_default();
    let mut name = plain_line(&display, SPEAKER_NAME_MAX);
    if name.is_empty() {
        name = handle.to_string();
    }
    let via = via.map(|v| plain_line(v, 120)).filter(|v| !v.is_empty());
    let line = match &via {
        Some(v) => format!("From {name} ({v}): "),
        None => format!("From {name}: "),
    };
    Ok(Some(Speaker { line, name, via: via.unwrap_or_default(), id: p.id.clone() }))
}
