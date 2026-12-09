//! Approving with one passkey touch (Nathan, 9 Dec 2026), apart from `web.rs`'s other tests for its length.

use super::*;

/// One touch (Nathan, 9 Dec 2026): coming back from the passkey page with the key only the person's own Approve
/// link carries approves at once and returns to Needs you; a confirm link from anywhere else approves nothing.
#[tokio::test]
async fn the_passkey_alone_approves_when_it_comes_back_from_the_persons_own_approve() {
    let (app, cookie, csrf, seen) = signed_in_person("delegate").await;
    let k = crate::web::approve::approve_key(&csrf, "ap_win");
    let (_, _, page) = get(&app, "/needs-you?item=approval%2Fap_win", Some(&cookie)).await;
    assert!(page.contains(&format!("%2Fconfirm%3Fk%3D{k}")), "Needs you's link carries it: {page}");
    // Cross-site, without the cookie: the round through a page here keeps the key.
    let (_, _, body) = get(&app, &format!("/_/approvals/ap_win/confirm?k={k}"), None).await;
    assert!(body.contains(&format!("again=1&amp;k={k}")) || body.contains(&format!("again=1&k={k}")), "{body}");
    // Any other key, or none: the page to approve from, nothing approved.
    let wrong = format!("/_/approvals/ap_win/confirm?again=1&k={}", "0".repeat(32));
    let (status, _, body) = get(&app, &wrong, Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Open the window"), "{body}");
    assert!(seen.lock().unwrap().is_empty(), "nothing approved");
    let (status, h, _) = get(&app, &format!("/_/approvals/ap_win/confirm?again=1&k={k}"), Some(&cookie)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(h[header::LOCATION].to_str().unwrap().starts_with("/needs-you?"), "{:?}", h[header::LOCATION]);
    assert_eq!(seen.lock().unwrap().last().cloned(), Some(("ap_win".to_string(), Some("p_sam".to_string()))));
    // Another person's key for the same request isn't this one's.
    assert_ne!(crate::web::approve::approve_key("another-session", "ap_win"), k);
}
