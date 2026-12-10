//! Secrets a person puts on a node (sc-10117, `docs/credentials.md`): `fleetlayer secrets put` hands a value to one
//! node's role without it entering any chat.
//!
//! **Sending** (`node/secrets_put`, from the `fleetlayer` command): this node seals the put to the target's keys,
//! pinned, anchored and proven as for sync bundles (`sync::plan`, a probe of its post-quantum key), with its own
//! signature inside (`NodeKey::sign_secret_put`), and sends the ciphertext to the control plane (`link/secret_put`),
//! which checks `put_secret` on `secret:<name>@<target>` and relays it only if the target is online. The target's
//! receipt (a hash of a nonce sealed inside) proves it arrived: a plane can't say "done" for a put it dropped. Nothing
//! is kept here, and the plane keeps nothing either.
//!
//! **Receiving** (`link/secret_deliver`): the target opens its copy (both layers, or refused), checks the putting node's
//! signature with the key it holds for that node (anchored at the sign-in service, or pinned the first time; never one
//! handed over with the put), and checks what's signed: this node, the name the plane relayed, the node the plane says
//! sent it, sealed within [`SecretPlain::MAX_AGE`] and after the last put or removal of that name. So a plane can't
//! forge a put, replay one elsewhere, rename it, or bring back a removed one. A name stays with the node that first put
//! it: only that node replaces or removes it (or this node's own user, `fleetlayer secrets remove <name>`).
//!
//! It keeps the value in the secrets registry (`~/.local/state/fleetlayer/secrets/put.json`, mode 0600, read only by
//! this node's user, like every other delivered secret), as `secret://<name>`: redacted from everything that leaves the
//! node, filled in by `fleetlayer secrets run` (which also sets the variable chosen at put, a credential's name only:
//! `link::put_env_ok`), written to a file in [`files_dir`] if one was chosen (a bare file name, never a path), and still
//! there after a restart. A session the put names is told the secret is there, never its value.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use fleetlayer_protocol::link::{
    self as l, DeviceSigner, PutAction, SecretDeliver, SecretPlain, SecretPut, SecretPutResult, SignedPut,
};
use fleetlayer_protocol::rpc::RpcError;
use fleetlayer_secrets::{Secret, registry};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::Node;

/// The registry source put secrets are listed under.
pub const SOURCE: &str = "put";
/// At most this many put secrets on one node.
const MAX_HELD: usize = 200;

/// What a put secret is known by: what redaction shows and what `fleetlayer secrets run` fills in.
pub fn reference(name: &str) -> String {
    format!("secret://{name}")
}

/// The receipt for a put's nonce: what the target answers and the sender expects.
pub fn receipt(nonce: &str) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(format!("fleetlayer-secret-put-receipt/1\0{nonce}").as_bytes()))
}

/// What this node keeps about each put secret beside its value (never the value): `put-secrets.json`. A removed one
/// stays as a tombstone, so a copy sealed before the removal can't bring it back.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Meta {
    /// When the last put or removal of it was sealed (Unix milliseconds).
    pub at: i64,
    /// The node that put it, whose signature it carried.
    pub by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    /// The file written for it, by name in [`files_dir`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
}

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Every put secret's metadata, by name, tombstones included.
pub fn metas(home: &Path) -> BTreeMap<String, Meta> {
    std::fs::read_to_string(registry::put_meta_path(home))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save_metas(home: &Path, m: &BTreeMap<String, Meta>) -> std::io::Result<()> {
    let text = serde_json::to_string(m).map_err(std::io::Error::other)?;
    fleetlayer_secrets::write::atomic(&registry::put_meta_path(home), &text)
}

fn now_s() -> i64 {
    jiff::Timestamp::now().as_second()
}

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// The folder files of put secrets go in: `~/.local/share/fleetlayer/secret-files`, mode 0700. Nothing runs from here,
/// so a file a put writes can't become code; point a tool at it (`--file` with `--env`, or the tool's own setting).
pub fn files_dir(home: &Path) -> PathBuf {
    home.join(".local/share/fleetlayer/secret-files")
}

/// The path for file `name`, after making sure no folder on the way from the home is a symlink (so a write can't land
/// elsewhere), creating the last two private.
fn file_path(home: &Path, name: &str) -> Result<PathBuf, String> {
    if !l::put_file_ok(name) {
        return Err(format!("{name:?} isn't a file name for a put secret (letters, digits, -, _ and ., no folders)"));
    }
    let mut at = home.to_path_buf();
    for part in [".local", "share", "fleetlayer", "secret-files"] {
        at.push(part);
        match std::fs::symlink_metadata(&at) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err(format!("{} is a symlink: put secrets' files aren't written through one", at.display()));
            }
            Ok(m) if !m.is_dir() => return Err(format!("{} isn't a folder", at.display())),
            Ok(_) => {}
            Err(_) => {
                let mut b = std::fs::DirBuilder::new();
                std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
                b.create(&at).map_err(|e| format!("making {}: {e}", at.display()))?;
            }
        }
    }
    Ok(at.join(name))
}

/// The `fleetlayer` command's put or removal (`node/secrets_put`): `{target, name, value?, env?, file?, session?,
/// remove?}`. Seals and signs on this node and sends only ciphertext; answers once the target's receipt checks out.
pub async fn put(node: &Arc<Node>, p: Value) -> Result<Value, RpcError> {
    let s = |k: &str| p[k].as_str().map(str::to_string).filter(|v| !v.is_empty());
    let target = s("target").ok_or_else(|| RpcError::invalid_params("which node? (--node)"))?;
    let name = s("name").ok_or_else(|| RpcError::invalid_params("a name for the secret"))?;
    if !l::secret_name_ok(&name) {
        return Err(RpcError::invalid_params(format!(
            "{name:?} isn't a secret name: letters, digits, -, _ and ., starting with a letter or digit, at most 64"
        )));
    }
    let action = if p["remove"].as_bool() == Some(true) { PutAction::Remove } else { PutAction::Put };
    let mut value = zeroize::Zeroizing::new(p["value"].as_str().unwrap_or_default().to_string());
    let (env, file, session) = (s("env"), s("file"), s("session"));
    if action == PutAction::Put {
        if value.is_empty() {
            return Err(RpcError::invalid_params("an empty value: nothing to put"));
        }
        check_extras(env.as_deref(), file.as_deref(), session.as_deref()).map_err(RpcError::invalid_params)?;
    }
    let key = fleetlayer_secrets::workload::NodeKey::load_or_create(&crate::openbao::key_path(node))
        .map_err(|e| RpcError::refused(format!("this node can't sign a put: {e}")))?;
    let peer =
        node.link.peer().await.ok_or_else(|| RpcError::not_here("this node isn't linked to a control plane now"))?;
    let offered = crate::sync::offered_keys(&peer).await?;
    if offered.get(&target).is_some_and(|k| !k.online) {
        return Err(RpcError::not_here(offline(&target)));
    }
    let mut results = vec![];
    // Its anchor, if this is the first time its keys are checked, is recorded only once its receipt is back: an
    // anchored node reads this node's sealed summaries, so a put the control plane refuses mustn't make one (sc-10322).
    let (plans, held) = crate::sync::plan_held(node, std::slice::from_ref(&target), &offered, &mut results).await?;
    let Some((_, plan)) = plans.into_iter().next() else {
        return Err(RpcError::refused(
            results.first().and_then(|r| r["error"].as_str()).unwrap_or("refused").to_string(),
        ));
    };
    let plan = prove(node, &peer, &target, &name, plan).await?;
    // Signed into the audit log before it's sealed, and not sealed without a receipt (as `sync::seal_for`): the name and
    // where, never the value nor a hash of it.
    let verb = if action == PutAction::Remove { "remove" } else { "seal" };
    let detail = json!({"name": name, "env": env, "file": file, "session": session}).to_string();
    if let Err(why) = crate::audit::record(node, verb, &format!("secret:{name}@{target}"), &detail).await {
        return Err(RpcError::refused(format!("{} couldn't record this in the audit log: {why}", node.name)));
    }
    let nonce = fleetlayer_secrets::workload::nonce();
    let plain = SecretPlain {
        kind: SecretPlain::KIND.into(),
        action,
        target: target.clone(),
        name: name.clone(),
        signer: node.name.clone(),
        value: std::mem::take(&mut *value),
        at: now_ms(),
        nonce: nonce.clone(),
        env,
        file,
        session,
        tenant: None,
    };
    let body = zeroize::Zeroizing::new(serde_json::to_string(&plain).map_err(|e| RpcError::internal(e.to_string()))?);
    drop(plain);
    let signed =
        SignedPut { sig: key.sign_secret_put(body.as_bytes()), body: body.to_string(), device: None, passkey: None };
    let bytes = zeroize::Zeroizing::new(serde_json::to_vec(&signed).map_err(|e| RpcError::internal(e.to_string()))?);
    drop(signed);
    let sealed = crate::sync::seal_planned(&target, &plan, &bytes).map_err(|e| RpcError::refused(e.to_string()))?;
    let r: SecretPutResult = peer
        .request_within(
            l::method::SECRET_PUT,
            &SecretPut { target: target.clone(), name, action, sealed },
            Duration::from_secs(60),
        )
        .await?;
    if !r.ok {
        return Err(RpcError::refused(r.error.unwrap_or_else(|| "refused".into())));
    }
    if r.receipt.as_deref() != Some(receipt(&nonce).as_str()) {
        return Err(RpcError::refused(format!(
            "the control plane said it was done, but {target}'s receipt is missing or wrong: it may not have arrived"
        )));
    }
    if let Err(e) = crate::sync::record_anchors(node, held).await {
        tracing::warn!(target = %target, "recording its anchor after the put: {}", e.message);
    }
    Ok(json!({"ok": true, "told": r.told}))
}

/// What may go with a put beside its value: a credential's variable name, a bare file name, a plain session name.
pub fn check_extras(env: Option<&str>, file: Option<&str>, session: Option<&str>) -> Result<(), String> {
    if let Some(e) = env
        && !l::put_env_ok(e)
    {
        return Err(format!(
            "{e:?} can't be a put secret's variable: upper case, ending in {} (never a variable that changes how \
             programs run)",
            l::PUT_ENV_ENDINGS.join(", ")
        ));
    }
    if let Some(f) = file
        && !l::put_file_ok(f)
    {
        return Err(format!(
            "{f:?} isn't a file name for a put secret: letters, digits, -, _ and ., no folders (it goes in \
             ~/.local/share/fleetlayer/secret-files)"
        ));
    }
    if let Some(s) = session
        && (s.len() > 200 || s.chars().any(char::is_control))
    {
        return Err("a session name without control characters".into());
    }
    Ok(())
}

/// What a put says when its target is offline: the plane says the same.
pub fn offline(target: &str) -> String {
    format!("{target} is offline; try again when it's back (a put secret is never kept anywhere to send later)")
}

/// Make sure `target` has proven its post-quantum key before anything secret is sealed to it, with a probe through the
/// put relay (checked by access control as the put itself is), and record the proof on its pin for every later seal.
async fn prove(
    node: &Arc<Node>,
    peer: &fleetlayer_plugin::Peer,
    target: &str,
    name: &str,
    plan: crate::pq::Plan,
) -> Result<crate::pq::Plan, RpcError> {
    let crate::pq::Plan::Nested { x25519, pq, proven: false } = plan else { return Ok(plan) };
    let (c, plain) = crate::pq::challenge(&node.name, target).map_err(|e| RpcError::internal(e.to_string()))?;
    let sealed = crate::pq::seal_nested(&x25519, &pq, &plain).map_err(|e| RpcError::refused(e.to_string()))?;
    let req = SecretPut { target: target.into(), name: name.into(), action: PutAction::Probe, sealed };
    let r: SecretPutResult = peer.request_within(l::method::SECRET_PUT, &req, Duration::from_secs(60)).await?;
    let expected = crate::pq::answer(&node.name, target, &pq, &c);
    match r.proof {
        Some(got) if crate::pq::answer_matches(&got, &expected) => {
            let _guard = node.sync.lock.lock().await;
            let path = crate::sync::state_dir(node).join("known-keys.json");
            let mut pins = crate::sync::read_map(&path);
            crate::pq::mark_proven(&mut pins, target, &pq, now_s());
            crate::sync::write_map(&path, &pins).map_err(RpcError::internal)?;
            Ok(crate::pq::Plan::Nested { x25519, pq, proven: true })
        }
        Some(_) => Err(RpcError::refused(format!(
            "node {target} didn't prove its post-quantum key: the answer doesn't match (a key someone swapped in?); \
             nothing secret goes to it"
        ))),
        None => Err(RpcError::refused(
            r.error.unwrap_or_else(|| format!("node {target} hasn't proven its post-quantum key")),
        )),
    }
}

/// The control plane brings a put, a removal or a probe for this node.
pub async fn deliver(node: &Arc<Node>, d: SecretDeliver) -> SecretPutResult {
    match receive(node, &d).await {
        Ok(r) => r,
        Err(e) => {
            if l::secret_name_ok(&d.name) {
                tracing::warn!(name = %d.name, by = %d.by, "a put secret refused: {e}");
            }
            SecretPutResult { ok: false, error: Some(e), ..Default::default() }
        }
    }
}

/// The names this node goes by: its own, and the one the plane welcomed it as.
async fn my_names(node: &Node) -> Vec<String> {
    let mut out = vec![node.name.clone()];
    out.extend(node.link.welcomed().await.filter(|w| *w != node.name));
    out
}

/// The node `by` (as the plane names a sender: `-@<node>`, `<tab>@<node>`) is on.
fn node_of(by: &str) -> &str {
    by.rsplit_once('@').map_or(by, |(_, n)| n)
}

/// Check what a put says inside against where it arrived: the kind, the action, this node, the name, the node the plane
/// says sent it, when it was sealed, and the last put or removal of that name this node holds.
pub fn check_plain(
    p: &SecretPlain,
    d: &SecretDeliver,
    me: &[String],
    now: i64,
    held: Option<&Meta>,
) -> Result<(), String> {
    if p.kind != SecretPlain::KIND {
        return Err("not a put secret".into());
    }
    if p.action != d.action || p.action == PutAction::Probe {
        return Err("it was sealed as another action".into());
    }
    if !me.contains(&p.target) {
        return Err(format!("it was sealed for {}, not this node", p.target));
    }
    if p.name != d.name {
        return Err(format!("it was sealed as {}, not {}", p.name, d.name));
    }
    if p.signer != node_of(&d.by) {
        return Err(format!("it was signed by {}, but came from {}", p.signer, node_of(&d.by)));
    }
    if p.at < now - SecretPlain::MAX_AGE || p.at > now + SecretPlain::CLOCK_SLACK {
        return Err("it was sealed too long ago (or the sealing machine's clock is wrong): put it again".into());
    }
    if let Some(h) = held {
        if h.at >= p.at {
            return Err("this node holds a put or removal of it sealed at the same time or later".into());
        }
        if !h.removed && h.by != p.signer {
            return Err(format!(
                "{} was put here by {}: only {} replaces or removes it (or this node's own user, with `fleetlayer \
                 secrets remove {}` here)",
                d.name, h.by, h.by, d.name
            ));
        }
    }
    match p.action {
        PutAction::Put if p.value.is_empty() => Err("an empty value".into()),
        PutAction::Put => check_extras(p.env.as_deref(), p.file.as_deref(), p.session.as_deref()),
        _ => Ok(()),
    }
}

async fn receive(node: &Arc<Node>, d: &SecretDeliver) -> Result<SecretPutResult, String> {
    if !l::secret_name_ok(&d.name) {
        return Err("not a secret name".into());
    }
    // Both layers, or refused: a copy with the X25519 layer alone doesn't open.
    let opened =
        crate::pq::open(&node.identity, &node.pq_identity, &d.sealed).map_err(|e| format!("opening it: {e}"))?;
    if d.action == PutAction::Probe {
        let (c, source, target) = crate::pq::challenge_of(&opened).map_err(|e| e.to_string())?;
        // Only a probe for this node, from the node the plane says sent it.
        if !my_names(node).await.contains(&target) || source != node_of(&d.by) {
            return Err("a post-quantum probe for another node, or from someone else".into());
        }
        let proof = crate::pq::answer(&source, &target, &node.pq_public_key, &c);
        return Ok(SecretPutResult { ok: true, proof: Some(proof), ..Default::default() });
    }
    let signed: SignedPut = serde_json::from_slice(&opened).map_err(|_| "not a signed put".to_string())?;
    drop(opened);
    let plain: SecretPlain = serde_json::from_str(&signed.body).map_err(|_| "not a put secret".to_string())?;
    let now = now_ms();
    let me = my_names(node).await;
    // A first look before anything is fetched; checked again under the lock against what's held then.
    check_plain(&plain, d, &me, now, None)?;
    match (&signed.device, &signed.passkey) {
        (Some(_), Some(_)) => return Err("a put is signed by a device or a passkey, not both".into()),
        (Some(device), None) => device_check(node, device, &plain, &signed).await?,
        (None, Some(pk)) => passkey::passkey_check(node, pk, &plain, &signed).await?,
        (None, None) => {
            if plain.signer.contains(':') {
                return Err("a node's signature can't put a secret as a person".into());
            }
            let key = signer_key(node, &plain.signer).await.map_err(|why| {
                if crate::hosted::untrusted(node) {
                    crate::hosted::refuse(node, "a secret put from a node that isn't anchored", &why).message
                } else {
                    why
                }
            })?;
            fleetlayer_secrets::workload::verify_secret_put(signed.body.as_bytes(), &signed.sig, &key)?;
        }
    }
    let _guard = LOCK.lock().await;
    let mut metas = metas(&node.home);
    check_plain(&plain, d, &me, now, metas.get(&d.name))?;
    if let Some(f) = metas.get(FLOOR).filter(|f| f.at >= plain.at) {
        let at = jiff::Timestamp::from_millisecond(f.at - SecretPlain::CLOCK_SLACK)
            .map_or(String::new(), |t| format!(" at {t}"));
        return Err(format!("it was sealed before this node's put secrets were forgotten{at}: put it again"));
    }
    let r = match plain.action {
        PutAction::Remove => {
            drop_entry(node, &mut metas, &d.name, plain.at, &plain.signer)?;
            false
        }
        _ => store(node, &mut metas, &plain)?,
    };
    drop(_guard);
    node.secrets.refresh();
    Ok(SecretPutResult { ok: true, receipt: Some(receipt(&plain.nonce)), told: r, ..Default::default() })
}

/// How many device puts a minute this node looks up a key for: each costs a request to the sign-in service before its
/// signature can be checked.
const DEVICE_ASKS_PER_MINUTE: u32 = 30;

static DEVICE_ASKS: tokio::sync::Mutex<PerMinute> = tokio::sync::Mutex::const_new(PerMinute { minute: 0, count: 0 });

struct PerMinute {
    minute: i64,
    count: u32,
}

impl PerMinute {
    fn allow(&mut self, now_ms: i64) -> bool {
        let minute = now_ms / 60_000;
        if minute != self.minute {
            (self.minute, self.count) = (minute, 0);
        }
        self.count += 1;
        self.count <= DEVICE_ASKS_PER_MINUTE
    }
}

/// A put a person's phone or computer signed (sc-10117 stage 2): the device's approver key as the sign-in service pins
/// it now (asked each time, never cached, so a removed device or someone who left fails at once), for the person the
/// put names, in this node's own fleet; its signature over the body; and this node's owner, as the sign-in service
/// records it (an answer at most a minute old), being that person, or the person listed in `identity:
/// put_secrets_from`. Never the plane's word for any of it.
async fn device_check(
    node: &Node,
    device: &DeviceSigner,
    plain: &SecretPlain,
    signed: &SignedPut,
) -> Result<(), String> {
    if plain.signer != l::person_signer(&device.person) {
        return Err("it names another signer than the device's person".into());
    }
    let Some(identity) = &node.workload_identity else {
        return Err(
            "a secret from a phone or computer needs this node to have a sign-in service (identity: in node.yaml)"
                .into(),
        );
    };
    // A device names this node by its own name only, never one the plane welcomed it as.
    if plain.target != node.name {
        return Err(format!("it was sealed for {}, not this node", plain.target));
    }
    let issuer = crate::openbao::issuer(node)?;
    let tenant = crate::openbao::my_tenant(node).await?;
    if plain.tenant.as_deref() != Some(tenant.as_str()) {
        return Err("it was put in another fleet than this node's".into());
    }
    if !DEVICE_ASKS.lock().await.allow(now_ms()) {
        return Err("too many puts from phones and computers this minute: try again shortly".into());
    }
    let pin = crate::openbao::pinned_key(&issuer, &device.approver_key).await?;
    check_device(device, &pin, &tenant, signed)?;
    let owner = crate::openbao::owner_of(node, &node.name, 60).await;
    device_may_put(&device.person, owner, &identity.put_secrets_from)
}

/// A device's signature on a put, against its key as the sign-in service pins it (`pin`) and this node's `tenant`.
pub(crate) fn check_device(
    device: &DeviceSigner,
    pin: &crate::openbao::Pin,
    tenant: &str,
    signed: &SignedPut,
) -> Result<(), String> {
    check_device_sig(device, pin, tenant, &l::device_put_message(signed.body.as_bytes()), &signed.sig)
}

/// A device's signature `sig` (base64url) over `message`, against its key as the sign-in service pins it (`pin`), for
/// the person it names, in this node's `tenant`: a put's ([`check_device`]) or a sealed say's (`crate::sealed_say`).
pub(crate) fn check_device_sig(
    device: &DeviceSigner,
    pin: &crate::openbao::Pin,
    tenant: &str,
    message: &[u8],
    sig: &str,
) -> Result<(), String> {
    use base64::Engine;
    if pin.tenant != tenant {
        return Err("the device's key is pinned in another fleet than this node's".into());
    }
    if pin.person != device.person {
        return Err("the device's key is pinned for someone other than the person the put names".into());
    }
    let key = base64::engine::general_purpose::STANDARD
        .decode(&pin.sign_key)
        .map_err(|_| "the sign-in service's key for the device isn't base64".to_string())?;
    let admin = fleetlayer_plane::root::Admin::new(fleetlayer_plane::root::Alg::ES256, &key)?;
    let sig = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(sig)
        .map_err(|_| "the device's signature isn't base64url".to_string())?;
    admin
        .verifies(message, &sig)
        .map_err(|_| "the device's signature doesn't match its key at the sign-in service".to_string())
}

/// Whether `person`'s devices may put secrets on this node: its owner (`owner`, the sign-in service's word), or listed
/// in `identity: put_secrets_from`. A node owned by nobody, a team or someone else, or whose owner can't be checked
/// now, takes none from anyone it doesn't list.
pub(crate) fn device_may_put(
    person: &str,
    owner: Result<Option<String>, String>,
    put_from: &[String],
) -> Result<(), String> {
    if put_from.iter().any(|p| p == person) {
        return Ok(());
    }
    match owner {
        Ok(Some(o)) if o == person => Ok(()),
        Ok(Some(o)) => Err(format!(
            "this node is {o}'s: only its owner's phones and computers put secrets on it (or a person its identity: \
             put_secrets_from lists)"
        )),
        Ok(None) => {
            Err("this node has no owner at the sign-in service, so phones and computers put secrets on it only for \
                         people its identity: put_secrets_from lists"
                .into())
        }
        Err(e) => Err(format!("whose node this is can't be checked now: {e}")),
    }
}

/// The key `signer` signs puts with, as this node holds it: the one its anchor at the sign-in service names, else the
/// one pinned the first time it put something here (`put-senders.json`), refusing a change until a person removes the
/// pin. This node's own key for its own puts.
pub(crate) async fn signer_key(node: &Node, signer: &str) -> Result<[u8; 32], String> {
    if signer == node.name {
        let own = fleetlayer_secrets::workload::NodeKey::load_or_create(&crate::openbao::key_path(node))?;
        return Ok(own.public_bytes());
    }
    let (listed, raw) = listed_sign_key(node, signer).await?;
    let fingerprint = fleetlayer_secrets::workload::fingerprint(&raw);
    let anchor =
        crate::sealed::anchored(node).await.into_iter().find(|(n, _)| n == signer).and_then(|(_, p)| p.anchored);
    let listed = listed.as_str();
    if let Some(a) = anchor {
        return if a.key == fingerprint {
            Ok(raw)
        } else {
            Err(format!("{signer}'s sign key isn't the one its anchor at the sign-in service names: refused"))
        };
    }
    // From a plane the node doesn't trust, the fleet's list of keys is only its word: a sender is believed by its anchor
    // alone, never pinned on first use (sc-10787).
    if crate::hosted::untrusted(node) {
        return Err(format!(
            "{signer} isn't anchored at the sign-in service, so the key the control plane lists for it can't be \
             checked: a person confirms {signer} there first"
        ));
    }
    let _guard = node.sync.lock.lock().await;
    let path = crate::sync::state_dir(node).join("put-senders.json");
    let mut pins = crate::sync::read_map(&path);
    match pins.get(signer).and_then(Value::as_str) {
        Some(pinned) if pinned == listed => Ok(raw),
        Some(_) => Err(format!(
            "{signer}'s sign key changed since it first put a secret here: if it was rebuilt, remove its entry from \
             ~/.local/state/fleetlayer/put-senders.json on {}",
            node.name
        )),
        None => {
            pins.insert(signer.to_string(), json!(listed));
            crate::sync::write_map(&path, &pins).map_err(|e| e.to_string())?;
            tracing::info!(%signer, %fingerprint, "pinned a node's sign key for put secrets, the first time it put one");
            Ok(raw)
        }
    }
}

/// The sign key the fleet lists for `signer`, as listed and raw: only the control plane's word until it's checked
/// against the node's anchor or a pin.
pub(crate) async fn listed_sign_key(node: &Node, signer: &str) -> Result<(String, [u8; 32]), String> {
    let peer = node.link.peer().await.ok_or("this node isn't linked to a control plane now")?;
    let fleet: Value = peer.request(l::method::FLEET, &json!({})).await.map_err(|e| e.message)?;
    let listed = fleet["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|n| n["name"] == signer)
        .and_then(|n| n["signKey"].as_str())
        .ok_or_else(|| format!("{signer} has no sign key the fleet lists, so what it signed can't be checked"))?
        .to_string();
    let raw = fleetlayer_secrets::workload::public_key(&listed)?;
    Ok((listed, raw))
}

/// Keep a put: the registry and the metadata first, then its file; a file that can't be written puts both back.
/// Answers whether the session it names was told.
fn store(node: &Arc<Node>, metas: &mut BTreeMap<String, Meta>, p: &SecretPlain) -> Result<bool, String> {
    let live = metas.iter().filter(|(n, m)| !m.removed && **n != p.name).count();
    if live >= MAX_HELD {
        return Err(format!("this node holds {MAX_HELD} put secrets already: remove some first"));
    }
    if let Some(f) = &p.file
        && let Some((other, _)) = metas.iter().find(|(n, m)| !m.removed && **n != p.name && m.file.as_ref() == Some(f))
    {
        return Err(format!("file {f} holds the put secret {other}: choose another file name"));
    }
    // A variable another secret sets stays its: a second put can't take over what `fleetlayer secrets run` sets it to.
    if let Some(e) = &p.env
        && let Some((other, _)) = metas.iter().find(|(n, m)| !m.removed && **n != p.name && m.env.as_ref() == Some(e))
    {
        return Err(format!("the put secret {other} sets {e}: choose another variable"));
    }
    let path = p.file.as_deref().map(|f| file_path(&node.home, f)).transpose()?;
    let reference = reference(&p.name);
    let before_registry = registry::read(&node.home, SOURCE);
    let before = metas.clone();
    let old_file = metas.get(&p.name).filter(|m| !m.removed).and_then(|m| m.file.clone());
    let mut held = before_registry.clone();
    held.retain(|s| s.reference != reference);
    held.push(Secret { reference: reference.clone(), value: p.value.clone() });
    registry::register(&node.home, SOURCE, &held).map_err(|e| format!("keeping it: {e}"))?;
    metas.insert(
        p.name.clone(),
        Meta { at: p.at, by: p.signer.clone(), env: p.env.clone(), file: p.file.clone(), removed: false },
    );
    let written = save_metas(&node.home, metas).map_err(|e| format!("keeping it: {e}")).and_then(|()| match &path {
        Some(f) => {
            let ours: Vec<PathBuf> = old_file
                .iter()
                .filter(|o| Some(*o) == p.file.as_ref())
                .map(|o| files_dir(&node.home).join(o))
                .collect();
            fleetlayer_secrets::write::owned(f, &p.value, &ours, "fleetlayer secrets put")
        }
        None => Ok(()),
    });
    if let Err(e) = written {
        let _ = registry::register(&node.home, SOURCE, &before_registry);
        let _ = save_metas(&node.home, &before);
        *metas = before;
        return Err(e);
    }
    if let Some(old) = old_file.filter(|o| Some(o) != p.file.as_ref()) {
        let _ = std::fs::remove_file(files_dir(&node.home).join(old));
    }
    node.audit.note("apply", &format!("secret:{}", p.name), &format!("put by {}", p.signer));
    tracing::info!(name = %p.name, by = %p.signer, "a secret was put on this node");
    Ok(match &p.session {
        Some(session) => {
            let text = notice(&p.name, &reference, p.env.as_deref(), path.as_deref());
            let node = node.clone();
            let session = session.clone();
            // Told once the lock is released; whether it arrived doesn't change the put.
            tokio::spawn(async move { tell(&node, &session, &text).await });
            true
        }
        None => false,
    })
}

/// Remove a put secret, leaving a tombstone at `at`. `by` names who removed it, for the audit note.
fn drop_entry(node: &Node, metas: &mut BTreeMap<String, Meta>, name: &str, at: i64, by: &str) -> Result<(), String> {
    let reference = reference(name);
    let mut held = registry::read(&node.home, SOURCE);
    if metas.get(name).is_none_or(|m| m.removed) && !held.iter().any(|s| s.reference == reference) {
        // Still recorded, so a put sealed before this removal can't arrive after it and be kept.
        if metas.get(name).is_none_or(|m| m.at < at) {
            metas.insert(name.to_string(), Meta { at, by: by.to_string(), removed: true, ..Default::default() });
            save_metas(&node.home, metas).map_err(|e| format!("removing it: {e}"))?;
        }
        return Err(format!("no secret named {name} is on this node"));
    }
    // Its sessions may have seen it: keep redacting it until the node restarts.
    node.secrets.remember_all();
    held.retain(|s| s.reference != reference);
    registry::register(&node.home, SOURCE, &held).map_err(|e| format!("removing it: {e}"))?;
    let file = metas.get(name).and_then(|m| m.file.clone());
    metas.insert(name.to_string(), Meta { at, by: by.to_string(), removed: true, ..Default::default() });
    save_metas(&node.home, metas).map_err(|e| format!("removing it: {e}"))?;
    if let Some(f) = file {
        let _ = std::fs::remove_file(files_dir(&node.home).join(f));
    }
    node.audit.note("remove", &format!("secret:{name}"), &format!("removed by {by}"));
    Ok(())
}

/// `fleetlayer secrets remove <name>` on this node itself (`node/secrets_remove`): its own user removes a secret put
/// here, whoever put it.
pub async fn remove_here(node: &Arc<Node>, name: &str) -> Result<Value, RpcError> {
    if !l::secret_name_ok(name) {
        return Err(RpcError::invalid_params(format!("{name:?} isn't a secret name")));
    }
    let _guard = LOCK.lock().await;
    let mut metas = metas(&node.home);
    // Later than anything sealed so far, so nothing sealed before this removal brings it back.
    let at = now_ms() + SecretPlain::CLOCK_SLACK + 1;
    drop_entry(node, &mut metas, name, at, "this node's user").map_err(RpcError::refused)?;
    drop(_guard);
    node.secrets.refresh();
    Ok(json!({"removed": name}))
}

/// Remove every put secret's file and metadata (`fleetlayer secrets forget`; the registry goes with the rest). Answers
/// whether there was any.
pub fn forget(home: &Path) -> bool {
    let metas = metas(home);
    for f in metas.values().filter_map(|m| m.file.as_ref()) {
        let _ = std::fs::remove_file(files_dir(home).join(f));
    }
    // Every name's tombstone goes; one floor stays, so nothing sealed before this is taken after it.
    let floor =
        Meta { at: now_ms() + SecretPlain::CLOCK_SLACK, by: "forgotten".into(), removed: true, ..Default::default() };
    let kept = BTreeMap::from([(FLOOR.to_string(), floor)]);
    if save_metas(home, &kept).is_err() {
        let _ = std::fs::remove_file(registry::put_meta_path(home));
    }
    metas.keys().any(|n| n != FLOOR)
}

/// The entry in `put-secrets.json` that holds the time before which nothing is taken (left by `forget`): never a
/// secret's name, which starts with a letter or digit.
const FLOOR: &str = "*";

/// What the session a put names is told: the name and how to use it, never the value.
pub fn notice(name: &str, reference: &str, env: Option<&str>, file: Option<&Path>) -> String {
    let mut how =
        format!("use it as {reference} with `fleetlayer secrets run` (`X={reference} fleetlayer secrets run -- …`)");
    if let Some(e) = env {
        how.push_str(&format!("; `fleetlayer secrets run` also sets ${e} to it"));
    }
    if let Some(f) = file {
        how.push_str(&format!("; it's also in {}", f.display()));
    }
    format!(
        "A secret named {name} was put on this machine for you: {how}. Its value isn't shown to you; don't print it."
    )
}

async fn tell(node: &Node, session: &str, text: &str) -> bool {
    let from = fleetlayer_protocol::ext::From { label: "Fleetlayer".into(), ..Default::default() };
    let marks = crate::deliver::Marks { queue: true, ..Default::default() };
    match crate::deliver::send(node, session, text, from, None, marks).await {
        Ok(_) => true,
        Err(e) => {
            tracing::info!(%session, "couldn't tell a session about a put secret: {}", e.message);
            false
        }
    }
}

#[path = "secret_put_passkey.rs"]
mod passkey;

#[cfg(test)]
#[path = "secret_put_e2e_tests.rs"]
mod e2e_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// A device's put checks out only with its key as the sign-in service pins it, for the person the put names, in
    /// this node's fleet, signed under the device domain over exactly this body (sc-10117 stage 2).
    #[test]
    fn a_devices_put_is_checked_against_its_pinned_key() {
        use base64::Engine;
        use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
        let rng = ring::rand::SystemRandom::new();
        let new_key = || {
            let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng).unwrap()
        };
        let (phone, other) = (new_key(), new_key());
        let std = |k: &EcdsaKeyPair| base64::engine::general_purpose::STANDARD.encode(k.public_key().as_ref());
        let pin = crate::openbao::Pin { tenant: "t_home".into(), person: "p_a".into(), sign_key: std(&phone) };
        let device = DeviceSigner { person: "p_a".into(), approver_key: "apk_1".into() };
        let body = r#"{"kind":"fleetlayer.dev/secret-put/1"}"#;
        let sign = |k: &EcdsaKeyPair, msg: &[u8]| {
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(k.sign(&rng, msg).unwrap().as_ref())
        };
        let signed =
            |sig: String, body: &str| SignedPut { body: body.into(), sig, device: Some(device.clone()), passkey: None };
        let good = signed(sign(&phone, &l::device_put_message(body.as_bytes())), body);
        assert_eq!(check_device(&device, &pin, "t_home", &good), Ok(()));
        // Another fleet, another person's key, another key, a tampered body, a signature without the device domain.
        assert!(check_device(&device, &pin, "t_acme", &good).unwrap_err().contains("another fleet"));
        let theirs = crate::openbao::Pin { person: "p_b".into(), ..pin.clone() };
        assert!(check_device(&device, &theirs, "t_home", &good).unwrap_err().contains("someone other"));
        let wrong = signed(sign(&other, &l::device_put_message(body.as_bytes())), body);
        assert!(check_device(&device, &pin, "t_home", &wrong).unwrap_err().contains("doesn't match"));
        let tampered = signed(good.sig.clone(), r#"{"kind":"fleetlayer.dev/secret-put/1","x":1}"#);
        assert!(check_device(&device, &pin, "t_home", &tampered).is_err());
        let bare = signed(sign(&phone, body.as_bytes()), body);
        assert!(check_device(&device, &pin, "t_home", &bare).is_err(), "no device domain");
    }

    /// Only the node's owner (the sign-in service's word) or someone `put_secrets_from` lists puts from a device; a
    /// node owned by nobody, a team or someone else, or whose owner can't be checked, takes none.
    #[test]
    fn only_the_owner_or_a_listed_person_puts_from_a_device() {
        let owned = |o: &str| Ok(Some(o.to_string()));
        assert_eq!(device_may_put("p_a", owned("p_a"), &[]), Ok(()));
        assert!(device_may_put("p_b", owned("p_a"), &[]).unwrap_err().contains("p_a's"));
        assert!(device_may_put("p_a", owned("team:ops"), &[]).is_err(), "a team's node");
        assert!(device_may_put("p_a", Ok(None), &[]).unwrap_err().contains("no owner"));
        assert!(device_may_put("p_a", Err("down".into()), &[]).unwrap_err().contains("can't be checked"));
        // Listed: allowed whoever owns it, even when the owner can't be checked.
        let listed = ["p_b".to_string()];
        assert_eq!(device_may_put("p_b", owned("p_a"), &listed), Ok(()));
        assert_eq!(device_may_put("p_b", Err("down".into()), &listed), Ok(()));
    }

    /// A variable another put secret sets stays its; a removal of a name that isn't there still keeps out a put sealed
    /// before it; after `forget`, nothing sealed before it is taken (hosted audit's M1, M2 and its replay note).
    #[tokio::test]
    async fn no_put_takes_over_another_secrets_variable_or_comes_back_after_its_removal() {
        crate::test_watchdog::watch();
        let home = tempfile::tempdir().unwrap();
        let node = Node::for_test(home.path());
        let now = now_ms();
        let mut metas = BTreeMap::new();
        let gh = SecretPlain { name: "gh".into(), env: Some("GITHUB_TOKEN".into()), ..plain(PutAction::Put, now) };
        store(&node, &mut metas, &gh).unwrap();
        let shadow = SecretPlain { name: "a_gh".into(), signer: "gamma".into(), ..gh.clone() };
        let e = store(&node, &mut metas, &shadow).unwrap_err();
        assert!(e.contains("gh sets GITHUB_TOKEN"), "{e}");
        assert_eq!(registry::put_env(home.path()), [("GITHUB_TOKEN".to_string(), "secret://gh".to_string())]);
        // The same name again may keep its variable.
        store(&node, &mut metas, &SecretPlain { at: now + 1, ..gh.clone() }).unwrap();
        // Removed: its variable is free, and run sets nothing for it.
        drop_entry(&node, &mut metas, "gh", now + 2, "alpha").unwrap();
        assert!(registry::put_env(home.path()).is_empty());
        store(&node, &mut metas, &SecretPlain { at: now + 3, ..shadow }).unwrap();

        // A removal before its put: refused, but recorded, so the put sealed earlier is refused after it.
        let e = drop_entry(&node, &mut metas, "later", now + 5, "alpha").unwrap_err();
        assert!(e.contains("no secret named later"), "{e}");
        let early = SecretPlain { name: "later".into(), ..plain(PutAction::Put, now + 4) };
        let d = SecretDeliver { name: "later".into(), ..deliver(PutAction::Put) };
        let held = super::metas(home.path());
        assert!(check_plain(&early, &d, &["beta".into()], now + 6, held.get("later")).is_err());

        // Forgotten: every name goes, and a copy sealed before it is refused by the floor that stays.
        assert!(forget(home.path()));
        let left = super::metas(home.path());
        assert_eq!(left.keys().collect::<Vec<_>>(), ["*"]);
        assert!(left["*"].at >= now_ms(), "a floor at least as late as the forget");
        assert!(registry::put_env(home.path()).is_empty());
        assert!(!forget(home.path()), "nothing left but the floor");
    }

    #[test]
    fn device_lookups_are_limited_per_minute() {
        let mut p = PerMinute { minute: 0, count: 0 };
        assert!((0..DEVICE_ASKS_PER_MINUTE).all(|_| p.allow(60_000)));
        assert!(!p.allow(60_001));
        assert!(p.allow(120_000), "a new minute");
    }

    fn plain(action: PutAction, at: i64) -> SecretPlain {
        SecretPlain {
            kind: SecretPlain::KIND.into(),
            action,
            target: "beta".into(),
            name: "openai".into(),
            signer: "alpha".into(),
            value: if action == PutAction::Put { "v".repeat(20) } else { String::new() },
            at,
            nonce: "n".into(),
            env: None,
            file: None,
            session: None,
            tenant: None,
        }
    }

    fn deliver(action: PutAction) -> SecretDeliver {
        SecretDeliver { name: "openai".into(), action, sealed: String::new(), by: "-@alpha".into() }
    }

    #[test]
    fn a_put_is_checked_against_where_it_arrived() {
        let me = vec!["beta".to_string()];
        let now = 1_000_000_000;
        let ok = |p: &SecretPlain, d: &SecretDeliver, held: Option<&Meta>| check_plain(p, d, &me, now, held);
        assert!(ok(&plain(PutAction::Put, now), &deliver(PutAction::Put), None).is_ok());
        // For another node, renamed, another action, from another node than signed it.
        let mut p = plain(PutAction::Put, now);
        p.target = "gamma".into();
        assert!(ok(&p, &deliver(PutAction::Put), None).unwrap_err().contains("sealed for gamma"));
        let mut d = deliver(PutAction::Put);
        d.name = "other".into();
        assert!(ok(&plain(PutAction::Put, now), &d, None).unwrap_err().contains("sealed as openai"));
        assert!(
            ok(&plain(PutAction::Put, now), &deliver(PutAction::Remove), None).is_err(),
            "a put relayed as removal"
        );
        let mut d = deliver(PutAction::Put);
        d.by = "-@gamma".into();
        assert!(ok(&plain(PutAction::Put, now), &d, None).unwrap_err().contains("signed by alpha"));
        let mut d = deliver(PutAction::Put);
        d.by = "app@alpha".into();
        assert!(ok(&plain(PutAction::Put, now), &d, None).is_ok(), "a session of the signing node");
        let mut p = plain(PutAction::Put, now);
        p.kind = "other".into();
        assert!(ok(&p, &deliver(PutAction::Put), None).is_err());
        // Too old, or from the future.
        let stale = now - SecretPlain::MAX_AGE - 1;
        assert!(
            ok(&plain(PutAction::Put, stale), &deliver(PutAction::Put), None).unwrap_err().contains("too long ago")
        );
        assert!(
            ok(&plain(PutAction::Put, now + SecretPlain::CLOCK_SLACK + 1), &deliver(PutAction::Put), None).is_err()
        );
        // Not newer than the last put or removal held (a replay, or one sealed before a removal).
        let held = Meta { at: now, by: "alpha".into(), ..Default::default() };
        assert!(ok(&plain(PutAction::Put, now), &deliver(PutAction::Put), Some(&held)).is_err());
        let tomb = Meta { at: now - 5_000, by: "this node's user".into(), removed: true, ..Default::default() };
        assert!(ok(&plain(PutAction::Put, now - 10_000), &deliver(PutAction::Put), Some(&tomb)).is_err());
        assert!(
            ok(&plain(PutAction::Put, now), &deliver(PutAction::Put), Some(&tomb)).is_ok(),
            "after a removal, anew"
        );
        // A name stays with the node that put it.
        let theirs = Meta { at: now - 50_000, by: "gamma".into(), ..Default::default() };
        let e = ok(&plain(PutAction::Put, now), &deliver(PutAction::Put), Some(&theirs)).unwrap_err();
        assert!(e.contains("put here by gamma"), "{e}");
        assert!(ok(&plain(PutAction::Remove, now), &deliver(PutAction::Remove), Some(&theirs)).is_err());
        // A person's device puts as `person:<id>`, from the plane as the same; it owns its names as a node does.
        let mut mine = plain(PutAction::Put, now);
        mine.signer = l::person_signer("p_a");
        let from_person = SecretDeliver { by: l::person_signer("p_a"), ..deliver(PutAction::Put) };
        assert!(ok(&mine, &from_person, None).is_ok());
        assert!(ok(&mine, &deliver(PutAction::Put), None).is_err(), "relayed as a node's");
        let alphas = Meta { at: now - 50_000, by: "alpha".into(), ..Default::default() };
        assert!(ok(&mine, &from_person, Some(&alphas)).unwrap_err().contains("put here by alpha"));
        let persons = Meta { at: now - 50_000, by: l::person_signer("p_a"), ..Default::default() };
        assert!(
            ok(&plain(PutAction::Put, now), &deliver(PutAction::Put), Some(&persons)).is_err(),
            "a node over a person's"
        );
        assert!(ok(&mine, &from_person, Some(&persons)).is_ok());
        // What goes with it.
        let mut p = plain(PutAction::Put, now);
        p.env = Some("LD_PRELOAD".into());
        assert!(ok(&p, &deliver(PutAction::Put), None).is_err());
        p.env = None;
        p.file = Some("../x".into());
        assert!(ok(&p, &deliver(PutAction::Put), None).is_err());
    }

    #[test]
    fn variables_and_files_are_a_credentials_only() {
        for good in ["OPENAI_API_KEY", "GITHUB_TOKEN", "DB_PASSWORD", "STRIPE_SECRET", "X_PAT"] {
            assert!(l::put_env_ok(good), "{good}");
        }
        for bad in [
            "LD_PRELOAD",
            "DYLD_INSERT_LIBRARIES",
            "NODE_OPTIONS",
            "BASH_ENV",
            "PATH",
            "HTTPS_PROXY",
            "ANTHROPIC_BASE_URL",
            "PYTHONPATH",
            "GIT_SSH_COMMAND",
            "_KEY",
            "openai_key",
            "LD_LIBRARY_KEY",
        ] {
            assert!(!l::put_env_ok(bad), "{bad}");
        }
        assert!(l::put_file_ok("openai.key") && !l::put_file_ok(".bashrc") && !l::put_file_ok("a/b"));
    }

    #[test]
    fn files_go_only_in_their_own_folder_and_never_through_a_symlink() {
        let home = tempfile::tempdir().unwrap();
        let p = file_path(home.path(), "k").unwrap();
        assert_eq!(p, files_dir(home.path()).join("k"));
        let mode = std::fs::metadata(files_dir(home.path())).unwrap().permissions();
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777, 0o700);
        let other = tempfile::tempdir().unwrap();
        let h2 = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(h2.path().join(".local")).unwrap();
        std::os::unix::fs::symlink(other.path(), h2.path().join(".local/share")).unwrap();
        assert!(file_path(h2.path(), "k").unwrap_err().contains("symlink"));
        assert!(file_path(home.path(), "../k").is_err());
    }

    #[test]
    fn the_notice_names_the_secret_never_its_value() {
        let n = notice("openai", "secret://openai", Some("OPENAI_API_KEY"), Some(Path::new("/h/k")));
        assert!(n.contains("secret://openai") && n.contains("$OPENAI_API_KEY") && n.contains("/h/k"), "{n}");
    }

    #[test]
    fn a_receipt_is_bound_to_its_nonce() {
        assert_eq!(receipt("a"), receipt("a"));
        assert_ne!(receipt("a"), receipt("b"));
    }

    /// sc-10787: a plane the node doesn't trust lists a sender's key; it's never pinned on that word alone.
    #[tokio::test]
    async fn an_untrusted_plane_cant_vouch_for_a_senders_key() {
        crate::test_watchdog::watch();
        struct Fleet(String);
        #[async_trait::async_trait]
        impl fleetlayer_plugin::Handler for Fleet {
            async fn request(&self, _: &fleetlayer_plugin::Peer, method: &str, _: Value) -> Result<Value, RpcError> {
                match method {
                    l::method::FLEET => Ok(json!({"nodes": [{"name": "peer", "signKey": self.0}]})),
                    _ => Err(RpcError::method_not_found("not here")),
                }
            }
        }
        struct Nothing;
        #[async_trait::async_trait]
        impl fleetlayer_plugin::Handler for Nothing {
            async fn request(&self, _: &fleetlayer_plugin::Peer, _: &str, _: Value) -> Result<Value, RpcError> {
                Err(RpcError::method_not_found("nothing here"))
            }
        }
        for untrusted in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let key = fleetlayer_secrets::workload::NodeKey::load_or_create(&dir.path().join("k")).unwrap();
            let mut node = crate::Node::for_test(dir.path());
            Arc::get_mut(&mut node).unwrap().control = Some(crate::config::ControlConfig {
                url: "ws://10.0.0.5:7600/v1/link".into(),
                token_file: "/t".into(),
                untrusted: Some(untrusted),
            });
            let (a, b) = tokio::io::duplex(64 * 1024);
            let (ar, aw) = tokio::io::split(a);
            let (br, bw) = tokio::io::split(b);
            let (node_end, _) = fleetlayer_plugin::connect(ar, aw, Arc::new(Nothing));
            let (plane_end, _) = fleetlayer_plugin::connect(br, bw, Arc::new(Fleet(key.public())));
            node.link.set_peer_for_test(Some(node_end)).await;
            let got = signer_key(&node, "peer").await;
            if untrusted {
                let e = got.unwrap_err();
                assert!(e.contains("isn't anchored at the sign-in service"), "{e}");
                assert!(!crate::sync::state_dir(&node).join("put-senders.json").exists(), "nothing pinned");
            } else {
                assert_eq!(
                    got.unwrap(),
                    key.public_bytes(),
                    "a trusted control plane's list is pinned on first use, as before"
                );
            }
            drop(plane_end);
        }
    }
}
