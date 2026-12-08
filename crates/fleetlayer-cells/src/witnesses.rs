//! The key log's witnesses (`docs/cells.md`, "The key log's witnesses"): the provisioner's `key_log_witnesses`,
//! written into every cell's `plane-settings` as `witnesses.json`, which the cell's control.yaml names as
//! `key_log_witnesses_file`. Written when a cell is made, before its pod starts, and kept in step at each renewal
//! pass. The plane reads it only when it starts, so a changed list reaches a running cell at its next restart.
//!
//! The plane's list is never what a client trusts: once nodes check the key log (sc-11064), each checks checkpoints
//! against the witnesses in its own settings, so a wrong list here can only weaken what a cell's key log proves.

use k8s_openapi::api::core::v1::Secret;
use kube::api::{Api, ListParams};
use kube::{Client, ResourceExt};
use serde::{Deserialize, Serialize};

use crate::config::namespace;
use crate::crd::Cell;
use crate::render::WITNESSES_KEY;
use crate::support::{plane_setting, put_plane_setting};

/// One witness, as control.yaml's `key_log_witnesses` takes it: its submission prefix and its cosignature key (C2SP
/// vkey).
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Witness {
    pub url: String,
    pub key: String,
}

/// Refuse a list control would refuse: an address that isn't http(s), a key that isn't a cosignature key, a witness
/// listed twice.
pub fn check(list: &[Witness]) -> anyhow::Result<()> {
    let mut seen: Vec<fleetlayer_tlog::Cosigner> = vec![];
    for w in list {
        anyhow::ensure!(
            w.url.starts_with("https://") || w.url.starts_with("http://"),
            "provisioner.key_log_witnesses: {} isn't an http(s) address",
            w.url
        );
        let key = fleetlayer_tlog::Cosigner::parse(&w.key)
            .map_err(|e| anyhow::anyhow!("provisioner.key_log_witnesses: the key of {}: {e}", w.url))?;
        anyhow::ensure!(
            !seen.iter().any(|o| o.key == key.key || (o.name == key.name && o.id == key.id)),
            "provisioner.key_log_witnesses lists {} twice",
            key.name
        );
        seen.push(key);
    }
    Ok(())
}

/// The plane's witnesses file for this list.
pub fn file(list: &[Witness]) -> String {
    let trimmed: Vec<Witness> =
        list.iter().map(|w| Witness { url: w.url.trim().into(), key: w.key.trim().into() }).collect();
    serde_json::to_string(&trimmed).expect("JSON")
}

/// Writes the cell's witnesses file if it differs from this list. With no witnesses and no file, nothing is written.
/// Answers whether the cell has the file now.
pub async fn sync(client: &Client, cell: &str, list: &[Witness]) -> anyhow::Result<bool> {
    let secrets: Api<Secret> = Api::namespaced(client.clone(), &namespace(cell));
    if list.is_empty() && plane_setting(&secrets, WITNESSES_KEY).await?.is_none() {
        return Ok(false);
    }
    put_plane_setting(&secrets, WITNESSES_KEY, &file(list)).await?;
    Ok(true)
}

/// Keeps every cell's witnesses file in step with the provisioner's list: at each renewal pass. Answers how many cells
/// have the file.
pub async fn sync_all(client: &Client, list: &[Witness]) -> anyhow::Result<usize> {
    let cells: Api<Cell> = Api::all(client.clone());
    let mut n = 0;
    let mut failed = vec![];
    for cell in cells.list(&ListParams::default()).await? {
        let name = cell.name_any();
        if crate::deletion::purging(&cell) {
            continue;
        }
        match sync(client, &name, list).await {
            Ok(true) => n += 1,
            Ok(false) => {}
            Err(e) => failed.push(format!("{name}: {e:#}")),
        }
    }
    anyhow::ensure!(failed.is_empty(), "writing the key log's witnesses failed for {}", failed.join("; "));
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn witness(name: &str, seed: u8) -> Witness {
        let signer = fleetlayer_tlog::CosignerKey::from_seed(name, &[seed; 32]).unwrap();
        Witness { url: format!("https://{name}/"), key: signer.cosigner().to_string() }
    }

    #[test]
    fn a_list_is_checked_as_control_checks_it() {
        let a = witness("w1.example", 1);
        let b = witness("w2.example", 2);
        check(&[]).unwrap();
        check(&[a.clone(), b.clone()]).unwrap();
        let e = check(&[a.clone(), a.clone()]).unwrap_err().to_string();
        assert!(e.contains("twice"), "{e}");
        let e = check(&[Witness { url: "ftp://w1.example/".into(), ..a.clone() }]).unwrap_err().to_string();
        assert!(e.contains("http(s)"), "{e}");
        let e = check(&[Witness { key: "w1.example+00000000+AAAA".into(), ..a }]).unwrap_err().to_string();
        assert!(e.contains("the key of"), "{e}");
    }

    #[test]
    fn the_file_is_the_list_control_reads() {
        let a = witness("w1.example", 1);
        let padded = Witness { url: format!(" {} ", a.url), key: format!("{}\n", a.key) };
        let back: Vec<Witness> = serde_json::from_str(&file(&[padded])).unwrap();
        assert_eq!(back, [a]);
        assert_eq!(file(&[]), "[]");
    }
}
