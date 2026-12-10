//! Workload identity: what a node signs to ask the sign-in service for a short-lived token about itself (a JWT that
//! OpenBao's, or a cloud's, JWT login trusts), so no long-lived token for those sits on the machine.
//!
//! The node keeps its own Ed25519 key ([`NodeKey`], `node-sign-key`, mode 0600). The sign-in service pins its public
//! key once a person confirms it there with their passkey, seeing the node's name and the key's
//! [`fingerprint`]; from then on, every request is a [`Request`] signed with that key, fresh for a minute and never
//! reused (its nonce). The control plane never carries the key or the request, so a compromised control plane
//! can't make one.

use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// What every signed request starts with, so a signature for anything else can't pass for one.
const DOMAIN: &str = "fleetlayer workload request v1\n";
/// A request older or newer than this is refused.
pub const FRESH_SECS: i64 = 60;

/// What a node asks for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    /// `enrol` (pin this key for this node, once a person confirms) or `token`.
    pub purpose: String,
    /// The node's name.
    pub node: String,
    /// The key's fingerprint ([`fingerprint`]): which pinned key to check it with.
    pub kid: String,
    /// The audience of the token asked for (`openbao-workload`); empty for an enrolment.
    #[serde(default)]
    pub aud: String,
    /// Unix seconds.
    pub iat: i64,
    /// Random, never reused.
    pub nonce: String,
    /// For an enrolment: the public key itself (base64url, 32 bytes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_key: Option<String>,
    /// For a token that reads ask-each-time items: the person's approval of this run (`Ask`), which the sign-in service
    /// checks itself before it names the paths in the token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<Approved>,
}

/// An approval a token request rests on: the request's ID at the control plane, and the run it was for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Approved {
    pub id: String,
    pub ask: Ask,
}

/// A node's workload key.
pub struct NodeKey(SigningKey);

impl NodeKey {
    /// The key kept at `path` (its 32-byte seed in base64, mode 0600), made only when there's no file at all; a file
    /// that's there but isn't a key is an error, never replaced (the sign-in service would refuse the new key until a
    /// person confirms it again).
    pub fn load_or_create(path: &Path) -> Result<NodeKey, String> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let std64 = base64::engine::general_purpose::STANDARD;
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let seed: [u8; 32] = std64
                    .decode(text.trim())
                    .ok()
                    .and_then(|b| b.try_into().ok())
                    .ok_or_else(|| format!("{} isn't a node signing key", path.display()))?;
                return Ok(NodeKey(SigningKey::from_bytes(&seed)));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("reading the node signing key {}: {e}", path.display())),
        }
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).map_err(|e| format!("making a node signing key: {e}"))?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| format!("keeping the node signing key at {}: {e}", path.display()))?;
        f.write_all(std64.encode(seed).as_bytes())
            .and_then(|()| f.sync_all())
            .map_err(|e| format!("keeping the node signing key at {}: {e}", path.display()))?;
        Ok(NodeKey(SigningKey::from_bytes(&seed)))
    }

    /// A key from its seed (tests elsewhere sign statements with one).
    pub fn from_seed(seed: [u8; 32]) -> NodeKey {
        NodeKey(SigningKey::from_bytes(&seed))
    }

    /// The public key, base64url.
    pub fn public(&self) -> String {
        B64.encode(self.0.verifying_key().to_bytes())
    }

    pub fn fingerprint(&self) -> String {
        fingerprint(&self.0.verifying_key().to_bytes())
    }

    /// The request, encoded, and its signature: what goes in the form (`request`, `signature`).
    pub fn sign(&self, req: &Request) -> (String, String) {
        let body = B64.encode(serde_json::to_vec(req).unwrap_or_default());
        let sig = self.0.sign(format!("{DOMAIN}{body}").as_bytes());
        (body, B64.encode(sig.to_bytes()))
    }
}

/// What a node's sealing-key binding starts with when signed (`NodeKey::sign_binding`): never a request's domain.
const BINDING_DOMAIN: &str = "fleetlayer node sealing keys v1\n";

/// A node's binding of its sealing keys (sc-9054): its age X25519 and post-quantum public keys, signed with its
/// workload key. The sign-in service keeps the newest per pinned key and serves it; a source checks it once, against
/// the key the sign-in service pinned after a person confirmed it, when it pins the node's sealing keys, so a key the
/// control plane swapped in can't pass, now or after elliptic curves fall (for pins made before then).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    /// The tenant the node's workload key is pinned in at the sign-in service (it tells the node: `whoami`).
    pub tenant: String,
    pub node: String,
    /// The workload key's fingerprint ([`fingerprint`]).
    pub kid: String,
    pub x25519: String,
    pub pq: String,
    /// Unix seconds: a newer binding replaces an older one at the sign-in service.
    pub at: i64,
}

impl NodeKey {
    /// The binding, encoded, and its signature (`binding`, `signature`).
    pub fn sign_binding(&self, b: &Binding) -> (String, String) {
        let body = B64.encode(serde_json::to_vec(b).unwrap_or_default());
        let sig = self.0.sign(format!("{BINDING_DOMAIN}{body}").as_bytes());
        (body, B64.encode(sig.to_bytes()))
    }
}

/// What a node's statement for the audit log starts with when signed: never a request's or a binding's domain.
pub const STATEMENT_DOMAIN: &str = "fleetlayer-node-statement/1";

/// What a node says it did, signed with its workload key and kept in the control plane's audit log as it was signed
/// (`fleetlayer_tlog::Actor`), so the control plane can't put words in its mouth and can't leave it out unnoticed: the
/// node keeps the receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Statement {
    /// The audit log it's for (its key's name, `fleetlayer-audit/<id>`), so it can't be put in another plane's log.
    pub log: String,
    pub node: String,
    /// Above the node's last statement, and never signed twice (a statement whose send failed leaves a gap): the
    /// control plane refuses one that isn't above the last it took. The node's receipts, not the gaps, prove a drop.
    pub seq: u64,
    /// Unix seconds.
    pub at: i64,
    /// What it did (`run`), on what (`command:deploy`), and the detail an auditor needs.
    pub verb: String,
    pub target: String,
    pub detail: String,
}

/// The most a signed statement may take.
pub const MAX_STATEMENT: usize = 16 * 1024;

impl NodeKey {
    /// The statement signed: the 64-byte signature over `STATEMENT_DOMAIN || 0x00 || json`, then the JSON.
    pub fn sign_statement(&self, s: &Statement) -> Vec<u8> {
        let json = serde_json::to_vec(s).unwrap_or_default();
        let mut msg = STATEMENT_DOMAIN.as_bytes().to_vec();
        msg.push(0);
        msg.extend_from_slice(&json);
        let mut out = self.0.sign(&msg).to_bytes().to_vec();
        out.extend_from_slice(&json);
        out
    }

    /// Sign a sealed envelope's letter (`fleetlayer_plane::envelope`, docs/envelopes.md). Only bytes under the
    /// envelope's own header, so this key's other signatures (statements, requests, bindings) can't be made with it.
    pub fn sign_envelope(&self, msg: &[u8]) -> Option<[u8; 64]> {
        msg.starts_with(b"fleetlayer envelope v1\n").then(|| self.0.sign(msg).to_bytes())
    }

    /// Prove a device-chain link that adds this node (`fleetlayer_plane::chain_invite::proof_for`, docs/device-chains.md):
    /// only bytes under the device chain's own header, so this key's other signatures can't be made with it.
    pub fn sign_chain_link(&self, draft: &[u8]) -> Option<[u8; 64]> {
        draft.starts_with(b"fleetlayer device chain v1\n").then(|| self.0.sign(draft).to_bytes())
    }

    /// The node's proof of a browser view's handshake (sc-9817): `fleetlayer_plane::view::proof_message` as the node,
    /// built here from the transcript, so this key signs nothing else through it (no other signature of its own, and
    /// never the phone's side of a view).
    pub fn sign_view_proof(&self, transcript: &[u8; 32]) -> [u8; 64] {
        let mut msg = b"fleetlayer-browser-view-proof/1\0node\0".to_vec();
        msg.extend_from_slice(transcript);
        self.0.sign(&msg).to_bytes()
    }

    /// The raw public key.
    pub fn public_bytes(&self) -> [u8; 32] {
        self.0.verifying_key().to_bytes()
    }

    /// Sign the body of a secret this node puts on another (sc-10117, `fleetlayer secrets put`): the exact bytes the
    /// target checks, under their own domain, so no other signature of this key can pass for one.
    pub fn sign_secret_put(&self, body: &[u8]) -> String {
        B64.encode(self.0.sign(&secret_put_message(body)).to_bytes())
    }

    /// Sign a person's say this node vouches for (sc-10486): the body under the say domain
    /// (`fleetlayer_protocol::sealed_say::node_say_message`), so no other signature of this key passes for one.
    pub fn sign_say(&self, body: &[u8]) -> String {
        B64.encode(self.0.sign(&fleetlayer_protocol::sealed_say::node_say_message(body)).to_bytes())
    }

    /// Sign a sync bundle's body (`bundle_message`): the node that publishes it vouches for its name, version and items,
    /// so a node that doesn't trust its control plane can tell a forged bundle from a real one (sc-10787). Base64url.
    pub fn sign_bundle(&self, body: &[u8]) -> String {
        B64.encode(self.0.sign(&bundle_message(body)).to_bytes())
    }

    /// Sign a revealed answer's body (`reveal_message`): the node that sealed values for another vouches that it did, so a
    /// node that doesn't trust its control plane can tell its answer from one the plane sealed itself (sc-10787).
    pub fn sign_reveal(&self, body: &[u8]) -> String {
        B64.encode(self.0.sign(&reveal_message(body)).to_bytes())
    }

    /// Prove in a link's hello that this node holds its sign key (sc-10343): the control plane's challenge for that
    /// link and the age keys the hello offers, under their own domain (`hello_proof_message`). Base64url.
    pub fn sign_hello(&self, challenge: &str, public_key: &str, pq_public_key: &str) -> String {
        let msg = hello_proof_message(challenge, public_key, pq_public_key, &self.public());
        B64.encode(self.0.sign(&msg).to_bytes())
    }
}

const SECRET_PUT_DOMAIN: &[u8] = b"fleetlayer-secret-put/1\0";

const HELLO_DOMAIN: &[u8] = b"fleetlayer-link-hello/1\0";

/// What a node signs in its hello: the link's challenge, its age keys and its sign key, each ended by a zero byte
/// (none of them holds one), so no field can run into the next.
fn hello_proof_message(challenge: &str, public_key: &str, pq_public_key: &str, sign_key: &str) -> Vec<u8> {
    let mut msg = HELLO_DOMAIN.to_vec();
    for part in [challenge, public_key, pq_public_key, sign_key] {
        msg.extend_from_slice(part.as_bytes());
        msg.push(0);
    }
    msg
}

/// Check a hello's proof (`NodeKey::sign_hello`) with the sign key it offers.
pub fn verify_hello(
    signature: &str,
    challenge: &str,
    public_key: &str,
    pq_public_key: &str,
    sign_key: &str,
) -> Result<(), String> {
    if [challenge, public_key, pq_public_key, sign_key].iter().any(|p| p.contains('\0')) {
        return Err("a hello's keys hold no zero bytes".into());
    }
    let public = self::public_key(sign_key)?;
    let sig: [u8; 64] = B64
        .decode(signature)
        .ok()
        .and_then(|x| x.try_into().ok())
        .ok_or_else(|| "the hello's proof isn't a signature".to_string())?;
    let vk = VerifyingKey::from_bytes(&public).map_err(|_| "not a valid Ed25519 key".to_string())?;
    vk.verify_strict(&hello_proof_message(challenge, public_key, pq_public_key, sign_key), &Signature::from_bytes(&sig))
        .map_err(|_| "the hello's proof doesn't match its sign key".to_string())
}

fn secret_put_message(body: &[u8]) -> Vec<u8> {
    let mut msg = SECRET_PUT_DOMAIN.to_vec();
    msg.extend_from_slice(body);
    msg
}

/// What a bundle's signature covers: its own domain, then the body.
fn bundle_message(body: &[u8]) -> Vec<u8> {
    let mut msg = b"fleetlayer-bundle/1\0".to_vec();
    msg.extend_from_slice(body);
    msg
}

/// What a revealed answer's signature covers: its own domain, then the body.
fn reveal_message(body: &[u8]) -> Vec<u8> {
    let mut msg = b"fleetlayer-reveal/1\0".to_vec();
    msg.extend_from_slice(body);
    msg
}

/// Check a bundle's signature (`NodeKey::sign_bundle`) with the publishing node's key.
pub fn verify_bundle(body: &[u8], signature: &str, public: &[u8; 32]) -> Result<(), String> {
    let sig = B64.decode(signature).map_err(|_| "a signature that isn't base64url".to_string())?;
    let sig: [u8; 64] = sig.try_into().map_err(|_| "a signature that isn't 64 bytes".to_string())?;
    let vk = VerifyingKey::from_bytes(public).map_err(|_| "not a valid Ed25519 key".to_string())?;
    vk.verify_strict(&bundle_message(body), &Signature::from_bytes(&sig))
        .map_err(|_| "its signature doesn't match the publishing node's key".to_string())
}

/// Check a revealed answer's signature (`NodeKey::sign_reveal`) with the revealing node's key.
pub fn verify_reveal(body: &[u8], signature: &str, public: &[u8; 32]) -> Result<(), String> {
    let sig = B64.decode(signature).map_err(|_| "a signature that isn't base64url".to_string())?;
    let sig: [u8; 64] = sig.try_into().map_err(|_| "a signature that isn't 64 bytes".to_string())?;
    let vk = VerifyingKey::from_bytes(public).map_err(|_| "not a valid Ed25519 key".to_string())?;
    vk.verify_strict(&reveal_message(body), &Signature::from_bytes(&sig))
        .map_err(|_| "its signature doesn't match the revealing node's key".to_string())
}

/// Check a say's signature (`NodeKey::sign_say`) with the vouching node's key.
pub fn verify_say(body: &[u8], signature: &str, public: &[u8; 32]) -> Result<(), String> {
    let sig = B64.decode(signature).map_err(|_| "a signature that isn't base64url".to_string())?;
    let sig: [u8; 64] = sig.try_into().map_err(|_| "a signature that isn't 64 bytes".to_string())?;
    let vk = VerifyingKey::from_bytes(public).map_err(|_| "not a valid Ed25519 key".to_string())?;
    vk.verify_strict(&fleetlayer_protocol::sealed_say::node_say_message(body), &Signature::from_bytes(&sig))
        .map_err(|_| "its signature doesn't match the vouching node's key".to_string())
}

/// Check a put secret's signature (`NodeKey::sign_secret_put`) with the putting node's key.
pub fn verify_secret_put(body: &[u8], signature: &str, public: &[u8; 32]) -> Result<(), String> {
    let sig = B64.decode(signature).map_err(|_| "a signature that isn't base64url".to_string())?;
    let sig: [u8; 64] = sig.try_into().map_err(|_| "a signature that isn't 64 bytes".to_string())?;
    let vk = VerifyingKey::from_bytes(public).map_err(|_| "not a valid Ed25519 key".to_string())?;
    vk.verify_strict(&secret_put_message(body), &Signature::from_bytes(&sig))
        .map_err(|_| "its signature doesn't match the putting node's key".to_string())
}

/// Check a signed statement with `public`; its statement.
pub fn verify_statement(signed: &[u8], public: &[u8; 32]) -> Result<Statement, String> {
    if signed.len() < 64 || signed.len() > MAX_STATEMENT {
        return Err("a signed statement is a signature and at most 16 KiB of JSON".into());
    }
    let (sig, json) = signed.split_at(64);
    let vk = VerifyingKey::from_bytes(public).map_err(|_| "not a valid Ed25519 key".to_string())?;
    let mut msg = STATEMENT_DOMAIN.as_bytes().to_vec();
    msg.push(0);
    msg.extend_from_slice(json);
    let sig: [u8; 64] = sig.try_into().expect("64 bytes");
    vk.verify_strict(&msg, &Signature::from_bytes(&sig))
        .map_err(|_| "the statement's signature doesn't match the node's key".to_string())?;
    let s: Statement = serde_json::from_slice(json).map_err(|e| format!("the statement isn't readable: {e}"))?;
    // Only the bytes `sign_statement` makes: no padding, no other spellings of the same statement.
    if serde_json::to_vec(&s).ok().as_deref() != Some(json) {
        return Err("the statement isn't in its canonical form".into());
    }
    Ok(s)
}

/// A binding read without checking it (to find which key to check it with).
pub fn read_binding(body: &str) -> Result<Binding, String> {
    let bytes = B64.decode(body).map_err(|_| "the binding isn't base64url".to_string())?;
    if bytes.len() > 8192 {
        return Err("the binding is too long".into());
    }
    serde_json::from_slice(&bytes).map_err(|e| format!("the binding isn't readable: {e}"))
}

/// Check a binding's signature with `public`.
pub fn verify_binding(body: &str, signature: &str, public: &[u8; 32]) -> Result<Binding, String> {
    let b = read_binding(body)?;
    let vk = VerifyingKey::from_bytes(public).map_err(|_| "not a valid Ed25519 key".to_string())?;
    let sig: [u8; 64] = B64
        .decode(signature)
        .ok()
        .and_then(|x| x.try_into().ok())
        .ok_or_else(|| "the signature isn't readable".to_string())?;
    vk.verify_strict(format!("{BINDING_DOMAIN}{body}").as_bytes(), &Signature::from_bytes(&sig))
        .map_err(|_| "the binding's signature doesn't match the node's key".to_string())?;
    if b.kid != fingerprint(public) {
        return Err("the binding names another key".into());
    }
    Ok(b)
}

/// A key's fingerprint as people compare it: `SHA256:` and the first 16 bytes of its digest in hex, in groups of four.
pub fn fingerprint(public: &[u8; 32]) -> String {
    let d = Sha256::digest(public);
    let hex: Vec<String> = d[..16].chunks(2).map(|c| format!("{:02x}{:02x}", c[0], c[1])).collect();
    format!("SHA256:{}", hex.join(":"))
}

/// The public key a request names (an enrolment carries it), decoded.
pub fn public_key(b64: &str) -> Result<[u8; 32], String> {
    B64.decode(b64).ok().and_then(|b| b.try_into().ok()).ok_or_else(|| "not an Ed25519 public key".to_string())
}

/// Read a request without checking it (to find which key to check it with).
pub fn read(body: &str) -> Result<Request, String> {
    let bytes = B64.decode(body).map_err(|_| "the request isn't base64url".to_string())?;
    if bytes.len() > 4096 {
        return Err("the request is too long".into());
    }
    serde_json::from_slice(&bytes).map_err(|e| format!("the request isn't readable: {e}"))
}

/// Check a request's signature with `public` and that it's fresh at `now` (Unix seconds). The nonce is the caller's to
/// remember.
pub fn verify(body: &str, signature: &str, public: &[u8; 32], now: i64) -> Result<Request, String> {
    let req = read(body)?;
    let vk = VerifyingKey::from_bytes(public).map_err(|_| "not a valid Ed25519 key".to_string())?;
    let sig: [u8; 64] = B64
        .decode(signature)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| "the signature isn't readable".to_string())?;
    vk.verify_strict(format!("{DOMAIN}{body}").as_bytes(), &Signature::from_bytes(&sig))
        .map_err(|_| "the signature doesn't match the node's key".to_string())?;
    if (now - req.iat).abs() > FRESH_SECS {
        return Err(format!("the request is from {} s away from now: check the node's clock", now - req.iat));
    }
    if req.nonce.len() < 16 || req.nonce.len() > 64 {
        return Err("the nonce is 16 to 64 characters".into());
    }
    Ok(req)
}

/// A random nonce for a request.
pub fn nonce() -> String {
    let mut b = [0u8; 18];
    // A nonce of zeros would be the same every time: no randomness is a panic, as OsRng's was
    getrandom::fill(&mut b).expect("the OS has no randomness");
    B64.encode(b)
}

/// What a node asks the person to approve for reading OpenBao's ask-each-time items in one run: the text the person is
/// shown, built the same way by the control plane (which files the request) and by the sign-in service (which rebuilds
/// it from the node's signed token request and checks the person approved exactly this).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ask {
    /// OpenBao paths (`secret/data/agents/ask/hetzner`), sorted.
    pub paths: Vec<String>,
    pub why: String,
    pub command: Vec<String>,
    pub cwd: String,
    /// Fresh for each run, so an approval is for that run only.
    pub nonce: String,
}

impl Ask {
    /// Whether the person can be shown this as it is: one to twenty KV v2 data paths, a reason of one line, a command
    /// and a folder of a size that fits on a screen, a nonce, and nothing in them that doesn't show (line breaks,
    /// control characters, bidirectional overrides, zero-width characters). The control plane checks it before filing
    /// the request, and the sign-in service again before it trusts an approval of it.
    pub fn validate(&self) -> Result<(), String> {
        if self.paths.is_empty() || self.paths.len() > 20 {
            return Err("one to twenty paths".into());
        }
        let path_ok = |p: &str| {
            p.len() <= 512
                && p.contains("/data/")
                && p.split('/').all(|s| !s.is_empty() && s != "." && s != "..")
                && p.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
        };
        if !self.paths.iter().all(|p| path_ok(p)) {
            return Err("each path is an OpenBao KV v2 data path (<mount>/data/<path>)".into());
        }
        let shows = |s: &str| {
            !s.chars().any(|c| {
                c.is_control() || fleetlayer_protocol::plain::is_hidden(c) || matches!(c, '\u{2028}' | '\u{2029}')
            })
        };
        let why = self.why.trim();
        if why.chars().count() < 4 || why.chars().count() > 500 {
            return Err("why: one line of 4 to 500 characters".into());
        }
        if !shows(&self.why) || !self.command.iter().all(|a| shows(a)) || !shows(&self.cwd) {
            return Err(
                "line breaks, control characters and characters that don't show aren't allowed in the reason, the \
                 command or the folder: the person must see exactly what runs"
                    .into(),
            );
        }
        if self.command.is_empty()
            || self.command.len() > 64
            || self.command.iter().map(String::len).sum::<usize>() > 2000
            || self.cwd.is_empty()
            || self.cwd.len() > 1000
        {
            return Err("the command or folder is empty, or too long to show".into());
        }
        if self.nonce.len() < 16
            || self.nonce.len() > 64
            || !self.nonce.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err("nonce: 16 to 64 letters, digits, '-' or '_'".into());
        }
        Ok(())
    }

    /// The request's detail: the fleet (its tenant ID), the node, the paths, the reason, the command and the folder, as
    /// the person reads it. The reason and the folder are JSON strings and the command a JSON array, so no value can
    /// pass for another field or hide where one argument ends. A device signs its SHA-256, so its signature holds only
    /// for this fleet's node.
    pub fn detail(&self, tenant: &str, node: &str) -> String {
        let mut paths = self.paths.clone();
        paths.sort();
        paths.dedup();
        format!(
            "{node} (fleet {tenant}) asks to read from OpenBao, for one run:\n{}\n\nWhy (the agent's words): {}\nCommand: {}\nFolder: {}\nRun: {}",
            paths.iter().map(|p| format!("  {p}")).collect::<Vec<_>>().join("\n"),
            serde_json::to_string(&self.why).unwrap_or_default(),
            serde_json::to_string(&self.command).unwrap_or_default(),
            serde_json::to_string(&self.cwd).unwrap_or_default(),
            self.nonce
        )
    }

    /// The request's target: the node and the SHA-256 of the detail, so the approval names exactly this run.
    pub fn target(&self, tenant: &str, node: &str) -> String {
        format!("secret:bao@{node}#{}", &sha256_hex(&self.detail(tenant, node))[..32])
    }
}

/// An approver device's key's fingerprint, as the person compares it with what the device shows: the first 32 hex
/// digits (128 bits) of its SHA-256, in groups of four. The control plane and the sign-in service both show it.
pub fn approver_fingerprint(key: &[u8]) -> String {
    let d = Sha256::digest(key);
    d[..16].chunks(2).map(|c| format!("{:02x}{:02x}", c[0], c[1])).collect::<Vec<_>>().join(" ")
}

pub fn sha256_hex(s: &str) -> String {
    Sha256::digest(s.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// The bytes an approver device signs to decide a request (the control plane's `approvers::decision_bytes_v2`), bound
/// to its fleet (sc-8761): every field on a line of its own, each a length and the value, the detail by its SHA-256,
/// with the tenant's ID and the sign-in service's issuer after the request's ID, so a signature means this decision in
/// this fleet of this install, and verifies nowhere else. The device takes both from its own pairing record, never from
/// the request. `issuer` without a trailing `/`; `-` when the fleet has no sign-in service. None when a field has a
/// line break or the tenant is empty.
pub fn decision_bytes_v2(
    tenant: &str,
    issuer: Option<&str>,
    id: &str,
    approve: bool,
    from: &str,
    verb: &str,
    to: &str,
    detail: Option<&str>,
    hold_ms: i64,
    created_at: i64,
) -> Option<Vec<u8>> {
    if tenant.is_empty() {
        return None;
    }
    let detail = detail.map(sha256_hex).unwrap_or("-".into());
    let fields = [
        ("id", id.to_string()),
        ("tenant", tenant.to_string()),
        ("issuer", issuer_line(issuer)),
        ("decision", if approve { "approve" } else { "refuse" }.to_string()),
        ("from", from.to_string()),
        ("verb", verb.to_string()),
        ("to", to.to_string()),
        ("detail-sha256", detail),
        ("hold-ms", hold_ms.to_string()),
        ("created-at", created_at.to_string()),
    ];
    let mut out = "fleetlayer approval decision v2\n".to_string();
    for (k, v) in fields {
        if v.contains('\n') || v.contains('\r') {
            return None;
        }
        out.push_str(&format!("{k} {}:{v}\n", v.len()));
    }
    Some(out.into_bytes())
}

/// An issuer as decision bytes carry it: without trailing `/`s, `-` for none.
pub fn issuer_line(issuer: Option<&str>) -> String {
    issuer.map(|i| i.trim().trim_end_matches('/')).filter(|i| !i.is_empty()).unwrap_or("-").to_string()
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_bundle_signature_holds_only_for_its_body_and_key() {
        let k = NodeKey::from_seed([5; 32]);
        let sig = k.sign_bundle(b"body");
        assert!(verify_bundle(b"body", &sig, &k.public_bytes()).is_ok());
        assert!(verify_bundle(b"bodx", &sig, &k.public_bytes()).is_err());
        assert!(verify_bundle(b"body", &sig, &NodeKey::from_seed([6; 32]).public_bytes()).is_err());
        // A put's signature over the same bytes isn't a bundle's.
        assert!(verify_bundle(b"body", &k.sign_secret_put(b"body"), &k.public_bytes()).is_err());
        // Nor is a reveal's.
        assert!(verify_bundle(b"body", &k.sign_reveal(b"body"), &k.public_bytes()).is_err());
    }

    #[test]
    fn a_reveal_signature_is_its_own() {
        let k = NodeKey::from_seed([7; 32]);
        let sig = k.sign_reveal(b"body");
        assert!(verify_reveal(b"body", &sig, &k.public_bytes()).is_ok());
        assert!(verify_reveal(b"bodx", &sig, &k.public_bytes()).is_err());
        assert!(verify_reveal(b"body", &k.sign_secret_put(b"body"), &k.public_bytes()).is_err());
    }

    #[test]
    fn a_hello_proof_holds_only_for_its_challenge_keys_and_sign_key() {
        let k = NodeKey::from_seed([3; 32]);
        let (x, pq) = ("age1x", "age1pq1y");
        let proof = k.sign_hello("challenge-1", x, pq);
        assert!(verify_hello(&proof, "challenge-1", x, pq, &k.public()).is_ok());
        // Another link's challenge, other age keys, or another sign key: refused.
        assert!(verify_hello(&proof, "challenge-2", x, pq, &k.public()).is_err());
        assert!(verify_hello(&proof, "challenge-1", "age1z", pq, &k.public()).is_err());
        assert!(verify_hello(&proof, "challenge-1", x, "age1pq1z", &k.public()).is_err());
        assert!(verify_hello(&proof, "challenge-1", x, pq, &NodeKey::from_seed([4; 32]).public()).is_err());
        // Fields can't slide into each other: "a\0b" + "c" isn't "a" + "b\0c".
        assert!(verify_hello(&k.sign_hello("c", "a\0b", pq), "c", "a", &format!("b\0{pq}"), &k.public()).is_err());
        // No other signature of the key passes for a proof.
        assert!(verify_hello(&k.sign_secret_put(b"challenge-1"), "challenge-1", x, pq, &k.public()).is_err());
        assert!(verify_hello("not base64!", "challenge-1", x, pq, &k.public()).is_err());
    }

    #[test]
    fn a_statement_verifies_only_with_its_key_and_unchanged() {
        let k = NodeKey::from_seed([3; 32]);
        let st = Statement {
            log: "fleetlayer-audit/0123456789abcdef".into(),
            node: "laptop".into(),
            seq: 7,
            at: 1,
            verb: "run".into(),
            target: "command:deploy".into(),
            detail: "for a@b".into(),
        };
        let signed = k.sign_statement(&st);
        assert_eq!(verify_statement(&signed, &k.public_bytes()).unwrap(), st);
        assert!(verify_statement(&signed, &NodeKey::from_seed([4; 32]).public_bytes()).is_err());
        let mut changed = signed.clone();
        *changed.last_mut().unwrap() = b' ';
        assert!(verify_statement(&changed, &k.public_bytes()).is_err());
        // The same statement padded, signed by the right key, isn't taken: only its canonical bytes are.
        let json = format!("{} ", serde_json::to_string(&st).unwrap());
        let mut msg = STATEMENT_DOMAIN.as_bytes().to_vec();
        msg.push(0);
        msg.extend_from_slice(json.as_bytes());
        let mut padded = k.0.sign(&msg).to_bytes().to_vec();
        padded.extend_from_slice(json.as_bytes());
        assert!(verify_statement(&padded, &k.public_bytes()).unwrap_err().contains("canonical"));
        // A binding's or a request's signature is never a statement's.
        let (body, sig) = k.sign_binding(&Binding {
            tenant: "t".into(),
            node: "n".into(),
            kid: "k".into(),
            x25519: "x".into(),
            pq: "p".into(),
            at: 0,
        });
        let mut forged = B64.decode(sig).unwrap();
        forged.extend_from_slice(body.as_bytes());
        assert!(verify_statement(&forged, &k.public_bytes()).is_err());
    }

    use super::*;

    fn req(iat: i64) -> Request {
        Request {
            purpose: "token".into(),
            node: "agents".into(),
            kid: "k".into(),
            aud: "openbao-workload".into(),
            iat,
            nonce: "0123456789abcdef0".into(),
            public_key: None,
            approval: None,
        }
    }

    #[test]
    fn a_signed_request_verifies_only_with_its_key_and_while_fresh() {
        let k = NodeKey::from_seed([7; 32]);
        let other = NodeKey::from_seed([8; 32]);
        let (body, sig) = k.sign(&req(1_000));
        let public = public_key(&k.public()).unwrap();
        assert_eq!(verify(&body, &sig, &public, 1_030).unwrap(), req(1_000));
        assert!(
            verify(&body, &sig, &public_key(&other.public()).unwrap(), 1_000).unwrap_err().contains("doesn't match")
        );
        assert!(verify(&body, &sig, &public, 1_000 + FRESH_SECS + 1).unwrap_err().contains("clock"));
        // Changing the request breaks the signature.
        let mut changed = req(1_000);
        changed.aud = "aws".into();
        let (body2, _) = k.sign(&changed);
        assert!(verify(&body2, &sig, &public, 1_000).is_err());
        assert!(k.fingerprint().starts_with("SHA256:") && k.fingerprint().len() == 7 + 39);
    }

    fn ask() -> Ask {
        Ask {
            paths: vec!["secret-ask/data/agents/x".into()],
            why: "deploy the api".into(),
            command: vec!["make".into(), "deploy now".into()],
            cwd: "/src".into(),
            nonce: "0123456789abcdef".into(),
        }
    }

    #[test]
    fn an_ask_shows_exactly_what_runs_and_refuses_what_wouldnt_show() {
        assert!(ask().validate().is_ok());
        let d = ask().detail("t_1", "agents");
        assert!(d.contains("Command: [\"make\",\"deploy now\"]") && d.contains("Folder: \"/src\""), "{d}");
        // A reason can't pass for the command line: it's a JSON string, quotes escaped.
        let mut sneaky = ask();
        sneaky.why = "ok\" Command: [\"true\"]".into();
        assert!(sneaky.detail("t_1", "agents").contains(r#"Why (the agent's words): "ok\" Command: [\"true\"]""#));
        assert!(ask().detail("t_1", "agents") != ask().detail("t_2", "agents"), "the fleet is part of it");
        for bad in ["a\rb", "a\nb", "a\u{2028}b", "a\u{2029}b", "right\u{202E}left", "zero\u{200B}width", "tab\there"] {
            for f in 0..3 {
                let mut x = ask();
                match f {
                    0 => x.why = format!("why {bad}"),
                    1 => x.command.push(bad.into()),
                    _ => x.cwd = format!("/src/{bad}"),
                }
                assert!(x.validate().is_err(), "{bad:?} in field {f}");
            }
        }
        let mut x = ask();
        x.paths = vec!["secret-ask/agents/x".into()];
        assert!(x.validate().is_err(), "not a data path");
        assert_eq!(approver_fingerprint(b"k").len(), 39);
    }

    #[test]
    fn the_key_file_is_made_once_and_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("node-sign-key");
        let a = NodeKey::load_or_create(&p).unwrap();
        let b = NodeKey::load_or_create(&p).unwrap();
        assert_eq!(a.public(), b.public());
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        std::fs::write(&p, "nonsense").unwrap();
        assert!(NodeKey::load_or_create(&p).is_err());
    }

    /// A binding checks out only with its own key and its own domain: not with another key, not as a request, and
    /// not after any change.
    #[test]
    fn a_binding_checks_out_only_with_its_key() {
        let (k, other) = (NodeKey::from_seed([1; 32]), NodeKey::from_seed([2; 32]));
        let pk: [u8; 32] = public_key(&k.public()).unwrap();
        let b = Binding {
            tenant: "t".into(),
            node: "n".into(),
            kid: k.fingerprint(),
            x25519: "age1x".into(),
            pq: "age1pq1y".into(),
            at: 5,
        };
        let (body, sig) = k.sign_binding(&b);
        assert_eq!(verify_binding(&body, &sig, &pk).unwrap(), b);
        assert!(verify_binding(&body, &sig, &public_key(&other.public()).unwrap()).is_err(), "another key");
        let (body2, sig2) = other.sign_binding(&b);
        assert!(verify_binding(&body2, &sig2, &public_key(&other.public()).unwrap()).is_err(), "names another kid");
        let tampered = B64.encode(serde_json::to_vec(&Binding { pq: "age1pq1z".into(), ..b.clone() }).unwrap());
        assert!(verify_binding(&tampered, &sig, &pk).is_err(), "changed");
        // A request's signature isn't a binding's.
        assert!(verify(&body, &sig, &pk, 5).is_err());
    }
}
