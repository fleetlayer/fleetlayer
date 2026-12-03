//! Passkeys the operator approved on this machine (`workload/approved-passkeys.json`, read on every check, as
//! `admins.json` is): a passkey an invite added to someone this service already knew, or to a workload admin, is
//! held (`StoredPasskey::held`) and vouches for no admin action until it's listed here (sc-9080). Kept apart from
//! `people.json`, which the running service holds in memory and rewrites, so the command line can approve while it
//! runs.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub fn file(dir: &Path) -> PathBuf {
    dir.join("workload").join("approved-passkeys.json")
}

/// By person ID, the passkey IDs (`passkeys::id_of`) approved. A file that can't be read counts as empty: nothing held
/// is trusted.
pub fn load(dir: &Path) -> BTreeMap<String, BTreeSet<String>> {
    std::fs::read(file(dir)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn approved(dir: &Path, person: &str, id: &str) -> bool {
    load(dir).get(person).is_some_and(|ids| ids.contains(id))
}

fn save(dir: &Path, a: &BTreeMap<String, BTreeSet<String>>) -> anyhow::Result<()> {
    let f = file(dir);
    if let Some(parent) = f.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::store::write_private(&f, &serde_json::to_vec_pretty(a)?)
}

pub const USAGE: &str =
    "usage: fleetlayer-signin passkeys held|approve --dir <folder> [--person <person ID>] [--passkey <passkey ID>]";

/// `fleetlayer-signin passkeys held --dir <folder>`: the held passkeys not approved yet; `approve --person <id>
/// [--passkey <id>]` approves that person's held passkeys (or one of them). Approve only after checking with the
/// person, out of band, that they added it: the invite that added it is the control plane's word alone.
pub fn command(args: &[&str]) -> anyhow::Result<()> {
    let mut it = args.iter();
    let verb = it.next().copied().unwrap_or_default();
    let (mut dir, mut person, mut passkey) = (None, None, None);
    while let Some(a) = it.next() {
        match *a {
            "--dir" => dir = it.next().map(PathBuf::from),
            "--person" => person = it.next().map(|s| s.to_string()),
            "--passkey" => passkey = it.next().map(|s| s.to_string()),
            other => anyhow::bail!("unknown argument {other:?}\n{USAGE}"),
        }
    }
    let dir = dir.ok_or_else(|| anyhow::anyhow!("{USAGE}"))?;
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
    let dir = crate::expand(&home, &dir);
    anyhow::ensure!(dir.join("keys").exists(), "{} isn't a sign-in folder", dir.display());
    let people: crate::store::People = match std::fs::read(dir.join("people.json")) {
        Ok(b) => serde_json::from_slice(&b)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => crate::store::People::default(),
        Err(e) => anyhow::bail!("people.json: {e}"),
    };
    let mut ok = load(&dir);
    // (person, passkey ID, its name, how it was added, when): the name is the person's (or an attacker's) choice, so
    // how and when it came are shown beside it.
    let held: Vec<(String, String, String, String, String)> = people
        .people
        .iter()
        .filter(|(p, _)| person.as_ref().is_none_or(|w| w == *p))
        .flat_map(|(p, c)| {
            c.passkeys.iter().filter(|k| k.held).map(|k| {
                let at = jiff::Timestamp::from_millisecond(k.added_at)
                    .map(|t| t.strftime("%Y-%m-%d %H:%M UTC").to_string())
                    .unwrap_or_default();
                (
                    p.clone(),
                    crate::passkeys::id_of(&k.passkey),
                    k.name.clone().unwrap_or_default(),
                    k.how.clone().unwrap_or_else(|| "an invite".into()),
                    at,
                )
            })
        })
        .filter(|(p, id, ..)| !ok.get(p).is_some_and(|s| s.contains(id)))
        .collect();
    match verb {
        "held" => {
            if held.is_empty() {
                println!("No passkey waits for approval.");
            }
            for (p, id, name, how, at) in &held {
                println!("{p}  passkey {id}\n  added {at} through {how}, named {name:?} (by whoever added it)");
            }
            Ok(())
        }
        "approve" => {
            let Some(p) = person else { anyhow::bail!("{USAGE}") };
            let pick: Vec<&(String, String, String, String, String)> =
                held.iter().filter(|(_, id, ..)| passkey.as_ref().is_none_or(|w| w == id)).collect();
            if pick.is_empty() {
                // Nothing changed (exit 0): safe to run again.
                println!("{p} has no such passkey waiting for approval: nothing changed.");
                return Ok(());
            }
            // Several waiting: each is approved by name, so one the person didn't add isn't approved with theirs.
            anyhow::ensure!(
                pick.len() == 1,
                "{p} has {} passkeys waiting: approve each with --passkey <ID> (`passkeys held --dir <folder> --person \
                 {p}` lists them), only the ones they say they added",
                pick.len()
            );
            for (_, id, ..) in &pick {
                ok.entry(p.clone()).or_default().insert(id.clone());
            }
            save(&dir, &ok)?;
            println!("Approved passkey {} of {p}: it may confirm keys and approve requests now.", pick[0].1);
            Ok(())
        }
        _ => anyhow::bail!("{USAGE}"),
    }
}
