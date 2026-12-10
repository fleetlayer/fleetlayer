//! Machines on demand (sc-9206): a provisioner (the machines plugin, on a node of its own Unix user) asks the control
//! plane for the nodes its machines become, within the policy's `provisioners:`.
//!
//! - **Cited calls.** Every node a provisioner reserves, and every join token for a resume, cites an allowed
//!   `link/tool_call` on the provisioner's own tool (`create/<profile>`, `resume/<name>` or `wake/<profile>`), which the
//!   control plane recorded when it allowed it ([`record_call`]) and marks used here. Holding the provisioner's token
//!   isn't enough to mint a node: it takes a fresh call the policy allowed, in the audit log.
//! - **Owners.** A machine's node is owned by its profile's team, with the cited call's caller shared in
//!   (`requested_by`), never an owner the plugin names.
//! - **Its own Unix user.** A node that hosts sessions or loads a harness plugin can't provision: any agent of that
//!   user could read its token.
//! - **Reserved names.** Names under a provisioner's patterns are its alone: the operator's `node add` and join tokens
//!   refuse them ([`reserved_refusal`]), so nothing else claims a name or the `machine:` attribute rules give secrets to.

use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;
use sqlx::Row;

use crate::App;
use crate::db::{self, Db, now_ms};
use crate::policy::{Compiled, Provisioner};

/// How long a recorded call may be cited, and how long it's kept.
const CALL_MS: i64 = 30 * 60_000;
const CALL_KEEP_MS: i64 = 86_400_000;
/// How long a provisioner's join token lasts: minted just before it's placed.
const JOIN_MS: i64 = 10 * 60_000;
/// How long after it's reserved a node may get its first join token without a new citation.
const FIRST_JOIN_MS: i64 = 60 * 60_000;

/// Record an allowed call on `server`'s tool `tool` by `caller`, when `server` is a provisioner and `tool` its tool:
/// the ID it may cite once for a node. None otherwise (nothing is recorded for other tools).
pub async fn record_call(
    app: &App,
    tenant: &str,
    server: &str,
    tool: &str,
    caller: &str,
    targets: &[String],
) -> anyhow::Result<Option<String>> {
    let policy = app.authz.policy(&app.db, tenant).await?;
    if policy.provisioner(server).is_none_or(|p| p.tool() != tool) {
        return Ok(None);
    }
    let id = format!("gc_{}", db::new_secret());
    let now = now_ms();
    sqlx::query("DELETE FROM gated_calls WHERE created_at < ?").bind(now - CALL_KEEP_MS).execute(&app.db).await?;
    sqlx::query(
        "INSERT INTO gated_calls (tenant, id, server_node, tool, caller, targets, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(tenant)
    .bind(&id)
    .bind(server)
    .bind(tool)
    .bind(caller)
    .bind(serde_json::to_string(targets)?)
    .bind(now)
    .execute(&app.db)
    .await?;
    Ok(Some(id))
}

/// The provisioner entry for `node`, refusing a node that isn't one, hosts sessions, or loads a harness plugin.
async fn provisioner_of(
    app: &App,
    tenant: &str,
    node: &str,
) -> Result<(std::sync::Arc<Compiled>, Provisioner), RpcError> {
    let policy = app.authz.policy(&app.db, tenant).await.map_err(RpcError::internal)?;
    let p = policy.provisioner(node).cloned().ok_or_else(|| {
        RpcError::refused(format!("{node} isn't a provisioner: the policy's provisioners: doesn't name it"))
    })?;
    let sessions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sessions WHERE tenant = ? AND node = ?")
        .bind(tenant)
        .bind(node)
        .fetch_one(&app.db)
        .await
        .map_err(RpcError::internal)?;
    let harness =
        app.links.harnesses.lock().await.get(&(tenant.to_string(), node.to_string())).is_some_and(|h| !h.is_empty());
    if sessions > 0 || harness {
        return Err(RpcError::refused(format!(
            "{node} {} agent sessions, so any agent there could read its token: a provisioner runs as a Unix user of \
             its own, with no sessions and no harness plugin",
            if harness { "loads a harness plugin for" } else { "has had" }
        )));
    }
    Ok((policy, p))
}

/// A cited call, checked and spent: allowed on this provisioner's tool, recent, unused, and for one of `targets`.
/// Answers its caller.
async fn spend_call(db: &Db, tenant: &str, p: &Provisioner, id: &str, targets: &[String]) -> Result<String, RpcError> {
    let caller = check_call(db, tenant, p, id, targets).await?;
    let spent = sqlx::query("UPDATE gated_calls SET used_at = ? WHERE tenant = ? AND id = ? AND used_at IS NULL")
        .bind(now_ms())
        .bind(tenant)
        .bind(id)
        .execute(db)
        .await
        .map_err(RpcError::internal)?;
    if spent.rows_affected() != 1 {
        return Err(cant_cite());
    }
    Ok(caller)
}

fn cant_cite() -> RpcError {
    RpcError::refused("that call can't be cited: it's unknown, used, too old, or for something else")
}

/// [`spend_call`]'s checks without spending it: its caller.
async fn check_call(db: &Db, tenant: &str, p: &Provisioner, id: &str, targets: &[String]) -> Result<String, RpcError> {
    let row = sqlx::query(
        "SELECT caller, targets FROM gated_calls
         WHERE tenant = ? AND id = ? AND server_node = ? AND tool = ? AND used_at IS NULL AND created_at > ?",
    )
    .bind(tenant)
    .bind(id)
    .bind(&p.node)
    .bind(p.tool())
    .bind(now_ms() - CALL_MS)
    .fetch_optional(db)
    .await
    .map_err(RpcError::internal)?;
    let Some(row) = row else { return Err(cant_cite()) };
    let (caller, called): (String, String) = (row.get(0), row.get(1));
    let called: Vec<String> = serde_json::from_str(&called).unwrap_or_default();
    if !called.iter().any(|c| targets.contains(c)) {
        return Err(cant_cite());
    }
    Ok(caller)
}

/// Whether `caller` is the provisioner itself (a `wake_on` call it made to its own tool): no person to share with.
/// Any caller on the provisioner's node counts, which holds because that node has no sessions ([`provisioner_of`]
/// refuses one that has).
fn is_self(caller: &str, p: &Provisioner) -> bool {
    caller == format!("-@{}", p.node) || caller.ends_with(&format!("@{}", p.node))
}

/// `link/node_provision` from `node`.
pub async fn provision(
    app: &App,
    tenant: &str,
    node: &str,
    req: l::NodeProvision,
) -> Result<l::NodeProvisioned, RpcError> {
    let (_, p) = provisioner_of(app, tenant, node).await?;
    if !db::valid_name(&req.name) {
        return Err(RpcError::invalid_params("a node name is letters, digits, - and _"));
    }
    if req.join_token {
        join_token(app, tenant, node, &p, req).await
    } else {
        reserve(app, tenant, node, &p, req).await
    }
}

/// A join token for a node this provisioner reserved, bound to the key it placed on the machine.
async fn join_token(
    app: &App,
    tenant: &str,
    node: &str,
    p: &Provisioner,
    req: l::NodeProvision,
) -> Result<l::NodeProvisioned, RpcError> {
    let key = req.public_key.as_deref().ok_or_else(|| {
        RpcError::invalid_params("a machine's join token is bound to the node key placed on it: publicKey is required")
    })?;
    let row = sqlx::query(
        "SELECT provisioner, profile, team, requested_by, created_at FROM provisioned_nodes WHERE tenant = ? AND node = ?",
    )
    .bind(tenant)
    .bind(&req.name)
    .fetch_optional(&app.db)
    .await
    .map_err(RpcError::internal)?;
    let Some(row) = row else {
        return Err(RpcError::refused(format!("{node} didn't provision {}: reserve it first", req.name)));
    };
    let (prov, profile, team, requested_by, created_at): (String, String, String, Option<String>, i64) =
        (row.get(0), row.get(1), row.get(2), row.get(3), row.get(4));
    if prov != node {
        return Err(RpcError::refused(format!("{node} didn't provision {}", req.name)));
    }
    let joined: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM join_tokens WHERE tenant = ? AND node = ? AND used_at IS NOT NULL)",
    )
    .bind(tenant)
    .bind(&req.name)
    .fetch_one(&app.db)
    .await
    .map_err(RpcError::internal)?;
    // A node that never joined, reserved within the hour, gets its first join token on the call that reserved it.
    // Anything else cites a call of its own: a machine that has joined before (a resume) only `resume/<name>`, so a
    // wake of the profile can't bring back someone else's paused machine.
    if joined || now_ms() - created_at > FIRST_JOIN_MS {
        let call = req
            .call
            .as_deref()
            .ok_or_else(|| RpcError::refused(format!("a join token for {} cites an allowed resume call", req.name)))?;
        let mut targets = vec![format!("resume/{}", req.name)];
        if !joined {
            targets.push(format!("wake/{profile}"));
        }
        spend_call(&app.db, tenant, p, call, &targets).await?;
    }
    let token =
        crate::node_tokens::join_token_for(&app.db, tenant, &req.name, JOIN_MS, &format!("-@{node}"), Some(key))
            .await
            .map_err(|e| RpcError::refused(e.to_string()))?;
    crate::node_tokens::announce(
        app,
        tenant,
        "node.join_token",
        &req.name,
        format!(
            "provisioner {node} made a join token for machine {} (profile {profile}), for 10 minutes, bound to its key",
            req.name
        ),
    )
    .await;
    Ok(l::NodeProvisioned {
        node: req.name,
        owner: format!("team:{team}"),
        requested_by,
        join_token: Some(token),
        expires_at: Some(now_ms() + JOIN_MS),
    })
}

/// Reserve a new node for a machine. The reservation is one statement that checks the name is free and the
/// provisioner under its `max`, so two creates at once can't both pass; the citation is spent only after it, and
/// anything that fails later undoes it.
async fn reserve(
    app: &App,
    tenant: &str,
    node: &str,
    p: &Provisioner,
    req: l::NodeProvision,
) -> Result<l::NodeProvisioned, RpcError> {
    let profile_name = req.profile.as_deref().ok_or_else(|| RpcError::invalid_params("profile is required"))?;
    let profile = p.profiles.get(profile_name).cloned().ok_or_else(|| {
        RpcError::refused(format!("the policy doesn't let {node} make machines of profile {profile_name}"))
    })?;
    let prefix = profile.names.trim_end_matches('*');
    if !req.name.starts_with(prefix) {
        return Err(RpcError::refused(format!(
            "{node} makes {profile_name} machines named {} only, not {}",
            profile.names, req.name
        )));
    }
    let call =
        req.call.as_deref().ok_or_else(|| RpcError::refused("a new machine's node cites an allowed create call"))?;
    // The team first: a profile whose team is missing refuses before the citation is spent.
    let owner = crate::people::resolve_owner(&app.db, tenant, &format!("team:{}", profile.team))
        .await
        .map_err(|e| RpcError::refused(format!("profile {profile_name}'s team: {e}")))?;
    // A citation that can't be used refuses before a slot is held, so it can't turn away a valid create racing it.
    let targets = vec![format!("create/{profile_name}"), format!("wake/{profile_name}")];
    check_call(&app.db, tenant, p, call, &targets).await?;
    let reserved = sqlx::query(
        "INSERT INTO provisioned_nodes (tenant, node, provisioner, profile, team, requested_by, created_at)
         SELECT ?1, ?2, ?3, ?4, ?5, NULL, ?6
         WHERE NOT EXISTS (SELECT 1 FROM nodes WHERE tenant = ?1 AND name = ?2)
           AND NOT EXISTS (SELECT 1 FROM provisioned_nodes WHERE tenant = ?1 AND node = ?2)
           AND (SELECT COUNT(*) FROM provisioned_nodes WHERE tenant = ?1 AND provisioner = ?3) < ?7",
    )
    .bind(tenant)
    .bind(&req.name)
    .bind(node)
    .bind(profile_name)
    .bind(&profile.team)
    .bind(now_ms())
    .bind(p.max as i64)
    .execute(&app.db)
    .await
    .map_err(RpcError::internal)?;
    if reserved.rows_affected() != 1 {
        let taken: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM nodes WHERE tenant = ?1 AND name = ?2)
                 OR EXISTS (SELECT 1 FROM provisioned_nodes WHERE tenant = ?1 AND node = ?2)",
        )
        .bind(tenant)
        .bind(&req.name)
        .fetch_one(&app.db)
        .await
        .map_err(RpcError::internal)?;
        return Err(RpcError::refused(if taken {
            format!("a node called {} exists already", req.name)
        } else {
            format!("{node} has as many machines' nodes as the policy allows it (max: {})", p.max)
        }));
    }
    let made = async {
        let caller = spend_call(&app.db, tenant, p, call, &targets).await?;
        let requested_by = (!is_self(&caller, p)).then_some(caller);
        sqlx::query("UPDATE provisioned_nodes SET requested_by = ? WHERE tenant = ? AND node = ?")
            .bind(&requested_by)
            .bind(tenant)
            .bind(&req.name)
            .execute(&app.db)
            .await
            .map_err(RpcError::internal)?;
        // Enrolled with a token nobody holds: it gets its own at its join.
        db::enrol(&app.db, tenant, &req.name).await.map_err(RpcError::internal)?;
        crate::people::node_enrolled(&app.db, tenant, &req.name, &format!("-@{node}"))
            .await
            .map_err(RpcError::internal)?;
        crate::people::node_owner(&app.db, tenant, &req.name, Some(&owner), &format!("-@{node}"), tenant)
            .await
            .map_err(RpcError::internal)?;
        Ok::<_, RpcError>(requested_by)
    }
    .await;
    let requested_by = match made {
        Ok(r) => r,
        Err(e) => {
            // Undo the reservation (and a node enrolled for it), so the name isn't left refused everywhere and
            // counted against max with nothing behind it.
            if let Err(u) = db::remove_node(&app.db, tenant, &req.name).await {
                tracing::warn!(node = %req.name, "undoing a reservation that failed: {u}");
            }
            return Err(e);
        }
    };
    crate::node_tokens::announce(
        app,
        tenant,
        "node.provisioned",
        &req.name,
        format!(
            "provisioner {node} reserved node {} for a {profile_name} machine, owned by team:{}{}",
            req.name,
            profile.team,
            requested_by.as_deref().map(|r| format!(", shared with {r}")).unwrap_or_default()
        ),
    )
    .await;
    Ok(l::NodeProvisioned {
        node: req.name,
        owner: format!("team:{}", profile.team),
        requested_by,
        join_token: None,
        expires_at: None,
    })
}

/// The provisioned node `name`, refusing one `node` didn't provision.
async fn own_machine(app: &App, tenant: &str, node: &str, name: &str) -> Result<(), RpcError> {
    let prov: Option<String> =
        sqlx::query_scalar("SELECT provisioner FROM provisioned_nodes WHERE tenant = ? AND node = ?")
            .bind(tenant)
            .bind(name)
            .fetch_optional(&app.db)
            .await
            .map_err(RpcError::internal)?;
    match prov {
        Some(p) if p == node => Ok(()),
        _ => Err(RpcError::refused(format!("{node} didn't provision {name}"))),
    }
}

/// `link/node_suspend`: a paused machine's node. Its token stops working (replaced by one nobody holds) and its key
/// stays pinned, so the machine joins again with the same key when it resumes.
pub async fn suspend(app: &App, tenant: &str, node: &str, name: &str) -> Result<(), RpcError> {
    provisioner_of(app, tenant, node).await?;
    own_machine(app, tenant, node, name).await?;
    sqlx::query("UPDATE nodes SET token_hash = ?, pending_token_hash = NULL WHERE tenant = ? AND name = ?")
        .bind(db::hash(&db::new_secret()))
        .bind(tenant)
        .bind(name)
        .execute(&app.db)
        .await
        .map_err(RpcError::internal)?;
    sqlx::query("DELETE FROM join_tokens WHERE tenant = ? AND node = ? AND used_at IS NULL")
        .bind(tenant)
        .bind(name)
        .execute(&app.db)
        .await
        .map_err(RpcError::internal)?;
    sqlx::query("UPDATE provisioned_nodes SET suspended_at = ? WHERE tenant = ? AND node = ?")
        .bind(now_ms())
        .bind(tenant)
        .bind(name)
        .execute(&app.db)
        .await
        .map_err(RpcError::internal)?;
    // A token rotation under way would hand it a working token again.
    let mut conn = app.db.acquire().await.map_err(RpcError::internal)?;
    crate::node_tokens::end_rotations(&mut conn, tenant, name, "failed", Some("the node was suspended"))
        .await
        .map_err(RpcError::internal)?;
    drop(conn);
    app.links.kick(tenant, name);
    crate::node_tokens::announce(
        app,
        tenant,
        "node.suspended",
        name,
        format!(
            "provisioner {node} suspended {name} (its machine is paused): its token stopped working and its link closed"
        ),
    )
    .await;
    Ok(())
}

/// `link/node_deprovision`: a destroyed machine's node, its token and its key, gone.
pub async fn deprovision(app: &App, tenant: &str, node: &str, name: &str) -> Result<(), RpcError> {
    provisioner_of(app, tenant, node).await?;
    own_machine(app, tenant, node, name).await?;
    // Its row, join tokens and rotations go with it (`db::remove_node`).
    db::remove_node(&app.db, tenant, name).await.map_err(RpcError::internal)?;
    app.links.forget_refused(tenant, name);
    app.links.kick(tenant, name);
    crate::node_tokens::announce(
        app,
        tenant,
        "node.deprovisioned",
        name,
        format!("provisioner {node} removed {name} (its machine was destroyed)"),
    )
    .await;
    Ok(())
}

/// Why the operator (or anything but its provisioner) may not enrol or make a join token for `name`: it falls under a
/// provisioner's names. None when it doesn't.
pub async fn reserved_refusal(db: &Db, tenant: &str, name: &str) -> anyhow::Result<Option<String>> {
    let (text, _) = crate::authz::effective(db, tenant).await?;
    // A policy that doesn't load can't say which names are reserved: refuse rather than hand one out.
    let Ok(policy) = Compiled::parse(&text) else {
        return Ok(Some(format!(
            "the policy doesn't load, so it can't be checked whether {name} is a provisioner's: fix the policy first"
        )));
    };
    Ok(policy.reserved_by(name).map(|(p, profile)| {
        format!(
            "{name} falls under provisioner {}'s names for profile {profile}: only it makes those nodes (fleetlayer \
             machines create {profile}); pick another name",
            p.node
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node_tokens::{Redeemed, redeem_proven};
    use crate::people::{self, NewInvite, Owner, Redeemer};
    use crate::policy::Scope;
    use fleetlayer_protocol::link::ToolCall;

    async fn app() -> App {
        App {
            db: crate::db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: Default::default(),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        }
    }

    const POLICY: &str = "version: 2\ndefault: allow\nask: []\nuntrusted: [\"*@triage\"]\nprovisioners:\n  - node: machines\n    max: 2\n    profiles:\n      build: { names: build-*, team: infra }\n";

    /// Person A owns the laptop (agents); team infra exists; the provisioner `machines` is a node of its own.
    async fn fleet() -> App {
        let app = app().await;
        let db = &app.db;
        let code =
            people::invite(db, "default", NewInvite { handle: "a", role: "admin", teams: &[], person: None }, "admin")
                .await
                .unwrap();
        let a = people::invite_redeem(db, &code, Redeemer::New { display_name: "a" }).await.unwrap().person;
        people::team_add(db, "default", "infra", None, "admin").await.unwrap();
        for n in ["laptop", "machines", "web"] {
            crate::db::enrol(db, "default", n).await.unwrap();
            people::agent_admit(db, "default", &format!("*@{n}"), "admin").await.unwrap();
        }
        people::node_owner(db, "default", "laptop", Some(&Owner::Person(a)), "admin", "default").await.unwrap();
        crate::authz::store(db, "default", POLICY).await.unwrap();
        app
    }

    /// An allowed call by `caller` on `tool` served by `server`, with its recorded ID (if any).
    async fn call(app: &App, server: &str, tool: &str, caller: &str, target: &str) -> Option<String> {
        let stream = app.streams.create(&app.db, "default", tool, "laptop", server, caller).await.unwrap();
        let c = ToolCall {
            stream_id: stream,
            targets: vec![target.into()],
            args_hash: "h".into(),
            detail: None,
            justification: None,
            audit: None,
            peek: None,
            always_ask: false,
            waiter: Some("test-waiter-0123456789ab".into()),
            withdraw: false,
        };
        let d = crate::link::tool_call(app, "default", server, c).await.unwrap();
        assert_eq!(d.decision, "allowed", "{}", d.reason);
        d.call_id
    }

    fn reserve(name: &str, profile: &str, call: Option<String>) -> l::NodeProvision {
        l::NodeProvision { name: name.into(), profile: Some(profile.into()), call, join_token: false, public_key: None }
    }

    /// A join token for `name`, bound to `key`.
    fn token_for(name: &str, call: Option<String>, key: &str) -> l::NodeProvision {
        l::NodeProvision { name: name.into(), profile: None, call, join_token: true, public_key: Some(key.into()) }
    }

    /// Join with `token` as the node holding `id`: it proves the key, as a node does.
    async fn join(db: &Db, token: &str, id: &age::x25519::Identity) -> Redeemed {
        let key = id.to_public().to_string();
        match redeem_proven(db, token, &key, None, "1.2.3.4").await.unwrap() {
            Redeemed::Challenge(sealed) => {
                redeem_proven(db, token, &key, Some(&open(id, &sealed)), "1.2.3.4").await.unwrap()
            }
            other => other,
        }
    }

    async fn unused(db: &Db, call: &str) -> bool {
        sqlx::query_scalar("SELECT used_at IS NULL FROM gated_calls WHERE id = ?")
            .bind(call)
            .fetch_one(db)
            .await
            .unwrap()
    }

    fn open(id: &age::x25519::Identity, sealed: &str) -> String {
        use std::io::Read;
        let dec = age::Decryptor::new(age::armor::ArmoredReader::new(sealed.as_bytes())).unwrap();
        let mut r = dec.decrypt(std::iter::once(id as &dyn age::Identity)).unwrap();
        let mut s = String::new();
        r.read_to_string(&mut s).unwrap();
        s
    }

    /// A machine's node exists only for an allowed, unused call on the provisioner's own tool, under its profile's
    /// names and max, owned by the profile's team and shared with the caller; anything else is refused.
    #[tokio::test]
    async fn nodes_are_made_only_for_allowed_calls_within_the_policy() {
        let app = fleet().await;
        assert_eq!(call(&app, "laptop", "browser", "recipes@laptop", "click").await, None, "other tools: nothing kept");
        let c = call(&app, "machines", "machines", "recipes@laptop", "create/build").await;
        assert!(c.is_some());
        let e = provision(&app, "default", "machines", reserve("build-1", "build", None)).await.unwrap_err();
        assert!(e.message.contains("cites"), "{}", e.message);
        let e = provision(&app, "default", "laptop", reserve("build-1", "build", c.clone())).await.unwrap_err();
        assert!(e.message.contains("isn't a provisioner"), "{}", e.message);
        let e = provision(&app, "default", "machines", reserve("other-1", "build", c.clone())).await.unwrap_err();
        assert!(e.message.contains("named build-*"), "{}", e.message);
        let e = provision(&app, "default", "machines", reserve("build-1", "gpu", c.clone())).await.unwrap_err();
        assert!(e.message.contains("profile gpu"), "{}", e.message);
        let p = provision(&app, "default", "machines", reserve("build-1", "build", c.clone())).await.unwrap();
        assert_eq!((p.owner.as_str(), p.requested_by.as_deref()), ("team:infra", Some("recipes@laptop")));
        assert!(p.join_token.is_none());
        let fleet = crate::directory::Fleet::load(&app.db).await.unwrap();
        let m = fleet.machine("default", "build-1").unwrap();
        assert_eq!((m.provisioner.as_str(), m.profile.as_str(), m.team.as_str()), ("machines", "build", "infra"));
        // A call is cited once, and only for what it was.
        let e = provision(&app, "default", "machines", reserve("build-2", "build", c)).await.unwrap_err();
        assert!(e.message.contains("can't be cited"), "{}", e.message);
        let pause = call(&app, "machines", "machines", "recipes@laptop", "pause/build-1").await;
        let e = provision(&app, "default", "machines", reserve("build-2", "build", pause)).await.unwrap_err();
        assert!(e.message.contains("can't be cited"), "{}", e.message);
        // A wake the provisioner makes itself has no person to share with.
        let w = call(&app, "machines", "machines", "-@machines", "wake/build").await;
        let p = provision(&app, "default", "machines", reserve("build-2", "build", w)).await.unwrap();
        assert_eq!(p.requested_by, None);
        // Its max.
        let c = call(&app, "machines", "machines", "recipes@laptop", "create/build").await;
        let e = provision(&app, "default", "machines", reserve("build-3", "build", c)).await.unwrap_err();
        assert!(e.message.contains("as the policy allows"), "{}", e.message);
        // Names under its patterns are its alone.
        assert!(reserved_refusal(&app.db, "default", "build-9").await.unwrap().is_some());
        assert!(reserved_refusal(&app.db, "default", "laptop").await.unwrap().is_none());
        // Every step is in the audit log.
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE verb = 'node.provisioned'")
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert_eq!(n, 2);
    }

    /// A provisioner whose node has had agent sessions is refused: any agent there could read its token.
    #[tokio::test]
    async fn a_provisioner_with_agent_sessions_is_refused() {
        let app = fleet().await;
        let c = call(&app, "machines", "machines", "recipes@laptop", "create/build").await;
        sqlx::query("INSERT INTO sessions (tenant, node, session_id, data, updated_at) VALUES ('default', 'machines', 's', '{}', 0)")
            .execute(&app.db)
            .await
            .unwrap();
        let e = provision(&app, "default", "machines", reserve("build-1", "build", c)).await.unwrap_err();
        assert!(e.message.contains("Unix user of its own"), "{}", e.message);
    }

    /// The first join token comes with the reservation; a resumed machine's cites a resume call. Every join token is
    /// bound to the key the provisioner placed: the joining node proves it holds it, and a token presented with another
    /// key is spent. A machine joining again with its pinned key keeps its enrolment; a new key resets it. Suspending
    /// stops its token; deprovisioning removes the node.
    #[tokio::test]
    #[allow(
        deprecated,
        reason = "age's classic X25519 keys, deprecated in favour of post-quantum ones: the node's classic key, as nodes have"
    )]
    async fn resumed_machines_keep_their_enrolment_once_they_prove_their_key() {
        let app = fleet().await;
        let db = &app.db;
        let c = call(&app, "machines", "machines", "recipes@laptop", "create/build").await;
        provision(&app, "default", "machines", reserve("build-1", "build", c)).await.unwrap();
        let id = age::x25519::Identity::generate();
        let key = id.to_public().to_string();
        let e = provision(
            &app,
            "default",
            "machines",
            l::NodeProvision { public_key: None, ..token_for("build-1", None, &key) },
        )
        .await
        .unwrap_err();
        assert!(e.message.contains("publicKey"), "{}", e.message);
        let first = provision(&app, "default", "machines", token_for("build-1", None, &key)).await.unwrap();
        let first = first.join_token.unwrap();
        // Bound: presented with the key but no proof, it's a challenge, not a join.
        assert!(matches!(redeem_proven(db, &first, &key, None, "x").await.unwrap(), Redeemed::Challenge(_)));
        let Redeemed::Joined(j) = join(db, &first, &id).await else { panic!("the machine's own key joins") };
        let enrolment = crate::node_tokens::enrolment(db, "default", "build-1").await.unwrap().unwrap();
        assert_eq!(crate::db::node_for_token(db, &j.token).await.unwrap().map(|n| n.1).as_deref(), Some("build-1"));
        // Its first link pins its post-quantum key.
        let pq = |k: &'static str| crate::db::check_pq_key(db, "default", "build-1", k);
        assert!(pq("pq-first").await.unwrap().is_ok());
        // Paused: its token stops working.
        suspend(&app, "default", "machines", "build-1").await.unwrap();
        assert!(crate::db::node_for_token(db, &j.token).await.unwrap().is_none());
        // Resumed: a join token needs a resume call now.
        let e = provision(&app, "default", "machines", token_for("build-1", None, &key)).await.unwrap_err();
        assert!(e.message.contains("resume call"), "{}", e.message);
        let r = call(&app, "machines", "machines", "recipes@laptop", "resume/build-1").await;
        let again = provision(&app, "default", "machines", token_for("build-1", r, &key)).await.unwrap();
        let again = again.join_token.unwrap();
        // The pinned key, no proof: a challenge, the same one while it holds, and the token isn't spent.
        let Redeemed::Challenge(sealed) = redeem_proven(db, &again, &key, None, "1.2.3.4").await.unwrap() else {
            panic!("the pinned key must prove itself")
        };
        let Redeemed::Challenge(same) = redeem_proven(db, &again, &key, None, "5.6.7.8").await.unwrap() else {
            panic!("asking again gets a challenge")
        };
        assert_eq!(sealed, same, "asking again can't replace the nonce the machine is opening");
        let nonce = open(&id, &sealed);
        let Redeemed::Joined(_) = redeem_proven(db, &again, &key, Some(&nonce), "1.2.3.4").await.unwrap() else {
            panic!("the proof works")
        };
        assert_eq!(crate::node_tokens::enrolment(db, "default", "build-1").await.unwrap().unwrap(), enrolment);
        // Back with its kept keys: the post-quantum pin holds too.
        assert!(pq("pq-other").await.unwrap().is_err(), "the same key keeps its post-quantum pin");
        assert!(pq("pq-first").await.unwrap().is_ok());
        // A wrong proof spends the token.
        let r = call(&app, "machines", "machines", "recipes@laptop", "resume/build-1").await;
        let third = provision(&app, "default", "machines", token_for("build-1", r, &key)).await.unwrap();
        let third = third.join_token.unwrap();
        assert!(matches!(redeem_proven(db, &third, &key, None, "x").await.unwrap(), Redeemed::Challenge(_)));
        assert!(matches!(redeem_proven(db, &third, &key, Some("00ff"), "x").await.unwrap(), Redeemed::Refused));
        assert!(matches!(redeem_proven(db, &third, &key, Some(&nonce), "x").await.unwrap(), Redeemed::Refused));
        // An expired challenge is no use.
        let r = call(&app, "machines", "machines", "recipes@laptop", "resume/build-1").await;
        let late = provision(&app, "default", "machines", token_for("build-1", r, &key)).await.unwrap();
        let late = late.join_token.unwrap();
        let Redeemed::Challenge(sealed) = redeem_proven(db, &late, &key, None, "x").await.unwrap() else { panic!() };
        sqlx::query("UPDATE join_challenges SET expires_at = 0").execute(db).await.unwrap();
        assert!(matches!(
            redeem_proven(db, &late, &key, Some(&open(&id, &sealed)), "x").await.unwrap(),
            Redeemed::Refused
        ));
        // A token presented with a key it isn't bound to is spent: someone else has it.
        let r = call(&app, "machines", "machines", "recipes@laptop", "resume/build-1").await;
        let stolen = provision(&app, "default", "machines", token_for("build-1", r, &key)).await.unwrap();
        let stolen = stolen.join_token.unwrap();
        let thief = age::x25519::Identity::generate();
        assert!(matches!(join(db, &stolen, &thief).await, Redeemed::Refused));
        assert!(matches!(join(db, &stolen, &id).await, Redeemed::Refused), "spent");
        // A new key (a fresh machine for the name) resets the enrolment, as any join does.
        let other = age::x25519::Identity::generate();
        let r = call(&app, "machines", "machines", "recipes@laptop", "resume/build-1").await;
        let fourth = provision(&app, "default", "machines", token_for("build-1", r, &other.to_public().to_string()));
        let fourth = fourth.await.unwrap().join_token.unwrap();
        assert!(matches!(join(db, &fourth, &other).await, Redeemed::Joined(_)));
        assert_ne!(crate::node_tokens::enrolment(db, "default", "build-1").await.unwrap().unwrap(), enrolment);
        // Its new post-quantum key is pinned at its next link (sc-9362: the old pin refused every link).
        assert!(pq("pq-fresh").await.unwrap().is_ok(), "a new key brings a new post-quantum key");
        assert!(pq("pq-first").await.unwrap().is_err(), "and the new one is pinned");
        // A wake of the profile can't bring back a machine that has joined: only a resume of it by name.
        let w = call(&app, "machines", "machines", "-@machines", "wake/build").await;
        let e = provision(&app, "default", "machines", token_for("build-1", w, &key)).await.unwrap_err();
        assert!(e.message.contains("can't be cited"), "{}", e.message);
        // Only its provisioner ends it.
        assert!(deprovision(&app, "default", "laptop", "build-1").await.is_err());
        deprovision(&app, "default", "machines", "build-1").await.unwrap();
        assert!(crate::directory::Fleet::load(db).await.unwrap().machine("default", "build-1").is_none());
        let gone: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM nodes WHERE name = 'build-1')")
            .fetch_one(db)
            .await
            .unwrap();
        assert!(!gone);
    }

    /// Two creates at once can't both pass max; a profile whose team is missing refuses without spending the call;
    /// a node removed by hand takes its machine record with it.
    #[tokio::test]
    async fn the_max_holds_under_concurrent_creates_and_failures_undo_themselves() {
        let app = fleet().await;
        let mut calls = vec![];
        for _ in 0..5 {
            calls.push(call(&app, "machines", "machines", "recipes@laptop", "create/build").await);
        }
        let tries = calls.into_iter().enumerate().map(|(i, c)| {
            let app = &app;
            async move { provision(app, "default", "machines", reserve(&format!("build-{i}"), "build", c)).await }
        });
        let made = futures::future::join_all(tries).await;
        assert_eq!(made.iter().filter(|r| r.is_ok()).count(), 2, "max is 2");
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM provisioned_nodes").fetch_one(&app.db).await.unwrap();
        assert_eq!(n, 2);
        // A node removed by hand: its record goes, so it no longer counts against max.
        let first = made.iter().flatten().next().unwrap().node.clone();
        crate::db::remove_node(&app.db, "default", &first).await.unwrap();
        assert!(crate::directory::Fleet::load(&app.db).await.unwrap().machine("default", &first).is_none());
        let c = call(&app, "machines", "machines", "recipes@laptop", "create/build").await;
        provision(&app, "default", "machines", reserve("build-9", "build", c)).await.unwrap();
        // A team that doesn't exist: refused, and the call can still be cited.
        crate::authz::store(
            &app.db,
            "default",
            &POLICY
                .replace("max: 2\n", "max: 9\n")
                .replace("team: infra }", "team: infra }\n      gpu: { names: gpu-*, team: ghosts }"),
        )
        .await
        .unwrap();
        let c = call(&app, "machines", "machines", "recipes@laptop", "create/gpu").await.unwrap();
        let e = provision(&app, "default", "machines", reserve("gpu-1", "gpu", Some(c.clone()))).await.unwrap_err();
        assert!(e.message.contains("team"), "{}", e.message);
        assert!(unused(&app.db, &c).await);
        let left: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM provisioned_nodes WHERE node = 'gpu-1')")
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert!(!left);
    }

    /// A provisioner reaches only its own machines and calls: not another provisioner's machine, not a call recorded
    /// in another tenant.
    #[tokio::test]
    async fn a_provisioner_reaches_only_its_own_machines_and_its_tenants_calls() {
        let app = fleet().await;
        let db = &app.db;
        crate::db::enrol(db, "default", "rent").await.unwrap();
        people::agent_admit(db, "default", "*@rent", "admin").await.unwrap();
        crate::authz::store(
            db,
            "default",
            &format!("{POLICY}  - node: rent\n    tool: rent\n    max: 1\n    profiles:\n      gpu: {{ names: gpu-*, team: infra }}\n"),
        )
        .await
        .unwrap();
        let c = call(&app, "machines", "machines", "recipes@laptop", "create/build").await;
        provision(&app, "default", "machines", reserve("build-1", "build", c)).await.unwrap();
        let key = "age1zvkyg2lqzraa2lnjvqej32nkuu0ues2s82hzrye869xeexvn73equnujwj";
        let e = provision(&app, "default", "rent", token_for("build-1", None, key)).await.unwrap_err();
        assert!(e.message.contains("didn't provision"), "{}", e.message);
        assert!(suspend(&app, "default", "rent", "build-1").await.is_err());
        // A call recorded in one tenant can't be cited in another.
        let other = people::tenant_add(db, "other", "Other", "admin").await.unwrap();
        crate::db::enrol(db, &other.id, "machines").await.unwrap();
        people::team_add(db, &other.id, "infra", None, "admin").await.unwrap();
        crate::authz::store(db, &other.id, POLICY).await.unwrap();
        let c = call(&app, "machines", "machines", "recipes@laptop", "create/build").await;
        let e = provision(&app, &other.id, "machines", reserve("build-5", "build", c.clone())).await.unwrap_err();
        assert!(e.message.contains("can't be cited"), "{}", e.message);
        assert!(unused(db, &c.unwrap()).await);
    }

    /// A join token is never bound to another node's key; a destroyed machine's sessions stop owning the machines
    /// they asked for, so a session of the same name on a later machine of that name doesn't inherit them.
    #[tokio::test]
    #[allow(
        deprecated,
        reason = "age's classic X25519 keys, deprecated in favour of post-quantum ones: the node's classic key, as nodes have"
    )]
    async fn keys_and_requesters_belong_to_one_node() {
        let app = fleet().await;
        let db = &app.db;
        let laptop_key = age::x25519::Identity::generate().to_public().to_string();
        sqlx::query("UPDATE nodes SET public_key = ? WHERE name = 'laptop'")
            .bind(&laptop_key)
            .execute(db)
            .await
            .unwrap();
        let c = call(&app, "machines", "machines", "recipes@laptop", "create/build").await;
        provision(&app, "default", "machines", reserve("build-1", "build", c)).await.unwrap();
        let e = provision(&app, "default", "machines", token_for("build-1", None, &laptop_key)).await.unwrap_err();
        assert!(e.message.contains("another node's"), "{}", e.message);
        // An agent on build-1 asks for build-2; build-1 is destroyed.
        let c = call(&app, "machines", "machines", "x@build-1", "create/build").await;
        provision(&app, "default", "machines", reserve("build-2", "build", c)).await.unwrap();
        deprovision(&app, "default", "machines", "build-1").await.unwrap();
        let fleet = crate::directory::Fleet::load(db).await.unwrap();
        assert_eq!(fleet.machine("default", "build-2").unwrap().requested_by, None);
    }

    /// Suspending a machine ends a token rotation under way, which would hand it a working token again.
    #[tokio::test]
    async fn suspending_ends_a_pending_rotation() {
        let app = fleet().await;
        let c = call(&app, "machines", "machines", "recipes@laptop", "create/build").await;
        provision(&app, "default", "machines", reserve("build-1", "build", c)).await.unwrap();
        crate::node_tokens::request_rotation(&app.db, "default", "build-1", "admin").await.unwrap();
        suspend(&app, "default", "machines", "build-1").await.unwrap();
        let state: String = sqlx::query_scalar("SELECT state FROM token_rotations WHERE node = 'build-1'")
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert_eq!(state, "failed");
    }

    /// In rules: `machine:<provisioner>/<profile>` matches a provisioned machine's things (what sync rules name), and
    /// `machine-owner` its owners; Fleetlayer's default asks spare a machine's owners; untrusted-input sessions can't
    /// pause, extend or destroy machines.
    #[tokio::test]
    async fn rules_name_provisioned_machines_and_their_owners() {
        let app = fleet().await;
        let db = &app.db;
        let c = call(&app, "machines", "machines", "recipes@laptop", "create/build").await;
        provision(&app, "default", "machines", reserve("build-1", "build", c)).await.unwrap();
        let fleet = crate::directory::Fleet::load(db).await.unwrap();
        let tenant = fleet.tenant("default").unwrap();
        let scope = Some(Scope::new(&fleet, tenant));
        let p = Compiled::parse(
            "version: 2\ndefault: deny\nuntrusted: [\"*@triage\"]\nprovisioners:\n  - node: machines\n    max: 2\n    profiles:\n      build: { names: build-*, team: infra }\nallow:\n  - { who: \"-@hub\", can: sync, to: \"machine:machines/build\" }\n  - { who: \"*\", can: call, to: \"tool:machines/*@*\" }\n",
        )
        .unwrap();
        assert!(p.decide_in(scope, "-@hub", "sync", "sync:claude/accounts@build-1", false).unwrap().allowed);
        assert!(!p.decide_in(scope, "-@hub", "sync", "sync:claude/accounts@laptop", false).unwrap().allowed);
        // A node someone enrolled by the same name elsewhere isn't a machine.
        assert!(!p.decide_in(scope, "-@hub", "sync", "sync:claude/accounts@build-7", false).unwrap().allowed);
        let destroy = "tool:machines/destroy/build-1@machines";
        assert!(p.machine_owner(scope, "recipes@laptop", destroy));
        assert!(p.machine_owner(scope, "other@laptop", destroy), "the same person's other agent");
        assert!(!p.machine_owner(scope, "x@web", destroy));
        assert!(!p.machine_owner(scope, "recipes@laptop", "tool:browser/destroy/build-1@machines"), "another tool");
        let d = p.decide_in(scope, "t@triage", "call", destroy, false).unwrap();
        assert!(!d.allowed && d.because.iter().any(|b| b.contains("untrusted")), "{:?}", d.because);
        assert!(p.decide_in(scope, "t@triage", "call", "tool:machines/list@machines", false).unwrap().allowed);
        // Nor can it rent one, bring one back or wake one.
        for t in [
            "tool:machines/create/build@machines",
            "tool:machines/resume/build-1@machines",
            "tool:machines/wake/build@machines",
        ] {
            assert!(!p.decide_in(scope, "t@triage", "call", t, false).unwrap().allowed, "{t}");
        }
        // The default asks.
        let defaults = Compiled::parse(POLICY.replace("ask: []\n", "").as_str()).unwrap();
        let ask = |who: &str, t: &str| defaults.ask_for_in(scope, who, "call", t);
        assert!(ask("recipes@laptop", "tool:machines/create/build@machines").is_some(), "creating spends money");
        assert!(ask("recipes@laptop", destroy).is_none(), "an owner destroys without asking");
        assert!(ask("x@web", destroy).is_some());
        assert!(ask("recipes@laptop", "tool:machines/pause/build-1@machines").is_none());
        assert!(ask("x@web", "tool:machines/pause/build-1@machines").is_some());
        assert!(ask("x@web", "tool:machines/list@machines").is_none());
        // An agent on another of the team's machines isn't an owner, though the team owns both nodes: it can't
        // destroy or extend its neighbours unasked. A person in the team is.
        let w = call(&app, "machines", "machines", "-@machines", "wake/build").await;
        provision(&app, "default", "machines", reserve("build-2", "build", w)).await.unwrap();
        people::team_member(db, "default", "infra", "a", true, false, "admin").await.unwrap();
        let fleet = crate::directory::Fleet::load(db).await.unwrap();
        let scope = Some(Scope::new(&fleet, fleet.tenant("default").unwrap()));
        assert!(!defaults.machine_owner(scope, "w@build-2", destroy));
        assert!(defaults.ask_for_in(scope, "w@build-2", "call", "tool:machines/extend/build-2@machines").is_some());
        assert!(defaults.machine_owner(scope, "person:a", "tool:machines/destroy/build-2@machines"));
        // A provisioner the policy no longer names makes no machines.
        let gone = Compiled::parse(
            "version: 2\ndefault: deny\nallow:\n  - { who: \"-@hub\", can: sync, to: \"machine:machines/build\" }\n",
        )
        .unwrap();
        assert!(!gone.decide_in(scope, "-@hub", "sync", "sync:claude/accounts@build-1", false).unwrap().allowed);
        // A provisioner with its own tool name gets the default asks under it.
        let custom =
            Compiled::parse(&POLICY.replace("ask: []\n", "").replace("max: 2", "tool: rent\n    max: 2")).unwrap();
        assert!(custom.ask_for_in(scope, "x@web", "call", "tool:rent/create/build@machines").is_some());
    }

    #[test]
    fn provisioners_are_checked_when_the_policy_loads() {
        let with = |p: &str| Compiled::parse(&format!("version: 2\ndefault: allow\nprovisioners:\n{p}"));
        assert!(with("  - { node: m, max: 1, profiles: { b: { names: build-*, team: infra } } }").is_ok());
        for bad in [
            "  - { node: m, max: 0, profiles: { b: { names: build-*, team: infra } } }",
            "  - { node: m, max: 1, profiles: {} }",
            "  - { node: m, max: 1, profiles: { b: { names: \"*\", team: infra } } }",
            "  - { node: m, max: 1, profiles: { b: { names: build, team: infra } } }",
            "  - { node: m, max: 1, profiles: { b: { names: build-*, team: infra }, c: { names: build-x*, team: infra } } }",
        ] {
            assert!(with(bad).is_err(), "{bad}");
        }
    }
}
