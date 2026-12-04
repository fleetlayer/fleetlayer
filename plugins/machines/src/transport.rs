//! Running commands on a box. In production that's SSH as the box's admin user (`fl-admin`, the provisioner's own
//! key, passwordless sudo, never the agents' user), with the host key pinned in a known-hosts file of the machine's
//! own (no trust on first use) and every forwarding off. In tests it's a local shell in the box's folder.
//!
//! Every script runs under bash with these set: `FL_USER` (the box's agent user), `FL_HOME` (that user's home),
//! `FL_AS` (the prefix that runs a command as that user: `sudo -u agent -H` on a box, empty locally) and `FL_ROOT`
//! (the prefix that runs one as root: `sudo`, empty locally).

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use tokio::io::AsyncWriteExt;

/// Where a box is, and how to check it's the one we made.
#[derive(Debug, Clone)]
pub struct BoxAddr {
    /// Its address (SSH), or its folder (local).
    pub host: String,
    /// A known-hosts file holding only this box's host key.
    pub known_hosts: PathBuf,
    /// The agent user on the box.
    pub user: String,
}

#[derive(Debug, Clone)]
pub struct Output {
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    pub fn ok(&self) -> bool {
        self.status == 0
    }

    /// The command's failure in words: its last lines of standard error.
    pub fn why(&self) -> String {
        let tail: Vec<&str> = self.stderr.lines().rev().take(5).collect();
        let text = tail.into_iter().rev().collect::<Vec<_>>().join("\n");
        format!("exit {}: {}", self.status, if text.is_empty() { "no output".into() } else { text })
    }
}

#[async_trait]
pub trait Transport: Send + Sync {
    /// Run `script` on the box with `input` on its standard input. An error is a connection that failed, not a script
    /// that did (that's a non-zero status).
    async fn run(&self, to: &BoxAddr, script: &str, input: &[u8], timeout: Duration) -> Result<Output, String>;
}

/// SSH with the fleet's key, as `fl-admin`.
pub struct Ssh {
    pub key: PathBuf,
    pub admin: String,
}

pub const ADMIN: &str = "fl-admin";

impl Ssh {
    fn args(&self, to: &BoxAddr) -> Vec<String> {
        let mut a = self.options(to);
        a.extend(["-o".to_string(), "ClearAllForwardings=yes".to_string()]);
        a.push(format!("{}@{}", self.admin, to.host));
        a
    }

    /// `reach: tunnel`'s connection: no command, one remote forward from the box's loopback to the listener on this
    /// machine's, and it exits if the forward can't be made (so it's made again).
    pub fn tunnel_args(&self, to: &BoxAddr, box_port: u16, local: u16) -> Vec<String> {
        let mut a = self.options(to);
        a.extend(["-o", "ExitOnForwardFailure=yes", "-N", "-R"].map(String::from));
        a.push(format!("127.0.0.1:{box_port}:127.0.0.1:{local}"));
        a.push(format!("{}@{}", self.admin, to.host));
        a
    }

    fn options(&self, to: &BoxAddr) -> Vec<String> {
        let o = |s: &str| ["-o".to_string(), s.to_string()];
        // Only these options: the user's ssh config (a ProxyCommand, a shared ControlMaster) never applies.
        let mut a = vec!["-F".to_string(), "/dev/null".to_string(), "-i".to_string(), self.key.display().to_string()];
        for opt in [
            format!("UserKnownHostsFile={}", to.known_hosts.display()),
            "GlobalKnownHostsFile=/dev/null".into(),
            "StrictHostKeyChecking=yes".into(),
            "BatchMode=yes".into(),
            "IdentitiesOnly=yes".into(),
            "IdentityAgent=none".into(),
            "ForwardAgent=no".into(),
            "ForwardX11=no".into(),
            "ControlMaster=no".into(),
            "ControlPath=none".into(),
            "ConnectTimeout=10".into(),
            "ServerAliveInterval=15".into(),
            "ServerAliveCountMax=4".into(),
            "LogLevel=ERROR".into(),
        ] {
            a.extend(o(&opt));
        }
        a
    }
}

/// The script with the box's settings in front, base64'd so the remote shell sees only a safe alphabet.
fn remote_command(to: &BoxAddr, script: &str, local: Option<&str>) -> String {
    let (fl_as, fl_root, home) = match local {
        Some(home) => (String::new(), String::new(), home.to_string()),
        None => (format!("sudo -u {} -H", to.user), "sudo".to_string(), format!("/home/{}", to.user)),
    };
    let full = format!(
        "set -eu\nexport FL_USER='{}' FL_HOME='{}' FL_AS='{}' FL_ROOT='{}'\n{script}\n",
        to.user, home, fl_as, fl_root
    );
    base64::engine::general_purpose::STANDARD.encode(full)
}

async fn run_process(mut cmd: tokio::process::Command, input: &[u8], timeout: Duration) -> Result<Output, String> {
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|e| format!("couldn't start it: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let input = input.to_vec();
        tokio::spawn(async move {
            let _ = stdin.write_all(&input).await;
            let _ = stdin.shutdown().await;
        });
    }
    let out = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| format!("no answer within {}s", timeout.as_secs()))?
        .map_err(|e| e.to_string())?;
    Ok(Output {
        status: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

#[async_trait]
impl Transport for Ssh {
    async fn run(&self, to: &BoxAddr, script: &str, input: &[u8], timeout: Duration) -> Result<Output, String> {
        let mut cmd = tokio::process::Command::new("ssh");
        cmd.args(self.args(to));
        cmd.arg(format!("bash -c \"$(echo {} | base64 -d)\"", remote_command(to, script, None)));
        let out = run_process(cmd, input, timeout).await?;
        // ssh's own failures (it couldn't connect, the host key didn't match) exit 255.
        if out.status == 255 {
            return Err(format!("ssh to {} failed: {}", to.host, out.why()));
        }
        Ok(out)
    }
}

/// A box that's a folder on this machine (the `local` provider): scripts run here, with the folder's `home` as the
/// agent user's home.
pub struct Local;

#[async_trait]
impl Transport for Local {
    async fn run(&self, to: &BoxAddr, script: &str, input: &[u8], timeout: Duration) -> Result<Output, String> {
        let home = PathBuf::from(&to.host).join("home");
        std::fs::create_dir_all(&home).map_err(|e| e.to_string())?;
        let b64 = remote_command(to, script, Some(&home.display().to_string()));
        let script = String::from_utf8(base64::engine::general_purpose::STANDARD.decode(b64).unwrap_or_default())
            .unwrap_or_default();
        let mut cmd = tokio::process::Command::new("bash");
        cmd.arg("-c").arg(script).current_dir(&to.host).env("HOME", &home);
        run_process(cmd, input, timeout).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_pins_the_host_key_and_forwards_nothing() {
        let ssh = Ssh { key: "/k".into(), admin: ADMIN.into() };
        let to = BoxAddr { host: "192.0.2.5".into(), known_hosts: "/kh/m-1".into(), user: "agent".into() };
        let a = ssh.args(&to).join(" ");
        for want in [
            "UserKnownHostsFile=/kh/m-1",
            "StrictHostKeyChecking=yes",
            "BatchMode=yes",
            "ForwardAgent=no",
            "ClearAllForwardings=yes",
            "IdentityAgent=none",
            "fl-admin@192.0.2.5",
        ] {
            assert!(a.contains(want), "{want}: {a}");
        }
        let cmd = remote_command(&to, "echo $FL_AS", None);
        assert!(cmd.chars().all(|c| c.is_ascii_alphanumeric() || "+/=".contains(c)));
    }

    #[tokio::test]
    async fn a_local_box_runs_in_its_folder_with_its_own_home() {
        let dir = tempfile::tempdir().unwrap();
        let to =
            BoxAddr { host: dir.path().display().to_string(), known_hosts: "/dev/null".into(), user: "agent".into() };
        let out = Local
            .run(&to, "cat > \"$FL_HOME/got\"; echo \"[$FL_AS]\" \"$HOME\"", b"hello", Duration::from_secs(10))
            .await
            .unwrap();
        assert!(out.ok(), "{}", out.why());
        assert!(out.stdout.starts_with("[] "), "{}", out.stdout);
        assert_eq!(std::fs::read_to_string(dir.path().join("home/got")).unwrap(), "hello");
        let bad = Local.run(&to, "echo nope >&2; exit 3", b"", Duration::from_secs(10)).await.unwrap();
        assert_eq!((bad.status, bad.why()), (3, "exit 3: nope".to_string()));
    }
}
