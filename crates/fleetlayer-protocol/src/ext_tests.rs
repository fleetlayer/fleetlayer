//! Tests of `ext.rs`.

#[test]
fn a_kind_or_cause_from_a_newer_fleetlayer_reads_as_unknown() {
    use super::{DeliveryKind, TurnCause, delivery_texts};
    assert_eq!(serde_json::from_str::<DeliveryKind>("\"carrier_pigeon\"").unwrap(), DeliveryKind::Unknown);
    assert_eq!(serde_json::from_str::<DeliveryKind>("\"wake\"").unwrap(), DeliveryKind::Wake);
    assert_eq!(serde_json::from_str::<TurnCause>("\"a_dream\"").unwrap(), TurnCause::Unknown);
    assert_eq!(delivery_texts(DeliveryKind::Unknown, "x", "as is".into()), ("as is".into(), None));
}

#[test]
fn service_announcements_are_checked() {
    let ok: ServiceListening = serde_json::from_str(
        r#"{"name":"pages","url":"http://127.0.0.1:4000","health":"/healthz","hosts":["*--*.apps"]}"#,
    )
    .unwrap();
    assert_eq!(ok.problem(), None);
    let minimal: ServiceListening = serde_json::from_str(r#"{"name":"hub","url":"http://127.0.0.1:1"}"#).unwrap();
    assert_eq!(minimal.problem(), None);
    assert_eq!(serde_json::to_string(&minimal).unwrap(), r#"{"name":"hub","url":"http://127.0.0.1:1"}"#);
    for bad in [
        ServiceListening { name: "Pages".into(), ..ok.clone() },
        ServiceListening { name: "a.b".into(), ..ok.clone() },
        ServiceListening { url: "https://x".into(), ..ok.clone() },
        ServiceListening { health: Some("healthz".into()), ..ok.clone() },
        ServiceListening { hosts: vec!["a..b".into()], ..ok.clone() },
        ServiceListening { address: Some("hub.example.com".into()), ..ok.clone() },
    ] {
        assert!(bad.problem().is_some(), "{bad:?}");
    }
    let routed = ServiceListening { address: Some("https://hub.example.com".into()), ..minimal };
    assert_eq!(routed.problem(), None, "an address something outside Fleetlayer routes");
}
use super::*;

#[test]
fn terminal_modes_map_to_policy_verbs_and_read_as_snake_case() {
    assert_eq!(TerminalMode::Observe.verb(), "read");
    assert_eq!(TerminalMode::Control.verb(), "attach");
    assert_eq!(TerminalMode::Input.verb(), "attach", "typing is attaching, even without a resize");
    assert_eq!(serde_json::to_value(TerminalMode::Input).unwrap(), "input");
    let r: TerminalCommandRequest =
        serde_json::from_value(serde_json::json!({"sessionId":"a","mode":"control","cols":80,"rows":24})).unwrap();
    assert_eq!(r.mode, TerminalMode::Control);
}
use serde_json::json;

#[test]
fn session_meta_updates_merge_only_what_they_set() {
    let mut m: SessionMeta =
        serde_json::from_value(json!({"harness":"claude","tab":"planning","status":"working","running":true})).unwrap();
    m.merge(&serde_json::from_value(json!({"status":"idle"})).unwrap());
    assert_eq!(m.status, Some(Status::Idle));
    assert_eq!(m.tab.as_deref(), Some("planning"));
    assert_eq!(
        serde_json::to_value(&m).unwrap(),
        json!({"harness":"claude","tab":"planning","status":"idle","running":true})
    );
}

#[test]
fn how_a_session_ended_serializes_as_the_spec_says() {
    let h = How::AgentExited { final_status: Some(Status::Done), terminal_closed: false };
    assert_eq!(
        serde_json::to_value(h).unwrap(),
        json!({"kind":"agent_exited","finalStatus":"done","terminalClosed":false})
    );
    assert_eq!(serde_json::to_value(How::TabClosed).unwrap(), json!({"kind":"tab_closed"}));
}

/// A plugin built with this crate answers with the plugin contract it was built with; one from before contracts is
/// taken as speaking `protocol`; one the node shares no version with is refused, saying which side to upgrade.
#[test]
fn a_plugins_answer_settles_the_plugin_contract() {
    let c = crate::contract::get("plugin");
    assert_eq!(PluginMeta::new(Roles::default()).agree().unwrap().version, c.version);
    let before: PluginMeta = serde_json::from_value(json!({"protocol": c.version, "roles": {}})).unwrap();
    assert_eq!(before.agree().unwrap().version, c.version);
    let old: PluginMeta = serde_json::from_value(json!({"protocol": 0, "roles": {}})).unwrap();
    assert!(old.agree().unwrap_err().message("node", "plugin").contains("Upgrade the plugin"));
    let newer: PluginMeta = serde_json::from_value(
        json!({"protocol": 90, "roles": {}, "contract": {"name": "plugin", "version": 90, "capabilities": []}}),
    )
    .unwrap();
    assert!(newer.agree().unwrap_err().message("node", "plugin").contains("Upgrade this node"));
}

#[test]
fn plugin_roles_read_from_the_initialize_answer() {
    let p: PluginMeta = serde_json::from_value(json!({"protocol":1,"roles":{
        "session_manager":{"open":true,"close":true,"interrupt":true,"deliver":true,"events":true}}}))
    .unwrap();
    assert!(p.roles.session_manager.unwrap().events);
    assert!(p.roles.harness.is_none());
}
