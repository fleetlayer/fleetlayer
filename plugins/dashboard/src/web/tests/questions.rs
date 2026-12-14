//! Questions' Dismiss and an answer's note (questions outlive their sessions), apart from `web.rs`'s other tests for
//! its length.

use super::*;

/// Dismiss posts the dismissal to form-answer as the person, with no answers and whatever version the card showed;
/// the card then goes. A taken answer's note from the control plane (its session had ended and
/// was resumed with it) is said to the person: in the JSON the page's script reads, and in the flash without script.
#[tokio::test]
async fn dismiss_goes_as_a_dismissal_and_an_answers_note_is_said() {
    let (app, sam, csrf, seen) = signed_in_person("delegate").await;
    let page = get_page(&app, "/needs-you?item=laptop%2Fs1%2Fq_1%2F2", &sam).await;
    assert!(page.contains(r#"name="dismiss" value="1""#), "{page}");

    let r = post_form(&app, "/_/questions/laptop/s1/q_1", &sam, format!("csrf={csrf}&version=1&dismiss=1")).await;
    assert!(r.headers()[header::LOCATION].to_str().unwrap().contains("msg=Dismissed"), "{:?}", r.headers());
    assert!(
        seen.lock().unwrap().contains(&("form s1@laptop q_1 v2 null dismiss".into(), Some("p_sam".into()))),
        "no answers, as Sam: {:?}",
        seen.lock().unwrap()
    );
    let page = get_page(&app, "/needs-you", &sam).await;
    assert!(!page.contains(r#"action="/_/questions/laptop/s1/q_1""#), "{page}");

    // Someone else's question isn't Sam's to dismiss either.
    let before = seen.lock().unwrap().len();
    let r = post_form(&app, "/_/questions/laptop/s1/q_kim", &sam, format!("csrf={csrf}&version=1&dismiss=1")).await;
    assert!(r.headers()[header::LOCATION].to_str().unwrap().contains("someone+else"), "{:?}", r.headers());
    assert_eq!(seen.lock().unwrap().len(), before);

    let req = Request::post("/_/questions/laptop/s1/q_1")
        .header(header::COOKIE, &sam)
        .header(header::ACCEPT, "application/json")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(header::REFERER, "https://d.example/needs-you")
        .body(Body::from(format!("csrf={csrf}&version=2&q0=0")))
        .unwrap();
    let r = router(app.clone()).oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v: Value = serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).unwrap();
    let note = "Its session had ended: answering resumed it (api-tab), with your answer as its first message.";
    assert_eq!((v["ok"].as_bool(), v["note"].as_str()), (Some(true), Some(note)), "{v}");
    let r = post_form(&app, "/_/questions/laptop/s1/q_1", &sam, format!("csrf={csrf}&version=2&q0=0")).await;
    assert!(r.headers()[header::LOCATION].to_str().unwrap().contains("msg=Its+session+had+ended"), "{:?}", r.headers());
}

/// Every page says where its time went (Nathan, 9 Dec 2026: Needs you took 5-10 s), the page's own reads and its
/// drawing apart from the snapshot, so a slow page's log line points at the step that was slow.
#[tokio::test]
async fn a_page_says_where_its_time_went() {
    let app = demo();
    for path in ["/needs-you", "/", "/needs-you?fragment=1"] {
        let (status, headers, _) = get(&app, path, None).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        let timing = headers.get("server-timing").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
        for step in ["auth;dur=", "snapshot;desc=", "reads;dur=", "draw;dur=", "total;dur="] {
            assert!(timing.contains(step), "{path}: {timing}");
        }
    }
}

/// Typing an answer is passed to the control plane as the person, question and session named, no words; a stale page
/// (wrong csrf) sends nothing (sc-12196).
#[tokio::test]
async fn typing_an_answer_is_passed_on_with_no_words() {
    let (app, sam, csrf, seen) = signed_in_person("delegate").await;
    let r = post_form(&app, "/_/questions/laptop/s1/q_1/typing", &sam, format!("csrf={csrf}")).await;
    assert_eq!(r.status(), StatusCode::NO_CONTENT);
    assert!(
        seen.lock().unwrap().contains(&("typing s1@laptop q_1".into(), Some("p_sam".into()))),
        "{:?}",
        seen.lock().unwrap()
    );
    let before = seen.lock().unwrap().len();
    let r = post_form(&app, "/_/questions/laptop/s1/q_1/typing", &sam, "csrf=stale".to_string()).await;
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    assert_eq!(seen.lock().unwrap().len(), before);
}
