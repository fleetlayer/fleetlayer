//! Contracts and their versions (docs/compatibility.md): every protocol that crosses a process or a machine has a name
//! and a version, listed in `contracts.toml`, and a handshake settles on one version and a set of capabilities.
//!
//! The side that starts sends an [`Offer`] (the versions it speaks and its capabilities); the side that answers picks
//! the highest version both speak with [`Contract::answer`] and sends back an [`Answer`]; the side that started checks
//! that answer with [`Contract::accept`]. Both end up with the same [`Agreed`]: code asks it `has("capability")`, never
//! compares version numbers. When the two speak no version in common, a [`Mismatch`] says which side must upgrade.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

use crate::rpc::{RpcError, code};

include!(concat!(env!("OUT_DIR"), "/contracts.rs"));

/// How settled a contract is, and so which changes it may take (docs/compatibility.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stability {
    /// Anything may change; each break bumps the version, and builds on either side of it refuse each other.
    Alpha,
    /// Additions only within a version; a break keeps the version before it for a release.
    Beta,
    /// Additions only; a break is announced a release ahead and CI fails on one that isn't.
    Stable,
}

/// One contract of `contracts.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Contract {
    pub name: &'static str,
    pub summary: &'static str,
    pub stability: Stability,
    /// The newest version this build speaks.
    pub version: u32,
    /// The oldest version this build still accepts.
    pub oldest: u32,
    /// The first release that speaks each version, where one does.
    pub released: &'static [(u32, &'static str)],
    pub capabilities: &'static [Capability],
}

/// Something a contract's two sides may both support, gated on by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capability {
    pub name: &'static str,
    /// The version it arrived in.
    pub since: u32,
    /// The version from which it's on its way out: still offered, and the answer says so.
    pub deprecated: Option<u32>,
    /// The version from which it's gone.
    pub removed: Option<u32>,
    /// A protection rather than a feature: once agreed with another side, a side refuses that side without it (a
    /// [`Pin`]), so it can't be talked out of it. A feature isn't pinned, so a rollback that loses it still links.
    pub pinned: bool,
}

/// The contract with this name. Panics on a name `contracts.toml` doesn't have: names are fixed in the code.
pub fn get(name: &str) -> &'static Contract {
    CONTRACTS.iter().find(|c| c.name == name).unwrap_or_else(|| panic!("no contract {name} in contracts.toml"))
}

/// Every contract this build speaks, as `fleetlayer contracts --json` prints it and `GET /v1/contracts` answers:
/// `{build: {version, commit}, contracts: [{name, summary, stability, versions: [oldest, newest], released,
/// capabilities: [{name, since, deprecated?, removed?}]}]}`.
pub fn registry_json() -> Value {
    let contracts: Vec<Value> = CONTRACTS
        .iter()
        .map(|c| {
            let released: serde_json::Map<String, Value> =
                c.released.iter().map(|(v, r)| (v.to_string(), Value::from(*r))).collect();
            let capabilities: Vec<Value> = c
                .capabilities
                .iter()
                .map(|k| {
                    let mut v = json!({"name": k.name, "since": k.since});
                    if let Some(d) = k.deprecated {
                        v["deprecated"] = d.into();
                    }
                    if let Some(r) = k.removed {
                        v["removed"] = r.into();
                    }
                    if k.pinned {
                        v["pinned"] = true.into();
                    }
                    v
                })
                .collect();
            json!({
                "name": c.name,
                "summary": c.summary,
                "stability": c.stability,
                "versions": c.range(),
                "released": released,
                "capabilities": capabilities,
            })
        })
        .collect();
    json!({
        "build": {"version": crate::build::VERSION, "commit": crate::build::commit()},
        "contracts": contracts,
    })
}

/// What one side speaks: `"contract"` in a handshake's first message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Offer {
    pub name: String,
    /// The oldest and newest versions it speaks.
    pub versions: [u32; 2],
    #[serde(default)]
    pub capabilities: Vec<String>,
}

/// What the two sides will use: `"contract"` in the answer to a handshake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Answer {
    pub name: String,
    pub version: u32,
    /// The capabilities both sides support at that version.
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Capabilities in use that are on their way out, with the version that removes each.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deprecations: Vec<Deprecation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Deprecation {
    pub capability: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed_in: Option<u32>,
}

/// What a handshake settled on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agreed {
    pub version: u32,
    pub capabilities: BTreeSet<String>,
    pub deprecations: Vec<Deprecation>,
}

impl Agreed {
    /// Whether both sides support this capability: the only way code should gate a feature.
    pub fn has(&self, capability: &str) -> bool {
        self.capabilities.contains(capability)
    }
}

/// Which side of a mismatch has to upgrade.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Upgrade {
    Us,
    Them,
}

/// Two sides that speak no version of a contract in common.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mismatch {
    pub contract: &'static str,
    pub ours: [u32; 2],
    /// What the other side speaks; `None` when it sent no offer (a build from before contracts).
    pub theirs: Option<[u32; 2]>,
    pub upgrade: Upgrade,
    /// The first release that speaks a version the side that's ahead accepts, when we know it.
    pub release: Option<&'static str>,
}

impl Contract {
    /// The versions this build accepts.
    pub fn range(&self) -> [u32; 2] {
        [self.oldest, self.version]
    }

    /// Capabilities this build supports at `version`.
    fn supported_at(&self, version: u32) -> impl Iterator<Item = &'static Capability> + use<> {
        self.capabilities.iter().filter(move |c| c.since <= version && c.removed.is_none_or(|r| version < r))
    }

    /// This build's offer: every capability it supports at any version it speaks, since the two sides may settle on
    /// an older version than its newest (one removed in the newest still counts at the one before).
    pub fn offer(&self) -> Offer {
        let capabilities = self
            .capabilities
            .iter()
            .filter(|c| c.since <= self.version && c.removed.is_none_or(|r| self.oldest < r))
            .map(|c| c.name.to_string())
            .collect();
        Offer { name: self.name.to_string(), versions: self.range(), capabilities }
    }

    fn mismatch(&self, theirs: Option<[u32; 2]>) -> Mismatch {
        let ours = self.range();
        let upgrade = match theirs {
            Some([_, their_newest]) if their_newest >= ours[0] => Upgrade::Us,
            _ => Upgrade::Them,
        };
        // When they're behind, any release that speaks our oldest version will do.
        let release = match upgrade {
            Upgrade::Them => self.released.iter().find(|(v, _)| *v >= ours[0]).map(|(_, r)| *r),
            Upgrade::Us => None,
        };
        Mismatch { contract: self.name, ours, theirs, upgrade, release }
    }

    fn settle(&self, version: u32, theirs: &[String]) -> Agreed {
        let capabilities: BTreeSet<String> = self
            .supported_at(version)
            .filter(|c| theirs.iter().any(|t| t == c.name))
            .map(|c| c.name.to_string())
            .collect();
        let deprecations = self
            .supported_at(version)
            .filter(|c| capabilities.contains(c.name) && c.deprecated.is_some_and(|d| d <= version))
            .map(|c| Deprecation { capability: c.name.to_string(), removed_in: c.removed })
            .collect();
        Agreed { version, capabilities, deprecations }
    }

    /// The answer to the other side's offer: the highest version both speak, and the capabilities both support at it.
    /// `None` for an offer that wasn't sent (an older build), which is refused like one that doesn't overlap.
    pub fn answer(&self, offer: Option<&Offer>) -> Result<(Answer, Agreed), Mismatch> {
        let Some(offer) = offer.filter(|o| o.name == self.name && o.versions[0] <= o.versions[1]) else {
            return Err(self.mismatch(None));
        };
        let [ours_low, ours_high] = self.range();
        let [theirs_low, theirs_high] = offer.versions;
        let version = ours_high.min(theirs_high);
        if version < ours_low.max(theirs_low) {
            return Err(self.mismatch(Some(offer.versions)));
        }
        let agreed = self.settle(version, &offer.capabilities);
        let answer = Answer {
            name: self.name.to_string(),
            version,
            capabilities: agreed.capabilities.iter().cloned().collect(),
            deprecations: agreed.deprecations.clone(),
        };
        Ok((answer, agreed))
    }

    /// Checks the other side's answer to this build's offer. An answer outside what this build offered is refused.
    pub fn accept(&self, answer: &Answer) -> Result<Agreed, Mismatch> {
        let [low, high] = self.range();
        if answer.name != self.name || answer.version < low || answer.version > high {
            return Err(self.mismatch(Some([answer.version, answer.version])));
        }
        let mut agreed = self.settle(answer.version, &answer.capabilities);
        // Their word on what's deprecated counts too: they may be the newer side.
        for d in &answer.deprecations {
            if agreed.has(&d.capability) && !agreed.deprecations.iter().any(|a| a.capability == d.capability) {
                agreed.deprecations.push(d.clone());
            }
        }
        Ok(agreed)
    }
}

/// The JSON Schemas of the messages each contract's handshake exchanges, by contract and message: what
/// `crates/fleetlayer-protocol/tests/contracts.rs` compares with the snapshot taken at the last release, to report a
/// break (docs/compatibility.md). A contract without schemas yet isn't listed.
pub fn schemas() -> BTreeMap<&'static str, BTreeMap<&'static str, Value>> {
    fn of<T: schemars::JsonSchema>() -> Value {
        serde_json::to_value(schemars::schema_for!(T)).unwrap_or_default()
    }
    BTreeMap::from([
        ("link", BTreeMap::from([("Hello", of::<crate::link::Hello>()), ("Welcome", of::<crate::link::Welcome>())])),
        (
            "plugin",
            BTreeMap::from([
                ("NodeMeta", of::<crate::ext::NodeMeta>()),
                ("PluginMeta", of::<crate::ext::PluginMeta>()),
            ]),
        ),
    ])
}

/// What one side remembers of what it agreed with another (docs/compatibility.md): the highest version, and the
/// pinned capabilities (protections) agreed, each with when it was first agreed. A side refuses that side when it later
/// agrees less, so nobody on the way can talk the two down to an older handshake or out of a protection, and says so.
///
/// Two things lower a pin instead of refusing. The other side's rollback: a version or protection is enforced only once
/// it has held for [`PIN_SETTLES`], so rolling back a build that brought one (a failed health check) still links. And
/// this side's own: a build is held only to what it speaks itself, so a node rolled back to an older build keeps linking.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pin {
    pub version: u32,
    /// When `version` was first agreed (Unix seconds).
    #[serde(default)]
    pub version_since: i64,
    /// The protections agreed, by name, each with when it was first agreed.
    #[serde(default)]
    pub pinned: BTreeMap<String, i64>,
    /// The protections in a pin written before `pinned` existed: read, never written.
    #[serde(default, skip_serializing)]
    capabilities: BTreeSet<String>,
}

/// How long a pinned version or protection must have held before it's enforced: a day.
pub const PIN_SETTLES: i64 = 24 * 3600;

impl Contract {
    /// Checks what was just agreed, at `now` (Unix seconds), against the pin from before (none the first time). `Ok`
    /// is the pin to keep from now on; `Err` says what's less, for a refusal (`them` names the other side).
    pub fn check_pin(&self, pin: Option<&Pin>, agreed: &Agreed, them: &str, now: i64) -> Result<Pin, String> {
        let known = |c: &str| self.capabilities.iter().any(|k| k.name == c && k.pinned);
        let settled = |since: i64| now.saturating_sub(since) >= PIN_SETTLES;
        let Some(pin) = pin else {
            return Ok(Pin {
                version: agreed.version,
                version_since: now,
                pinned: agreed.capabilities.iter().filter(|c| known(c)).map(|c| (c.clone(), now)).collect(),
                capabilities: BTreeSet::new(),
            });
        };
        let mut was = pin.pinned.clone();
        for c in &pin.capabilities {
            was.entry(c.clone()).or_insert(pin.version_since);
        }
        // Held only to what this build speaks: a node rolled back to an older build isn't refused for that.
        let floor = pin.version.min(self.version);
        if agreed.version < floor && settled(pin.version_since) {
            return Err(format!(
                "the {them} agreed {} {} before and now only {}: refused, as a downgrade",
                self.name, pin.version, agreed.version
            ));
        }
        let lost: Vec<&str> = was
            .iter()
            .filter(|(c, since)| known(c) && !agreed.has(c) && settled(**since))
            .map(|(c, _)| c.as_str())
            .collect();
        if !lost.is_empty() {
            return Err(format!(
                "the {them} agreed {} before and now doesn't: refused, as a downgrade",
                lost.join(", ")
            ));
        }
        // Higher: the pin follows, and the new version settles a day from now. The other side rolled back before the pin
        // settled: the pin follows it down, but the day still counts from when the version was first agreed, so rolling
        // back again and again never keeps a pin from settling (sc-10394). Otherwise it stays, for when this side is
        // upgraded again.
        let (version, version_since) = if agreed.version > pin.version {
            (agreed.version, now)
        } else if agreed.version < floor {
            (agreed.version, pin.version_since)
        } else {
            (pin.version, pin.version_since)
        };
        let mut pinned: BTreeMap<String, i64> =
            agreed.capabilities.iter().filter(|c| known(c)).map(|c| (c.clone(), *was.get(c).unwrap_or(&now))).collect();
        // A protection this build doesn't know is kept for a later build that does, never required now.
        pinned.extend(was.into_iter().filter(|(c, _)| !known(c)));
        Ok(Pin { version, version_since, pinned, capabilities: BTreeSet::new() })
    }
}

/// The header that carries a contract on an HTTP API (docs/compatibility.md): the client sends the versions it speaks
/// (`app-api=1-2`, or `app-api=1`), and the server answers every request with the version it used (`app-api=1`).
pub const HEADER: &str = "Fleetlayer-Contract";

impl Contract {
    /// Checks a request's [`HEADER`] against this build, and gives the value to answer with. A request without one (a
    /// client from before contracts) is taken as speaking version 1. `Err` is the refusal's status and JSON body: 426
    /// Upgrade Required, with [`Mismatch::data`], for versions with nothing in common; 400 for a header that doesn't
    /// parse. `us` and `them` name the two sides, as in [`Mismatch::message`].
    pub fn check_header(&self, header: Option<&str>, us: &str, them: &str) -> Result<String, (u16, Value)> {
        let versions = match header {
            None => [1, 1],
            Some(h) => self.parse_header(h).ok_or_else(|| {
                let message = format!("{HEADER} should be `{}=<oldest>-<newest>`, not `{h}`", self.name);
                (400, json!({"error": "bad_contract", "message": message}))
            })?,
        };
        let offer = Offer { name: self.name.to_string(), versions, capabilities: vec![] };
        match self.answer(Some(&offer)) {
            Ok((answer, _)) => Ok(format!("{}={}", self.name, answer.version)),
            Err(mut m) => {
                if header.is_none() {
                    m.theirs = None;
                }
                Err((
                    426,
                    json!({"error": "version_mismatch", "message": m.message(us, them), "data": m.data(us, them)}),
                ))
            }
        }
    }

    /// `<name>=<oldest>-<newest>` or `<name>=<version>`, for this contract; another contract's name doesn't parse.
    fn parse_header(&self, h: &str) -> Option<[u32; 2]> {
        let (name, range) = h.trim().split_once('=')?;
        if name.trim() != self.name {
            return None;
        }
        let (low, high) = range.split_once('-').unwrap_or((range, range));
        let (low, high) = (low.trim().parse().ok()?, high.trim().parse().ok()?);
        (low <= high).then_some([low, high])
    }
}

impl Mismatch {
    fn speaks(range: [u32; 2]) -> String {
        if range[0] == range[1] { format!("{}", range[0]) } else { format!("{}–{}", range[0], range[1]) }
    }

    /// The refusal in a sentence a person can act on. `us` and `them` name the two sides ("control plane", "node").
    pub fn message(&self, us: &str, them: &str) -> String {
        let ours = format!("This {us} speaks {} {}", self.contract, Self::speaks(self.ours));
        let theirs = match self.theirs {
            Some(t) => format!("the {them} speaks {}", Self::speaks(t)),
            None => format!("the {them} is from before versioned contracts"),
        };
        let to = match self.release {
            Some(r) => format!(" to Fleetlayer {r} or later"),
            None => String::new(),
        };
        let what = match self.upgrade {
            Upgrade::Them => format!("Upgrade the {them}{to}."),
            Upgrade::Us => format!("Upgrade this {us}."),
        };
        format!("{ours}; {theirs}. {what}")
    }

    /// The refusal as a JSON-RPC error ([`code::VERSION_MISMATCH`]), with the facts in `data` for a program to read:
    /// `upgrade` is the side that has to, by its name (`us` or `them` as the refusing side sees it, turned into names).
    pub fn rpc_error(&self, us: &str, them: &str) -> RpcError {
        let mut e = RpcError::new(code::VERSION_MISMATCH, self.message(us, them));
        e.data = Some(self.data(us, them));
        e
    }

    /// The facts of the refusal, as an RPC error's `data` or an HTTP refusal's body.
    pub fn data(&self, us: &str, them: &str) -> Value {
        json!({
            "contract": self.contract,
            "ours": self.ours,
            "theirs": self.theirs,
            "upgrade": match self.upgrade { Upgrade::Us => us, Upgrade::Them => them },
            "release": self.release,
        })
    }
}

impl std::fmt::Display for Mismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message("side", "other side"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pin_refuses_an_older_version_or_a_lost_protection_but_not_a_lost_feature() {
        let c = contract(1, 3);
        let agreed = |version: u32, caps: &[&str]| Agreed {
            version,
            capabilities: caps.iter().map(|c| c.to_string()).collect(),
            deprecations: vec![],
        };
        let t0 = 1_000_000;
        let later = t0 + PIN_SETTLES;
        let pin = c.check_pin(None, &agreed(3, &["mid", "new"]), "plane", t0).unwrap();
        assert_eq!(
            (pin.version, pin.pinned.keys().map(String::as_str).collect::<Vec<_>>()),
            (3, vec!["mid"]),
            "only protections are pinned"
        );
        assert!(c.check_pin(Some(&pin), &agreed(3, &["mid"]), "plane", later).is_ok(), "a feature may go");
        let e = c.check_pin(Some(&pin), &agreed(3, &["new"]), "plane", later).unwrap_err();
        assert!(e.contains("mid") && e.contains("downgrade"), "{e}");
        let e = c.check_pin(Some(&pin), &agreed(2, &["mid"]), "plane", later).unwrap_err();
        assert!(e.contains("test 3") && e.contains("only 2"), "{e}");
        // Within a day the other side may roll back, and the pin follows it down, its day counted from the first
        // agreement: a day after that, a further step down is refused however often it rolled back (sc-10394).
        let back = c.check_pin(Some(&pin), &agreed(2, &[]), "plane", t0 + 60).unwrap();
        assert_eq!((back.version, back.pinned.len(), back.version_since), (2, 0, t0));
        let again = c.check_pin(Some(&back), &agreed(1, &[]), "plane", t0 + 120).unwrap();
        assert_eq!((again.version, again.version_since), (1, t0));
        let up = c.check_pin(Some(&again), &agreed(2, &[]), "plane", t0 + 180).unwrap();
        assert_eq!((up.version, up.version_since), (2, t0 + 180), "a higher version settles from when it came");
        // A build that speaks only up to 2 is held to 2, and isn't asked for a protection it doesn't know.
        let older = contract(1, 2);
        let mut odd = pin.clone();
        odd.pinned.insert("from-the-future".into(), t0);
        let kept = older.check_pin(Some(&odd), &agreed(2, &["mid"]), "plane", later).unwrap();
        assert_eq!(kept.version, 3, "the pin stays for when this side is upgraded again");
        assert!(kept.pinned.contains_key("from-the-future"));
        // A pin written before the timestamps (an array of names) is read, as settled.
        let legacy: Pin = serde_json::from_str(r#"{"version": 3, "capabilities": ["mid"]}"#).unwrap();
        assert!(c.check_pin(Some(&legacy), &agreed(3, &[]), "plane", later).is_err());
    }

    #[test]
    fn an_http_request_names_its_versions_in_a_header_and_is_answered_with_the_one_used() {
        let c = contract(2, 3);
        assert_eq!(c.check_header(Some("test=1-3"), "control plane", "app"), Ok("test=3".into()));
        assert_eq!(c.check_header(Some(" test = 2 "), "control plane", "app"), Ok("test=2".into()));
        let (status, body) = c.check_header(Some("test=1"), "control plane", "app").unwrap_err();
        assert_eq!(status, 426);
        assert_eq!(body["data"]["upgrade"], "app");
        assert!(body["message"].as_str().unwrap().contains("Upgrade the app"), "{body}");
        let (status, body) = c.check_header(None, "control plane", "app").unwrap_err();
        assert_eq!(status, 426, "no header is version 1, which this build no longer speaks");
        assert!(body["message"].as_str().unwrap().contains("before versioned contracts"), "{body}");
        assert_eq!(
            c.check_header(Some("test=9"), "control plane", "app").unwrap_err().1["data"]["upgrade"],
            "control plane"
        );
        for bad in ["other=2", "test=3-2", "test", "test=x"] {
            assert_eq!(c.check_header(Some(bad), "control plane", "app").unwrap_err().0, 400, "{bad}");
        }
        assert_eq!(contract(1, 1).check_header(None, "control plane", "app"), Ok("test=1".into()));
    }

    const CAPS: &[Capability] = &[
        Capability { name: "old", since: 1, deprecated: Some(3), removed: Some(4), pinned: false },
        Capability { name: "mid", since: 2, deprecated: None, removed: None, pinned: true },
        Capability { name: "new", since: 3, deprecated: None, removed: None, pinned: false },
    ];

    fn contract(oldest: u32, version: u32) -> Contract {
        Contract {
            name: "test",
            summary: "",
            stability: Stability::Alpha,
            version,
            oldest,
            released: &[(1, "0.1.0"), (2, "0.2.0"), (3, "0.3.0"), (4, "0.4.0"), (5, "0.5.0")],
            capabilities: CAPS,
        }
    }

    fn ranges() -> impl Iterator<Item = (u32, u32)> {
        (1..=5).flat_map(|low| (low..=5).map(move |high| (low, high)))
    }

    /// Every pair of ranges up to 5: both directions agree, the version is the highest in common, a refusal happens
    /// exactly when the ranges don't overlap, and it names the side whose newest is too old.
    #[test]
    fn every_pair_of_ranges_settles_the_same_way_from_both_sides() {
        for (al, ah) in ranges() {
            for (bl, bh) in ranges() {
                let (a, b) = (contract(al, ah), contract(bl, bh));
                let overlap = al.max(bl) <= ah.min(bh);
                match (b.answer(Some(&a.offer())), a.answer(Some(&b.offer()))) {
                    (Ok((answer, b_agreed)), Ok((_, a_agreed_direct))) => {
                        assert!(overlap, "{al}-{ah} with {bl}-{bh}");
                        assert_eq!(answer.version, ah.min(bh));
                        let a_agreed = a.accept(&answer).expect("the starter accepts the answer");
                        assert_eq!(a_agreed.version, b_agreed.version);
                        assert_eq!(a_agreed.capabilities, b_agreed.capabilities);
                        assert_eq!(a_agreed.capabilities, a_agreed_direct.capabilities, "symmetric");
                        for c in &a_agreed.capabilities {
                            let cap = CAPS.iter().find(|x| x.name == c).unwrap();
                            assert!(cap.since <= answer.version && cap.removed.is_none_or(|r| answer.version < r));
                        }
                    }
                    (Err(from_b), Err(from_a)) => {
                        assert!(!overlap, "{al}-{ah} with {bl}-{bh}");
                        // The side with the older newest version upgrades, whichever side refuses.
                        let a_behind = ah < bh;
                        assert_eq!(from_b.upgrade, if a_behind { Upgrade::Them } else { Upgrade::Us });
                        assert_eq!(from_a.upgrade, if a_behind { Upgrade::Us } else { Upgrade::Them });
                    }
                    (x, y) => panic!("{al}-{ah} with {bl}-{bh}: one side refused and the other didn't: {x:?} {y:?}"),
                }
            }
        }
    }

    #[test]
    fn an_answer_outside_the_offer_is_refused() {
        let c = contract(2, 3);
        for version in [1, 4] {
            let answer = Answer { name: "test".into(), version, capabilities: vec![], deprecations: vec![] };
            assert!(c.accept(&answer).is_err(), "{version}");
        }
        let other = Answer { name: "other".into(), version: 3, capabilities: vec![], deprecations: vec![] };
        assert!(c.accept(&other).is_err());
    }

    #[test]
    fn a_missing_offer_is_an_older_build_that_must_upgrade() {
        let m = contract(3, 3).answer(None).unwrap_err();
        assert_eq!(m.upgrade, Upgrade::Them);
        assert_eq!(m.release, Some("0.3.0"));
        assert_eq!(
            m.message("control plane", "node"),
            "This control plane speaks test 3; the node is from before versioned contracts. Upgrade the node to \
             Fleetlayer 0.3.0 or later."
        );
    }

    #[test]
    fn the_refusal_says_who_upgrades_and_to_what() {
        let plane = contract(3, 4);
        let node = contract(1, 2);
        let m = plane.answer(Some(&node.offer())).unwrap_err();
        assert_eq!(
            m.message("control plane", "node"),
            "This control plane speaks test 3–4; the node speaks 1–2. Upgrade the node to Fleetlayer 0.3.0 or later."
        );
        let e = m.rpc_error("control plane", "node");
        assert_eq!(e.code, code::VERSION_MISMATCH);
        let data = e.data.unwrap();
        assert_eq!(data["upgrade"], "node");
        assert_eq!(data["ours"], json!([3, 4]));
        assert_eq!(data["theirs"], json!([1, 2]));
        // The other way round, the older side can only say it's behind.
        let m = node.answer(Some(&plane.offer())).unwrap_err();
        assert_eq!(
            m.message("node", "control plane"),
            "This node speaks test 1–2; the control plane speaks 3–4. Upgrade this node."
        );
    }

    #[test]
    fn capabilities_are_what_both_support_and_unknown_ones_are_ignored() {
        let c = contract(1, 3);
        let offer = Offer {
            name: "test".into(),
            versions: [1, 9],
            capabilities: vec!["mid".into(), "zzz".into(), "old".into()],
        };
        let (answer, agreed) = c.answer(Some(&offer)).unwrap();
        assert_eq!(answer.version, 3);
        assert!(agreed.has("mid") && agreed.has("old") && !agreed.has("zzz") && !agreed.has("new"));
        assert_eq!(answer.deprecations, vec![Deprecation { capability: "old".into(), removed_in: Some(4) }]);
    }

    #[test]
    fn the_wire_shapes() {
        let offer: Offer = serde_json::from_value(json!({"name": "link", "versions": [1, 2], "later": true})).unwrap();
        assert_eq!(offer.capabilities, Vec::<String>::new());
        let answer = Answer { name: "link".into(), version: 2, capabilities: vec!["a".into()], deprecations: vec![] };
        assert_eq!(
            serde_json::to_value(&answer).unwrap(),
            json!({"name": "link", "version": 2, "capabilities": ["a"]})
        );
    }

    #[test]
    fn the_registry_as_json_lists_every_contract() {
        let v = registry_json();
        let list = v["contracts"].as_array().unwrap();
        assert_eq!(list.len(), CONTRACTS.len());
        let link = list.iter().find(|c| c["name"] == "link").unwrap();
        assert_eq!(link["stability"], "alpha");
        assert!(link["capabilities"].as_array().unwrap().iter().any(|c| c["name"] == "sealed-names"));
    }

    #[test]
    fn the_registry_matches_the_constants_it_describes() {
        assert_eq!(get("link").version, crate::PROTOCOL);
        assert_eq!(get("plugin").version, crate::PROTOCOL);
        for c in CONTRACTS {
            assert!(c.oldest <= c.version, "{}", c.name);
        }
    }
}
