//! Promoting a guest from the person's approver device (sc-9359), the second route beside `fleetlayer-plane-signer
//! promote`.
//!
//! The control plane asks for a challenge (`promote_challenge`): the signer answers with a one-time challenge and the
//! text the person is to approve, built only from its own records (the guest's plane, the name it asked for and the
//! door it came through, both bound in its join's transcript, how long ago it joined, and a read-back code its
//! operator sees too). The control plane files a device-only approval request whose detail is exactly that text. Once
//! the person approves it on their device, the control plane hands the approval over (`promote_approved`), and the
//! signer checks, by itself:
//!
//! - the challenge is open, issued for this plane, and not past its ten minutes on this signer's clock;
//! - the request is `promote` of `plane-signer:promote/<plane>#<challenge>`, its detail is the stored text byte for
//!   byte, and it holds nothing back (`holdMs` 0);
//! - its key is one pinned in this node's own node.yaml (`promote_approvers.keys`), by key ID and fingerprint;
//! - the configured issuer still pins that key, for the configured tenant, with that fingerprint: it can only refuse
//!   (any answer but a 200 with that key), never add a key;
//! - the device's P-256 signature checks out over the decision bytes (v2) for this tenant and issuer.
//!
//! Then the guest is promoted through the same function as the command, under the state lock, where it's checked
//! again to be a guest, under the cap, and at least [`MIN_AGE_SECS`] old. A control plane taken over can withhold or
//! delay requests, never promote without the person's device; a sign-in service taken over can refuse, never admit.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use fleetlayer_plane as plane;
use fleetlayer_protocol::rpc::RpcError;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{MAX_COLLABORATORS, PeerState, allow, load_peers, lock, log, plane_id_ok};

/// How long a challenge waits for its approval, on this signer's clock.
pub const CHALLENGE_SECS: i64 = 600;
/// Challenges open at once.
const OPEN_MOST: usize = 3;
/// Challenges issued an hour.
const CHALLENGES_PER_HOUR: usize = 20;
/// Guests promoted from a device in a day (the command has no limit).
const PROMOTIONS_PER_DAY: usize = 3;
/// A guest younger than this isn't promoted from a device: its join is too fresh to have been looked at.
pub const MIN_AGE_SECS: i64 = 30 * 60;
/// The most of the issuer's answer that's read.
const ANSWER_MAX: usize = 64 * 1024;
/// How long the issuer gets, connecting included.
const FETCH_SECS: u64 = 5;

/// `promote_approvers` in the plugin's config: who may promote from a device. Absent: only the command promotes.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Approvers {
    /// The sign-in service that pins approver keys: `https://`, or `http://` to this machine.
    pub issuer: String,
    /// The fleet's tenant ID, as the sign-in service names it.
    pub tenant: String,
    /// A CA certificate (PEM) the issuer's certificate must chain to, in place of the system's: for a private issuer.
    #[serde(default)]
    pub ca_file: Option<PathBuf>,
    /// The device keys that may promote, each with the fingerprint its person compared on the device.
    #[serde(default)]
    pub keys: Vec<PinnedKey>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedKey {
    pub id: String,
    pub sign_fingerprint: String,
}

/// An approval key's fingerprint as people write it: lower case, no spaces.
fn squash(f: &str) -> String {
    f.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase()
}

impl Approvers {
    /// Checked when the plugin starts, so a mistake shows at once.
    pub fn check(&self) -> Result<(), String> {
        if !address_ok(&self.issuer) {
            return Err(format!(
                "promote_approvers.issuer {:?} isn't https:// (or http:// to this machine)",
                self.issuer
            ));
        }
        if self.tenant.is_empty() {
            return Err("promote_approvers.tenant is empty".into());
        }
        for k in &self.keys {
            if !key_id_ok(&k.id) {
                return Err(format!("promote_approvers.keys: {:?} isn't an approver key's ID", k.id));
            }
            if squash(&k.sign_fingerprint).len() != 32
                || !squash(&k.sign_fingerprint).chars().all(|c| c.is_ascii_hexdigit())
            {
                return Err(format!("promote_approvers.keys: {}'s sign_fingerprint isn't 32 hex digits", k.id));
            }
        }
        Ok(())
    }

    fn pinned(&self, id: &str) -> Option<&PinnedKey> {
        self.keys.iter().find(|k| k.id == id)
    }
}

fn key_id_ok(k: &str) -> bool {
    !k.is_empty() && k.len() <= 128 && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Only https, or http to this machine (tests, a sign-in service beside it), on the parsed URL: no user info, a host.
pub fn address_ok(a: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(a) else { return false };
    if !u.username().is_empty() || u.password().is_some() || u.host_str().is_none() {
        return false;
    }
    match u.scheme() {
        "https" => true,
        "http" => u.host_str().is_some_and(|h| {
            h == "localhost" || h.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
        }),
        _ => false,
    }
}

/// An open challenge: the plane it's for, the text it showed, and when it ends.
#[derive(Debug, Clone)]
pub struct Challenge {
    plane: String,
    text: String,
    until: i64,
}

#[derive(Debug, Default)]
pub struct Challenges {
    open: HashMap<String, Challenge>,
}

impl Challenges {
    fn sweep(&mut self, at: i64) {
        self.open.retain(|_, c| c.until > at);
    }
}

/// The target a promote request names.
pub fn target(plane: &str, challenge: &str) -> String {
    format!("plane-signer:promote/{plane}#{challenge}")
}

fn ago(secs: i64) -> String {
    match secs {
        s if s < 3600 => format!("{} minutes ago", s / 60),
        s if s < 2 * 3600 => "an hour ago".into(),
        s => format!("{} hours ago", s / 3600),
    }
}

/// What the person approves: built from this signer's own records only.
fn text(us: &str, peer: &str, e: &super::PeerEntry, held: usize, at: i64) -> anyhow::Result<String> {
    let t = super::transcript_of(&e.transcript)?;
    let name = match e.name.as_deref() {
        Some(n) if !n.is_empty() => format!("\"{n}\""),
        _ => "no name given".into(),
    };
    let door = match e.door.as_deref().and_then(|d| d.rsplit_once('#')) {
        Some((_, d)) => format!("the door {d}"),
        None => "a door".into(),
    };
    Ok(format!(
        "Promote guest control plane {peer} ({name}, joined through {door} {}) to collaborator on control plane {us}.\n\
         Read-back code: {}. Its operator sees the same words on their side: ask them to read them out.\n\
         A collaborator never expires, links under the collaborators' limits and reaches the agents opened to \
         collaborators. At most {MAX_COLLABORATORS} at once; {held} now.",
        ago(at - e.joined_at),
        plane::guest::code(us, peer, &t),
    ))
}

fn random_hex() -> Result<String, RpcError> {
    let mut b = [0u8; 16];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b)
        .map_err(|_| RpcError::internal("no randomness"))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

fn not_set_up(peer: &str) -> RpcError {
    RpcError::refused(format!(
        "promoting from a device isn't set up on this control plane's signer: run `fleetlayer-plane-signer promote \
         {peer}` as the signer's user"
    ))
}

/// Why a guest can't be promoted from a device now, if it can't: on the list as a guest, old enough, under the cap.
fn promotable(dir: &Path, peer: &str, at: i64) -> Result<(super::PeerEntry, usize), String> {
    let peers = load_peers(dir, at).map_err(|e| e.to_string())?;
    let held = peers.peers.values().filter(|e| e.state == PeerState::Collaborator).count();
    let e = peers.peers.get(peer).ok_or_else(|| format!("{peer} isn't on this signer's list"))?;
    if e.state != PeerState::Guest {
        return Err(format!("{peer} isn't a guest here ({:?})", e.state));
    }
    if at - e.joined_at < MIN_AGE_SECS {
        return Err(format!(
            "{peer} joined {} : a guest is promoted from a device only once it's been here {} minutes. The signer's \
             command doesn't wait",
            ago(at - e.joined_at),
            MIN_AGE_SECS / 60
        ));
    }
    if held >= MAX_COLLABORATORS {
        return Err(format!("{MAX_COLLABORATORS} collaborators is the most at once: demote one first"));
    }
    Ok((e.clone(), held))
}

/// `promote_challenge {peer}`: a challenge and the text to approve.
pub fn challenge(
    dir: &Path,
    us: &str,
    approvers: Option<&Approvers>,
    challenges: &mut Challenges,
    peer: &str,
    at: i64,
) -> Result<Value, RpcError> {
    let refused = |why: String| {
        log(dir, json!({"event": "refused", "kind": "promote_challenge", "peer": peer, "why": why}));
        RpcError::refused(why)
    };
    if !plane_id_ok(peer) {
        return Err(RpcError::invalid_params("the peer isn't a control plane ID"));
    }
    if approvers.is_none_or(|a| a.keys.is_empty()) {
        return Err(not_set_up(peer));
    }
    let (e, held) = promotable(dir, peer, at).map_err(refused)?;
    challenges.sweep(at);
    if challenges.open.len() >= OPEN_MOST {
        return Err(refused(format!("{OPEN_MOST} promotions are waiting for their person already")));
    }
    if !allow(dir, &[("promote_challenge", CHALLENGES_PER_HOUR)], at).map_err(|e| RpcError::internal(e.to_string()))? {
        return Err(RpcError::new(
            fleetlayer_protocol::rpc::code::BUSY,
            format!("{CHALLENGES_PER_HOUR} promotions asked for in an hour"),
        ));
    }
    let text = text(us, peer, &e, held, at).map_err(|e| refused(e.to_string()))?;
    let id = random_hex()?;
    let until = at + CHALLENGE_SECS;
    challenges.open.insert(id.clone(), Challenge { plane: peer.to_string(), text: text.clone(), until });
    log(dir, json!({"event": "challenge", "kind": "promote", "peer": peer}));
    Ok(json!({"challenge": id, "target": target(peer, &id), "text": text, "expires": until}))
}

/// The approval record the control plane hands over, as its approvals keep it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Approval {
    pub id: String,
    pub status: String,
    pub from: String,
    pub verb: String,
    pub to: String,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub hold_ms: i64,
    pub created_at: i64,
    #[serde(default)]
    pub decision_key: Option<String>,
    #[serde(default)]
    pub decision_sig: Option<String>,
}

/// What the approval's checks leave the promotion with: who approved it.
fn check(a: &Approvers, c: &Challenge, challenge: &str, ap: &Approval, pin: &IssuerPin) -> Result<String, String> {
    use base64::Engine;
    if ap.status != "approved" {
        return Err(format!("approval {} isn't approved ({})", ap.id, ap.status));
    }
    if ap.verb != "promote" || ap.to != target(&c.plane, challenge) {
        return Err(format!("approval {} is for something else ({} {})", ap.id, ap.verb, ap.to));
    }
    if ap.detail.as_deref() != Some(c.text.as_str()) {
        return Err(format!("approval {}'s text isn't the text this signer gave for the challenge", ap.id));
    }
    if ap.hold_ms != 0 {
        return Err(format!(
            "approval {} holds something back (holdMs {}): a promotion holds nothing",
            ap.id, ap.hold_ms
        ));
    }
    let key = ap.decision_key.as_deref().unwrap_or_default();
    let pinned = a.pinned(key).ok_or_else(|| {
        format!("approval {} wasn't signed by a device key pinned in this signer's node.yaml (key {key:?})", ap.id)
    })?;
    let b64 = |x: &str| base64::engine::general_purpose::STANDARD.decode(x).ok();
    let sign_key = b64(&pin.sign_key).ok_or("the issuer's key isn't base64")?;
    if pin.key != key || pin.tenant != a.tenant {
        return Err(format!("the issuer's answer for key {key} is for another key or tenant"));
    }
    if squash(&fleetlayer_secrets::workload::approver_fingerprint(&sign_key)) != squash(&pinned.sign_fingerprint) {
        return Err(format!("the issuer's key {key} doesn't have the fingerprint pinned here: refused"));
    }
    let msg = fleetlayer_secrets::workload::decision_bytes_v2(
        &a.tenant,
        Some(&a.issuer),
        &ap.id,
        true,
        &ap.from,
        &ap.verb,
        &ap.to,
        ap.detail.as_deref(),
        0,
        ap.created_at,
    )
    .ok_or_else(|| format!("approval {} can't be checked", ap.id))?;
    let sig = b64(ap.decision_sig.as_deref().unwrap_or_default()).ok_or("the device's signature isn't base64")?;
    if !fleetlayer_secrets::own_file::verify_p256(&sign_key, &msg, &sig) {
        return Err(format!("approval {}'s signature doesn't check out against device key {key}", ap.id));
    }
    Ok(format!("{} (device key {key}, approval {})", pin.person, ap.id))
}

/// An approver key as the issuer pins it.
#[derive(Debug)]
pub struct IssuerPin {
    key: String,
    tenant: String,
    person: String,
    sign_key: String,
}

fn client(a: &Approvers) -> Result<reqwest::Client, String> {
    let mut b = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(FETCH_SECS))
        .redirect(reqwest::redirect::Policy::none());
    if let Some(ca) = &a.ca_file {
        let pem = std::fs::read(ca).map_err(|e| format!("{}: {e}", ca.display()))?;
        let cert = reqwest::Certificate::from_pem(&pem).map_err(|e| format!("{}: {e}", ca.display()))?;
        b = b.tls_certs_only([cert]);
    }
    b.build().map_err(|e| e.to_string())
}

/// The issuer's pin for `key`. Anything but a 200 with a whole answer refuses.
pub async fn fetch(a: &Approvers, key: &str) -> Result<IssuerPin, String> {
    if !key_id_ok(key) {
        return Err("the approver key's ID isn't one".into());
    }
    let http = client(a)?;
    let mut r = http
        .get(format!("{}/workload/approver_keys/{key}", a.issuer.trim_end_matches('/')))
        .send()
        .await
        .map_err(|e| format!("the sign-in service ({}) can't be reached: {e}", a.issuer))?;
    if r.status() != reqwest::StatusCode::OK {
        return Err(format!("the sign-in service answered {} for key {key}: refused", r.status()));
    }
    let mut body = vec![];
    while let Some(chunk) = r.chunk().await.map_err(|e| format!("the sign-in service's answer: {e}"))? {
        body.extend_from_slice(&chunk);
        if body.len() > ANSWER_MAX {
            return Err("the sign-in service's answer is too long".into());
        }
    }
    let v: Value = serde_json::from_slice(&body).map_err(|e| format!("the sign-in service's answer: {e}"))?;
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    if s("key").is_empty() || s("tenant").is_empty() || s("person").is_empty() || s("signKey").is_empty() {
        return Err("the sign-in service's answer isn't a pinned approver key".into());
    }
    Ok(IssuerPin { key: s("key"), tenant: s("tenant"), person: s("person"), sign_key: s("signKey") })
}

/// `promote_approved {peer, challenge, approval}`: check the approval, then promote.
pub async fn approved(
    dir: &Path,
    approvers: Option<&Approvers>,
    challenges: &tokio::sync::Mutex<Challenges>,
    peer: &str,
    challenge: &str,
    ap: Approval,
    at: i64,
) -> Result<Value, RpcError> {
    let refused = |why: String| {
        log(dir, json!({"event": "refused", "kind": "promote", "peer": peer, "approval": ap.id, "why": why}));
        RpcError::refused(why)
    };
    let Some(a) = approvers.filter(|a| !a.keys.is_empty()) else { return Err(not_set_up(peer)) };
    // The challenge as it stands, kept until the promotion is done: an issuer that can't be reached leaves it for a
    // second try within its ten minutes.
    let c = {
        let mut open = challenges.lock().await;
        open.sweep(at);
        open.open.get(challenge).cloned()
    };
    let Some(c) = c.filter(|c| c.plane == peer) else {
        return Err(refused(format!(
            "no open challenge {challenge} for {peer} on this signer (it lasts {} minutes, and a restart ends it): \
             ask again",
            CHALLENGE_SECS / 60
        )));
    };
    // Fetched and checked before the state lock (F5), so a slow issuer holds nothing up.
    let key = ap.decision_key.clone().unwrap_or_default();
    if a.pinned(&key).is_none() {
        return Err(refused(format!(
            "approval {} wasn't signed by a device key pinned in this signer's node.yaml (key {key:?})",
            ap.id
        )));
    }
    let pin = fetch(a, &key).await.map_err(refused)?;
    let by = check(a, &c, challenge, &ap, &pin).map_err(refused)?;
    // The challenge is spent before anything changes: one approval, one promotion.
    if challenges.lock().await.open.remove(challenge).is_none() {
        return Err(refused(format!("challenge {challenge} was used already")));
    }
    {
        let _lock = lock(dir).map_err(|e| RpcError::internal(e.to_string()))?;
        promotable(dir, peer, at).map_err(refused)?;
    }
    if !allow(dir, &[("day:promote_device", PROMOTIONS_PER_DAY)], at).map_err(|e| RpcError::internal(e.to_string()))? {
        return Err(refused(format!(
            "{PROMOTIONS_PER_DAY} guests promoted from a device in a day: run `fleetlayer-plane-signer promote {peer}` \
             as the signer's user"
        )));
    }
    super::promote(dir, peer, at, Some(&by)).map_err(|e| refused(e.to_string()))?;
    Ok(json!({"promoted": peer, "by": by}))
}

/// What `approvers add` prints: who the key is, its fingerprint to compare on the device, and the entry to add.
pub fn add_text(pin: &IssuerPin, issuer: &str) -> anyhow::Result<String> {
    use base64::Engine;
    let key = base64::engine::general_purpose::STANDARD
        .decode(&pin.sign_key)
        .map_err(|_| anyhow::anyhow!("the sign-in service's key isn't base64"))?;
    let fp = fleetlayer_secrets::workload::approver_fingerprint(&key);
    Ok(format!(
        "Approver key {key_id}: {person}'s device, tenant {tenant}, pinned at {issuer}.\n\
         Its fingerprint: {fp}\n\n\
         Compare it with the fingerprint the device shows for itself. Only if they match, add this to the plane-signer \
         plugin's config in this node's node.yaml, then restart the node:\n\n\
         \x20   promote_approvers:\n\
         \x20     issuer: {issuer}\n\
         \x20     tenant: {tenant}\n\
         \x20     keys:\n\
         \x20       - id: {key_id}\n\
         \x20         sign_fingerprint: \"{fp}\"\n\n\
         (With promote_approvers there already, add only the entry under keys.)",
        key_id = pin.key,
        person = pin.person,
        tenant = pin.tenant,
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use base64::Engine;
    use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};

    use super::super::{PeerEntry, b64, init, load, record};
    use super::*;

    const TENANT: &str = "t_acme";

    fn std64(b: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(b)
    }

    fn device() -> EcdsaKeyPair {
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng).unwrap()
    }

    fn fingerprint(k: &EcdsaKeyPair) -> String {
        fleetlayer_secrets::workload::approver_fingerprint(k.public_key().as_ref())
    }

    /// A stand-in sign-in service pinning each key ID to `(tenant, signKey)`; anything else is a 404.
    async fn issuer(pins: Vec<(&str, &str, String)>) -> String {
        let pins: Arc<HashMap<String, (String, String)>> =
            Arc::new(pins.into_iter().map(|(k, t, s)| (k.to_string(), (t.to_string(), s))).collect());
        let app = axum::Router::new().route(
            "/workload/approver_keys/{key}",
            axum::routing::get(move |axum::extract::Path(key): axum::extract::Path<String>| {
                let pins = pins.clone();
                async move {
                    let (tenant, sign) = pins.get(&key).cloned().ok_or(axum::http::StatusCode::NOT_FOUND)?;
                    Ok::<_, axum::http::StatusCode>(axum::Json(
                        json!({"key": key, "tenant": tenant, "person": "p_nathan", "signKey": sign, "readKey": "cmVhZA"}),
                    ))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        url
    }

    fn approvers(issuer: &str, keys: &[(&str, &str)]) -> Approvers {
        Approvers {
            issuer: issuer.into(),
            tenant: TENANT.into(),
            ca_file: None,
            keys: keys.iter().map(|(id, f)| PinnedKey { id: (*id).into(), sign_fingerprint: (*f).into() }).collect(),
        }
    }

    fn fake_id(c: char) -> String {
        format!("fp_{}", c.to_string().repeat(26))
    }

    struct Setup {
        _d: tempfile::TempDir,
        dir: PathBuf,
        us: String,
        at: i64,
    }

    /// A signer with a guest `fp_aaa…` that joined an hour ago through the door cigen, asking to be called amber.
    fn setup() -> Setup {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("signer");
        init(&dir, &d.path().join("r.json")).unwrap();
        let us = load(&dir).unwrap().id;
        let at = super::super::now();
        let about = ("wss://fleet.example.com/v1/peer/guest#cigen".to_string(), "amber".to_string());
        guest(&dir, &us, &fake_id('a'), 1, Some(about), at - 3600);
        Setup { _d: d, dir, us, at }
    }

    fn guest(dir: &Path, us: &str, id: &str, n: u8, about: Option<(String, String)>, at: i64) {
        record(dir, us, id, plane::join::Role::Inviter, &[n; 32], PeerState::Guest, about, at).unwrap();
    }

    fn entry(dir: &Path, id: &str, at: i64) -> PeerEntry {
        load_peers(dir, at).unwrap().peers[id].clone()
    }

    /// The approval the control plane would hand over for `answer`'s challenge, signed by `dev` as key `key`.
    fn approval(answer: &Value, issuer: &str, dev: &EcdsaKeyPair, key: &str, tenant: &str) -> Approval {
        let (to, detail) = (answer["target"].as_str().unwrap(), answer["text"].as_str().unwrap());
        let created = 1_800_000_000_000;
        let msg = fleetlayer_secrets::workload::decision_bytes_v2(
            tenant,
            Some(issuer),
            "ap_1",
            true,
            "fleetlayer-control@vm",
            "promote",
            to,
            Some(detail),
            0,
            created,
        )
        .unwrap();
        let sig = dev.sign(&ring::rand::SystemRandom::new(), &msg).unwrap();
        Approval {
            id: "ap_1".into(),
            status: "approved".into(),
            from: "fleetlayer-control@vm".into(),
            verb: "promote".into(),
            to: to.into(),
            detail: Some(detail.into()),
            hold_ms: 0,
            created_at: created,
            decision_key: Some(key.into()),
            decision_sig: Some(std64(sig.as_ref())),
        }
    }

    /// The whole route: a challenge whose text comes from the signer's own records, an approval from a pinned device,
    /// and the guest a collaborator, marked as promoted from that device; the challenge works once.
    #[tokio::test]
    async fn a_pinned_devices_approval_promotes_a_guest() {
        let s = setup();
        let dev = device();
        let iss = issuer(vec![("apk_1", TENANT, std64(dev.public_key().as_ref()))]).await;
        let a = approvers(&iss, &[("apk_1", &fingerprint(&dev))]);
        let guest = fake_id('a');
        let mut ch = Challenges::default();
        let answer = challenge(&s.dir, &s.us, Some(&a), &mut ch, &guest, s.at).unwrap();
        let text = answer["text"].as_str().unwrap();
        let code = plane::guest::code(&s.us, &guest, &[1; 32]);
        for part in [guest.as_str(), "\"amber\"", "the door cigen", "an hour ago", &code, &s.us, "0 now"] {
            assert!(text.contains(part), "{part:?} in {text}");
        }
        assert!(!text.contains("fleet.example.com"), "the door's name, not the control plane's address");
        let ch = tokio::sync::Mutex::new(ch);
        let c = answer["challenge"].as_str().unwrap();
        let ap = approval(&answer, &iss, &dev, "apk_1", TENANT);
        let done = approved(&s.dir, Some(&a), &ch, &guest, c, ap, s.at).await.unwrap();
        assert!(done["by"].as_str().unwrap().contains("p_nathan (device key apk_1, approval ap_1)"));
        let e = entry(&s.dir, &guest, s.at);
        assert_eq!(e.state, PeerState::Collaborator);
        assert!(e.promoted_by.as_deref().unwrap().contains("apk_1"));
        // Once: the challenge is spent.
        let again = approval(&answer, &iss, &dev, "apk_1", TENANT);
        let err = approved(&s.dir, Some(&a), &ch, &guest, c, again, s.at).await.unwrap_err();
        assert!(err.message.contains("no open challenge"), "{err:?}");
        // Demoted, it's no longer marked.
        super::super::demote(&s.dir, &guest, "test", s.at).unwrap();
        assert!(entry(&s.dir, &guest, s.at).promoted_by.is_none());
    }

    /// Without promote_approvers, or with no keys in it, there's no challenge and no promotion: the command is named.
    #[tokio::test]
    async fn not_set_up_names_the_command() {
        let s = setup();
        let guest = fake_id('a');
        let mut ch = Challenges::default();
        let e = challenge(&s.dir, &s.us, None, &mut ch, &guest, s.at).unwrap_err();
        assert!(e.message.contains("fleetlayer-plane-signer promote"), "{e:?}");
        let empty = approvers("https://signin.example.com", &[]);
        assert!(challenge(&s.dir, &s.us, Some(&empty), &mut ch, &guest, s.at).is_err());
        let ch = tokio::sync::Mutex::new(ch);
        let ap = Approval {
            id: "ap_1".into(),
            status: "approved".into(),
            from: "x".into(),
            verb: "promote".into(),
            to: target(&guest, "00"),
            detail: None,
            hold_ms: 0,
            created_at: 0,
            decision_key: None,
            decision_sig: None,
        };
        assert!(approved(&s.dir, None, &ch, &guest, "00", ap, s.at).await.is_err());
        assert_eq!(entry(&s.dir, &guest, s.at).state, PeerState::Guest);
    }

    /// Every check refuses on its own, and none of them promotes or spends the challenge.
    #[tokio::test]
    async fn each_check_refuses_alone() {
        let s = setup();
        let dev = device();
        let other_dev = device();
        let iss = issuer(vec![
            ("apk_1", TENANT, std64(dev.public_key().as_ref())),
            ("apk_t", "t_other", std64(dev.public_key().as_ref())),
            // The issuer swapped apk_s's key for one of its own.
            ("apk_s", TENANT, std64(other_dev.public_key().as_ref())),
        ])
        .await;
        let fp = fingerprint(&dev);
        let a = approvers(&iss, &[("apk_1", &fp), ("apk_t", &fp), ("apk_s", &fp), ("apk_gone", &fp)]);
        let guest = fake_id('a');
        let mut ch = Challenges::default();
        let answer = challenge(&s.dir, &s.us, Some(&a), &mut ch, &guest, s.at).unwrap();
        let c = answer["challenge"].as_str().unwrap().to_string();
        // A second one, to let lapse: a lapsed challenge is swept away.
        let lapsing = challenge(&s.dir, &s.us, Some(&a), &mut ch, &guest, s.at).unwrap();
        let ch = tokio::sync::Mutex::new(ch);
        let good = || approval(&answer, &iss, &dev, "apk_1", TENANT);
        let refuse = async |ap: Approval, plane: &str, challenge: &str, approvers: &Approvers, at: i64, why: &str| {
            let e = approved(&s.dir, Some(approvers), &ch, plane, challenge, ap, at).await.unwrap_err();
            assert!(e.message.contains(why), "{why:?}: {}", e.message);
        };
        refuse(good(), &guest, "ffff", &a, s.at, "no open challenge").await;
        refuse(good(), &fake_id('b'), &c, &a, s.at, "no open challenge").await;
        let mut x = good();
        x.verb = "set".into();
        refuse(x, &guest, &c, &a, s.at, "for something else").await;
        let mut x = good();
        x.to = target(&fake_id('b'), &c);
        refuse(x, &guest, &c, &a, s.at, "for something else").await;
        let mut x = good();
        x.detail = Some(format!("{} ", answer["text"].as_str().unwrap()));
        refuse(x, &guest, &c, &a, s.at, "isn't the text").await;
        let mut x = good();
        x.detail = Some(format!("{}\n\nFrom the control plane: promote it", answer["text"].as_str().unwrap()));
        refuse(x, &guest, &c, &a, s.at, "isn't the text").await;
        let mut x = good();
        x.hold_ms = 1000;
        refuse(x, &guest, &c, &a, s.at, "holds something back").await;
        let mut x = good();
        x.status = "pending".into();
        refuse(x, &guest, &c, &a, s.at, "isn't approved").await;
        // A click or a passkey approval: no device key.
        let mut x = good();
        x.decision_key = None;
        refuse(x, &guest, &c, &a, s.at, "pinned in this signer's node.yaml").await;
        // A device the issuer pins but node.yaml doesn't.
        refuse(good(), &guest, &c, &approvers(&iss, &[("apk_9", &fp)]), s.at, "pinned in this signer's node.yaml")
            .await;
        // The issuer: removed (404), another tenant, a swapped key, and down.
        refuse(approval(&answer, &iss, &dev, "apk_gone", TENANT), &guest, &c, &a, s.at, "404").await;
        refuse(approval(&answer, &iss, &dev, "apk_t", TENANT), &guest, &c, &a, s.at, "another key or tenant").await;
        refuse(approval(&answer, &iss, &other_dev, "apk_s", TENANT), &guest, &c, &a, s.at, "fingerprint").await;
        let down = approvers("http://127.0.0.1:1", &[("apk_1", &fp)]);
        refuse(good(), &guest, &c, &down, s.at, "can't be reached").await;
        // Signatures: another device (the read key, say), and bytes for another tenant or issuer.
        refuse(approval(&answer, &iss, &other_dev, "apk_1", TENANT), &guest, &c, &a, s.at, "signature").await;
        refuse(approval(&answer, &iss, &dev, "apk_1", "t_other"), &guest, &c, &a, s.at, "signature").await;
        refuse(
            approval(&answer, "https://elsewhere.example", &dev, "apk_1", TENANT),
            &guest,
            &c,
            &a,
            s.at,
            "signature",
        )
        .await;
        // Nothing changed, and the challenge is still open: the good approval promotes.
        assert_eq!(entry(&s.dir, &guest, s.at).state, PeerState::Guest);
        approved(&s.dir, Some(&a), &ch, &guest, &c, good(), s.at).await.unwrap();
        // The other challenge, past its ten minutes (on a guest demoted again, so only the lapse refuses it).
        super::super::demote(&s.dir, &guest, "test", s.at - 3600).unwrap();
        let l = lapsing["challenge"].as_str().unwrap();
        let lapsed = approval(&lapsing, &iss, &dev, "apk_1", TENANT);
        refuse(lapsed, &guest, l, &a, s.at + CHALLENGE_SECS, "no open challenge").await;
    }

    /// A guest that joined under 30 minutes ago, or anything but a guest, gets no challenge; nor does a sixth.
    #[tokio::test]
    async fn only_a_guest_old_enough_and_under_the_cap() {
        let s = setup();
        let a = approvers("https://signin.example.com", &[("apk_1", "00112233445566778899aabbccddeeff")]);
        let mut ch = Challenges::default();
        let fresh = fake_id('c');
        guest(&s.dir, &s.us, &fresh, 3, None, s.at - MIN_AGE_SECS + 60);
        let e = challenge(&s.dir, &s.us, Some(&a), &mut ch, &fresh, s.at).unwrap_err();
        assert!(e.message.contains("30 minutes"), "{e:?}");
        assert!(challenge(&s.dir, &s.us, Some(&a), &mut ch, &fresh, s.at + 60).is_ok(), "30 minutes on");
        let confirmed = fake_id('d');
        record(
            &s.dir,
            &s.us,
            &confirmed,
            plane::join::Role::Inviter,
            &[4; 32],
            PeerState::Confirmed,
            None,
            s.at - 7200,
        )
        .unwrap();
        let e = challenge(&s.dir, &s.us, Some(&a), &mut ch, &confirmed, s.at).unwrap_err();
        assert!(e.message.contains("isn't a guest"), "{e:?}");
        assert!(challenge(&s.dir, &s.us, Some(&a), &mut ch, &fake_id('e'), s.at).is_err(), "not on the list");
        for (n, c) in ['f', 'g', 'h', 'i', 'j'].into_iter().enumerate() {
            guest(&s.dir, &s.us, &fake_id(c), 10 + n as u8, None, s.at - 7200);
            super::super::promote(&s.dir, &fake_id(c), s.at, None).unwrap();
        }
        let e = challenge(&s.dir, &s.us, Some(&a), &mut ch, &fake_id('a'), s.at).unwrap_err();
        assert!(e.message.contains("most at once"), "{e:?}");
    }

    /// Three challenges open at once, twenty an hour, and three promotions from a device a day.
    #[tokio::test]
    async fn challenges_and_promotions_are_limited() {
        let s = setup();
        let dev = device();
        let iss = issuer(vec![("apk_1", TENANT, std64(dev.public_key().as_ref()))]).await;
        let a = approvers(&iss, &[("apk_1", &fingerprint(&dev))]);
        let mut ch = Challenges::default();
        for _ in 0..OPEN_MOST {
            challenge(&s.dir, &s.us, Some(&a), &mut ch, &fake_id('a'), s.at).unwrap();
        }
        let e = challenge(&s.dir, &s.us, Some(&a), &mut ch, &fake_id('a'), s.at).unwrap_err();
        assert!(e.message.contains("waiting for their person"), "{e:?}");
        // Ten minutes on they've ended; the hour's pool keeps counting.
        let mut at = s.at + CHALLENGE_SECS;
        let mut issued = OPEN_MOST;
        while issued < CHALLENGES_PER_HOUR {
            ch = Challenges::default();
            challenge(&s.dir, &s.us, Some(&a), &mut ch, &fake_id('a'), at).unwrap();
            issued += 1;
            at += 1;
        }
        ch = Challenges::default();
        let e = challenge(&s.dir, &s.us, Some(&a), &mut ch, &fake_id('a'), at).unwrap_err();
        assert_eq!(e.code, fleetlayer_protocol::rpc::code::BUSY);
        // Three promotions from a device a day, an hour apart so the challenges' pool isn't what stops them.
        let ch = tokio::sync::Mutex::new(Challenges::default());
        let mut at = s.at + 2 * 3600;
        for (n, c) in ['k', 'l', 'm', 'n'].into_iter().enumerate() {
            let id = fake_id(c);
            guest(&s.dir, &s.us, &id, 30 + n as u8, None, at - 3600);
            let answer = challenge(&s.dir, &s.us, Some(&a), &mut *ch.lock().await, &id, at).unwrap();
            let ap = approval(&answer, &iss, &dev, "apk_1", TENANT);
            let r = approved(&s.dir, Some(&a), &ch, &id, answer["challenge"].as_str().unwrap(), ap, at).await;
            if n < PROMOTIONS_PER_DAY {
                r.unwrap();
            } else {
                assert!(r.unwrap_err().message.contains("in a day"));
                assert_eq!(entry(&s.dir, &id, at).state, PeerState::Guest);
            }
            at += 3600;
        }
    }

    /// The config is checked at start: an issuer that isn't https, a key ID or fingerprint that isn't one.
    #[test]
    fn the_config_is_checked() {
        let fp = "0011 2233 4455 6677 8899 aabb ccdd eeff";
        assert!(approvers("https://signin.example.com", &[("apk_1", fp)]).check().is_ok());
        assert!(approvers("http://signin.example.com", &[("apk_1", fp)]).check().is_err());
        assert!(approvers("http://127.0.0.1:8080", &[("apk_1", fp)]).check().is_ok());
        assert!(approvers("https://signin.example.com", &[("apk/../x", fp)]).check().is_err());
        assert!(approvers("https://signin.example.com", &[("apk_1", "0011")]).check().is_err());
        let _ = b64(&[0]);
    }
}
