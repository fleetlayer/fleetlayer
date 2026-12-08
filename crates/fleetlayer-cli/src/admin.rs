//! `fleetlayer admin …`: the control plane's own commands (people, teams, machines, access rules, webhooks), run by
//! the `fleetlayer-control` binary beside this one. Everything after `admin` passes through unchanged, so
//! `fleetlayer admin acl show` is `fleetlayer-control acl show`, and its help names itself `fleetlayer admin`.

use std::os::unix::process::CommandExt;

/// Run `fleetlayer-control` with `args` in place of this process. Returns only if it couldn't start.
pub fn run(args: &[String]) -> anyhow::Result<()> {
    let bin = crate::up::find_bin("fleetlayer-control")?;
    let err = std::process::Command::new(&bin).arg0("fleetlayer admin").args(args).exec();
    anyhow::bail!("couldn't run {}: {err}", bin.display())
}
