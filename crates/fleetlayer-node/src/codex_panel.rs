//! Codex's status panel at launch (sc-12563). Codex 0.177.1 opens its "Session status" panel (Overview, Configuration,
//! Session; "esc close") right after it starts, though nothing asked for it. A new session then sits on the panel
//! until someone presses Esc, and looks stuck on every screen. Keys typed while it has focus act on the panel (c copies,
//! u opens usage settings), not on the input. So a start closes it with Esc once, before anything is typed.

use std::time::Duration;

use fleetlayer_protocol::ext::{self, KeyStep};

use crate::Node;

/// How long after a Codex session is listed the start looks for the panel: it opens with the first frames.
const LOOK_FOR: Duration = Duration::from_secs(2);
const READ_EVERY: Duration = Duration::from_millis(400);

/// Whether the screen shows Codex's status panel: its title line (`>_ Session status`) and its key hints ending in
/// `esc close`, both.
pub fn showing(screen: &str) -> bool {
    let title = screen.lines().any(|l| l.trim_start().starts_with(">_ Session status"));
    let hints = screen.lines().any(|l| l.contains(" tabs ·") && l.trim_end().ends_with("esc close"));
    title && hints
}

/// Close Codex's status panel on a session just opened, if it shows within [`LOOK_FOR`]: Esc, once, only after a read
/// that shows the panel. Anything else on the screen (a start-up menu, someone's own typing) is left alone. True when
/// it pressed Esc.
pub async fn close_at_launch(
    node: &Node,
    peer: &fleetlayer_plugin::Peer,
    harness: &str,
    session_id: Option<&str>,
) -> bool {
    if harness != "codex" {
        return false;
    }
    let Some(s) = (match session_id {
        Some(id) => node.registry.get(id).await,
        None => None,
    }) else {
        return false;
    };
    let until = tokio::time::Instant::now() + LOOK_FOR;
    loop {
        let Ok(shown) = crate::act::screen(peer, s.manager_session_id(), false).await else { return false };
        if showing(&shown) {
            let keys = ext::SessionKeys {
                session_id: s.manager_session_id().to_string(),
                steps: vec![KeyStep::Key("esc".into())],
            };
            let pressed =
                peer.request_within::<_, serde_json::Value>(ext::method::SESSION_KEYS, &keys, Duration::from_secs(10));
            return match pressed.await {
                Ok(_) => {
                    tracing::info!(session = %s.session_id, "closed Codex's status panel, open at launch");
                    true
                }
                Err(e) => {
                    tracing::warn!(session = %s.session_id, "closing Codex's status panel: {}", e.message);
                    false
                }
            };
        }
        if tokio::time::Instant::now() + READ_EVERY > until {
            return false;
        }
        tokio::time::sleep(READ_EVERY).await;
    }
}

#[cfg(test)]
mod tests {
    use super::showing;

    /// The panel as Codex 0.177.1 draws it at launch (its own snapshot, `status_modal_overview`).
    const PANEL: &str = "
  >_ Session status                                                     v0.177.1

   Overview   Configuration   Session

  Model:               gpt-6-astra (reasoning high, summaries auto)
  Token usage:         0 total  (0 input + 0 output)
  Limits:              data not available yet


  ←/→ tabs · ↑/↓/j/k select · c copy all · u usage settings · esc close
";

    #[test]
    fn the_panel_is_known_by_its_title_and_its_close_hint() {
        assert!(showing(PANEL));
        assert!(!showing("› Ask Codex to do anything\n\n  gpt-6-astra high · ~/code/project\n"), "the input");
        assert!(!showing("› explain >_ Session status and esc close\n"), "someone's own typing names it");
        assert!(!showing(&PANEL.replace("esc close", "")), "half a panel");
        assert!(!showing("Welcome to Codex\n> 1. Sign in with ChatGPT\n  Press enter to continue\n"), "sign-in");
    }
}
