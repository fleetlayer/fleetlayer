use serde_json::json;

use super::*;
use crate::db::{self, DEFAULT_TENANT as T};

async fn redeem(db: &Db, handle: &'static str, role: &'static str) -> String {
    let i = crate::people::NewInvite { handle, role, teams: &[], person: None };
    let code = crate::people::invite(db, T, i, "admin").await.unwrap();
    crate::people::invite_redeem(db, &code, crate::people::Redeemer::New { display_name: handle }).await.unwrap().person
}

/// Before anyone signs up, an admin invite hands over every machine nobody owns, and says so; a member's doesn't, and
/// once an admin has signed up nothing more is handed over.
#[tokio::test]
async fn the_first_admin_invite_says_it_takes_every_ownerless_machine() {
    let app = crate::peers::tests::app().await;
    for n in ["laptop", "nas"] {
        db::enrol(&app.db, T, n).await.unwrap();
    }
    let w = first_admin(&app.db, T, "ana", "admin").await.unwrap().unwrap();
    assert!(w.contains("laptop, nas") && w.contains("ana"), "{w}");
    assert_eq!(first_admin(&app.db, T, "ana", "member").await.unwrap(), None);
    redeem(&app.db, "sam", "admin").await;
    assert_eq!(first_admin(&app.db, T, "ana", "admin").await.unwrap(), None, "an admin has signed up");
}

/// A machine handed on keeps what its owner's sessions left there: the warning names them, the sessions and how to
/// rotate the token. A machine nobody used, or one that stays with its owner, needs none.
#[tokio::test]
async fn handing_a_used_machine_over_says_what_stays_behind() {
    let app = crate::peers::tests::app().await;
    let sam = redeem(&app.db, "sam", "admin").await;
    db::enrol(&app.db, T, "fresh").await.unwrap();
    assert_eq!(left_behind(&app.db, T, "fresh", ("ana", None)).await.unwrap(), None, "nothing there yet");
    db::enrol(&app.db, T, "laptop").await.unwrap();
    let live = json!({"sessionId": "s1", "meta": {"tab": "notes", "running": true}, "ended": null});
    db::replace_sessions(&app.db, T, "laptop", &[live]).await.unwrap();
    let w = left_behind(&app.db, T, "laptop", ("ana", None)).await.unwrap().unwrap();
    assert!(w.contains("Its earlier sessions'") && w.contains("1 recorded"), "{w}");
    let owner = Owner::Person(sam);
    crate::people::node_owner(&app.db, T, "laptop", Some(&owner), "admin", T).await.unwrap();
    let w = left_behind(&app.db, T, "laptop", ("ana", None)).await.unwrap().unwrap();
    assert!(w.contains("sam's transcripts") && w.contains("count as ana's"), "{w}");
    assert!(w.contains("node rotate-token laptop"), "{w}");
    assert_eq!(left_behind(&app.db, T, "laptop", ("sam", Some(&owner))).await.unwrap(), None, "same owner");
}
