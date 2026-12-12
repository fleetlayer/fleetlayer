//! The folder a new session works in when nobody named one: `~/fleetlayer/<name>`, made on the node (sc-12518).

use fleetlayer_protocol::rpc::RpcError;

/// A new session's folder inside `~/fleetlayer` (where one started without a folder works, sc-12518) is made when
/// missing, private to the node's user; any other folder must already exist.
pub(crate) fn make(cwd: &str, home: &std::path::Path) -> Result<(), RpcError> {
    use std::os::unix::fs::DirBuilderExt as _;
    let root = fleetlayer_protocol::scratch::ROOT.trim_start_matches("~/");
    let Some(rest) = cwd.strip_prefix("~/").and_then(|r| r.strip_prefix(root)).and_then(|r| r.strip_prefix('/')) else {
        return Ok(());
    };
    let inside = std::path::Path::new(rest);
    let plain = inside.components().all(|c| matches!(c, std::path::Component::Normal(_)));
    if rest.is_empty() || !plain {
        return Ok(());
    }
    let dir = home.join(root).join(inside);
    if dir.exists() {
        return Ok(());
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(|e| RpcError::refused(format!("making {cwd}: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder inside ~/fleetlayer is made for a new session; one elsewhere, or climbing out, is not (sc-12518).
    #[test]
    fn a_new_sessions_folder_inside_fleetlayer_is_made_and_no_other() {
        use std::os::unix::fs::PermissionsExt as _;
        let home = tempfile::tempdir().unwrap();
        make("~/fleetlayer/claude-1", home.path()).unwrap();
        let made = home.path().join("fleetlayer/claude-1");
        assert!(made.is_dir());
        assert_eq!(std::fs::metadata(&made).unwrap().permissions().mode() & 0o777, 0o700);
        // Again: it's there, and used as it is.
        std::fs::write(made.join("notes"), "kept").unwrap();
        make("~/fleetlayer/claude-1", home.path()).unwrap();
        assert!(made.join("notes").exists());
        for other in ["~/elsewhere", "~/fleetlayer/../escape", "~/fleetlayer", "~/fleetlayerx/a", "/tmp/fleetlayer/a"] {
            make(other, home.path()).unwrap();
        }
        assert!(!home.path().join("elsewhere").exists());
        assert!(!home.path().join("escape").exists());
        assert!(!home.path().join("fleetlayerx").exists());
    }
}
