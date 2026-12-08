//! Sessions' Models tab and Change settings panel (Nathan's round 1 choice, 8 Dec 2026; sc-10676), apart from
//! `web.rs`'s other tests for its length.

use super::*;

/// The Models tab counts the sessions on each model beside each account's allowance; the Change settings panel opens
/// from the Sessions page (and with a model's sessions ticked, from the Models tab), stays open through the live view's
/// address, and changes the ticked sessions' model, saying what happened with the right kind of notice. Usage only
/// points to it.
#[tokio::test]
async fn sessions_count_per_model_and_change_settings_for_the_ticked_ones() {
    let app = Arc::new(App::new(
        Source::Demo(crate::demo::Demo::new()),
        Auth::open(),
        Some("http://127.0.0.1:7690".into()),
        vec![],
    ));
    let (_, _, usage) = get(&app, "/usage", None).await;
    assert!(!usage.contains(r#"id="model-opus""#) && usage.contains(r#"href="/sessions?tab=models""#), "{usage}");
    let (_, _, models) = get(&app, "/sessions?tab=models", None).await;
    assert!(models.contains(r#"id="model-opus""#) && models.contains("Opus 5.5"), "{models}");
    assert!(models.contains(r#"data-refresh="/sessions?fragment=1&amp;tab=models""#), "the live view stays on the tab");
    let (_, _, list) = get(&app, "/sessions", None).await;
    assert!(list.contains(r#"href="/sessions?settings=1""#) && !list.contains(r#"id="settings""#), "{list}");
    assert!(list.contains(r#"<span class="tag" title="claude">Fable 5.2</span>"#), "each row says its model: {list}");
    // A Codex session says its model when it reports one, else "Codex", never the lower-case harness id.
    assert!(list.contains(r#"<span class="tag" title="codex">GPT-6 Astra</span>"#), "{list}");
    assert!(
        list.contains(r#"<span class="tag">Codex</span>"#) && !list.contains(r#"<span class="tag">codex</span>"#),
        "{list}"
    );
    let (_, _, open) = get(&app, "/sessions?settings=1&model=opus", None).await;
    assert!(open.contains(r#"action="/_/sessions/settings""#) && open.contains(r#"data-label="Fable""#), "{open}");
    assert!(open.contains(r#"value="workers/d1f0" checked"#), "the Opus sessions come ticked: {open}");
    assert!(open.contains("settings=1&amp;model=opus"), "the live view keeps the panel open: {open}");
    let to = |r: Response| {
        let l = r.headers()[header::LOCATION].to_str().unwrap().to_string();
        percent_decode(&l)
    };
    let l =
        to(post_public(&app, "/_/sessions/settings", "csrf=demo&model=fable&s=workers%2Fd1f0&s=workers%2Fa7c2", None)
            .await);
    assert!(l.starts_with("/sessions?msg=Moved 2 sessions to Fable."), "{l}");
    // Nothing ticked, everything at Keep, a model nothing offers: the panel stays open to put it right.
    let l = to(post_public(&app, "/_/sessions/settings", "csrf=demo&model=fable", None).await);
    assert!(l.starts_with("/sessions?settings=1&err=Nothing changed: tick"), "{l}");
    let l = to(post_public(&app, "/_/sessions/settings", "csrf=demo&model=&s=workers%2Fd1f0", None).await);
    assert!(l.starts_with("/sessions?settings=1&err=Nothing changed: every setting"), "{l}");
    let l = to(post_public(&app, "/_/sessions/settings", "csrf=demo&model=gpt&s=workers%2Fd1f0", None).await);
    assert!(l.starts_with("/sessions?settings=1&err=Nothing changed: none"), "{l}");
    let r = post_public(&app, "/_/sessions/settings", "csrf=nope&model=fable&s=workers%2Fd1f0", None).await;
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
}

fn percent_decode(s: &str) -> String {
    let (mut out, mut bytes) = (Vec::new(), s.bytes());
    while let Some(b) = bytes.next() {
        match b {
            b'%' => {
                let hex = [bytes.next().unwrap(), bytes.next().unwrap()];
                out.push(u8::from_str_radix(std::str::from_utf8(&hex).unwrap(), 16).unwrap());
            }
            b'+' => out.push(b' '),
            b => out.push(b),
        }
    }
    String::from_utf8(out).unwrap()
}
