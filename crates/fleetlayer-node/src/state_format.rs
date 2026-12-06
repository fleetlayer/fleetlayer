//! Which format the node's state folder (`~/.local/state/fleetlayer`) is in: its `FORMAT` file holds the version of
//! the `node-state` contract that last wrote it (docs/compatibility.md). A node refuses a folder a newer node wrote,
//! saying so, rather than misreading it after a rollback; and one older than it still reads, which it then marks as its
//! own.

use std::path::Path;

use fleetlayer_protocol::contract;

pub fn check(dir: &Path) -> anyhow::Result<()> {
    let c = contract::get("node-state");
    let path = dir.join("FORMAT");
    let theirs = match std::fs::read_to_string(&path) {
        Ok(text) => Some(text.trim().parse::<u32>().map_err(|_| {
            anyhow::anyhow!(
                "{} should hold a number (the format of the node's state), not {:?}",
                path.display(),
                text.trim()
            )
        })?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => anyhow::bail!("reading {}: {e}", path.display()),
    };
    let this = fleetlayer_protocol::build::VERSION_LINE;
    match theirs {
        Some(v) if v > c.version => anyhow::bail!(
            "the node's state in {} was written by a newer node (its format is {v}; this {this} knows up to {}), so \
             this one won't start on it. Run the newer build again",
            dir.display(),
            c.version
        ),
        Some(v) if v < c.oldest => anyhow::bail!(
            "the node's state in {} is in format {v}, which this {this} no longer reads (it reads {} to {}). Start \
             the release that wrote it, or move the folder aside to start this node afresh",
            dir.display(),
            c.oldest,
            c.version
        ),
        Some(v) if v == c.version => Ok(()),
        _ => {
            std::fs::create_dir_all(dir)?;
            std::fs::write(&path, format!("{}\n", c.version))?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_marks_its_state_and_refuses_one_a_newer_node_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let version = contract::get("node-state").version;
        check(&state).unwrap();
        assert_eq!(std::fs::read_to_string(state.join("FORMAT")).unwrap(), format!("{version}\n"));
        check(&state).unwrap();
        std::fs::write(state.join("FORMAT"), format!("{}\n", version + 1)).unwrap();
        let e = check(&state).unwrap_err().to_string();
        assert!(e.contains("written by a newer node"), "{e}");
        std::fs::write(state.join("FORMAT"), "nonsense").unwrap();
        assert!(check(&state).is_err());
    }
}
