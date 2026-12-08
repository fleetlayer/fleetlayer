//! Approving from a device on your chain (sc-10981, `docs/device-chains.md`, `fleetlayer_plane::approval`).
//!
//! With device chains on, a person decides a request by signing it with the key of a device on their own chain (a
//! phone, a Mac or a command line), sent as [`KEY_HEADER`] and [`SIGNATURE_HEADER`]. The decision counts when that
//! key is live on the chain now, its person may decide this request and is still a member, and the signature covers
//! the request as it stands here, under this plane's and root's IDs. Revoking the device ends its decisions at once.
//!
//! **`chain_approvals: true`** (hosted cells) makes that the only way to approve. Tokens (the admin token, approve and
//! delegate tokens, a device's sign-in token, the dashboard), approver keys and `fleetlayer-control approvals approve`
//! only refuse; sign-in tokens stop working; nobody approves for someone else, an admin included. So the plane's
//! operator, who holds its admin token and command line, can't approve anything through a supported path. Once on, the
//! setting is kept in the database ([`settle`]), so turning it off in control.yaml stops the plane from starting.
//!
//! What it doesn't do: an operator who runs other code, or edits the database, can still act as if a request were
//! approved. Each approval's audit entry carries the decision's signature, the device's key, the link that added it
//! and the chain's head, so the person's own devices can find every approval they didn't sign.

use axum::http::{HeaderMap, StatusCode};
use fleetlayer_plane::approval::{self, Decision};
use sqlx::Row;

use crate::App;
use crate::db::{DEFAULT_TENANT, Db, now_ms};

/// The deciding device's key ID on its chain.
pub const KEY_HEADER: &str = "fleetlayer-chain-key";
/// Its signature over [`approval::bytes`], base64url: ASN.1 DER for ES256, 64 bytes for EdDSA.
pub const SIGNATURE_HEADER: &str = "fleetlayer-chain-signature";
/// The setting's name in `fixed_settings`.
const NAME: &str = "chain_approvals";

/// Whether this plane approves only with chain-signed decisions.
pub async fn on(db: &Db) -> anyhow::Result<bool> {
    Ok(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM fixed_settings WHERE name = ?")
        .bind(NAME)
        .fetch_one(db)
        .await?
        > 0)
}

/// Turn it on, for good. What was approved before without a chain ends now (renewing approvals included, which would
/// otherwise last for as long as they're used), and every approver key goes: from here on only chains approve.
pub async fn turn_on(db: &Db) -> anyhow::Result<()> {
    let now = now_ms();
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    let new = sqlx::query("INSERT INTO fixed_settings (name, since) VALUES (?, ?) ON CONFLICT DO NOTHING")
        .bind(NAME)
        .bind(now)
        .execute(&mut *tx)
        .await?
        .rows_affected()
        == 1;
    if new {
        sqlx::query(
            "UPDATE approvals SET expires_at = ?1 WHERE status = 'approved' AND (expires_at IS NULL OR expires_at > ?1)
               AND (decision_key IS NULL OR decision_key NOT LIKE 'chain:%')",
        )
        .bind(now)
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE approver_keys SET status = 'removed', removed_at = ? WHERE status != 'removed'")
            .bind(now)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// End the approvals that devices no longer on `chain` decided, in the transaction that takes the link removing them
/// (`crate::chains::take`): revoking a device takes back what it approved.
pub async fn end_revoked(tx: &mut sqlx::SqliteConnection, chain: &str) -> anyhow::Result<u64> {
    let now = now_ms();
    let prefix = format!("chain:{chain}/");
    Ok(sqlx::query(
        "UPDATE approvals SET expires_at = ?1 WHERE status = 'approved' AND (expires_at IS NULL OR expires_at > ?1)
           AND substr(decision_key, 1, length(?2)) = ?2
           AND substr(decision_key, length(?2) + 1) NOT IN (SELECT kid FROM chain_keys WHERE chain = ?3)",
    )
    .bind(now)
    .bind(&prefix)
    .bind(chain)
    .execute(&mut *tx)
    .await?
    .rows_affected())
}

/// At start: `configured` is control.yaml's `chain_approvals`, `chains` its `device_chains`. On in the file, it's kept
/// in the database (when `writable`); kept there already, it stays on whatever the file says, and a serving plane
/// (`serving`) whose file says otherwise refuses to start rather than run as if it were off.
pub async fn settle(db: &Db, configured: bool, chains: bool, writable: bool, serving: bool) -> anyhow::Result<()> {
    let was = on(db).await?;
    if (configured || was) && !chains && serving {
        anyhow::bail!("chain_approvals needs device_chains: true in control.yaml: approvals come from people's chains");
    }
    if configured && !was && writable {
        turn_on(db).await?;
    }
    if was && !configured && serving {
        anyhow::bail!(
            "this control plane approves only with devices on people's chains (chain_approvals), for good since it was \
             turned on: put chain_approvals: true back in control.yaml. It can't be turned off; a control plane \
             without it is a new control plane"
        );
    }
    Ok(())
}

/// Whether a request carries a chain-signed decision.
pub fn presented(headers: &HeaderMap) -> bool {
    headers.contains_key(KEY_HEADER) || headers.contains_key(SIGNATURE_HEADER)
}

/// A decision checked against the chain: who made it, with which device, and the chain as it stood.
#[derive(Debug, Clone)]
pub struct Signed {
    pub person: String,
    /// `person:<handle>`.
    pub who: String,
    pub chain: String,
    pub kid: String,
    pub label: String,
    pub kind: &'static str,
    /// The link that added the device, and the chain's head when it decided.
    pub added_seq: u64,
    pub head_seq: u64,
    pub head: String,
    /// The signature, base64url, as sent.
    pub sig: String,
}

impl Signed {
    /// As decisions are recorded: `person:<handle> (chain device <label>, <kid>)`.
    pub fn by(&self) -> String {
        format!("{} (chain {} device {:?}, {})", self.who, self.kind, self.label, self.kid)
    }

    /// What the audit entry adds, so the person's devices can check it later against the chain they pin.
    pub fn evidence(&self) -> String {
        format!(
            " (signed on chain {} by device {}, added at link {}, the chain at link {} {}; signature {})",
            self.chain, self.kid, self.added_seq, self.head_seq, self.head, self.sig
        )
    }

    /// As `approvals.decision_key` keeps it.
    pub fn key(&self) -> String {
        format!("chain:{}/{}", self.chain, self.kid)
    }
}

/// Check the chain-signed decision in `headers` on request `r`, as it stands: the key is live on exactly one person's
/// chain, as a device that decides; that person may decide `r` themselves (never as an admin for someone else) and
/// is still a member; and the signature covers `r` and `approve` under this plane's and root's IDs.
pub async fn check(
    app: &App,
    tenant: &str,
    headers: &HeaderMap,
    r: &crate::approvers::Request,
    approve: bool,
) -> Result<Signed, String> {
    let h = |n: &str| headers.get(n).and_then(|v| v.to_str().ok()).map(str::trim).filter(|v| !v.is_empty());
    let kid = h(KEY_HEADER).ok_or("a chain-signed decision names its device's key in Fleetlayer-Chain-Key")?;
    let sig_b64 =
        h(SIGNATURE_HEADER).ok_or("a chain-signed decision carries its signature in Fleetlayer-Chain-Signature")?;
    let sig = crate::browser_keys::unb64(sig_b64).map_err(|_| "the signature is base64url".to_string())?;
    if sig.len() > approval::MAX_SIGNATURE {
        return Err("a decision's signature is at most 72 bytes".into());
    }
    if !crate::chains::on() {
        return Err("this control plane keeps no device chains, so it takes no chain-signed decisions".into());
    }
    let rows = sqlx::query(
        "SELECT k.chain, substr(o.owner, 8) FROM chain_keys k JOIN chain_owners o ON o.chain = k.chain
         WHERE k.kid = ? AND k.kind IN ('phone', 'mac', 'cli') AND o.owner LIKE 'person:%'",
    )
    .bind(kid)
    .fetch_all(&app.db)
    .await
    .map_err(|e| e.to_string())?;
    let (chain_id, person): (String, String) = match rows.as_slice() {
        [row] => (row.get(0), row.get(1)),
        [] => return Err(format!("device {kid} isn't on anyone's chain here (revoked, or never added)")),
        _ => return Err(format!("device {kid} is on more than one chain, so it decides nothing")),
    };
    let s = crate::chains::state(&app.db, &chain_id)
        .await
        .map_err(|(_, e)| e)?
        .ok_or_else(|| format!("chain {chain_id} is gone"))?;
    let live = s.device(kid).ok_or_else(|| format!("device {kid} isn't on chain {chain_id} any more"))?;
    let d = Decision {
        plane: &s.plane,
        root: &s.root,
        chain: &s.chain,
        kid,
        tenant,
        id: &r.id,
        from: &r.from,
        verb: &r.verb,
        to: &r.to,
        detail: r.detail.as_deref(),
        hold_ms: r.hold_ms,
        created_at: r.created_at,
        approve,
    };
    // The signature first: who decides is looked up only for a decision the device really signed.
    approval::check(&live.device, &d, &sig)?;
    let route = crate::stepup::Route { owner: r.owner.clone(), goes_to: r.goes_to.clone() };
    let fleet = app.authz.fleet(&app.db).await.map_err(|e| e.to_string())?;
    let (pid, who, as_admin) = crate::stepup::person_may_decide(&fleet, tenant, &person, Some(&route))?;
    if as_admin {
        return Err(format!(
            "{who} may not decide this request: it's for the tool's owner ({}) to decide, from a device on their own chain",
            r.owner.as_deref().filter(|o| !o.is_empty()).unwrap_or("nobody")
        ));
    }
    Ok(Signed {
        person: pid,
        who,
        chain: s.chain.clone(),
        kid: kid.to_string(),
        label: live.device.label.clone(),
        kind: live.device.kind.name(),
        added_seq: live.seq,
        head_seq: s.seq,
        head: s.hash.clone(),
        sig: sig_b64.to_string(),
    })
}

/// The chain-signed decision on request `id` in `headers`, checked (None when there's none), for `POST
/// /v1/approvals/<id>`. Without one, approving is refused on a plane with chain approvals on. Every refusal is
/// audited.
pub async fn decision(
    app: &App,
    headers: &HeaderMap,
    id: &str,
    approve: bool,
    hold: bool,
) -> Result<Option<Signed>, (StatusCode, String)> {
    let internal = |e: anyhow::Error| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    if !presented(headers) {
        if approve && on(&app.db).await.map_err(internal)? {
            let why = refusal(id);
            let who = match crate::api::scope_of(app, headers).await {
                Some(crate::api::Scope::Admin) => "admin token",
                _ if crate::approvers::presented(headers) => "an approver key",
                _ => "a token",
            };
            crate::api::audit_refusal(app, who, id, why.clone()).await;
            return Err((StatusCode::FORBIDDEN, why));
        }
        return Ok(None);
    }
    let r = crate::approvers::request(&app.db, DEFAULT_TENANT, id)
        .await
        .map_err(internal)?
        .filter(|r| r.status == "pending")
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("no pending request {id}")))?;
    if hold {
        return Err((
            StatusCode::BAD_REQUEST,
            "a signed decision holds for what the request asked: leave out `for`".into(),
        ));
    }
    match check(app, DEFAULT_TENANT, headers, &r, approve).await {
        Ok(c) => Ok(Some(c)),
        Err(e) => {
            // The header is the caller's: only a short run of key-ID characters of it goes in the log.
            let key: String = headers
                .get(KEY_HEADER)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("?")
                .chars()
                .take(32)
                .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '?' })
                .collect();
            crate::api::audit_refusal(app, &format!("chain device {key}"), id, e.clone()).await;
            Err((StatusCode::FORBIDDEN, e))
        }
    }
}

/// Record `c`'s decision on request `id`, as `by`: only while its device is still on its chain, checked in the same
/// statement; an approval keeps the signature with the request, as an approver key's is kept.
pub async fn decide(
    db: &Db,
    c: &Signed,
    id: &str,
    approve: bool,
    by: &str,
) -> anyhow::Result<Option<crate::approvals::Decided>> {
    let done = crate::approvals::decide_signed(db, DEFAULT_TENANT, id, approve, by, (&c.chain, &c.kid)).await?;
    if done.is_some() && approve {
        sqlx::query("UPDATE approvals SET decision_key = ?, decision_sig = ? WHERE tenant = ? AND id = ?")
            .bind(c.key())
            .bind(&c.sig)
            .bind(DEFAULT_TENANT)
            .bind(id)
            .execute(db)
            .await?;
    }
    Ok(done)
}

/// Why a token, an approver key or the command line can't approve request `id` on this plane, and what to do instead.
pub fn refusal(id: &str) -> String {
    format!(
        "request {id} is approved only from a device on the deciding person's own chain, with `fleetlayer plane \
         chain approve {id} --url <this plane>` on it: this control plane's approvals come from people's chains, so tokens, approver keys and the control plane's command line only refuse. To let an agent go ahead without asking, change the policy instead: allow it (for example `allow: - {{ who: \"deploy@*\", can: call, to: \"tool:deploy@*\" }}`), or remove the `ask:` rule for that role"
    )
}

/// How many devices that decide are live on the chain of person `person` (a person ID).
pub async fn devices_of(db: &Db, person: &str) -> i64 {
    sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM chain_keys k JOIN chain_owners o ON o.chain = k.chain
         WHERE o.owner = ? AND k.kind IN ('phone', 'mac', 'cli')",
    )
    .bind(format!("person:{person}"))
    .fetch_one(db)
    .await
    .unwrap_or(0)
}

#[cfg(test)]
#[path = "chain_approvals_tests.rs"]
mod tests;
