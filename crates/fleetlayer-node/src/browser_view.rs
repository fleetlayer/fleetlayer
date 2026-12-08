//! A person's phone sees a session's browser tab, sealed end to end (sc-9817, `docs/protocol.md`, "Taking over a
//! browser tab"). The control plane decides who may and relays the stream unread; this node, serving the session's
//! browser, checks the request again and is the accepting end of the handshake (`fleetlayer_plane::view`):
//!
//! - **Which tab.** Every browser connection this node serves is registered here by its stream ID while it runs
//!   ([`Targets`]). A view names one; anything else (a stream this node doesn't serve, another tool, another caller)
//!   is refused.
//! - **Whose phone.** The phone's approver key counts only if the sign-in service (never the control plane) has it
//!   pinned, under the ID the hello names, for the person the view is for, in this node's own tenant: pinning takes
//!   the person's passkey, so the control plane can neither stand in for a phone with a key of its own nor send one
//!   person's view to another person's phone. Who may take over is still the control plane's decision. A node with no
//!   sign-in service refuses views.
//! - **The view as described.** Its node is this one, its end is within the longest a view lasts, and the transcript
//!   binds what the control plane told this node: a phone told something else fails the proofs.
//!
//! Once sealed, the view is live (`browser_view_live.rs`): this node passes the phone's input to the bridge serving
//! the connection and its pictures back, all inside the seal.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use fleetlayer_plane::link::{Ephemeral, Opener, Sealer, encapsulate};
use fleetlayer_plane::view::{self as v, Accept, Hello, Prove, View};
use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

use crate::Node;

/// How long a phone has to say hello and to prove, each.
const STEP: Duration = Duration::from_secs(20);
/// The most handshakes a node runs at once.
const HANDSHAKES: usize = 4;
/// The longest a whole handshake may take, the stream's connecting included: a permit is never held longer.
const WHOLE: Duration = Duration::from_secs(120);
/// Slack on a view's end for clocks that differ.
const CLOCK_SLACK_MS: i64 = 60_000;

/// One browser connection being served: its tool, the session it's for (`<tab>@<node>`), and where its bridge
/// listens for a view (None: the connection went around the bridge, or has no socket).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub tool: String,
    pub caller: String,
    pub bridge: Option<BridgeAt>,
}

/// A bridge's view socket and the connection's key, which proves this node to it.
#[derive(Clone)]
pub struct BridgeAt {
    pub key: String,
    pub path: std::path::PathBuf,
    /// What's masked in the connection's replies to the agent: the person's typing goes in too.
    pub typed: crate::tools::Typed,
    /// The agent's tools that could read back what's typed in the page once it's handed back.
    pub reads: Vec<String>,
}

impl PartialEq for BridgeAt {
    fn eq(&self, o: &Self) -> bool {
        (&self.key, &self.path, &self.reads) == (&o.key, &o.path, &o.reads)
            && std::sync::Arc::ptr_eq(&self.typed, &o.typed)
    }
}

impl Eq for BridgeAt {}

impl std::fmt::Debug for BridgeAt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BridgeAt").field("path", &self.path).finish_non_exhaustive()
    }
}

/// The browser connections this node serves now, by stream ID (each with the registration that made it), the views
/// being handshaken, by the connection they're of, and the handshakes that may run at once.
#[derive(Debug)]
pub struct Targets {
    live: Mutex<HashMap<String, (u64, Target)>>,
    made: std::sync::atomic::AtomicU64,
    shaking: Mutex<HashSet<String>>,
    handshakes: Arc<tokio::sync::Semaphore>,
}

impl Default for Targets {
    fn default() -> Self {
        Targets {
            live: Mutex::default(),
            made: Default::default(),
            shaking: Mutex::default(),
            handshakes: Arc::new(tokio::sync::Semaphore::new(HANDSHAKES)),
        }
    }
}

impl Targets {
    /// Register a browser connection while it runs; the guard takes it off when dropped (only its own registration,
    /// never a later one under the same ID).
    pub fn add(self: &Arc<Self>, stream_id: &str, tool: &str, caller: &str, bridge: Option<BridgeAt>) -> Registered {
        let made = self.made.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let t = Target { tool: tool.into(), caller: caller.into(), bridge };
        self.live.lock().unwrap_or_else(|p| p.into_inner()).insert(stream_id.into(), (made, t));
        Registered { targets: self.clone(), id: stream_id.into(), made }
    }

    pub fn get(&self, stream_id: &str) -> Option<Target> {
        self.live.lock().unwrap_or_else(|p| p.into_inner()).get(stream_id).map(|(_, t)| t.clone())
    }

    /// Hold the one handshake a connection may have at a time, or None when one is under way.
    fn shake(self: &Arc<Self>, of: &str) -> Option<Shaking> {
        let fresh = self.shaking.lock().unwrap_or_else(|p| p.into_inner()).insert(of.to_string());
        fresh.then(|| Shaking { targets: self.clone(), of: of.into() })
    }
}

/// A registration in [`Targets`], removed when dropped.
pub struct Registered {
    targets: Arc<Targets>,
    id: String,
    made: u64,
}

impl Drop for Registered {
    fn drop(&mut self) {
        let mut live = self.targets.live.lock().unwrap_or_else(|p| p.into_inner());
        if live.get(&self.id).is_some_and(|(m, _)| *m == self.made) {
            live.remove(&self.id);
        }
    }
}

/// A handshake under way for a connection.
struct Shaking {
    targets: Arc<Targets>,
    of: String,
}

impl Drop for Shaking {
    fn drop(&mut self) {
        self.targets.shaking.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.of);
    }
}

/// `link/browser_view_serve`: check the request, then accept the phone's handshake on the stream in the background.
pub async fn serve(node: Arc<Node>, req: l::BrowserViewServe) -> Result<Value, RpcError> {
    let issuer = crate::openbao::issuer(&node).map_err(|_| {
        RpcError::refused(format!(
            "{} has no sign-in service to check a phone's key at, so it shows no browser tab to a phone",
            node.name
        ))
    })?;
    let view = check(&node, &req, now_ms())?;
    if !crate::openbao::key_path(&node).exists() {
        return Err(RpcError::refused(format!(
            "{} has no workload key yet, so it shows no browser tab to a phone",
            node.name
        )));
    }
    let shaking = node
        .browser_views
        .shake(&req.tool_stream_id)
        .ok_or_else(|| RpcError::refused("a phone is already being connected to that browser tab"))?;
    let permit = node
        .browser_views
        .handshakes
        .clone()
        .try_acquire_owned()
        .map_err(|_| RpcError::refused("this node is connecting other phones now: try again in a moment"))?;
    tokio::spawn(async move {
        // One view a tab, for as long as it lasts; a handshake permit only while handshaking.
        let _tab = shaking;
        let id = req.stream_id.clone();
        let short = id[..8.min(id.len())].to_string();
        let mut stream = None;
        let outcome = tokio::time::timeout(WHOLE, async {
            let mut ws = crate::tools::connect_stream(&node, &id, "serve")
                .await
                .map_err(|e| format!("the stream didn't connect: {e}"))?;
            let r = match crate::openbao::my_tenant(&node).await {
                Ok(tenant) => accept(&node, (&issuer, &tenant), view.clone(), &mut ws).await,
                Err(e) => Err(e),
            };
            match r {
                Ok(sealed) => {
                    stream = Some(ws);
                    Ok(sealed)
                }
                Err(why) => {
                    // The phone hears why in plain words (nothing about the sign-in service or keys); its stream ends.
                    let _ = ws.send(Message::Text(json!({"refused": public_reason(&why)}).to_string().into())).await;
                    let _ = ws.close(None).await;
                    Err(why)
                }
            }
        })
        .await
        .unwrap_or_else(|_| Err("the handshake took longer than it may".into()));
        drop(permit);
        match (outcome, stream) {
            (Ok(sealed), Some(ws)) => {
                tracing::info!(stream = %short, person = %sealed.person, "browser view sealed");
                let target = node.browser_views.get(&req.tool_stream_id);
                crate::browser_view_live::run(&node, &view, target, ws, sealed).await;
            }
            (Err(e), _) => {
                tracing::warn!(stream = %short, "browser view refused: {e}");
                crate::browser_view_live::refused(&node, &view, &e).await;
            }
            (Ok(_), None) => {}
        }
    });
    Ok(json!({}))
}

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// The view as this node will describe it in the handshake, or why the request is refused.
fn check(node: &Node, req: &l::BrowserViewServe, now: i64) -> Result<View, RpcError> {
    let target = node
        .browser_views
        .get(&req.tool_stream_id)
        .ok_or_else(|| RpcError::refused("that browser connection isn't open on this node now"))?;
    let browser = node.tools.iter().any(|t| t.name == target.tool && t.is_browser());
    if target.tool != req.tool || target.caller != req.caller || !browser {
        return Err(RpcError::refused("that connection isn't the session's browser on this node"));
    }
    if req.until <= now || req.until > now + l::BROWSER_VIEW_FOR_MS + CLOCK_SLACK_MS {
        return Err(RpcError::refused("the view's end is in the past or further off than a view may last"));
    }
    if req.tenant.is_empty() || !req.person.starts_with("person:") || !req.person_id.starts_with("p_") {
        return Err(RpcError::invalid_params("a view names its tenant and a person, by handle and by ID"));
    }
    Ok(View {
        tenant: req.tenant.clone(),
        node: node.name.clone(),
        stream_id: req.stream_id.clone(),
        session: req.caller.clone(),
        person: req.person.clone(),
        person_id: req.person_id.clone(),
        until: req.until,
    })
}

/// Be the accepting end: the phone's hello, this node's answer and proof, the phone's proof against a key the sign-in
/// service at `issuer` pins in this node's `tenant` there. Answers the pin's person once the view is sealed.
async fn accept<S>(node: &Node, (issuer, tenant): (&str, &str), view: View, ws: &mut S) -> Result<Sealed, String>
where
    S: futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + futures::Sink<Message> + Unpin,
{
    let hello: Hello = read_json(ws).await?;
    // Everything checkable here first: the sign-in service is asked only about a well-formed hello.
    hello.check()?;
    let key = fleetlayer_secrets::workload::NodeKey::load_or_create(&crate::openbao::key_path(node))?;
    if hello.device.public()? == key.public_bytes() {
        return Err("the phone's key is this node's own".into());
    }
    if tenant != view.tenant {
        return Err("the view is in another fleet than this node's".into());
    }
    let pin = crate::openbao::pinned_key(issuer, &hello.approver_key).await?;
    let (answer, half) = answer(&view, &key, &hello, (&pin, tenant))?;
    send(ws, Message::Text(serde_json::to_string(&answer).unwrap_or_default().into())).await?;
    let prove: Prove = read_json(ws).await?;
    let (seal, open) = half.finish(&prove)?;
    Ok(Sealed { person: pin.person, seal, open })
}

/// A view the phone and this node sealed: the pinned person's ID, and the two directions.
pub struct Sealed {
    pub person: String,
    pub seal: Sealer,
    pub open: Opener,
}

impl std::fmt::Debug for Sealed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sealed").field("person", &self.person).finish_non_exhaustive()
    }
}

/// What the phone is told when its view is refused: plain words, never the sign-in service's address or a key.
fn public_reason(why: &str) -> &'static str {
    if why.contains("pins") || why.contains("isn't pinned") || why.contains("node's own") {
        "this phone isn't confirmed for this person at the fleet's sign-in service: sign in on it again"
    } else if why.contains("sign-in service") {
        "the fleet's sign-in service couldn't be reached to check this phone: try again in a moment"
    } else if why.contains("took too long") || why.contains("went away") {
        "the phone took too long to connect"
    } else {
        "the phone and the computer couldn't connect securely"
    }
}

/// What the node holds between its answer and the phone's proof.
struct Half {
    device: fleetlayer_plane::root::Admin,
    phone_eph: [u8; 32],
    eph: Ephemeral,
    mlkem: fleetlayer_plane::link::SecretKey,
    transcript: [u8; 32],
}

/// The node's answer to `hello` for `view`, or why it's refused: the phone's key must be the one `pin` (the sign-in
/// service's answer for the hello's approver key ID) holds, for the view's person, in this node's own `tenant`, and
/// never this node's own key.
fn answer(
    view: &View,
    key: &fleetlayer_secrets::workload::NodeKey,
    hello: &Hello,
    (pin, tenant): (&crate::openbao::Pin, &str),
) -> Result<(Accept, Half), String> {
    let parts = hello.check()?;
    let device_key = hello.device.public()?;
    if device_key == key.public_bytes() {
        return Err("the phone's key is this node's own".into());
    }
    let pinned = base64::engine::general_purpose::STANDARD.decode(&pin.sign_key).unwrap_or_default();
    if pin.tenant != tenant || pinned != device_key {
        return Err("the phone's key isn't the one the sign-in service pins for its person in this fleet".into());
    }
    if pin.person != view.person_id {
        return Err("the phone's key is pinned for someone other than the person the view is for".into());
    }
    let (eph, mut nonce) = (Ephemeral::generate()?, [0u8; 32]);
    getrandom::fill(&mut nonce).map_err(|e| format!("no randomness: {e}"))?;
    let (ct, mlkem) = encapsulate(&parts.kem_key)?;
    let t = v::transcript(
        view,
        (&key.fingerprint(), &key.public_bytes()),
        (&hello.device, &hello.approver_key),
        (&parts.nonce, &nonce),
        (&parts.eph, &eph.public()),
        &parts.kem_key,
        &ct,
    )?;
    let b64 = |b: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b);
    let accept = Accept {
        nonce: b64(&nonce),
        eph: b64(&eph.public()),
        kem_ct: b64(&ct),
        kid: key.fingerprint(),
        proof: b64(&key.sign_view_proof(&t)),
    };
    Ok((accept, Half { device: hello.device.clone(), phone_eph: parts.eph, eph, mlkem, transcript: t }))
}

impl Half {
    /// The view's frame ciphers (node to phone, phone to node) once the phone's proof checks out; the ephemeral
    /// secrets are dropped here.
    fn finish(self, prove: &Prove) -> Result<(Sealer, Opener), String> {
        let proof = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(&prove.proof)
            .map_err(|_| "the phone's proof isn't base64url".to_string())?;
        v::check_phone_proof(&self.device, &proof, &self.transcript)?;
        let x = self.eph.agree(&self.phone_eph)?;
        let (p2n, n2p) = v::session_keys(&x, &self.mlkem, &self.transcript);
        Ok((Sealer::new(&n2p), Opener::new(&p2n)))
    }
}

/// The next text message as JSON, within [`STEP`]; anything else ends the handshake.
async fn read_json<S, T>(ws: &mut S) -> Result<T, String>
where
    S: futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
    T: serde::de::DeserializeOwned,
{
    loop {
        let m = tokio::time::timeout(STEP, ws.next())
            .await
            .map_err(|_| "the phone took too long".to_string())?
            .ok_or("the phone went away")?
            .map_err(|e| format!("the stream failed: {e}"))?;
        match m {
            Message::Text(t) if t.len() <= 16 * 1024 => {
                return serde_json::from_str(&t).map_err(|e| format!("not a handshake message: {e}"));
            }
            Message::Ping(_) | Message::Pong(_) => continue,
            _ => return Err("not a handshake message".into()),
        }
    }
}

async fn send<S>(ws: &mut S, m: Message) -> Result<(), String>
where
    S: futures::Sink<Message> + Unpin,
{
    ws.send(m).await.map_err(|_| "the stream closed".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleetlayer_plane::link::KemSecret;
    use fleetlayer_plane::root::{Admin, Alg};
    use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};

    fn enc(b: &[u8]) -> String {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
    }

    fn dec(s: &str) -> Vec<u8> {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s).unwrap()
    }

    /// A phone: its approver key (P-256, as a Secure Enclave makes them) and one hello's secrets.
    struct Phone {
        key: EcdsaKeyPair,
        device: Admin,
        eph: Ephemeral,
        kem: KemSecret,
        nonce: [u8; 32],
    }

    fn phone() -> Phone {
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng).unwrap();
        let device = Admin::new(Alg::ES256, key.public_key().as_ref()).unwrap();
        Phone { key, device, eph: Ephemeral::generate().unwrap(), kem: KemSecret::generate().unwrap(), nonce: [3; 32] }
    }

    impl Phone {
        fn hello(&self) -> Hello {
            Hello {
                protocol: v::PROTOCOL.into(),
                suite: v::SUITE.into(),
                nonce: enc(&self.nonce),
                eph: enc(&self.eph.public()),
                kem_key: enc(&self.kem.public()),
                device: self.device.clone(),
                approver_key: "apk_phone".into(),
            }
        }

        fn pin(&self, tenant: &str) -> crate::openbao::Pin {
            crate::openbao::Pin {
                tenant: tenant.into(),
                person: "p_nathan".into(),
                sign_key: base64::engine::general_purpose::STANDARD.encode(self.key.public_key().as_ref()),
            }
        }

        /// Check the node's answer as a phone does, with the node's key as the sign-in service gave it, and prove.
        fn prove(&self, view: &View, node_key: &[u8; 32], a: &Accept) -> (Prove, Sealer, Opener) {
            let ct = dec(&a.kem_ct);
            let t = v::transcript(
                view,
                (&a.kid, node_key),
                (&self.device, "apk_phone"),
                (&self.nonce, &dec(&a.nonce).try_into().unwrap()),
                (&self.eph.public(), &dec(&a.eph).try_into().unwrap()),
                &self.kem.public(),
                &ct,
            )
            .unwrap();
            v::check_node_proof(node_key, &dec(&a.proof), &t).unwrap();
            let sig = self.key.sign(&ring::rand::SystemRandom::new(), &v::proof_message(v::Role::Phone, &t)).unwrap();
            let x = self.eph.agree(&dec(&a.eph).try_into().unwrap()).unwrap();
            let (p2n, n2p) = v::session_keys(&x, &self.kem.decapsulate(&ct).unwrap(), &t);
            (Prove { proof: enc(sig.as_ref()) }, Sealer::new(&p2n), Opener::new(&n2p))
        }
    }

    fn view() -> View {
        View {
            tenant: "default".into(),
            node: "mac".into(),
            stream_id: "view-1".into(),
            session: "review@agents".into(),
            person: "person:nathan".into(),
            person_id: "p_nathan".into(),
            until: 1_800_000_000_000,
        }
    }

    /// A phone whose key the sign-in service pins in this node's tenant seals a view with the node: each checks the
    /// other's proof and both get the same keys, each direction its own.
    #[test]
    fn a_pinned_phone_seals_a_view_with_the_node() {
        let node_key = fleetlayer_secrets::workload::NodeKey::from_seed([8; 32]);
        let p = phone();
        let (accept, half) = answer(&view(), &node_key, &p.hello(), (&p.pin("t_home"), "t_home")).unwrap();
        assert_eq!(accept.kid, node_key.fingerprint());
        let (prove, mut phone_seal, mut phone_open) = p.prove(&view(), &node_key.public_bytes(), &accept);
        let (mut seal, mut open) = half.finish(&prove).unwrap();
        assert_eq!(phone_open.open(&seal.seal(b"frame").unwrap()).unwrap(), b"frame");
        assert_eq!(open.open(&phone_seal.seal(b"tap").unwrap()).unwrap(), b"tap");
    }

    /// A view is of a browser connection this node serves now, for the session it serves it to, ending soon enough;
    /// the stream's registration goes when its connection does.
    #[test]
    fn a_view_names_a_browser_connection_served_here() {
        let d = tempfile::tempdir().unwrap();
        let tool = |name: &str, command: &str| -> crate::tools::ToolConfig {
            serde_json::from_value(json!({"name": name, "command": command})).unwrap()
        };
        let node = Node::for_test_tools(
            d.path(),
            vec![],
            vec![tool("browser", "npx @playwright/mcp"), tool("notes", "notes-mcp")],
        );
        let now = 1_800_000_000_000;
        let req = |stream: &str, tool: &str, caller: &str, until: i64| l::BrowserViewServe {
            stream_id: "view-1".into(),
            tool_stream_id: stream.into(),
            tool: tool.into(),
            caller: caller.into(),
            person: "person:nathan".into(),
            until,
            tenant: "default".into(),
            person_id: "p_nathan".into(),
        };
        let soon = now + 60_000;
        let e = check(&node, &req("s1", "browser", "review@agents", soon), now).unwrap_err();
        assert!(e.message.contains("isn't open on this node"), "{}", e.message);
        let held = node.browser_views.add("s1", "browser", "review@agents", None);
        let _notes = node.browser_views.add("s2", "notes", "review@agents", None);
        let ok = check(&node, &req("s1", "browser", "review@agents", soon), now).unwrap();
        assert_eq!(
            (ok.node.as_str(), ok.session.as_str(), ok.stream_id.as_str()),
            (node.name.as_str(), "review@agents", "view-1")
        );
        assert!(check(&node, &req("s1", "browser", "other@agents", soon), now).is_err(), "another session");
        assert!(check(&node, &req("s2", "notes", "review@agents", soon), now).is_err(), "not a browser");
        assert!(check(&node, &req("s1", "browser", "review@agents", now - 1), now).is_err(), "ended");
        let far = now + l::BROWSER_VIEW_FOR_MS + CLOCK_SLACK_MS + 1;
        assert!(check(&node, &req("s1", "browser", "review@agents", far), now).is_err(), "longer than a view lasts");
        drop(held);
        assert!(check(&node, &req("s1", "browser", "review@agents", soon), now).is_err(), "its connection closed");
    }

    /// The whole accepting end over a stream, against a sign-in service: the hello's approver key ID is what the pin is
    /// looked up by, the view's tenant must be the node's own there (`openbao::my_tenant`, cached for the whole process,
    /// so given here), and the node hands back a seal the phone opens; an
    /// ID the sign-in service doesn't pin is refused.
    #[tokio::test]
    async fn a_view_seals_over_a_stream_against_the_sign_in_service() {
        crate::test_watchdog::watch();
        use tokio_tungstenite::tungstenite::protocol::Role as WsRole;
        let p = phone();
        let public = base64::engine::general_purpose::STANDARD.encode(p.key.public_key().as_ref());
        let app = axum::Router::new().route(
            "/workload/approver_keys/{key}",
            axum::routing::get(move |axum::extract::Path(key): axum::extract::Path<String>| {
                let public = public.clone();
                async move {
                    if key != "apk_phone" {
                        return Err(axum::http::StatusCode::NOT_FOUND);
                    }
                    Ok(axum::Json(json!({"key": key, "tenant": "t_home", "person": "p_nathan", "signKey": public})))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let issuer = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let home = tempfile::tempdir().unwrap();
        let mut node = Node::for_test(home.path());
        Arc::get_mut(&mut node).unwrap().workload_identity =
            Some(crate::config::IdentityConfig { issuer: issuer.clone(), ..Default::default() });
        let node_key = fleetlayer_secrets::workload::NodeKey::load_or_create(&crate::openbao::key_path(&node)).unwrap();
        let mut view = view();
        view.tenant = "t_home".into();
        let pair = || async {
            let (a, b) = tokio::io::duplex(1 << 16);
            let server = tokio_tungstenite::WebSocketStream::from_raw_socket(a, WsRole::Server, None).await;
            let client = tokio_tungstenite::WebSocketStream::from_raw_socket(b, WsRole::Client, None).await;
            (server, client)
        };
        // Sealed.
        let (mut server, mut client) = pair().await;
        let (n, i, v2) = (node.clone(), issuer.clone(), view.clone());
        let accepting = tokio::spawn(async move { accept(&n, (&i, "t_home"), v2, &mut server).await });
        client.send(Message::Text(serde_json::to_string(&p.hello()).unwrap().into())).await.unwrap();
        let Some(Ok(Message::Text(a))) = client.next().await else { panic!("no answer") };
        let a: Accept = serde_json::from_str(&a).unwrap();
        let (prove, _seal, mut open) = p.prove(&view, &node_key.public_bytes(), &a);
        client.send(Message::Text(serde_json::to_string(&prove).unwrap().into())).await.unwrap();
        let mut sealed = accepting.await.unwrap().unwrap();
        assert_eq!(sealed.person, "p_nathan");
        let frame = sealed.seal.seal(br#"{"started":{"tab":7}}"#).unwrap();
        assert_eq!(open.open(&frame).unwrap(), br#"{"started":{"tab":7}}"#, "the phone opens what the node seals");
        // An approver key ID the sign-in service doesn't pin.
        let (mut server, mut client) = pair().await;
        let (n, i, v2) = (node.clone(), issuer.clone(), view.clone());
        let accepting = tokio::spawn(async move { accept(&n, (&i, "t_home"), v2, &mut server).await });
        let mut unknown = p.hello();
        unknown.approver_key = "apk_unknown".into();
        client.send(Message::Text(serde_json::to_string(&unknown).unwrap().into())).await.unwrap();
        let e = accepting.await.unwrap().unwrap_err();
        assert!(e.contains("isn't pinned"), "{e}");
        assert!(public_reason(&e).contains("isn't confirmed"), "the phone hears it plainly");
        // A view in another fleet than the node's.
        let (mut server, mut client) = pair().await;
        let (n, i) = (node.clone(), issuer.clone());
        let elsewhere = View { tenant: "t_other".into(), ..view.clone() };
        let accepting = tokio::spawn(async move { accept(&n, (&i, "t_home"), elsewhere, &mut server).await });
        client.send(Message::Text(serde_json::to_string(&p.hello()).unwrap().into())).await.unwrap();
        assert!(accepting.await.unwrap().unwrap_err().contains("another fleet"));
    }

    /// The phone's key counts only as the sign-in service pins it in this node's own tenant; never this node's own
    /// key; and a proof made for another view, or by another key, doesn't finish it.
    #[test]
    fn only_a_key_the_sign_in_service_pins_here_proves() {
        let node_key = fleetlayer_secrets::workload::NodeKey::from_seed([8; 32]);
        let (p, other) = (phone(), phone());
        let refused =
            |hello: &Hello, pin: &crate::openbao::Pin| answer(&view(), &node_key, hello, (pin, "t_home")).err();
        assert!(refused(&p.hello(), &p.pin("t_other")).unwrap().contains("isn't the one the sign-in service pins"));
        assert!(
            refused(&p.hello(), &other.pin("t_home")).unwrap().contains("isn't the one"),
            "a key the control plane swapped in"
        );
        let mut dana = p.pin("t_home");
        dana.person = "p_dana".into();
        assert!(refused(&p.hello(), &dana).unwrap().contains("someone other than"), "another person's phone");
        let mut own = p.hello();
        own.device = Admin::new(Alg::EdDSA, &node_key.public_bytes()).unwrap();
        assert!(refused(&own, &p.pin("t_home")).unwrap().contains("this node's own"));
        let mut old = p.hello();
        old.suite = "x25519/hkdf-sha256/chacha20poly1305".into();
        assert!(refused(&old, &p.pin("t_home")).is_some(), "no classical suite");
        // The phone checks the node's answer against the view it asked for: a plane that told it another stream fails.
        let (accept, half) = answer(&view(), &node_key, &p.hello(), (&p.pin("t_home"), "t_home")).unwrap();
        let mut told_otherwise = view();
        told_otherwise.stream_id = "view-2".into();
        let t = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            p.prove(&told_otherwise, &node_key.public_bytes(), &accept)
        }));
        assert!(t.is_err(), "the node's proof doesn't check out for another view");
        // Another phone's proof doesn't finish it.
        let (accept2, _) = answer(&view(), &node_key, &other.hello(), (&other.pin("t_home"), "t_home")).unwrap();
        let (wrong, _, _) = other.prove(&view(), &node_key.public_bytes(), &accept2);
        assert!(half.finish(&wrong).is_err());
    }
}
