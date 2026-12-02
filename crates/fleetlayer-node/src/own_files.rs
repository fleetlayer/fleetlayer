//! A person's own instruction files (sc-8682, `docs/guides/agent-instructions.md`): their global `~/.claude/CLAUDE.md`,
//! changed by an agent's proposal they approved, only where they granted it in this node's node.yaml:
//!
//! ```yaml
//! identity: {issuer: https://signin.example.com}   # where the person's approver devices are pinned
//! own_instructions:
//!   - name: claude-global
//!     path: ~/.claude/CLAUDE.md
//!     person: p_…                                    # whose file: only their approval changes it
//! ```
//!
//! Nothing is granted by default, and nothing but node.yaml grants it. The node trusts the control plane for nothing
//! here: it applies a change only when
//! - the person's approver device signed the decision (decision bytes v2), with a key their sign-in service pinned
//!   for them (fetched from `identity.issuer`, not from the control plane);
//! - what they signed is exactly this change: the detail ends with the diff from the file as it is now on disk to
//!   the proposed text, and the proposed text in full (`fleetlayer_secrets::own_file::proposes`);
//! - the approval hasn't been used here before.
//!
//! Before writing, the file as it was is copied to `~/.local/state/fleetlayer/own-files/<name>/` (the last 20 kept);
//! the new text is written beside it and renamed into place, with the file's mode.

use std::path::{Path, PathBuf};

use base64::Engine;
use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;
use fleetlayer_secrets::own_file as of;
use serde_json::{Value, json};

use crate::Node;

/// How many earlier versions of a file are kept.
const BACKUPS: usize = 20;
/// An approval older than this applies nothing (a proposal lapses after 7 days).
const APPROVAL_MAX_AGE_MS: i64 = 8 * 86_400_000;

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// The grant for `name`, with its path made absolute, or why there's none.
fn grant(node: &Node, name: &str) -> Result<(crate::config::OwnInstructionsConfig, PathBuf), RpcError> {
    let g = node.own_instructions.iter().find(|g| g.name == name).cloned().ok_or_else(|| {
        RpcError::refused(format!(
            "{} has no own instruction file called {name}: the person grants one in its node.yaml (own_instructions)",
            node.name
        ))
    })?;
    let id_ok = |x: &str| {
        !x.is_empty() && x.len() <= 64 && x.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
    if !id_ok(&g.name) || !id_ok(&g.person) || !id_ok(&g.tenant) {
        return Err(RpcError::refused(format!(
            "own_instructions {name}: its name, tenant and person are letters, digits, '-' and '_'"
        )));
    }
    let path = match Path::new(&g.path).strip_prefix("~") {
        Ok(rest) => node.home.join(rest),
        Err(_) => PathBuf::from(&g.path),
    };
    if let Some(why) = of::refused(&path, &node.home) {
        return Err(RpcError::refused(format!("{name} can't be changed by Fleetlayer: {why}")));
    }
    Ok((g, path))
}

fn read(path: &Path) -> Result<String, RpcError> {
    match std::fs::read(path) {
        Ok(b) => String::from_utf8(b).map_err(|_| RpcError::refused(format!("{} isn't UTF-8 text", path.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(RpcError::internal(format!("reading {}: {e}", path.display()))),
    }
}

/// `link/own_file_read`
pub fn serve_read(node: &Node, r: l::OwnFileRead) -> Result<Value, RpcError> {
    let (g, path) = grant(node, &r.name)?;
    let text = read(&path)?;
    if let Some(why) = of::unreadable(&text) {
        return Err(RpcError::refused(format!("{} can't be shown to a person whole: {why}", path.display())));
    }
    let f = l::OwnFile { name: g.name, path: path.display().to_string(), person: g.person, text };
    serde_json::to_value(f).map_err(|e| RpcError::internal(e.to_string()))
}

/// `link/own_file_apply`
pub async fn serve_apply(node: &Node, r: l::OwnFileApply) -> Result<Value, RpcError> {
    let (g, path) = grant(node, &r.name)?;
    let issuer = crate::openbao::issuer(node).map_err(RpcError::refused)?;
    let a = &r.approval;
    let s = |k: &str| a[k].as_str().unwrap_or_default().to_string();
    let id = s("id");
    if s("status") != "approved" {
        return Err(RpcError::refused(format!("approval {id} isn't approved")));
    }
    if s("verb") != of::VERB || !s("to").starts_with(&format!("instructions:own/{}@{}#", g.name, node.name)) {
        return Err(RpcError::refused(format!("approval {id} is for something else")));
    }
    let created = a["createdAt"].as_i64().unwrap_or(0);
    let now = now_ms();
    if created <= 0 || now - created > APPROVAL_MAX_AGE_MS || created > now + 120_000 {
        return Err(RpcError::refused(format!("approval {id} is too old, or dated in the future")));
    }
    if let Some(why) = of::unreadable(&r.text) {
        return Err(RpcError::refused(format!("the proposed text can't be applied: {why}")));
    }
    if let Some(why) = of::not_plain(&s("from"), 160) {
        return Err(RpcError::refused(format!("approval {id} names its proposer oddly: {why}")));
    }
    let current = read(&path)?;
    let detail = s("detail");
    let from_line = of::from_line(&s("from"), &g.person, &g.name, &path.display().to_string(), &node.name);
    let change = of::change(&g.name, &current, &r.text);
    if !of::proposes(&detail, &from_line, &change) {
        // The file changed after the proposal was made (or the approval is for another text): nothing is written.
        return Ok(json!({"applied": false, "outcome": format!(
            "{} changed after the proposal was made, or the approval was for another text: nothing was written. \
             Read it again and propose against it", g.name)}));
    }
    // The person's own device, by a key their sign-in service pinned for them.
    let key_id = s("decisionKey");
    let sig = s("decisionSig");
    if key_id.is_empty() || sig.is_empty() {
        return Err(RpcError::refused(format!(
            "approval {id} wasn't signed by an approver device: a change to {}'s own file needs Touch ID or Face ID",
            g.person
        )));
    }
    let pin = pinned_key(&issuer, &key_id).await.map_err(RpcError::refused)?;
    if pin.person != g.person || pin.tenant != g.tenant {
        return Err(RpcError::refused(format!("approval {id} was signed by someone else's device")));
    }
    let msg = fleetlayer_secrets::workload::decision_bytes_v2(
        &pin.tenant,
        Some(&issuer),
        &id,
        true,
        &s("from"),
        &s("verb"),
        &s("to"),
        Some(&detail),
        a["holdMs"].as_i64().unwrap_or(0),
        created,
    )
    .ok_or_else(|| RpcError::refused(format!("approval {id} can't be checked")))?;
    let b64 = |x: &str| base64::engine::general_purpose::STANDARD.decode(x).ok();
    let signed = match (b64(&pin.sign_key), b64(&sig)) {
        (Some(k), Some(sg)) => of::verify_p256(&k, &msg, &sg),
        _ => false,
    };
    if !signed {
        return Err(RpcError::refused(format!(
            "approval {id}'s signature doesn't check out against {}'s pinned device: nothing was written",
            g.person
        )));
    }
    let dir = node.home.join(".local/state/fleetlayer/own-files");
    let home = node.home.clone();
    // Exactly the text that was shown and signed.
    let (name, text) = (g.name.clone(), r.text.clone());
    let outcome =
        tokio::task::spawn_blocking(move || write(&dir, &home, &name, &path, Some(&id), true, &current, &text))
            .await
            .map_err(|e| RpcError::internal(e.to_string()))?
            .map_err(RpcError::refused)?;
    tracing::info!(file = %g.name, by = %s("from"), key = %key_id, "own instruction file changed: {outcome}");
    Ok(json!({"applied": true, "outcome": outcome}))
}

/// An approver key as the person's sign-in service pinned it.
struct Pin {
    tenant: String,
    person: String,
    sign_key: String,
}

async fn pinned_key(issuer: &str, key: &str) -> Result<Pin, String> {
    if !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') || key.len() > 128 {
        return Err("the approver key's ID isn't one".into());
    }
    let http = crate::openbao::client()?;
    let r = http
        .get(format!("{issuer}/workload/approver_keys/{key}"))
        .send()
        .await
        .map_err(|e| format!("the sign-in service ({issuer}) can't be reached: {e}"))?;
    if r.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(format!(
            "approver key {key} isn't pinned at {issuer}: its person confirms it on the sign-in service's page first"
        ));
    }
    if !r.status().is_success() {
        return Err(format!("the sign-in service answered {}", r.status()));
    }
    let v: Value = r.json().await.map_err(|e| format!("the sign-in service's answer: {e}"))?;
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    if s("key") != key || s("tenant").is_empty() || s("person").is_empty() || s("signKey").is_empty() {
        return Err("the sign-in service's answer isn't a pinned approver key".into());
    }
    Ok(Pin { tenant: s("tenant"), person: s("person"), sign_key: s("signKey") })
}

/// The new text in the file's place, if it still holds `was`: for an approval (`Some`), recorded as used first, once
/// ever; with `keep`, the file as it was is kept first.
#[allow(clippy::too_many_arguments)]
fn write(
    dir: &Path,
    home: &Path,
    name: &str,
    path: &Path,
    approval: Option<&str>,
    keep: bool,
    was: &str,
    text: &str,
) -> Result<String, String> {
    // One write at a time on this node (the fleet instructions' import line included): the check against the file,
    // the record of the approval and the rename happen with no other write between them, so two approvals made
    // against the same text can't both apply.
    let _one = crate::instructions::GLOBAL_FILES.lock().unwrap_or_else(|p| p.into_inner());
    // Checked again right before writing: a link put in place since the first check is refused too.
    if let Some(why) = of::refused(path, home) {
        return Err(why);
    }
    if read(path).map_err(|e| e.message)? != was {
        return Err(format!("{name} changed while the change was being checked: nothing was written"));
    }
    if let Some(approval) = approval {
        // Fails closed: a record that can't be read or written applies nothing.
        let used_file = dir.join("used-approvals.json");
        let mut used: Vec<String> = match std::fs::read(&used_file) {
            Ok(b) => serde_json::from_slice(&b)
                .map_err(|e| format!("{} can't be read ({e}): nothing was written", used_file.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
            Err(e) => return Err(format!("{}: {e}: nothing was written", used_file.display())),
        };
        if used.iter().any(|u| u == approval) {
            return Err(format!("approval {approval} was applied here already"));
        }
        used.push(approval.to_string());
        let from = used.len().saturating_sub(500);
        let record = serde_json::to_string(&used[from..]).map_err(|e| e.to_string())?;
        fleetlayer_secrets::write::atomic(&used_file, &record)
            .map_err(|e| format!("recording approval {approval}: {e}: nothing was written"))?;
    }
    let backups = dir.join(name);
    let backup = backups.join(format!("{}.md", now_ms()));
    let existed = path.exists();
    if keep && existed {
        std::fs::create_dir_all(&backups).map_err(|e| format!("{}: {e}", backups.display()))?;
        fleetlayer_secrets::write::atomic(&backup, was).map_err(|e| format!("keeping a copy: {e}"))?;
        prune(&backups);
    }
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path).map(|m| m.permissions().mode() & 0o7777).unwrap_or(0o644);
    // One rename into place (a link put there meanwhile is replaced, never followed), then the file's own mode back.
    fleetlayer_secrets::write::atomic(path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    // Written by now: a mode that can't be put back is a warning, not a refusal.
    let warning = match std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)) {
        Ok(()) => String::new(),
        Err(e) => {
            tracing::warn!(file = %path.display(), "putting the file's mode back ({mode:o}): {e}");
            format!(" (its mode couldn't be set back to {mode:o}: {e}; it's 600 now)")
        }
    };
    Ok(if keep && existed {
        format!("{name} is changed{warning}; the earlier text is in {}", backup.display())
    } else {
        format!("{name} is written{warning}")
    })
}

/// Keep the newest [`BACKUPS`] copies.
fn prune(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<PathBuf> =
        rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "md")).collect();
    files.sort();
    let extra = files.len().saturating_sub(BACKUPS);
    for f in &files[..extra] {
        let _ = std::fs::remove_file(f);
    }
}

/// `fleetlayer instructions restore <name> [--from <copy>]` on this machine: put a kept copy back (the newest when
/// none is named: the text before the latest applied change). The person's own command: no approval, since they run
/// it at the machine. A restore keeps no copy of its own, so running it again puts back the same text, never the
/// change it undid (that's still in the approval's request).
pub fn restore(node: &Node, name: &str, from: Option<&Path>) -> Result<String, String> {
    let (g, path) = grant(node, name).map_err(|e| e.message)?;
    let backups = node.home.join(".local/state/fleetlayer/own-files").join(&g.name);
    let copy = match from {
        Some(f) => f.to_path_buf(),
        None => {
            let mut all: Vec<PathBuf> = std::fs::read_dir(&backups)
                .map_err(|_| format!("no copies of {name} are kept"))?
                .flatten()
                .map(|e| e.path())
                .collect();
            all.sort();
            all.pop().ok_or_else(|| format!("no copies of {name} are kept"))?
        }
    };
    if copy.parent() != Some(backups.as_path()) {
        return Err(format!("{} isn't one of {name}'s kept copies ({})", copy.display(), backups.display()));
    }
    let text = std::fs::read_to_string(&copy).map_err(|e| format!("{}: {e}", copy.display()))?;
    let now = read(&path).map_err(|e| e.message)?;
    write(&node.home.join(".local/state/fleetlayer/own-files"), &node.home, &g.name, &path, None, false, &now, &text)?;
    Ok(format!("{name} is back to {}", copy.display()))
}

#[cfg(test)]
mod tests;
