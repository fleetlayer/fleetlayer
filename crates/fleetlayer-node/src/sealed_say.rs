//! A person's words sealed to this node (sc-10486, `docs/envelopes.md` "People's messages"): the phone, the dashboard
//! and a page's chat seal what the person says, and the control plane passes it on unread
//! (`SessionAction::Say { sealed }`). Here it's opened and checked before anything of it is typed:
//!
//! - sealed to this node's keys (both layers: `pq::open`), for this node, this session (by its ID) and this message;
//! - sealed within [`SayPlain::MAX_AGE`], and taken once: its body's hash is claimed in `delivery-ids.json` like a
//!   sealed address (`deliver::Deliveries`), so a copy the plane kept can't be typed again;
//! - signed by the person's device, its approver key as the sign-in service pins it now (asked each time, so a removed
//!   device fails at delivery, not only when it sent), or its messages key (stage 3), which signs without a prompt and
//!   counts only through its approver key's vouch, checked here against that pinned key ([`vouched_key`]); or vouched for by a node (the dashboard's or a page's, which seal
//!   for the person signed in there: [`seal`]) whose sign key its anchor at the sign-in service names, and that may
//!   speak for that person here: the person's own node, or a node owned as this one is (on a person's node, only for
//!   her), as summaries are sealed to the dashboard's node.
//!
//! Then this node writes the line naming the speaker itself, `From <name> (<via>): `, unless the person is this node's
//! owner as the sign-in service says (`openbao::owner_of`): never on the plane's word. A node with `says: sealed: true`
//! takes no say in the clear from its plane ([`refuse_clear`]).

use std::sync::atomic::{AtomicBool, Ordering};

use fleetlayer_protocol::link::{self as l, SayPlain, SaySpeaker, SignedSay};
use fleetlayer_protocol::rpc::RpcError;
use sha2::Digest;

use crate::Node;

static BY_CONFIG: AtomicBool = AtomicBool::new(false);

/// Take no say in the clear from the control plane from now on (`says: sealed: true` in node.yaml).
pub fn seal_by_config() {
    BY_CONFIG.store(true, Ordering::Relaxed);
}

/// Whether this node takes people's says only sealed.
pub fn on() -> bool {
    BY_CONFIG.load(Ordering::Relaxed)
}

/// A say from the plane with words in the clear, refused on a node that takes them only sealed, whatever the plane
/// says of itself.
pub fn refuse_clear(action: &l::SessionAction) -> Result<(), RpcError> {
    if let l::SessionAction::Say { sealed: None, .. } = action
        && on()
    {
        return Err(RpcError::refused(
            "this node takes people's messages only sealed to it (says: sealed in its node.yaml): send it from an app \
             that seals them",
        ));
    }
    Ok(())
}

/// What a sealed say opened to: what to type, and who said it, named only when they don't own this node.
#[derive(Debug)]
pub struct Opened {
    pub text: String,
    pub images: Vec<l::SayImage>,
    pub files: Vec<l::SayFile>,
    pub speaker: Option<SaySpeaker>,
    /// Signed by the person's device or vouched for by a node this one checked, never the plane's word alone.
    pub signed: bool,
}

/// How many sealed says a minute this node looks up a device's key for: each costs a request to the sign-in service.
const DEVICE_ASKS_PER_MINUTE: u32 = 120;

static DEVICE_ASKS: std::sync::Mutex<(i64, u32)> = std::sync::Mutex::new((0, 0));

fn device_ask_allowed(now_ms: i64) -> bool {
    let mut m = DEVICE_ASKS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let minute = now_ms / 60_000;
    if m.0 != minute {
        *m = (minute, 0);
    }
    m.1 += 1;
    m.1 <= DEVICE_ASKS_PER_MINUTE
}

/// How many sealed says a minute one person's are checked here: one person's flood (or a plane replaying theirs) can't
/// use up [`DEVICE_ASKS_PER_MINUTE`] for everyone.
const PERSON_SAYS_PER_MINUTE: u32 = 30;

static PERSON_SAYS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, (i64, u32)>>> =
    std::sync::LazyLock::new(Default::default);

fn person_say_allowed(person: &str, now_ms: i64) -> bool {
    let mut m = PERSON_SAYS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let minute = now_ms / 60_000;
    m.retain(|_, (at, _)| *at == minute);
    let (at, n) = m.entry(person.to_string()).or_insert((minute, 0));
    *at = minute;
    *n += 1;
    *n <= PERSON_SAYS_PER_MINUTE
}

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// Open and check a sealed say for session `session_id` here, with the plane's message ID `id` (`<person>/<message>`)
/// and its word on who's speaking (`speaker`, only ever used for their name, and only when it names the signer).
pub async fn open(
    node: &Node,
    session_id: &str,
    id: Option<&str>,
    sealed: &str,
    speaker: Option<&SaySpeaker>,
) -> Result<Opened, RpcError> {
    let refused = |why: String| RpcError::refused(format!("a sealed message wasn't taken: {why}"));
    let (plain, signed) = opened_and_checked(node, sealed, SayPlain::KIND, session_id, id).await.map_err(refused)?;
    // Taken once: the plane can't hand the same sealed copy over again.
    let hash = hex::encode(sha2::Sha256::digest(signed.body.as_bytes()));
    if node.deliveries.claim(&format!("say:{hash}"), true).await?.is_some() {
        return Err(refused("it was taken already".into()));
    }
    let owner = crate::openbao::owner_of(node, &node.name, 60).await;
    let speaker = named(&plain, speaker, owner);
    let text = match &speaker {
        Some(s) => with_line(&line(s), plain.text),
        None => plain.text,
    };
    Ok(Opened { text, images: plain.images, files: plain.files, speaker, signed: true })
}

/// A sealed say or answer opened with this node's keys, checked inside ([`check_plain`]: of `kind`, for this node,
/// session `session_id` and message `id`, fresh), and its signer checked; counted against the person's minute. Why
/// not, when it isn't.
async fn opened_and_checked(
    node: &Node,
    sealed: &str,
    kind: &str,
    session_id: &str,
    id: Option<&str>,
) -> Result<(SayPlain, SignedSay), String> {
    let opened = crate::pq::open(&node.identity, &node.pq_identity, sealed)
        .map_err(|e| format!("it doesn't open with this node's keys ({e})"))?;
    let signed: SignedSay = serde_json::from_slice(&opened).map_err(|_| "not a signed message".to_string())?;
    drop(opened);
    let plain: SayPlain = serde_json::from_str(&signed.body).map_err(|_| "not a person's message".to_string())?;
    if plain.kind != kind {
        return Err(if kind == SayPlain::KIND { "not a person's message" } else { "not a person's answer" }.into());
    }
    check_plain(&plain, &node.name, session_id, id, now_ms())?;
    match (&signed.device, &signed.node) {
        (Some(device), None) => device_check(node, device, &plain, &signed).await?,
        (None, Some(signer)) => node_check(node, signer, &plain, &signed).await?,
        _ => return Err("it's signed by a device or a node, one of them".into()),
    }
    // Counted only once its signature and signer check out: anyone with this node's public key can seal a message
    // naming a person, and mustn't use up their minute. Before it's taken, so a message refused here can be tried again.
    if !person_say_allowed(&plain.person, now_ms()) {
        return Err("too many sealed messages from this person this minute: try again shortly".into());
    }
    Ok((plain, signed))
}

/// The words of a person's sealed answer to question `question` of version `version` of form `form_id` on session
/// `session_id`, with the chosen options the plane passed on (`chosen`), opened and checked as a say is (sc-12477):
/// sealed for this node and session as that question's answer
/// ([`answer_id`](fleetlayer_protocol::sealed_say::answer_id), built here), fresh, signed by the
/// person's device or vouched for, and with the same chosen options inside, so a plane can't move the words to another
/// question or flip the choice beside them, and signed by the person the plane says answered (`by_id`, their ID), so
/// it can't pass one person's sealed words on as another's. Not claimed once as a say is: the form's plugin takes only the first answer
/// to a version, so a copy sent again (a retry after a lost reply) is answered as answered already, not refused.
/// `None` for no words.
pub async fn open_answer(
    node: &Node,
    session_id: &str,
    form_id: &str,
    version: u32,
    question: usize,
    chosen: &[u32],
    by_id: Option<&str>,
    sealed: &str,
) -> Result<Option<String>, RpcError> {
    let refused = |why: String| RpcError::refused(format!("a sealed answer wasn't taken: {why}"));
    let id = fleetlayer_protocol::sealed_say::answer_id(form_id, version, question);
    let (plain, _) =
        opened_and_checked(node, sealed, SayPlain::ANSWER_KIND, session_id, Some(&id)).await.map_err(refused)?;
    if plain.id != id {
        return Err(refused("it was sealed for another question".into()));
    }
    if by_id != Some(plain.person.as_str()) {
        return Err(refused("it was signed by another person than the one answering".into()));
    }
    if plain.chosen.as_deref().unwrap_or_default() != chosen {
        return Err(refused("the options chosen aren't the ones the person sealed".into()));
    }
    if !plain.images.is_empty() || !plain.files.is_empty() {
        return Err(refused("an answer carries words only".into()));
    }
    Ok(Some(plain.text).filter(|t| !t.trim().is_empty()))
}

/// The checks of what's inside that need nothing fetched: what it is, for this node, this session and this message,
/// and sealed recently.
fn check_plain(plain: &SayPlain, me: &str, session_id: &str, id: Option<&str>, now: i64) -> Result<(), String> {
    if plain.kind != SayPlain::KIND && plain.kind != SayPlain::ANSWER_KIND {
        return Err("not a person's message".into());
    }
    if plain.node != me {
        return Err(format!("it was sealed for {}, not this node", plain.node));
    }
    if plain.session != session_id {
        return Err("it was sealed for another session".into());
    }
    // The plane keeps one person's message IDs from meeting another's (`<person>/<id>`); the device knows only its own.
    let Some(id) = id else { return Err("it came without its message ID".into()) };
    if plain.id.is_empty() || !(id == plain.id || id.ends_with(&format!("/{}", plain.id))) {
        return Err("it was sealed for another message".into());
    }
    if plain.at > now + SayPlain::CLOCK_SLACK {
        return Err("it says it was sealed in the future".into());
    }
    if now - plain.at > SayPlain::MAX_AGE {
        return Err("it was sealed over ten minutes ago: send it again".into());
    }
    Ok(())
}

/// A device's signature on a say: its key as the sign-in service pins it now, for the person the say names, in this
/// node's fleet.
async fn device_check(
    node: &Node,
    device: &l::DeviceSigner,
    plain: &SayPlain,
    signed: &SignedSay,
) -> Result<(), String> {
    if plain.person != device.person {
        return Err("it names another person than the device's".into());
    }
    if node.workload_identity.is_none() {
        return Err("a message from a phone needs this node to have a sign-in service (identity: in node.yaml)".into());
    }
    let issuer = crate::openbao::issuer(node)?;
    let tenant = crate::openbao::my_tenant(node).await?;
    if !device_ask_allowed(now_ms()) {
        return Err("too many sealed messages from phones this minute: try again shortly".into());
    }
    let pin = crate::openbao::pinned_key(&issuer, &device.approver_key).await?;
    let message = l::device_say_message(signed.body.as_bytes());
    match signed.signed_with.as_deref() {
        None => crate::secret_put::check_device_sig(device, &pin, &tenant, &message, &signed.sig),
        Some(SignedSay::MESSAGES) => {
            if !device_ask_allowed(now_ms()) {
                return Err("too many sealed messages from phones this minute: try again shortly".into());
            }
            let vouch = crate::openbao::messages_vouch(&issuer, &device.approver_key).await?;
            let key = vouched_key(&vouch, &pin, &issuer, &tenant, device)?;
            verify_es256(&key, &message, &signed.sig)
                .map_err(|_| "the phone's signature doesn't match its messages key".to_string())
        }
        Some(other) => Err(format!("it says it was signed with a key this node doesn't know ({other})")),
    }
}

/// The messages key a phone's approver key vouched for, checked here against the approver key the sign-in service pins
/// (`pin`), never on the sign-in service's word: its signature, and that it's for this fleet (`issuer`, `tenant`), this
/// person and this approver key, and a key of its own.
fn vouched_key(
    vouch: &fleetlayer_protocol::messages_key::Vouch,
    pin: &crate::openbao::Pin,
    issuer: &str,
    tenant: &str,
    device: &l::DeviceSigner,
) -> Result<Vec<u8>, String> {
    use base64::Engine;
    use fleetlayer_protocol::messages_key::{self as mk, MessagesKeyAdd};
    let url = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let body = url.decode(vouch.body.trim_end_matches('=')).map_err(|_| "its messages key's vouch isn't base64url")?;
    let a: MessagesKeyAdd = serde_json::from_slice(&body).map_err(|_| "its messages key's vouch isn't one")?;
    a.validate().map_err(|e| format!("its messages key's vouch is malformed: {e}"))?;
    if pin.tenant != tenant || a.tenant != tenant {
        return Err("the phone's keys are for another fleet than this node's".into());
    }
    if pin.person != device.person || a.person != device.person {
        return Err("the phone's keys are someone else's than the person the message names".into());
    }
    if a.approver_key != device.approver_key {
        return Err("its messages key was vouched for by another phone".into());
    }
    if a.issuer.trim_end_matches('/') != issuer.trim_end_matches('/') {
        return Err("its messages key was vouched for at another sign-in service".into());
    }
    let std = base64::engine::general_purpose::STANDARD;
    let sign_key = std.decode(&pin.sign_key).map_err(|_| "the sign-in service's key for the phone isn't base64")?;
    verify_es256(&sign_key, &mk::message(&body), &vouch.sig)
        .map_err(|_| "its messages key wasn't vouched for by the phone's approver key".to_string())?;
    let key = std.decode(&a.messages_key).map_err(|_| "its messages key isn't base64")?;
    if key == sign_key {
        return Err("its messages key is its approver key".into());
    }
    Ok(key)
}

/// An ES256 signature (`sig`, DER, base64url) by the P-256 key `key` (uncompressed point) over `message`.
fn verify_es256(key: &[u8], message: &[u8], sig: &str) -> Result<(), String> {
    use base64::Engine;
    let admin = fleetlayer_plane::root::Admin::new(fleetlayer_plane::root::Alg::ES256, key)?;
    let sig = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(sig.trim_end_matches('='))
        .map_err(|_| "the signature isn't base64url".to_string())?;
    admin.verifies(message, &sig).map_err(|_| "the signature doesn't match".to_string())
}

/// A node's word that `plain.person` said it (the dashboard's, a page's): its signature under the say domain, with the
/// key its anchor at the sign-in service names (never a key pinned on first use, nor the plane's list alone), from a node
/// that may speak for that person here ([`may_vouch`]).
async fn node_check(node: &Node, signer: &str, plain: &SayPlain, signed: &SignedSay) -> Result<(), String> {
    let key = if signer == node.name {
        fleetlayer_secrets::workload::NodeKey::load_or_create(&crate::openbao::key_path(node))?.public_bytes()
    } else {
        let anchor = crate::sealed::anchored(node)
            .await
            .into_iter()
            .find(|(n, _)| n == signer)
            .and_then(|(_, p)| p.anchored)
            .ok_or_else(|| {
                format!("{signer} isn't anchored at the sign-in service, so this node takes no message it vouches for")
            })?;
        let (_, raw) = crate::secret_put::listed_sign_key(node, signer).await?;
        if fleetlayer_secrets::workload::fingerprint(&raw) != anchor.key {
            return Err(format!("{signer}'s sign key isn't the one its anchor at the sign-in service names"));
        }
        raw
    };
    fleetlayer_secrets::workload::verify_say(signed.body.as_bytes(), &signed.sig, &key)?;
    let mine = crate::openbao::owner_of(node, &node.name, 60).await;
    let theirs = if signer == node.name { mine.clone() } else { crate::openbao::owner_of(node, signer, 60).await };
    may_vouch(signer, &plain.person, mine, theirs)
}

/// Whether a node owned by `theirs` may speak for `person` on this one, owned by `mine` (both as the sign-in service
/// says): the person's own node; or a node owned alike (a team's, the tenant's, nobody's), where on a person's node
/// only for her. The rule summaries are sealed to the dashboard's node by.
fn may_vouch(
    signer: &str,
    person: &str,
    mine: Result<Option<String>, String>,
    theirs: Result<Option<String>, String>,
) -> Result<(), String> {
    let (mine, theirs) = match (mine, theirs) {
        (Ok(m), Ok(t)) => (m, t),
        (Err(e), _) | (_, Err(e)) => return Err(format!("whose nodes these are can't be checked now: {e}")),
    };
    if theirs.as_deref() == Some(person) {
        return Ok(());
    }
    let personal = |o: &Option<String>| o.as_deref().is_some_and(|o| o.starts_with("p_"));
    if mine == theirs && (!personal(&mine) || mine.as_deref() == Some(person)) {
        return Ok(());
    }
    Err(format!("{signer} may not speak for {person} on this node: it's neither theirs nor owned as this one is"))
}

/// Seal what a person says, for a plugin of this node that sends it as them (`_fleetlayer.dev/say/seal`, sc-10486): the
/// control plane must let the plugin act for them (`act_for_people`), and the session's node must have proven its keys
/// to this one. Signed with this node's key, recorded in its audit log (who, where and which message, never the words),
/// and sealed to the session's node only.
///
/// When it can't, the error says whether the plugin may send the words in the clear instead (sc-12455): only with
/// `{"reason": "clear"}`, when nothing shows the session's node takes sealed messages (no keys proven, or the plane
/// doesn't let the plugin act for the person) and this node has never sealed to it ([`SealedTargets`]). Any other
/// failure, to a node that has proven its keys or that this node sealed to before, means the plugin sends nothing: a
/// plane that hides a node's keys can't get the words in the clear.
pub async fn seal(
    node: &Node,
    plugin: &str,
    s: fleetlayer_protocol::ext::SaySeal,
) -> Result<serde_json::Value, RpcError> {
    let bad = |what: &str| RpcError::invalid_params(format!("a say to seal needs {what}"));
    if s.node.is_empty() || s.node.contains(['@', ' ']) {
        return Err(bad("its session's node"));
    }
    if s.session.is_empty() || s.session.len() > 128 || s.session.contains(['@', ' ', '/']) {
        return Err(bad("its session's ID"));
    }
    if s.id.is_empty() || s.id.len() > 64 || s.id.contains('/') {
        return Err(bad("its message ID (at most 64 characters, no /)"));
    }
    if s.answer.is_some() && (!s.images.is_empty() || !s.files.is_empty()) {
        return Err(RpcError::invalid_params("an answer to seal carries words only"));
    }
    let targets = SealedTargets::of(node);
    let before = targets.has(&s.node);
    // Nothing shows the target takes sealed messages: the plugin may go clear, unless this node sealed to it before.
    let unproven = |e: RpcError| if before { always_sealed(&s.node, e) } else { may_go_clear(e) };
    let caller = format!("plugin:{plugin}");
    crate::sealed::acting_for(node, &caller, &s.for_person).await.map_err(unproven)?;
    let peer = node
        .link
        .peer()
        .await
        .ok_or_else(|| RpcError::not_here("this node isn't linked to a control plane now"))
        .map_err(unproven)?;
    let offered = crate::sync::offered_keys(&peer).await.map_err(unproven)?;
    let mut results = vec![];
    let wanted = [s.node.clone()];
    let plans = crate::sync::plan(node, &wanted, &offered, &mut results).await.map_err(unproven)?;
    let now = now_ms();
    let plans = crate::sync::prove(node, &peer, &format!("{plugin}/say"), now as u64, plans, &mut results)
        .await
        .map_err(unproven)?;
    let Some((target, plan)) = plans.into_iter().next() else {
        let why = results.first().and_then(|r| r["error"].as_str()).unwrap_or("refused").to_string();
        return Err(unproven(RpcError::refused(why)));
    };
    // From here the target has proven its keys: whatever goes wrong, nothing goes in the clear.
    let detail = serde_json::json!({"person": s.for_person, "message": s.id, "plugin": plugin}).to_string();
    let what = if s.answer.is_some() { "answer" } else { "say" };
    if let Err(why) = crate::audit::record(node, "seal", &format!("{what}:{}@{}", s.session, s.node), &detail).await {
        return Err(RpcError::refused(format!("{} couldn't record this in the audit log: {why}", node.name)));
    }
    let plain = SayPlain {
        kind: if s.answer.is_some() { SayPlain::ANSWER_KIND } else { SayPlain::KIND }.into(),
        node: target.clone(),
        session: s.session,
        id: s.id,
        person: s.for_person,
        via: s.via,
        at: now,
        text: s.text,
        images: s.images,
        files: s.files,
        chosen: s.answer,
    };
    let body = serde_json::to_string(&plain).map_err(|e| RpcError::internal(e.to_string()))?;
    drop(plain);
    let key = fleetlayer_secrets::workload::NodeKey::load_or_create(&crate::openbao::key_path(node))
        .map_err(|e| RpcError::refused(format!("this node can't sign a message: {e}")))?;
    let signed = SignedSay {
        sig: key.sign_say(body.as_bytes()),
        body,
        device: None,
        node: Some(node.name.clone()),
        signed_with: None,
    };
    let bytes = serde_json::to_vec(&signed).map_err(|e| RpcError::internal(e.to_string()))?;
    let sealed = crate::sync::seal_planned(&target, &plan, &bytes).map_err(|e| RpcError::refused(e.to_string()))?;
    if sealed.len() > l::SEALED_SAY_MAX {
        return Err(RpcError::invalid_params(
            "that message is too big to seal: send fewer or smaller pictures and files",
        ));
    }
    targets
        .add(&s.node)
        .map_err(|e| RpcError::refused(format!("{} couldn't remember sealing to {}: {e}", node.name, s.node)))?;
    Ok(serde_json::json!({"sealed": sealed}))
}

/// A failure before anything showed the target takes sealed messages, to a node never sealed to: the plugin may send
/// the words in the clear, as before sealing.
fn may_go_clear(mut e: RpcError) -> RpcError {
    e.data = Some(serde_json::json!({"reason": "clear"}));
    e
}

/// A failure to seal to a node this one has sealed to before: nothing goes, whatever the plane says the node offers.
fn always_sealed(target: &str, e: RpcError) -> RpcError {
    RpcError::refused(format!(
        "{target} only takes sealed messages, and this one couldn't be sealed ({})",
        e.message.trim_end_matches('.')
    ))
}

/// The nodes this node has sealed a person's message to for its plugins (`sealed-say-targets.json` in its state): once
/// it has, a plugin's message there is never sent in the clear again (sc-12455), as the phone's `SealedNodes` keeps.
pub struct SealedTargets {
    path: std::path::PathBuf,
}

impl SealedTargets {
    pub fn of(node: &Node) -> SealedTargets {
        SealedTargets { path: crate::sync::state_dir(node).join("sealed-say-targets.json") }
    }

    fn read(&self) -> std::collections::BTreeSet<String> {
        std::fs::read(&self.path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn has(&self, target: &str) -> bool {
        self.read().contains(target)
    }

    pub fn add(&self, target: &str) -> std::io::Result<()> {
        static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _held = WRITING.lock().unwrap_or_else(|e| e.into_inner());
        let mut all = self.read();
        if !all.insert(target.to_string()) {
            return Ok(());
        }
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(&all).unwrap_or_default())?;
        std::fs::rename(&tmp, &self.path)
    }
}

/// Who to name in front of the words: nobody when the signer owns this node by the sign-in service's word, otherwise
/// the signer, with the plane's name for them only when the plane names the same person.
fn named(plain: &SayPlain, speaker: Option<&SaySpeaker>, owner: Result<Option<String>, String>) -> Option<SaySpeaker> {
    if matches!(&owner, Ok(Some(o)) if *o == plain.person) {
        return None;
    }
    let told = speaker.filter(|s| s.id == plain.person);
    let name = told.map(|s| plain_line(&s.name, 60)).filter(|n| !n.is_empty()).unwrap_or_else(|| plain.person.clone());
    Some(SaySpeaker {
        person: l::person_signer(&plain.person),
        name,
        via: plain_line(&plain.via, 120),
        id: plain.person.clone(),
    })
}

/// The line naming a speaker, as the control plane wrote it before says were sealed.
fn line(s: &SaySpeaker) -> String {
    if s.via.is_empty() { format!("From {}: ", s.name) } else { format!("From {} ({}): ", s.name, s.via) }
}

fn with_line(line: &str, text: String) -> String {
    if text.is_empty() { line.trim_end().to_string() } else { format!("{line}{text}") }
}

/// One line of plain text: no control or hidden characters, spaces collapsed, at most `max` characters.
fn plain_line(s: &str, max: usize) -> String {
    let kept: String =
        s.chars().map(|c| if c.is_control() || fleetlayer_protocol::plain::is_hidden(c) { ' ' } else { c }).collect();
    kept.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The nodes sealed to are kept across runs, and a failure to seal says whether the plugin may go clear: only
    /// before any seal to that node, never after (sc-12455).
    #[test]
    fn a_node_sealed_to_is_remembered_and_never_gets_the_clear_again() {
        let dir = tempfile::tempdir().unwrap();
        let t = SealedTargets { path: dir.path().join("state/sealed-say-targets.json") };
        assert!(!t.has("mac"));
        t.add("mac").unwrap();
        t.add("mac").unwrap();
        let again = SealedTargets { path: t.path.clone() };
        assert!(again.has("mac") && !again.has("pi"));
        let clear = may_go_clear(RpcError::refused("no keys proven"));
        assert_eq!(clear.data, Some(serde_json::json!({"reason": "clear"})));
        let never = always_sealed("mac", RpcError::refused("no keys proven"));
        assert_eq!(never.data, None, "nothing lets a plugin go clear");
        assert_eq!(never.message, "mac only takes sealed messages, and this one couldn't be sealed (no keys proven)");
    }

    fn plain(at: i64) -> SayPlain {
        SayPlain {
            kind: SayPlain::KIND.into(),
            node: "home".into(),
            session: "sid-1".into(),
            id: "m-1".into(),
            person: "p_dana".into(),
            via: "the Fleetlayer app".into(),
            at,
            text: "hello".into(),
            images: vec![],
            files: vec![],
            chosen: None,
        }
    }

    /// A sealed say is for this node, this session (by ID) and this message, sealed in the last ten minutes.
    #[test]
    fn a_sealed_say_is_checked_against_where_it_was_delivered() {
        let now = 1_000_000_000;
        let ok = |p: &SayPlain, session: &str, id: Option<&str>| check_plain(p, "home", session, id, now);
        let p = plain(now - 1000);
        assert_eq!(ok(&p, "sid-1", Some("person:dana/m-1")), Ok(()));
        assert_eq!(ok(&p, "sid-1", Some("m-1")), Ok(()));
        assert!(ok(&p, "sid-2", Some("person:dana/m-1")).unwrap_err().contains("another session"));
        assert!(ok(&p, "sid-1", Some("person:dana/m-2")).unwrap_err().contains("another message"));
        assert!(ok(&p, "sid-1", Some("person:dana/xm-1")).unwrap_err().contains("another message"));
        assert!(ok(&p, "sid-1", None).unwrap_err().contains("message ID"));
        assert!(check_plain(&p, "work", "sid-1", Some("m-1"), now).unwrap_err().contains("not this node"));
        assert!(ok(&plain(now - SayPlain::MAX_AGE - 1), "sid-1", Some("m-1")).unwrap_err().contains("ten minutes"));
        assert!(ok(&plain(now + SayPlain::CLOCK_SLACK + 1), "sid-1", Some("m-1")).unwrap_err().contains("future"));
        let mut other = plain(now);
        other.kind = "fleetlayer.secret-put/1".into();
        assert!(ok(&other, "sid-1", Some("m-1")).is_err());
    }

    /// The node names the speaker itself: nobody only when the sign-in service says the signer owns this node, so a
    /// plane can't make someone else's words read as the owner's; the plane's name only when it names the signer.
    #[test]
    fn the_node_names_whoever_isnt_its_owner() {
        let p = plain(0);
        let told =
            SaySpeaker { person: "person:dana".into(), name: "Dana\nK".into(), via: "x".into(), id: "p_dana".into() };
        assert_eq!(named(&p, Some(&told), Ok(Some("p_dana".into()))), None, "the owner's own machine");
        let s = named(&p, Some(&told), Ok(Some("p_sam".into()))).unwrap();
        assert_eq!(
            (s.name.as_str(), s.via.as_str(), s.person.as_str()),
            ("Dana K", "the Fleetlayer app", "person:p_dana"),
        );
        assert_eq!(line(&s), "From Dana K (the Fleetlayer app): ");
        // Can't check the owner: named. No owner: named.
        assert!(named(&p, Some(&told), Err("down".into())).is_some());
        assert!(named(&p, None, Ok(None)).is_some());
        // The plane names someone else: its name isn't used.
        let wrong = SaySpeaker { id: "p_sam".into(), name: "Sam".into(), ..told.clone() };
        let s = named(&p, Some(&wrong), Ok(None)).unwrap();
        assert_eq!((s.name.as_str(), s.person.as_str()), ("p_dana", "person:p_dana"));
        assert_eq!(with_line("From Dana: ", String::new()), "From Dana:");
        assert_eq!(with_line("From Dana: ", "hi".into()), "From Dana: hi");
    }

    /// A node with `says: sealed: true` refuses a say in the clear, and only that.
    #[test]
    fn who_may_vouch_for_a_person() {
        let p = |s: &str| Ok(Some(s.to_string()));
        let ok = |mine, theirs| may_vouch("web", "p_dana", mine, theirs).is_ok();
        assert!(ok(p("p_lee"), p("p_dana")), "her own node vouches for her anywhere");
        assert!(ok(p("team:ops"), p("team:ops")), "owned alike");
        assert!(ok(Ok(None), Ok(None)), "nobody's alike");
        assert!(ok(p("p_dana"), p("p_dana")));
        assert!(!ok(p("p_lee"), p("p_lee")), "on Lee's node, Lee's other node speaks only for Lee");
        assert!(!ok(p("team:ops"), p("team:web")), "owned differently");
        assert!(!ok(p("team:ops"), Ok(None)));
        assert!(!ok(Ok(None), p("team:ops")));
        assert!(!ok(Err("down".into()), p("p_dana")), "never guessed");
    }

    #[test]
    fn one_persons_says_have_their_own_budget() {
        let minute = 7 * 60_000;
        for _ in 0..PERSON_SAYS_PER_MINUTE {
            assert!(person_say_allowed("p_budget", minute));
        }
        assert!(!person_say_allowed("p_budget", minute), "past the budget");
        assert!(person_say_allowed("p_budget_other", minute), "someone else's are counted apart");
        assert!(person_say_allowed("p_budget", minute + 60_000), "a new minute");
    }

    #[test]
    fn a_sealing_node_refuses_clear_says() {
        let clear = l::SessionAction::Say {
            text: "hi".into(),
            id: None,
            images: vec![],
            files: vec![],
            speaker: None,
            sealed: None,
        };
        let sealed = l::SessionAction::Say {
            text: String::new(),
            id: Some("m".into()),
            images: vec![],
            files: vec![],
            speaker: None,
            sealed: Some("x".into()),
        };
        assert!(refuse_clear(&clear).is_ok(), "off by default");
        seal_by_config();
        assert!(refuse_clear(&clear).unwrap_err().message.contains("only sealed"));
        assert!(refuse_clear(&sealed).is_ok());
        assert!(refuse_clear(&l::SessionAction::Interrupt).is_ok());
        BY_CONFIG.store(false, Ordering::Relaxed);
    }
}
