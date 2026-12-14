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
//!
//! A tab let go of that way is let go of in the extension too (`Fleetlayer.releaseTab`, sc-12203): it's no longer the
//! session's there, its debugger detaches and it leaves the agent's group, so a restarted bridge, which has forgotten
//! it let go, can't use it. (One the person holds from their phone is never let go of: the view refuses Playwright's
//! close while they hold it.) An older extension that doesn't know the command keeps the tab attached, so the bridge
//! also refuses every later command that names it ([`Bridge::let_go`]): the agent was told it let go, and the person
//! may be signing in there. It's the session's again only when the extension gives it back (the person hands it over
//! again).

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Bridge, Note, ON_CREATED, ON_DETACH, ON_REMOVED, Out, Own, event};

/// The extension's command that lets go of a tab the session holds (protocolV2.ts, clientSession.ts).
const RELEASE_TAB: &str = "Fleetlayer.releaseTab";

/// How far the extension is in letting go of a tab the bridge left open for the person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Release {
    /// Asked, not answered yet.
    Asked,
    /// Answered: let go of, or refused by an extension too old to know the command.
    Answered,
}

/// What a command for a tab the bridge let go of gets.
const LET_GO: &str = "Fleetlayer: this tab is the person's now: you showed it to them and then closed it, so it was \
    left open for them instead. Ask them if you need it again.";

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

/// The tabs a relay command names: `params[0].tabId`, or `params[0]` as a tab or a list of them (`chrome.tabs.remove`
/// takes either, `[params[0]].flat()` in the extension).
fn named_tabs(v: &Value) -> Vec<i64> {
    let first = &v["params"][0];
    match (first["tabId"].as_i64(), first.as_i64(), first.as_array()) {
        (Some(tab), _, _) | (None, Some(tab), _) => vec![tab],
        (None, None, Some(list)) => list.iter().filter_map(Value::as_i64).collect(),
        _ => vec![],
    }
}

/// The bridge's log line for the setting.
pub(super) fn describe(close_idle: Option<Duration>) -> String {
    match close_idle {
        Some(d) => format!("closing tabs the agent hasn't used for {} minutes", d.as_secs() / 60),
        None => "never closing tabs the agent stopped using".into(),
    }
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
        let tabs = named_tabs(v);
        if !tabs.iter().any(|tab| self.handed(*tab)) {
            return None;
        }
        let id = v["id"].as_u64()?;
        // Playwright closes one tab at a time: a list that holds a handed tab is refused whole, never half closed.
        let [tab] = tabs[..] else {
            return Some(Out { relay: vec![json!({"id": id, "error": LET_GO}).to_string()], ..Default::default() });
        };
        self.events.push(format!("left tab {tab} open for the person: it was handed to them"));
        self.tabs.remove(&tab);
        self.sent.retain(|_, t| *t != tab);
        self.guard.forget(tab);
        self.let_go.insert(tab, Release::Asked);
        self.next += 1;
        self.own.insert(self.next, Own::LetGo { tab });
        let mut out = Out::default();
        out.relay.push(json!({"id": id, "result": {}}).to_string());
        out.relay.push(json!({"method": ON_DETACH, "params": [{"tabId": tab}, "released"]}).to_string());
        out.extension.push(json!({"id": self.next, "method": RELEASE_TAB, "params": [{"tabId": tab}]}).to_string());
        Some(out)
    }

    /// The extension's answer to [`RELEASE_TAB`]. A failure (an older extension, or the tab already gone) leaves only
    /// the bridge's refusal; it isn't asked again.
    pub(super) fn released(&mut self, tab: i64, failed: bool) {
        if let Some(r) = self.let_go.get_mut(&tab) {
            *r = Release::Answered;
        }
        self.events.push(if failed {
            format!("the extension didn't let go of tab {tab}: the bridge still refuses its commands")
        } else {
            format!("the extension let go of tab {tab}")
        });
    }

    /// The extension's detach of a tab the bridge let go of (its own `released`, or the tab closing): Playwright heard
    /// the tab went when it closed it, so it doesn't hear again. The tab, for the person's view to let go of too.
    pub(super) fn let_go_detach(&self, text: &str) -> Option<i64> {
        if self.let_go.is_empty() {
            return None;
        }
        event(text, ON_DETACH)
            .and_then(|p| p.first().and_then(|t| t["tabId"].as_i64()))
            .filter(|tab| self.let_go.contains_key(tab))
    }

    /// A relay command naming a tab the bridge let go of (any `chrome.*` command, a debugger attach included, which
    /// is how a tab Chrome detached is got back): refused, answered by its ID.
    pub(super) fn refuse_let_go(&mut self, text: &str) -> Option<Out> {
        if self.let_go.is_empty() {
            return None;
        }
        let v = serde_json::from_str::<Value>(text).ok()?;
        let tab = named_tabs(&v).into_iter().find(|tab| self.let_go.contains_key(tab))?;
        self.events.push(format!("refused a command for tab {tab}: it was left open for the person"));
        let mut out = Out::default();
        if let Some(id) = v.get("id").filter(|id| !id.is_null()) {
            out.relay.push(json!({"id": id, "error": LET_GO}).to_string());
        }
        Some(out)
    }

    /// The extension gives a let-go tab to the session again (the person handed it over), or the tab closed: the
    /// bridge stops refusing it.
    pub(super) fn let_go_ends(&mut self, text: &str) {
        if self.let_go.is_empty() {
            return;
        }
        let tab = event(text, ON_CREATED)
            .and_then(|p| p.first().and_then(|t| t["id"].as_i64()))
            .or_else(|| event(text, ON_REMOVED).and_then(|p| p.first().and_then(Value::as_i64)));
        if let Some(tab) = tab
            && self.let_go.remove(&tab).is_some()
        {
            self.events.push(format!("tab {tab} is no longer refused: the extension gave it back, or it closed"));
        }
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
    /// hears of it (the note); the detach that follows is the bridge's own close, never "taken away". The person's own
    /// tabs are safe from this close in the extension, not here: `chrome.tabs.remove` reaches it as
    /// `Target.closeTarget` (protocolV2.ts), whose `_closeTarget` lets go of a tab the person gave the agent and leaves
    /// it open, out of the group (clientSession.ts).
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
        assert_eq!(methods(&out), [RELEASE_TAB], "let go of, not closed: {out:?}");
        assert_eq!(out.relay[0], json!({"id": 30, "result": {}}).to_string());
        assert!(out.relay[1].contains(ON_DETACH) && out.relay[1].contains("released"), "{out:?}");
        // From then on the tab is the person's: a command the agent crafts for it, and an attach (how a detached tab is
        // got back, Fleetlayer.reattachTab in the extension), are refused.
        let crafted = b.on_relay(command(33, 7, "Runtime.evaluate", json!({"expression": "document.cookie"})));
        assert!(crafted.extension.is_empty() && crafted.relay[0].contains("the person's now"), "{crafted:?}");
        let attach = json!({"id": 34, "method": "chrome.debugger.attach", "params": [{"tabId": 7}, "1.3"]}).to_string();
        let refused = b.on_relay(attach.clone());
        assert!(refused.extension.is_empty() && refused.relay[0].contains("\"id\":34"), "{refused:?}");
        let update = json!({"id": 35, "method": "chrome.tabs.update", "params": [7, {"active": true}]}).to_string();
        assert!(b.on_relay(update).extension.is_empty());
        // A remove with a list (the extension takes either) is refused when any of its tabs is the person's.
        let listed = json!({"id": 36, "method": "chrome.tabs.remove", "params": [[9, 7]]}).to_string();
        assert!(b.on_relay(listed).extension.is_empty());
        // Given back by the extension (the person handed it over again): the session's once more.
        b.on_extension(json!({"method": ON_CREATED, "params": [{"id": 7, "url": "https://example.com/"}]}).to_string());
        assert_eq!(b.on_relay(attach.clone()).extension, vec![attach]);
        // A list naming a handed tab, before any let-go, is refused whole.
        let mut b = attached_to_7();
        b.shown(7, Instant::now());
        let listed = b.on_relay(json!({"id": 37, "method": "chrome.tabs.remove", "params": [[9, 7]]}).to_string());
        assert!(listed.extension.is_empty() && listed.relay[0].contains("\"error\""), "{listed:?}");
        // A tab the agent is still using closes as asked.
        let mut b = attached_to_7();
        b.on_relay(command(31, 7, "Runtime.evaluate", json!({"expression": "1"})));
        let close = json!({"id": 32, "method": "chrome.tabs.remove", "params": [7]}).to_string();
        assert_eq!(b.on_relay(close.clone()).extension, vec![close]);
    }

    fn methods(out: &Out) -> Vec<String> {
        sent(out).iter().map(|m| m["method"].as_str().unwrap_or_default().to_string()).collect()
    }

    fn close(id: u64, tab: i64) -> String {
        json!({"id": id, "method": "chrome.tabs.remove", "params": [tab]}).to_string()
    }

    /// A tab left open for the person is let go of in the extension too (sc-12203), so a restarted bridge can't use it.
    /// The extension's detach and answer don't reach Playwright again, and the bridge goes on refusing the tab.
    #[test]
    fn the_extension_lets_go_of_a_tab_left_open() {
        let mut b = attached_to_7();
        b.shown(7, Instant::now());
        let out = b.on_relay(close(30, 7));
        let asked = sent(&out);
        assert_eq!(asked.len(), 1, "{out:?}");
        assert_eq!(asked[0]["method"], RELEASE_TAB);
        assert_eq!(asked[0]["params"], json!([{"tabId": 7}]));
        let detached = b.on_extension(detach(7, "released"));
        assert!(detached.relay.is_empty() && detached.extension.is_empty(), "heard once already: {detached:?}");
        let answered = b.on_extension(answer(&asked[0]["id"], json!({})));
        assert!(answered.relay.is_empty(), "the bridge's own answer: {answered:?}");
        assert_eq!(b.let_go[&7], Release::Answered);
        let crafted = b.on_relay(command(33, 7, "Runtime.evaluate", json!({"expression": "1"})));
        assert!(crafted.extension.is_empty() && crafted.relay[0].contains("the person's now"), "{crafted:?}");
        assert!(methods(&b.expire(Instant::now())).is_empty(), "nothing more to ask");

        // An extension too old to know the command: the bridge's refusal is all there is, and it isn't asked again.
        let mut b = attached_to_7();
        b.shown(7, Instant::now());
        let id = sent(&b.on_relay(close(30, 7)))[0]["id"].clone();
        let refused = b.on_extension(json!({"id": id, "error": "Unknown method: Fleetlayer.releaseTab"}).to_string());
        assert!(refused.relay.is_empty(), "{refused:?}");
        assert!(b.events.iter().any(|e| e.contains("didn't let go of tab 7")), "{:?}", b.events);
        assert!(b.on_relay(command(34, 7, "Runtime.evaluate", json!({"expression": "1"}))).extension.is_empty());
        assert!(methods(&b.expire(Instant::now())).is_empty(), "asked once");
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
