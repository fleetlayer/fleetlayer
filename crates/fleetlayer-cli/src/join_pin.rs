//! `fleetlayer up --join` pins the plane's root (sc-11112), as `fleetlayer plane root show --root` does, so this
//! machine checks every root version the plane serves from then on, and seals what it sends (session summaries) to the
//! owner's devices instead of to nodes only.
//!
//! What vouches for the root:
//! - on a hosted plane (`fk_`), the kit proof served with version 1, which checks against the card's
//!   `recovery: "kit"`, itself hashed into the plane's ID: version 1 was made around the owner's own recovery kit
//!   (sc-10810). Nothing is asked.
//! - on a plane set up by hand (`fp_`), nothing the plane serves can, so the person confirms the root ID its owner
//!   gave them (`--root fr_…`, or yes at the prompt), as `plane root init` asks them to confirm the plane's ID.
//! - a plane this machine pinned already: its pin, which the served chain must extend.
//!
//! A plane with no root yet, or one that can't be reached, isn't pinned and doesn't stop `up`: the node links when it
//! can, and `fleetlayer plane root show` pins later. A root that fails a check stops `up` before anything is written.

use std::path::Path;

use crate::plane_root::{ask, check_pin, client, fetch_chain, fetch_for, pin_for, place, read_pins, write_pins};

/// What joining did about the plane's root.
#[derive(Debug, PartialEq)]
pub(crate) enum Joined {
    /// Pinned (or the pin moved on) at this version.
    Pinned { plane: String, root: String, version: u64 },
    /// The plane has no root yet: nothing to pin.
    NoRoot,
    /// The plane didn't answer: nothing pinned.
    Unreachable(String),
    /// A hand-set-up plane, and nobody confirmed its root: nothing pinned.
    NotConfirmed { plane: String, root: String },
}

/// The plane's address (`https://host[:port]`) from a node link address (`wss://host[:port]/v1/link`).
pub(crate) fn plane_base(link: &str) -> anyhow::Result<String> {
    let u = reqwest::Url::parse(link).map_err(|_| anyhow::anyhow!("{link} isn't an address"))?;
    let scheme = match u.scheme() {
        "wss" | "https" => "https",
        "ws" | "http" => "http",
        other => anyhow::bail!("{link}: a control plane's link address is wss://, not {other}://"),
    };
    // Built anew: `set_scheme` refuses a switch between ws and http schemes, and the link's path isn't the plane's.
    let host = u.host_str().unwrap_or_default();
    let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
    crate::plane_root::base_url(&format!("{scheme}://{host}{port}"))
}

/// Pin the root of the plane at `base`. `root` is the root ID the person gave (`--root`); `confirm` stands in for
/// their answer to the prompt (tests), `None` asking on the terminal, where there is one.
pub(crate) async fn pin_on_join(
    dir: &Path,
    base: &str,
    root: Option<&str>,
    confirm: Option<bool>,
) -> anyhow::Result<Joined> {
    let client = client()?;
    match fetch_chain(&client, base).await {
        Ok(None) => return Ok(Joined::NoRoot),
        Ok(Some(_)) => {}
        Err(e) if e.chain().any(|c| c.downcast_ref::<reqwest::Error>().is_some()) => {
            return Ok(Joined::Unreachable(e.to_string()));
        }
        Err(e) => return Err(e),
    }
    let pins = read_pins(dir)?;
    let (id, versions, s, _) = fetch_for(&client, base, &pins, root, false, None).await?;
    let pinned = pins.get(&id);
    check_pin(pinned, &versions, &s)?;
    // `fetch_for` checked a given root against the served one, and a kit plane's proof against its card
    let vouched = pinned.is_some() || root.is_some() || id.starts_with(fleetlayer_plane::KIT_ID_PREFIX);
    if !vouched {
        let answer = match confirm {
            Some(yes) => Some(yes),
            None => ask(
                &format!("{base} is plane {id}, with root {}. Is that the root ID its owner gave you? [y/N] ", s.root),
                false,
            )
            .ok()
            .map(|a| matches!(a.trim(), "y" | "Y" | "yes")),
        };
        match answer {
            None => return Ok(Joined::NotConfirmed { plane: id, root: s.root }),
            Some(false) => anyhow::bail!(
                "not joined: check plane {id}'s root ID with its owner, then run this again with --root fr_…"
            ),
            Some(true) => {}
        }
    }
    let pin = pin_for(&s, base, pinned.and_then(|p| p.device.clone()));
    write_pins(dir, &place(pins.clone(), base, &id, pin, false))?;
    Ok(Joined::Pinned { plane: id, root: s.root, version: s.version })
}

/// The line `up` prints about it.
pub(crate) fn note(base: &str, joined: &Joined) -> String {
    match joined {
        Joined::Pinned { plane, root, version } => format!(
            "Pinned plane {plane}'s root {root} (version {version}): this machine checks every root version the plane \
             serves from now on, and seals session summaries to its owner's devices."
        ),
        Joined::NoRoot => format!(
            "{base} has no root yet, so nothing was pinned. Once its owner has set it up: fleetlayer plane root show \
             --url {base}"
        ),
        Joined::Unreachable(e) => format!(
            "{base} didn't answer ({e}), so its root isn't pinned yet. Later: fleetlayer plane root show --url {base}"
        ),
        Joined::NotConfirmed { plane, root } => format!(
            "Plane {plane}'s root ({root}) isn't pinned: nobody confirmed it. Check the root ID with its owner, then: \
             fleetlayer plane root show --url {base} --root fr_…"
        ),
    }
}
