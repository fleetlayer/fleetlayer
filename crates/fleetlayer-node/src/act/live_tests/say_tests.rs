//! What a say left in the input box, sent as it stands (Send anyway), retried, sent first by a newer message, and
//! resolved by itself once the box empties (sc-10153).

use super::*;

fn data(e: &RpcError, key: &str) -> String {
    e.data.as_ref().and_then(|d| d[key].as_str()).unwrap_or_default().to_string()
}

#[tokio::test]
async fn send_anyway_presses_enter_on_what_the_box_holds() {
    crate::test_watchdog::watch();
    // Our message with someone's text beside it: Send anyway sends it all, as the person chose.
    let (node, fake, peer, s) = setup(Status::Idle, None, &[screen_with("❯ Hello? and more", "")]).await;
    node.says.set_left("s1", Some("p/m-1"), "Hello?", 0, &[]);
    assert_eq!(send_left(&node, &peer, &s, "p/m-1").await.unwrap(), ("sent", vec![]));
    assert_eq!(keys(&fake), ["key:enter"]);
    assert_eq!(node.says.left("s1"), None);
    assert!(node.says.is_gone("p/m-1"), "never typed again");
    let (_, resolved) = node.says.meta("s1");
    assert_eq!((resolved[0].message_id.as_str(), resolved[0].how.as_str()), ("m-1", "sent"));
    // Nothing of that message left any more.
    assert_eq!(send_left(&node, &peer, &s, "p/m-1").await.unwrap().0, "gone");
    assert_eq!(send_left(&node, &peer, &s, "p/m-9").await.unwrap().0, "nothing");
    assert_eq!(keys(&fake), ["key:enter"]);

    // The box already empty: sent or cleared there, nothing pressed.
    let (node, fake, peer, s) = setup(Status::Idle, None, &[screen_with("❯ ", "")]).await;
    node.says.set_left("s1", Some("p/m-1"), "Hello?", 0, &[]);
    assert_eq!(send_left(&node, &peer, &s, "p/m-1").await.unwrap().0, "gone");
    assert!(keys(&fake).is_empty());
    assert_eq!(node.says.meta("s1").1[0].how, "gone");
}

#[tokio::test]
async fn send_anyway_never_presses_enter_into_a_prompt_or_menu() {
    crate::test_watchdog::watch();
    let (node, fake, peer, s) = setup(Status::Working, None, &[format!("{}{DIALOG}", working("❯ Hello?"))]).await;
    node.says.set_left("s1", Some("p/m-1"), "Hello?", 0, &[]);
    let e = send_left(&node, &peer, &s, "p/m-1").await.unwrap_err();
    assert!(matches!(data(&e, "reason").as_str(), "menu" | "prompt"), "{e:?}");
    assert!(keys(&fake).is_empty());
    assert!(node.says.left("s1").is_some(), "still held");
}

/// Nathan's case (6 Dec 2026): only the first paragraph went in, as a pill, and the say stopped. Its retry takes that
/// pill out and types the whole message again.
#[tokio::test]
async fn a_retry_of_a_half_typed_message_types_it_again_in_full() {
    crate::test_watchdog::watch();
    let first = "a paragraph long enough to be collapsed ".repeat(8);
    let first = first.trim();
    let text = format!("{first}\n\nand the rest");
    let (node, fake, peer, s) = setup(
        Status::Idle,
        None,
        &[
            screen_with("❯ [Pasted text #4]", ""),
            screen_with("❯ ", ""),
            screen_with("❯ ", ""),
            screen_with("❯ [Pasted text #5]", ""),
            screen_with("❯ [Pasted text #5][Pasted text #6 +2 lines]", ""),
        ],
    )
    .await;
    node.says.set_left("s1", Some("p/m-1"), &text, 0, &[]);
    node.says.set_shown("s1", Some("[Pasted text #4]"), false);
    say_into(&node, &peer, &s, &text, Some("p/m-1"), true, soon(), &[]).await.unwrap();
    assert_eq!(keys(&fake), [back(1), format!("text:{first}"), "paste:\n\nand the rest".into(), "key:enter".into()]);
    assert_eq!(node.says.left("s1"), None);
}

/// A pill the say read back when it was left is still exactly ours: a retry presses Enter on it.
#[tokio::test]
async fn a_retry_finishes_a_whole_message_shown_as_pills() {
    crate::test_watchdog::watch();
    let line = "[Pasted text #4][Pasted text #5 +2 lines]";
    let (node, fake, peer, s) = setup(Status::Idle, None, &[screen_with(&format!("❯ {line}"), "")]).await;
    node.says.set_left("s1", Some("p/m-1"), "long\n\nmessage", 0, &[]);
    node.says.set_shown("s1", Some(line), true);
    say_into(&node, &peer, &s, "long\n\nmessage", Some("p/m-1"), true, soon(), &[]).await.unwrap();
    assert_eq!(keys(&fake), ["key:enter"]);
    // A pill with another number is someone's own paste: not ours.
    let (node, fake, peer, s) = setup(Status::Idle, None, &[screen_with("❯ [Pasted text #9]", "")]).await;
    node.says.set_left("s1", Some("p/m-1"), "long\n\nmessage", 0, &[]);
    node.says.set_shown("s1", Some(line), true);
    let e = say_into(&node, &peer, &s, "long\n\nmessage", Some("p/m-1"), true, soon(), &[]).await.unwrap_err();
    assert_eq!(data(&e, "typed"), "left");
    let e = say_into(&node, &peer, &s, "next", Some("p/m-2"), true, soon(), &[]).await.unwrap_err();
    assert_eq!(data(&e, "reason"), "earlier_left");
    assert!(keys(&fake).is_empty());
}

/// The input round resolves a held message once the box empties: sent when the session took a person's turn since,
/// gone when it didn't (cleared there). Its meta says so, for the person's device.
#[tokio::test]
async fn a_held_message_resolves_by_itself_once_the_box_empties() {
    crate::test_watchdog::watch();
    let (node, _fake, peer, s) = setup(Status::Idle, None, &[screen_with("❯ Hello?", "")]).await;
    node.says.set_left("s1", Some("p/m-1"), "Hello?", 0, &[]);
    crate::input::read_session(&node, &s, &peer).await;
    let s = node.registry.get("s1").await.unwrap();
    assert_eq!(s.meta.left_says.as_ref().map(|l| l[0].message_id.as_str()), Some("m-1"), "held, shown as held");
    assert_eq!(s.meta.resolved_says, None);

    // Someone pressed Enter in the terminal: the box is empty and a person's turn began after it was left.
    let (node, fake, peer, _s) = setup(Status::Idle, None, &[screen_with("❯ ", "")]).await;
    node.says.set_left("s1", Some("p/m-1"), "Hello?", 0, &[]);
    let turn = ext::Turn {
        cause: ext::TurnCause::Person,
        at: jiff::Timestamp::now() + jiff::SignedDuration::from_secs(1),
        from: None,
        detail: Some("typed".into()),
    };
    set(&node, SessionMeta { status: Some(Status::Working), turn: Some(turn), ..Default::default() }).await;
    set(&node, SessionMeta { status: Some(Status::Idle), ..Default::default() }).await;
    let s = node.registry.get("s1").await.unwrap();
    crate::input::read_session(&node, &s, &peer).await;
    let s = node.registry.get("s1").await.unwrap();
    assert_eq!(s.meta.left_says, None);
    assert_eq!(s.meta.resolved_says.as_ref().map(|r| r[0].how.as_str()), Some("sent"));
    assert!(keys(&fake).is_empty());

    // Cleared there, no turn: gone.
    let (node, _fake, peer, s) = setup(Status::Idle, None, &[screen_with("❯ ", "")]).await;
    node.says.set_left("s1", Some("p/m-1"), "Hello?", 0, &[]);
    crate::input::read_session(&node, &s, &peer).await;
    let s = node.registry.get("s1").await.unwrap();
    assert_eq!(s.meta.resolved_says.as_ref().map(|r| r[0].how.as_str()), Some("gone"));
}
