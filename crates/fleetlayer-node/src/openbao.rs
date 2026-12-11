//! OpenBao for this node's runs, with no long-lived OpenBao token on the machine (`docs/guides/openbao.md`):
//!
//! - **Identity.** The node's Ed25519 key (`~/.config/fleetlayer/node-sign-key`, `fleetlayer_secrets::workload`) signs
//!   each request to the sign-in service (`identity: {issuer}` in node.yaml). `fleetlayer identity enrol` asks for the
//!   key to be pinned, and a person confirms it there with their passkey; `fleetlayer move` carries the key, so a move
//!   needs no new confirmation, and a new key does.
//! - **Reads.** For `bao://<mount>/<path>[?version=N]#<field>` in a run (`openbao:` in node.yaml), the node gets a
//!   workload token from the sign-in service (a few minutes), logs in to OpenBao's JWT method with it as its role, and
//!   reads each KV v2 path. Nothing is cached: the next run logs in again. The token and OpenBao's are dropped as soon
//!   as the reads are done, and never logged; the values go to the caller over the node's own socket.
//!
//! The node process refuses core dumps and debugger attachment by other processes of its user once OpenBao is set up
//! (`PR_SET_DUMPABLE` off, Linux).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use fleetlayer_secrets::workload as wl;
use serde_json::{Value, json};

use crate::Node;

pub const DEFAULT_MOUNT: &str = "fleetlayer";
pub const DEFAULT_AUDIENCE: &str = "openbao-workload";
const TIMEOUT: Duration = Duration::from_secs(20);

/// Where the node's workload key is kept.
pub fn key_path(node: &Node) -> PathBuf {
    node.home.join(".config/fleetlayer/node-sign-key")
}

/// The KV v2 mount ask-each-time items live on (`openbao.ask_mount`): no plain policy names it, so a node reads them only
/// through an approval.
pub const DEFAULT_ASK_MOUNT: &str = "secret-ask";

pub(crate) fn client() -> Result<reqwest::Client, String> {
    // No redirects: a token goes only to the address configured.
    reqwest::Client::builder()
        .timeout(TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())
}

/// Only https, or http to this machine (tests, a local OpenBao), checked on the parsed URL: no user info, a host.
fn safe_address(a: &str) -> bool {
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

/// A response's JSON, its bytes zeroed once read.
async fn json_of(mut resp: reqwest::Response) -> Value {
    // At most 64 KiB: nothing the sign-in service or OpenBao answers is longer, and a bigger answer isn't read.
    let mut bytes = Vec::new();
    while let Ok(Some(chunk)) = resp.chunk().await {
        if bytes.len() + chunk.len() > 64 * 1024 {
            zeroize::Zeroize::zeroize(&mut bytes);
            return Value::Null;
        }
        bytes.extend_from_slice(&chunk);
    }
    let v = serde_json::from_slice(&bytes).unwrap_or_default();
    zeroize::Zeroize::zeroize(&mut bytes);
    v
}

pub(crate) fn issuer(node: &Node) -> Result<String, String> {
    let i = node.workload_identity.as_ref().map(|i| i.issuer.trim_end_matches('/').to_string()).ok_or_else(|| {
        "this node has no identity issuer: add `identity: {issuer: https://<your sign-in service>}` to node.yaml"
            .to_string()
    })?;
    if !safe_address(&i) {
        return Err(format!("identity.issuer {i} isn't an https:// address"));
    }
    Ok(i)
}

/// `node/identity_status`: the key's fingerprint, to compare with the sign-in service's confirmation page, the node's
/// owner as the sign-in service has it (once its key is confirmed there), and which other nodes' keys it anchored.
pub async fn status(node: &Node) -> Result<Value, String> {
    let key = wl::NodeKey::load_or_create(&key_path(node))?;
    let mut v = json!({"node": node.name, "fingerprint": key.fingerprint(),
              "issuer": node.workload_identity.as_ref().map(|i| &i.issuer), "openbao": node.openbao.as_ref().map(|o| &o.address)});
    if node.workload_identity.is_some() {
        match owner_of(node, &node.name, 60).await {
            Ok(owner) => v["owner"] = json!(owner.unwrap_or_else(|| "none (the admins')".into())),
            Err(e) => v["ownerError"] = json!(e),
        }
    }
    // Which other nodes' sealing keys it anchored: while names are sealed, the only nodes it can name sessions on.
    v["anchoring"] = crate::anchoring::detail(node).await;
    Ok(v)
}

/// A node's owner as the sign-in service last told this node, and when it did.
#[derive(Debug, Clone, PartialEq)]
struct Owned {
    owner: Option<String>,
    /// The sign-in service's time for that owner (ms): it never goes back.
    at: i64,
    /// When this node asked (Unix seconds).
    fetched: i64,
}

/// What a fresh answer (or a failed ask) means, given the last answer and the newest `ownerAt` this node has ever seen
/// for the target (`floor`, kept across restarts): an older owner than one seen is refused (a rollback), and a failed
/// ask keeps the last answer only while it's within `max_age` seconds, never after.
fn settle(
    prev: Option<&Owned>,
    floor: i64,
    got: Result<(Option<String>, i64), String>,
    now: i64,
    max_age: i64,
) -> Result<Owned, String> {
    match got {
        Ok((_, at)) if at < floor || prev.is_some_and(|p| at < p.at) => {
            Err("the sign-in service named an older owner than it did before: refused".into())
        }
        Ok((owner, at)) => Ok(Owned { owner, at, fetched: now }),
        Err(e) => match prev {
            Some(p) if now - p.fetched <= max_age => Ok(p.clone()),
            _ => Err(format!("its owner can't be checked at the sign-in service: {e}")),
        },
    }
}

/// Who owns `target` (this node included): a person by ID (`p_…`), `team:<name>` or `tenant`, or None (nobody's, so the
/// admins'), as an admin confirmed it at the sign-in service with their passkey (`POST /workload/owner`, a signed
/// request). This is the only place a node takes an owner from: never the control plane's word, a copy it relays or
/// a file. `max_age` (seconds) bounds how old an answer may be: an hour for sealing, a minute for accepting a secret
/// put (sc-10117), so a handover or someone leaving counts at once there. Asked again after a quarter of it; refused,
/// never guessed, once it's older and the sign-in service can't be asked.
pub async fn owner_of(node: &Node, target: &str, max_age: i64) -> Result<Option<String>, String> {
    static SEEN: std::sync::LazyLock<tokio::sync::Mutex<std::collections::HashMap<String, Owned>>> =
        std::sync::LazyLock::new(Default::default);
    if !url_safe_name(target) {
        return Err(format!("{target:?} isn't a node's name"));
    }
    let now = jiff::Timestamp::now().as_second();
    // Remembered per key, never per name alone: a name anchored afresh to another machine's key is asked again, with
    // no earlier answer to fall back on and a floor of its own, so one machine's owner never stands for another's
    // (sc-11911).
    let kid = expected_kid(node, target)?;
    let remembered = format!("{target} {kid}");
    if let Some(p) = SEEN.lock().await.get(&remembered)
        && now - p.fetched <= max_age / 4
    {
        return Ok(p.owner.clone());
    }
    // Not held while asking: one slow answer doesn't hold up every other lookup.
    let got = ask_owner(node, target, &kid).await;
    let mut seen = SEEN.lock().await;
    let path = crate::sync::state_dir(node).join("owners-seen.json");
    let mut floors = crate::sync::read_map(&path);
    let floor = floors.get(&remembered).and_then(Value::as_i64).unwrap_or(0);
    let owned = settle(seen.get(&remembered), floor, got, now, max_age)?;
    if owned.at > floor {
        floors.insert(remembered.clone(), json!(owned.at));
        if let Err(e) = crate::sync::write_map(&path, &floors) {
            return Err(format!("keeping the newest owner seen for {target}: {e}"));
        }
    }
    seen.insert(remembered, owned.clone());
    Ok(owned.owner)
}

/// The key an owner answer about `target` must be about ([`expected_kid`]): this node's own workload key, or the one
/// this node anchored another's sealing keys to (sc-10404). A name the sign-in service now pins for another machine
/// must never pass that machine's owner off onto the keys this node seals to.
fn expected_kid(node: &Node, target: &str) -> Result<String, String> {
    if target == node.name {
        return Ok(wl::NodeKey::load_or_create(&key_path(node))?.fingerprint());
    }
    anchored_key(node, target).ok_or_else(|| {
        format!("{target}'s keys aren't anchored on this machine, so no owner can be tied to the keys it seals to")
    })
}

/// Ask the sign-in service who owns `target`, taking the answer only when it's about the key `expect` names.
async fn ask_owner(node: &Node, target: &str, expect: &str) -> Result<(Option<String>, i64), String> {
    let issuer = issuer(node)?;
    let key = wl::NodeKey::load_or_create(&key_path(node))?;
    let req = wl::Request {
        purpose: "owner".into(),
        node: node.name.clone(),
        kid: key.fingerprint(),
        aud: target.to_string(),
        iat: jiff::Timestamp::now().as_second(),
        nonce: wl::nonce(),
        public_key: None,
        approval: None,
    };
    let v = post(&format!("{issuer}/workload/owner"), &key, &req).await?;
    if v["node"].as_str() != Some(target) {
        return Err("the sign-in service answered for another node".into());
    }
    // Only a confirmed owner counts, "nobody" included: a node not pinned there (or another tenant's), or pinned before
    // owners were recorded, isn't anyone's yet, and never reads as the admins'.
    let at = v["ownerAt"].as_i64().unwrap_or(0);
    if v["pinned"] != true || at <= 0 {
        return Err(format!(
            "{target}'s owner isn't confirmed at the sign-in service (run fleetlayer identity enrol on it and have an \
             admin confirm)"
        ));
    }
    // Its own owner is read off its own key's pin, and another node's off the key this node anchored for it, never
    // another key pinned under the same name: a name reused for a new machine names the new machine's owner (sc-10404).
    if v["kid"].as_str() != Some(expect) {
        return Err(if target == node.name {
            "the sign-in service answered for another key than this node's".into()
        } else {
            format!(
                "the sign-in service's owner for {target} is for another key than the one this machine anchored for it \
                 (its name reused for another machine?), so it isn't taken"
            )
        });
    }
    // Nobody is a null; anything else that isn't a plausible ID is an error, never read as nobody's.
    let owner = match &v["owner"] {
        Value::Null => None,
        Value::String(o) if !o.is_empty() && o.len() <= 200 => Some(o.clone()),
        _ => return Err(format!("the sign-in service named no readable owner for {target}")),
    };
    Ok((owner, at))
}

/// The fingerprint of the workload key that signed the binding `target`'s pin was anchored to (`pq::Anchor::key`), if
/// this node anchored it and hasn't refused it since. Read without the sync lock: `write_map` replaces the file whole,
/// and owners are asked while callers may hold it.
fn anchored_key(node: &Node, target: &str) -> Option<String> {
    crate::sync::read_map(&crate::sync::state_dir(node).join("known-keys.json"))
        .get(target)
        .and_then(crate::pq::Pin::from_value)
        .filter(|p| p.refused.is_none())
        .and_then(|p| p.anchored)
        .map(|a| a.key)
}

/// `node/identity_enrol`: ask the sign-in service to pin this node's key; a person confirms it on the page it names.
pub async fn enrol(node: &Node) -> Result<Value, String> {
    let issuer = issuer(node)?;
    let key = wl::NodeKey::load_or_create(&key_path(node))?;
    let req = wl::Request {
        purpose: "enrol".into(),
        node: node.name.clone(),
        kid: key.fingerprint(),
        aud: String::new(),
        iat: jiff::Timestamp::now().as_second(),
        nonce: wl::nonce(),
        public_key: Some(key.public()),
        approval: None,
    };
    let answer = post(&format!("{issuer}/workload/enrol"), &key, &req).await?;
    Ok(json!({"node": node.name, "fingerprint": key.fingerprint(), "confirmUrl": answer["confirmUrl"],
              "pinned": answer["pinned"] == true, "ownerChange": answer["ownerChange"] == true}))
}

/// The tenant this node's workload key is pinned in at the sign-in service (`POST /workload/whoami`, a signed request),
/// asked once per run: its bindings are signed for it and other nodes are looked up in it, never the control plane's
/// word for it.
pub async fn my_tenant(node: &Node) -> Result<String, String> {
    static TENANT: tokio::sync::Mutex<Option<String>> = tokio::sync::Mutex::const_new(None);
    let mut t = TENANT.lock().await;
    if let Some(t) = t.as_ref() {
        return Ok(t.clone());
    }
    let issuer = issuer(node)?;
    let key = wl::NodeKey::load_or_create(&key_path(node))?;
    let req = wl::Request {
        purpose: "whoami".into(),
        node: node.name.clone(),
        kid: key.fingerprint(),
        aud: String::new(),
        iat: jiff::Timestamp::now().as_second(),
        nonce: wl::nonce(),
        public_key: None,
        approval: None,
    };
    let v = post(&format!("{issuer}/workload/whoami"), &key, &req).await?;
    let tenant =
        v["tenant"].as_str().filter(|s| !s.is_empty()).ok_or("the sign-in service named no tenant")?.to_string();
    *t = Some(tenant.clone());
    Ok(tenant)
}

/// Send this node's binding of its sealing keys (`wl::Binding`) to the sign-in service, signed with its workload key,
/// so other nodes in its tenant can check its keys against a key a person confirmed rather than the control plane's
/// word (sc-9054).
pub async fn post_binding(node: &Node) -> Result<(), String> {
    let issuer = issuer(node)?;
    let tenant = my_tenant(node).await?;
    let key = wl::NodeKey::load_or_create(&key_path(node))?;
    let b = wl::Binding {
        tenant,
        node: node.name.clone(),
        kid: key.fingerprint(),
        x25519: node.public_key.clone(),
        pq: node.pq_public_key.clone(),
        at: jiff::Timestamp::now().as_second(),
    };
    let (body, sig) = key.sign_binding(&b);
    let url = format!("{issuer}/workload/node_keys");
    let resp = client()?
        .post(&url)
        .form(&[("binding", body.as_str()), ("signature", sig.as_str())])
        .send()
        .await
        .map_err(|e| format!("the sign-in service at {url} didn't answer: {}", e.without_url()))?;
    let status = resp.status();
    let v = json_of(resp).await;
    if !status.is_success() {
        return Err(format!(
            "the sign-in service refused the binding ({status}): {}",
            v["error"].as_str().unwrap_or("")
        ));
    }
    Ok(())
}

/// Keep this node's binding at the sign-in service: at start, then daily; every ten minutes after a failure (not
/// enrolled yet, the service unreachable). Nothing to do without an identity issuer.
pub async fn keep_binding(node: std::sync::Arc<Node>) {
    if node.workload_identity.is_none() {
        return;
    }
    tokio::time::sleep(std::time::Duration::from_secs(20)).await;
    loop {
        let wait = match post_binding(&node).await {
            Ok(()) => 86_400,
            Err(e) => {
                tracing::info!("the sealing keys' binding isn't at the sign-in service yet: {e}");
                600
            }
        };
        tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
    }
}

/// A node's name as it may appear in a URL: letters, digits, `.`, `_` and `-`, 1 to 64 of them.
fn url_safe_name(n: &str) -> bool {
    (1..=64).contains(&n.len()) && n.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// What the sign-in service says about `target`'s sealing keys in this node's tenant: its binding, checked against the
/// workload key a person confirmed there, as (binding, that key's fingerprint), or none. Fetched from this node's own
/// identity issuer, over its own TLS, within five seconds, never through the control plane. An error (unreachable, a
/// binding that doesn't check out, one for another tenant or node) is an error, never a refusal.
pub async fn verified_binding(node: &Node, target: &str) -> Result<Option<(wl::Binding, String)>, String> {
    if !url_safe_name(target) {
        return Err(format!("{target:?} isn't a node's name"));
    }
    let issuer = issuer(node)?;
    let tenant = my_tenant(node).await?;
    let url = format!("{issuer}/workload/node_keys/{tenant}/{target}");
    let resp = client()?
        .get(&url)
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .map_err(|e| format!("{url}: {}", e.without_url()))?;
    if !resp.status().is_success() {
        return Err(format!("{url}: {}", resp.status()));
    }
    let v = json_of(resp).await;
    let b = &v["binding"];
    if b.is_null() {
        return Ok(None);
    }
    let (Some(body), Some(sig), Some(public)) =
        (b["binding"].as_str(), b["signature"].as_str(), b["publicKey"].as_str())
    else {
        return Err("the sign-in service's answer isn't a binding".into());
    };
    let raw = wl::public_key(public)?;
    let binding = wl::verify_binding(body, sig, &raw)?;
    if binding.tenant != tenant || binding.node != target {
        return Err("the sign-in service answered with a binding for another tenant or node".into());
    }
    Ok(Some((binding, wl::fingerprint(&raw))))
}

/// A signed form to the sign-in service: its status and JSON answer, or why it didn't answer.
pub(crate) async fn post_answer(
    url: &str,
    key: &wl::NodeKey,
    req: &wl::Request,
) -> Result<(reqwest::StatusCode, Value), String> {
    let (body, sig) = key.sign(req);
    let resp = client()?
        .post(url)
        .form(&[("request", body.as_str()), ("signature", sig.as_str())])
        .send()
        .await
        .map_err(|e| format!("the sign-in service at {url} didn't answer: {}", e.without_url()))?;
    let status = resp.status();
    Ok((status, json_of(resp).await))
}

/// A signed form to the sign-in service; its JSON answer, or its error in words.
async fn post(url: &str, key: &wl::NodeKey, req: &wl::Request) -> Result<Value, String> {
    let (status, v) = post_answer(url, key, req).await?;
    if !status.is_success() {
        return Err(format!(
            "the sign-in service refused ({status}): {}",
            v["error"].as_str().unwrap_or("no reason given")
        ));
    }
    Ok(v)
}

/// A workload token for `aud`. Never logged, never returned in an error.
async fn workload_token(node: &Node, aud: &str, approval: Option<wl::Approved>) -> Result<String, String> {
    let issuer = issuer(node)?;
    let key = wl::NodeKey::load_or_create(&key_path(node))?;
    let req = wl::Request {
        purpose: "token".into(),
        node: node.name.clone(),
        kid: key.fingerprint(),
        aud: aud.into(),
        iat: jiff::Timestamp::now().as_second(),
        nonce: wl::nonce(),
        public_key: None,
        approval,
    };
    let v = post(&format!("{issuer}/workload/token"), &key, &req).await?;
    v["token"].as_str().map(str::to_string).ok_or_else(|| "the sign-in service sent no token".to_string())
}

/// A `bao://` reference, read.
#[derive(Debug, Clone, PartialEq)]
pub struct BaoRef {
    /// The KV v2 mount (`secret`).
    pub mount: String,
    /// The secret's path under it.
    pub path: String,
    pub field: String,
    pub version: Option<u64>,
}

/// `bao://<mount>/<path>[?version=N]#<field>`.
pub fn parse(r: &str) -> Result<BaoRef, String> {
    let bad = || format!("{r} isn't bao://<mount>/<path>#<field> (with ?version=N before # for an older version)");
    let rest = r.strip_prefix("bao://").ok_or_else(bad)?;
    let (location, field) = rest.split_once('#').ok_or_else(bad)?;
    let (location, version) = match location.split_once('?') {
        Some((l, q)) => (l, Some(q.strip_prefix("version=").and_then(|v| v.parse().ok()).ok_or_else(bad)?)),
        None => (location, None),
    };
    let (mount, path) = location.split_once('/').ok_or_else(bad)?;
    let ok = |s: &str| {
        !s.is_empty()
            && s.split('/').all(|p| !p.is_empty() && p != "." && p != "..")
            && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
    };
    if !ok(mount) || mount.contains('/') || !ok(path) || field.is_empty() || field.chars().any(char::is_control) {
        return Err(bad());
    }
    Ok(BaoRef { mount: mount.into(), path: path.into(), field: field.into(), version })
}

/// Refuse core dumps and ptrace by other processes of this user while values pass through (Linux).
pub fn harden() {
    #[cfg(target_os = "linux")]
    if let Err(e) = nix::sys::prctl::set_dumpable(false) {
        tracing::warn!("couldn't turn off core dumps for the node: {e}");
    }
}

/// What a run says about itself, for ask-each-time items: the person reads it when they approve.
#[derive(Debug, Clone, Default)]
pub struct Run {
    pub why: Option<String>,
    pub command: Vec<String>,
    pub cwd: String,
    /// How long to wait for the person.
    pub wait: Duration,
}

/// The OpenBao role an ask-each-time item is read with: `<role>-ask-<its path, '/' as '-'>`, as `fleetlayer secrets
/// openbao-config --ask` prints it.
pub fn ask_role(role: &str, path: &str) -> String {
    format!("{role}-ask-{}", path.replace('/', "-"))
}

/// `node/secrets_resolve {refs, why?, command, cwd, wait}`: the values of `bao://` references, read for this run.
/// Plain ones with the node's own role; ask-each-time ones (on the ask mount) only after the person approves this
/// run, each with its own role, which only a token naming its path (made after the sign-in service checked the
/// person's yes) can use.
pub async fn resolve(node: &Node, refs: &[String], run: &Run) -> Result<BTreeMap<String, String>, String> {
    let cfg = node.openbao.as_ref().ok_or_else(|| {
        "bao:// references need OpenBao set up for this node: `openbao: {address: …}` in node.yaml".to_string()
    })?;
    if !safe_address(&cfg.address) {
        return Err(format!("openbao.address {} isn't an https:// address", cfg.address));
    }
    let parsed: Vec<(String, BaoRef)> =
        refs.iter().map(|r| parse(r).map(|p| (r.clone(), p))).collect::<Result<_, _>>()?;
    let ask_mount = cfg.ask_mount.as_deref().unwrap_or(DEFAULT_ASK_MOUNT);
    let (ask, plain): (Vec<_>, Vec<_>) = parsed.into_iter().partition(|(_, b)| b.mount == ask_mount);
    let address = cfg.address.trim_end_matches('/').to_string();
    let mount = cfg.mount.as_deref().unwrap_or(DEFAULT_MOUNT).to_string();
    let role = cfg.role.clone().unwrap_or_else(|| node.name.clone());
    let aud = cfg.audience.as_deref().unwrap_or(DEFAULT_AUDIENCE).to_string();
    let http = client()?;
    let mut out = BTreeMap::new();
    if !plain.is_empty() {
        let jwt = zeroize::Zeroizing::new(workload_token(node, &aud, None).await?);
        let token = login(&http, &address, &mount, &role, &jwt, &node.name).await?;
        drop(jwt);
        for (r, b) in plain {
            let v = read(&http, &address, &token, &r, &b).await?;
            out.insert(r, v);
        }
    }
    if !ask.is_empty() {
        let why = run.why.as_deref().map(str::trim).filter(|w| !w.is_empty()).ok_or_else(|| {
            let refs: Vec<&str> = ask.iter().map(|(r, _)| r.as_str()).collect();
            format!(
                "{} {} ask-each-time: the person approves each run, so say why with --why \"<one line>\"",
                refs.join(", "),
                if refs.len() == 1 { "is" } else { "are" }
            )
        })?;
        let request = wl::Ask {
            paths: ask.iter().map(|(_, b)| format!("{}/data/{}", b.mount, b.path)).collect(),
            why: why.to_string(),
            command: run.command.clone(),
            cwd: run.cwd.clone(),
            nonce: wl::nonce(),
        };
        request.validate().map_err(|e| format!("this run can't be shown to your person for approval: {e}"))?;
        let approval = approved(node, &request, run.wait).await?;
        let jwt = zeroize::Zeroizing::new(
            workload_token(node, &aud, Some(wl::Approved { id: approval, ask: request })).await?,
        );
        for (r, b) in ask {
            let token = login(&http, &address, &mount, &ask_role(&role, &b.path), &jwt, &node.name).await?;
            let v = read(&http, &address, &token, &r, &b).await?;
            out.insert(r, v);
        }
    }
    Ok(out)
}

/// File the run's ask with the control plane (a strong request: the person's Touch ID, Face ID or passkey) and wait
/// for their answer; the approval's ID once they've approved.
async fn approved(node: &Node, ask: &wl::Ask, wait: Duration) -> Result<String, String> {
    use fleetlayer_protocol::link as l;
    let peer = node.link.peer().await.ok_or("asking the person needs the control plane, which isn't linked now")?;
    let filed: Value = peer.request(l::method::SECRET_ASK, ask).await.map_err(|e| e.message)?;
    let id = filed["approval"].as_str().ok_or("the control plane filed no approval")?.to_string();
    tracing::info!(approval = %id, "asked the person to approve OpenBao ask-each-time items for a run");
    let until = tokio::time::Instant::now() + wait;
    loop {
        let v: Value =
            peer.request(l::method::SECRET_ASK_STATUS, &json!({"approval": id})).await.map_err(|e| e.message)?;
        match v["status"].as_str().unwrap_or_default() {
            "approved" => return Ok(id),
            "pending" if tokio::time::Instant::now() < until => tokio::time::sleep(Duration::from_secs(3)).await,
            "pending" => {
                return Err(format!("your person hasn't answered request {id} yet: run it again once they have"));
            }
            other => return Err(format!("request {id} was {other}: nothing was read")),
        }
    }
}

/// Log in to OpenBao's JWT method as `role`; its token, wiped when dropped.
async fn login(
    http: &reqwest::Client,
    address: &str,
    mount: &str,
    role: &str,
    jwt: &str,
    node: &str,
) -> Result<zeroize::Zeroizing<String>, String> {
    let resp = http
        .post(format!("{address}/v1/auth/{mount}/login"))
        .json(&json!({"role": role, "jwt": jwt}))
        .send()
        .await
        .map_err(|e| format!("OpenBao at {address} didn't answer: {}", e.without_url()))?;
    let status = resp.status();
    let mut v = json_of(resp).await;
    let token = v["auth"]["client_token"].take();
    let e = errors(&v);
    wipe(&mut v);
    match token {
        Value::String(t) => Ok(zeroize::Zeroizing::new(t)),
        _ => Err(format!(
            "OpenBao refused the login as role {role} ({status}): {e}. Its role must bind this node's token (bound \
             subject <tenant ID>/node/{node}, audience, token_use: workload); `fleetlayer secrets openbao-config` \
             prints it"
        )),
    }
}

/// One field of one KV v2 secret.
async fn read(http: &reqwest::Client, address: &str, token: &str, r: &str, b: &BaoRef) -> Result<String, String> {
    let mut url = format!("{address}/v1/{}/data/{}", b.mount, b.path);
    if let Some(n) = b.version {
        url.push_str(&format!("?version={n}"));
    }
    let resp = http
        .get(&url)
        .header("X-Vault-Token", token)
        .send()
        .await
        .map_err(|e| format!("OpenBao didn't answer reading {r}: {}", e.without_url()))?;
    let status = resp.status();
    let mut v = json_of(resp).await;
    if !status.is_success() {
        let e = errors(&v);
        wipe(&mut v);
        return Err(format!("OpenBao refused {r} ({status}): {e}. The role's policy decides what this node may read"));
    }
    let pointer = format!("/data/data/{}", b.field.replace('~', "~0").replace('/', "~1"));
    let found = v.pointer_mut(&pointer).map(Value::take).unwrap_or_default();
    let fields: Vec<String> = v["data"]["data"].as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default();
    wipe(&mut v);
    match found {
        Value::String(value) => Ok(value),
        _ => Err(format!("{r}: no field {} (it has {})", b.field, fields.join(", "))),
    }
}

/// Overwrite every string in a parsed answer before it's dropped (best effort).
fn wipe(v: &mut Value) {
    match v {
        Value::String(s) => zeroize::Zeroize::zeroize(s),
        Value::Array(a) => a.iter_mut().for_each(wipe),
        Value::Object(o) => o.values_mut().for_each(wipe),
        _ => {}
    }
}

/// OpenBao's error list, as words (never a value: OpenBao's errors carry none).
fn errors(v: &Value) -> String {
    let e: Vec<&str> = v["errors"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    if e.is_empty() { "no reason given".into() } else { e.join("; ") }
}

/// An approver key as the person's sign-in service pinned it.
#[derive(Debug, Clone)]
pub(crate) struct Pin {
    pub tenant: String,
    pub person: String,
    /// The key, standard base64 (a P-256 point for a phone's Secure Enclave or keystore key).
    pub sign_key: String,
}

/// The approver key `key` as the sign-in service at `issuer` has it pinned (never the control plane's copy): own
/// instruction files (sc-8682) and browser views (sc-9817) check a phone's key against this.
pub(crate) async fn pinned_key(issuer: &str, key: &str) -> Result<Pin, String> {
    if !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') || key.len() > 128 {
        return Err("the approver key's ID isn't one".into());
    }
    let http = client()?;
    let r = http
        .get(format!("{issuer}/workload/approver_keys/{key}"))
        .send()
        .await
        .map_err(|e| format!("the sign-in service ({issuer}) can't be reached: {e}"))?;
    if r.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(format!(
            "approver key {key} isn't pinned at {issuer}: its person confirms it on the sign-in service's page first"
        ));
    }
    if !r.status().is_success() {
        return Err(format!("the sign-in service answered {}", r.status()));
    }
    let v = json_of(r).await;
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    if s("key") != key || s("tenant").is_empty() || s("person").is_empty() || s("signKey").is_empty() {
        return Err("the sign-in service's answer isn't a pinned approver key".into());
    }
    Ok(Pin { tenant: s("tenant"), person: s("person"), sign_key: s("signKey") })
}

/// A phone's messages key as the sign-in service at `issuer` serves it (sc-10486 stage 3): only the vouch its approver
/// key signed, which the caller checks itself against that approver key ([`crate::sealed_say`]); the sign-in service's
/// own fields are never taken. Err (naming why) when there's none or the service can't be asked.
pub(crate) async fn messages_vouch(
    issuer: &str,
    approver_key: &str,
) -> Result<fleetlayer_protocol::messages_key::Vouch, String> {
    if !approver_key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') || approver_key.len() > 128 {
        return Err("the approver key's ID isn't one".into());
    }
    let r = client()?
        .get(format!("{issuer}/workload/messages_keys/{approver_key}"))
        .send()
        .await
        .map_err(|e| format!("the sign-in service ({issuer}) can't be reached: {e}"))?;
    if r.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(format!("the phone's messages key isn't set at {issuer}, or its approver key no longer counts"));
    }
    if !r.status().is_success() {
        return Err(format!("the sign-in service answered {}", r.status()));
    }
    let v = json_of(r).await;
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    if s("key") != approver_key || s("body").is_empty() || s("sig").is_empty() {
        return Err("the sign-in service's answer isn't a messages key's vouch".into());
    }
    Ok(fleetlayer_protocol::messages_key::Vouch { body: s("body"), sig: s("sig") })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An owner is never older than one seen (a rollback is refused), and a failed ask keeps the last answer only within
    /// its maximum age: past it, refused, never the stale one.
    #[test]
    fn an_owner_is_never_rolled_back_or_taken_stale() {
        let p = Owned { owner: Some("p_a".into()), at: 100, fetched: 1_000 };
        let got = |o: &str, at: i64| Ok((Some(o.to_string()), at));
        assert_eq!(settle(None, 0, got("p_a", 5), 1_000, 60).unwrap().owner.as_deref(), Some("p_a"));
        // A handover: newer, taken.
        let next = settle(Some(&p), 0, got("p_b", 200), 1_030, 60).unwrap();
        assert_eq!((next.owner.as_deref(), next.at, next.fetched), (Some("p_b"), 200, 1_030));
        // The same word again is fine; an older one is refused.
        assert!(settle(Some(&p), 0, got("p_a", 100), 1_030, 60).is_ok());
        assert!(settle(Some(&p), 0, got("p_b", 99), 1_030, 60).unwrap_err().contains("older owner"));
        // Nobody's (None) is an answer like any other.
        assert_eq!(settle(Some(&p), 0, Ok((None, 300)), 1_030, 60).unwrap().owner, None);
        // The sign-in service can't be asked: the last answer within the maximum age, refused after it.
        assert_eq!(settle(Some(&p), 0, Err("down".into()), 1_060, 60).unwrap(), p);
        let e = settle(Some(&p), 0, Err("down".into()), 1_061, 60).unwrap_err();
        assert!(e.contains("can't be checked") && e.contains("down"), "{e}");
        assert!(settle(None, 0, Err("down".into()), 1_000, 3_600).is_err());
        // The newest seen before a restart (no answer in memory) still bounds it.
        assert!(settle(None, 150, got("p_b", 120), 2_000, 60).unwrap_err().contains("older owner"));
        assert_eq!(settle(None, 150, got("p_b", 150), 2_000, 60).unwrap().at, 150);
    }

    /// A browser view's node proof (sc-9817) made with the workload key checks out with the plane crate's check (the
    /// two crates build the same bytes), and is never the phone's proof.
    #[test]
    fn the_workload_key_proves_its_side_of_a_browser_view() {
        use fleetlayer_plane::view::check_node_proof;
        let key = wl::NodeKey::from_seed([5; 32]);
        let t = [1u8; 32];
        let proof = key.sign_view_proof(&t);
        check_node_proof(&key.public_bytes(), &proof, &t).unwrap();
        assert!(check_node_proof(&key.public_bytes(), &proof, &[2u8; 32]).is_err());
        let as_device =
            fleetlayer_plane::root::Admin::new(fleetlayer_plane::root::Alg::EdDSA, &key.public_bytes()).unwrap();
        assert!(fleetlayer_plane::view::check_phone_proof(&as_device, &proof, &t).is_err(), "never the phone's side");
    }

    #[test]
    fn only_https_or_this_machine_with_no_user_info() {
        for ok in ["https://openbao.example.com", "http://127.0.0.1:8200", "http://localhost:8200", "http://[::1]:1"] {
            assert!(safe_address(ok), "{ok}");
        }
        for bad in [
            "http://127.0.0.1@evil.com",
            "http://localhost.evil.com",
            "http://10.0.0.5",
            "ftp://x",
            "https://u:p@x.com",
            "nonsense",
        ] {
            assert!(!safe_address(bad), "{bad}");
        }
    }

    #[test]
    fn references_read_as_mount_path_field_and_version() {
        assert_eq!(
            parse("bao://secret/agents/hetzner#token").unwrap(),
            BaoRef { mount: "secret".into(), path: "agents/hetzner".into(), field: "token".into(), version: None }
        );
        assert_eq!(parse("bao://kv/a/b?version=3#f").unwrap().version, Some(3));
        for bad in [
            "bao://secret#f",
            "bao://secret/x",
            "bao://secret/../x#f",
            "bao://secret/x?v=1#f",
            "op://a/b/c",
            "bao:///x#f",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    /// A run's bao:// reference: the node signs a token request the sign-in service can check with its key, logs in to
    /// OpenBao as its role with the token, and reads the field; a wrong field or a refused login says what to fix.
    /// What the sign-in service says about a node's owner counts only when it's readable: asked about itself, for its
    /// own key, and about another node, for the key it anchored for it (sc-10404); nobody as a null, a person as a
    /// plausible ID, anything else an error, never nobody (hosted audit).
    #[tokio::test]
    async fn an_owner_answer_counts_only_for_this_key_and_as_an_id() {
        crate::test_watchdog::watch();
        use axum::extract::Form;
        use axum::routing::post;
        let answer = std::sync::Arc::new(std::sync::Mutex::new(json!({})));
        let served = answer.clone();
        let router = axum::Router::new().route(
            "/workload/owner",
            post(move |Form(f): Form<std::collections::HashMap<String, String>>| {
                let mut v = served.lock().unwrap().clone();
                async move {
                    use base64::Engine;
                    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&f["request"]).unwrap();
                    let req: Value = serde_json::from_slice(&raw).unwrap();
                    v["node"] = req["aud"].clone();
                    if v["kid"] == "theirs" {
                        v["kid"] = json!(format!("{}x", req["kid"].as_str().unwrap()));
                    } else if v["kid"].is_null() {
                        v["kid"] = req["kid"].clone();
                    }
                    axum::Json(v)
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let issuer = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let mut node = crate::Node::for_test(dir.path());
        std::sync::Arc::get_mut(&mut node).unwrap().workload_identity =
            Some(crate::config::IdentityConfig { issuer, ..Default::default() });
        let name = node.name.clone();
        let ask = async |v: Value| {
            *answer.lock().unwrap() = v;
            ask_owner(&node, &name, &expected_kid(&node, &name)?).await
        };
        assert_eq!(ask(json!({"pinned": true, "owner": "p_a", "ownerAt": 5})).await.unwrap(), (Some("p_a".into()), 5));
        assert_eq!(ask(json!({"pinned": true, "owner": null, "ownerAt": 5})).await.unwrap(), (None, 5));
        let e = ask(json!({"pinned": true, "owner": "p_a", "ownerAt": 5, "kid": "theirs"})).await.unwrap_err();
        assert!(e.contains("another key"), "{e}");
        for bad in [json!(5), json!(""), json!("p".repeat(201)), json!(["p_a"])] {
            let e = ask(json!({"pinned": true, "owner": bad, "ownerAt": 5})).await.unwrap_err();
            assert!(e.contains("no readable owner"), "{e}");
        }
        assert!(
            ask(json!({"pinned": true, "owner": "p_a", "ownerAt": 0})).await.unwrap_err().contains("isn't confirmed")
        );
        assert!(ask(json!({"pinned": false, "owner": "p_a", "ownerAt": 5})).await.is_err());

        // Another node: its owner counts only for the workload key this node anchored its sealing keys to (sc-10404).
        // "spare" was anchored to Bob's key; the name, reused, is pinned to Alice's new machine.
        let other = async |v: Value| {
            *answer.lock().unwrap() = v;
            ask_owner(&node, "spare", &expected_kid(&node, "spare")?).await
        };
        let e =
            other(json!({"pinned": true, "owner": "p_alice", "ownerAt": 9, "kid": "SHA256:bob"})).await.unwrap_err();
        assert!(e.contains("aren't anchored"), "nothing anchored for it, nothing asked: {e}");
        let pins = crate::sync::state_dir(&node).join("known-keys.json");
        let pin = |refused: bool| {
            let mut p = json!({"x25519": "age1x", "pq": "age1pq1x", "anchored": {"checked": 1, "binding_at": 1,
                               "issuer": "https://signin.example", "key": "SHA256:bob"}});
            if refused {
                p["refused"] = json!({"at": 2, "why": "swapped"});
            }
            std::collections::HashMap::from([("spare".to_string(), p)])
        };
        crate::sync::write_map(&pins, &pin(false)).unwrap();
        let e =
            other(json!({"pinned": true, "owner": "p_alice", "ownerAt": 9, "kid": "SHA256:alice"})).await.unwrap_err();
        assert!(e.contains("another key than the one this machine anchored"), "{e}");
        let got = other(json!({"pinned": true, "owner": "p_bob", "ownerAt": 4, "kid": "SHA256:bob"})).await.unwrap();
        assert_eq!(got, (Some("p_bob".into()), 4), "the anchored key's owner counts");
        crate::sync::write_map(&pins, &pin(true)).unwrap();
        let e = other(json!({"pinned": true, "owner": "p_bob", "ownerAt": 4, "kid": "SHA256:bob"})).await.unwrap_err();
        assert!(e.contains("aren't anchored"), "a refused pin has no owner: {e}");

        // owner_of remembers each answer for the key it was about, never the name alone (sc-11911): "spare" anchored
        // afresh to another machine's key is asked again at once, an older ownerAt than the first key's counts for the
        // new one, and a failed ask never falls back on another key's owner.
        let anchor_to = |key: &str| {
            let p = json!({"x25519": "age1x", "pq": "age1pq1x", "anchored": {"checked": 1, "binding_at": 1,
                           "issuer": "https://signin.example", "key": key}});
            crate::sync::write_map(&pins, &std::collections::HashMap::from([("spare".to_string(), p)])).unwrap();
        };
        let owner = async |v: Value| {
            *answer.lock().unwrap() = v;
            owner_of(&node, "spare", 3600).await
        };
        anchor_to("SHA256:sc11911-k1");
        let bob = json!({"pinned": true, "owner": "p_bob", "ownerAt": 40, "kid": "SHA256:sc11911-k1"});
        assert_eq!(owner(bob.clone()).await.unwrap().as_deref(), Some("p_bob"));
        anchor_to("SHA256:sc11911-k2");
        let alice = json!({"pinned": true, "owner": "p_alice", "ownerAt": 10, "kid": "SHA256:sc11911-k2"});
        assert_eq!(owner(alice).await.unwrap().as_deref(), Some("p_alice"), "asked again, with a floor of its own");
        anchor_to("SHA256:sc11911-k3");
        let e = owner(bob).await.unwrap_err();
        assert!(e.contains("another key than the one this machine anchored"), "no fall-back to another key's: {e}");
    }

    #[tokio::test]
    async fn a_bao_reference_is_read_with_a_workload_token() {
        use axum::extract::{Form, Path as AxPath, Query};
        use axum::http::HeaderMap;
        use axum::routing::{get, post};
        let dir = tempfile::tempdir().unwrap();
        let mut node = crate::Node::for_test(dir.path());
        let key = wl::NodeKey::load_or_create(&key_path(&node)).unwrap();
        let public = wl::public_key(&key.public()).unwrap();
        let name = node.name.clone();
        let router = axum::Router::new()
            .route(
                "/workload/token",
                post(move |Form(f): Form<std::collections::HashMap<String, String>>| async move {
                    let r = wl::verify(&f["request"], &f["signature"], &public, jiff::Timestamp::now().as_second())
                        .unwrap();
                    assert_eq!((r.purpose.as_str(), r.aud.as_str()), ("token", "openbao-workload"));
                    axum::Json(json!({"token": "jwt-for-the-node", "expiresIn": 300}))
                }),
            )
            .route(
                "/v1/auth/fleetlayer/login",
                post(move |axum::Json(b): axum::Json<Value>| {
                    let name = name.clone();
                    async move {
                        if b["jwt"] == "jwt-for-the-node" && b["role"] == name {
                            (axum::http::StatusCode::OK, axum::Json(json!({"auth": {"client_token": "s.batch"}})))
                        } else {
                            (
                                axum::http::StatusCode::BAD_REQUEST,
                                axum::Json(json!({"errors": ["role could not be found"]})),
                            )
                        }
                    }
                }),
            )
            .route(
                "/v1/secret/data/{*path}",
                get(
                    |AxPath(path): AxPath<String>,
                     Query(q): Query<std::collections::HashMap<String, String>>,
                     h: HeaderMap| async move {
                        assert_eq!(h["x-vault-token"], "s.batch");
                        let value = if q.get("version").map(String::as_str) == Some("2") {
                            "older"
                        } else {
                            "hetzner-secret-value"
                        };
                        if path == "agents/hetzner" {
                            (
                                axum::http::StatusCode::OK,
                                axum::Json(json!({"data": {"data": {"token": value, "user": "x"}}})),
                            )
                        } else {
                            (axum::http::StatusCode::FORBIDDEN, axum::Json(json!({"errors": ["permission denied"]})))
                        }
                    },
                ),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        {
            let n = std::sync::Arc::get_mut(&mut node).unwrap();
            n.workload_identity = Some(crate::config::IdentityConfig { issuer: addr.clone(), ..Default::default() });
            n.openbao = Some(crate::config::OpenBaoConfig {
                address: addr.clone(),
                mount: None,
                role: None,
                audience: None,
                ask_mount: None,
            });
        }
        let r = "bao://secret/agents/hetzner#token".to_string();
        let v = resolve(&node, std::slice::from_ref(&r), &Run::default()).await.unwrap();
        assert_eq!(v[&r], "hetzner-secret-value");
        let old = "bao://secret/agents/hetzner?version=2#token".to_string();
        assert_eq!(resolve(&node, std::slice::from_ref(&old), &Run::default()).await.unwrap()[&old], "older");
        let e = resolve(&node, &["bao://secret/agents/hetzner#password".into()], &Run::default()).await.unwrap_err();
        assert!(e.contains("no field password (it has token, user)"), "{e}");
        let e = resolve(&node, &["bao://secret/other/x#f".into()], &Run::default()).await.unwrap_err();
        assert!(e.contains("permission denied") && e.contains("policy"), "{e}");
        assert!(!e.contains("jwt-for-the-node") && !e.contains("s.batch"), "no token in an error: {e}");
        std::sync::Arc::get_mut(&mut node).unwrap().openbao.as_mut().unwrap().role = Some("someone-else".into());
        let e = resolve(&node, &[r], &Run::default()).await.unwrap_err();
        assert!(e.contains("refused the login") && e.contains("openbao-config"), "{e}");
    }
}
