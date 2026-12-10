//! Closing the tabs an agent has stopped using (sc-12080). Agents open tabs in the person's own Chrome and often leave
//! them there when they're done, so the person's tab bar fills with tabs nobody uses (Nathan, 10 Dec 2026). The browser
//! skill tells agents to close a tab once they've finished in it; this is the backstop for the ones that forget.
//!
//! - **Idle:** a tab the agent hasn't sent a command to for [`CLOSE_IDLE_ENV`] minutes (30 by default) is closed with
//!   `chrome.tabs.remove`, which the extension turns into `Target.closeTarget`. A tab the person gave the agent isn't
//!   closed there: the extension lets go of it and it stays open, out of the group. Chrome removes an empty group.
//! - **Handed to the person:** a tab the agent showed them (`browser_focus`) and hasn't touched since, one they
//!   clicked or typed in since the agent last did, one they hold from their phone and one the agent is recording stay
//!   open. When Playwright closes such a tab (the node's `on_close` cleanup when the session ends), the bridge lets go
//!   of it instead: Playwright hears it's gone, and it stays in the person's browser for them to finish.
//!
//! A tab the bridge closes is noted ([`Note::Closed`]), and the node tells the agent in its next tool answer.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Bridge, Note, ON_DETACH, Out, Own};

/// How many minutes a tab can go unused before the bridge closes it, in the browser tool's `env:`. `0` (or `off`)
/// never closes one. Default [`CLOSE_IDLE_DEFAULT`].
pub const CLOSE_IDLE_ENV: &str = "FLEETLAYER_BROWSER_CLOSE_IDLE_TABS";
/// Half an hour: long enough for an agent that's thinking, building or waiting on CI between two steps in a tab.
pub const CLOSE_IDLE_DEFAULT: Duration = Duration::from_secs(30 * 60);

/// The setting's value: None never closes a tab. Anything it can't read is the default, never "never".
pub fn close_idle(value: Option<&str>) -> Option<Duration> {
    let Some(v) = value.map(|v| v.trim().to_ascii_lowercase()).filter(|v| !v.is_empty()) else {
        return Some(CLOSE_IDLE_DEFAULT);
    };
    if matches!(v.as_str(), "0" | "off" | "false" | "no" | "never") {
        return None;
    }
    Some(v.parse::<u64>().ok().filter(|m| *m > 0).map_or(CLOSE_IDLE_DEFAULT, |m| Duration::from_secs(m * 60)))
}

impl Bridge {
    /// The agent sent the tab a command: its idle time starts again, and a tab it showed the person is its own again.
    pub(super) fn used(&mut self, tab: i64, now: Instant) {
        if let Some(t) = self.tabs.get_mut(&tab) {
            t.used = Some(now);
            t.shown = false;
        }
    }

    /// `browser_focus` brought the tab to the front for the person.
    pub(super) fn shown(&mut self, tab: i64, now: Instant) {
        if let Some(t) = self.tabs.get_mut(&tab) {
            t.used = Some(now);
            t.shown = true;
        }
    }

    /// Whether the tab is the person's to finish: never closed by the bridge, and let go of when Playwright closes it.
    pub(super) fn handed(&self, tab: i64) -> bool {
        self.tabs.get(&tab).is_some_and(|t| t.person || t.shown) || self.view.in_use(tab)
    }

    /// Close the tabs the agent hasn't used for [`Bridge::close_idle`].
    pub(super) fn close_idle_tabs(&mut self, now: Instant) -> Out {
        let mut out = Out::default();
        let Some(after) = self.close_idle else { return out };
        let idle: Vec<i64> = self
            .tabs
            .iter()
            .filter(|(_, t)| !t.closing && t.back.is_none() && t.used.is_some_and(|u| now.duration_since(u) >= after))
            .map(|(tab, _)| *tab)
            .filter(|tab| !self.handed(*tab))
            .collect();
        let minutes = after.as_secs() / 60;
        for tab in idle {
            if let Some(t) = self.tabs.get_mut(&tab) {
                t.closing = true;
            }
            self.events.push(format!("closing tab {tab}: the agent hasn't used it for {minutes} minutes"));
            self.notes.push(Note::Closed { tab, minutes });
            self.next += 1;
            self.own.insert(self.next, Own::Close { tab });
            out.extension.push(json!({"id": self.next, "method": "chrome.tabs.remove", "params": [tab]}).to_string());
        }
        out
    }

    /// The extension's answer to the bridge's own close. One that failed is tried again after another idle spell.
    pub(super) fn closed(&mut self, tab: i64, failed: bool) {
        if !failed {
            return;
        }
        self.events.push(format!("couldn't close idle tab {tab}"));
        if let Some(t) = self.tabs.get_mut(&tab) {
            t.closing = false;
            t.used = Some(Instant::now());
        }
    }

    /// Playwright closing a tab (`chrome.tabs.remove`): one handed to the person is let go of instead, and stays open.
    /// Playwright gets its answer and hears the tab went, so it closes the session's other tabs as before.
    pub(super) fn let_go_of_handed(&mut self, v: &Value) -> Option<Out> {
        let tab = v["params"][0].as_i64()?;
        if !self.handed(tab) {
            return None;
        }
        let id = v["id"].as_u64()?;
        self.events.push(format!("left tab {tab} open for the person: it was handed to them"));
        self.tabs.remove(&tab);
        self.sent.retain(|_, t| *t != tab);
        self.guard.forget(tab);
        let mut out = Out::default();
        out.relay.push(json!({"id": id, "result": {}}).to_string());
        out.relay.push(json!({"method": ON_DETACH, "params": [{"tabId": tab}, "released"]}).to_string());
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{answer, attached_to_7, command, detach, sent};
    use super::*;

    fn removed(tab: i64) -> String {
        json!({"method": "chrome.tabs.onRemoved", "params": [tab, {}]}).to_string()
    }

    #[test]
    fn the_setting_reads_minutes_and_off() {
        assert_eq!(close_idle(None), Some(CLOSE_IDLE_DEFAULT));
        assert_eq!(close_idle(Some(" ")), Some(CLOSE_IDLE_DEFAULT));
        assert_eq!(close_idle(Some("45")), Some(Duration::from_secs(45 * 60)));
        for off in ["0", "off", "Never", "false"] {
            assert_eq!(close_idle(Some(off)), None, "{off}");
        }
        assert_eq!(close_idle(Some("soon")), Some(CLOSE_IDLE_DEFAULT), "unreadable is the default, never off");
    }

    /// A tab the agent stopped using closes after the idle time, through the extension, and the agent's next answer
    /// hears of it (the note); the detach that follows is the bridge's own close, never "taken away".
    #[test]
    fn a_tab_left_unused_is_closed_and_noted() {
        let mut b = attached_to_7();
        let start = Instant::now();
        b.on_relay(command(20, 7, "Runtime.evaluate", json!({"expression": "1"})));
        assert_eq!(b.close_idle_tabs(start + CLOSE_IDLE_DEFAULT / 2).extension, Vec::<String>::new(), "not yet");
        b.notes.clear();
        let out = b.close_idle_tabs(start + CLOSE_IDLE_DEFAULT + Duration::from_secs(1));
        let close: Value = serde_json::from_str(&out.extension[0]).unwrap();
        assert_eq!(close["method"], "chrome.tabs.remove");
        assert_eq!(close["params"], json!([7]));
        assert_eq!(b.notes, [Note::Closed { tab: 7, minutes: 30 }]);
        assert!(b.close_idle_tabs(start + CLOSE_IDLE_DEFAULT * 2).extension.is_empty(), "closed once");
        // The extension answers, then Chrome detaches and removes the tab: no get-back, no "taken away" note.
        let answered = b.on_extension(answer(&close["id"], json!({})));
        assert!(answered.relay.is_empty(), "the bridge's own answer: {answered:?}");
        let out = b.on_extension(detach(7, "target_closed"));
        assert!(sent(&out).is_empty(), "not got back: {out:?}");
        assert!(out.relay.iter().any(|m| m.contains(ON_DETACH)), "Playwright hears the page went");
        assert!(!b.notes.iter().any(|n| matches!(n, Note::Detached { .. })), "{:?}", b.notes);
        b.on_extension(removed(7));
        assert!(b.notes.contains(&Note::Removed { tab: 7 }), "{:?}", b.notes);
    }

    #[test]
    fn a_tab_shown_to_the_person_or_theirs_now_stays() {
        let start = Instant::now();
        let late = start + CLOSE_IDLE_DEFAULT * 3;
        // Shown with browser_focus and not touched since.
        let mut b = attached_to_7();
        b.shown(7, start);
        assert!(b.close_idle_tabs(late).extension.is_empty());
        // Once the agent goes on in it, it's the agent's again, and idle counts from then.
        b.on_relay(command(21, 7, "Runtime.evaluate", json!({"expression": "1"})));
        assert!(!b.handed(7));
        // The person clicked or typed in it.
        let mut b = attached_to_7();
        b.used(7, start);
        b.tabs.get_mut(&7).unwrap().person = true;
        assert!(b.close_idle_tabs(late).extension.is_empty());
        // Off: nothing ever closes.
        let mut b = attached_to_7();
        b.close_idle = None;
        b.used(7, start);
        assert!(b.close_idle_tabs(late).extension.is_empty());
    }

    /// The session ending runs the node's cleanup, which closes every tab through Playwright: one handed to the person
    /// is let go of instead, and Playwright still gets its answer, so the cleanup goes on to the next tab.
    #[test]
    fn playwright_closing_a_handed_tab_leaves_it_open() {
        let mut b = attached_to_7();
        b.shown(7, Instant::now());
        let out = b.on_relay(json!({"id": 30, "method": "chrome.tabs.remove", "params": [7]}).to_string());
        assert!(out.extension.is_empty(), "not closed: {out:?}");
        assert_eq!(out.relay[0], json!({"id": 30, "result": {}}).to_string());
        assert!(out.relay[1].contains(ON_DETACH) && out.relay[1].contains("released"), "{out:?}");
        // A tab the agent is still using closes as asked.
        let mut b = attached_to_7();
        b.on_relay(command(31, 7, "Runtime.evaluate", json!({"expression": "1"})));
        let close = json!({"id": 32, "method": "chrome.tabs.remove", "params": [7]}).to_string();
        assert_eq!(b.on_relay(close.clone()).extension, vec![close]);
    }

    /// A close the extension refuses leaves the tab as it was, tried again only after another idle spell.
    #[test]
    fn a_refused_close_is_tried_again_later() {
        let mut b = attached_to_7();
        let start = Instant::now();
        b.used(7, start);
        let out = b.close_idle_tabs(start + CLOSE_IDLE_DEFAULT);
        let id = serde_json::from_str::<Value>(&out.extension[0]).unwrap()["id"].clone();
        b.on_extension(json!({"id": id, "error": "No tab with id: 7."}).to_string());
        assert!(!b.tabs[&7].closing);
        // Idle counts again from the refusal.
        let refused = Instant::now();
        assert!(b.close_idle_tabs(refused + CLOSE_IDLE_DEFAULT / 2).extension.is_empty());
        assert_eq!(b.close_idle_tabs(refused + CLOSE_IDLE_DEFAULT + Duration::from_secs(1)).extension.len(), 1);
    }
}
