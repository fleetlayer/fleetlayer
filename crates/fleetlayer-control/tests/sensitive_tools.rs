//! `acl apply` warns about a rule that grants a sensitive tool (here Sam's shared browser) to someone else's agents,
//! naming the tool and its warning; only `confirm_sensitive: true` on the rule grants it (sc-9039).

use std::path::Path;
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_fleetlayer-control");

fn run(db: &Path, args: &[&str]) -> Output {
    Command::new(BIN).arg("--db").arg(db).args(args).output().unwrap()
}

fn ok(out: &Output) -> bool {
    out.status.success()
}

fn err(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

/// Sam owns `laptop`, which last said it shares a sensitive `browser`; Dana owns `dmac`.
async fn plane(db: &Path) {
    for args in [
        &["person", "add", "sam"][..],
        &["person", "add", "dana"],
        &["node", "add", "laptop", "--owner", "sam"],
        &["node", "add", "dmac", "--owner", "dana"],
    ] {
        let out = run(db, args);
        assert!(ok(&out), "{args:?}: {}", err(&out));
    }
    let opts = sqlx::sqlite::SqliteConnectOptions::new().filename(db);
    let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect_with(opts).await.unwrap();
    sqlx::query(
        "INSERT INTO node_tools (tenant, node, tools, updated_at)
         SELECT id, 'laptop', '[{\"name\":\"browser\",\"allow\":[],\"sensitive\":true},{\"name\":\"notes\",\"allow\":[]}]', 0
         FROM tenants ORDER BY created_at LIMIT 1",
    )
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;
}

/// A policy file confirms in the rule (`confirm_sensitive: true`), as `serve --policy-file` reads it: an unconfirmed
/// rule applies but leaves sensitive tools out, with a warning.
#[tokio::test]
async fn acl_apply_confirms_sensitive_grants_in_the_rule() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("control.db");
    plane(&db).await;
    let file = dir.path().join("policy.yaml");
    let rule = "  - { who: \"*@dmac\", can: use_tool, to: \"tool:browser@laptop\" }\n";
    std::fs::write(&file, format!("version: 2\ndefault: allow\nask: []\nallow:\n{rule}")).unwrap();
    let f = file.to_str().unwrap();

    let out = run(&db, &["acl", "apply", f]);
    assert!(ok(&out), "{}", err(&out));
    assert!(err(&out).contains("without confirm_sensitive it leaves those requests out"), "{}", err(&out));

    let confirmed = rule.replace(" }", ", confirm_sensitive: true }");
    std::fs::write(&file, format!("version: 2\ndefault: allow\nask: []\nallow:\n{confirmed}")).unwrap();
    let out = run(&db, &["acl", "apply", f]);
    assert!(ok(&out), "{}", err(&out));
    assert!(err(&out).contains("the sensitive tool browser@laptop") && err(&out).contains("(confirm_sensitive)"));
    let shown = String::from_utf8_lossy(&run(&db, &["acl", "show"]).stdout).to_string();
    assert!(shown.contains("confirm_sensitive: true"), "{shown}");
}
