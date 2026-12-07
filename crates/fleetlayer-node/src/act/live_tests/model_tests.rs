//! A model change (`act/model.rs`), against screens as Claude Code 2.1.337 drew them on a scratch session
//! (7 Dec 2026).

use super::*;
use crate::act::model::{Picker, read_picker, set_model};

const ROWS: [(&str, &str, &str); 5] = [
    ("Default (recommended)", "Opus 5.5", "Best for everyday, complex tasks"),
    ("Opus", "Opus 5.5", "Best for everyday, complex tasks"),
    ("Fable", "Fable 5.2", "Most capable for your hardest and longest-running tasks"),
    ("Sonnet", "Sonnet 5.5", "Efficient for routine tasks"),
    ("Haiku", "Haiku 5.5", "Fastest for quick answers"),
];
const SESSION_ONLY: &str = "  ↑/↓ to navigate · s to use this session only · Enter to save · Esc to cancel";

/// The model menu with its cursor on row `cursor` and the session on row `current`, under `footer`.
fn menu_with(cursor: usize, current: usize, footer: &str) -> String {
    let mut o = format!("✻ Cooked for 1s\n{}\n  Select model\n", "▔".repeat(60));
    o.push_str("  Your pick is the default for new sessions. For other models, use --model.\n");
    for (i, (label, name, about)) in ROWS.iter().enumerate() {
        let mark = if i == cursor { "❯" } else { " " };
        let label = if i == current { format!("{label} ✔") } else { label.to_string() };
        o.push_str(&format!("  {mark} {}. {label:<22} {name} · {about}\n", i + 1));
    }
    o.push_str("  ◐ Medium effort (default) ←/→ to adjust\n  Use /fast to turn on fast mode (Opus 5.5).\n");
    o.push_str(footer);
    o.push('\n');
    o
}
fn menu(cursor: usize, current: usize) -> String {
    menu_with(cursor, current, SESSION_ONLY)
}
fn confirm(name: &str) -> String {
    format!(
        "{}\n  Switch model?\n  Your next response will be slower and use more tokens\n  This conversation is cached \
         for the current model. Switching to {name} means the full history gets re-read.\n  ❯ 1. Yes, switch to \
         {name}\n    2. No, go back\n  Enter to confirm · Esc to cancel\n",
        "▔".repeat(60)
    )
}
/// Back at the prompt, with what `/model` printed above it.
fn switched(name: &str) -> String {
    let rule = "─".repeat(60);
    format!(
        "❯ /model\n  ⎿  Set model to {name} for this session only\n{rule} review ─\n❯ \n{rule}\n  ⏵⏵ bypass permissions on\n"
    )
}
fn idle(input: &str) -> String {
    screen_with(input, "")
}

#[test]
fn the_model_menu_reads_with_its_rows_its_cursor_and_its_session_only_key() {
    let p = read_picker(&menu(2, 2)).unwrap();
    assert_eq!(p.rows.len(), 5);
    assert_eq!((p.cursor, p.session_only), (2, true));
    let fable = &p.rows[2];
    assert_eq!((fable.label.as_str(), fable.name.as_str(), fable.current), ("Fable", "Fable 5.2", true));
    assert_eq!((p.rows[0].label.as_str(), p.rows[0].current), ("Default (recommended)", false));
    // Wrapped in a pane's frame, as a session manager may hand it over.
    let framed: String = menu(4, 1).lines().map(|l| format!("  {l}\n")).collect();
    let p: Picker = read_picker(&framed).unwrap();
    assert_eq!((p.cursor, p.rows[1].current, p.rows[4].name.as_str()), (4, true, "Haiku 5.5"));
    // A menu from before the key existed, and screens that aren't the menu.
    assert!(!read_picker(&menu_with(1, 1, "  Enter to confirm · Esc to cancel")).unwrap().session_only);
    assert!(read_picker(&confirm("Opus 5.5")).is_none());
    assert!(read_picker(&idle("❯ ")).is_none());
    assert!(read_picker(DIALOG).is_none());
    // It's a menu to everything else that types: nothing lands in it by accident.
    assert!(menu_showing(&menu(2, 2)) && menu_showing(&confirm("Opus 5.5")));
    // And never a permission prompt or a question for the person's phone.
    assert!(read_dialog(&menu(2, 2)).is_none() && read_question_form(&menu(2, 2)).is_none());
    assert!(read_dialog(&confirm("Opus 5.5")).is_none() && read_question_form(&confirm("Opus 5.5")).is_none());
}

/// Idle on Fable, moved to Opus: `/model`, up one row, `s` (this session only, never Enter, which would save Opus as
/// the default for every new session), then Enter on Claude Code's own "Switch model?".
#[tokio::test]
async fn a_model_change_picks_this_session_only_and_confirms_the_switch() {
    crate::test_watchdog::watch();
    let screens = [idle("❯ "), idle("❯ /model"), menu(2, 2), menu(1, 2), confirm("Opus 5.5"), switched("Opus 5.5")];
    let (node, fake, peer, s) = setup(Status::Idle, Some(vec![]), &screens).await;
    let (changed, model) = set_model(&node, &peer, &roles(), &s, "opus", soon()).await.unwrap();
    assert!(changed);
    assert_eq!((model.name.as_str(), model.value.as_deref(), model.id), ("Opus 5.5", Some("opus"), None));
    assert_eq!(keys(&fake), ["text:/model", "key:enter", "key:up", "text:s", "key:enter"]);
}

/// While it works, Claude Code opens the menu too and asks nothing when its cache is cold; what it did shows for a
/// moment beside the reply. Two rows down, so two presses.
#[tokio::test]
async fn a_model_change_goes_in_while_the_session_works() {
    crate::test_watchdog::watch();
    let done = working("Set model to Haiku 5.5 for this session only\n❯ ");
    let screens = [working("❯ "), working("❯ /model"), menu(2, 2), menu(4, 2), done];
    let (node, fake, peer, s) = setup(Status::Working, Some(vec![]), &screens).await;
    let (changed, model) = set_model(&node, &peer, &roles(), &s, "Haiku", soon()).await.unwrap();
    assert!(changed);
    assert_eq!((model.name.as_str(), model.value.as_deref()), ("Haiku 5.5", Some("haiku")));
    assert_eq!(keys(&fake), ["text:/model", "key:enter", "key:down", "key:down", "text:s"]);
}

/// Already on it: the menu is closed again and nothing is chosen. Its ID comes from what its harness plugin reported.
#[tokio::test]
async fn the_model_its_already_on_changes_nothing() {
    crate::test_watchdog::watch();
    let screens = [idle("❯ "), idle("❯ /model"), menu(2, 2), menu(2, 2), idle("❯ ")];
    let (node, fake, peer, _) = setup(Status::Idle, Some(vec![]), &screens).await;
    let on = ext::SessionModel {
        name: "Fable 5.2".into(),
        id: Some("claude-fable-5-2".into()),
        value: Some("fable".into()),
    };
    set(&node, SessionMeta { model: Some(on.clone()), ..Default::default() }).await;
    let s = node.registry.get("s1").await.unwrap();
    let (changed, model) = set_model(&node, &peer, &roles(), &s, "fable", soon()).await.unwrap();
    assert!(!changed);
    assert_eq!(model, on);
    assert_eq!(keys(&fake), ["text:/model", "key:enter", "key:esc"]);
}

/// Whatever stops it after the menu opened closes the menu and chooses nothing: a menu without the session-only key
/// (Enter there would change the person's default), and one that doesn't list the model.
#[tokio::test]
async fn a_menu_it_cant_use_safely_is_closed_with_the_model_left_as_it_is() {
    crate::test_watchdog::watch();
    let old = menu_with(2, 2, "  Enter to confirm · Esc to cancel");
    let screens = [idle("❯ "), idle("❯ /model"), old.clone(), old, idle("❯ ")];
    let (node, fake, peer, s) = setup(Status::Idle, Some(vec![]), &screens).await;
    let e = set_model(&node, &peer, &roles(), &s, "opus", soon()).await.unwrap_err();
    assert_eq!(e.code, code::REFUSED);
    assert!(e.message.contains("no key for this session only"), "{}", e.message);
    assert_eq!(keys(&fake), ["text:/model", "key:enter", "key:esc"]);

    // A lineup without Fable (an organisation's own list).
    let without: String = menu(1, 1).lines().filter(|l| !l.contains("Fable")).map(|l| format!("{l}\n")).collect();
    let without = without.replace("4. Sonnet", "3. Sonnet").replace("5. Haiku", "4. Haiku");
    let screens = [idle("❯ "), idle("❯ /model"), without.clone(), without, idle("❯ ")];
    let (node, fake, peer, s) = setup(Status::Idle, Some(vec![]), &screens).await;
    let e = set_model(&node, &peer, &roles(), &s, "fable", soon()).await.unwrap_err();
    assert_eq!(e.code, code::REFUSED);
    assert!(
        e.message.contains("doesn't offer Fable: it offers Default (recommended), Opus, Sonnet, Haiku"),
        "{}",
        e.message
    );
    assert_eq!(keys(&fake), ["text:/model", "key:enter", "key:esc"]);
}

/// Anything else Claude Code asks before it switches is the person's to answer: nothing is pressed in it, and they're
/// told what it asked.
#[tokio::test]
async fn another_question_before_the_switch_is_left_for_the_person() {
    crate::test_watchdog::watch();
    let asks = format!(
        "{}\n  Fable 5.2 draws on usage credits\n  Your plan's Fable limit is used up.\n  ❯ 1. Use credits\n    2. Cancel\n  Enter to confirm · Esc to cancel\n",
        "▔".repeat(60)
    );
    let screens = [idle("❯ "), idle("❯ /model"), menu(1, 1), menu(2, 1), asks];
    let (node, fake, peer, s) = setup(Status::Idle, Some(vec![]), &screens).await;
    let e = set_model(&node, &peer, &roles(), &s, "fable", soon()).await.unwrap_err();
    assert_eq!(e.code, code::REFUSED);
    assert!(e.message.contains("asked something before switching to Fable 5.2"), "{}", e.message);
    assert!(
        e.message.contains("Fable 5.2 draws on usage credits / Your plan's Fable limit is used up."),
        "{}",
        e.message
    );
    assert_eq!(keys(&fake), ["text:/model", "key:enter", "key:down", "text:s"], "nothing answered it");
}

/// Nothing is typed for a model the session isn't offered, a harness whose menu Fleetlayer doesn't know, a session
/// waiting on a prompt or one with someone's text in its input line.
#[tokio::test]
async fn a_model_change_that_cant_start_types_nothing() {
    crate::test_watchdog::watch();
    let (node, fake, peer, s) = setup(Status::Idle, Some(vec![]), &[idle("❯ ")]).await;
    let e = set_model(&node, &peer, &roles(), &s, "gpt-6", soon()).await.unwrap_err();
    assert_eq!(e.code, code::REFUSED);
    assert!(
        e.message.contains("gpt-6 isn't a model review can be moved to: opus, fable, sonnet, haiku"),
        "{}",
        e.message
    );
    assert!(keys(&fake).is_empty());

    let (node, fake, peer, s) = setup_as("codex", None, Status::Idle, None, &[idle("❯ ")]).await;
    let e = set_model(&node, &peer, &roles(), &s, "opus", soon()).await.unwrap_err();
    assert!(e.message.contains("runs codex, whose model Fleetlayer can't change while it runs"), "{}", e.message);
    assert!(keys(&fake).is_empty());

    let (node, fake, peer, s) = setup(Status::Blocked, Some(vec![]), &[DIALOG.to_string()]).await;
    let e = set_model(&node, &peer, &roles(), &s, "opus", soon()).await.unwrap_err();
    assert_eq!((e.code, e.data.as_ref().map(|d| d["reason"].clone())), (code::BUSY, Some(json!("prompt"))));
    assert!(keys(&fake).is_empty());

    let (node, fake, peer, s) = setup(Status::Idle, Some(vec![]), &[idle("❯ half a thought")]).await;
    let e = set_model(&node, &peer, &roles(), &s, "opus", soon()).await.unwrap_err();
    assert_eq!((e.code, e.data.as_ref().map(|d| d["reason"].clone())), (code::BUSY, Some(json!("typing"))));
    assert!(keys(&fake).is_empty());
}

/// Another session on its node moves it through the same menu (the steps are `set_model`'s, above): it goes to the
/// session's manager, never refused as someone else's to do. One on another node needs a link.
#[tokio::test]
async fn a_session_on_its_node_may_move_its_model() {
    crate::test_watchdog::watch();
    let (node, _fake, _peer, _) = setup(Status::Idle, Some(vec![]), &[idle("❯ ")]).await;
    let action = SessionAction::SetModel { model: "opus".into() };
    // The test's herdr answers through its fake peer only, so reaching it is as far as this goes.
    let e = act(&node, "review", action, None, "planning".into(), None).await.unwrap_err();
    assert_eq!(e.message, "plugin herdr isn't configured");

    let action = SessionAction::SetModel { model: "opus".into() };
    let e = act(&node, "review@elsewhere", action, None, "planning".into(), None).await.unwrap_err();
    assert!(e.message.contains("isn't linked to a control plane"), "{}", e.message);
}
