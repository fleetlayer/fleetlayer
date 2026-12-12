//! Starting a long-lived server outside the node's service. A plugin runs in the node's cgroup, and systemd ends a
//! service's whole cgroup when it stops, so a server a plugin starts (tmux's, Codex's app-server daemon) would end
//! with every restart of the node, and every session using it with it (sc-9353, sc-12674). Where the node runs as a
//! systemd user service, such a server starts in a transient user scope of its own instead.

/// The cgroup this process runs in (cgroup v2's one line, `0::<path>`); None off Linux or under cgroup v1.
pub fn own_cgroup() -> Option<String> {
    let s = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    s.lines().any(|l| l.starts_with("0::")).then(|| cgroup_path(&s))
}

/// The path in a `/proc/<pid>/cgroup` file's cgroup v2 line.
pub fn cgroup_path(s: &str) -> String {
    s.lines().find_map(|l| l.strip_prefix("0::")).unwrap_or_default().trim().to_string()
}

/// The user service a cgroup path is in (`fleetlayer-node.service` in
/// `/user.slice/user-1000.slice/user@1000.service/app.slice/fleetlayer-node.service`): a unit that systemd ends whole,
/// children and all, when it stops. None for a login session's scope, a scope of its own, or a system service (where
/// starting a scope needs root).
pub fn user_service(cgroup: &str) -> Option<&str> {
    let mut parts = cgroup.split('/').filter(|p| !p.is_empty());
    parts.by_ref().find(|p| p.starts_with("user@") && p.ends_with(".service"))?;
    let last = parts.next_back()?;
    last.ends_with(".service").then_some(last)
}

/// Whether a server started from this process would end with the node's service: it runs in a user service.
pub fn in_user_service() -> bool {
    own_cgroup().is_some_and(|c| user_service(&c).is_some())
}

/// `command` run by systemd-run in a transient user scope named `unit`: the scope holds what it starts, outside the
/// node's service, and goes when that exits (`--collect`, even after a failure).
pub fn scope_command(unit: &str, command: &[String]) -> Vec<String> {
    let mut c: Vec<String> =
        ["systemd-run", "--user", "--scope", "--quiet", "--collect", "--unit", unit, "--"].map(String::from).into();
    c.extend(command.iter().cloned());
    c
}

/// A scope's name: `fleetlayer-<what>-<pid>`, only letters, digits, `-` and `_`, with this process's ID so a scope
/// left from an earlier server never blocks a new one.
pub fn scope_unit(what: &str) -> String {
    let clean: String =
        what.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    format!("fleetlayer-{clean}-{}", std::process::id())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_user_service_is_found_in_its_cgroup() {
        let node = "/user.slice/user-1000.slice/user@1000.service/app.slice/fleetlayer-node.service";
        assert_eq!(user_service(node), Some("fleetlayer-node.service"));
        assert_eq!(user_service("/user.slice/user-1000.slice/session-3.scope"), None, "a login shell");
        assert_eq!(
            user_service("/user.slice/user-1000.slice/user@1000.service/app.slice/fleetlayer-tmux.service"),
            Some("fleetlayer-tmux.service")
        );
        assert_eq!(user_service("/system.slice/fleetlayer-node.service"), None, "a system service: no user scope");
        assert_eq!(user_service("/user.slice/user-1000.slice/user@1000.service/init.scope"), None);
        assert_eq!(cgroup_path("0::/user.slice/x.service\n"), "/user.slice/x.service");
    }

    #[test]
    fn a_scope_command_wraps_the_command() {
        let unit = scope_unit("codex app/server");
        assert_eq!(unit, format!("fleetlayer-codex_app_server-{}", std::process::id()));
        let argv = scope_command(&unit, &["/usr/bin/codex".into(), "app-server".into()]);
        assert_eq!(
            argv[..8],
            ["systemd-run", "--user", "--scope", "--quiet", "--collect", "--unit", unit.as_str(), "--"]
        );
        assert_eq!(argv[8..], ["/usr/bin/codex", "app-server"]);
    }
}
