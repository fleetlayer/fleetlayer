//! A link's session actions: each method carries only its own action.

use super::*;

#[test]
fn a_link_act_request_carries_only_its_own_action() {
    use l::SessionAction as A;
    assert!(carries(l::method::SESSION_INTERRUPT, &A::Interrupt));
    assert!(carries(l::method::SESSION_SEND_NOW, &A::SendNow));
    assert!(carries(l::method::SESSION_CLOSE, &A::Close { discard_draft: false, force: false }));
    assert!(!carries(l::method::SESSION_CLOSE, &A::Interrupt));
    let restart = A::Restart { reason: None, now: false, idle_within: None };
    assert!(carries(l::method::SESSION_RESTART, &restart));
    assert!(!carries(l::method::SESSION_CLOSE, &restart));
    assert!(!carries(l::method::SESSION_INTERRUPT, &A::SendNow));
    assert!(!carries(
        l::method::SESSION_COMMAND,
        &A::Say { text: "yes".into(), id: None, images: vec![], files: vec![], speaker: None, sealed: None }
    ));
    assert!(!carries(l::method::SESSION_ANSWER, &A::Close { discard_draft: false, force: false }));
}
