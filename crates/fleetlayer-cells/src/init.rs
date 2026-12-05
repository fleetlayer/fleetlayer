//! `fleetlayer-cells cell-init`: the restore step, run in a cell's pod before Litestream and the control plane
//! start, on the cell's volume. It writes Litestream's settings for this generation into the pod's scratch volume,
//! from a fixed template and the cell's `cell-replica` Secret (never from anything the manager wrote), reads which
//! generation this is and what it restores from (`cell.json` in the generation's ConfigMap: two numbers) and makes
//! the volume match:
//!
//! - **The volume already has this generation** (a marker file says so): nothing to do. A pod restarted within a
//!   generation keeps its database.
//! - **Restore from generation K:** the database on the volume, if any, is moved aside and the replica of K is
//!   restored (`litestream restore`). A missing replica is an error, never an empty database: K was healthy, so its
//!   replica exists, and starting empty would quietly lose the cell's data.
//! - **Keep:** the database on the volume carries on (an upgrade). Only generation 1 may start without one; a later
//!   generation finding none means the volume was lost or swapped, and that's an error too (a failover restores it).
//!
//! Then it writes the marker. A restore interrupted before the marker is written runs again from the start.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CellInit {
    pub cell: String,
    pub generation: u64,
    #[serde(default)]
    pub restore_from: Option<u64>,
}

pub const MARKER: &str = ".cell-generation";

/// What the restore step does, decided before it touches anything.
#[derive(Debug, PartialEq)]
pub enum Action {
    Nothing,
    Restore { from: u64 },
    StartEmpty,
    Keep,
}

pub fn plan(init: &CellInit, marker: Option<u64>, db_exists: bool) -> anyhow::Result<Action> {
    if marker == Some(init.generation) {
        return Ok(Action::Nothing);
    }
    if let Some(m) = marker
        && m > init.generation
    {
        bail!(
            "this volume holds generation {m} of cell {}, newer than the {} this pod was started for: an older pod \
             spec is running, so it stops here rather than write over a newer database",
            init.cell,
            init.generation
        );
    }
    match init.restore_from {
        Some(from) => Ok(Action::Restore { from }),
        None if db_exists => Ok(Action::Keep),
        None if init.generation == 1 && marker.is_none() => Ok(Action::StartEmpty),
        None => bail!(
            "generation {} of cell {} keeps the database on its volume, but the volume has none{}: the volume was \
             lost or replaced. Restore it from the replica with `fleetlayer-cells failover {}`",
            init.generation,
            init.cell,
            marker.map(|m| format!(" (it last held generation {m})")).unwrap_or_default(),
            init.cell
        ),
    }
}

/// Where the database streams to, from the cell's `cell-replica` Secret (written by `fleetlayer-cells create`, which
/// the manager can't change), one file per setting.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplicaSettings {
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    /// The cell's place in the bucket: empty, or ending in `/`.
    pub prefix: String,
    pub sse_c: bool,
    pub skip_verify: bool,
}

impl ReplicaSettings {
    pub fn read(dir: &Path) -> anyhow::Result<ReplicaSettings> {
        let get = |name: &str| -> anyhow::Result<String> {
            let p = dir.join(name);
            Ok(std::fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?.trim().to_string())
        };
        let settings = ReplicaSettings {
            endpoint: get("endpoint")?,
            region: get("region")?,
            bucket: get("bucket")?,
            prefix: get("prefix")?,
            sse_c: match get("encryption")?.as_str() {
                "sse-c" => true,
                "none" => false,
                other => bail!("cell-replica's encryption is {other:?}: sse-c or none"),
            },
            skip_verify: get("skip-verify")? == "true",
        };
        settings.check()?;
        Ok(settings)
    }

    fn check(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.endpoint.starts_with("https://") || self.endpoint.starts_with("http://"),
            "cell-replica's endpoint isn't an http(s) URL"
        );
        anyhow::ensure!(
            (3..=63).contains(&self.bucket.len())
                && self.bucket.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.'),
            "cell-replica's bucket {:?} isn't a bucket name",
            self.bucket
        );
        anyhow::ensure!(prefix_ok(&self.prefix), "cell-replica's prefix {:?} isn't a prefix", self.prefix);
        anyhow::ensure!(
            !self.region.is_empty() && self.region.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
            "cell-replica's region {:?} isn't a region name",
            self.region
        );
        Ok(())
    }
}

/// A cell's prefix in a bucket: empty, or path segments of lowercase letters, digits and `-`, each ending in `/`.
pub fn prefix_ok(p: &str) -> bool {
    p.is_empty()
        || (p.ends_with('/')
            && p[..p.len() - 1].split('/').all(|seg| {
                !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            }))
}

/// The AWS SDK's settings in a cell's pod: credentials only through `fleetlayer-cells s3-credentials`, which reads
/// the mounted Secret each time the SDK asks (before the last set expires), so renewed credentials need no restart.
pub const AWS_CONFIG: &str = "[default]\ncredential_process = fleetlayer-cells s3-credentials\n";

/// Litestream's settings for one generation's replica path, from a fixed template. Nothing in it comes from the
/// manager but the generation number; the bucket's keys come through the AWS SDK's settings (AWS_CONFIG), the
/// encryption key from its file.
pub fn litestream_yaml(r: &ReplicaSettings, generation: u64, replica_dir: &Path) -> String {
    let mut replica = serde_json::json!({
        "type": "s3",
        "bucket": r.bucket,
        "path": format!("{}g{generation}", r.prefix),
        "endpoint": r.endpoint,
        "region": r.region,
    });
    if r.sse_c {
        replica["sse-customer-key-path"] = serde_json::json!(replica_dir.join("sse-key"));
    }
    if r.skip_verify {
        replica["skip-verify"] = serde_json::json!(true);
    }
    let doc = serde_json::json!({
        "logging": { "level": "info", "type": "json", "stderr": true },
        "shutdown-sync-timeout": "30s",
        "dbs": [{ "path": crate::render::DB_PATH, "replica": replica }]
    });
    yaml_serde::to_string(&doc).expect("litestream config serializes")
}

pub struct Paths<'a> {
    pub cell_dir: &'a Path,
    pub replica_dir: &'a Path,
    pub data_dir: &'a Path,
    /// Where Litestream's settings go: the pod's scratch volume, which the sidecar reads.
    pub scratch_dir: &'a Path,
    /// Where control's settings go, in a cell with a signer.
    pub control_config: Option<&'a Path>,
}

/// The signer pod's first step. The node trades a join token (`flj_`) in its token file for its own token and writes
/// that over it, so the file must be on the signer's volume, not the read-only Secret. The join token goes there only
/// while there's no token file yet: after that it holds the node's own token, which a restart must keep.
/// Its node's settings are written every start from the ones built in, so the release, which the admission policy
/// pins, decides what the signer runs: nothing the manager or the provisioner writes does.
pub fn signer_init(secret_dir: &Path, home: &Path, node_config: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(home).with_context(|| format!("making {}", home.display()))?;
    std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700))
        .with_context(|| format!("making {} private", home.display()))?;
    write_replacing(node_config, crate::render::signer_node_config().as_bytes(), 0o600)?;
    let token = home.join("node-token");
    // An error reading it (not "absent") stops here rather than overwriting the node's own token.
    if std::fs::symlink_metadata(&token)
        .map(|_| true)
        .or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(false) } else { Err(e) })
        .with_context(|| format!("checking {}", token.display()))?
    {
        println!("the node has its token already");
        return Ok(());
    }
    let join = std::fs::read_to_string(secret_dir.join(crate::render::SIGNER_JOIN_KEY))
        .context("reading the signer's join token from its Secret")?;
    let join = join.trim();
    anyhow::ensure!(join.starts_with("flj_"), "the signer's Secret holds no join token");
    write_replacing(&token, join.as_bytes(), 0o600)?;
    println!("the join token is in place: the node trades it for its own token at its first link");
    Ok(())
}

/// Write `path` whole, through a new file beside it renamed over it (a link at `path` is replaced, never followed).
fn write_replacing(path: &Path, bytes: &[u8], mode: u32) -> anyhow::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let name = path.file_name().context("a file path")?.to_string_lossy();
    let tmp = path.with_file_name(format!(".{name}.tmp"));
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&tmp)
        .with_context(|| format!("writing {}", tmp.display()))?;
    std::io::Write::write_all(&mut f, bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

pub fn run(paths: &Paths) -> anyhow::Result<()> {
    let cell_json = paths.cell_dir.join("cell.json");
    let init: CellInit =
        serde_json::from_slice(&std::fs::read(&cell_json).with_context(|| format!("reading {}", cell_json.display()))?)
            .with_context(|| format!("{} isn't a cell's restore settings", cell_json.display()))?;
    let replica = ReplicaSettings::read(paths.replica_dir)?;
    // The sidecar's settings, every start: a new pod of the same generation needs them too.
    let litestream_yml = paths.scratch_dir.join("litestream.yml");
    std::fs::write(&litestream_yml, litestream_yaml(&replica, init.generation, paths.replica_dir))
        .with_context(|| format!("writing {}", litestream_yml.display()))?;
    let aws_config = paths.scratch_dir.join("aws-config");
    std::fs::write(&aws_config, AWS_CONFIG).with_context(|| format!("writing {}", aws_config.display()))?;
    if let Some(path) = paths.control_config {
        write_replacing(path, crate::render::control_config().as_bytes(), 0o600)?;
    }

    let db = paths.data_dir.join("control.db");
    let marker_path = paths.data_dir.join(MARKER);
    let marker = match std::fs::read_to_string(&marker_path) {
        Ok(text) => Some(text.trim().parse::<u64>().with_context(|| format!("{} is damaged", marker_path.display()))?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).with_context(|| format!("reading {}", marker_path.display())),
    };
    let action = plan(&init, marker, db.exists())?;
    eprintln!("cell {} generation {}: {action:?}", init.cell, init.generation);
    match action {
        Action::Nothing => return Ok(()),
        Action::Keep | Action::StartEmpty => {}
        Action::Restore { from } => {
            set_aside(&db, marker)?;
            let restore_yml = paths.scratch_dir.join("restore.yml");
            std::fs::write(&restore_yml, litestream_yaml(&replica, from, paths.replica_dir))
                .with_context(|| format!("writing {}", restore_yml.display()))?;
            let out = Command::new("litestream")
                .arg("restore")
                .arg("-config")
                .arg(&restore_yml)
                .arg("-no-expand-env")
                .arg("-o")
                .arg(&db)
                .arg(crate::render::DB_PATH)
                .status()
                .context("running litestream restore")?;
            if !out.success() {
                bail!("litestream restore from generation {from} failed ({out}); its log is above");
            }
            if !db.exists() {
                bail!(
                    "generation {from}'s replica of cell {} has no database to restore: refusing to start empty",
                    init.cell
                );
            }
        }
    }
    write_marker(&marker_path, init.generation)
}

/// Move the volume's database and its WAL aside (kept as `control.db.g<marker>`, for a person to look at) before a
/// restore writes a new one. A name already taken (a restore that ran before and was interrupted) gets a number, so
/// nothing set aside earlier is overwritten.
fn set_aside(db: &Path, marker: Option<u64>) -> anyhow::Result<()> {
    if !db.exists() {
        return Ok(());
    }
    let tag = marker.map(|m| format!("g{m}")).unwrap_or_else(|| "unknown".into());
    let mut name = tag.clone();
    let mut n = 1;
    while PathBuf::from(format!("{}.{name}", db.display())).exists() {
        n += 1;
        name = format!("{tag}-{n}");
    }
    for suffix in ["", "-wal", "-shm"] {
        let from = PathBuf::from(format!("{}{suffix}", db.display()));
        if from.exists() {
            let to = PathBuf::from(format!("{}.{name}{suffix}", db.display()));
            std::fs::rename(&from, &to).with_context(|| format!("moving {} aside", from.display()))?;
        }
    }
    // Litestream's own state for the old database.
    let meta = db.with_file_name(".control.db-litestream");
    if meta.exists() {
        std::fs::remove_dir_all(&meta).with_context(|| format!("removing {}", meta.display()))?;
    }
    Ok(())
}

fn write_marker(path: &Path, generation: u64) -> anyhow::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    let mut f = std::fs::File::create(&tmp)?;
    writeln!(f, "{generation}")?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)?;
    if let Some(dir) = path.parent() {
        std::fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init(generation: u64, restore_from: Option<u64>) -> CellInit {
        CellInit { cell: "acme".into(), generation, restore_from }
    }

    /// The join token goes where the node can replace it, once: a restart keeps the node's own token.
    #[test]
    fn signer_init_places_the_join_token_once() {
        let secret = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        std::fs::write(secret.path().join(crate::render::SIGNER_JOIN_KEY), "flj_abc\n").unwrap();
        let node_yaml = home.path().join("node.yaml");
        std::fs::write(&node_yaml, "plugins: [something else]").unwrap();
        signer_init(secret.path(), home.path(), &node_yaml).unwrap();
        assert_eq!(std::fs::read_to_string(&node_yaml).unwrap(), crate::render::signer_node_config());
        let token = home.path().join("node-token");
        assert_eq!(std::fs::read_to_string(&token).unwrap(), "flj_abc");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&token).unwrap().permissions().mode() & 0o777, 0o600);
        std::fs::write(&token, "fln_own").unwrap();
        signer_init(secret.path(), home.path(), &node_yaml).unwrap();
        assert_eq!(std::fs::read_to_string(&token).unwrap(), "fln_own");
        std::fs::remove_file(&token).unwrap();
        std::fs::write(secret.path().join(crate::render::SIGNER_JOIN_KEY), "not a token").unwrap();
        assert!(signer_init(secret.path(), home.path(), &node_yaml).is_err());
    }

    #[test]
    fn a_restart_within_a_generation_does_nothing() {
        assert_eq!(plan(&init(3, Some(2)), Some(3), true).unwrap(), Action::Nothing);
    }

    #[test]
    fn the_first_generation_starts_empty_and_an_upgrade_keeps_the_volume() {
        assert_eq!(plan(&init(1, None), None, false).unwrap(), Action::StartEmpty);
        assert_eq!(plan(&init(2, None), Some(1), true).unwrap(), Action::Keep);
    }

    #[test]
    fn a_later_generation_with_no_database_is_refused() {
        let e = plan(&init(4, None), Some(3), false).unwrap_err().to_string();
        assert!(e.contains("volume was lost or replaced") && e.contains("failover acme"), "{e}");
        assert!(plan(&init(2, None), None, false).is_err());
    }

    #[test]
    fn a_restore_replaces_whatever_is_there() {
        assert_eq!(plan(&init(5, Some(3)), Some(4), true).unwrap(), Action::Restore { from: 3 });
        assert_eq!(plan(&init(5, Some(3)), None, false).unwrap(), Action::Restore { from: 3 });
    }

    #[test]
    fn an_older_pod_on_a_newer_volume_stops() {
        let e = plan(&init(2, None), Some(3), true).unwrap_err().to_string();
        assert!(e.contains("newer than the 2"), "{e}");
    }

    #[test]
    fn keep_runs_end_to_end_without_litestream() {
        let dir = tempfile::tempdir().unwrap();
        let [cell, replica, data, scratch] = ["cell", "replica", "data", "scratch"].map(|d| {
            let p = dir.path().join(d);
            std::fs::create_dir_all(&p).unwrap();
            p
        });
        for (k, v) in [
            ("endpoint", "https://s3.example"),
            ("region", "auto"),
            ("bucket", "cells"),
            ("prefix", "acme/"),
            ("encryption", "sse-c"),
            ("skip-verify", "false"),
        ] {
            std::fs::write(replica.join(k), v).unwrap();
        }
        let paths = Paths {
            cell_dir: &cell,
            replica_dir: &replica,
            data_dir: &data,
            scratch_dir: &scratch,
            control_config: None,
        };
        std::fs::write(cell.join("cell.json"), serde_json::to_string(&init(1, None)).unwrap()).unwrap();
        run(&paths).unwrap();
        assert_eq!(std::fs::read_to_string(data.join(MARKER)).unwrap().trim(), "1");
        let yml = std::fs::read_to_string(scratch.join("litestream.yml")).unwrap();
        assert!(yml.contains("path: acme/g1") && yml.contains("bucket: cells"), "{yml}");
        assert!(!yml.contains("access-key"), "keys come only through the AWS settings: {yml}");
        assert_eq!(std::fs::read_to_string(scratch.join("aws-config")).unwrap(), AWS_CONFIG);
        assert!(yml.contains(&format!("sse-customer-key-path: {}", replica.join("sse-key").display())), "{yml}");
        // Generation 2 keeps it, and streams to its own path.
        std::fs::write(data.join("control.db"), b"db").unwrap();
        std::fs::write(cell.join("cell.json"), serde_json::to_string(&init(2, None)).unwrap()).unwrap();
        run(&paths).unwrap();
        assert_eq!(std::fs::read_to_string(data.join(MARKER)).unwrap().trim(), "2");
        assert_eq!(std::fs::read(data.join("control.db")).unwrap(), b"db");
        assert!(std::fs::read_to_string(scratch.join("litestream.yml")).unwrap().contains("path: acme/g2"));
    }

    #[test]
    fn replica_settings_are_checked() {
        let ok = ReplicaSettings {
            endpoint: "https://s3.example".into(),
            region: "auto".into(),
            bucket: "cells-acme".into(),
            prefix: String::new(),
            sse_c: true,
            skip_verify: false,
        };
        ok.check().unwrap();
        for bad in [
            ReplicaSettings { endpoint: "ftp://x".into(), ..ok.clone() },
            ReplicaSettings { bucket: "Cells/../x".into(), ..ok.clone() },
            ReplicaSettings { region: "a b".into(), ..ok.clone() },
            ReplicaSettings { prefix: "acme".into(), ..ok.clone() },
            ReplicaSettings { prefix: "../acme/".into(), ..ok.clone() },
            ReplicaSettings { prefix: "/acme/".into(), ..ok.clone() },
            ReplicaSettings { prefix: "a//".into(), ..ok.clone() },
        ] {
            assert!(bad.check().is_err(), "{bad:?}");
        }
        let yml = litestream_yaml(&ReplicaSettings { sse_c: false, skip_verify: true, ..ok }, 4, Path::new("/r"));
        assert!(!yml.contains("sse-customer") && yml.contains("skip-verify: true") && yml.contains("path: g4"));
    }

    #[test]
    fn set_aside_keeps_the_old_database() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("control.db");
        std::fs::write(&db, b"old").unwrap();
        std::fs::write(dir.path().join("control.db-wal"), b"wal").unwrap();
        set_aside(&db, Some(4)).unwrap();
        assert!(!db.exists());
        assert_eq!(std::fs::read(dir.path().join("control.db.g4")).unwrap(), b"old");
        assert_eq!(std::fs::read(dir.path().join("control.db.g4-wal")).unwrap(), b"wal");
        // A second restore on the same volume keeps the first copy.
        std::fs::write(&db, b"newer").unwrap();
        set_aside(&db, Some(4)).unwrap();
        assert_eq!(std::fs::read(dir.path().join("control.db.g4")).unwrap(), b"old");
        assert_eq!(std::fs::read(dir.path().join("control.db.g4-2")).unwrap(), b"newer");
    }
}
