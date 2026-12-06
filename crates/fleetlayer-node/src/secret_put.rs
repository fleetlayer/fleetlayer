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
    self as l, PutAction, SecretDeliver, SecretPlain, SecretPut, SecretPutResult, SignedPut,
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
    };
    let body = zeroize::Zeroizing::new(serde_json::to_string(&plain).map_err(|e| RpcError::internal(e.to_string()))?);
    drop(plain);
    let signed = SignedPut { sig: key.sign_secret_put(body.as_bytes()), body: body.to_string() };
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
    let key = signer_key(node, &plain.signer).await?;
    fleetlayer_secrets::workload::verify_secret_put(signed.body.as_bytes(), &signed.sig, &key)?;
    let _guard = LOCK.lock().await;
    let mut metas = metas(&node.home);
    check_plain(&plain, d, &me, now, metas.get(&d.name))?;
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

/// The key `signer` signs puts with, as this node holds it: the one its anchor at the sign-in service names, else the
/// one pinned the first time it put something here (`put-senders.json`), refusing a change until a person removes the
/// pin. This node's own key for its own puts.
async fn signer_key(node: &Node, signer: &str) -> Result<[u8; 32], String> {
    if signer == node.name {
        let own = fleetlayer_secrets::workload::NodeKey::load_or_create(&crate::openbao::key_path(node))?;
        return Ok(own.public_bytes());
    }
    let peer = node.link.peer().await.ok_or("this node isn't linked to a control plane now")?;
    let fleet: Value = peer.request(l::method::FLEET, &json!({})).await.map_err(|e| e.message)?;
    let listed = fleet["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|n| n["name"] == signer)
        .and_then(|n| n["signKey"].as_str())
        .ok_or_else(|| format!("{signer} has no sign key the fleet lists, so its put can't be checked"))?;
    let raw = fleetlayer_secrets::workload::public_key(listed)?;
    let fingerprint = fleetlayer_secrets::workload::fingerprint(&raw);
    let anchor =
        crate::sealed::anchored(node).await.into_iter().find(|(n, _)| n == signer).and_then(|(_, p)| p.anchored);
    if let Some(a) = anchor {
        return if a.key == fingerprint {
            Ok(raw)
        } else {
            Err(format!("{signer}'s sign key isn't the one its anchor at the sign-in service names: refused"))
        };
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
    let _ = std::fs::remove_file(registry::put_meta_path(home));
    !metas.is_empty()
}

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
