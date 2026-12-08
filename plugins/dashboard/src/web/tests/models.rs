//! Usage, Models (sc-10676), apart from `web.rs`'s other tests for its length.

use super::*;

/// Usage, Models (sc-10676): the sessions on each model with each account's allowance for it, and a form that
/// moves the ticked sessions, or all on a model, saying what happened with the right kind of notice.
#[tokio::test]
async fn the_usage_page_counts_sessions_per_model_and_moves_them() {
    let app = Arc::new(App::new(
        Source::Demo(crate::demo::Demo::new()),
        Auth::open(),
        Some("http://127.0.0.1:7690".into()),
        vec![],
    ));
    let (_, _, page) = get(&app, "/usage", None).await;
    assert!(page.contains(r#"id="model-opus""#) && page.contains("Opus 5.5"), "{page}");
    assert!(page.contains(r#"action="/_/models/move""#) && page.contains(r#"<option value="fable">Fable</option>"#));
    assert!(!page.contains(r#"<option value="opus">Opus</option>"#), "never offers the model they're on");
    // The live view keeps the form open, ticks and all, across refreshes while it is open.
    assert!(page.contains(r#"<details class="fold model-move" data-keep="model-move/opus">"#), "{page}");
    let to = |r: Response| {
        let l = r.headers()[header::LOCATION].to_str().unwrap().to_string();
        percent_decode(&l)
    };
    // All on Opus.
    let r = post_public(&app, "/_/models/move", "csrf=demo&from=opus&model=fable&all=opus", None).await;
    let l = to(r);
    assert!(l.starts_with("/usage?msg=Moved ") && l.contains(" sessions to Fable.") && l.ends_with("#models"), "{l}");
    // Nothing ticked, a model nothing offers, a wrong token.
    let l = to(post_public(&app, "/_/models/move", "csrf=demo&from=opus&model=fable", None).await);
    assert!(l.starts_with("/usage?err=Nothing moved"), "{l}");
    let l = to(post_public(&app, "/_/models/move", "csrf=demo&from=opus&model=gpt&all=opus", None).await);
    assert!(l.starts_with("/usage?err=Nothing moved"), "{l}");
    let r = post_public(&app, "/_/models/move", "csrf=nope&from=opus&model=fable&all=opus", None).await;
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
