// The browser bridge's tests, out of browser_bridge.rs so that file stays readable (and under its length cap).

use super::*;

fn attach(id: u64, tab: i64) -> String {
    json!({"id": id, "method": "chrome.debugger.attach", "params": [{"tabId": tab}, "1.3"]}).to_string()
}

pub(super) fn command(id: u64, tab: i64, method: &str, params: Value) -> String {
    json!({"id": id, "method": "chrome.debugger.sendCommand", "params": [{"tabId": tab}, method, params]}).to_string()
}

pub(super) fn sent(out: &Out) -> Vec<Value> {
    out.extension.iter().map(|m| serde_json::from_str(m).unwrap()).collect()
}

/// The guard's look at a tab just attached (sc-12017), answered with a web page: what it held goes on.
fn answer_look(b: &mut Bridge, out: &Out) -> Out {
    let look = sent(out).into_iter().rfind(|m| m["params"][1] == "Target.getTargetInfo").expect("a look");
    b.on_extension(json!({"id": look["id"], "result": {"targetInfo": {"url": "https://example.com/"}}}).to_string())
}

/// What the bridge sent besides the guard's look.
fn without_look(out: &Out) -> Vec<Value> {
    sent(out).into_iter().filter(|m| m["params"][1] != "Target.getTargetInfo").collect()
}

/// The guard in the bridge: an attached tab gets interception, and the relay hears it's attached only once the
/// guard knows where its page is; a command to go to one of the fleet's own pages is answered by the bridge.
#[test]
fn the_guard_holds_an_attach_until_it_knows_the_page_and_refuses_the_fleets_pages() {
    let mut b = Bridge::new(None);
    b.guard = crate::browser_guard::Guard::from_env_value("https://dash.example");
    let _ = b.on_relay(attach(1, 7));
    let out = b.on_extension(json!({"id": 1, "result": {}}).to_string());
    let own = sent(&out);
    assert!(out.relay.is_empty(), "held: {out:?}");
    let methods: Vec<&str> = own.iter().map(|m| m["params"][1].as_str().unwrap()).collect();
    assert!(methods.contains(&"Fetch.enable") && methods.contains(&"Target.getTargetInfo"), "{methods:?}");
    let look = own.iter().find(|m| m["params"][1] == "Target.getTargetInfo").unwrap()["id"].clone();
    let out = b.on_extension(
        json!({"id": look, "result": {"targetInfo": {"url": "https://dash.example/access"}}}).to_string(),
    );
    assert_eq!(out.relay, vec![json!({"id": 1, "result": {}}).to_string()], "the attach goes on now");
    // The tab is on the dashboard: no script runs there.
    let out = b.on_relay(command(2, 7, "Runtime.callFunctionOn", json!({})));
    assert!(out.extension.is_empty());
    let answer: Value = serde_json::from_str(&out.relay[0]).unwrap();
    assert_eq!(answer["id"], 2);
    assert!(answer["error"].as_str().unwrap().contains("Fleetlayer refused this"));
    // Written with JSON escapes, it's read as what it is; and what the bridge can't parse at all (a lone surrogate,
    // which Chrome's own parser takes) is refused, never passed on unread (sc-10114).
    let escaped = command(3, 7, "Runtime.callFunctionOn", json!({})).replace("callFunctionOn", "callFunction\\u004fn");
    let out = b.on_relay(escaped);
    assert!(out.extension.is_empty() && out.relay[0].contains("Fleetlayer refused this"), "{out:?}");
    let mut unreadable = command(4, 7, "Runtime.callFunctionOn", json!({}));
    unreadable.insert_str(unreadable.len() - 1, r#","x":"\udead""#);
    let out = b.on_relay(unreadable);
    assert!(out.extension.is_empty(), "{out:?}");
    assert_eq!(serde_json::from_str::<Value>(&out.relay[0]).unwrap()["id"], 4);
    assert_eq!(leading_id(r#" { "id" : 12 , "method": 1}"#), Some(12));
    assert_eq!(leading_id(r#"{"method":"x","id":3}"#), None);
    // A request to it from anywhere fails, and Playwright never hears of it.
    let paused = json!({"method": "chrome.debugger.onEvent", "params": [{"tabId": 7}, "Fetch.requestPaused",
            {"requestId": "r", "request": {"url": "https://dash.example/_/approvals/ap_1"}}]});
    let out = b.on_extension(paused.to_string());
    assert!(out.relay.is_empty());
    assert_eq!(sent(&out)[0]["params"][1], "Fetch.failRequest");
    // Unread traffic still passes untouched.
    let other = command(3, 8, "Page.enable", json!({}));
    assert_eq!(b.on_relay(other.clone()).extension, vec![other]);
}

#[test]
fn the_tab_going_to_a_fleet_page_gets_the_guards_page_or_fails_as_before() {
    let mut b = Bridge::new(None);
    b.guard = crate::browser_guard::Guard::from_env_value("https://dash.example");
    let _ = b.on_relay(attach(1, 7));
    let out = b.on_extension(json!({"id": 1, "result": {}}).to_string());
    let look = sent(&out).iter().find(|m| m["params"][1] == "Target.getTargetInfo").unwrap()["id"].clone();
    let _ = b.on_extension(
        json!({"id": look, "result": {"targetInfo": {"targetId": "T7", "url": "https://example.com/"}}}).to_string(),
    );
    let paused = json!({"method": "chrome.debugger.onEvent", "params": [{"tabId": 7}, "Fetch.requestPaused",
            {"requestId": "r", "frameId": "T7", "resourceType": "Document", "request": {"url": "https://dash.example/x"}}]});
    let out = b.on_extension(paused.to_string());
    assert!(out.relay.is_empty(), "Playwright never hears of it");
    let fulfil = &sent(&out)[0];
    assert_eq!(fulfil["params"][1], "Fetch.fulfillRequest");
    // Chrome won't take it: the request fails as it did before, not left hanging.
    let out = b.on_extension(json!({"id": fulfil["id"], "error": {"message": "Invalid InterceptionId."}}).to_string());
    let fail = &sent(&out)[0];
    assert_eq!(fail["params"][0], json!({"tabId": 7}));
    assert_eq!(fail["params"][1], "Fetch.failRequest");
    assert_eq!(fail["params"][2], json!({"requestId": "r", "errorReason": "BlockedByClient"}));
    assert!(out.relay.is_empty());
}

#[test]
fn with_hiding_on_every_attached_tab_gets_focus_emulation_and_quiet_autofill_before_the_relay_hears_its_attached() {
    let mut b = Bridge::new(Some("k".into()));
    b.hide_password_managers = true;
    let a = attach(1, 7);
    assert_eq!(b.on_relay(a.clone()), Out { extension: vec![a], relay: vec![], view: vec![] });
    // Other traffic passes as it came, events included.
    let event = r#"{"method":"chrome.debugger.onEvent","params":[{"tabId":7},"Page.frameNavigated",{}]}"#.to_string();
    assert_eq!(b.on_extension(event.clone()), Out { extension: vec![], relay: vec![event], view: vec![] });
    let ok = r#"{"id":1,"result":{}}"#.to_string();
    let out = b.on_extension(ok.clone());
    assert!(out.relay.is_empty(), "not until the guard knows where the page is");
    assert_eq!(answer_look(&mut b, &out).relay, vec![ok]);
    let own = without_look(&out);
    assert_eq!(own.len(), 3);
    assert_eq!(own[0]["method"], "chrome.debugger.sendCommand");
    assert_eq!(own[0]["params"], json!([{"tabId": 7}, "Emulation.setFocusEmulationEnabled", {"enabled": true}]));
    assert_eq!(own[1]["params"][1], "Page.addScriptToEvaluateOnNewDocument");
    let script = &own[1]["params"][2];
    assert_eq!(script["source"], QUIET_AUTOFILL);
    assert_eq!(script["runImmediately"], true, "the page that's already there gets it too");
    assert_eq!(script["worldName"], "fleetlayer", "out of the page's own scripts' reach");
    assert_eq!(
        own[2]["params"],
        json!([{"tabId": 7}, "Runtime.addBinding", {"name": PERSON_BINDING, "executionContextName": "fleetlayer"}]),
        "only the script's world can tell the bridge the person is there"
    );
    for own in &own {
        let id = own["id"].as_u64().unwrap();
        assert!(id > OWN_IDS, "an id the relay never uses");
        // Its answer is the bridge's own: the relay never sees it.
        assert_eq!(b.on_extension(json!({"id": id, "result": {}}).to_string()), Out::default());
    }
    assert!(b.events.is_empty());
}

#[test]
fn by_default_password_managers_work_in_agents_tabs() {
    let mut b = Bridge::new(Some("k".into()));
    b.on_relay(attach(1, 7));
    let out = b.on_extension(r#"{"id":1,"result":{}}"#.to_string());
    let own = sent(&out);
    assert!(
        own.iter().all(|c| c["params"][1] != "Page.addScriptToEvaluateOnNewDocument"),
        "no script hides the person's password manager: {own:?}"
    );
    assert!(own.iter().any(|c| c["params"][1] == "Emulation.setFocusEmulationEnabled"));
    assert!(!Settings::default().hide_password_managers);
}

#[test]
fn the_script_marks_the_fields_password_managers_skip() {
    for attribute in ["data-1p-ignore", "data-lpignore", "data-bwignore"] {
        assert!(QUIET_AUTOFILL.contains(attribute), "{attribute}");
    }
    // Fields added later are marked as they're added, not only those there at the start.
    assert!(QUIET_AUTOFILL.contains("MutationObserver") && QUIET_AUTOFILL.contains("subtree: true"));
}

pub(super) fn detach(tab: i64, reason: &str) -> String {
    json!({"method": "chrome.debugger.onDetach", "params": [{"tabId": tab}, reason]}).to_string()
}

/// A bridge that has attached tab 7.
pub(super) fn attached_to_7() -> Bridge {
    let mut b = Bridge::new(None);
    b.on_relay(attach(1, 7));
    b.on_extension(r#"{"id":1,"result":{}}"#.to_string());
    b
}

#[test]
fn a_detached_debugger_is_logged_noted_and_passes_on() {
    let mut b = attached_to_7();
    // As the extension writes it: `JSON.stringify({method, params})` in its channel.ts.
    let event = r#"{"method":"chrome.debugger.onDetach","params":[{"tabId":7},"canceled_by_user"]}"#.to_string();
    assert_eq!(b.on_extension(event.clone()), Out { extension: vec![], relay: vec![event], view: vec![] });
    assert_eq!(b.events, ["Chrome detached the debugger from tab 7 (canceled_by_user)"]);
    assert_eq!(b.notes, [Note::Detached { tab: 7, reason: "canceled_by_user".into() }]);
    let mut b = attached_to_7();
    // Another key order, spaces, or a reason that isn't one of Chrome's short words (not written down).
    b.events.clear();
    b.notes.clear();
    b.on_extension(r#"{ "params": [ {"tabId": 7}, "x y <page text>" ], "method": "chrome.debugger.onDetach" }"#.into());
    assert_eq!(b.events, ["Chrome detached the debugger from tab 7 (unusual)"]);
    assert_eq!(b.notes, [Note::Detached { tab: 7, reason: "unusual".into() }]);
    // A page's text that merely mentions it is no event.
    b.events.clear();
    b.notes.clear();
    let mention = r#"{"method":"chrome.debugger.onEvent","params":[{"tabId":7},"Runtime.consoleAPICalled",{"args":[{"value":"{\"method\":\"chrome.debugger.onDetach\",\"params\":[{\"tabId\":7},\"target_closed\"]}"}]}]}"#;
    b.on_extension(mention.to_string());
    assert!(b.events.is_empty() && b.notes.is_empty());
    // The tab closes, as the extension writes it.
    b.on_extension(r#"{"method":"chrome.tabs.onRemoved","params":[7,{"windowId":1,"isWindowClosing":false}]}"#.into());
    assert_eq!(b.notes, [Note::Removed { tab: 7 }]);
}

#[test]
fn notes_are_only_about_tabs_this_connection_attached_and_nothing_is_closed() {
    let mut b = attached_to_7();
    b.on_extension(detach(9, "target_closed"));
    b.on_extension(r#"{"method":"chrome.tabs.onRemoved","params":[9,{}]}"#.into());
    assert!(b.notes.is_empty() && b.events.is_empty(), "{:?}", b.notes);
    // A tab whose attach failed isn't this connection's either.
    b.on_relay(attach(2, 10));
    b.on_extension(r#"{"id":2,"error":"Tab 10 is not owned by this client"}"#.into());
    b.on_extension(detach(10, "target_closed"));
    assert!(b.notes.is_empty());
    // A tab of its own taken away: the bridge attaches it again; nothing is noted, and Playwright hears nothing.
    let out = b.on_extension(detach(7, "target_closed"));
    assert!(out.relay.is_empty() && b.notes.is_empty());
    assert_eq!(sent(&out)[0]["method"], "chrome.debugger.attach");
}

pub(super) fn answer(id: &Value, result: Value) -> String {
    json!({"id": id, "result": result}).to_string()
}

/// Chrome takes the tab away while it's still open (the person's password manager put its menu in it): the bridge
/// attaches it again as soon as Chrome lets it, sets the session up as Playwright had it, and the commands that
/// came meanwhile go on. Playwright never hears the tab went, so the agent carries on in the same tab.
#[test]
fn a_tab_taken_away_is_got_back_with_playwrights_setup_and_the_waiting_commands() {
    let mut b = attached_to_7();
    // Playwright's setup of the tab, and commands that aren't setup.
    for (id, method, params) in [
        (10, "Page.enable", json!({})),
        (11, "Runtime.enable", json!({})),
        (12, "Page.addScriptToEvaluateOnNewDocument", json!({"source": "pw", "worldName": "u"})),
        (13, "Network.getResponseBody", json!({"requestId": "r"})),
        (14, "Target.setAutoAttach", json!({"autoAttach": true})),
        (15, "Emulation.setEmulatedMedia", json!({"media": ""})),
        (16, "Emulation.setEmulatedMedia", json!({"media": "print"})),
        (17, "Page.createIsolatedWorld", json!({"frameId": "F", "worldName": "u"})),
    ] {
        let c = command(id, 7, method, params);
        assert_eq!(b.on_relay(c.clone()).extension, vec![c]);
    }
    // A frame's own session isn't the tab's setup.
    let child = json!({"id": 18, "method": "chrome.debugger.sendCommand",
            "params": [{"tabId": 7, "sessionId": "S"}, "Network.enable", {}]});
    b.on_relay(child.to_string());
    let script = json!({"id": 12, "result": {"identifier": "1"}}).to_string();
    assert_eq!(b.on_extension(script.clone()).relay, vec![script], "Playwright's answer goes on");

    // Taken away: the bridge tries at once; Chrome refuses while the menu's frame is there.
    let out = b.on_extension(detach(7, "target_closed"));
    assert!(out.relay.is_empty(), "Playwright doesn't hear it");
    let try1 = sent(&out)[0].clone();
    assert_eq!(try1["params"], json!([{"tabId": 7}, "1.3"]));
    let waiting = command(20, 7, "Runtime.callFunctionOn", json!({"functionDeclaration": "() => 1"}));
    assert_eq!(b.on_relay(waiting.clone()), Out::default(), "the command waits");
    let refused = json!({"id": try1["id"], "error": "Cannot access a chrome-extension:// URL of different extension"});
    assert_eq!(b.on_extension(refused.to_string()), Out::default());
    let now = Instant::now();
    assert_eq!(b.expire(now), Out::default(), "not yet");
    let out = b.expire(now + REATTACH_EVERY);
    let try2 = sent(&out)[0].clone();
    assert_eq!(try2["method"], "chrome.debugger.attach");

    // Attached again: the tab's own command (focus emulation; with hiding on, the script and its binding too),
    // Playwright's setup (once each, the last of a kind), then what waited.
    // Chrome says attached: first a probe, and only once it answers, the rest.
    let out = b.on_extension(answer(&try2["id"], json!({})));
    let probe = sent(&out)[0].clone();
    assert_eq!((sent(&out).len(), probe["params"][1].as_str()), (1, Some("Target.getTargetInfo")));
    let out = b.on_extension(answer(&probe["id"], json!({"targetInfo": {"url": "https://example.com/"}})));
    assert!(out.relay.is_empty());
    let methods: Vec<String> = sent(&out).iter().map(|m| m["params"][1].as_str().unwrap_or("?").to_string()).collect();
    assert_eq!(
        methods,
        [
            "Emulation.setFocusEmulationEnabled",
            "Page.enable",
            "Runtime.enable",
            "Page.addScriptToEvaluateOnNewDocument",
            "Target.setAutoAttach",
            "Emulation.setEmulatedMedia",
            "Page.createIsolatedWorld",
            "Target.getTargetInfo",
        ]
    );
    assert_eq!(sent(&out)[5]["params"][2]["media"], "print");
    // The guard's look at the page (sc-12017), then what waited, as it came.
    assert_eq!(answer_look(&mut b, &out).extension, vec![waiting], "the waiting command, as it came");
    assert!(b.notes.is_empty());
    assert!(b.events.iter().any(|e| e.starts_with("got tab 7 back")), "{:?}", b.events);
    // The init script has a new identifier now: removing it by the old one reaches the new one.
    let replayed = sent(&out)[3]["id"].clone();
    b.on_extension(answer(&replayed, json!({"identifier": "4"})));
    let remove = b.on_relay(command(21, 7, "Page.removeScriptToEvaluateOnNewDocument", json!({"identifier": "1"})));
    assert_eq!(sent(&remove)[0]["params"][2]["identifier"], "4");
    // Gone from the setup too: a second re-attach doesn't send it again.
    let out = b.on_extension(detach(7, "target_closed"));
    let again = sent(&out)[0]["id"].clone();
    let out = b.on_extension(answer(&again, json!({})));
    let probe = sent(&out)[0]["id"].clone();
    let out = b.on_extension(answer(&probe, json!({"targetInfo": {"url": "https://example.com/"}})));
    let methods: Vec<String> = sent(&out).iter().map(|m| m["params"][1].to_string()).collect();
    assert_eq!(methods.iter().filter(|m| m.contains("addScriptToEvaluateOnNewDocument")).count(), 0, "{methods:?}");
}

/// Fleetlayer for Chrome lets go of a tab the bridge is getting back (`released`, from #301): the command waiting
/// for it is answered with an error at once, and Playwright hears the detach with its real reason, instead of the
/// command hanging until its caller gives up (sc-11973 follow-up).
#[test]
fn a_tab_released_while_being_got_back_answers_what_waited() {
    for reason in ["released", "canceled_by_user"] {
        let mut b = guarded_7();
        b.on_extension(detach(7, "target_closed"));
        let waiting = command(20, 7, "Runtime.evaluate", json!({"expression": "1"}));
        assert_eq!(b.on_relay(waiting), Out::default(), "the command waits");
        let out = b.on_extension(detach(7, reason));
        let answered: Vec<Value> = out.relay.iter().filter_map(|m| serde_json::from_str(m).ok()).collect();
        assert!(
            answered.iter().any(|m| m["id"] == 20 && m["error"].to_string().contains(&format!("let go ({reason})"))),
            "{reason}: {:?}",
            out.relay
        );
        assert!(out.relay.iter().any(|m| m.contains(ON_DETACH) && m.contains(reason)), "{reason}: {:?}", out.relay);
        assert!(b.events.iter().any(|e| e.contains("let go")), "{:?}", b.events);
    }
}

/// A bridge with the guard on that has attached tab 7, on an ordinary page.
fn guarded_7() -> Bridge {
    let mut b = Bridge::new(None);
    b.guard = crate::browser_guard::Guard::from_env_value("https://dash.example");
    b.on_relay(attach(1, 7));
    let out = b.on_extension(json!({"id": 1, "result": {}}).to_string());
    let look = sent(&out).into_iter().find(|m| m["params"][1] == "Target.getTargetInfo").unwrap()["id"].clone();
    let out = b.on_extension(answer(&look, json!({"targetInfo": {"url": "https://example.com/"}})));
    assert_eq!(out.relay.len(), 1, "the attach goes on");
    b
}

/// A cookie read's answer reaches Playwright without the fleet's own cookies (sc-12034).
#[test]
fn a_cookie_read_comes_back_without_the_fleets_cookies() {
    let mut b = guarded_7();
    let read = command(30, 7, "Network.getAllCookies", json!({}));
    assert_eq!(b.on_relay(read.clone()).extension, vec![read]);
    let cookies = json!({"id": 30, "result": {"cookies": [
        {"name": "session", "domain": "dash.example", "httpOnly": true},
        {"name": "mine", "domain": "example.com"},
    ]}});
    let out = b.on_extension(cookies.to_string());
    let answer: Value = serde_json::from_str(&out.relay[0]).unwrap();
    assert_eq!(answer["result"]["cookies"], json!([{"name": "mine", "domain": "example.com"}]));
    // The client chooses ids: a harmless command and a cookie read under the same one still can't get the cookies
    // through, whichever answer comes first.
    let harmless = command(31, 7, "Runtime.evaluate", json!({"expression": "1"}));
    let read = command(31, 7, "Network.getAllCookies", json!({}));
    b.on_relay(harmless);
    b.on_relay(read);
    b.on_extension(json!({"id": 31, "result": {"result": {"type": "number", "value": 1}}}).to_string());
    let out = b.on_extension(cookies.to_string().replace("30", "31"));
    let answer: Value = serde_json::from_str(&out.relay[0]).unwrap();
    assert_eq!(answer["result"]["cookies"], json!([{"name": "mine", "domain": "example.com"}]));
}

/// Seen on Nathan's Mac (2 Dec 2026, 21:05 and 21:57 UTC): Chrome let the bridge attach the tab again and answered
/// the probe, then failed everything after it (focus emulation, interception, the guard's look at the page) with
/// 1Password's frame still in the tab. The guard called the page unknown and refused every command "for one of the
/// fleet's own pages" until the page moved, which it never did: the agent lost the tab. Now a tab got back that
/// fails the guard's look is still taken: the bridge lets go, tries again, and the waiting commands go on once it
/// answers.
#[test]
fn a_tab_got_back_that_fails_its_first_commands_is_tried_again_not_refused() {
    let mut b = guarded_7();
    let out = b.on_extension(detach(7, "target_closed"));
    let try1 = sent(&out)[0]["id"].clone();
    let waiting = command(20, 7, "Runtime.callFunctionOn", json!({"functionDeclaration": "() => 1"}));
    assert_eq!(b.on_relay(waiting.clone()), Out::default(), "the command waits");
    let out = b.on_extension(answer(&try1, json!({})));
    let probe = sent(&out)[0]["id"].clone();
    let out = b.on_extension(answer(&probe, json!({"targetInfo": {"url": "https://example.com/"}})));
    // Got back: its own commands and the guard's look at the page; then the look fails.
    let look = sent(&out).into_iter().find(|m| m["params"][1] == "Target.getTargetInfo").unwrap()["id"].clone();
    let failed = json!({"id": look, "error": "Debugger is not attached to the tab with id: 7."}).to_string();
    let out = b.on_extension(failed);
    assert!(out.relay.is_empty(), "nothing refused: {out:?}");
    assert_eq!(sent(&out)[0]["method"], "chrome.debugger.detach", "let go");
    assert!(!b.guard.unknown_tab(7), "not called unknown");
    assert!(!b.events.iter().any(|e| e.contains("couldn't tell where")), "{:?}", b.events);
    // A second later: attached again, and this time it answers.
    let out = b.expire(Instant::now() + REATTACH_EVERY);
    let try2 = sent(&out)[0].clone();
    assert_eq!(try2["method"], "chrome.debugger.attach");
    let out = b.on_extension(answer(&try2["id"], json!({})));
    let probe = sent(&out)[0]["id"].clone();
    let out = b.on_extension(answer(&probe, json!({"targetInfo": {"url": "https://example.com/"}})));
    let look = sent(&out).into_iter().find(|m| m["params"][1] == "Target.getTargetInfo").unwrap()["id"].clone();
    let out = b.on_extension(answer(&look, json!({"targetInfo": {"url": "https://example.com/"}})));
    assert_eq!(out.extension, vec![waiting], "the waiting command goes on");
    assert!(out.relay.is_empty());
}

/// An extension that can't detach a tab and keep it answers the bridge's let-go with an error. That leaves the
/// debugger attached, so getting the tab back finds the same stuck tab: the refusal goes in the log, never dropped.
#[test]
fn a_let_go_the_extension_refuses_is_logged() {
    let mut b = guarded_7();
    let out = b.on_extension(detach(7, "target_closed"));
    let try1 = sent(&out)[0]["id"].clone();
    let out = b.on_extension(answer(&try1, json!({})));
    let probe = sent(&out)[0]["id"].clone();
    let out = b.on_extension(json!({"id": probe, "error": "Debugger is not attached to the tab with id: 7."}).to_string());
    let release = sent(&out)[0].clone();
    assert_eq!(release["method"], "chrome.debugger.detach", "let go");
    let refused = json!({"id": release["id"], "error": "Unknown method: chrome.debugger.detach"}).to_string();
    let out = b.on_extension(refused);
    assert_eq!(out, Out::default(), "nothing more to send");
    assert!(
        b.events.iter().any(|e| e == "couldn't let go of tab 7 before getting it back: Unknown method: chrome.debugger.detach"),
        "{:?}",
        b.events
    );
}

/// Chrome refuses a command with "Cannot access a chrome-extension:// URL of different extension" without
/// detaching (another extension's frame in the tab): the command fails as it came, and the bridge lets go of the
/// tab and gets it back a second later, holding what comes meanwhile (talira launch's lost tabs, 3 Dec 2026).
/// A tab let go for another extension's frame that won't attach again: Chrome's reason is written down once, not
/// every second, and after a minute the bridge stops trying and Playwright hears the tab went, so the agent can
/// open another (3 Dec 2026, 01:51Z: ten minutes of failed attaches, every command failing as busy meanwhile).
#[test]
fn a_tab_let_go_for_a_frame_that_stays_is_given_up_after_a_minute() {
    let mut b = attached_to_7();
    b.on_relay(command(20, 7, "Page.navigate", json!({"url": "https://example.com/"})));
    let refused =
        json!({"id": 20, "error": "Cannot access a chrome-extension:// URL of different extension"}).to_string();
    b.on_extension(refused);
    let start = Instant::now();
    b.events.clear();
    for i in 1..=3u32 {
        let out = b.expire(start + REATTACH_EVERY * (2 * i));
        let again = sent(&out)[0].clone();
        assert_eq!(again["method"], "chrome.debugger.attach");
        let no = json!({"id": again["id"], "error": "Cannot access a chrome-extension:// URL of different extension"});
        assert_eq!(b.on_extension(no.to_string()), Out::default());
    }
    let said: Vec<&String> = b.events.iter().filter(|e| e.contains("won't attach tab 7 again")).collect();
    assert_eq!(said.len(), 1, "once, not every try: {:?}", b.events);
    assert!(said[0].contains("chrome-extension://"), "{said:?}");
    let out = b.expire(start + REATTACH_FRAME_FOR + REATTACH_EVERY * 8);
    assert!(
        out.relay.iter().any(|m| m.contains(ON_DETACH) && m.contains("target_closed")),
        "Playwright hears the tab went: {out:?}"
    );
    assert!(b.events.iter().any(|e| e.contains("couldn't get tab 7 back (another extension's frame")));
}

#[test]
fn a_command_refused_for_another_extensions_frame_starts_getting_the_tab_back() {
    let mut b = attached_to_7();
    let nav = command(20, 7, "Page.navigate", json!({"url": "https://example.com/"}));
    assert_eq!(b.on_relay(nav.clone()).extension, vec![nav]);
    let refused =
        json!({"id": 20, "error": "Cannot access a chrome-extension:// URL of different extension"}).to_string();
    let out = b.on_extension(refused.clone());
    assert_eq!(out.relay, vec![refused], "the command fails as it came");
    assert_eq!(sent(&out)[0]["method"], "chrome.debugger.detach", "let go");
    let waiting = command(21, 7, "Runtime.callFunctionOn", json!({}));
    assert_eq!(b.on_relay(waiting.clone()), Out::default(), "the next command waits");
    let out = b.expire(Instant::now() + REATTACH_EVERY);
    let again = sent(&out)[0].clone();
    assert_eq!(again["method"], "chrome.debugger.attach");
    let out = b.on_extension(answer(&again["id"], json!({})));
    let probe = sent(&out)[0]["id"].clone();
    let out = b.on_extension(answer(&probe, json!({"targetInfo": {"url": "https://example.com/"}})));
    let out = answer_look(&mut b, &out);
    assert_eq!(*out.extension.last().unwrap(), waiting, "the waiting command goes on once it's back");
    // Any other error is the command's own: nothing happens to the tab.
    b.on_relay(command(22, 7, "Page.navigate", json!({"url": "x"})));

    let out = b.on_extension(json!({"id": 22, "error": "Cannot navigate to invalid URL"}).to_string());
    assert!(out.extension.is_empty() && out.relay.len() == 1, "{out:?}");
}

/// A tab the guard couldn't place (its look failed when it was first attached) isn't refused for good: the next
/// command for it makes the bridge look again, and goes on once the page is known to be an ordinary one. A tab
/// that really is on one of the fleet's own pages stays refused.
#[test]
fn a_tab_the_guard_couldnt_place_is_looked_at_again_when_a_command_comes() {
    let mut b = Bridge::new(None);
    b.guard = crate::browser_guard::Guard::from_env_value("https://dash.example");
    b.on_relay(attach(1, 7));
    let out = b.on_extension(json!({"id": 1, "result": {}}).to_string());
    let look = sent(&out).into_iter().find(|m| m["params"][1] == "Target.getTargetInfo").unwrap()["id"].clone();
    let out = b.on_extension(json!({"id": look, "error": "Cannot access contents of url"}).to_string());
    assert_eq!(out.relay.len(), 1, "the attach goes on, the tab refused for now");
    assert!(b.guard.unknown_tab(7));
    let c = command(2, 7, "Runtime.callFunctionOn", json!({}));
    let out = b.on_relay(c.clone());
    assert!(out.relay.is_empty(), "held, not refused: {out:?}");
    let ask = sent(&out)[0].clone();
    assert_eq!(ask["params"][1], "Target.getTargetInfo");
    // A second command meanwhile is refused, not asked about twice.
    assert_eq!(b.on_relay(command(3, 7, "Runtime.callFunctionOn", json!({}))).relay.len(), 1);
    let out = b.on_extension(answer(&ask["id"], json!({"targetInfo": {"url": "https://example.com/"}})));
    assert_eq!(out.extension, vec![c], "known now: it goes on");
    assert!(!b.guard.unknown_tab(7));

    // On the dashboard, looked at again: still refused, as the fleet's own page.
    let mut b = Bridge::new(None);
    b.guard = crate::browser_guard::Guard::from_env_value("https://dash.example");
    b.on_relay(attach(1, 7));
    let out = b.on_extension(json!({"id": 1, "result": {}}).to_string());
    let look = sent(&out).into_iter().find(|m| m["params"][1] == "Target.getTargetInfo").unwrap()["id"].clone();
    b.on_extension(json!({"id": look, "error": "x"}).to_string());
    let out = b.on_relay(command(2, 7, "Runtime.callFunctionOn", json!({})));
    let ask = sent(&out)[0]["id"].clone();
    let out = b.on_extension(answer(&ask, json!({"targetInfo": {"url": "https://dash.example/access"}})));
    assert!(out.extension.is_empty(), "{out:?}");
    assert!(out.relay[0].contains("Fleetlayer refused this"), "{out:?}");
}

/// Chrome can accept the attach while the other extension's frame is still in the tab, and then fail every
/// command (seen on a Mac with 1Password's menu frame): the probe fails, the bridge lets go and tries again a second
/// later, and the waiting commands stay waiting instead of reaching a tab that doesn't answer.
#[test]
fn an_attach_that_doesnt_answer_is_let_go_and_tried_again() {
    let mut b = attached_to_7();
    let out = b.on_extension(detach(7, "target_closed"));
    let try1 = sent(&out)[0]["id"].clone();
    let waiting = command(20, 7, "Runtime.callFunctionOn", json!({}));
    assert_eq!(b.on_relay(waiting.clone()), Out::default());
    let out = b.on_extension(answer(&try1, json!({})));
    let probe = sent(&out)[0]["id"].clone();
    let failed = json!({"id": probe, "error": "Cannot access a chrome-extension:// URL of different extension"});
    let out = b.on_extension(failed.to_string());
    assert!(out.relay.is_empty(), "nothing goes on: {out:?}");
    let release = sent(&out);
    assert_eq!(release.len(), 1);
    assert_eq!(release[0]["method"], "chrome.debugger.detach");
    assert_eq!(b.on_extension(answer(&release[0]["id"], json!({}))), Out::default());
    let now = Instant::now();
    assert_eq!(b.expire(now), Out::default(), "not yet");
    let out = b.expire(now + REATTACH_EVERY);
    let try2 = sent(&out)[0]["id"].clone();
    assert_eq!(sent(&out)[0]["method"], "chrome.debugger.attach");
    // This time it answers: the session's setup, then the command that waited.
    let out = b.on_extension(answer(&try2, json!({})));
    let probe = sent(&out)[0]["id"].clone();
    let out = b.on_extension(answer(&probe, json!({"targetInfo": {"url": "https://example.com/"}})));
    let out = answer_look(&mut b, &out);
    assert_eq!(*out.extension.last().unwrap(), waiting);
    assert!(b.events.iter().any(|e| e.contains("doesn't answer yet")), "{:?}", b.events);
}

/// The Playwright Extension from 0.7 drops a tab Chrome detached and gives it to the client again (a
/// `chrome.tabs.onCreated`) once Chrome lets it attach; until then an attach is refused as not the client's
/// (sc-11973: every tab a frame took for a moment was lost). The bridge keeps trying, Playwright doesn't hear of a
/// second page, and the command that waited goes on in the same tab.
#[test]
fn a_tab_the_extension_gives_back_after_a_detach_is_the_same_page() {
    let mut b = attached_to_7();
    let start = Instant::now();
    let out = b.on_extension(detach(7, "target_closed"));
    let try1 = sent(&out)[0]["id"].clone();
    let waiting = command(20, 7, "Runtime.callFunctionOn", json!({"functionDeclaration": "() => 1"}));
    assert_eq!(b.on_relay(waiting.clone()), Out::default(), "the command waits");
    let out = b.on_extension(json!({"id": try1, "error": "Tab 7 is not owned by this client"}).to_string());
    assert!(out.relay.is_empty() && b.notes.is_empty(), "not given up: {out:?}");
    assert_eq!(b.expire(start + Duration::from_millis(500)).relay, Vec::<String>::new());

    // The extension gives it back: Playwright doesn't hear of it, and the bridge attaches at once.
    let given = json!({"method": ON_CREATED, "params": [{"id": 7, "url": "https://example.com/"}]}).to_string();
    let out = b.on_extension(given);
    assert!(out.relay.is_empty(), "no second page for Playwright: {out:?}");
    let try2 = sent(&out)[0].clone();
    assert_eq!(try2["method"], "chrome.debugger.attach");
    let out = b.on_extension(answer(&try2["id"], json!({})));
    let probe = sent(&out)[0]["id"].clone();
    let out = b.on_extension(answer(&probe, json!({"targetInfo": {"url": "https://example.com/"}})));
    let out = answer_look(&mut b, &out);
    assert_eq!(*out.extension.last().unwrap(), waiting);
    // Long after, nothing gives it up.
    assert!(b.expire(start + REATTACH_FRAME_FOR * 2).relay.is_empty());
    assert!(b.notes.is_empty());

    // A tab nobody is getting back still reaches Playwright.
    let other = json!({"method": ON_CREATED, "params": [{"id": 8, "url": "https://example.com/"}]}).to_string();
    assert_eq!(b.on_extension(other.clone()).relay, vec![other]);
}

#[test]
fn a_tab_that_cant_be_got_back_goes_as_before_and_waiting_commands_fail_with_what_to_do() {
    // Still not the session's, with nobody at it (another extension's frame stayed, or the person dragged it out
    // of the group, which the extension doesn't tell apart): after a minute, Playwright hears it went, as before.
    let mut b = attached_to_7();
    let start = Instant::now();
    let out = b.on_extension(detach(7, "target_closed"));
    let try1 = sent(&out)[0]["id"].clone();
    b.on_relay(command(5, 7, "Input.dispatchMouseEvent", json!({})));
    let out = b.on_extension(json!({"id": try1, "error": "Tab 7 is not owned by this client"}).to_string());
    assert!(out.relay.is_empty(), "not yet: the extension may give it back");
    assert!(b.expire(start + Duration::from_secs(5)).relay.is_empty(), "not after five seconds either");
    let out = b.expire(start + REATTACH_FRAME_FOR + Duration::from_millis(10));
    let relay: Vec<Value> = out.relay.iter().map(|m| serde_json::from_str(m).unwrap()).collect();
    assert_eq!(relay[0]["id"], 5);
    assert!(relay[0]["error"].as_str().unwrap().starts_with("Fleetlayer: Chrome took this tab away"));
    assert_eq!(relay[1], json!({"method": ON_DETACH, "params": [{"tabId": 7}, "target_closed"]}));
    assert_eq!(b.notes, [Note::Detached { tab: 7, reason: "target_closed".into() }], "the node explains it");

    // Still taken while the person keeps the menu open: a command fails after a while with what to do, and the
    // bridge keeps trying, for ten minutes.
    let mut b = attached_to_7();
    let person = json!({"method": "chrome.debugger.onEvent", "params": [{"tabId": 7}, "Runtime.bindingCalled",
            {"name": PERSON_BINDING, "payload": "", "executionContextId": 30}]});
    b.on_extension(person.to_string());
    let start = Instant::now();
    let out = b.on_extension(detach(7, "target_closed"));
    // The extension (0.7 on) answers "not owned" for as long as the frame is there: still kept.
    let refused = json!({"id": sent(&out)[0]["id"], "error": "Tab 7 is not owned by this client"});
    assert!(b.on_extension(refused.to_string()).relay.is_empty());
    b.on_relay(command(6, 7, "Runtime.callFunctionOn", json!({})));
    let out = b.expire(start + HOLD + Duration::from_millis(10));
    let busy: Value = serde_json::from_str(&out.relay[0]).unwrap();
    assert_eq!(busy, json!({"id": 6, "error": BUSY}));
    let out = b.expire(start + REATTACH_FRAME_FOR + Duration::from_millis(10));
    assert!(out.relay.is_empty(), "the person may still be filling: {out:?}");
    let out = b.expire(start + REATTACH_FOR + Duration::from_millis(10));
    assert_eq!(out.relay, vec![detach(7, "target_closed")]);
    assert_eq!(b.notes.len(), 1);

    // Closed meanwhile: what waited fails, and the closing goes on as it came.
    let mut b = attached_to_7();
    b.on_extension(detach(7, "target_closed"));
    b.on_relay(command(8, 7, "Page.enable", json!({})));
    let removed = r#"{"method":"chrome.tabs.onRemoved","params":[7,{}]}"#.to_string();
    let out = b.on_extension(removed.clone());
    assert_eq!(out.relay[0], json!({"id": 8, "error": "Fleetlayer: the tab was closed."}).to_string());
    assert_eq!(out.relay[1], removed);
    assert_eq!(b.notes, [Note::Removed { tab: 7 }]);
}

fn world_created(tab: i64, id: i64, name: &str) -> String {
    json!({"method": "chrome.debugger.onEvent", "params": [{"tabId": tab}, "Runtime.executionContextCreated",
            {"context": {"id": id, "name": name, "auxData": {"isDefault": false, "type": "isolated"}}}]})
    .to_string()
}

fn calls(out: &Out) -> Vec<(i64, String)> {
    sent(out)
        .iter()
        .filter(|m| m["params"][1] == "Runtime.evaluate" && m["params"][2]["contextId"].is_i64())
        .map(|m| {
            let p = &m["params"][2];
            (p["contextId"].as_i64().unwrap(), p["expression"].as_str().unwrap().to_string())
        })
        .collect()
}

/// The person can fill the tab from their password manager: the marks come off when it's shown to them, or when
/// they click or type in it, and go back on just before the agent acts on its fields again.
#[test]
fn a_tab_taken_away_that_nobody_touched_is_given_up_after_a_minute() {
    // The agent clicked a page's "copy" button and a password manager's offer took the tab, in a tab the person
    // never looked at: nobody will close it, so the agent hears the tab went and opens a new one.
    let mut b = attached_to_7();
    b.on_relay(command(5, 7, "Input.dispatchMouseEvent", json!({})));
    let start = Instant::now();
    b.on_extension(detach(7, "target_closed"));
    b.on_relay(command(6, 7, "Runtime.callFunctionOn", json!({})));
    let out = b.expire(start + HOLD + Duration::from_millis(10));
    assert_eq!(serde_json::from_str::<Value>(&out.relay[0]).unwrap(), json!({"id": 6, "error": BUSY}));
    assert!(BUSY.contains("open a new tab"), "the agent knows what to do if it lasts");
    b.on_relay(command(7, 7, "Runtime.callFunctionOn", json!({})));
    let out = b.expire(start + REATTACH_FRAME_FOR - Duration::from_millis(10));
    assert_eq!(out.relay, vec![json!({"id": 7, "error": BUSY}).to_string()], "not given up yet");
    let out = b.expire(start + REATTACH_FRAME_FOR + Duration::from_millis(10));
    assert_eq!(out.relay, vec![detach(7, "target_closed")], "Playwright hears the tab went");
    assert!(b.events.iter().any(|e| e.contains("couldn't get tab 7 back") && e.contains("nobody at it")));
    assert_eq!(b.notes, [Note::Detached { tab: 7, reason: "target_closed".into() }]);

    // Shown to the person to sign in (browser_focus with password_manager: true): ten minutes, as before.
    let mut b = Bridge::new(Some("secret".into()));
    b.on_relay(attach(1, 7));
    b.on_extension(r#"{"id":1,"result":{}}"#.to_string());
    let own = sent(&b.on_relay(eval(40, &marker("secret", 1, &format!("{PENDING}{WITH_PASSWORD_MANAGER}")))));
    b.on_extension(answer(&own[0]["id"], json!({})));
    let start = Instant::now();
    b.on_extension(detach(7, "target_closed"));
    let out = b.expire(start + REATTACH_FRAME_FOR + Duration::from_millis(10));
    assert!(!out.relay.iter().any(|m| m.contains(ON_DETACH)), "the person is signing in: {out:?}");
    let out = b.expire(start + REATTACH_FOR + Duration::from_millis(10));
    assert!(out.relay.iter().any(|m| m.contains(ON_DETACH)));
}

#[test]
fn the_marks_come_off_for_the_person_and_go_back_on_for_the_agent() {
    let mut b = Bridge::new(Some("secret".into()));
    b.hide_password_managers = true;
    b.on_relay(attach(1, 7));
    b.on_extension(r#"{"id":1,"result":{}}"#.to_string());
    // The script's world in the tab's document (the page's own world and a frame's session don't count).
    b.on_extension(world_created(7, 30, "fleetlayer"));
    b.on_extension(world_created(7, 31, ""));
    // browser_focus shows the tab: the marks stay on (the person only looks at it)...
    let own = sent(&b.on_relay(eval(39, &marker("secret", 1, PENDING))));
    let out = b.on_extension(answer(&own[0]["id"], json!({})));
    assert!(calls(&out).is_empty(), "{out:?}");
    // ...and come off only when the agent says the person signs in there (password_manager: true).
    let own = sent(&b.on_relay(eval(40, &marker("secret", 2, &format!("{PENDING}{WITH_PASSWORD_MANAGER}")))));
    let out = b.on_extension(answer(&own[0]["id"], json!({})));
    assert_eq!(calls(&out), [(30, "globalThis.__fleetlayerQuiet?.set(false)".to_string())]);
    // A snapshot or a read doesn't put them back.
    let read = command(41, 7, "Runtime.callFunctionOn", json!({"functionDeclaration": "(i) => i.ariaSnapshot()"}));
    assert_eq!(b.on_relay(read.clone()).extension, vec![read]);
    // The page navigates: the new document is the person's too.
    b.on_extension(
        json!({"method": "chrome.debugger.onEvent",
            "params": [{"tabId": 7}, "Runtime.executionContextDestroyed", {"executionContextId": 30}]})
        .to_string(),
    );
    let out = b.on_extension(world_created(7, 32, "fleetlayer"));
    assert_eq!(calls(&out), [(32, "globalThis.__fleetlayerQuiet?.set(false)".to_string())]);
    // The agent fills a field: the marks go on first, then its command.
    let fill = command(
        42,
        7,
        "Runtime.callFunctionOn",
        json!({"functionDeclaration": "([injected, node, value3]) => injected.fill(node, value3)"}),
    );
    let out = b.on_relay(fill.clone());
    assert_eq!(calls(&out), [(32, format!("globalThis.__fleetlayerQuiet?.agent({AGENT_QUIET_MS})"))]);
    assert_eq!(*out.extension.last().unwrap(), fill);
    // Typing straight after: said at most once a second.
    let key = command(43, 7, "Input.dispatchKeyEvent", json!({}));
    assert_eq!(b.on_relay(key.clone()).extension, vec![key.clone()]);
    // The script says the person clicked: only the bridge hears it, and the agent's next input says so again at
    // once.
    let person = json!({"method": "chrome.debugger.onEvent", "params": [{"tabId": 7}, "Runtime.bindingCalled",
            {"name": PERSON_BINDING, "payload": "", "executionContextId": 32}]});
    assert_eq!(b.on_extension(person.to_string()), Out::default());
    assert!(b.events.iter().any(|e| e.contains("the person is using tab 7")), "{:?}", b.events);
    let out = b.on_relay(key.clone());
    assert_eq!(calls(&out).len(), 1);
    // Another binding passes, and so does a world of the same name in a frame's session.
    let other = json!({"method": "chrome.debugger.onEvent", "params": [{"tabId": 7}, "Runtime.bindingCalled",
            {"name": "__playwright__binding__", "payload": "{}", "executionContextId": 31}]});
    assert_eq!(b.on_extension(other.to_string()).relay.len(), 1);
    // The person signs in again, then the agent opens another page in the tab: that ends it (sc-10201), so the
    // next document keeps its marks, where a page that focuses a field on load would otherwise bring the
    // person's password manager in and take the tab.
    assert_eq!(b.on_extension(person.to_string()), Out::default());
    let go = command(44, 7, "Page.navigate", json!({"url": "https://example.com/add"}));
    let out = b.on_relay(go.clone());
    assert_eq!(calls(&out), [(32, format!("globalThis.__fleetlayerQuiet?.agent({AGENT_QUIET_MS})"))]);
    assert_eq!(*out.extension.last().unwrap(), go);
    let out = b.on_extension(world_created(7, 33, "fleetlayer"));
    assert!(calls(&out).is_empty(), "the new page isn't the person's: {out:?}");
}

#[test]
fn notes_read_back_as_written() {
    for n in [Note::Detached { tab: 7, reason: "canceled_by_user".into() }, Note::Removed { tab: -1 }] {
        assert_eq!(Note::parse(&n.line(1_796_000_000)), Some((1_796_000_000, n)));
    }
    assert_eq!(Note::parse("1 detached x target_closed"), None);
    assert_eq!(Note::parse("1 opened 7"), None);
}

#[test]
fn a_failed_quiet_autofill_is_logged_and_the_attach_still_goes_through() {
    let mut b = Bridge::new(None);
    b.hide_password_managers = true;
    b.on_relay(attach(1, 7));
    let ok = r#"{"id":1,"result":{}}"#.to_string();
    let out = b.on_extension(ok.clone());
    assert_eq!(answer_look(&mut b, &out).relay, vec![ok]);
    let quiet = sent(&out)[1]["id"].as_u64().unwrap();
    let refused = json!({"id": quiet, "error": "Page.addScriptToEvaluateOnNewDocument is not allowed"});
    assert_eq!(b.on_extension(refused.to_string()), Out::default(), "the relay never sees it");
    assert_eq!(b.events, ["couldn't keep password managers' menus out of tab 7"]);
}

/// The script itself, in a real Chrome: fields there at the start, added later, nested, and a page that turns an
/// attribute off are all marked, and nothing throws. Turned off, what the page had is back and new fields stay
/// unmarked; the agent's word marks them all again. Chrome runs it here in the page's own world (in use, Playwright's
/// tab runs it in an isolated one, which sees the same document). Skipped where there's no Chrome, except in CI.
#[test]
fn the_script_marks_every_field_in_a_real_browser() {
    let names = ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser"].map(String::from);
    let chrome = std::env::var("FLEETLAYER_TEST_CHROME")
        .into_iter()
        .chain(names)
        .find(|name| std::process::Command::new(name).arg("--version").output().is_ok_and(|o| o.status.success()));
    let Some(chrome) = chrome else {
        assert!(std::env::var_os("CI").is_none(), "CI has Chrome: the script must be tried in it");
        eprintln!("no Chrome here: the script isn't tried in a browser");
        return;
    };
    let page = format!(
        r#"<!doctype html><html><body><form><input id="a"><select id="b" class="input"></select></form>
<script>{QUIET_AUTOFILL}</script>
<script>
  const out = [];
  window.onerror = (m) => out.push("error " + m);
  const marked = el => el.getAttribute("data-1p-ignore") === "" && el.getAttribute("data-lpignore") === "true"
    && el.hasAttribute("data-bwignore");
  out.push("start " + marked(document.getElementById("a")) + " " + marked(document.getElementById("b")));
  const div = document.createElement("div");
  div.innerHTML = '<p><textarea id="c"></textarea><input id="d" type="email"></p>';
  document.body.append(div);
  const e = document.createElement("input");
  e.setAttribute("data-lpignore", "false");
  document.body.append(e);
  // An inline editor that opens later with a year and a date field (where 1Password offered to fill a year, and the
  // tab was taken away): marked before anything can focus them, in the same task.
  const editor = document.createElement("div");
  editor.innerHTML = '<span><input id="y" inputmode="numeric" placeholder="Year" autocomplete="bday-year"><input id="dt" type="date"></span>';
  document.body.append(editor);
  queueMicrotask(() => out.push("editor " + marked(document.getElementById("y")) + " " + marked(document.getElementById("dt"))));
  // A password manager's focus listener, added after the script as an extension's is: a field a page adds and focuses
  // in the same task (a React autofocus, Apple's key name) is marked by the time it hears of it.
  // Chrome may deliver the focus event at once or after the task's microtasks: what the listener saw is told at the end.
  let focused = "never";
  addEventListener("focusin", ev => {{ if (ev.composedPath()[0].id === "n") focused = String(marked(ev.composedPath()[0])); }}, true);
  const n = document.createElement("input");
  n.id = "n";
  document.body.append(n);
  n.focus();
  // A component's fields, in its open shadow root: there when it's added, and added to it later.
  const host = document.createElement("div");
  const shadow = host.attachShadow({{mode: "open"}});
  shadow.innerHTML = '<input id="s1">';
  document.body.append(host);
  const s2 = document.createElement("input");
  setTimeout(() => shadow.append(s2), 0);
  setTimeout(() => {{
    out.push("shadow " + marked(shadow.getElementById("s1")) + " " + marked(s2));
    out.push("added " + marked(document.getElementById("c")) + " " + marked(document.getElementById("d")) + " " + marked(e));
    document.getElementById("a").setAttribute("data-lpignore", "false");
    document.getElementById("a").removeAttribute("data-1p-ignore");
    setTimeout(() => {{
      out.push("changed " + marked(document.getElementById("a")));
      // The person is at the tab: the marks come off, and what the page had is back.
      __fleetlayerQuiet.set(false);
      out.push("off " + marked(document.getElementById("a")) + " " + e.getAttribute("data-lpignore") + " "
        + document.getElementById("c").hasAttribute("data-1p-ignore"));
      const f = document.createElement("input");
      document.body.append(f);
      setTimeout(() => {{
        out.push("added " + f.hasAttribute("data-1p-ignore"));
        // The agent acts again: every field is marked.
        __fleetlayerQuiet.agent(3000);
        out.push("on " + marked(document.getElementById("a")) + " " + marked(e) + " " + marked(f));
        out.push("focused " + focused);
        document.title = "RESULT[" + out.join("|") + "]";
      }}, 10);
    }}, 10);
  }}, 10);
</script></body></html>"#
    );
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("page.html");
    std::fs::write(&file, page).unwrap();
    let out = std::process::Command::new(&chrome)
        .args(["--headless=new", "--no-sandbox", "--disable-gpu", "--virtual-time-budget=5000"])
        .arg(format!("--user-data-dir={}", dir.path().join("profile").display()))
        .arg("--dump-dom")
        .arg(format!("file://{}", file.display()))
        .output()
        .unwrap();
    let dom = String::from_utf8_lossy(&out.stdout);
    let result = dom.split("RESULT[").nth(1).and_then(|r| r.split(']').next()).unwrap_or_default();
    assert_eq!(
        result,
        "start true true|editor true true|shadow true true|added true true true|changed true|off false false false|added false|on true true true|focused true",
        "{dom}"
    );
}

/// The probe and the put, run in a real Chrome: only a focused password field of the right origin is filled, a
/// framework's own value tracking sees the change, and the form is submitted when asked.
#[test]
fn a_fill_types_into_the_focused_password_field_in_a_real_browser() {
    let names = ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser"].map(String::from);
    let chrome = std::env::var("FLEETLAYER_TEST_CHROME")
        .into_iter()
        .chain(names)
        .find(|name| std::process::Command::new(name).arg("--version").output().is_ok_and(|o| o.status.success()));
    let Some(chrome) = chrome else {
        assert!(std::env::var_os("CI").is_none(), "CI has Chrome: the fill must be tried in it");
        eprintln!("no Chrome here: the fill isn't tried in a browser");
        return;
    };
    // A file page's origin, as Chrome gives it.
    let put = |origin: &str, submit: bool| fill_put_js("s3cret\"</script>", origin, submit).replace("</", "<\\/");
    let page = format!(
        r#"<!doctype html><html><body><form id="f" onsubmit="event.preventDefault(); out.push('submitted')">
<input id="user"><input id="pw" type="password"></form>
<script>
  const out = [];
  window.onerror = (m) => out.push("error " + m);
  // Headless Chrome's page never has the focus; the bridge's tabs have focus emulation.
  document.hasFocus = () => true;
  const pw = document.getElementById("pw");
  // What React does: its own value property on the element, and an input listener that compares.
  let tracked = "";
  const proto = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value");
  Object.defineProperty(pw, "value", {{ get() {{ return proto.get.call(this); }}, set(v) {{ tracked = v; proto.set.call(this, v); }} }});
  pw.addEventListener("input", () => out.push("input " + (pw.value !== tracked)));
  document.getElementById("user").focus();
  out.push("user:" + eval({probe}) + ":" + eval({put_wrong}));
  pw.focus();
  out.push("probe:" + eval({probe}));
  out.push("other:" + eval({put_other}));
  out.push("put:" + eval({put_ok}) + ":" + (pw.value === 's3cret"</' + 'script>'));
  out.push("submit:" + eval({put_submit}));
  document.title = "RESULT[" + out.join("|") + "]";
  document.body.setAttribute("data-result", document.title);
</script></body></html>"#,
        probe = serde_json::to_string(FILL_PROBE_JS).unwrap(),
        put_wrong = serde_json::to_string(&put("file://", false)).unwrap(),
        put_other = serde_json::to_string(&put("https://example.com", false)).unwrap(),
        put_ok = serde_json::to_string(&put("file://", false)).unwrap(),
        put_submit = serde_json::to_string(&put("file://", true)).unwrap(),
    );
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("fill.html");
    std::fs::write(&file, page).unwrap();
    let out = std::process::Command::new(&chrome)
        .args(["--headless=new", "--no-sandbox", "--disable-gpu", "--virtual-time-budget=5000"])
        .arg(format!("--user-data-dir={}", dir.path().join("profile").display()))
        .arg("--dump-dom")
        .arg(format!("file://{}", file.display()))
        .output()
        .unwrap();
    let dom = String::from_utf8_lossy(&out.stdout);
    let result = dom.split("RESULT[").nth(1).and_then(|r| r.split(']').next()).unwrap_or_default();
    assert_eq!(
        result, "user::|probe:file://|other:origin|input true|put:filled:true|input true|submitted|submit:filled",
        "{dom}"
    );
}

#[test]
fn a_tab_that_couldnt_be_attached_gets_nothing() {
    let mut b = Bridge::new(None);
    b.on_relay(attach(3, 9));
    let refused = r#"{"id":3,"error":"Tab 9 is not owned by this client"}"#.to_string();
    assert_eq!(b.on_extension(refused.clone()), Out { extension: vec![], relay: vec![refused], view: vec![] });
}

fn eval(id: u64, text: &str) -> String {
    command(id, 7, "Runtime.evaluate", json!({"expression": format!("'{text}'")}))
}

fn expression(out: &Out) -> String {
    sent(out)[0]["params"][2]["expression"].as_str().unwrap().to_string()
}

#[test]
fn a_marker_brings_its_tab_to_the_front_and_says_so() {
    let mut b = Bridge::new(Some("secret".into()));
    let out = b.on_relay(eval(40, &marker("secret", 1, PENDING)));
    let own = sent(&out);
    assert_eq!(own.len(), 1, "the command waits; only the bridge's own goes out");
    assert_eq!(own[0]["params"], json!([{"tabId": 7}, "Page.bringToFront", {}]));
    let out = b.on_extension(json!({"id": own[0]["id"], "result": {}}).to_string());
    assert!(out.relay.is_empty());
    assert_eq!(sent(&out)[0]["id"], 40);
    assert_eq!(expression(&out), format!("'{}'", marker("secret", 1, FOCUSED)));
    assert!(!marker("secret", 1, PENDING).contains("secret"), "the key isn't in what the page evaluates");
}

/// Tab 7 attached on a fill browser, with the bridge's world in two documents (the top one and a frame).
fn fill_tab() -> Bridge {
    let mut b = Bridge::new(Some("secret".into()));
    b.fill = true;
    let out = b.on_relay(attach(1, 7));
    assert!(out.extension.len() == 1);
    let out = b.on_extension(r#"{"id":1,"result":{}}"#.to_string());
    let scripts: Vec<Value> =
        sent(&out).into_iter().filter(|c| c["params"][1] == "Page.addScriptToEvaluateOnNewDocument").collect();
    assert_eq!(scripts.len(), 1, "the world a fill is typed in, without the hiding script");
    assert_eq!(scripts[0]["params"][2]["worldName"], WORLD);
    b.on_extension(world_created(7, 30, "fleetlayer"));
    b.on_extension(world_created(7, 31, "fleetlayer"));
    b.on_extension(world_created(7, 32, ""));
    b
}

fn evaluations(out: &Out) -> Vec<(u64, i64, String)> {
    sent(out)
        .into_iter()
        .filter(|c| c["params"][1] == "Runtime.evaluate")
        .map(|c| {
            let p = &c["params"][2];
            (c["id"].as_u64().unwrap(), p["contextId"].as_i64().unwrap(), p["expression"].as_str().unwrap().into())
        })
        .collect()
}

fn said(id: u64, value: &str) -> String {
    json!({"id": id, "result": {"result": {"type": "string", "value": value}}}).to_string()
}

#[test]
fn a_probe_finds_the_focused_password_fields_origin_in_the_bridges_world() {
    let mut b = fill_tab();
    let out = b.on_relay(eval(40, &fill_marker("secret", 1, FILL_PROBE)));
    let evals = evaluations(&out);
    assert_eq!(evals.iter().map(|e| e.1).collect::<std::collections::BTreeSet<_>>(), [30, 31].into());
    assert!(evals.iter().all(|e| e.2 == FILL_PROBE_JS), "the probe runs in the bridge's world only");
    assert_eq!(out.extension.len(), 2, "the command waits");
    assert!(b.on_extension(said(evals[0].0, "")).extension.is_empty());
    let out = b.on_extension(said(evals[1].0, "https://login.example.com"));
    assert_eq!(sent(&out)[0]["id"], 40);
    let probed = format!("{FILL_PROBED}{}", hex::encode("https://login.example.com"));
    assert_eq!(expression(&out), format!("'{}'", fill_marker("secret", 1, &probed)));
    // Counted: the same marker again is an ordinary command.
    let again = eval(41, &fill_marker("secret", 1, FILL_PROBE));
    assert_eq!(b.on_relay(again.clone()).extension, vec![again]);
}

#[test]
fn a_put_types_only_what_this_connections_key_sealed_and_says_how_it_went() {
    let mut b = fill_tab();
    let body = br#"{"value":"hunter2\"x","origin":"https://login.example.com","submit":true}"#;
    let op = format!("{FILL_PUT}{}", seal_fill("secret", 3, body));
    assert!(!op.contains("hunter2"));
    // Sealed with another key, or for another number: no marker, passed on as it came (and the page sees only
    // ciphertext).
    for wrong in [fill_marker("other", 3, &op), fill_marker("secret", 4, &op)] {
        let cmd = eval(39, &wrong);
        assert_eq!(b.on_relay(cmd.clone()).extension, vec![cmd]);
    }
    let out = b.on_relay(eval(40, &fill_marker("secret", 3, &op)));
    let evals = evaluations(&out);
    assert_eq!(evals.len(), 2);
    assert!(evals[0].2.contains(r#"set.call(a, "hunter2\"x")"#), "{}", evals[0].2);
    assert!(evals[0].2.contains(r#"location.origin !== "https://login.example.com""#));
    assert!(evals[0].2.contains("if (true && a.form)"));
    b.on_extension(said(evals[0].0, FILL_ORIGIN));
    let out = b.on_extension(said(evals[1].0, FILLED));
    let rewritten = expression(&out);
    assert_eq!(rewritten, format!("'{}'", fill_marker("secret", 3, FILLED)));
    assert!(!rewritten.contains(&op), "the sealed value never reaches the page");

    // Only a frame of another origin: nothing typed, and the node hears why.
    let op = format!("{FILL_PUT}{}", seal_fill("secret", 5, body));
    let evals = evaluations(&b.on_relay(eval(42, &fill_marker("secret", 5, &op))));
    b.on_extension(json!({"id": evals[0].0, "error": "context gone"}).to_string());
    let out = b.on_extension(said(evals[1].0, FILL_ORIGIN));
    assert_eq!(expression(&out), format!("'{}'", fill_marker("secret", 5, FILL_ORIGIN)));
}

#[test]
fn a_fill_with_no_world_or_no_answer_says_no_field() {
    let mut b = Bridge::new(Some("secret".into()));
    b.fill = true;
    let out = b.on_relay(eval(40, &fill_marker("secret", 1, FILL_PROBE)));
    assert_eq!(expression(&out), format!("'{}'", fill_marker("secret", 1, FILL_NO_FIELD)));
    let mut b = fill_tab();
    let evals = evaluations(&b.on_relay(eval(41, &fill_marker("secret", 2, FILL_PROBE))));
    b.on_extension(said(evals[0].0, ""));
    let out = b.expire(Instant::now() + FOCUS);
    assert_eq!(expression(&out), format!("'{}'", fill_marker("secret", 2, FILL_NO_FIELD)));
    // A put a document doesn't answer (its submit handler blocks) may have typed: the node hears it's unknown,
    // and only after longer than a probe waits.
    let op = format!("{FILL_PUT}{}", seal_fill("secret", 3, br#"{"value":"v","origin":"https://a.dev"}"#));
    let evals = evaluations(&b.on_relay(eval(42, &fill_marker("secret", 3, &op))));
    b.on_extension(said(evals[0].0, ""));
    assert!(b.expire(Instant::now() + FOCUS).extension.is_empty());
    let out = b.expire(Instant::now() + FILL_PUT_WAIT);
    assert_eq!(expression(&out), format!("'{}'", fill_marker("secret", 3, FILL_UNKNOWN)));
    assert_ne!(seal_fill("secret", 3, b"x"), seal_fill("secret", 3, b"x"), "a nonce of its own each time");
}

#[test]
fn a_refusal_or_no_answer_goes_on_as_refused() {
    let mut b = Bridge::new(Some("secret".into()));
    let own = sent(&b.on_relay(eval(1, &marker("secret", 1, PENDING))));
    let out = b.on_extension(json!({"id": own[0]["id"], "error": "No tab"}).to_string());
    assert_eq!(expression(&out), format!("'{}'", marker("secret", 1, REFUSED)));
    // No answer: nothing yet, then refused once the wait is over.
    b.on_relay(eval(2, &marker("secret", 2, PENDING)));
    assert_eq!(b.expire(Instant::now()), Out::default());
    let out = b.expire(Instant::now() + FOCUS);
    assert_eq!(expression(&out), format!("'{}'", marker("secret", 2, REFUSED)));
    assert_eq!(b.expire(Instant::now() + FOCUS), Out::default(), "sent on once");
}

#[test]
fn a_marker_counts_once_and_only_with_this_connections_key() {
    let mut b = Bridge::new(Some("secret".into()));
    let passes = |b: &mut Bridge, text: String| {
        let line = eval(9, &text);
        assert_eq!(b.on_relay(line.clone()), Out { extension: vec![line], relay: vec![], view: vec![] }, "{text}");
    };
    // Made with another key, a made-up proof, or the right proof on another number.
    passes(&mut b, marker("guess", 1, PENDING));
    passes(&mut b, "fleetlayer-focus:1-00000000000000000000000000000000:pending".into());
    passes(&mut b, marker("secret", 1, PENDING).replace("fleetlayer-focus:1-", "fleetlayer-focus:2-"));
    passes(&mut b, "fleetlayer-focus:".into());
    passes(&mut b, "fleetlayer-focus:99999999999999999999999999-x:pending".into());
    // A real one works, and a page or caller that read it can't use it again, nor an older one.
    assert_eq!(sent(&b.on_relay(eval(1, &marker("secret", 5, PENDING))))[0]["params"][1], "Page.bringToFront");
    passes(&mut b, marker("secret", 5, PENDING));
    passes(&mut b, marker("secret", 4, PENDING));
    // A later marker counts even when an unusable one comes first in the same message.
    let both = format!("{} {}", marker("secret", 5, PENDING), marker("secret", 6, PENDING));
    assert_eq!(sent(&b.on_relay(eval(2, &both)))[0]["params"][1], "Page.bringToFront");
    // With no key nothing is a marker, and text that isn't JSON goes nowhere: the bridge reads before it forwards
    // (sc-10114).
    let mut none = Bridge::new(None);
    passes(&mut none, marker("secret", 1, PENDING));
    let odd = marker("secret", 7, PENDING);
    assert_eq!(b.on_relay(odd), Out::default());
}

#[test]
fn the_connect_page_names_the_bridge_and_keeps_everything_else() {
    let page = "chrome-extension://abc/connect.html?mcpRelayUrl=ws%3A%2F%2F%5B%3A%3A1%5D%3A62890%2Fextension%2F7b69&\
                    client=%7B%22name%22%3A%22my+tab%22%7D&protocolVersion=2&tabGroupTitle=my+tab&background=true&token=t0k";
    let (rerouted, relay, token) = reroute(page, 5000, None, None).unwrap();
    assert!(token, "the extension connects by itself");
    assert_eq!(relay, "ws://[::1]:62890/extension/7b69");
    let url = reqwest::Url::parse(&rerouted).unwrap();
    let get = |k: &str| url.query_pairs().find(|(n, _)| n == k).map(|(_, v)| v.into_owned()).unwrap();
    assert_eq!(get("mcpRelayUrl"), "ws://127.0.0.1:5000/extension/7b69");
    assert_eq!(get("client"), r#"{"name":"my tab"}"#);
    assert_eq!(get("tabGroupTitle"), "my tab");
    assert_eq!((get("background"), get("token"), get("protocolVersion")), ("true".into(), "t0k".into(), "2".into()));
    assert!(rerouted.starts_with("chrome-extension://abc/connect.html?"));
    assert!(!rerouted.contains("fleetlayerSession"), "no session, none added");
    // The session the node named, in place of any the page had: the extension's chat opens that session.
    let named = format!("{page}&fleetlayerSession=other%40elsewhere");
    let (rerouted, _, _) = reroute(&named, 5000, Some("my tab@laptop"), None).unwrap();
    let url = reqwest::Url::parse(&rerouted).unwrap();
    let sessions: Vec<_> =
        url.query_pairs().filter(|(k, _)| k == "fleetlayerSession").map(|(_, v)| v.into_owned()).collect();
    assert_eq!(sessions, ["my tab@laptop"]);
    // The Chrome Web Store's build (sc-12065): the same page, at that extension's ID, with everything else kept.
    let store = "kbfnbcaeplbcioakkpcpgfkobkghlhen";
    let (rerouted, _, _) = reroute(page, 5000, None, Some(store)).unwrap();
    assert!(rerouted.starts_with(&format!("chrome-extension://{store}/connect.html?")), "{rerouted}");
    assert!(rerouted.contains("token=t0k") && rerouted.contains("127.0.0.1%3A5000"), "{rerouted}");
    assert!(extension_id(store) && !extension_id("abc") && !extension_id("KBFNBCAEPLBCIOAKKPCPGFKOBKGHLHEN"));
    assert!(!extension_id("zbfnbcaeplbcioakkpcpgfkobkghlhen"), "only a to p");
    // Unset, the connect page goes to the store's copy; a build loaded unpacked is named by its ID.
    let (store_id, unpacked) = (crate::browser_guard::STORE_EXTENSION_ID, crate::browser_guard::EXTENSION_ID);
    assert_eq!(extension_setting(None), store_id);
    assert_eq!(extension_setting(Some(&format!(" {unpacked}\n"))), unpacked);
    assert_eq!(extension_setting(Some("not an id")), store_id);
    // Not a connect page, or a relay somewhere else: left alone.
    assert_eq!(reroute("https://example.com/", 5000, None, None), None);
    let elsewhere = "chrome-extension://abc/connect.html?mcpRelayUrl=ws%3A%2F%2Fexample.com%2Fx";
    assert_eq!(reroute(elsewhere, 5000, None, None), None);
    assert_eq!(reroute("--no-first-run", 5000, None, None), None);
    let web = "https://example.com/connect.html?mcpRelayUrl=ws%3A%2F%2F127.0.0.1%3A1%2Fx";
    assert_eq!(reroute(web, 5000, None, Some(store)), None, "only an extension's page");
}

#[test]
fn the_page_opens_behind_what_the_person_is_doing() {
    let args = vec!["--profile-directory=Default".to_string(), "--open-in-background".to_string()];
    let s = |v: Vec<String>| v.join(" ");
    assert_eq!(
        s(opener(None, true, &args, Some("chrome-extension://a/connect.html")).unwrap()),
        "/usr/bin/open -g -n -b com.google.Chrome --args --profile-directory=Default --open-in-background \
             chrome-extension://a/connect.html"
    );
    assert_eq!(
        s(opener(Some("/Applications/Google Chrome Beta.app"), true, &[], Some("x")).unwrap()),
        "/usr/bin/open -g -n -a /Applications/Google Chrome Beta.app --args x"
    );
    assert_eq!(
        s(opener(Some("/usr/bin/google-chrome"), false, &args, Some("x")).unwrap()),
        "/usr/bin/google-chrome --profile-directory=Default --open-in-background x"
    );
    assert!(opener(None, false, &args, Some("x")).unwrap_err().contains(CHROME_ENV));
    // No address (only switches): the browser comes up, with no empty argument.
    assert_eq!(
        s(opener(None, true, &["--no-first-run".to_string()], None).unwrap()),
        "/usr/bin/open -g -n -b com.google.Chrome --args --no-first-run"
    );
}

/// The whole bridge between a stand-in relay and a stand-in extension, over real sockets.
#[tokio::test]
async fn messages_pass_both_ways_between_the_extension_and_the_relay() {
    crate::test_watchdog::watch();
    // A message the test waits for that never comes would otherwise hold the build server's slot for good.
    tokio::time::timeout(Duration::from_secs(60), messages_pass_both_ways())
        .await
        .expect("the bridge between a stand-in relay and extension took over a minute");
}

async fn messages_pass_both_ways() {
    let dir = tempfile::tempdir().unwrap();
    // The "browser": a script that records the page it was asked to open.
    let opened = dir.path().join("opened");
    let browser = dir.path().join("browser");
    // Installed by a child process, never written by this one: a test thread forking while this process held the
    // file open for writing would leave that descriptor in its child, and running it fails with ETXTBSY.
    let src = dir.path().join("browser.src");
    std::fs::write(
        &src,
        format!(
            "#!/bin/sh\nfor a in \"$@\"; do last=$a; done\necho \"$last\" > {}.tmp\nmv {}.tmp {}\n",
            opened.display(),
            opened.display(),
            opened.display()
        ),
    )
    .unwrap();
    assert!(
        std::process::Command::new("install").args(["-m", "755"]).arg(&src).arg(&browser).status().unwrap().success()
    );
    // The relay.
    let relay = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let relay_port = relay.local_addr().unwrap().port();
    let page = format!(
        "chrome-extension://abc/connect.html?mcpRelayUrl=ws%3A%2F%2F127.0.0.1%3A{relay_port}%2Fextension%2Fid1&token=t"
    );
    let settings = Settings {
        chrome: Some(browser.display().to_string()),
        key: Some("secret".into()),
        log: Some(dir.path().join("log")),
        ready: Some(dir.path().join("ready")),
        notes: Some(dir.path().join("notes")),
        refused: None,
        hide_password_managers: true,
        fill: false,
        view: Some(dir.path().join("view.sock")),
        session: Some("my tab@laptop".into()),
        extension: Some("kbfnbcaeplbcioakkpcpgfkobkghlhen".into()),
        close_idle: None,
    };
    let bridge = tokio::spawn(run(vec!["--open-in-background".into(), page], settings));
    // The extension: reads the page's address and connects to the bridge it names.
    let rerouted = loop {
        if let Ok(s) = std::fs::read_to_string(&opened) {
            break s.trim().to_string();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let url = reqwest::Url::parse(&rerouted).unwrap();
    assert_eq!(url.host_str(), Some("kbfnbcaeplbcioakkpcpgfkobkghlhen"), "the store's build, as set");
    let own = url.query_pairs().find(|(k, _)| k == "mcpRelayUrl").unwrap().1.into_owned();
    assert_ne!(own, format!("ws://127.0.0.1:{relay_port}/extension/id1"));
    let session = url.query_pairs().find(|(k, _)| k == "fleetlayerSession").map(|(_, v)| v.into_owned());
    assert_eq!(session.as_deref(), Some("my tab@laptop"), "the page names the session the node gave");
    // Another path on the bridge's port is turned away.
    assert!(tokio_tungstenite::connect_async(own.replace("/extension/id1", "/other")).await.is_err());
    let (mut ext, _) = tokio_tungstenite::connect_async(own).await.unwrap();
    let (tcp, _) = relay.accept().await.unwrap();
    let mut relay_ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
    let text = |m: Option<Result<Message, _>>| -> Value {
        let m: Message = m.unwrap().map_err(|e: tokio_tungstenite::tungstenite::Error| e).unwrap();
        serde_json::from_str(m.to_text().unwrap()).unwrap()
    };
    // Attach: the extension sees it, answers, gets the emulation and quiet-autofill commands, and the relay gets
    // the answer.
    relay_ws.send(Message::Text(attach(1, 7).into())).await.unwrap();
    assert_eq!(text(ext.next().await)["method"], "chrome.debugger.attach");
    assert!(dir.path().join("ready").exists(), "the node can tell the connection went through the bridge");
    ext.send(Message::Text(r#"{"id":1,"result":{}}"#.into())).await.unwrap();
    let emulate = text(ext.next().await);
    assert_eq!(emulate["params"][1], "Emulation.setFocusEmulationEnabled");
    let quiet = text(ext.next().await);
    assert_eq!(quiet["params"][1], "Page.addScriptToEvaluateOnNewDocument");
    assert_eq!(text(ext.next().await)["params"][1], "Runtime.addBinding");
    // The guard's look at where the page is (sc-12017): the relay hears the tab is attached once it's answered.
    let look = text(ext.next().await);
    assert_eq!(look["params"][1], "Target.getTargetInfo");
    let page = json!({"id": look["id"], "result": {"targetInfo": {"url": "https://example.com/"}}});
    ext.send(Message::Text(page.to_string().into())).await.unwrap();
    assert_eq!(text(relay_ws.next().await), json!({"id": 1, "result": {}}));
    ext.send(Message::Text(json!({"id": emulate["id"], "result": {}}).to_string().into())).await.unwrap();
    ext.send(Message::Text(json!({"id": quiet["id"], "result": {}}).to_string().into())).await.unwrap();
    // The marker: the tab comes to the front first, then the command arrives saying so.
    relay_ws.send(Message::Text(eval(2, &marker("secret", 1, PENDING)).into())).await.unwrap();
    let front = text(ext.next().await);
    assert_eq!(front["params"][1], "Page.bringToFront");
    ext.send(Message::Text(json!({"id": front["id"], "result": {}}).to_string().into())).await.unwrap();
    assert_eq!(text(ext.next().await)["params"][2]["expression"], format!("'{}'", marker("secret", 1, FOCUSED)));
    // A person's view through the socket (`browser_bridge_view.rs`).
    view::tests::hold_through_the_socket(&dir.path().join("view.sock"), &mut ext, &mut relay_ws).await;
    // Chrome takes tab 7 away: the bridge tries to get it back; when it can't (no longer the session's), it's
    // noted for the node before Playwright hears it.
    let detach = r#"{"method":"chrome.debugger.onDetach","params":[{"tabId":7},"target_closed"]}"#;
    ext.send(Message::Text(detach.into())).await.unwrap();
    let again = text(ext.next().await);
    assert_eq!(again["method"], "chrome.debugger.attach");
    let refused = json!({"id": again["id"], "error": "No tab with id: 7."});
    ext.send(Message::Text(refused.to_string().into())).await.unwrap();
    assert_eq!(text(relay_ws.next().await)["method"], "chrome.debugger.onDetach");
    let notes = std::fs::read_to_string(dir.path().join("notes")).unwrap();
    let (_, last) = Note::parse(notes.lines().last().unwrap()).unwrap();
    assert_eq!(last, Note::Detached { tab: 7, reason: "target_closed".into() });
    // An event goes straight to the relay, and a closed tab is noted before it does.
    ext.send(Message::Text(r#"{"method":"chrome.tabs.onRemoved","params":[7,{}]}"#.into())).await.unwrap();
    assert_eq!(text(relay_ws.next().await)["method"], "chrome.tabs.onRemoved");
    let notes = std::fs::read_to_string(dir.path().join("notes")).unwrap();
    assert!(notes.ends_with(" removed 7\n"), "{notes}");
    // The relay leaves: the bridge passes its reason to the extension and ends.
    use tokio_tungstenite::tungstenite::protocol::{CloseFrame, frame::coding::CloseCode};
    relay_ws.close(Some(CloseFrame { code: CloseCode::Normal, reason: "Server stopped".into() })).await.unwrap();
    let closed = loop {
        match ext.next().await {
            Some(Ok(Message::Close(frame))) => break frame,
            Some(Ok(_)) => continue,
            other => panic!("no close message: {other:?}"),
        }
    };
    assert_eq!(closed.unwrap().reason.as_str(), "Server stopped");
    tokio::time::timeout(Duration::from_secs(5), bridge).await.unwrap().unwrap().unwrap();
    let log = std::fs::read_to_string(dir.path().join("log")).unwrap();
    assert!(log.contains("brought a tab to the front") && log.contains("closing: Playwright closed"), "{log}");
    assert!(!dir.path().join("notes").exists(), "the bridge removes its notes when it ends");
    assert!(!log.contains("secret") && !log.contains("token"), "the log holds no key or token: {log}");
}

#[test]
fn only_a_window_marker_brings_the_browsers_app_forward() {
    let mut b = Bridge::new(Some("secret".into()));
    let own = sent(&b.on_relay(eval(1, &marker("secret", 1, PENDING))));
    let out = b.on_extension(json!({"id": own[0]["id"], "result": {}}).to_string());
    assert_eq!(expression(&out), format!("'{}'", marker("secret", 1, FOCUSED)));
    assert!(!b.raise, "the tab alone: the browser stays where it is");
    // Where the app can't be brought forward, the tab still is, and the answer says only that.
    let own = sent(&b.on_relay(eval(2, &marker("secret", 2, WINDOW))));
    assert_eq!(own[0]["params"][1], "Page.bringToFront");
    let out = b.on_extension(json!({"id": own[0]["id"], "result": {}}).to_string());
    assert_eq!(expression(&out), format!("'{}'", marker("secret", 2, FOCUSED)));
    assert!(!b.raise);
    b.can_raise = true;
    let own = sent(&b.on_relay(eval(4, &marker("secret", 4, WINDOW))));
    let out = b.on_extension(json!({"id": own[0]["id"], "result": {}}).to_string());
    assert_eq!(expression(&out), format!("'{}'", marker("secret", 4, RAISED)));
    assert!(std::mem::take(&mut b.raise));
    // A tab that didn't come forward leaves the browser behind too.
    let own = sent(&b.on_relay(eval(5, &marker("secret", 5, WINDOW))));
    let out = b.on_extension(json!({"id": own[0]["id"], "error": "no"}).to_string());
    assert_eq!(expression(&out), format!("'{}'", marker("secret", 5, REFUSED)));
    assert!(!b.raise);
}

#[test]
fn the_command_that_brings_the_browsers_app_in_front() {
    let s = |v: &[&str]| Some(v.iter().map(|a| a.to_string()).collect::<Vec<_>>());
    assert_eq!(raise(None, true), s(&["/usr/bin/open", "-b", "com.google.Chrome"]));
    assert_eq!(
        raise(Some("/Applications/Chromium.app/"), true),
        s(&["/usr/bin/open", "-a", "/Applications/Chromium.app/"])
    );
    assert_eq!(raise(Some("/usr/bin/chromium"), false), None);
    assert_eq!(raise(None, false), None);
}
