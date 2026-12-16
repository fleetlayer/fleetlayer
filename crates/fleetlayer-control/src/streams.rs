//! Streams to tools shared by nodes: the control plane joins two WebSockets, one from the caller's node (`use`) and
//! one from the node that runs the tool (`serve`), and copies frames between them. It reads nothing in them. Each
//! stream is opened once, by the two nodes it was made for, within 30 seconds, and logged in `tool_connections`.
//!
//! A browser view (sc-9817) is a stream whose caller side is a person's device, not a node: the device that asked for
//! it connects with its own token, the node serving the session's browser with its node token. Its frames are at most
//! [`l::BROWSER_VIEW_FRAME_MAX`], and it ends when the session's own browser stream does, when the device is signed
//! out, and after [`l::BROWSER_VIEW_FOR_MS`] at the latest. One tab has one view at a time.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use futures::{SinkExt, StreamExt};
use tokio::sync::{Mutex, oneshot};

use fleetlayer_protocol::link as l;

use crate::App;
use crate::db::{self, now_ms};

const PAIR_WITHIN: Duration = Duration::from_secs(30);

struct Pending {
    tenant: String,
    use_node: String,
    serve_node: String,
    /// When it's closed whatever happens (milliseconds since the epoch): a sensitive tool's approval for a while ends
    /// its connections when it does (sc-9039).
    until: Option<i64>,
    /// The tool it reaches (for [`Streams::end_tool`]).
    tool: String,
    /// The decisions it was opened under, each decided again while it runs ([`recheck`], sc-9907).
    grants: Vec<Grant>,
    /// What it's for: who's calling, and for a browser view the device and the stream it shows.
    who: Who,
    /// The first side to arrive waits here for the other's socket.
    waiting: Option<(Side, oneshot::Sender<WebSocket>)>,
}

/// Who a stream is for: its caller (`<tab>@<node>`, or `person:<handle>` for a browser view), and for a view the
/// device that connects in place of a node and the session's browser stream it shows.
#[derive(Debug, Clone, Default)]
struct Who {
    caller: String,
    view: Option<View>,
    /// The calling session's ID, as its node vouched for it when the stream opened.
    session: Option<String>,
}

#[derive(Debug, Clone)]
struct View {
    device: String,
    /// The session's browser stream whose tab it shows.
    of: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Use,
    Serve,
}

/// Who was allowed to do what to what for a stream to open: `(who, verb, target)`.
pub type Grant = (String, String, String);

/// Why a stream was ended from outside, once it is: what its copy reports.
pub type Stop = Option<&'static str>;

/// Why a stream ends when its tool becomes sensitive.
pub const TOOL_SENSITIVE: &str = "its tool became sensitive";
/// Why a stream ends when the policy no longer allows it.
pub const REVOKED: &str = "access control no longer allows it";

/// A stream being copied: (tenant, the tool's node, tool), the decisions it was opened under, who it's for, and what
/// ends it at once.
struct Active {
    key: (String, String, String),
    grants: Vec<Grant>,
    who: Who,
    stop: tokio::sync::watch::Sender<Stop>,
}

/// A browser view to make: who, on which device, of which session's browser stream, under which decisions, until
/// when (milliseconds), and within which limits.
pub struct NewView<'a> {
    pub person: &'a str,
    pub device: &'a str,
    pub of: &'a str,
    pub grants: Vec<Grant>,
    pub until: i64,
    pub limits: ViewLimits,
}

/// Whether `person` may have a view of browser stream `of` now: it's still being copied, nobody watches it, and
/// they and `tenant` are within `limits`.
fn view_allowed(
    pending: &HashMap<String, Pending>,
    active: &HashMap<String, Active>,
    tenant: &str,
    person: &str,
    of: &str,
    limits: ViewLimits,
) -> Result<(), &'static str> {
    if !active.get(of).is_some_and(|a| a.who.view.is_none()) {
        return Err("the session's browser connection closed just now: try again");
    }
    let views: Vec<(&str, &str)> = pending
        .values()
        .filter(|p| p.tenant == tenant)
        .filter_map(|p| Some((p.who.caller.as_str(), p.who.view.as_ref()?.of.as_str())))
        .chain(
            active
                .values()
                .filter(|a| a.key.0 == tenant)
                .filter_map(|a| Some((a.who.caller.as_str(), a.who.view.as_ref()?.of.as_str()))),
        )
        .collect();
    if views.iter().any(|(_, o)| *o == of) {
        return Err("someone is already using that browser tab");
    }
    if views.iter().filter(|(who, _)| *who == person).count() >= limits.a_person || views.len() >= limits.a_tenant {
        return Err("too many browser tabs are being watched now: end one first");
    }
    Ok(())
}

/// How many browser views one person and one tenant may have at once.
#[derive(Debug, Clone, Copy)]
pub struct ViewLimits {
    pub a_person: usize,
    pub a_tenant: usize,
}

/// Why a browser view ends when the session's browser stream does.
pub const BROWSER_CLOSED: &str = "the session's browser connection closed";
/// Why a browser view ends when its device is signed out.
pub const DEVICE_GONE: &str = "the device was signed out";

#[derive(Default)]
pub struct Streams {
    pending: Mutex<HashMap<String, Pending>>,
    /// Streams being copied, by ID: (tenant, the tool's node, tool), and what ends one at once.
    active: Mutex<HashMap<String, Active>>,
}

impl Streams {
    /// Make a stream for `use_node` to reach a tool on `serve_node`, and log it.
    pub async fn create(
        &self,
        db: &db::Db,
        tenant: &str,
        tool: &str,
        use_node: &str,
        serve_node: &str,
        caller: &str,
    ) -> anyhow::Result<String> {
        let who = Who { caller: caller.into(), ..Who::default() };
        self.make(db, tenant, tool, use_node, serve_node, who).await
    }

    /// Make a browser view (sc-9817): `device` (of `person`, `person:<handle>`) sees the tab of the session's browser
    /// stream `of`, served by `serve_node`, and log it. Refused, with why, unless `of` is still being copied, nobody
    /// has a view of it, and `person` and `tenant` are within [`ViewLimits`]: all decided under the same locks as the
    /// view is added, so two at once can't both pass.
    pub async fn create_view(
        &self,
        db: &db::Db,
        tenant: &str,
        tool: &str,
        serve_node: &str,
        v: NewView<'_>,
    ) -> anyhow::Result<Result<String, &'static str>> {
        let (person, device) = (v.person, v.device);
        let id = db::new_secret();
        {
            let mut pending = self.pending.lock().await;
            let active = self.active.lock().await;
            if let Err(why) = view_allowed(&pending, &active, tenant, person, v.of, v.limits) {
                return Ok(Err(why));
            }
            let who = Who {
                caller: person.into(),
                view: Some(View { device: device.into(), of: v.of.into() }),
                session: None,
            };
            pending.insert(
                id.clone(),
                Pending {
                    tenant: tenant.into(),
                    use_node: String::new(),
                    serve_node: serve_node.into(),
                    until: Some(v.until),
                    tool: tool.into(),
                    grants: v.grants,
                    who,
                    waiting: None,
                },
            );
        }
        let logged = sqlx::query(
            "INSERT INTO tool_connections (tenant, stream_id, tool, server_node, caller, opened_at) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(tenant)
        .bind(&id)
        .bind(tool)
        .bind(serve_node)
        .bind(format!("{person} (browser view)"))
        .bind(now_ms())
        .execute(db)
        .await;
        if let Err(e) = logged {
            self.forget(&id).await;
            return Err(e.into());
        }
        Ok(Ok(id))
    }

    async fn make(
        &self,
        db: &db::Db,
        tenant: &str,
        tool: &str,
        use_node: &str,
        serve_node: &str,
        who: Who,
    ) -> anyhow::Result<String> {
        let id = db::new_secret();
        let caller = who.caller.clone();
        sqlx::query(
            "INSERT INTO tool_connections (tenant, stream_id, tool, server_node, caller, opened_at) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(tenant)
        .bind(&id)
        .bind(tool)
        .bind(serve_node)
        .bind(&caller)
        .bind(now_ms())
        .execute(db)
        .await?;
        self.pending.lock().await.insert(
            id.clone(),
            Pending {
                tenant: tenant.into(),
                use_node: use_node.into(),
                serve_node: serve_node.into(),
                until: None,
                tool: tool.into(),
                grants: vec![],
                who,
                waiting: None,
            },
        );
        Ok(id)
    }

    /// Close stream `id` at `at` (milliseconds since the epoch), however busy it is: set before either node connects.
    pub async fn end_at(&self, id: &str, at: i64) {
        if let Some(p) = self.pending.lock().await.get_mut(id) {
            p.until = Some(at);
        }
    }

    /// Record the decision stream `id` is opened under, so it closes once the policy no longer allows it (sc-9907):
    /// set before either node connects.
    pub async fn granted(&self, id: &str, who: &str, verb: &str, target: &str) {
        if let Some(p) = self.pending.lock().await.get_mut(id) {
            p.grants.push((who.into(), verb.into(), target.into()));
        }
    }

    /// End every stream to `tool` on `node` now (it became sensitive, sc-9039): their callers open new ones, which are
    /// decided afresh. How many it ended.
    pub async fn end_tool(&self, tenant: &str, node: &str, tool: &str) -> usize {
        let key = (tenant.to_string(), node.to_string(), tool.to_string());
        let active = self.active.lock().await;
        active
            .values()
            .filter(|a| a.key == key)
            .map(|a| a.stop.send(Some(TOOL_SENSITIVE)))
            .filter(Result::is_ok)
            .count()
    }

    /// The decisions the streams being copied were opened under: (ID, tenant, grant, whether it's a browser view),
    /// one for each.
    async fn granted_streams(&self) -> Vec<(String, String, Grant, bool)> {
        let active = self.active.lock().await;
        active
            .iter()
            .flat_map(|(id, a)| a.grants.iter().map(|g| (id.clone(), a.key.0.clone(), g.clone(), a.who.view.is_some())))
            .collect()
    }

    /// Stream `id`'s caller is the session with ID `session`, as its node vouches.
    pub async fn vouched(&self, id: &str, session: &str) {
        if let Some(a) = self.active.lock().await.get_mut(id) {
            a.who.session = Some(session.into());
        }
        if let Some(p) = self.pending.lock().await.get_mut(id) {
            p.who.session = Some(session.into());
        }
    }

    /// The streams being copied whose caller is one of `sessions` (IDs) on `node`, as its node vouched when each
    /// opened, browser views left out: (stream ID, tool, the tool's node). Never by a tab name (sc-10111).
    pub async fn of_sessions(&self, tenant: &str, node: &str, sessions: &[String]) -> Vec<(String, String, String)> {
        let active = self.active.lock().await;
        let on = format!("@{node}");
        let mut out: Vec<_> = active
            .iter()
            .filter(|(_, a)| {
                a.key.0 == tenant
                    && a.who.view.is_none()
                    && a.who.caller.ends_with(&on)
                    && a.who.session.as_ref().is_some_and(|s| sessions.contains(s))
            })
            .map(|(id, a)| (id.clone(), a.key.2.clone(), a.key.1.clone()))
            .collect();
        out.sort();
        out
    }

    /// The session stream `id` is for, as its node vouched.
    pub async fn session_of(&self, id: &str) -> Option<String> {
        if let Some(a) = self.active.lock().await.get(id) {
            return a.who.session.clone();
        }
        self.pending.lock().await.get(id).and_then(|p| p.who.session.clone())
    }

    /// The caller of stream `id` being copied, as it named itself.
    pub async fn caller_of(&self, id: &str) -> Option<String> {
        self.active.lock().await.get(id).map(|a| a.who.caller.clone())
    }

    /// [`view_allowed`] now, before anyone is asked; decided again as the view is made.
    pub async fn may_view(&self, tenant: &str, person: &str, of: &str, limits: ViewLimits) -> Result<(), &'static str> {
        let pending = self.pending.lock().await;
        let active = self.active.lock().await;
        view_allowed(&pending, &active, tenant, person, of, limits)
    }

    /// The browser views waiting or being copied in `tenant`: (who, the stream each shows).
    pub async fn views(&self, tenant: &str) -> Vec<(String, String)> {
        let mut out = vec![];
        for p in self.pending.lock().await.values().filter(|p| p.tenant == tenant) {
            if let Some(v) = &p.who.view {
                out.push((p.who.caller.clone(), v.of.clone()));
            }
        }
        for a in self.active.lock().await.values().filter(|a| a.key.0 == tenant) {
            if let Some(v) = &a.who.view {
                out.push((a.who.caller.clone(), v.of.clone()));
            }
        }
        out
    }

    /// The devices with a browser view being copied.
    async fn view_devices(&self) -> Vec<String> {
        let mut out: Vec<String> =
            self.active.lock().await.values().filter_map(|a| Some(a.who.view.as_ref()?.device.clone())).collect();
        out.sort();
        out.dedup();
        out
    }

    /// End every browser view `device` has open now (it was signed out). How many.
    pub async fn end_device(&self, device: &str) -> usize {
        self.pending.lock().await.retain(|_, p| p.who.view.as_ref().is_none_or(|v| v.device != device));
        let active = self.active.lock().await;
        active
            .values()
            .filter(|a| a.who.view.as_ref().is_some_and(|v| v.device == device))
            .map(|a| a.stop.send(Some(DEVICE_GONE)))
            .filter(Result::is_ok)
            .count()
    }

    /// End the browser views of stream `of` (it closed). How many.
    async fn end_views_of(&self, of: &str) -> usize {
        self.pending.lock().await.retain(|_, p| p.who.view.as_ref().is_none_or(|v| v.of != of));
        let active = self.active.lock().await;
        active
            .values()
            .filter(|a| a.who.view.as_ref().is_some_and(|v| v.of == of))
            .map(|a| a.stop.send(Some(BROWSER_CLOSED)))
            .filter(Result::is_ok)
            .count()
    }

    /// A stream being copied, as `join` records it, without its sockets: what its copy would see.
    #[cfg(test)]
    pub(crate) async fn running(&self, id: &str, tenant: &str, grant: Grant) -> tokio::sync::watch::Receiver<Stop> {
        let (stop, rx) = tokio::sync::watch::channel(None);
        let key = (tenant.to_string(), "laptop".to_string(), "x".to_string());
        self.active.lock().await.insert(id.into(), Active { key, grants: vec![grant], who: Who::default(), stop });
        rx
    }

    /// A session's tool stream being copied, without its sockets: `caller` (`<tab>@<node>`) using `tool` on
    /// `serve_node`. Closing it with the answered sender ends its browser views, as `join` does.
    #[cfg(test)]
    pub(crate) async fn running_tool(&self, id: &str, tenant: &str, caller: &str, tool: &str, serve_node: &str) {
        let (stop, _) = tokio::sync::watch::channel(None);
        let key = (tenant.to_string(), serve_node.to_string(), tool.to_string());
        // Its node vouches for the session `id-<tab>`.
        let session = caller.split('@').next().map(|t| format!("id-{t}"));
        let who = Who { caller: caller.into(), view: None, session };
        self.active.lock().await.insert(id.into(), Active { key, grants: vec![], who, stop });
    }

    /// Stream `id` closed, as `join` ends it: its browser views end with it.
    #[cfg(test)]
    pub(crate) async fn closed(&self, id: &str) -> usize {
        self.active.lock().await.remove(id);
        self.end_views_of(id).await
    }

    /// End stream `id` now, for `why`. Whether it was running.
    async fn end(&self, id: &str, why: &'static str) -> bool {
        self.active.lock().await.get(id).is_some_and(|a| a.stop.send(Some(why)).is_ok())
    }

    pub async fn forget(&self, id: &str) {
        self.pending.lock().await.remove(id);
    }
}

#[derive(serde::Deserialize)]
pub struct SideQuery {
    side: Side,
}

/// The caller's side of a stream the control plane holds itself: the door's, for an outside agent with no node
/// (sc-8177). `tx` sends frames to the tool; `rx` has the tool's. Dropping both closes the stream.
pub struct LocalLeg {
    pub tx: futures::channel::mpsc::Sender<Message>,
    pub rx: futures::channel::mpsc::Receiver<Message>,
}

/// A stream whose caller side the control plane holds, made and waiting for the tool's node to connect.
pub struct Pairing {
    pub id: String,
    rx: oneshot::Receiver<WebSocket>,
    key: (String, String, String),
    grants: Vec<Grant>,
    who: Who,
}

impl Streams {
    /// Make a stream for `caller` (an outside agent, `<name>@<label>`) to reach `tool` on `serve_node` through the
    /// control plane itself, opened under `grants`, and log it. Its caller side waits from now, so the tool's node
    /// may connect as soon as it's asked to. No node can join the caller's side: no node has an empty name.
    pub async fn create_local(
        &self,
        db: &db::Db,
        tenant: &str,
        tool: &str,
        serve_node: &str,
        caller: &str,
        grants: Vec<Grant>,
    ) -> anyhow::Result<Pairing> {
        let who = Who { caller: caller.into(), ..Who::default() };
        let id = self.make(db, tenant, tool, "", serve_node, who.clone()).await?;
        let (tx, rx) = oneshot::channel();
        if let Some(p) = self.pending.lock().await.get_mut(&id) {
            p.grants = grants.clone();
            p.waiting = Some((Side::Use, tx));
        }
        let key = (tenant.to_string(), serve_node.to_string(), tool.to_string());
        Ok(Pairing { id, rx, key, grants, who })
    }
}

/// Wait for the tool's node to connect to `pairing`'s stream, then copy frames between it and the leg returned, as
/// [`join`] does between two nodes: rechecked while it runs, ended with the plane, and logged when it closes. None
/// when the node never connected.
pub async fn connect_local(app: Arc<App>, pairing: Pairing) -> Option<LocalLeg> {
    let Pairing { id, rx, key, grants, who } = pairing;
    let serve_ws = match tokio::time::timeout(PAIR_WITHIN, rx).await {
        Ok(Ok(s)) => s,
        _ => {
            app.streams.forget(&id).await;
            finish(&app, &id, 0, 0, "the other side never connected").await;
            return None;
        }
    };
    let (to_local, from_tool) = futures::channel::mpsc::channel::<Message>(16);
    let (to_tool, from_local) = futures::channel::mpsc::channel::<Message>(16);
    let (stop_tx, stop) = tokio::sync::watch::channel(None);
    app.streams.active.lock().await.insert(id.clone(), Active { key, grants, who, stop: stop_tx });
    tokio::spawn(async move {
        let (serve_tx, serve_rx) = serve_ws.split();
        let from_local = from_local.map(Ok::<Message, axum::Error>);
        let (up, down, why) = relay(to_local, from_local, serve_tx, serve_rx, app.links.closing(), (None, stop)).await;
        app.streams.active.lock().await.remove(&id);
        finish(&app, &id, up, down, why).await;
    });
    Some(LocalLeg { tx: to_tool, rx: from_tool })
}

pub async fn upgrade(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Query(q): Query<SideQuery>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(token) =
        headers.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "))
    else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    // A person's device, only ever as the viewing side of a browser view made for it; anything else is a node.
    let caller = if token.starts_with(crate::devices::PREFIX) {
        match crate::devices::of(&app, &headers).await {
            Ok(Some(d)) => Caller::Device(d.id),
            Ok(None) => return StatusCode::UNAUTHORIZED.into_response(),
            Err(e) => return e.into_response(),
        }
    } else {
        match db::node_for_token(&app.db, token).await {
            Ok(Some((tenant, node))) => Caller::Node(tenant, node),
            _ => return StatusCode::UNAUTHORIZED.into_response(),
        }
    };
    let view = {
        let pending = app.streams.pending.lock().await;
        let Some(p) = pending.get(&id) else { return (StatusCode::NOT_FOUND, "no such stream").into_response() };
        if !may_join(&caller, q.side, p) {
            return (StatusCode::FORBIDDEN, "this stream isn't for this node or device").into_response();
        }
        p.who.view.is_some()
    };
    // A view's frames are a screen's pictures and a person's taps: none is bigger than a megabyte, either way.
    let ws = if view {
        ws.max_message_size(l::BROWSER_VIEW_FRAME_MAX).max_frame_size(l::BROWSER_VIEW_FRAME_MAX)
    } else {
        ws
    };
    ws.on_upgrade(move |socket| join(app, id, q.side, socket))
}

/// Who connected to a stream: a node (tenant, name) or a person's device (its ID).
enum Caller {
    Node(String, String),
    Device(String),
}

/// Whether `caller` may connect to `side` of stream `p`: a node only to the side it was made for, never the viewing
/// side of a browser view; a person's device only to the viewing side of a view made for that device.
fn may_join(caller: &Caller, side: Side, p: &Pending) -> bool {
    match (caller, side, &p.who.view) {
        (Caller::Device(d), Side::Use, Some(v)) => p.tenant == db::DEFAULT_TENANT && v.device == *d,
        (Caller::Node(..), Side::Use, Some(_)) | (Caller::Device(_), _, _) => false,
        (Caller::Node(tenant, node), side, _) => {
            let expected = match side {
                Side::Use => &p.use_node,
                Side::Serve => &p.serve_node,
            };
            p.tenant == *tenant && expected == node
        }
    }
}

async fn join(app: Arc<App>, id: String, side: Side, socket: WebSocket) {
    let mut pending = app.streams.pending.lock().await;
    let Some(p) = pending.get_mut(&id) else { return };
    match p.waiting.take() {
        Some((other, tx)) if other != side => {
            // The other side is waiting: hand it this socket and let it run the copy.
            pending.remove(&id);
            drop(pending);
            let _ = tx.send(socket);
        }
        Some(w) => {
            // The same side twice: keep the first.
            p.waiting = Some(w);
        }
        None => {
            let (tx, rx) = oneshot::channel();
            p.waiting = Some((side, tx));
            let until = p.until.map(|at| {
                tokio::time::Instant::now() + Duration::from_millis(u64::try_from(at - now_ms()).unwrap_or(0))
            });
            let key = (p.tenant.clone(), p.serve_node.clone(), p.tool.clone());
            let grants = p.grants.clone();
            let who = p.who.clone();
            drop(pending);
            let other = match tokio::time::timeout(PAIR_WITHIN, rx).await {
                Ok(Ok(s)) => s,
                _ => {
                    app.streams.forget(&id).await;
                    finish(&app, &id, 0, 0, "the other side never connected").await;
                    return;
                }
            };
            let (use_ws, serve_ws) = match side {
                Side::Use => (socket, other),
                Side::Serve => (other, socket),
            };
            let (stop_tx, stop) = tokio::sync::watch::channel(None);
            let is_view = who.view.is_some();
            {
                let mut active = app.streams.active.lock().await;
                // A view whose session's browser stream closed while it was pairing ends at once.
                if who.view.as_ref().is_some_and(|v| !active.contains_key(&v.of)) {
                    let _ = stop_tx.send(Some(BROWSER_CLOSED));
                }
                active.insert(id.clone(), Active { key, grants, who, stop: stop_tx });
            }
            let (to_tool, from_tool, why) = copy(use_ws, serve_ws, app.links.closing(), until, stop).await;
            app.streams.active.lock().await.remove(&id);
            // A session's browser connection gone: nobody keeps watching its tab.
            if !is_view {
                app.streams.end_views_of(&id).await;
            }
            finish(&app, &id, to_tool, from_tool, why).await;
        }
    }
}

/// A leg with nothing received for this long is dead: nodes ping every 30 seconds, and a half-open connection (a node
/// that restarted or went to sleep without closing) would otherwise hold the other leg open forever.
const IDLE: Duration = Duration::from_secs(90);

/// Copy frames both ways, unchanged (an empty binary frame is a node's end-of-input marker, passed on like any other).
/// When either leg closes, errors or goes quiet for `IDLE`, the other leg is closed at once; the copy ends when both
/// directions have ended, or 30 seconds after the first. Returns the bytes each way and why it ended. When the control
/// plane shuts down (`closing`), both sides get a "restarting" close frame.
async fn copy(
    use_ws: WebSocket,
    serve_ws: WebSocket,
    closing: tokio::sync::watch::Receiver<bool>,
    until: Option<tokio::time::Instant>,
    stop: tokio::sync::watch::Receiver<Stop>,
) -> (i64, i64, &'static str) {
    let (use_tx, use_rx) = use_ws.split();
    let (serve_tx, serve_rx) = serve_ws.split();
    relay(use_tx, use_rx, serve_tx, serve_rx, closing, (until, stop)).await
}

/// Until `until`, or `stop` says to end it now, whichever comes first; for ever without either.
async fn until_deadline(until: Option<tokio::time::Instant>, stop: &mut tokio::sync::watch::Receiver<Stop>) {
    let at = async {
        match until {
            Some(t) => tokio::time::sleep_until(t).await,
            None => std::future::pending().await,
        }
    };
    let stopped = async { stop.wait_for(Option::is_some).await.is_ok() };
    tokio::select! {
        _ = at => {}
        // Its sender gone (the stream is ending anyway): only the deadline is left.
        ok = stopped => if !ok { std::future::pending::<()>().await },
    }
}

/// The close frame both legs get when the approval the stream was opened under ends: 4003, so the caller's node opens
/// a new stream, which is decided (and asked) afresh.
pub fn approval_ended() -> Message {
    Message::Close(Some(axum::extract::ws::CloseFrame {
        code: 4003,
        reason: "the approval for this sensitive tool ended: ask again".into(),
    }))
}

/// Why a stream ended when its deadline passed.
pub const APPROVAL_ENDED: &str = "its approval ended";

/// The close frame both legs get when a stream ends early: its approval's deadline passed, its tool turned sensitive
/// (both 4003, so the caller's node opens a new stream, decided afresh), or the policy no longer allows it (4003 too:
/// the new stream is refused, with the reason).
fn ended_frame(stop: &tokio::sync::watch::Receiver<Stop>) -> Message {
    let closed =
        |reason: &str| Message::Close(Some(axum::extract::ws::CloseFrame { code: 4003, reason: reason.into() }));
    match *stop.borrow() {
        Some(REVOKED) => closed("access control no longer allows this stream"),
        Some(why @ (BROWSER_CLOSED | DEVICE_GONE)) => closed(why),
        _ => approval_ended(),
    }
}

async fn relay<UT, UR, ST, SR, E>(
    mut use_tx: UT,
    mut use_rx: UR,
    mut serve_tx: ST,
    mut serve_rx: SR,
    closing: tokio::sync::watch::Receiver<bool>,
    (until, stop): (Option<tokio::time::Instant>, tokio::sync::watch::Receiver<Stop>),
) -> (i64, i64, &'static str)
where
    UT: futures::Sink<Message> + Unpin,
    ST: futures::Sink<Message> + Unpin,
    UR: futures::Stream<Item = Result<Message, E>> + Unpin,
    SR: futures::Stream<Item = Result<Message, E>> + Unpin,
{
    let to_tool = Arc::new(AtomicI64::new(0));
    let from_tool = Arc::new(AtomicI64::new(0));
    let up = {
        let n = to_tool.clone();
        let mut closing = closing.clone();
        let mut stop = stop.clone();
        async move {
            loop {
                let m = tokio::select! {
                    m = tokio::time::timeout(IDLE, use_rx.next()) => m,
                    _ = crate::link::until_closing(&mut closing) => {
                        let _ = serve_tx.send(crate::link::restarting()).await;
                        break;
                    }
                    _ = until_deadline(until, &mut stop) => {
                        let _ = serve_tx.send(ended_frame(&stop)).await;
                        break;
                    }
                };
                // Nothing for IDLE, an error or the end: close the other leg (below).
                let Ok(Some(Ok(m))) = m else { break };
                if matches!(m, Message::Close(_)) {
                    break;
                }
                n.fetch_add(len(&m), Ordering::Relaxed);
                if serve_tx.send(m).await.is_err() {
                    break;
                }
            }
            let _ = serve_tx.close().await;
        }
    };
    let down = {
        let n = from_tool.clone();
        let mut closing = closing.clone();
        let mut stop = stop.clone();
        async move {
            loop {
                let m = tokio::select! {
                    m = tokio::time::timeout(IDLE, serve_rx.next()) => m,
                    _ = crate::link::until_closing(&mut closing) => {
                        let _ = use_tx.send(crate::link::restarting()).await;
                        break;
                    }
                    _ = until_deadline(until, &mut stop) => {
                        let _ = use_tx.send(ended_frame(&stop)).await;
                        break;
                    }
                };
                // Nothing for IDLE, an error or the end: close the other leg (below).
                let Ok(Some(Ok(m))) = m else { break };
                if matches!(m, Message::Close(_)) {
                    break;
                }
                n.fetch_add(len(&m), Ordering::Relaxed);
                if use_tx.send(m).await.is_err() {
                    break;
                }
            }
            let _ = use_tx.close().await;
        }
    };
    tokio::pin!(up, down);
    let why = tokio::select! {
        _ = &mut up => {
            let _ = tokio::time::timeout(Duration::from_secs(30), &mut down).await;
            "the caller closed"
        }
        _ = &mut down => {
            let _ = tokio::time::timeout(Duration::from_secs(30), &mut up).await;
            "the tool closed"
        }
    };
    let stopped: Stop = *stop.borrow();
    let why = if let Some(why) = stopped {
        why
    } else if until.is_some_and(|t| tokio::time::Instant::now() >= t) {
        APPROVAL_ENDED
    } else {
        why
    };
    (to_tool.load(Ordering::Relaxed), from_tool.load(Ordering::Relaxed), why)
}

fn len(m: &Message) -> i64 {
    match m {
        Message::Binary(b) => b.len() as i64,
        Message::Text(t) => t.len() as i64,
        _ => 0,
    }
}

/// How often the streams being copied are decided again: within a minute of a policy change, an open stream the policy
/// no longer allows is closed (sc-9907's target), however busy it is.
const RECHECK_EVERY: Duration = Duration::from_secs(30);

/// When the last round of [`recheck`] finished (milliseconds; 0 before the loop starts): its heartbeat, which
/// `/healthz` reads.
static LAST_RECHECK: AtomicI64 = AtomicI64::new(0);

/// Decide every open stream again, every [`RECHECK_EVERY`], and at once when a device is removed (`devices::GONE`).
/// Each round runs in a task of its own with a time limit, so one that panics or hangs is logged and the next goes on:
/// this loop is what ends a revoked stream, a signed-out device's view and a view whose access was taken away.
pub async fn run_recheck(app: Arc<App>) {
    LAST_RECHECK.store(now_ms(), Ordering::Relaxed);
    loop {
        tokio::select! {
            _ = tokio::time::sleep(RECHECK_EVERY) => {}
            _ = crate::devices::GONE.notified() => {}
        }
        let mut round = tokio::spawn({
            let app = app.clone();
            async move { recheck(&app).await }
        });
        match tokio::time::timeout(RECHECK_EVERY, &mut round).await {
            Ok(Ok(_)) => LAST_RECHECK.store(now_ms(), Ordering::Relaxed),
            Ok(Err(e)) => tracing::error!("deciding the open streams again failed: {e}"),
            Err(_) => {
                round.abort();
                tracing::error!(
                    "deciding the open streams again took over {RECHECK_EVERY:?}: stopped, for the next round"
                );
            }
        }
    }
}

/// What `/healthz` reports degraded: the open streams haven't been decided again for three rounds, so a revoked one,
/// How long a closed tool connection's row is kept: `fleetlayer acl suggest` looks back 7 days by default (sc-12069).
pub const KEEP_CLOSED: std::time::Duration = std::time::Duration::from_secs(30 * 24 * 3600);

/// Forget tool connections closed longer than [`KEEP_CLOSED`] ago, a few thousand at a time. Open ones stay.
pub async fn prune(db: &crate::db::Db) -> anyhow::Result<u64> {
    let before = crate::db::now_ms() - KEEP_CLOSED.as_millis() as i64;
    let mut total = 0;
    loop {
        let r = sqlx::query(
            "DELETE FROM tool_connections WHERE stream_id IN
             (SELECT stream_id FROM tool_connections WHERE closed_at IS NOT NULL AND closed_at < ? LIMIT 5000)",
        )
        .bind(before)
        .execute(db)
        .await?;
        total += r.rows_affected();
        if r.rows_affected() < 5000 {
            return Ok(total);
        }
        tokio::time::sleep(crate::db::PRUNE_PAUSE).await;
    }
}

/// or a signed-out device's browser view, may still be open.
pub fn problems() -> Vec<String> {
    recheck_problem(LAST_RECHECK.load(Ordering::Relaxed), now_ms())
}

fn recheck_problem(last: i64, now: i64) -> Vec<String> {
    let late = 3 * RECHECK_EVERY.as_millis() as i64;
    if last == 0 || now - last <= late {
        return vec![];
    }
    vec![format!(
        "the open tool streams and browser views haven't been decided again for {} s: one access control no longer \
         allows, or a signed-out device's view, may still be open",
        (now - last) / 1000
    )]
}

/// Close the open streams whose decision no longer holds (`authz::may_still`), telling both legs why. How many.
pub async fn recheck(app: &App) -> usize {
    let mut ended = 0;
    for (id, tenant, (who, verb, target), view) in app.streams.granted_streams().await {
        // A browser view was opened with shares left out, and is decided again that way.
        let still = crate::authz::may_still(app, &tenant, &who, &verb, &target);
        let still = if view { crate::shares::without(still).await } else { still.await };
        // Closed when it's decided no. One the database couldn't decide now is left for the next round, except a browser
        // view (someone in the person's browser): that one ends unless it's decided yes.
        let ends = if view { still != Some(true) } else { still == Some(false) };
        if ends && app.streams.end(&id, REVOKED).await {
            tracing::info!(stream = %&id[..8], %who, %verb, %target, "closing a stream access control no longer allows");
            ended += 1;
        }
    }
    // A browser view whose device was signed out (removed, expired, signed out everywhere) ends too, by whichever
    // path it went.
    for device in app.streams.view_devices().await {
        match crate::devices::exists(&app.db, &device).await {
            Ok(false) => ended += app.streams.end_device(&device).await,
            Ok(true) => {}
            Err(e) => tracing::warn!("checking a browser view's device: {e}"),
        }
    }
    ended
}

pub async fn finish(app: &App, id: &str, to_tool: i64, from_tool: i64, outcome: &str) {
    tracing::info!(stream = %&id[..8], to_tool, from_tool, outcome, "tool stream ended");
    let _ = sqlx::query(
        "UPDATE tool_connections SET closed_at = ?, bytes_to_tool = ?, bytes_from_tool = ?, outcome = ? WHERE stream_id = ?",
    )
    .bind(now_ms())
    .bind(to_tool)
    .bind(from_tool)
    .bind(outcome)
    .bind(id)
    .execute(&app.db)
    .await;
}

/// The latest tool connections, for `fleetlayer admin tools`.
pub async fn recent(db: &db::Db, tenant: &str, limit: i64) -> anyhow::Result<Vec<serde_json::Value>> {
    use sqlx::Row;
    let rows = sqlx::query(
        "SELECT tool, server_node, caller, opened_at, closed_at, bytes_to_tool, bytes_from_tool, outcome
         FROM tool_connections WHERE tenant = ? ORDER BY opened_at DESC LIMIT ?",
    )
    .bind(tenant)
    .bind(limit)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            serde_json::json!({
                "tool": r.get::<String, _>(0), "node": r.get::<String, _>(1), "caller": r.get::<String, _>(2),
                "openedAt": r.get::<i64, _>(3), "closedAt": r.get::<Option<i64>, _>(4),
                "bytesToTool": r.get::<i64, _>(5), "bytesFromTool": r.get::<i64, _>(6),
                "outcome": r.get::<Option<String>, _>(7),
            })
        })
        .collect())
}

#[cfg(test)]
mod join_tests {
    use super::*;

    fn pending(view: Option<&str>) -> Pending {
        Pending {
            tenant: db::DEFAULT_TENANT.into(),
            use_node: if view.is_some() { String::new() } else { "laptop".into() },
            serve_node: "mac".into(),
            until: None,
            tool: "browser".into(),
            grants: vec![],
            who: Who {
                caller: "person:nathan".into(),
                view: view.map(|d| View { device: d.into(), of: "tool-stream".into() }),
                session: None,
            },
            waiting: None,
        }
    }

    /// A browser view (sc-9817) is joined by its own device as the viewer and by its node as the server, and by
    /// nobody else: no other device, no node as the viewer, no device as the server or on a node-to-node stream.
    #[test]
    fn only_the_device_a_view_was_made_for_watches_it() {
        let node = |n: &str| Caller::Node(db::DEFAULT_TENANT.into(), n.into());
        let device = |d: &str| Caller::Device(d.into());
        let view = pending(Some("dev1"));
        assert!(may_join(&device("dev1"), Side::Use, &view));
        assert!(may_join(&node("mac"), Side::Serve, &view));
        assert!(!may_join(&device("dev2"), Side::Use, &view), "another device");
        assert!(!may_join(&device("dev1"), Side::Serve, &view), "the device as the server");
        assert!(!may_join(&node("mac"), Side::Use, &view), "a node as the viewer");
        assert!(!may_join(&node(""), Side::Use, &view), "a node named like the empty use side");
        assert!(!may_join(&node("laptop"), Side::Serve, &view));
        let mut other_tenant = pending(Some("dev1"));
        other_tenant.tenant = "acme".into();
        assert!(!may_join(&device("dev1"), Side::Use, &other_tenant), "devices are the default tenant's");
        let tool = pending(None);
        assert!(may_join(&node("laptop"), Side::Use, &tool));
        assert!(may_join(&node("mac"), Side::Serve, &tool));
        assert!(!may_join(&device("dev1"), Side::Use, &tool), "a device never joins a node-to-node stream");
        assert!(!may_join(&Caller::Node("acme".into(), "laptop".into()), Side::Use, &tool), "another tenant");
    }

    /// The recheck loop's heartbeat (sc-10115): quiet until three rounds go by without one, never before it starts.
    #[test]
    fn a_recheck_that_stops_running_is_a_health_problem() {
        let round = RECHECK_EVERY.as_millis() as i64;
        assert!(recheck_problem(0, 10 * round).is_empty(), "not started yet");
        assert!(recheck_problem(1_000, 1_000 + 3 * round).is_empty());
        let p = recheck_problem(1_000, 1_000 + 3 * round + 1);
        assert!(p.len() == 1 && p[0].contains("haven't been decided again for 90 s"), "{p:?}");
    }

    /// Removing a device wakes the recheck at once, so its browser views end then, not up to 30 s later (sc-10115).
    #[tokio::test]
    async fn removing_a_device_wakes_the_recheck() {
        let db = crate::db::open_memory().await.unwrap();
        sqlx::query("INSERT INTO devices (tenant, id, person, label, token_hash, created_at, added_by) VALUES ('default', 'dev1', 'p1', 'phone', 'h', 0, 'test')")
            .execute(&db)
            .await
            .unwrap();
        let woken = crate::devices::GONE.notified();
        assert_eq!(crate::devices::delete(&db, "default", &["dev1".to_string()]).await.unwrap(), 1);
        tokio::time::timeout(Duration::from_secs(1), woken).await.expect("woken");
    }
}

#[cfg(test)]
mod prune_tests {
    use super::*;

    /// Closed tool connections past [`KEEP_CLOSED`] are forgotten; newer ones and open ones stay (sc-12069).
    #[tokio::test]
    async fn closed_connections_are_forgotten_after_a_month() {
        let db = crate::db::open_memory().await.unwrap();
        let day = 24 * 3600 * 1000;
        let now = crate::db::now_ms();
        for (id, opened, closed) in [
            ("old", now - 40 * day, Some(now - 40 * day)),
            ("new", now - day, Some(now - day)),
            ("open", now - 40 * day, None),
        ] {
            sqlx::query(
                "INSERT INTO tool_connections (tenant, stream_id, tool, server_node, caller, opened_at, closed_at)
                 VALUES ('default', ?, 't', 'n', 'c@n', ?, ?)",
            )
            .bind(id)
            .bind(opened)
            .bind(closed)
            .execute(&db)
            .await
            .unwrap();
        }
        assert_eq!(prune(&db).await.unwrap(), 1);
        let left: Vec<String> = sqlx::query_scalar("SELECT stream_id FROM tool_connections ORDER BY stream_id")
            .fetch_all(&db)
            .await
            .unwrap();
        assert_eq!(left, ["new", "open"]);
    }
}

#[cfg(test)]
mod relay_tests {
    use super::*;
    use futures::channel::mpsc;

    /// A stop that never fires (its sender kept alive for the test).
    fn never() -> tokio::sync::watch::Receiver<Stop> {
        let (tx, rx) = tokio::sync::watch::channel(None);
        std::mem::forget(tx);
        rx
    }

    type Rx = futures::stream::Map<mpsc::UnboundedReceiver<Message>, fn(Message) -> Result<Message, ()>>;

    /// One leg: what the relay reads from (fed by the returned sender) and writes to (read from the returned receiver).
    fn leg() -> (mpsc::UnboundedSender<Message>, Rx, mpsc::UnboundedSender<Message>, mpsc::UnboundedReceiver<Message>) {
        let (feed, rx) = mpsc::unbounded::<Message>();
        let (tx, out) = mpsc::unbounded::<Message>();
        (feed, rx.map(Ok as fn(Message) -> Result<Message, ()>), tx, out)
    }

    #[tokio::test(start_paused = true)]
    async fn a_leg_that_closes_closes_the_other_at_once() {
        let (use_feed, use_rx, use_tx, _use_out) = leg();
        let (_serve_feed, serve_rx, serve_tx, mut serve_out) = leg();
        let (_closing_tx, closing) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(relay(use_tx, use_rx, serve_tx, serve_rx, closing, (None, never())));
        use_feed.unbounded_send(Message::Binary(b"hi".to_vec().into())).unwrap();
        assert!(matches!(serve_out.next().await, Some(Message::Binary(_))));
        drop(use_feed); // the caller's node went away
        let started = tokio::time::Instant::now();
        assert!(serve_out.next().await.is_none(), "the tool's leg is closed");
        assert!(started.elapsed() < Duration::from_secs(1));
        let (_, _, why) = task.await.unwrap();
        assert_eq!(why, "the caller closed");
    }

    #[tokio::test(start_paused = true)]
    async fn shutting_down_tells_both_legs_it_is_restarting() {
        let (_use_feed, use_rx, use_tx, mut use_out) = leg();
        let (_serve_feed, serve_rx, serve_tx, mut serve_out) = leg();
        let (closing_tx, closing) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(relay(use_tx, use_rx, serve_tx, serve_rx, closing, (None, never())));
        tokio::task::yield_now().await;
        closing_tx.send(true).unwrap();
        assert!(matches!(serve_out.next().await, Some(Message::Close(_))));
        assert!(matches!(use_out.next().await, Some(Message::Close(_))));
        task.await.unwrap();
    }

    /// An attached terminal of an idle agent: no data for minutes, only the nodes' 30-second pings on each leg.
    #[tokio::test(start_paused = true)]
    async fn pings_alone_keep_a_quiet_stream_open() {
        let (use_feed, use_rx, use_tx, _use_out) = leg();
        let (serve_feed, serve_rx, serve_tx, mut serve_out) = leg();
        let (_closing_tx, closing) = tokio::sync::watch::channel(false);
        let _task = tokio::spawn(relay(use_tx, use_rx, serve_tx, serve_rx, closing, (None, never())));
        for _ in 0..5 {
            tokio::time::sleep(Duration::from_secs(30)).await;
            use_feed.unbounded_send(Message::Ping(Vec::new().into())).unwrap();
            serve_feed.unbounded_send(Message::Ping(Vec::new().into())).unwrap();
            assert!(matches!(serve_out.next().await, Some(Message::Ping(_))), "still relaying");
        }
    }

    /// A sensitive tool's approval for a while closes the stream when it ends, busy or not, telling both legs why
    /// (sc-9039).
    #[tokio::test(start_paused = true)]
    async fn a_stream_closes_when_its_approval_ends() {
        let (use_feed, use_rx, use_tx, mut use_out) = leg();
        let (_serve_feed, serve_rx, serve_tx, mut serve_out) = leg();
        let (_closing_tx, closing) = tokio::sync::watch::channel(false);
        let until = tokio::time::Instant::now() + Duration::from_secs(60);
        let task = tokio::spawn(relay(use_tx, use_rx, serve_tx, serve_rx, closing, (Some(until), never())));
        for _ in 0..5 {
            tokio::time::sleep(Duration::from_secs(10)).await;
            use_feed.unbounded_send(Message::Binary(b"x".to_vec().into())).unwrap();
            assert!(matches!(serve_out.next().await, Some(Message::Binary(_))), "in use before it ends");
        }
        let ended = |m: Option<Message>| matches!(m, Some(Message::Close(Some(f))) if f.code == 4003);
        assert!(ended(serve_out.next().await));
        assert!(ended(use_out.next().await));
        let (_, _, why) = task.await.unwrap();
        assert_eq!(why, APPROVAL_ENDED);
        assert!(tokio::time::Instant::now() >= until);
    }

    /// A tool that becomes sensitive ends its streams at once (sc-9039 review).
    #[tokio::test(start_paused = true)]
    async fn a_stop_ends_the_stream_at_once() {
        let (use_feed, use_rx, use_tx, mut use_out) = leg();
        let (_serve_feed, serve_rx, serve_tx, mut serve_out) = leg();
        let (_closing_tx, closing) = tokio::sync::watch::channel(false);
        let (stop_tx, stop) = tokio::sync::watch::channel(None);
        let task = tokio::spawn(relay(use_tx, use_rx, serve_tx, serve_rx, closing, (None, stop)));
        use_feed.unbounded_send(Message::Binary(b"x".to_vec().into())).unwrap();
        assert!(matches!(serve_out.next().await, Some(Message::Binary(_))));
        stop_tx.send(Some(TOOL_SENSITIVE)).unwrap();
        let ended = |m: Option<Message>| matches!(m, Some(Message::Close(Some(f))) if f.code == 4003);
        assert!(ended(serve_out.next().await));
        assert!(ended(use_out.next().await));
        assert_eq!(task.await.unwrap().2, "its tool became sensitive");
    }

    /// A page push of a 250 MB film (`fleetlayer pages push`): 64 KB frames for many minutes one way, only the hosting
    /// node's pings the other. The relay holds a frame at a time, waiting on the slower leg before reading the next,
    /// so the plane's memory doesn't grow with the file; and the quiet leg's pings keep the push from being cut off.
    #[tokio::test(start_paused = true)]
    async fn a_long_push_holds_a_frame_at_a_time_and_is_never_cut_off() {
        use std::sync::atomic::AtomicU64;
        const FRAMES: u64 = 4000; // 250 MB of 64 KB frames
        let read = Arc::new(AtomicU64::new(0));
        let r = read.clone();
        // The pushing node's frames, one every 100 ms: about seven minutes, made as they're read.
        let use_rx = Box::pin(futures::stream::unfold(0u64, move |i| {
            let r = r.clone();
            async move {
                if i == FRAMES {
                    return None;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
                r.store(i + 1, Ordering::SeqCst);
                Some((Ok::<_, ()>(Message::Binary(vec![0u8; 64 * 1024].into())), i + 1))
            }
        }));
        let (use_tx, _use_out) = mpsc::unbounded::<Message>();
        // The hosting node's leg: a sink with room for one frame, and nothing but a ping every 30 seconds back.
        let (serve_tx, mut serve_out) = mpsc::channel::<Message>(0);
        let (serve_feed, serve_rx) = mpsc::unbounded::<Message>();
        let serve_rx = serve_rx.map(Ok::<_, ()>);
        let pings = tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                if serve_feed.unbounded_send(Message::Ping(Vec::new().into())).is_err() {
                    break;
                }
            }
        });
        let (_closing_tx, closing) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(relay(use_tx, use_rx, serve_tx, serve_rx, closing, (None, never())));
        let mut got = 0u64;
        while let Some(m) = serve_out.next().await {
            if matches!(m, Message::Binary(_)) {
                got += 1;
                // Read from the pushing leg at most a frame or two past what the hosting leg has taken.
                assert!(
                    read.load(Ordering::SeqCst) <= got + 2,
                    "{} read, {got} delivered",
                    read.load(Ordering::SeqCst)
                );
                if got.is_multiple_of(500) {
                    // The hosting node's disk is slow for a moment: the relay waits instead of reading on.
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    assert!(read.load(Ordering::SeqCst) <= got + 2);
                }
            }
        }
        assert_eq!(got, FRAMES, "every frame arrived: nothing cut the push off");
        let (to_tool, _, _) = task.await.unwrap();
        assert_eq!(to_tool, i64::try_from(FRAMES * 64 * 1024).unwrap());
        pings.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn a_leg_that_goes_quiet_is_closed_with_the_other() {
        let (_use_feed, use_rx, use_tx, mut use_out) = leg();
        let (_serve_feed, serve_rx, serve_tx, mut serve_out) = leg();
        let (_closing_tx, closing) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(relay(use_tx, use_rx, serve_tx, serve_rx, closing, (None, never())));
        // Neither leg sends anything (half-open connections): after IDLE both are closed.
        let started = tokio::time::Instant::now();
        assert!(serve_out.next().await.is_none());
        assert!(use_out.next().await.is_none());
        assert!(started.elapsed() >= IDLE && started.elapsed() < IDLE + Duration::from_secs(1));
        task.await.unwrap();
    }
}
