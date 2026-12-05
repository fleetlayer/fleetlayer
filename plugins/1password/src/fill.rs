//! Filling a sign-in form from 1Password (sc-9572): an agent's browser host asks for one field's value to type into a
//! page for the agent, and never shows it to the agent.
//!
//! The browser's node calls the reveal server's `fill` tool as itself (a node opens tools only as its own sessions),
//! naming the agent it acts for (`for`, the session the control plane recorded when the agent opened the browser) and
//! the origin of the frame the field is in. The source answers only when:
//!
//! - the calling node is one of the source's `fill_hosts`: the browser hosts the person lets receive values to type
//!   for others;
//! - the agent's node holds the item as `fill` (type it into a matching page, never read it) or `ask`;
//! - the item's website addresses match the origin: the same scheme, and the same host or one under it
//!   (`login.example.com` for an item saved for `example.com`), the same port. An item with no address is never
//!   filled.
//!
//! Every `fill` call is `always_ask`, so it waits for a strong approval (Face ID, Touch ID or a passkey) showing the
//! item, the origin and the agent. The value is sealed to the browser's node, which types it in its bridge's isolated
//! world after checking the frame's origin again, and logged in `reveals.log` (never the value).

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use crate::op::Reference;

/// The MCP tool's name.
pub const TOOL: &str = "fill";
/// The longest reason.
const MAX_WHY: usize = 500;

/// One `fill` call's arguments, as the browser's node sends them.
#[derive(Debug, Clone, Deserialize)]
pub struct Fill {
    /// The one field to type: `op://vault/item/field`.
    #[serde(rename = "ref")]
    pub reference: String,
    /// The agent it's typed for: `<tab>@<node>`.
    #[serde(rename = "for")]
    pub for_: String,
    /// The origin of the frame the field is in: `https://example.com`.
    pub origin: String,
    /// The agent's reason, shown with the approval.
    pub why: String,
    /// The browser's node's own value for this call, sealed back with the value: an answer kept from an earlier
    /// approval doesn't open another fill.
    pub nonce: String,
}

fn plain(s: &str) -> bool {
    !s.chars().any(|c| c.is_control() || fleetlayer_protocol::plain::is_hidden(c))
}

/// `scheme`, `host` and `port` of an origin or an address (no scheme means https), lowercased; `None` for anything
/// else.
fn parts(s: &str) -> Option<(String, String, u16)> {
    let s = s.trim().to_ascii_lowercase();
    let (scheme, rest) = s.split_once("://").unwrap_or(("https", s.as_str()));
    let default = match scheme {
        "https" => 443,
        "http" => 80,
        _ => return None,
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    // Credentials in an address (`user@host`) are never an origin.
    if authority.contains('@') || authority.is_empty() {
        return None;
    }
    // Addresses by IP v6 aren't sign-in pages anyone saves; refused rather than parsed.
    if authority.contains('[') {
        return None;
    }
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (h, p.parse().ok()?),
        None => (authority, default),
    };
    let host = host.trim_end_matches('.');
    if host.is_empty() || !host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.')) {
        return None;
    }
    Some((scheme.to_string(), host.to_string(), port))
}

/// Whether a page at `origin` may be filled from an item saved for `urls`: the same scheme and port, and the page's
/// host is the item's or under it. An origin with a path, credentials or another scheme matches nothing.
pub fn origin_matches(origin: &str, urls: &[String]) -> bool {
    let Some((scheme, host, port)) = origin.split_once("://").and_then(|(_, rest)| {
        // An origin is exactly scheme://host[:port]: nothing after it.
        (!rest.contains(['/', '?', '#'])).then(|| parts(origin)).flatten()
    }) else {
        return false;
    };
    urls.iter().filter_map(|u| parts(u)).any(|(s, h, p)| {
        s == scheme && p == port && (host == h || host.strip_suffix(&h).is_some_and(|rest| rest.ends_with('.')))
    })
}

/// The browser's node to seal the value to, when `caller` (the node's own session, as the control plane recorded it)
/// may have `fill` typed for the agent it names, or why not. The item's addresses are checked separately, once read.
pub fn check(
    fill: &Fill,
    caller: &str,
    fill_hosts: &BTreeSet<String>,
    fills: &BTreeMap<String, BTreeSet<String>>,
) -> Result<String, String> {
    let host = caller.rsplit_once('@').map(|(_, n)| n).filter(|n| !n.is_empty()).ok_or("no caller")?;
    // The browser's node calls as itself, never as one of its sessions: a session there mustn't fill in an agent's name.
    if !caller.starts_with("-@") {
        return Err("only a browser host's node itself asks for values to type".into());
    }
    if !fill_hosts.contains(host) {
        return Err(format!(
            "{host} isn't one of this source's fill_hosts, the browser hosts that may type values for agents \
             (docs/plugins/1password.md, \"Fill a sign-in form\")"
        ));
    }
    Reference::parse(&fill.reference)?;
    let agent = fill.for_.rsplit_once('@').map(|(_, n)| n).filter(|n| !n.is_empty()).ok_or("for names no agent")?;
    if !plain(&fill.for_) || fill.for_.len() > 200 {
        return Err("for is one agent session, <tab>@<node>".into());
    }
    if fill.nonce.len() < 16 || fill.nonce.len() > 64 || !fill.nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("nonce: the browser's node's own hex value for this call".into());
    }
    let why = fill.why.trim();
    if why.is_empty() || why.chars().count() > MAX_WHY || !plain(why) {
        return Err(format!("say why in one line of up to {MAX_WHY} characters"));
    }
    if !parts(&fill.origin).is_some_and(|(s, h, _)| s == "https" || h == "localhost") {
        return Err(format!(
            "{:?} isn't a page's origin that can be filled (https, or http on localhost)",
            fill.origin
        ));
    }
    if !fills.get(agent).is_some_and(|g| g.contains(&fill.reference)) {
        return Err(format!(
            "{agent} isn't granted {} to fill or ask for (the source's roles decide; `fleetlayer secrets grants` \
             shows them)",
            fill.reference
        ));
    }
    Ok(host.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill(origin: &str) -> Fill {
        Fill {
            reference: "op://web/staging admin/password".into(),
            for_: "deploy@agents".into(),
            origin: origin.into(),
            why: "sign in to the staging admin".into(),
            nonce: "00112233445566778899aabbccddeeff".into(),
        }
    }

    fn hosts() -> BTreeSet<String> {
        ["mac".to_string()].into()
    }

    fn fills() -> BTreeMap<String, BTreeSet<String>> {
        [("agents".to_string(), ["op://web/staging admin/password".to_string()].into())].into()
    }

    #[test]
    fn only_a_fill_host_types_for_an_agent_granted_the_item() {
        let f = fill("https://admin.staging.example.com");
        assert_eq!(check(&f, "-@mac", &hosts(), &fills()).unwrap(), "mac");
        assert!(check(&f, "-@agents", &hosts(), &fills()).unwrap_err().contains("fill_hosts"), "the agent itself");
        let mut other = f.clone();
        other.for_ = "deploy@laptop".into();
        assert!(check(&other, "-@mac", &hosts(), &fills()).unwrap_err().contains("isn't granted"));
        let mut item = f.clone();
        item.reference = "op://web/bank/password".into();
        assert!(check(&item, "-@mac", &hosts(), &fills()).unwrap_err().contains("isn't granted"));
        let mut why = f.clone();
        why.why = "two\nlines".into();
        assert!(check(&why, "-@mac", &hosts(), &fills()).is_err());
        assert!(check(&fill("http://example.com"), "-@mac", &hosts(), &fills()).is_err(), "not https");
        assert!(check(&f, "nobody", &hosts(), &fills()).is_err());
        assert!(check(&f, "deploy@mac", &hosts(), &fills()).unwrap_err().contains("node itself"), "a session there");
        let mut nonce = f.clone();
        nonce.nonce = String::new();
        assert!(check(&nonce, "-@mac", &hosts(), &fills()).is_err());
    }

    #[test]
    fn origins_match_the_items_host_or_one_under_it() {
        let urls = vec!["https://example.com/login".to_string(), "staging.other.dev".to_string()];
        assert!(origin_matches("https://example.com", &urls));
        assert!(origin_matches("https://login.example.com", &urls));
        assert!(origin_matches("https://Example.COM", &urls));
        assert!(origin_matches("https://admin.staging.other.dev", &urls), "no scheme in the item means https");
        assert!(!origin_matches("https://other.dev", &urls), "a parent of the item's host");
        assert!(!origin_matches("https://notexample.com", &urls));
        assert!(!origin_matches("https://example.com.evil.dev", &urls));
        assert!(!origin_matches("http://example.com", &urls), "another scheme");
        assert!(!origin_matches("https://example.com:8443", &urls), "another port");
        assert!(!origin_matches("https://example.com/login", &urls), "an origin has no path");
        assert!(!origin_matches("https://user@example.com", &urls));
        assert!(!origin_matches("https://example.com", &[]), "an item with no address");
        assert!(origin_matches("https://example.com:8443", &["https://example.com:8443/".to_string()]));
    }
}
