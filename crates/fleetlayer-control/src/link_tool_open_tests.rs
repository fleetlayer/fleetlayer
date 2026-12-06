//! A tool stream keeps the session ID its node vouches for (sc-10111), through `link/tool_open` itself.

use super::*;

/// A node that answers every request with `{}` (here: the tool's node, told to serve).
struct Serves;

#[async_trait]
impl Handler for Serves {
    async fn request(&self, _peer: &Peer, _method: &str, _p: Value) -> Result<Value, RpcError> {
        Ok(json!({}))
    }
}

/// A session renamed `bar` that opened nothing before: its node gives its tab as the caller and its ID as
/// `callerSessionId`, which the stream keeps (what a browser view finds it by), and a bad ID is never kept.
#[tokio::test]
async fn a_tool_stream_keeps_the_session_id_its_node_vouches_for() {
    let t = crate::db::DEFAULT_TENANT;
    let db = crate::db::open_memory().await.unwrap();
    crate::db::enrol(&db, t, "laptop").await.unwrap();
    crate::db::enrol(&db, t, "home").await.unwrap();
    let app = Arc::new(App {
        db,
        links: Default::default(),
        hook_limits: Default::default(),
        admin_token_hash: Default::default(),
        streams: Default::default(),
        authz: Default::default(),
        audit: crate::audit::Audit::new(None),
    });
    crate::people::agent_admit(&app.db, t, "*@laptop", "admin").await.unwrap();
    crate::authz::store(&app.db, t, "version: 2\ndefault: allow\nask: []\n").await.unwrap();
    // home serves the browser.
    let (a_tx, a_rx) = tokio::sync::mpsc::channel(16);
    let (b_tx, b_rx) = tokio::sync::mpsc::channel(16);
    let (to_home, _) = fleetlayer_plugin::connect_frames(a_rx, b_tx, Arc::new(Serves));
    let (_home_side, _) = fleetlayer_plugin::connect_frames(b_rx, a_tx, Arc::new(Serves));
    app.links.nodes.lock().await.insert((t.into(), "home".into()), NodeConn { peer: to_home, conn: 9 });
    // laptop's link, welcomed.
    let (c_tx, _c_rx) = tokio::sync::mpsc::channel(16);
    let (_d_tx, d_rx) = tokio::sync::mpsc::channel::<String>(16);
    let laptop = Arc::new(FromNode {
        app: app.clone(),
        tenant: t.into(),
        node: "laptop".into(),
        conn: 3,
        kicked: Default::default(),
        hello: tokio::sync::watch::channel(Some(true)).0,
        peer: Default::default(),
        challenge: Default::default(),
        ignored: Default::default(),
    });
    let (peer, _) = fleetlayer_plugin::connect_frames(d_rx, c_tx, laptop.clone());
    let _ = laptop.peer.set(peer.clone());
    let open = |session: &str| json!({"tool": "browser", "node": "home", "caller": "bar", "callerSessionId": session});
    let opened = laptop.request(&peer, l::method::TOOL_OPEN, open("id-foo")).await.unwrap();
    let id = opened["streamId"].as_str().unwrap().to_string();
    assert_eq!(app.streams.session_of(&id).await.as_deref(), Some("id-foo"), "kept: the ID its node vouched for");
    let opened = laptop.request(&peer, l::method::TOOL_OPEN, open("x@home")).await.unwrap();
    let id = opened["streamId"].as_str().unwrap().to_string();
    assert_eq!(app.streams.session_of(&id).await, None, "an ID naming a node is never kept");
}
