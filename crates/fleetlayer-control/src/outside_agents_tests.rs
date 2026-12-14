use super::*;
use crate::db::{DEFAULT_TENANT as T, open_memory};

async fn with_masha() -> Db {
    let db = open_memory().await.unwrap();
    crate::people::person_add(&db, T, "masha", Some("Masha"), "admin").await.unwrap();
    db
}

async fn add_peer(db: &Db, name: &str) {
    sqlx::query(
        "INSERT INTO peers (tenant, name, plane_id, role, state, history, card, transcript, created_by, created_at,
         updated_at) VALUES (?, ?, 'fp_x', 'inviter', 'active', '[]', '{}', '', 'admin', 1, 1)",
    )
    .bind(T)
    .bind(name)
    .execute(db)
    .await
    .unwrap();
}

#[test]
fn a_key_has_its_prefix_id_256_bits_and_a_checksum_that_catches_a_changed_character() {
    let id = crate::db::new_id();
    let key = mint(&id);
    assert!(key.starts_with("flk_out_") && is_key(&key), "{key}");
    assert_eq!(key.len(), KEY_PREFIX.len() + 16 + 1 + SECRET_LEN + CHECK_LEN);
    assert_eq!(key_id(&key), Some(id.as_str()));
    assert_ne!(mint(&id), key, "a new secret each time");
    // Any one character changed: the checksum fails (or the shape does) before anything is looked up.
    for i in KEY_PREFIX.len()..key.len() {
        let mut b = key.clone().into_bytes();
        b[i] = if b[i] == b'a' { b'b' } else { b'a' };
        let changed = String::from_utf8(b).unwrap();
        if changed != key {
            assert_eq!(key_id(&changed), None, "position {i}: {changed}");
        }
    }
    assert_eq!(key_id(&format!("{key}x")), None);
    assert_eq!(key_id("flk_out_"), None);
    assert_eq!(key_id(&key.replace("flk_out_", "flt_")), None);
}

#[test]
fn a_label_is_compared_after_nfkc_without_case_and_has_a_machine_names_characters() {
    assert_eq!(label_of("Muse").unwrap(), "muse");
    assert_eq!(label_of("ｍｕｓｅ").unwrap(), "muse", "full-width letters are the same label");
    assert_eq!(label_of("meta-muse").unwrap(), "meta-muse");
    for bad in ["", "mu se", "mu*", "mu?", "m@x", "müse", &"x".repeat(65)] {
        assert!(label_of(bad).is_err(), "{bad:?}");
    }
    let (name, norm, label) = parse_address("Kiwi@Muse").unwrap();
    assert_eq!((name.as_str(), norm.as_str(), label.as_str()), ("Kiwi", "kiwi", "muse"));
    for bad in ["kiwi", "*@muse", "ki?wi@muse", "person:x@muse", "-x@muse", "@muse"] {
        assert!(parse_address(bad).is_err(), "{bad:?}");
    }
}

#[tokio::test]
async fn an_agent_is_added_found_by_its_key_rotated_and_removed() {
    let db = with_masha().await;
    let (agent, key) =
        add(&db, T, "Kiwi@muse", "person:masha", Some("Kiwi, Masha's Muse agent"), "admin").await.unwrap();
    assert_eq!((agent.address().as_str(), agent.title.as_str()), ("Kiwi@muse", "Kiwi, Masha's Muse agent"));
    assert_eq!(for_key(&db, &key).await.unwrap().as_ref(), Some(&agent));
    let stored: String = sqlx::query_scalar("SELECT key_hash FROM outside_agents").fetch_one(&db).await.unwrap();
    assert_eq!(stored, crate::db::hash(&key), "only the key's hash is kept");
    assert!(add(&db, T, "KIWI@Muse", "person:masha", None, "admin").await.is_err(), "one agent per address");

    let new = rotate(&db, T, "kiwi@MUSE", "admin").await.unwrap();
    assert_eq!(for_key(&db, &key).await.unwrap(), None, "the old key ends at once");
    assert!(for_key(&db, &new).await.unwrap().is_some_and(|a| a.rotated_at.is_some()));

    assert!(remove(&db, T, "kiwi@muse", "admin").await.unwrap());
    assert_eq!(for_key(&db, &new).await.unwrap(), None);
    assert!(!remove(&db, T, "kiwi@muse", "admin").await.unwrap());
    let verbs: Vec<String> =
        sqlx::query_scalar("SELECT verb FROM audit_outbox WHERE verb LIKE 'outside_agent.%' ORDER BY rowid")
            .fetch_all(&db)
            .await
            .unwrap();
    assert_eq!(verbs, ["outside_agent.add", "outside_agent.rotate", "outside_agent.remove"]);
}

#[tokio::test]
async fn a_key_with_a_good_checksum_but_the_wrong_secret_finds_nothing() {
    let db = with_masha().await;
    let (agent, _) = add(&db, T, "kiwi@muse", "person:masha", None, "admin").await.unwrap();
    let forged = mint(&agent.id);
    assert!(key_id(&forged).is_some());
    assert_eq!(for_key(&db, &forged).await.unwrap(), None);
}

#[tokio::test]
async fn the_default_title_names_the_agent_and_its_person() {
    let db = with_masha().await;
    let (agent, _) = add(&db, T, "kiwi@muse", "person:masha", None, "admin").await.unwrap();
    assert_eq!(agent.title, "kiwi, Masha's outside agent");
    assert!(add(&db, T, "x@muse", "person:masha", Some("bad\u{1b}[31m"), "admin").await.is_err());
    assert!(add(&db, T, "y@muse", "person:nobody", None, "admin").await.is_err(), "the owner is a member");
    assert!(add(&db, T, "z@muse", "masha", None, "admin").await.is_err(), "the owner is person:<handle>");
}

#[tokio::test]
async fn a_label_is_never_a_machines_name_now_or_before_in_any_case_nor_a_connected_fleets() {
    let db = with_masha().await;
    crate::db::enrol(&db, T, "Studio").await.unwrap();
    let e = add(&db, T, "kiwi@studio", "person:masha", None, "admin").await.unwrap_err().to_string();
    assert!(e.contains("@studio is already a machine's name"), "{e}");

    crate::db::enrol(&db, T, "old-mac").await.unwrap();
    crate::db::remove_node(&db, T, "old-mac").await.unwrap();
    assert!(add(&db, T, "kiwi@OLD-MAC", "person:masha", None, "admin").await.is_err(), "a name a machine had");
    crate::db::enrol(&db, T, "old-mac").await.expect("a machine may take a retired name again");

    add_peer(&db, "work").await;
    assert!(add(&db, T, "kiwi@work", "person:masha", None, "admin").await.is_err(), "a connected fleet's");
}

#[tokio::test]
async fn no_machine_or_connected_fleet_takes_a_label_in_use() {
    let db = with_masha().await;
    add(&db, T, "kiwi@muse", "person:masha", None, "admin").await.unwrap();
    add(&db, T, "other@muse", "person:masha", None, "admin").await.expect("a label has many agents");
    let e = crate::db::enrol(&db, T, "MUSE").await.unwrap_err();
    assert!(format!("{e:#}").contains("name_claims: an outside agent's label"), "{e:#}");
    let peer = sqlx::query(
        "INSERT INTO peers (tenant, name, plane_id, role, state, history, card, transcript, created_by, created_at,
         updated_at) VALUES (?, 'muse', 'fp_x', 'inviter', 'active', '[]', '{}', '', 'admin', 1, 1)",
    )
    .bind(T)
    .execute(&db)
    .await;
    assert!(peer.is_err(), "a connected fleet can't be named like a label");
    assert!(crate::peers::name_taken(&db, T, "muse").await.unwrap(), "a peer invite checks labels too");

    // The label stays claimed once its agents are gone: rows naming kiwi@muse must never cover a machine's session.
    remove(&db, T, "kiwi@muse", "admin").await.unwrap();
    remove(&db, T, "other@muse", "admin").await.unwrap();
    assert!(crate::db::enrol(&db, T, "muse").await.is_err(), "a removed agent's label stays claimed");
    assert!(crate::peers::name_taken(&db, T, "muse").await.unwrap());
    // Another outside agent may take it again.
    add(&db, T, "kiwi@muse", "person:masha", None, "admin").await.unwrap();
}

#[tokio::test]
async fn a_label_that_stored_rows_name_as_a_machine_is_refused() {
    let db = with_masha().await;
    sqlx::query(
        "INSERT INTO subscriptions (tenant, channel, subject, target, created_at) VALUES (?, 'ci', NULL, 'finance@Muse', 1)",
    )
    .bind(T)
    .execute(&db)
    .await
    .unwrap();
    let e = add(&db, T, "kiwi@muse", "person:masha", None, "admin").await.unwrap_err().to_string();
    assert!(e.contains("subscriptions.target"), "{e}");
    // A longer name that starts the same isn't the label.
    add(&db, T, "kiwi@mus", "person:masha", None, "admin").await.unwrap();

    sqlx::query("INSERT INTO policy_files (tenant, text, applied_at) VALUES (?, 'rules: [{who: \"*@ext\"}]', 1)")
        .bind(T)
        .execute(&db)
        .await
        .unwrap();
    let e = add(&db, T, "kiwi@ext", "person:masha", None, "admin").await.unwrap_err().to_string();
    assert!(e.contains("the access policy"), "{e}");
}

#[test]
fn names_label_needs_the_whole_label_after_an_at() {
    assert!(names_label("finance@muse", "muse"));
    assert!(names_label("[\"a@Muse\", \"b\"]", "muse"));
    assert!(names_label("x@muse@peer", "muse"));
    assert!(!names_label("x@museum", "muse"));
    assert!(!names_label("muse", "muse"));
    assert!(!names_label("x@meta-muse", "muse"));
}

#[tokio::test]
async fn the_migration_claims_the_names_of_the_machines_and_fleets_there_were() {
    let db = with_masha().await;
    crate::db::enrol(&db, T, "Laptop").await.unwrap();
    add_peer(&db, "work").await;
    sqlx::query("INSERT INTO role_watchers (tenant, node, role, seen_at) VALUES (?, 'Gone-Box', 'r', 1)")
        .bind(T)
        .execute(&db)
        .await
        .unwrap();
    // As a database from before 0147 would be: no claims. Then the migration's seed.
    sqlx::query("DELETE FROM name_claims").execute(&db).await.unwrap();
    let sql = include_str!("../migrations/0149_outside_agents.sql");
    let seed: String = sql
        .split(';')
        .filter(|s| {
            s.trim_start()
                .lines()
                .find(|l| !l.trim_start().starts_with("--"))
                .is_some_and(|l| l.contains("INSERT OR IGNORE INTO name_claims"))
                && !s.contains("NEW.")
        })
        .map(|s| format!("{s};"))
        .collect();
    assert!(seed.matches("INSERT").count() >= 5, "{seed}");
    sqlx::raw_sql(sqlx::AssertSqlSafe(seed)).execute(&db).await.unwrap();
    let claims: Vec<(String, String)> =
        sqlx::query_as("SELECT name_norm, kind FROM name_claims ORDER BY name_norm").fetch_all(&db).await.unwrap();
    assert_eq!(
        claims,
        [("gone-box".into(), "retired".into()), ("laptop".into(), "node".into()), ("work".into(), "peer".into())]
    );
    for label in ["LAPTOP", "work", "gone-box"] {
        let e = add(&db, T, &format!("kiwi@{label}"), "person:masha", None, "admin").await;
        assert!(e.is_err(), "{label}");
    }
}

#[tokio::test]
async fn every_other_route_refuses_an_outside_agents_key_up_front() {
    use axum::routing::get;
    let router = axum::Router::new()
        .route("/v1/fleet", get(|| async { "read" }))
        .route("/hooks/{id}/{secret}", axum::routing::post(|| async { "hooked" }))
        .layer(axum::middleware::from_fn(refuse_keys));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let key = mint(&crate::db::new_id());
    let client = reqwest::Client::new();
    let r = client.get(format!("http://{at}/v1/fleet")).bearer_auth(&key).send().await.unwrap();
    assert_eq!(r.status(), 401);
    assert_eq!(r.text().await.unwrap(), REFUSED);
    let r = client.post(format!("http://{at}/hooks/abc/{key}")).send().await.unwrap();
    assert_eq!(r.status(), 401, "a key in a hook's path");
    let r = client.get(format!("http://{at}/v1/fleet")).bearer_auth("flt_0123").send().await.unwrap();
    assert_eq!(r.text().await.unwrap(), "read", "other tokens go on to the route");
}
