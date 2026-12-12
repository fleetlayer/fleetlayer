//! The cuts of a reviewed file (sc-12396): a review keeps the content hash of the file it was about, and the page's
//! history keeps that file's bytes, so after an agent replaces a video or a recording with a new cut, the earlier
//! round still plays the cut it was about.

use std::path::Path;

use axum::extract::Path as UrlPath;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

use crate::chat::Message;
use crate::web::{self, App, Ctx};

/// The cut a review is about: `file`'s content hash once the page's history has kept the page as it is now. None
/// without a history, or for a file too big to keep.
pub async fn current(app: &App, space: &str, folder: &str, dir: &Path, file: &str) -> Option<String> {
    let history = app.history.clone()?;
    let (space, folder, dir, file) = (space.to_string(), folder.to_string(), dir.join(folder), file.to_string());
    tokio::task::spawn_blocking(move || {
        if let Err(e) = history.catch_up(&space, &folder, &dir) {
            tracing::warn!("keeping {space}/{folder} before a review of it: {e}");
        }
        history.versions(&space, &folder).pop()?.files.get(&file).cloned()
    })
    .await
    .ok()
    .flatten()
}

/// Each reviewed file's cut as the page's history last kept it (`{file: hash}`), so the review screen can tell an
/// earlier round's cut from the one on the page now. Empty without a history.
pub async fn cuts(app: &App, space: &str, folder: &str, messages: &[Message]) -> serde_json::Value {
    let files: std::collections::BTreeSet<String> =
        messages.iter().filter_map(|m| m.review.as_ref().map(|r| r.file.clone())).collect();
    let Some(history) = app.history.clone().filter(|_| !files.is_empty()) else { return serde_json::json!({}) };
    let (space, folder) = (space.to_string(), folder.to_string());
    let last = tokio::task::spawn_blocking(move || history.versions(&space, &folder).pop()).await.ok().flatten();
    let files: serde_json::Map<String, serde_json::Value> =
        files.into_iter().filter_map(|f| last.as_ref()?.files.get(&f).map(|h| (f, serde_json::json!(h)))).collect();
    serde_json::Value::Object(files)
}

/// Whether `h` is a content hash as the history names them: 64 lower-case hex digits.
fn is_hash(h: &str) -> bool {
    h.len() == 64 && h.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `GET /_/history/<space>/<folder>/cut/<hash>`: an audio or video file of the page as one of its versions kept it,
/// by its content hash. For whoever may read the page, as its history is.
pub async fn serve(
    State(app): Ctx,
    headers: HeaderMap,
    UrlPath((name, folder, hash)): UrlPath<(String, String, String)>,
) -> Response {
    let v = match web::viewer(&app, &headers, &format!("/_/history/{name}/{folder}/cut/{hash}")).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) =
        web::readable(&app, &v, &name, &format!("page:{name}/{folder}"), "There's no page by that name.").await
    {
        return r;
    }
    let gone = || web::not_found("That cut isn't kept any more.");
    let Some(history) = app.history.clone().filter(|_| is_hash(&hash)) else { return gone() };
    let found = tokio::task::spawn_blocking(move || {
        let file = history.versions(&name, &folder).iter().rev().find_map(|v| {
            v.files.iter().find(|(f, h)| **h == hash && crate::render::media_kind(f).is_some()).map(|(f, _)| f.clone())
        })?;
        Some((file, history.get(&hash)?))
    })
    .await
    .ok()
    .flatten();
    let Some((file, data)) = found else { return gone() };
    let mut res = bytes_body(data, &headers);
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(web::content_type(Path::new(&file))));
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(web::FILE_CSP));
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("SAMEORIGIN"));
    // Named by its content, so it never changes.
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=31536000, immutable"));
    res
}

/// Bytes held in memory, answering one byte range (`Range: bytes=a-b`, which Safari needs to play a video) with 206.
fn bytes_body(data: Vec<u8>, headers: &HeaderMap) -> Response {
    let len = data.len() as u64;
    let asked = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let range = asked.and_then(|r| web::byte_range(r, len));
    if asked.is_some() && range.is_none() && len > 0 {
        let mut res = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
        if let Ok(v) = HeaderValue::from_str(&format!("bytes */{len}")) {
            res.headers_mut().insert(header::CONTENT_RANGE, v);
        }
        return res;
    }
    let mut res = match range {
        Some((a, b)) => {
            let mut res = Response::new(axum::body::Body::from(data[a as usize..=b as usize].to_vec()));
            *res.status_mut() = StatusCode::PARTIAL_CONTENT;
            if let Ok(v) = HeaderValue::from_str(&format!("bytes {a}-{b}/{len}")) {
                res.headers_mut().insert(header::CONTENT_RANGE, v);
            }
            res
        }
        None => Response::new(axum::body::Body::from(data)),
    };
    res.headers_mut().insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn body(r: Response) -> (StatusCode, Option<String>, Vec<u8>) {
        let status = r.status();
        let range = r.headers().get(header::CONTENT_RANGE).map(|v| v.to_str().unwrap().to_string());
        (status, range, axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec())
    }

    #[tokio::test]
    async fn a_cut_answers_a_range_as_a_file_does() {
        let data = b"0123456789".to_vec();
        let ask = |r: &str| {
            let mut h = HeaderMap::new();
            h.insert(header::RANGE, HeaderValue::from_str(r).unwrap());
            h
        };
        assert_eq!(body(bytes_body(data.clone(), &HeaderMap::new())).await, (StatusCode::OK, None, data.clone()));
        assert_eq!(
            body(bytes_body(data.clone(), &ask("bytes=2-4"))).await,
            (StatusCode::PARTIAL_CONTENT, Some("bytes 2-4/10".into()), b"234".to_vec())
        );
        assert_eq!(
            body(bytes_body(data.clone(), &ask("bytes=-3"))).await,
            (StatusCode::PARTIAL_CONTENT, Some("bytes 7-9/10".into()), b"789".to_vec())
        );
        assert_eq!(body(bytes_body(data, &ask("bytes=20-"))).await.0, StatusCode::RANGE_NOT_SATISFIABLE);
    }

    #[tokio::test]
    async fn each_review_is_a_round_on_its_cut_and_an_agent_marks_it_done() {
        use crate::web::tests as t;
        use std::sync::Arc;
        let (app, d, _) = t::chat_app(t::CHAT_PAGE).await;
        let mut app = Arc::try_unwrap(app).ok().unwrap();
        app.history = Some(Arc::new(crate::history::History::new(&d.path().join(".history")).unwrap()));
        let app = Arc::new(app);
        let (alice, o) = (t::person(&app, "p_1").await, Some("https://pages.example"));
        let token = web::chat_token(&alice);
        let page = d.path().join("2026-11-27-qa");
        // The browser can't choose a round or a cut, or send a comment already done.
        let review = serde_json::json!({"text": "", "review": {"file": "cut.mp4", "round": 7, "cut": "forged",
            "comments": [{"at": 1500, "text": "Slower.", "done": true}, {"text": "Louder."}]}});
        std::fs::write(page.join("cut.mp4"), b"first cut").unwrap();
        let r = t::post_chat(&app, &alice, Some(&token), o, review.clone()).await;
        assert_eq!(r.status(), StatusCode::OK, "{}", t::body(r).await);
        std::fs::write(page.join("cut.mp4"), b"second cut").unwrap();
        assert_eq!(t::post_chat(&app, &alice, Some(&token), o, review).await.status(), StatusCode::OK);
        let chat = app.chat.clone().unwrap();
        let h = chat.history("personal", "2026-11-27-qa");
        let (one, two) = (h[0].review.clone().unwrap(), h[1].review.clone().unwrap());
        assert_eq!((one.round, two.round), (1, 2));
        let first = crate::history::hash(b"first cut");
        assert_eq!(one.cut.as_deref(), Some(first.as_str()));
        assert_eq!(two.cut, Some(crate::history::hash(b"second cut")));
        assert!(one.comments.iter().all(|c| !c.done));
        assert!(h[1].line.as_deref().unwrap().contains(r#"review of "cut.mp4", round 2, 2 comments"#));

        // The agent marks comments done once the reviews have reached it: the newest round's by default.
        let reply = |done: serde_json::Value| fleetlayer_protocol::link::PagesChatServe {
            space: "personal".into(),
            folder: "2026-11-27-qa".into(),
            caller: "review@agents".into(),
            text: Some("Slowed it.".into()),
            done: Some(serde_json::from_value(done).unwrap()),
            untrusted: false,
        };
        let refused = web::agent_chat(&app, reply(serde_json::json!({"comments": [1]}))).await.unwrap_err();
        assert!(refused.message.contains("no review"), "{}", refused.message);
        for _ in 0..2 {
            chat.saw(
                "review@agents",
                crate::chat::Seen { status: "idle".into(), session_id: Some("s-1".into()), since: None, say: None },
            );
            chat.deliver(&app, "personal", "2026-11-27-qa").await;
        }
        assert!(chat.history("personal", "2026-11-27-qa").iter().all(|m| m.state.as_deref() == Some("sent")));
        let a = web::agent_chat(&app, reply(serde_json::json!({"comments": [2]}))).await.unwrap();
        assert_eq!(a["done"], serde_json::json!({"file": "cut.mp4", "round": 2, "comments": [2]}));
        web::agent_chat(&app, reply(serde_json::json!({"comments": [1], "round": 1}))).await.unwrap();
        let bad = web::agent_chat(&app, reply(serde_json::json!({"comments": [3]}))).await.unwrap_err();
        assert!(bad.message.contains("round 2 of cut.mp4 has 2 comments"), "{}", bad.message);
        let bad = web::agent_chat(&app, reply(serde_json::json!({"comments": [1], "round": 5}))).await.unwrap_err();
        assert!(bad.message.contains("no round 5"), "{}", bad.message);
        let h = chat.history("personal", "2026-11-27-qa");
        let done = |i: usize| h[i].review.as_ref().unwrap().comments.iter().map(|c| c.done).collect::<Vec<_>>();
        assert_eq!((done(0), done(1)), (vec![true, false], vec![false, true]));

        // Round 1's cut still plays from the history, to whoever may read the page; nothing else does.
        let cut = t::get(&app, &format!("/_/history/personal/2026-11-27-qa/cut/{first}"), Some(&alice)).await;
        assert_eq!(cut.status(), StatusCode::OK);
        assert_eq!(t::body(cut).await, "first cut");
        let index = crate::history::hash(t::CHAT_PAGE.as_bytes());
        for hash in [index, "ab".repeat(32)] {
            let r = t::get(&app, &format!("/_/history/personal/2026-11-27-qa/cut/{hash}"), Some(&alice)).await;
            assert_eq!(r.status(), StatusCode::NOT_FOUND, "{hash}");
        }
        let r = t::get(&app, &format!("/_/history/personal/2026-11-27-qa/cut/{first}"), None).await;
        assert_ne!(r.status(), StatusCode::OK);
    }

    #[test]
    fn only_a_history_hash_names_a_cut() {
        assert!(is_hash(&"ab".repeat(32)));
        for bad in ["", "AB".repeat(32).as_str(), &"ab".repeat(31), &format!("../{}", "a".repeat(61))] {
            assert!(!is_hash(bad), "{bad}");
        }
    }
}
