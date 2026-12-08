//! `fleetlayer up --join` pins the plane's root (sc-11112), as `fleetlayer plane root show --root` does, so this
//! machine checks every root version the plane serves from then on, and seals what it sends (session summaries) to the
//! owner's devices instead of to nodes only.
//!
//! What vouches for the root is always something the person brings, never only what the plane serves: a taken-over or
//! dishonest host could mint a fresh plane (even a kit one, whose card and proof agree with each other) at the same
//! address, and a wrong pin is worse than none, since summaries are then sealed to the attacker's devices (sc-11392).
//! - `--plane fk_…`, the hosted plane's ID: its kit proof, checked against the card the ID is hashed from, then shows
//!   version 1 was made around the owner's own recovery kit (sc-10810).
//! - `--root fr_…`, the root ID its owner gave them, on any plane.
//! - either, typed at the terminal without the served one being shown (as a re-pin asks for the plane's ID), the
//!   plane's ID only for a kit plane.
//! - a plane this machine pinned already: its pin, which the served chain must extend.
//!
//! With none of those (no terminal to ask at), nothing is pinned and `up` says how to pin later. A plane with no root
//! yet, or one that can't be reached, isn't pinned and doesn't stop `up` either, unless this machine pinned a plane at
//! that address: then its root must answer. A root that fails a check stops `up` before anything is written.

use std::path::Path;

use crate::plane_root::{ask, check_pin, client, fetch_chain, fetch_for, pin_for, place, read_pins, write_pins};

/// What joining did about the fleet key.
#[derive(Debug, PartialEq)]
pub(crate) enum Joined {
    /// Pinned (or the pin moved on) at this version.
    Pinned { plane: String, root: String, version: u64 },
    /// The control plane has no fleet key yet: nothing to pin.
    NoRoot,
    /// The control plane didn't answer: nothing pinned.
    Unreachable(String),
    /// Nothing the person gave vouched for the fleet key (no `--plane` or `--root`, no terminal): nothing pinned.
    NotConfirmed { plane: String },
    /// The link is plain `ws://` to another machine, where the fleet key can't be checked: nothing pinned.
    Unchecked(String),
}

/// What the person gave to vouch for the control plane: `--plane` and `--root`.
#[derive(Clone, Copy, Default)]
pub(crate) struct Given<'a> {
    pub plane: Option<&'a str>,
    pub root: Option<&'a str>,
}

/// The control plane's address from a node link address (`wss://host[:port][/path]/v1/link` →
/// `https://host[:port][/path]`), as the node works it out (`seal_devices::base_of`), so the pin is found under the
/// same address.
pub(crate) fn plane_base(link: &str) -> anyhow::Result<String> {
    let (scheme, rest) = link.split_once("://").ok_or_else(|| anyhow::anyhow!("{link} isn't an address"))?;
    let scheme = match scheme {
        "wss" | "https" => "https",
        "ws" | "http" => "http",
        other => anyhow::bail!("{link}: a control plane's link address is wss://, not {other}://"),
    };
    let rest = rest.split(['?', '#']).next().unwrap_or_default().trim_end_matches('/');
    let rest = rest.strip_suffix("/v1/link").unwrap_or(rest);
    crate::plane_root::base_url(&format!("{scheme}://{rest}"))
}

/// Pin the fleet key of the control plane the link `link` belongs to. `typed` stands in for what the person types at
/// the prompt (tests); `None` asks on the terminal, where there is one.
pub(crate) async fn pin_on_join(
    dir: &Path,
    link: &str,
    given: Given<'_>,
    typed: Option<&str>,
) -> anyhow::Result<Joined> {
    let base = match plane_base(link) {
        Ok(b) => b,
        Err(e) if link.starts_with("ws://") => return Ok(Joined::Unchecked(e.to_string())),
        Err(e) => return Err(e),
    };
    let client = client()?;
    let pins = read_pins(dir)?;
    // A plane pinned at this address must keep serving its root: one that stops can't make this machine join unpinned.
    let pinned_here = pins.iter().find(|(_, p)| p.url == base).map(|(id, _)| id.clone());
    let stop = |why: String| match &pinned_here {
        Some(id) => Err(anyhow::anyhow!("{base} is pinned as control plane {id}, and {why}: not joined")),
        None => Ok(()),
    };
    match fetch_chain(&client, &base).await {
        Ok(None) => return stop("it serves no fleet key".into()).map(|_| Joined::NoRoot),
        Ok(Some(_)) => {}
        Err(e) if e.chain().any(|c| c.downcast_ref::<reqwest::Error>().is_some()) => {
            return stop(format!("it didn't answer ({e})")).map(|_| Joined::Unreachable(e.to_string()));
        }
        Err(e) => return Err(e),
    }
    let (id, versions, s, _) = fetch_for(&client, &base, &pins, given.root, false, None).await?;
    if let Some(plane) = given.plane
        && plane != id
    {
        anyhow::bail!(
            "{base} is control plane {id}, not the {plane} you gave: not joined. Check the address with its \
            owner"
        );
    }
    let kit = id.starts_with(fleetlayer_plane::KIT_ID_PREFIX);
    let pinned = pins.get(&id);
    check_pin(pinned, &versions, &s)?;
    // `fetch_for` checked a given root against the served one, and a kit plane's proof against its card
    let vouched = pinned.is_some() || given.root.is_some() || (kit && given.plane.is_some());
    if !vouched {
        let what = if kit {
            "the control plane's ID (fk_…) or its fleet key ID \
            (fr_…)"
        } else {
            "its fleet key ID (fr_…)"
        };
        let answer = match typed {
            Some(t) => Some(t.to_string()),
            None => ask(&format!("Type {what} as its owner gave you: "), false).ok(),
        };
        let Some(answer) = answer else { return Ok(Joined::NotConfirmed { plane: id }) };
        let answer = answer.trim();
        if answer != s.root && !(kit && answer == id) {
            anyhow::bail!(
                "not joined: {base} serves another control plane or fleet key than the one you typed. Check it with \
                 its owner, then run this again with --root fr_…"
            );
        }
    }
    let pin = pin_for(&s, &base, pinned.and_then(|p| p.device.clone()));
    write_pins(dir, &place(pins.clone(), &base, &id, pin, false))?;
    Ok(Joined::Pinned { plane: id, root: s.root, version: s.version })
}

/// The line `up` prints about it.
pub(crate) fn note(link: &str, joined: &Joined) -> String {
    let base = plane_base(link).unwrap_or_else(|_| link.to_string());
    let later = format!("fleetlayer plane root show --url {base} --root fr_… (the fleet key ID its owner gives you)");
    match joined {
        Joined::Pinned { plane, root, version } => format!(
            "Pinned control plane {plane}'s fleet key {root} (version {version}): this machine checks every fleet key \
             version the control plane serves from now on, and seals session summaries to its owner's devices."
        ),
        Joined::NoRoot => format!(
            "{base} has no fleet key yet, so nothing was pinned. Once its owner has made it: \
            {later}"
        ),
        Joined::Unreachable(e) => format!(
            "{base} didn't answer ({e}), so its fleet key isn't pinned yet. Later: \
            {later}"
        ),
        Joined::NotConfirmed { plane } => format!(
            "Control plane {plane}'s fleet key isn't pinned: nothing you gave vouched for it (--plane fk_… for a \
             hosted control plane, or --root). Check it with its owner, then: {later}"
        ),
        Joined::Unchecked(e) => format!("The fleet key isn't pinned: {e}. Over https: {later}"),
    }
}
