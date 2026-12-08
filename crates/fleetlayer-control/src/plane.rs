//! The plane's identity for federation, stage 1 (`docs/plane-identity.md`): its public card, signed by the plane
//! signer plugin on the node `control.yaml` names (`plane_signer: {node, plugin}`), which holds the key. This control
//! plane never holds the key: it asks for a freshly signed card every hour, checks it, keeps the newest in memory, and
//! serves it at `/.well-known/fleetlayer-plane`. `/healthz` warns 12 hours before the card expires and fails once it
//! has.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::Json;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use fleetlayer_protocol::link as l;
use serde_json::Value;

use crate::App;

static SIGNER: OnceLock<Option<(String, String, String)>> = OnceLock::new();
static CARD: Mutex<Option<(fleetlayer_plane::Signed, fleetlayer_plane::Card)>> = Mutex::new(None);
static LAST_ERROR: Mutex<Option<String>> = Mutex::new(None);
/// With `plane_signer.id: first`, the ID pinned from the first card, once there is one (from the database at start).
static PINNED: Mutex<Option<String>> = Mutex::new(None);

/// `plane_signer.id: first`: take the ID of the first card the signer's node gives, and from then on only that one. For
/// a plane whose signer makes its keys where nobody configuring the control plane sees them (a hosted cell), and whose
/// node joined with a one-time token only its own workload held.
pub const FIRST: &str = "first";

/// How often a fresh card is asked for.
const REFRESH: Duration = Duration::from_secs(3600);
/// How long before a card expires `/healthz` warns.
const WARN_BEFORE_SECS: i64 = 12 * 3600;

pub fn configure(signer: Option<(String, String, String)>) {
    let _ = SIGNER.set(signer);
}

fn signer() -> Option<&'static (String, String, String)> {
    SIGNER.get().and_then(|s| s.as_ref())
}

/// This plane's ID, from `plane_signer` in control.yaml, or the one pinned with `id: first`, when it has one.
pub fn own_id() -> Option<String> {
    let (_, _, id) = signer()?;
    if id != FIRST {
        return Some(id.clone());
    }
    PINNED.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// With `id: first`, the ID pinned before (kept in the database), so it's known before the first card of this run; and
/// the last card taken, while it's still current, so a restart or a move doesn't wait for the signer to have one.
pub async fn load_pinned(db: &crate::db::Db) -> anyhow::Result<()> {
    let Some((_, _, configured)) = signer() else { return Ok(()) };
    let row: Option<(String, Option<String>)> =
        sqlx::query_as("SELECT plane_id, card FROM plane_identity WHERE tenant = ?")
            .bind(crate::db::DEFAULT_TENANT)
            .fetch_optional(db)
            .await?;
    if configured == FIRST {
        *PINNED.lock().unwrap_or_else(|e| e.into_inner()) = row.as_ref().map(|(id, _)| id.clone());
    }
    if let Some((id, Some(card))) = row {
        match kept_card(&id, configured, &card, jiff::Timestamp::now().as_second()) {
            Ok(kept) => *CARD.lock().unwrap_or_else(|e| e.into_inner()) = Some(kept),
            Err(e) => tracing::info!("the control plane's kept card isn't used: {e}; its signer gives a new one"),
        }
    }
    Ok(())
}

/// A card kept in the database, checked again as it's loaded: signed by the plane's key, current, for the plane's ID.
fn kept_card(
    id: &str,
    configured: &str,
    card: &str,
    now: i64,
) -> Result<(fleetlayer_plane::Signed, fleetlayer_plane::Card), String> {
    let signed: fleetlayer_plane::Signed = serde_json::from_str(card).map_err(|e| e.to_string())?;
    let checked = fleetlayer_plane::check_card(&signed, now)?;
    if checked.id != id || (configured != FIRST && checked.id != configured) {
        return Err(format!("it's for control plane {}", checked.id));
    }
    Ok((signed, checked))
}

/// The node the plane signer runs on (`plane_signer` in control.yaml), when there is one.
pub fn signer_node() -> Option<String> {
    signer().map(|(node, _, _)| node.clone())
}

/// Ask the signer for a card, check it and keep it: only a card for the plane ID `control.yaml` names, whose history
/// extends the one last accepted (kept in the database, so a restart doesn't forget it).
pub async fn refresh(app: &App) -> Result<(), String> {
    let Some((node, plugin, id)) = signer() else { return Ok(()) };
    let peer = app
        .links
        .peer(crate::db::DEFAULT_TENANT, node)
        .await
        .ok_or_else(|| format!("the control plane signer's node {node} isn't linked"))?;
    let v: Value = peer
        .request_within(l::method::PLANE_CARD, &l::PlaneCard { plugin: plugin.clone() }, Duration::from_secs(15))
        .await
        .map_err(|e| format!("the control plane signer on {node}: {}", e.message))?;
    let pinned = take(&app.db, id, &v["card"], jiff::Timestamp::now().as_second()).await?;
    if let Some(plane) = pinned {
        tracing::info!(
            plane,
            node,
            "pinned the control plane's ID from its signer's first card (plane_signer.id: first)"
        );
        let entry = crate::audit::Entry {
            decision: "approved".into(),
            subject: format!("plugin:{plugin}@{node}"),
            verb: "plane.pin".into(),
            target: format!("plane:{plane}"),
            reason: "the control plane's ID, from its signer's first card (plane_signer.id: first)".into(),
        };
        if let Err(e) = app.audit.record(&app.db, crate::db::DEFAULT_TENANT, entry).await {
            tracing::error!("the control plane pin's audit entry couldn't be written: {e}");
        }
        *PINNED.lock().unwrap_or_else(|e| e.into_inner()) = Some(plane);
    }
    Ok(())
}

/// Check a signed card against the plane's ID and the history last accepted, keep it, and record its history. With
/// `id` [`FIRST`], the first card's ID is pinned: the answer names it the time that happens.
pub async fn take(db: &crate::db::Db, id: &str, card: &Value, now: i64) -> Result<Option<String>, String> {
    use sqlx::Row;
    let signed: fleetlayer_plane::Signed =
        serde_json::from_value(card.clone()).map_err(|e| format!("the signer's answer isn't a card: {e}"))?;
    let checked = fleetlayer_plane::check_card(&signed, now)?;
    if id != FIRST && checked.id != id {
        return Err(format!("the signer gave a card for control plane {}, and control.yaml names {id}", checked.id));
    }
    let tenant = crate::db::DEFAULT_TENANT;
    let stored = sqlx::query("SELECT plane_id, history FROM plane_identity WHERE tenant = ?")
        .bind(tenant)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?;
    let pinned = (id == FIRST && stored.is_none()).then(|| checked.id.clone());
    if let Some(row) = stored {
        let (old_id, history): (String, String) = (row.get(0), row.get(1));
        if old_id != checked.id {
            return Err(format!("this control plane was {old_id}, and the signer's card is for {}", checked.id));
        }
        // A damaged record refuses the card rather than starting over: the pin is the point.
        let old: Vec<fleetlayer_plane::Signed> = serde_json::from_str(&history).map_err(|e| {
            format!("the control plane's recorded history can't be read ({e}): fix the plane_identity row")
        })?;
        if !fleetlayer_plane::extends(&old, &checked.history) {
            return Err(
                "the signer's card has a history that doesn't extend the one accepted before: rolled back".into()
            );
        }
    }
    sqlx::query(
        "INSERT INTO plane_identity (tenant, plane_id, history, updated_at, card) VALUES (?, ?, ?, ?, ?)
         ON CONFLICT (tenant) DO UPDATE SET history = excluded.history, updated_at = excluded.updated_at,
         card = excluded.card",
    )
    .bind(tenant)
    .bind(&checked.id)
    .bind(serde_json::to_string(&checked.history).map_err(|e| e.to_string())?)
    .bind(crate::db::now_ms())
    .bind(serde_json::to_string(&signed).map_err(|e| e.to_string())?)
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;
    *CARD.lock().unwrap_or_else(|e| e.into_inner()) = Some((signed, checked));
    Ok(pinned)
}

/// The plane's own card, if it has a current one.
pub fn own_card(now: i64) -> Option<(fleetlayer_plane::Signed, fleetlayer_plane::Card)> {
    CARD.lock().unwrap_or_else(|e| e.into_inner()).clone().filter(|(_, c)| c.expires > now)
}

/// What joining and linking need from the plane's key, which only its signer holds: the plane's current card and
/// proofs. The live one asks the signer through its node; tests stand in for it.
#[async_trait::async_trait]
pub trait PlaneKeys: Send + Sync {
    fn card(&self, now: i64) -> Result<(fleetlayer_plane::Signed, fleetlayer_plane::Card), String>;
    /// One step of a join, run by the signer (which makes its own nonces): its answer.
    async fn join(&self, step: fleetlayer_plane::join::Step) -> Result<Value, String>;
    /// The signer's own list of joined planes: `(plane, state, transcript)`, state `pending`, `confirmed`, `guest`,
    /// `joined` or `ended`.
    async fn signer_peers(&self) -> Result<Vec<(String, String, String)>, String>;
    /// A link proof for `peer` over `transcript`, as `role`: the signer gives one only for a plane confirmed on it, and
    /// only so many an hour.
    async fn link_proof(
        &self,
        peer: &str,
        role: fleetlayer_plane::link::Role,
        transcript: &[u8; 32],
    ) -> Result<fleetlayer_plane::Signed, String>;
    /// One step of a guest join (`fleetlayer_plane::guest`), run by the signer: its answer.
    async fn guest(&self, step: fleetlayer_plane::guest::Step) -> Result<Value, String> {
        let _ = step;
        Err("this control plane's signer takes no guest joins".into())
    }
    /// Ask the signer to forget a guest, or a plane joined as one (never a confirmed plane): with `keep_out`, its
    /// tombstone keeps the plane out a day; without, an entry made in the last five minutes just goes (our own failure).
    async fn forget_guest(&self, peer: &str, keep_out: bool) -> Result<(), String> {
        let _ = (peer, keep_out);
        Err("this control plane's signer takes no guest joins".into())
    }
    /// Ask the signer to demote a collaborator to a guest (narrowing: the control plane may; it never promotes).
    async fn demote_collaborator(&self, peer: &str) -> Result<(), String> {
        let _ = peer;
        Err("this control plane's signer takes no guest joins".into())
    }
    /// A challenge for promoting the guest `peer` from the person's device (sc-9359): `{challenge, target, text,
    /// expires}`. Refused when the signer has no device keys set up, or won't promote that guest now.
    async fn promote_challenge(&self, peer: &str) -> Result<Value, String> {
        let _ = peer;
        Err("this control plane's signer takes no guest joins".into())
    }
    /// Hand the signer an approved promotion: it checks the device's signature itself, then promotes.
    async fn promote_approved(&self, peer: &str, challenge: &str, approval: Value) -> Result<Value, String> {
        let _ = (peer, challenge, approval);
        Err("this control plane's signer takes no guest joins".into())
    }
    /// The doors open on the signer (`fleetlayer-plane-signer door open`): it answers guest joins only through these.
    async fn open_doors(&self) -> Result<Vec<String>, String> {
        Err("this control plane's signer takes no guest joins".into())
    }
    /// Close a door on the signer. The control plane may close one there, never open one.
    async fn close_door(&self, door: &str) -> Result<(), String> {
        let _ = door;
        Err("this control plane's signer takes no guest joins".into())
    }
}

/// The plane's keys through its signer.
pub struct Signer(pub Arc<App>);

impl Signer {
    /// A join step, coded or guest (the signer tells them apart by the step's tag).
    async fn join_step(&self, step: Value) -> Result<Value, String> {
        let (node, plugin, _) = signer().ok_or("this control plane has no control plane signer set up")?;
        let link = self
            .0
            .links
            .peer(crate::db::DEFAULT_TENANT, node)
            .await
            .ok_or_else(|| format!("the control plane signer's node {node} isn't linked"))?;
        let req = l::PlaneJoin { plugin: plugin.clone(), step };
        link.request_within(l::method::PLANE_JOIN, &req, Duration::from_secs(15))
            .await
            .map_err(|e| format!("the control plane signer on {node}: {}", e.message))
    }
}

#[async_trait::async_trait]
impl PlaneKeys for Signer {
    fn card(&self, now: i64) -> Result<(fleetlayer_plane::Signed, fleetlayer_plane::Card), String> {
        if signer().is_none() {
            return Err("this control plane has no control plane signer set up (plane_signer in control.yaml, \
                    docs/plane-identity.md)"
                .into());
        }
        own_card(now).ok_or_else(|| "this control plane has no current card: its signer hasn't answered".to_string())
    }

    async fn join(&self, step: fleetlayer_plane::join::Step) -> Result<Value, String> {
        self.join_step(serde_json::to_value(step).map_err(|e| e.to_string())?).await
    }

    async fn guest(&self, step: fleetlayer_plane::guest::Step) -> Result<Value, String> {
        self.join_step(serde_json::to_value(step).map_err(|e| e.to_string())?).await
    }

    async fn demote_collaborator(&self, peer: &str) -> Result<(), String> {
        self.join_step(serde_json::json!({"step": "collaborator_demote", "peer": peer})).await.map(|_| ())
    }

    async fn promote_challenge(&self, peer: &str) -> Result<Value, String> {
        self.join_step(serde_json::json!({"step": "promote_challenge", "peer": peer})).await
    }

    async fn promote_approved(&self, peer: &str, challenge: &str, approval: Value) -> Result<Value, String> {
        self.join_step(serde_json::json!({"step": "promote_approved", "peer": peer, "challenge": challenge,
            "approval": approval}))
            .await
    }

    async fn forget_guest(&self, peer: &str, keep_out: bool) -> Result<(), String> {
        self.join_step(serde_json::json!({"step": "guest_forget", "peer": peer, "keep_out": keep_out}))
            .await
            .map(|_| ())
    }

    async fn open_doors(&self) -> Result<Vec<String>, String> {
        let v = self.join_step(serde_json::json!({"step": "doors"})).await?;
        Ok(v["doors"].as_array().into_iter().flatten().filter_map(|d| d.as_str().map(str::to_string)).collect())
    }

    async fn close_door(&self, door: &str) -> Result<(), String> {
        self.join_step(serde_json::json!({"step": "door_close", "door": door})).await.map(|_| ())
    }

    async fn link_proof(
        &self,
        peer: &str,
        role: fleetlayer_plane::link::Role,
        transcript: &[u8; 32],
    ) -> Result<fleetlayer_plane::Signed, String> {
        let (node, plugin, _) = signer().ok_or("this control plane has no control plane signer set up")?;
        let link = self
            .0
            .links
            .peer(crate::db::DEFAULT_TENANT, node)
            .await
            .ok_or_else(|| format!("the control plane signer's node {node} isn't linked"))?;
        let req = l::PlaneLinkProof {
            plugin: plugin.clone(),
            peer: peer.to_string(),
            role: role.as_str().to_string(),
            transcript: base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, transcript),
        };
        let v: Value = link
            .request_within(l::method::PLANE_LINK_PROOF, &req, Duration::from_secs(15))
            .await
            .map_err(|e| format!("the control plane signer on {node}: {}", e.message))?;
        serde_json::from_value(v["proof"].clone()).map_err(|e| format!("the control plane signer's link proof: {e}"))
    }

    async fn signer_peers(&self) -> Result<Vec<(String, String, String)>, String> {
        let (node, plugin, _) = signer().ok_or("this control plane has no control plane signer set up")?;
        let link = self
            .0
            .links
            .peer(crate::db::DEFAULT_TENANT, node)
            .await
            .ok_or_else(|| format!("the control plane signer's node {node} isn't linked"))?;
        let v: Value = link
            .request_within(l::method::PLANE_PEERS, &l::PlaneCard { plugin: plugin.clone() }, Duration::from_secs(15))
            .await
            .map_err(|e| format!("the control plane signer on {node}: {}", e.message))?;
        Ok(v["peers"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|p| {
                        Some((
                            p["peer"].as_str()?.to_string(),
                            p["state"].as_str()?.to_string(),
                            p["transcript"].as_str()?.to_string(),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default())
    }
}

/// Whether this plane has a signer set up.
pub fn has_signer() -> bool {
    signer().is_some()
}

/// The plane signer's node and plugin, when this plane has one.
pub fn signer_plugin() -> Option<(String, String)> {
    signer().map(|(node, plugin, _)| (node.clone(), plugin.clone()))
}

/// Woken when the plane signer's node links, so a fresh card follows at once instead of at the next retry.
static SIGNER_LINKED: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// The plane signer's node `name` (in `tenant`) just linked: refresh the card now. Every restart races the signer's
/// node relinking, and waiting for the next retry left `/healthz` failing for minutes.
pub fn linked(tenant: &str, name: &str) {
    if tenant == crate::db::DEFAULT_TENANT && signer().is_some_and(|(node, _, _)| node == name) {
        SIGNER_LINKED.notify_one();
        crate::push::SIGNER_LINKED.notify_one();
    }
}

/// How long until the next try after a failure: seconds while there's no current card (the signer's node relinking
/// after a restart), five minutes once there is one.
fn retry_after(have_card: bool) -> Duration {
    if have_card { Duration::from_secs(300) } else { Duration::from_secs(10) }
}

/// Every hour, a fresh card; a failure is kept for `/healthz` and tried again soon (`retry_after`), and at once when
/// the signer's node links.
pub async fn run(app: Arc<App>) {
    if signer().is_none() {
        return;
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    loop {
        let r = refresh(&app).await;
        let wait = match &r {
            Ok(()) => REFRESH,
            Err(e) => {
                tracing::warn!("refreshing the control plane's card: {e}");
                retry_after(own_card(jiff::Timestamp::now().as_second()).is_some())
            }
        };
        *LAST_ERROR.lock().unwrap_or_else(|e| e.into_inner()) = r.err();
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            _ = SIGNER_LINKED.notified() => {}
        }
    }
}

/// What `/healthz` says about the card: nothing without a signer, a warning when it expires within 12 hours, a
/// failure when there's none or it has expired. With `id: first` and no ID pinned yet, nothing either: the plane is
/// waiting to be set up (its signer makes keys only once its owner's first device sends the key their recovery key is
/// sealed to), which isn't a fault, and a cell's health checks mustn't count it as one.
pub fn problem(now: i64) -> Option<String> {
    signer()?;
    own_id()?;
    let last = LAST_ERROR.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let why = last.map(|e| format!(" (last try: {e})")).unwrap_or_default();
    match CARD.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        None => Some(format!("the control plane has no card yet from its signer{why}")),
        Some((_, c)) if c.expires <= now => Some(format!("the control plane's card expired{why}")),
        Some((_, c)) if c.expires - now <= WARN_BEFORE_SECS => {
            Some(format!("the control plane's card expires in {} hours{why}", (c.expires - now) / 3600))
        }
        _ => None,
    }
}

/// A plane whose signer waits for its owner (`id: first`, nothing pinned yet): no card until the owner's app sets it up
/// (`POST /v1/plane/init`).
pub fn waiting_for_owner() -> bool {
    signer().is_some_and(|(_, _, id)| id == FIRST) && own_id().is_none()
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InitAsk {
    setup_code: String,
    recovery_public: String,
}

/// `POST /v1/plane/init` `{setup_code, recovery_public}` → `{plane_id}`: the owner's app, on a plane whose signer waits
/// for it (a hosted cell, `plane_signer.id: first`), has the signer make the plane's keys around the recovery key's
/// public half, which the app derived from the root's recovery kit: the private half stays with the owner. Takes the
/// same setup code as the root's version 1, without using it up (the app makes the root with it next). Asking again
/// with the same key answers the same plane; another key gets 409.
pub async fn post_init(
    axum::extract::State(app): axum::extract::State<Arc<App>>,
    body: axum::body::Bytes,
) -> axum::response::Response {
    match init(&app, &body).await {
        Ok(plane) => Json(serde_json::json!({ "plane_id": plane })).into_response(),
        Err((status, error)) => (status, Json(serde_json::json!({ "error": error }))).into_response(),
    }
}

async fn init(app: &App, body: &[u8]) -> Result<String, (StatusCode, String)> {
    let Some((node, plugin, id)) = signer() else {
        return Err((
            StatusCode::NOT_FOUND,
            "this control plane has no control plane signer (plane_signer in control.yaml)".into(),
        ));
    };
    if id != FIRST {
        return Err((
            StatusCode::CONFLICT,
            "this control plane's signer was set up by hand: its keys aren't made from here (docs/plane-identity.md)"
                .into(),
        ));
    }
    if body.len() > 4096 {
        return Err((StatusCode::PAYLOAD_TOO_LARGE, "too long".into()));
    }
    let ask: InitAsk = serde_json::from_slice(body)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("expected {{setup_code, recovery_public}}: {e}")))?;
    fleetlayer_plane::public_from_b64(&ask.recovery_public)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("recovery_public: {e}")))?;
    let at = jiff::Timestamp::now().as_second();
    if !crate::plane_root::setup_code_ok(&app.db, &ask.setup_code, at).await? {
        return Err((StatusCode::UNAUTHORIZED, "that setup code is wrong, used or expired".into()));
    }
    let peer = app.links.peer(crate::db::DEFAULT_TENANT, node).await.ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            format!("the control plane signer's node {node} isn't linked yet: try again shortly"),
        )
    })?;
    // The code is bound before the signer is asked, so keys made by a request whose answer is lost (the app's
    // connection dropped) are never left without it: only this code makes the root. Another code moves the binding
    // only after the signer accepts its request, which takes the owner's recovery key.
    let code_hash = crate::db::hash(&ask.setup_code);
    let internal = |e: sqlx::Error| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    sqlx::query(
        "INSERT INTO plane_init (tenant, code_hash, updated_at) VALUES (?, ?, ?) ON CONFLICT(tenant) DO NOTHING",
    )
    .bind(crate::db::DEFAULT_TENANT)
    .bind(&code_hash)
    .bind(at)
    .execute(&app.db)
    .await
    .map_err(internal)?;
    let v: Value = peer
        .request_within(
            l::method::PLANE_INIT,
            &l::PlaneInit { plugin: plugin.clone(), recovery_public: ask.recovery_public.clone() },
            Duration::from_secs(15),
        )
        .await
        // The signer's own refusal (another recovery key made the plane) is 409; anything else (it didn't answer in time,
        // its link closed) is 503, so the app says to try again rather than that someone else set the plane up.
        .map_err(|e| {
            let status = if e.code == fleetlayer_protocol::rpc::code::REFUSED {
                StatusCode::CONFLICT
            } else {
                StatusCode::SERVICE_UNAVAILABLE
            };
            (status, format!("the control plane signer: {}", e.message))
        })?;
    let plane = v["plane"].as_str().unwrap_or_default().to_string();
    // Its first card pins the ID now, so the root can be made at once (asked again, it's pinned already: no card is
    // asked for, so retries can't use up the signer's hourly cards).
    if own_id().as_deref() != Some(plane.as_str()) {
        refresh(app)
            .await
            .map_err(|e| (StatusCode::SERVICE_UNAVAILABLE, format!("the control plane's first card: {e}")))?;
    }
    if own_id().as_deref() != Some(plane.as_str()) {
        return Err((
            StatusCode::CONFLICT,
            format!("the signer made control plane {plane}, but this control plane is pinned to another"),
        ));
    }
    // The signer took this recovery key, so this is the owner (or the plane's first init): only this code makes the root
    // now, also when another code was bound before (a replaced one).
    sqlx::query("UPDATE plane_init SET code_hash = ?, updated_at = ? WHERE tenant = ? AND code_hash <> ?")
        .bind(&code_hash)
        .bind(at)
        .bind(crate::db::DEFAULT_TENANT)
        .bind(&code_hash)
        .execute(&app.db)
        .await
        .map_err(internal)?;
    let entry = crate::audit::Entry {
        decision: "approved".into(),
        subject: "setup-code".into(),
        verb: "plane.init".into(),
        target: format!("plane:{plane}"),
        reason: "the control plane's keys, made around its owner's recovery key".into(),
    };
    if let Err(e) = app.audit.record(&app.db, crate::db::DEFAULT_TENANT, entry).await {
        tracing::error!("the control plane init's audit entry couldn't be written: {e}");
    }
    tracing::info!(plane, "the control plane's keys were made around its owner's recovery key");
    Ok(plane)
}

/// `GET /.well-known/fleetlayer-plane`: the public card (`{card}`), or 404 saying why there's none.
pub async fn well_known() -> axum::response::Response {
    let now = jiff::Timestamp::now().as_second();
    let kept = CARD.lock().unwrap_or_else(|e| e.into_inner()).clone();
    match kept {
        Some((signed, card)) if card.expires > now => {
            ([(axum::http::header::CACHE_CONTROL, "public, max-age=300")], Json(serde_json::json!({"card": signed})))
                .into_response()
        }
        _ if waiting_for_owner() => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "state": "waiting",
                "message": "this control plane has no keys yet: its owner's first sign-in from the phone or Mac app makes them"
            })),
        )
            .into_response(),
        _ if signer().is_none() => {
            (StatusCode::NOT_FOUND, "this control plane has no control plane signer set up (plane_signer in \
                control.yaml)\n")
                .into_response()
        }
        _ => (StatusCode::NOT_FOUND, "this control plane's card isn't available now: its signer hasn't answered\n")
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without a card the retry is seconds away, so a restart's race with the signer's node relinking clears quickly;
    /// with one, five minutes.
    #[test]
    fn a_missing_card_is_retried_within_seconds() {
        assert!(retry_after(false) <= Duration::from_secs(10));
        assert_eq!(retry_after(true), Duration::from_secs(300));
    }
    use fleetlayer_plane as plane;

    fn card(g: &plane::Key, r: &plane::Key, history: Vec<plane::Signed>, signer: &plane::Key, now: i64) -> Value {
        let rh = plane::recovery_hash_b64(&r.public());
        let rh_raw = base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, &rh).unwrap();
        let keys = plane::replay(&g.public(), &rh_raw, &history, now).unwrap();
        let c = plane::Card {
            v: 1,
            id: plane::plane_id(&g.public(), &r.public()),
            genesis: plane::public_b64(&g.public()),
            recovery_hash: rh,
            recovery: None,
            history,
            keys,
            issued: now,
            expires: now + plane::CARD_LIFE_SECS,
        };
        serde_json::to_value(signer.sign(plane::DOMAIN_CARD, &serde_json::to_value(c).unwrap())).unwrap()
    }

    /// The card taken is kept in the database, and a restart uses it while it's current and for the plane's ID.
    #[tokio::test]
    async fn the_card_taken_is_kept_for_a_restart() {
        let db = crate::db::open_memory().await.unwrap();
        let (g, r) = (plane::Key::generate().unwrap(), plane::Key::generate().unwrap());
        let id = plane::plane_id(&g.public(), &r.public());
        let now = 1_800_000_000;
        take(&db, &id, &card(&g, &r, vec![], &g, now), now).await.unwrap();
        let kept: String = sqlx::query_scalar("SELECT card FROM plane_identity").fetch_one(&db).await.unwrap();
        assert_eq!(kept_card(&id, FIRST, &kept, now + 60).unwrap().1.id, id);
        assert_eq!(kept_card(&id, &id, &kept, now + 60).unwrap().1.id, id);
        assert!(kept_card(&id, "fp_another", &kept, now).is_err(), "control.yaml names another control plane");
        assert!(kept_card("fp_another", FIRST, &kept, now).is_err(), "pinned to another control plane");
        assert!(kept_card(&id, FIRST, &kept, now + plane::CARD_LIFE_SECS).is_err(), "expired");
        assert!(kept_card(&id, FIRST, "not json", now).is_err());
    }

    /// The plane's ID is pinned, and a card whose history doesn't extend the one accepted before (a rollback) is
    /// refused, even after a restart (the history is in the database).
    #[tokio::test]
    async fn the_plane_id_is_pinned_and_a_rolled_back_card_is_refused() {
        let db = crate::db::open_memory().await.unwrap();
        let (g, r) = (plane::Key::generate().unwrap(), plane::Key::generate().unwrap());
        let id = plane::plane_id(&g.public(), &r.public());
        let now = 1_800_000_000;
        take(&db, &id, &card(&g, &r, vec![], &g, now), now).await.unwrap();
        let other = (plane::Key::generate().unwrap(), plane::Key::generate().unwrap());
        let theirs = card(&other.0, &other.1, vec![], &other.0, now);
        assert!(take(&db, &id, &theirs, now).await.unwrap_err().contains("control.yaml names"));
        let k2 = plane::Key::generate().unwrap();
        let rot = plane::rotation(&id, &g, &k2.public(), 1, now - 100, false);
        take(&db, &id, &card(&g, &r, vec![rot], &k2, now), now).await.unwrap();
        // The old card (no rotation) is a rollback now, even though it's still valid on its own.
        let old = card(&g, &r, vec![], &g, now);
        assert!(take(&db, &id, &old, now).await.unwrap_err().contains("rolled back"));
        let mut forged = card(&g, &r, vec![], &g, now);
        forged["payload"]["expires"] = serde_json::json!(now + 2 * plane::CARD_LIFE_SECS);
        assert!(take(&db, &id, &forged, now).await.unwrap_err().contains("times are wrong"));
        // A damaged record refuses the card rather than failing open.
        sqlx::query("UPDATE plane_identity SET history = 'not json'").execute(&db).await.unwrap();
        let fresh = card(&g, &r, vec![plane::rotation(&id, &g, &k2.public(), 1, now - 100, false)], &k2, now);
        assert!(take(&db, &id, &fresh, now).await.unwrap_err().contains("can't be read"));
    }

    /// `id: first` pins the first card's ID, says so once, and then refuses another plane's card and a rollback exactly
    /// as a configured ID does.
    #[tokio::test]
    async fn the_first_card_pins_the_id() {
        let db = crate::db::open_memory().await.unwrap();
        let (g, r) = (plane::Key::generate().unwrap(), plane::Key::generate().unwrap());
        let id = plane::plane_id(&g.public(), &r.public());
        let now = 1_800_000_000;
        assert_eq!(take(&db, FIRST, &card(&g, &r, vec![], &g, now), now).await.unwrap(), Some(id.clone()));
        assert_eq!(take(&db, FIRST, &card(&g, &r, vec![], &g, now), now).await.unwrap(), None);
        let other = (plane::Key::generate().unwrap(), plane::Key::generate().unwrap());
        let theirs = card(&other.0, &other.1, vec![], &other.0, now);
        assert!(take(&db, FIRST, &theirs, now).await.unwrap_err().contains(&format!("this control plane was {id}")));
        let k2 = plane::Key::generate().unwrap();
        let rot = plane::rotation(&id, &g, &k2.public(), 1, now - 100, false);
        take(&db, FIRST, &card(&g, &r, vec![rot], &k2, now), now).await.unwrap();
        assert!(take(&db, FIRST, &card(&g, &r, vec![], &g, now), now).await.unwrap_err().contains("rolled back"));
    }
}
