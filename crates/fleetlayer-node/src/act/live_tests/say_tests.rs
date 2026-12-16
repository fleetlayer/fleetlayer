//! What a say left in the input box, sent as it stands (Send anyway), retried, sent first by a newer message, and
//! resolved by itself once the box empties (sc-10153).

use super::*;

/// The node typed `text` for nathan as message `id`, and saw it in Claude Code's queue, which then emptied.
async fn said_and_queued(node: &Node, text: &str, id: &str) {
    node.registry.note_said("s1", text, text, "person:nathan", Some(id));
    let q = QueuedMessage { text: text.into(), at: jiff::Timestamp::now(), from: None, message_id: None };
    set(node, SessionMeta { queued: Some(vec![q]), ..Default::default() }).await;
    set(node, SessionMeta { queued: Some(vec![]), ..Default::default() }).await;
}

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

/// Nathan's case (6 Dec 2026): only the first paragraph went in, as a pill, and the say stopped. Its retry empties the
/// box (ctrl+u) and types the whole message again.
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
    assert_eq!(
        keys(&fake),
        ["key:ctrl+u".to_string(), format!("text:{first}"), "paste:\n\nand the rest".into(), "key:enter".into()]
    );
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

/// Nathan's case (7 Dec 2026, sc-10445): his long message went in, Claude Code queued it, then put it back in the
/// input box unanswered (`Not sent[Pasted text #11 +3 lines]`), and nothing noticed. The input round now holds it as his
/// message, so his phone offers Send anyway, which enters it.
#[tokio::test]
async fn a_say_claude_code_puts_back_is_held_and_send_anyway_enters_it() {
    crate::test_watchdog::watch();
    let text = "Not sent\n\nthe long message\nhe copied out";
    let line = "❯ Not sent[Pasted text #11 +3 lines]";
    let (node, fake, peer, s) = setup(Status::Idle, None, &[screen_with(line, ""), screen_with(line, "")]).await;
    said_and_queued(&node, text, "nathan/m-1").await;
    crate::input::read_session(&node, &s, &peer).await;
    let s = node.registry.get("s1").await.unwrap();
    assert_eq!(s.meta.left_says.as_ref().map(|l| l[0].message_id.as_str()), Some("m-1"), "held, shown as held");
    assert!(node.says.left("s1").unwrap().restored);
    assert!(keys(&fake).is_empty(), "nothing pressed by itself");
    assert_eq!(send_left(&node, &peer, &s, "nathan/m-1").await.unwrap(), ("sent", vec![]));
    assert_eq!(keys(&fake), ["key:enter"]);
    assert_eq!(node.says.meta("s1").1[0].how, "sent");
}

/// A retry of the message put back presses Enter on it; a newer message never sends it first (the put-back may have
/// been someone's Esc in the terminal): it's refused as `earlier_left`, with nothing typed.
#[tokio::test]
async fn a_put_back_message_goes_on_its_own_retry_never_ahead_of_a_newer_one() {
    crate::test_watchdog::watch();
    let line = "❯ fix the share sheet";
    let (node, fake, peer, s) = setup(Status::Idle, None, &[screen_with(line, ""), screen_with(line, "")]).await;
    said_and_queued(&node, "fix the share sheet", "nathan/m-1").await;
    crate::input::read_session(&node, &s, &peer).await;
    let e = say_into(&node, &peer, &s, "and the footer", Some("nathan/m-2"), true, soon(), &[]).await.unwrap_err();
    assert_eq!((data(&e, "reason"), data(&e, "typed")), ("earlier_left".into(), "none".into()));
    assert!(keys(&fake).is_empty());
    let (node, fake, peer, s) = setup(Status::Idle, None, &[screen_with(line, ""), screen_with(line, "")]).await;
    said_and_queued(&node, "fix the share sheet", "nathan/m-1").await;
    crate::input::read_session(&node, &s, &peer).await;
    say_into(&node, &peer, &s, "fix the share sheet", Some("nathan/m-1"), true, soon(), &[]).await.unwrap();
    assert_eq!(keys(&fake), ["key:enter"]);
}

/// What the input round never claims: text someone typed in the terminal, a pill alone (anyone's paste could be one),
/// a message the node didn't type for a person, one it never saw queued (an answered say recalled with Up in the
/// terminal), while it works, or over what a say already left there.
#[tokio::test]
async fn text_typed_in_the_terminal_is_never_claimed() {
    crate::test_watchdog::watch();
    let long = "a paragraph long enough to be collapsed ".repeat(8);
    let sheet = "fix the share sheet";
    for (status, line, said, from, queued) in [
        (Status::Idle, "❯ my own draft", sheet, "person:nathan", true),
        (Status::Idle, "❯ fix the share sheet please", sheet, "person:nathan", true),
        (Status::Idle, "❯ [Pasted text #3]", long.trim(), "person:nathan", true),
        (Status::Idle, "❯ Not sent[Pasted text #11 +9 lines]", "Not sent\n\nthe message", "person:nathan", true),
        (Status::Idle, "❯ fix the share sheet", sheet, "person:nathan", false),
        (Status::Idle, "❯ fix the share sheet", sheet, "session:ci@laptop", true),
        (Status::Working, "❯ fix the share sheet", sheet, "person:nathan", true),
    ] {
        let (node, fake, peer, _) = setup(status, None, &[screen_with(line, "")]).await;
        node.registry.note_said("s1", said, said, from, Some("nathan/m-1"));
        if queued {
            let q = QueuedMessage { text: said.into(), at: jiff::Timestamp::now(), from: None, message_id: None };
            set(&node, SessionMeta { queued: Some(vec![q]), ..Default::default() }).await;
            set(&node, SessionMeta { status: Some(status), queued: Some(vec![]), ..Default::default() }).await;
        }
        let s = node.registry.get("s1").await.unwrap();
        crate::input::read_session(&node, &s, &peer).await;
        assert_eq!(node.says.left("s1"), None, "{line} from {from}, queued {queued}");
        assert!(keys(&fake).is_empty());
    }
    // A message found gone once isn't claimed again, nor is what a say left replaced.
    let (node, _fake, peer, s) = setup(Status::Idle, None, &[screen_with("❯ fix the share sheet", "")]).await;
    said_and_queued(&node, sheet, "nathan/m-1").await;
    node.says.set_gone("nathan/m-1");
    crate::input::read_session(&node, &s, &peer).await;
    assert_eq!(node.says.left("s1"), None);
    node.says.set_left("s1", Some("nathan/m-2"), sheet, 0, &[]);
    crate::input::read_session(&node, &s, &peer).await;
    assert_eq!(node.says.left("s1").unwrap().id.as_deref(), Some("nathan/m-2"));
}

/// A stop clears only the stopped turn's own message (it's in the transcript, and the stop meant to drop it): the
/// newest of the person's says that wasn't queued behind it. Any other message of theirs put back (one queued behind
/// the turn, an older one) may be unanswered and nowhere else: held for them, never cleared. So is any, when what was
/// queued isn't known.
#[tokio::test]
async fn a_stop_never_clears_a_queued_message_it_put_back() {
    crate::test_watchdog::watch();
    let idle = |input: &str| screen_with(input, "");
    let queued = |text: &str| QueuedMessage {
        text: text.into(),
        at: jiff::Timestamp::now(),
        from: Some("person:nathan".into()),
        message_id: Some("m-2".into()),
    };
    let sheet = "fix the share sheet";
    // (what was queued at the stop, what comes back, which message is held)
    for (q, back, held) in [
        (Some(vec![queued("and the footer")]), "and the footer", "nathan/m-2"),
        (None, "and the footer", "nathan/m-2"),
        (Some(vec![]), "an older one", "nathan/m-0"),
    ] {
        let line = format!("❯ {back}");
        let (node, fake, peer, s) = setup(Status::Working, q, &[working("❯ "), idle(&line), idle(&line)]).await;
        node.registry.note_said("s1", "an older one", "an older one", "person:nathan", Some("nathan/m-0"));
        node.registry.note_said("s1", sheet, sheet, "person:nathan", Some("nathan/m-1"));
        node.registry.note_said("s1", "and the footer", "and the footer", "person:nathan", Some("nathan/m-2"));
        *fake.on_key.lock().unwrap() =
            Some(Box::new(|_| Some(SessionMeta { status: Some(Status::Idle), ..Default::default() })));
        assert!(interrupt(&node, &peer, &roles(), &s).await.unwrap());
        assert_eq!(keys(&fake), ["key:esc"], "never ctrl+l ({back})");
        let l = node.says.left("s1").expect("held");
        assert_eq!((l.id.as_deref(), l.restored), (Some(held), true));
    }
}

/// Nathan, 17 Dec 2026 (sc-13270): "send anyway button is supposed to literally JUST press enter". Whatever went in
/// goes as it stands, even only part of the message: its words without the picture, or Claude Code's pill for a long
/// line with the rest typed after it.
#[tokio::test]
async fn send_anyway_only_presses_enter_whatever_part_went_in() {
    crate::test_watchdog::watch();
    let paths = [std::path::PathBuf::from("/inbox/s1/a-1.jpg")];
    let words = "Did it not get my message?";
    let (node, fake, peer, s) = setup(Status::Idle, None, &[screen_with(&format!("❯ {words}"), "")]).await;
    node.says.set_left("s1", Some("p/m-1"), &format!("{words}\nPicture:"), 1, &[]);
    node.says.set_paths("s1", &paths);
    node.says.set_shown("s1", Some(words), false);
    assert_eq!(send_left(&node, &peer, &s, "p/m-1").await.unwrap().0, "sent");
    assert_eq!(keys(&fake), ["key:enter"]);
    assert_eq!(node.says.left("s1"), None);

    let text = format!("{} to a corner and then click the pile of leaves", "a long first part of it ".repeat(12));
    let shown = "[Pasted text #10]to a corner and then click the pile of leaves";
    let (node, fake, peer, s) = setup(Status::Idle, None, &[screen_with(&format!("❯ {shown}"), "")]).await;
    node.says.set_left("s1", Some("p/m-2"), &text, 2, &[]);
    assert_eq!(send_left(&node, &peer, &s, "p/m-2").await.unwrap().0, "sent");
    assert_eq!(keys(&fake), ["key:enter"]);
}

/// The four buttons against Claude Code's folded paste: a long line shown as a pill with the rest of it typed after
/// it (sc-13270, Nathan's message on 17 Dec 2026). The say itself presses Enter on it; a Retry of one left that way
/// empties the box and types it again; Delete empties it; Clear is in `clear_input_empties_the_line_for_the_person`.
#[tokio::test]
async fn a_folded_paste_is_sent_retried_and_deleted() {
    crate::test_watchdog::watch();
    let text = format!("{} to a corner and then click the pile of leaves", "a long first part of it ".repeat(12));
    let shown = "[Pasted text #10]to a corner and then click the pile of leaves";
    let (node, fake, peer, s) =
        setup(Status::Idle, None, &[screen_with("❯ ", ""), screen_with(&format!("❯ {shown}"), "")]).await;
    say_into(&node, &peer, &s, &text, Some("p/m-1"), true, soon(), &[]).await.unwrap();
    assert_eq!(keys(&fake), [format!("text:{text}"), "key:enter".into()]);

    // Retry: left as the box read it, then taken out with ctrl+u and typed again.
    let (node, fake, peer, s) = setup(
        Status::Idle,
        None,
        &[
            screen_with(&format!("❯ {shown}"), ""),
            screen_with("❯ ", ""),
            screen_with("❯ ", ""),
            screen_with("❯ [Pasted text #11]", ""),
        ],
    )
    .await;
    node.says.set_left("s1", Some("p/m-1"), &text, 0, &[]);
    node.says.set_shown("s1", Some(shown), false);
    say_into(&node, &peer, &s, &text, Some("p/m-1"), true, soon(), &[]).await.unwrap();
    assert_eq!(keys(&fake), ["key:ctrl+u".to_string(), format!("text:{text}"), "key:enter".into()]);

    // Delete: the same leftover comes out with ctrl+u.
    let (node, fake, peer, s) =
        setup(Status::Idle, None, &[screen_with(&format!("❯ {shown}"), ""), screen_with("❯ ", "")]).await;
    node.says.set_left("s1", Some("p/m-1"), &text, 0, &[]);
    node.says.set_shown("s1", Some(shown), false);
    assert_eq!(withdraw(&node, &peer, &s, "p/m-1").await.unwrap().0, "withdrawn");
    assert_eq!(keys(&fake), ["key:ctrl+u"]);
    assert!(node.says.left("s1").is_none() && node.says.is_gone("p/m-1"));
}
