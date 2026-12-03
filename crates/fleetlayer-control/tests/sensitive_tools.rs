//! `acl add` and `acl apply` refuse a rule that grants a sensitive tool (here Sam's shared browser) to someone else's
//! agents unless `--confirm-sensitive` is given, naming the tool and its warning (sc-9039).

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

#[tokio::test]
async fn acl_add_refuses_a_sensitive_grant_without_confirm_sensitive() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("control.db");
    plane(&db).await;

    let out = run(&db, &["acl", "add", "--from", "*@dmac", "--to", "tool:browser@laptop", "allow"]);
    assert!(!ok(&out), "refused");
    let e = err(&out);
    assert!(e.contains("the sensitive tool browser@laptop"), "{e}");
    assert!(e.contains("browser@laptop acts as sam: their signed-in sites and files"), "{e}");
    assert!(e.contains("--confirm-sensitive"), "{e}");
    let list = String::from_utf8_lossy(&run(&db, &["acl", "list"]).stdout).to_string();
    assert!(!list.contains("tool:browser@laptop"), "nothing added: {list}");

    let out =
        run(&db, &["acl", "add", "--from", "*@dmac", "--to", "tool:browser@laptop", "allow", "--confirm-sensitive"]);
    assert!(ok(&out), "{}", err(&out));
    assert!(
        err(&out).contains("warning: the rule *@dmac -> tool:browser@laptop"),
        "the warning is printed: {}",
        err(&out)
    );

    // Sam's own agents, a tool that isn't sensitive and a deny need nothing.
    for args in [
        &["acl", "add", "--from", "*@laptop", "--to", "tool:browser@laptop", "allow"][..],
        &["acl", "add", "--from", "*@dmac", "--to", "tool:notes@laptop", "allow"],
        &["acl", "add", "--from", "*", "--to", "tool:browser@laptop", "deny"],
    ] {
        let out = run(&db, args);
        assert!(ok(&out), "{args:?}: {}", err(&out));
    }
}

/// A version 2 file confirms in the rule (`confirm_sensitive: true`), as `serve --policy-file` reads it: an
/// unconfirmed rule applies but leaves sensitive tools out, with a warning. Version 1 rules need `--confirm-sensitive`
/// (or the mark in the file), and the flag marks them.
#[tokio::test]
async fn acl_apply_confirms_sensitive_grants_in_the_rule_or_with_the_flag() {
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
    let out = run(&db, &["acl", "apply", f, "--confirm-sensitive"]);
    assert!(!ok(&out) && err(&out).contains("confirm_sensitive: true in the file"), "{}", err(&out));

    let confirmed = rule.replace(" }", ", confirm_sensitive: true }");
    std::fs::write(&file, format!("version: 2\ndefault: allow\nask: []\nallow:\n{confirmed}")).unwrap();
    let out = run(&db, &["acl", "apply", f]);
    assert!(ok(&out), "{}", err(&out));
    assert!(err(&out).contains("the sensitive tool browser@laptop") && err(&out).contains("(confirm_sensitive)"));
    let shown = String::from_utf8_lossy(&run(&db, &["acl", "show"]).stdout).to_string();
    assert!(shown.contains("confirm_sensitive: true"), "{shown}");

    // Version 1 rules.
    let v1 = dir.path().join("rules.yaml");
    std::fs::write(
        &v1,
        "default: allow\nrules:\n  - { from: \"*@dmac\", to: \"tool:browser@laptop\", action: allow }\n",
    )
    .unwrap();
    let v1s = v1.to_str().unwrap();
    let out = run(&db, &["acl", "apply", v1s]);
    assert!(!ok(&out) && err(&out).contains("--confirm-sensitive"), "{}", err(&out));
    let out = run(&db, &["acl", "apply", v1s, "--confirm-sensitive"]);
    assert!(ok(&out), "{}", err(&out));
    std::fs::write(
        &v1,
        "default: allow\nrules:\n  - { from: \"*@dmac\", to: \"tool:browser@laptop\", action: allow, confirm_sensitive: true }\n",
    )
    .unwrap();
    let out = run(&db, &["acl", "apply", v1s]);
    assert!(ok(&out), "marked in the file: {}", err(&out));
}
