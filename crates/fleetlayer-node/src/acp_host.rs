//! Fleetlayer's agent host (`fleetlayer-acp serve`) as a user service, kept in step with the node's config: set up
//! and started when a plugin runs `fleetlayer-acp`, stopped and removed when none does. Done each time the node starts
//! and by `fleetlayer-node install`, so a config that changes (a deployer's template) needs nothing more. A running
//! host is never restarted from here: it moves to a new binary by itself, once no turn runs.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::config::NodeConfig;

const PLIST: &str = include_str!("../../../deploy/dev.fleetlayer.acp.plist");
const UNIT: &str = include_str!("../../../deploy/fleetlayer-acp.service");
const LABEL: &str = "dev.fleetlayer.acp";

fn label() -> String {
    fleetlayer_protocol::local::launchd_label("acp", fleetlayer_protocol::local::instance().as_deref())
}

fn unit_name() -> String {
    fleetlayer_protocol::local::systemd_unit("acp", fleetlayer_protocol::local::instance().as_deref())
}

fn service_file(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/LaunchAgents").join(format!("{}.plist", label()))
    } else {
        home.join(".config/systemd/user").join(unit_name())
    }
}

/// The `fleetlayer-acp` an enabled plugin runs, as a path: its `command` when it's a path, else the one on PATH.
fn configured(cfg: &NodeConfig) -> Option<PathBuf> {
    let p = cfg
        .plugins
        .iter()
        .find(|p| p.enabled && Path::new(&p.command).file_name().is_some_and(|n| n == "fleetlayer-acp"))?;
    let command = Path::new(&p.command);
    if command.is_absolute() {
        return Some(command.to_path_buf());
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).map(|d| d.join(&p.command)).find(|c| c.is_file())
}

fn run(cmd: &mut Command) -> Result<(), String> {
    let out = cmd.output().map_err(|e| format!("{cmd:?}: {e}"))?;
    if !out.status.success() {
        return Err(format!("{cmd:?}: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(())
}

pub fn render(template: &str, bin: &Path, path: &str, log: &Path) -> String {
    let mut out = template
        .replace("{{BIN}}", &bin.display().to_string())
        .replace("{{PATH}}", path)
        .replace("{{LOG}}", &log.display().to_string());
    if fleetlayer_protocol::local::instance().is_some() {
        out = out.replace(LABEL, &label());
    }
    out
}

/// Set the host's service up, or take it away, to match `cfg`. Errors are for the log: the node runs either way, and
/// the plugin reports a host it can't reach.
///
/// `FLEETLAYER_ACP_HOST=manual` leaves services alone: a test, or a person, runs `fleetlayer-acp serve` themselves.
pub fn reconcile(home: &Path, cfg: &NodeConfig) -> Result<(), String> {
    // Only for a node that runs as a service itself (`install`): a node run by hand or by a test sets up no services.
    if std::env::var("FLEETLAYER_ACP_HOST").is_ok_and(|v| v == "manual") || !crate::service::installed(home) {
        return Ok(());
    }
    let file = service_file(home);
    let Some(bin) = configured(cfg) else {
        if file.exists() {
            remove(&file)?;
            tracing::info!("removed the agent host's service: no plugin runs fleetlayer-acp");
        }
        return Ok(());
    };
    let path = fleetlayer_protocol::local::service_path(
        &std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".into()),
        home,
    );
    let log = home.join("Library/Logs/fleetlayer-acp.log");
    let text = render(if cfg!(target_os = "macos") { PLIST } else { UNIT }, &bin, &path, &log);
    let changed = std::fs::read_to_string(&file).ok().as_deref() != Some(text.as_str());
    if changed {
        std::fs::create_dir_all(file.parent().expect("a service file has a folder")).map_err(|e| e.to_string())?;
        std::fs::write(&file, &text).map_err(|e| e.to_string())?;
        tracing::info!(file = %file.display(), "wrote the agent host's service");
    }
    if cfg!(target_os = "macos") {
        let domain = format!("gui/{}", nix::unistd::getuid());
        let service = format!("{domain}/{}", label());
        let loaded = Command::new("launchctl").args(["print", &service]).output().is_ok_and(|o| o.status.success());
        if !loaded {
            run(Command::new("launchctl").args(["bootstrap", &domain]).arg(&file))?;
        }
    } else {
        if fleetlayer_protocol::local::instance().is_some() {
            run(Command::new("systemctl").args(["--user", "link", "--force"]).arg(&file))?;
        }
        if changed {
            run(Command::new("systemctl").args(["--user", "daemon-reload"]))?;
        }
        // Started when it isn't running; a running host is left alone.
        run(Command::new("systemctl").args(["--user", "enable", "--now", &unit_name()]))?;
    }
    Ok(())
}

fn remove(file: &Path) -> Result<(), String> {
    if cfg!(target_os = "macos") {
        let _ =
            Command::new("launchctl").args(["bootout", &format!("gui/{}/{}", nix::unistd::getuid(), label())]).output();
    } else {
        let _ = Command::new("systemctl").args(["--user", "disable", "--now", &unit_name()]).output();
    }
    std::fs::remove_file(file).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_fill_every_placeholder() {
        for t in [PLIST, UNIT] {
            let out = render(t, Path::new("/opt/fl/fleetlayer-acp"), "/usr/bin:/bin", Path::new("/tmp/a.log"));
            assert!(!out.contains("{{"), "{out}");
            assert!(out.contains("/opt/fl/fleetlayer-acp") && out.contains("serve") && out.contains("/usr/bin:/bin"));
        }
    }

    #[test]
    fn only_an_enabled_acp_plugin_sets_the_host_up() {
        let yaml = |enabled: bool| {
            format!("name: n\nplugins:\n  - name: acp\n    command: /opt/fl/fleetlayer-acp\n    enabled: {enabled}\n")
        };
        let cfg: NodeConfig = yaml_serde::from_str(&yaml(true)).unwrap();
        assert_eq!(configured(&cfg), Some(PathBuf::from("/opt/fl/fleetlayer-acp")));
        let cfg: NodeConfig = yaml_serde::from_str(&yaml(false)).unwrap();
        assert_eq!(configured(&cfg), None);
    }
}
