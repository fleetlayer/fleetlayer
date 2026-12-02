//! Who this sign-in service trusts to administer each fleet's workload identity (sc-8741, `docs/guides/openbao.md`):
//! confirming a node's workload key, revoking one, and approving OpenBao's ask-each-time reads. The control plane says
//! who its admins are, but a compromised control plane could make anyone an admin; so the right needs both: being on
//! this service's own list (`workload/admins.json`) and being an admin according to the control plane. The control
//! plane can take it away, never give it.
//!
//! The list starts empty. The operator adds the first admin on this machine (`fleetlayer-signin admins add`); after
//! that, a listed admin adds others on `/workload/admins` with their passkey. Nothing seeds it from what the control
//! plane said before. The file is read on every check, so a change from the command line applies at once.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// One admin on the list: when, by whom and how they were added.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub added_at: i64,
    /// `operator` (the command line), or the person ID of the listed admin who added them.
    pub added_by: String,
}

/// The list: by tenant ID, the person IDs on it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Admins {
    #[serde(default)]
    pub tenants: BTreeMap<String, BTreeMap<String, Entry>>,
}

impl Admins {
    pub fn listed(&self, tenant: &str, person: &str) -> bool {
        self.tenants.get(tenant).is_some_and(|t| t.contains_key(person))
    }

    /// The person IDs on a tenant's list.
    pub fn of(&self, tenant: &str) -> Vec<String> {
        self.tenants.get(tenant).map(|t| t.keys().cloned().collect()).unwrap_or_default()
    }

    pub fn is_empty(&self) -> bool {
        self.tenants.values().all(BTreeMap::is_empty)
    }
}

/// Where the list is kept: `<sign-in folder>/workload/admins.json`.
pub fn file(dir: &Path) -> PathBuf {
    dir.join("workload").join("admins.json")
}

/// The list as it is on disk now (empty when there's no file).
pub fn load(dir: &Path) -> anyhow::Result<Admins> {
    let f = file(dir);
    match std::fs::read(&f) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| anyhow::anyhow!("{}: {e}", f.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Admins::default()),
        Err(e) => anyhow::bail!("{}: {e}", f.display()),
    }
}

fn save(dir: &Path, a: &Admins) -> anyhow::Result<()> {
    let f = file(dir);
    if let Some(parent) = f.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::store::write_private(&f, &serde_json::to_vec_pretty(a)?)
}

/// Whether `person` is on `tenant`'s list. A list that can't be read counts as empty: nobody is trusted.
pub fn listed(dir: &Path, tenant: &str, person: &str) -> bool {
    match load(dir) {
        Ok(a) => a.listed(tenant, person),
        Err(e) => {
            tracing::error!("reading the workload admins: {e:#}");
            false
        }
    }
}

/// Add `person` to `tenant`'s list. False when they were on it already.
pub fn add(dir: &Path, tenant: &str, person: &str, by: &str) -> anyhow::Result<bool> {
    anyhow::ensure!(valid_id(tenant) && valid_id(person), "a tenant or person ID is letters, digits, '_' and '-'");
    let mut a = load(dir)?;
    let t = a.tenants.entry(tenant.to_string()).or_default();
    if t.contains_key(person) {
        return Ok(false);
    }
    t.insert(person.to_string(), Entry { added_at: crate::store::now_ms(), added_by: by.to_string() });
    save(dir, &a)?;
    Ok(true)
}

/// Take `person` off `tenant`'s list. Refused for the last one: someone must be able to add others.
pub fn remove(dir: &Path, tenant: &str, person: &str) -> anyhow::Result<()> {
    let mut a = load(dir)?;
    let Some(t) = a.tenants.get_mut(tenant) else { anyhow::bail!("{person} isn't on {tenant}'s list") };
    anyhow::ensure!(t.contains_key(person), "{person} isn't on {tenant}'s list");
    anyhow::ensure!(t.len() > 1, "{person} is {tenant}'s last admin here: add another before taking them off");
    t.remove(person);
    save(dir, &a)
}

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

pub const USAGE: &str =
    "usage: fleetlayer-signin admins list|add|remove --dir <folder> [--tenant <tenant ID> --person <person ID>]";

/// `fleetlayer-signin admins list|add|remove --dir <folder> --tenant <id> --person <id>`: the operator's way to add
/// the first admin (and to recover when nobody listed can sign in).
pub fn command(args: &[&str]) -> anyhow::Result<()> {
    let mut it = args.iter();
    let verb = it.next().copied().unwrap_or_default();
    let (mut dir, mut tenant, mut person) = (None, None, None);
    while let Some(a) = it.next() {
        match *a {
            "--dir" => dir = it.next().map(PathBuf::from),
            "--tenant" => tenant = it.next().map(|s| s.to_string()),
            "--person" => person = it.next().map(|s| s.to_string()),
            other => anyhow::bail!("unknown argument {other:?}\n{USAGE}"),
        }
    }
    let dir = dir.ok_or_else(|| anyhow::anyhow!("{USAGE}"))?;
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
    let dir = crate::expand(&home, &dir);
    anyhow::ensure!(dir.join("keys").exists(), "{} isn't a sign-in folder", dir.display());
    match verb {
        "list" => {
            let a = load(&dir)?;
            if a.is_empty() {
                println!(
                    "Nobody is listed: no node key can be confirmed and no ask-each-time read approved. Add the first \
                     admin with: fleetlayer-signin admins add --dir {} --tenant <tenant ID> --person <person ID>",
                    dir.display()
                );
            }
            for (t, people) in &a.tenants {
                for (p, e) in people {
                    println!("{t}  {p}  added by {} at {}", e.added_by, e.added_at);
                }
            }
            Ok(())
        }
        "add" | "remove" => {
            let (Some(t), Some(p)) = (tenant, person) else { anyhow::bail!("{USAGE}") };
            if verb == "add" {
                if add(&dir, &t, &p, "operator")? {
                    println!(
                        "{p} is on {t}'s list now: once the control plane calls them an admin of it too, they may \
                         confirm node keys and approve ask-each-time reads (at once, no restart)."
                    );
                } else {
                    println!("{p} was on {t}'s list already.");
                }
            } else {
                remove(&dir, &t, &p)?;
                println!("{p} is off {t}'s list.");
            }
            Ok(())
        }
        _ => anyhow::bail!("{USAGE}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_added_to_once_and_never_empties() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load(dir.path()).unwrap().is_empty(), "it starts empty");
        assert!(!listed(dir.path(), "t_1", "p_a"));
        assert!(add(dir.path(), "t_1", "p_a", "operator").unwrap());
        assert!(!add(dir.path(), "t_1", "p_a", "operator").unwrap(), "once");
        assert!(listed(dir.path(), "t_1", "p_a") && !listed(dir.path(), "t_2", "p_a"));
        assert!(remove(dir.path(), "t_1", "p_a").is_err(), "the last one stays");
        add(dir.path(), "t_1", "p_b", "p_a").unwrap();
        remove(dir.path(), "t_1", "p_a").unwrap();
        assert_eq!(load(dir.path()).unwrap().of("t_1"), ["p_b"]);
        assert!(add(dir.path(), "t 1", "p", "x").is_err());
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(file(dir.path())).unwrap().permissions().mode() & 0o777, 0o600);
        // A list that can't be read trusts nobody.
        std::fs::write(file(dir.path()), "not json").unwrap();
        assert!(!listed(dir.path(), "t_1", "p_b"));
    }
}
