//! Needs you's follow-ups sealed by the dashboard's node (sc-12455): the control plane gets the envelope only, and a
//! session it says has ended is resumed, with the words in the clear, only when the person presses Send again.

use super::*;

type Posts = Arc<std::sync::Mutex<Vec<Value>>>;

/// A control plane with one row of Needs you's history, for session s1 on laptop, that says the session has ended
/// to a sealed follow-up and resumes it with a clear one; and the posts it had.
async fn plane() -> (String, Posts) {
    use axum::routing::{get, post};
    let posts: Posts = Arc::default();
    let p = posts.clone();
    let router = Router::new()
        .route("/v1/token", get(|| async { axum::Json(serde_json::json!({"scope": "delegate", "name": "dashboard", "tenant": "default", "tenantSlug": "home"})) }))
        .route(
            "/v1/todo/done",
            get(|| async {
                axum::Json(serde_json::json!({"items": [{"id": "d_1", "kind": "question",
                    "session": {"node": "laptop", "sessionId": "s1", "ended": true},
                    "followUpPrefix": "A follow-up on your question q_1: "}]}))
            }),
        )
        .route(
            "/v1/todo/done/{id}/note",
            post(move |axum::Json(b): axum::Json<Value>| async move {
                let sealed = b["sealed"].is_string();
                p.lock().unwrap().push(b);
                if sealed {
                    let body = serde_json::json!({"error": "ended", "message": "worded any way at all: the code is what counts"});
                    (StatusCode::CONFLICT, axum::Json(body))
                } else {
                    (StatusCode::OK, axum::Json(serde_json::json!({"done": "resumed"})))
                }
            }),
        )
        .fallback(|| async { axum::Json(serde_json::json!({})) });
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, router).await.unwrap() });
    (url, posts)
}

/// The dashboard's node, sealing every say it's asked to: what it was asked, kept.
struct Node(Posts);

#[async_trait::async_trait]
impl fleetlayer_plugin::Handler for Node {
    async fn request(
        &self,
        _: &fleetlayer_plugin::Peer,
        method: &str,
        params: Value,
    ) -> Result<Value, fleetlayer_protocol::rpc::RpcError> {
        assert_eq!(method, fleetlayer_protocol::ext::method::SAY_SEAL);
        self.0.lock().unwrap().push(params);
        Ok(serde_json::json!({"sealed": "ENVELOPE"}))
    }
}

struct Nothing;

#[async_trait::async_trait]
impl fleetlayer_plugin::Handler for Nothing {
    async fn request(
        &self,
        _: &fleetlayer_plugin::Peer,
        _: &str,
        _: Value,
    ) -> Result<Value, fleetlayer_protocol::rpc::RpcError> {
        Err(fleetlayer_protocol::rpc::RpcError::refused("nothing here"))
    }
}

/// The dashboard on control plane `url`, its node sealing what it's asked (kept in `asks`), with Sam signed in: the app,
/// Sam's cookie, headers carrying it, and what must live as long as the test (the node's end, the sign-in service).
async fn dashboard(url: &str, asks: Posts) -> (Arc<App>, String, HeaderMap, Box<dyn std::any::Any + Send>) {
    let (a, b) = tokio::io::duplex(1 << 16);
    let ((ar, aw), (br, bw)) = (tokio::io::split(a), tokio::io::split(b));
    let (peer, _) = fleetlayer_plugin::connect(ar, aw, Arc::new(Nothing));
    let node = fleetlayer_plugin::connect(br, bw, Arc::new(Node(asks)));
    let f = fleetlayer_oidc::testing::FakeIssuer::start().await;
    let oidc = fleetlayer_oidc::Oidc::new(&f.url, "dashboard", "s", "https://d.example").unwrap();
    let checker = auth::Checker::Fixed(Box::new(|_: &str, _: &str| Ok(true)));
    let auth = Auth::new(None, Some(oidc), Some(checker), "dashboard".into(), false).unwrap();
    let mut app = App::new(
        Source::Control(crate::control::Control::new(url, "t").unwrap()),
        auth,
        Some("https://d.example".into()),
        vec![],
    );
    app.node = Some(peer);
    let app = Arc::new(app);
    let person = fleetlayer_oidc::Person {
        sub: "p_sam".into(),
        tenant: "home".into(),
        handle: Some("sam".into()),
        name: None,
        sid: None,
    };
    let sid = app.auth.start(Some(person)).await;
    let cookie = format!("{}={sid}", auth::COOKIE);
    let mut h = HeaderMap::new();
    h.insert(header::COOKIE, cookie.parse().unwrap());
    (app, cookie, h, Box::new((node, f)))
}

/// A form's answers sealed by the dashboard's node (sc-12477): each with its words and chosen options, under the ID
/// that names its form, version and question, and nothing left beside them for the plane to read.
#[tokio::test]
async fn a_forms_answers_are_sealed_with_their_choices() {
    let (url, _) = plane().await;
    let asks: Posts = Arc::default();
    let (app, _, h, _keep) = dashboard(&url, asks.clone()).await;
    let v = app.auth.viewer(&h).await.unwrap();
    let mut answers = vec![
        fleetlayer_protocol::forms::QuestionAnswer { chosen: vec![1], text: Some("not yet".into()), sealed: None },
        fleetlayer_protocol::forms::QuestionAnswer { chosen: vec![0], text: None, sealed: None },
    ];
    act::seal_answers(&app, &v, "laptop", "s1", ("q_1", 3), &mut answers).await.unwrap();
    for a in &answers {
        assert_eq!((a.text.as_deref(), a.sealed.as_deref()), (None, Some("ENVELOPE")));
    }
    let asked = asks.lock().unwrap().clone();
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0]["id"], fleetlayer_protocol::sealed_say::answer_id("q_1", 3, 0));
    assert_eq!(asked[1]["id"], fleetlayer_protocol::sealed_say::answer_id("q_1", 3, 1));
    assert_eq!((&asked[0]["text"], &asked[0]["answer"]), (&serde_json::json!("not yet"), &serde_json::json!([1])));
    assert_eq!((&asked[1]["text"], &asked[1]["answer"]), (&serde_json::json!(""), &serde_json::json!([0])));
    assert_eq!((asked[0]["node"].as_str(), asked[0]["session"].as_str()), (Some("laptop"), Some("s1")));
}

async fn follow_up(app: &Arc<App>, cookie: &str, body: String) -> (StatusCode, Value) {
    let req = Request::post("/_/todo/done/d_1/note")
        .header(header::COOKIE, cookie)
        .header(header::ACCEPT, "application/json")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(header::REFERER, "https://d.example/needs-you?view=done")
        .body(Body::from(body))
        .unwrap();
    let r = router(app.clone()).oneshot(req).await.unwrap();
    let status = r.status();
    let v = serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).unwrap();
    (status, v)
}

#[tokio::test]
async fn a_sealed_follow_up_resumes_an_ended_session_only_when_sent_again() {
    let (url, posts) = plane().await;
    let sealed_asks: Posts = Arc::default();
    let (app, cookie, h, _keep) = dashboard(&url, sealed_asks.clone()).await;
    let csrf = app.auth.viewer(&h).await.unwrap().csrf;

    // Sealed by the dashboard's node, written whole as the plane would frame it; the plane gets no words.
    let (status, v) = follow_up(&app, &cookie, format!("csrf={csrf}&text=Postgres+after+all")).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!((v["resume"].as_bool(), v["words"].as_str()), (Some(true), Some(act::RESUME_WORDS)), "{v}");
    let asked = sealed_asks.lock().unwrap().clone();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0]["text"], "A follow-up on your question q_1: Postgres after all");
    assert_eq!((asked[0]["node"].as_str(), asked[0]["session"].as_str()), (Some("laptop"), Some("s1")));
    let sent = posts.lock().unwrap().clone();
    assert_eq!(sent.len(), 1, "the plane's 'ended' is never followed by the words on its own: {sent:?}");
    assert_eq!(sent[0]["sealed"], "ENVELOPE");
    assert!(sent[0].get("text").is_none(), "{sent:?}");
    assert_eq!(sent[0]["messageId"], asked[0]["id"], "under the ID sealed in it");

    // The person presses Send again: now the words go, to start the session.
    let (status, v) = follow_up(&app, &cookie, format!("csrf={csrf}&text=Postgres+after+all&resume=1")).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let sent = posts.lock().unwrap().clone();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1]["text"], "Postgres after all");
    assert!(sent[1].get("sealed").is_none());
    assert_eq!(sealed_asks.lock().unwrap().len(), 1, "not sealed again");
}
