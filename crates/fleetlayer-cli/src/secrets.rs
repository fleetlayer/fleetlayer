//! `fleetlayer secrets`: use the secrets delivered to this node's role, and keep them out of what leaves it.
//!
//! - `run -- <command>`: run a command with `op://…` (or any delivered reference) in its environment and env files
//!   replaced by the values, its output scrubbed. The replacement for `op run`, from what the role was granted.
//! - `scrub <path>…`: redact delivered secrets (and, with `--gitleaks`, whatever gitleaks finds) from files: the copy
//!   of a transcript before it's synced or backed up, never a live one.
//! - `link op://…`: the link that opens a 1Password item in the person's app, made first if it's missing, for asking
//!   them to paste a secret into it (`op_link`).
//! - `list`: what's delivered to this node, by reference. `grants`: who may read what, fleet-wide.
//! - `forget`: remove everything delivered to this node.
//! - `put <name> --node <node>`: hand a secret to another node's role without it entering any chat: sealed here, to
//!   that node's keys, and relayed by the control plane, which can't read it (sc-10117). `remove` takes it away.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use clap::Subcommand;
use fleetlayer_secrets::{Scrubber, Secret, registry};

#[derive(Subcommand)]
pub enum SecretsCommand {
    /// Run a command with the role's secrets: each environment variable, and each line of --env-file, whose value is
    /// a delivered reference (`op://vault/item/field`) gets the value instead. Its output is scrubbed of every
    /// delivered secret unless --no-masking.
    Run {
        /// A file of `NAME=value` lines (`#` comments), where a value can be a reference. More than one is fine.
        #[arg(long = "env-file")]
        env_files: Vec<PathBuf>,
        /// Pass the command's output through untouched (and keep its terminal), instead of redacting secrets from it
        /// line by line.
        #[arg(long)]
        no_masking: bool,
        /// Why this run needs its secrets, in one line. Required when a reference is 'ask each time': the person sees
        /// it with the command and the references, and approves the whole run once. Default: $FLEETLAYER_WHY.
        #[arg(long, env = "FLEETLAYER_WHY")]
        why: Option<String>,
        /// How long to wait for approval (`10m`, `1h`).
        #[arg(long, default_value = "10m")]
        wait: String,
        /// The command and its arguments, after `--`.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        command: Vec<String>,
    },
    /// Redact every delivered secret in files, in place. Each becomes `[REDACTED <reference>]`. For the copy of a
    /// transcript that's about to be synced or backed up: live transcripts (`~/.claude/projects`, `~/.codex/sessions`)
    /// are refused.
    Scrub {
        /// Files or folders (every file below a folder).
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Also redact what gitleaks finds (secrets nobody delivered), as `[REDACTED gitleaks:<rule>]`. Needs gitleaks
        /// on PATH.
        #[arg(long)]
        gitleaks: bool,
        /// Say what would be redacted and change nothing. Exits 1 if anything would be.
        #[arg(long)]
        check: bool,
    },
    /// What's delivered to this node, by reference (never values), and which source brought it.
    List,
    /// Print the link that opens a 1Password item in their app (Mac, iPhone, or 1Password.com), for asking them to
    /// paste a secret into it. Makes the item first when it isn't there (a Secure Note, the field holding a placeholder
    /// they replace), or adds the field to an item that lacks it. Runs this machine's `op`, signed in as a service
    /// account (OP_SERVICE_ACCOUNT_TOKEN) or as the person; prints no value.
    Link {
        /// The field to paste into: `op://<vault>/<item>/[<section>/]<field>`.
        reference: String,
        /// The 1Password account, if `op` has several (its shorthand, sign-in address or ID).
        #[arg(long)]
        account: Option<String>,
        /// Make nothing: fail when the item or its field isn't there.
        #[arg(long)]
        no_create: bool,
        /// The `op` to run.
        #[arg(long, default_value = "op", hide = true)]
        op: String,
    },
    /// Put a secret on a node for its role, outside any chat: the value is read from the terminal (hidden) or from
    /// stdin, sealed on this machine to that node's keys, and relayed by the control plane, which can't read it and
    /// keeps nothing. On the node it's `secret://<name>` for `fleetlayer secrets run`, redacted like any delivered
    /// secret. Putting the same name again replaces it. The node must be online.
    Put {
        /// The secret's name (letters, digits, -, _ and .): `secret://<name>` on the node.
        name: String,
        /// The node to put it on.
        #[arg(long)]
        node: String,
        /// The variable `secrets run` sets to it there (`OPENAI_API_KEY`).
        #[arg(long)]
        env: Option<String>,
        /// A file to write it to there, under its user's home (relative paths start at the home), mode 0600.
        #[arg(long)]
        file: Option<String>,
        /// A session there to tell that it has arrived (its name, never the value).
        #[arg(long)]
        session: Option<String>,
    },
    /// Remove a secret put on a node (and the file written for it): from the node that put it, with --node; or on the
    /// node that holds it, without, whoever put it.
    Remove {
        name: String,
        /// The node it was put on (leave out to remove it from this node).
        #[arg(long)]
        node: Option<String>,
    },
    /// The secrets a checkout's secretspec.toml declares (its `fleetlayer://` providers), and whether this node's role
    /// can get each: delivered, asks each time, or not granted (with who is granted it). Exits 1 when any isn't
    /// granted.
    Check {
        /// The manifest (default: secretspec.toml here or in a folder above).
        #[arg(long)]
        file: Option<PathBuf>,
        /// The profile (default: $SECRETSPEC_PROFILE, else `default`).
        #[arg(long, env = "SECRETSPEC_PROFILE")]
        profile: Option<String>,
    },
    /// Be secretspec's `fleetlayer://` provider for this user: a claim in secretspec's providers.d naming this
    /// `fleetlayer` binary.
    SecretspecInstall,
    /// Print the `bao` commands that let a node read from OpenBao. It reads with its workload tokens: the JWT auth
    /// method trusting the sign-in service, and the node's policy and role. Run them as an OpenBao admin.
    OpenbaoConfig {
        /// The node (its role is named after it).
        #[arg(long)]
        node: String,
        /// The tenant's ID (`fleetlayer identity status` shows it once the node's key is confirmed): roles bind it,
        /// never the tenant's name, which can change.
        #[arg(long)]
        tenant_id: String,
        /// The sign-in service's address.
        #[arg(long)]
        issuer: String,
        /// What the node may read: paths under the KV v2 mount (repeat; default `<node>/*`). `*` alone means everything
        /// on that mount (ask-each-time items are on their own mount).
        #[arg(long = "read")]
        read: Vec<String>,
        /// The KV v2 mount (default `secret`).
        #[arg(long, default_value = "secret")]
        kv: String,
        /// The KV v2 mount of ask-each-time items (default `secret-ask`): no plain policy names it.
        #[arg(long, default_value = "secret-ask", hide_default_value = true)]
        ask_kv: String,
        /// The JWT auth mount (default `fleetlayer`).
        #[arg(long, default_value = "fleetlayer")]
        mount: String,
        /// Restrict logins to these addresses (repeat; OpenBao's token_bound_cidrs), such as the node's.
        #[arg(long = "cidr")]
        cidrs: Vec<String>,
        /// An item read only with approval each run. Give its path on the ask mount (`agents/hetzner`; repeat): its own
        /// policy and role, which only a token naming it can use.
        #[arg(long = "ask")]
        asks: Vec<String>,
    },
    /// Who may read what: every secrets source's grants (role, nodes, references, read or read-write), from the
    /// readings of every node this one may read.
    Grants,
    /// Remove everything delivered to this node: the files the plugins wrote and the registry. The next delivery puts
    /// them back.
    Forget,
    /// Forget which source a bundle is taken from (its node, or the key its source signs with), so the next sender is
    /// trusted from scratch: for a source that really moved or got a new key. Without a bundle, lists the pins.
    Unpin {
        /// The bundle (`ai-auth/tokens`, `cookies/x`, `1password/<node>`).
        bundle: Option<String>,
    },
    /// A bundle signing key on this machine (the AI auth hub's is `<tokens file>.signing-key`): prints its ID, which
    /// each target names in its plugin's `key:`. `--rotate` replaces it with a new key the old one vouches for, which
    /// targets follow by themselves for 30 days; `--revoke` replaces a key that may be stolen, with nothing from it, so
    /// each target's `key:` must name the new one.
    Keys {
        /// The key's file.
        path: PathBuf,
        /// Make a new key the old one hands over to.
        #[arg(long, conflicts_with = "revoke")]
        rotate: bool,
        /// Make a new key, and vouch for it with nothing (the old one may be stolen).
        #[arg(long)]
        revoke: bool,
    },
}

/// The value to put: from the terminal without echo when stdin is one, else all of stdin (one trailing newline
/// dropped), so `op read … | fleetlayer secrets put …` works and nothing goes through the command line.
fn put_value(name: &str, node: &str) -> anyhow::Result<zeroize::Zeroizing<String>> {
    use std::io::{IsTerminal, Read};
    if std::io::stdin().is_terminal() {
        return Ok(zeroize::Zeroizing::new(crate::plane_root::ask(
            &format!("The value of {name} for {node}: "),
            true,
        )?));
    }
    let mut v = zeroize::Zeroizing::new(String::new());
    std::io::stdin().read_to_string(&mut v)?;
    let trimmed = v.strip_suffix('\n').map(|t| t.strip_suffix('\r').unwrap_or(t)).map(str::to_string);
    if let Some(t) = trimmed {
        *v = t;
    }
    Ok(v)
}

async fn put(
    socket: &Path,
    name: String,
    node: String,
    env: Option<String>,
    file: Option<String>,
    session: Option<String>,
) -> anyhow::Result<i32> {
    let value = put_value(&name, &node)?;
    if value.is_empty() {
        eprintln!("fleetlayer: an empty value: nothing put");
        return Ok(1);
    }
    if value.chars().count() < fleetlayer_secrets::scrub::MIN_LEN {
        eprintln!(
            "fleetlayer: {name} is shorter than {} characters, too short to be redacted from what leaves the node",
            fleetlayer_secrets::scrub::MIN_LEN
        );
    }
    let (peer, _task) = node_peer(socket, "putting a secret").await?;
    let req = serde_json::json!({"target": node, "name": name, "value": &*value, "env": env, "file": file,
        "session": session});
    let r: Result<serde_json::Value, _> = peer.request("node/secrets_put", &req).await;
    drop(req);
    match r {
        Ok(v) => {
            let told = if v["told"].as_bool() == Some(true) { " The session was told it's there." } else { "" };
            println!("Put {name} on {node}: it's secret://{name} there.{told}");
            Ok(0)
        }
        Err(e) => {
            eprintln!("fleetlayer: {}", e.message);
            Ok(1)
        }
    }
}

/// Every plugin's pinned sources on this machine: `~/.local/state/fleetlayer/<plugin>/sources.json`.
fn pin_files(home: &std::path::Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(home.join(".local/state/fleetlayer"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path().join("sources.json"))
        .filter(|p| p.is_file())
        .collect();
    out.sort();
    out
}

fn unpin(home: &std::path::Path, bundle: Option<&str>) -> anyhow::Result<i32> {
    let files = pin_files(home);
    let Some(bundle) = bundle else {
        for f in &files {
            for (b, source) in fleetlayer_secrets::pin::list(f) {
                println!("{b}  {source}  ({})", f.display());
            }
        }
        return Ok(0);
    };
    let mut done = false;
    for f in &files {
        if let Some(was) = fleetlayer_secrets::pin::unpin(f, bundle).map_err(anyhow::Error::msg)? {
            println!("{bundle} was taken only from {was}; the next sender is trusted from scratch ({}).", f.display());
            done = true;
        }
    }
    if !done {
        eprintln!("fleetlayer: no pin for {bundle} on this machine (`fleetlayer secrets unpin` lists them)");
        return Ok(1);
    }
    Ok(0)
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

/// Every delivered secret, by reference.
fn delivered() -> anyhow::Result<BTreeMap<String, String>> {
    let (secrets, errors) = registry::load(&home());
    for e in errors {
        eprintln!("fleetlayer: secrets registry: {e}");
    }
    Ok(secrets.into_iter().map(|s| (s.reference, s.value)).collect())
}

/// Whether `v` looks like a reference to a secret (so one that isn't delivered is an error, not passed through).
/// A value that asks for a reference's value as a file (`file:op://…`, sc-9461): the reference, and whether it's a file.
fn reference_in(v: &str) -> Option<(&str, bool)> {
    let v = v.trim();
    let (r, file) = match v.strip_prefix("file:") {
        Some(r) => (r, true),
        None => (v, false),
    };
    looks_like_reference(r).then_some((r, file))
}

/// Linux's limit on one environment variable, `NAME=value` and its end byte (MAX_ARG_STRLEN): past it, exec fails with
/// "Argument list too long".
const ENV_VAR_MAX: usize = 128 * 1024;

/// A folder only this user can read, holding the values a run takes as files, removed with everything in it when the
/// run ends.
struct ValueFiles(PathBuf);

impl ValueFiles {
    fn new() -> anyhow::Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        let base = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
        sweep_value_files(&base);
        let dir = base.join(format!("fleetlayer-secrets-{}-{nanos}", std::process::id()));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|e| anyhow::anyhow!("making a folder for secrets as files at {}: {e}", dir.display()))?;
        Ok(Self(dir))
    }

    /// Write `value` to a new 0600 file named after the variable, and answer its path.
    fn write(&self, var: &str, value: &str) -> Result<String, String> {
        use std::io::Write;
        // Named after the variable, so only a name that can't leave the folder.
        if !fleetlayer_secrets::write::env_var_ok(var) {
            return Err(format!("{var:?} isn't a variable name, so its value isn't written to a file"));
        }
        use std::os::unix::fs::OpenOptionsExt;
        let path = self.0.join(var);
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(|e| format!("writing {var}'s value to {}: {e}", path.display()))?;
        f.write_all(value.as_bytes()).map_err(|e| format!("writing {var}'s value to {}: {e}", path.display()))?;
        Ok(path.display().to_string())
    }
}

/// Remove the value folders in `base` that runs killed before they could (SIGKILL): this user's own
/// `fleetlayer-secrets-<pid>-*` directories whose process has ended. A symlink, or anything not a directory, is left.
fn sweep_value_files(base: &Path) {
    use std::os::unix::fs::MetadataExt;
    let me = nix::unistd::getuid().as_raw();
    for e in std::fs::read_dir(base).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(pid) = name.strip_prefix("fleetlayer-secrets-").and_then(|r| r.split('-').next()) else { continue };
        let Ok(pid) = pid.parse::<i32>() else { continue };
        let Ok(m) = std::fs::symlink_metadata(e.path()) else { continue };
        if !m.file_type().is_dir() || m.uid() != me || pid <= 0 {
            continue;
        }
        // ESRCH: no such process. Anything else (it runs, or it's another user's) keeps the folder.
        if nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None) == Err(nix::errno::Errno::ESRCH) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

impl Drop for ValueFiles {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn looks_like_reference(v: &str) -> bool {
    let v = v.trim();
    ["op://", "cookie://", "claude://", "bao://", "secret://"].iter().any(|p| v.starts_with(p))
        && !v.contains(char::is_whitespace)
}

/// `NAME=value` lines: `#` comments and blank lines skipped, `export ` allowed, one layer of matching quotes removed.
fn parse_env_file(text: &str) -> Result<Vec<(String, String)>, String> {
    let mut out = vec![];
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let (k, v) = line.split_once('=').ok_or_else(|| format!("line {}: not NAME=value", i + 1))?;
        let k = k.trim();
        if !fleetlayer_secrets::write::env_var_ok(k) {
            return Err(format!("line {}: {k:?} isn't a variable name", i + 1));
        }
        let v = v.trim();
        let v = if v.len() >= 2 && (v.starts_with('"') && v.ends_with('"') || v.starts_with('\'') && v.ends_with('\''))
        {
            &v[1..v.len() - 1]
        } else {
            v
        };
        out.push((k.to_string(), v.to_string()));
    }
    Ok(out)
}

/// The environment for the command: `base` with `files`' lines on top, every reference replaced. An error names the
/// references this node doesn't have.
/// A `file:` reference's variable gets the path of a 0600 file holding its value, in `as_files` (sc-9461); one whose
/// value is too long for an environment variable is refused before anything runs.
fn resolve_env(
    base: Vec<(String, String)>,
    files: Vec<(String, String)>,
    values: &BTreeMap<String, String>,
    as_files: &mut dyn FnMut(&str, &str) -> Result<String, String>,
) -> Result<Vec<(String, String)>, String> {
    let mut env: BTreeMap<String, String> = base.into_iter().collect();
    env.extend(files);
    let mut missing = vec![];
    let mut too_long = vec![];
    for (k, v) in env.iter_mut() {
        let Some((reference, file)) = reference_in(v) else { continue };
        let Some(value) = values.get(reference) else {
            missing.push(format!("{k}={}", v.trim()));
            continue;
        };
        if file {
            *v = as_files(k, value)?;
        } else if k.len() + value.len() + 2 > ENV_VAR_MAX {
            too_long.push(format!("{k} ({} KiB)", value.len().div_ceil(1024)));
        } else {
            *v = value.clone();
        }
    }
    if !too_long.is_empty() {
        return Err(format!(
            "too long for an environment variable (Linux takes up to 128 KiB each): {}. Take it as a file instead: NAME=file:op://… sets NAME to the path of a file only you can read, removed when the run ends",
            too_long.join(", ")
        ));
    }
    if !missing.is_empty() {
        return Err(format!(
            "not delivered to this node: {}. A secret reaches a role only through a grant in its source's settings \
             (`fleetlayer secrets grants` shows them); ask the person to grant it to this role",
            missing.join(", ")
        ));
    }
    Ok(env.into_iter().collect())
}

pub async fn run(cmd: SecretsCommand, socket: &Path) -> anyhow::Result<i32> {
    match cmd {
        SecretsCommand::Run { env_files, no_masking, why, wait, command } => {
            let wait = parse_wait(&wait)?;
            run_command(env_files, no_masking, command, Ask { socket, why: why.as_deref(), wait }).await
        }
        SecretsCommand::Scrub { paths, gitleaks, check } => scrub(paths, gitleaks, check),
        SecretsCommand::List => {
            let (secrets, errors) = registry::load(&home());
            let dir = registry::dir(&home());
            let mut by_source: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let name = e.file_name().to_string_lossy().trim_end_matches(".json").to_string();
                let refs: Vec<String> = std::fs::read(e.path())
                    .ok()
                    .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                    .and_then(|v| v["secrets"].as_array().cloned())
                    .into_iter()
                    .flatten()
                    .filter_map(|s| s["ref"].as_str().map(str::to_string))
                    .collect();
                by_source.insert(name, refs);
            }
            if secrets.is_empty() {
                println!("Nothing is delivered to this node ({}).", dir.display());
            }
            let short = Scrubber::new(&secrets).too_short().to_vec();
            for (source, refs) in by_source {
                println!("{source}:");
                for r in refs {
                    let note = if short.contains(&r) { "  (too short to redact)" } else { "" };
                    println!("  {r}{note}");
                }
            }
            for e in errors {
                eprintln!("fleetlayer: {e}");
            }
            Ok(0)
        }
        SecretsCommand::Link { .. } => unreachable!("main runs it, with --json"),
        SecretsCommand::Unpin { bundle } => unpin(&home(), bundle.as_deref()),
        SecretsCommand::Keys { path, rotate, revoke } => {
            use fleetlayer_secrets::sign;
            if rotate {
                let at = jiff::Timestamp::now().as_millisecond();
                let (old, new) = sign::rotate(&path, at).map_err(|e| anyhow::anyhow!(e))?;
                println!(
                    "Rotated: {old} hands over to {new}. Restart the source's node so it signs with the new key; its \
                     targets follow by themselves for 30 days (one off longer needs `key: {new}`)."
                );
            } else if revoke {
                let (old, new) = sign::revoke(&path).map_err(|e| anyhow::anyhow!(e))?;
                println!(
                    "Revoked {old}: the new key is {new}, vouched for by nothing. Restart the source's node, then set \
                     `key: {new}` in each target's plugin config: until then they refuse its bundles."
                );
            } else {
                let key = sign::BundleKey::load_existing(&path).map_err(|e| anyhow::anyhow!(e))?;
                println!("key: {}", key.id());
            }
            Ok(0)
        }
        SecretsCommand::SecretspecInstall => crate::secretspec::install(),
        SecretsCommand::OpenbaoConfig { node, tenant_id, issuer, read, kv, ask_kv, mount, cidrs, asks } => {
            print!("{}", openbao_config(&node, &tenant_id, &issuer, &read, &kv, &ask_kv, &mount, &cidrs)?);
            for a in &asks {
                print!("{}", openbao_ask_config(&node, &tenant_id, &ask_kv, &mount, a, &cidrs)?);
            }
            Ok(0)
        }
        SecretsCommand::Check { file, profile } => crate::secretspec::check(socket, file, profile).await,
        SecretsCommand::Put { name, node, env, file, session } => put(socket, name, node, env, file, session).await,
        SecretsCommand::Remove { name, node } => {
            let (peer, _task) = node_peer(socket, "removing a secret").await?;
            let r: Result<serde_json::Value, _> = match &node {
                Some(n) => {
                    peer.request("node/secrets_put", &serde_json::json!({"target": n, "name": name, "remove": true}))
                        .await
                }
                None => peer.request("node/secrets_remove", &serde_json::json!({"name": name})).await,
            };
            match r {
                Ok(_) => {
                    println!("Removed {name} from {}.", node.as_deref().unwrap_or("this node"));
                    Ok(0)
                }
                Err(e) => {
                    eprintln!("fleetlayer: {}", e.message);
                    Ok(1)
                }
            }
        }
        SecretsCommand::Grants | SecretsCommand::Forget => unreachable!("asks the node"),
    }
}

/// Print `secrets.grants` readings as a table: source node, role, nodes, access, reference.
pub fn print_grants(readings: &serde_json::Value) {
    let mut rows = vec![];
    for r in readings.as_array().into_iter().flatten() {
        let source = r["node"].as_str().unwrap_or("?");
        let d = &r["data"];
        let nodes: Vec<&str> = d["nodes"].as_array().into_iter().flatten().filter_map(|n| n.as_str()).collect();
        for g in d["items"].as_array().into_iter().flatten() {
            rows.push(format!(
                "{:<16} {:<14} {:<28} {:<10} {}",
                source,
                d["role"].as_str().unwrap_or("?"),
                nodes.join(","),
                g["access"].as_str().unwrap_or("read"),
                g["ref"].as_str().unwrap_or("?")
            ));
        }
    }
    if rows.is_empty() {
        println!("No secrets source publishes grants that this node may read.");
        return;
    }
    println!("{:<16} {:<14} {:<28} {:<10} reference", "source", "role", "nodes", "access");
    for r in rows {
        println!("{r}");
    }
}

/// What a run needs to ask for 'ask each time' references: the node's socket, the reason, how long to wait.
struct Ask<'a> {
    socket: &'a Path,
    why: Option<&'a str>,
    wait: std::time::Duration,
}

fn parse_wait(s: &str) -> anyhow::Result<std::time::Duration> {
    let s = s.trim();
    let (n, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    let n: u64 = n.parse().map_err(|_| anyhow::anyhow!("--wait takes 90s, 10m or 1h"))?;
    let secs = match unit {
        "s" | "" => n,
        "m" => n * 60,
        "h" => n * 3600,
        _ => anyhow::bail!("--wait takes 90s, 10m or 1h"),
    };
    Ok(std::time::Duration::from_secs(secs))
}

/// The references in an environment that aren't delivered here.
fn undelivered(env: &[(String, String)], values: &BTreeMap<String, String>) -> Vec<String> {
    let mut out: Vec<String> = env
        .iter()
        .map(|(_, v)| v.trim())
        .filter_map(|v| reference_in(v).map(|(r, _)| r))
        .filter(|r| !values.contains_key(*r))
        .map(str::to_string)
        .collect();
    out.sort();
    out.dedup();
    out
}

/// The SHA-256 (hex) of a set of references, sorted and one per line: the name the person approves a run by, so an
/// approval that holds a while (`for: 10m`) holds for exactly that set (`docs/plugins/1password.md`).
pub fn reference_set(refs: &[String]) -> String {
    use sha2::Digest;
    let mut sorted = refs.to_vec();
    sorted.sort();
    sorted.dedup();
    hex::encode(sha2::Sha256::digest(sorted.join("\n").as_bytes()))
}

/// Which 1Password source (its node) grants this node each reference as 'ask each time', from the `secrets.grants`
/// readings: `{reference: source node}`.
fn ask_sources(readings: &serde_json::Value, node: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for r in readings.as_array().into_iter().flatten() {
        let (Some(source), d) = (r["node"].as_str(), &r["data"]) else { continue };
        if d["source"] != "1password" || !d["nodes"].as_array().is_some_and(|n| n.iter().any(|n| n == node)) {
            continue;
        }
        for i in d["items"].as_array().into_iter().flatten() {
            if i["access"] == "ask"
                && let Some(x) = i["ref"].as_str()
            {
                out.insert(x.to_string(), source.to_string());
            }
        }
    }
    out
}

/// The node's name and which 1Password source grants it each 'ask each time' reference: `{reference: source node}`.
pub async fn ask_grants(peer: &fleetlayer_plugin::Peer) -> anyhow::Result<(String, BTreeMap<String, String>)> {
    use serde_json::{Value, json};
    let status: Value = peer.request("node/status", &json!({})).await?;
    let node = status["node"].as_str().unwrap_or_default().to_string();
    let grants: Value = peer.request("node/readings", &json!({"kinds": ["secrets.grants"]})).await?;
    let sources = ask_sources(&grants["readings"], &node);
    Ok((node, sources))
}

/// What one ask to a 1Password source came to.
pub enum Revealed {
    /// The person approved: the values, by reference.
    Values(BTreeMap<String, String>),
    /// Waiting for the person, on this approval request.
    Waiting(String),
}

/// This process's waiter nonce (sc-12208), sent with every ask it makes: a `secrets run` (or a secretspec provider)
/// asks again every few seconds while it waits, each time on a new tool stream, and only it spends what the person
/// approves for it. Its requests are withdrawn two minutes after it stops asking.
fn waiter() -> anyhow::Result<&'static str> {
    static WAITER: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    if let Some(w) = WAITER.get() {
        return Ok(w);
    }
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| anyhow::anyhow!("no randomness for this run's approval: {e}"))?;
    Ok(WAITER.get_or_init(|| base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, b)))
}

/// This run stopped waiting for `source`'s approval (its wait ran out, or Ctrl-C): the node's gate withdraws the
/// requests filed with this process's waiter, so the person's card says it's no longer waiting at once. Best effort,
/// for fifteen seconds: the control plane withdraws them two minutes after the run went quiet anyway.
async fn withdraw_wait(socket: &Path, source: &str) {
    use serde_json::json;
    let Ok(waiter) = waiter() else { return };
    let tools = socket.with_extension("tools.sock");
    let meta = json!({"fleetlayer.dev/waiter": waiter, "fleetlayer.dev/withdraw": true});
    let params = json!({"name": "reveal", "arguments": {}, "_meta": meta});
    let target = format!("1password@{source}");
    let asked = crate::tool_once(&tools, &target, None, "tools/call", params, std::time::Duration::from_secs(15));
    if let Err(e) = asked.await {
        eprintln!("fleetlayer: couldn't withdraw the request at once ({e}); it lapses within two minutes");
    }
}

/// Ask a 1Password source once for 'ask each time' references (one approval for the set). The person's answer comes
/// back sealed to this node's key and is opened here; nothing is kept.
pub async fn reveal_once(
    peer: &fleetlayer_plugin::Peer,
    socket: &Path,
    source: &str,
    refs: &[String],
    why: &str,
    command: &[String],
    cwd: Option<String>,
) -> anyhow::Result<Revealed> {
    use serde_json::{Value, json};
    let asked_at = jiff::Timestamp::now();
    let tools = socket.with_extension("tools.sock");
    let target = format!("1password@{source}");
    let args = json!({"refs": refs, "set": reference_set(refs), "why": why, "command": command, "cwd": cwd});
    let r = crate::tool_once(
        &tools,
        &target,
        Some(why),
        "tools/call",
        json!({"name": "reveal", "arguments": args, "_meta": {"fleetlayer.dev/waiter": waiter()?}}),
        std::time::Duration::from_secs(180),
    )
    .await?;
    let text = r["content"][0]["text"].as_str().unwrap_or_default().to_string();
    if r["isError"] == true {
        if text.contains("haven't answered yet") {
            let id = text.split("(request ").nth(1).and_then(|t| t.split(')').next()).unwrap_or("?");
            return Ok(Revealed::Waiting(id.to_string()));
        }
        anyhow::bail!("{target} refused: {text}");
    }
    let answer: Value = serde_json::from_str(&text).map_err(|_| anyhow::anyhow!("{target} answered: {text}"))?;
    let sealed = answer["sealed"].as_str().ok_or_else(|| anyhow::anyhow!("{target} answered: {text}"))?;
    let opened: Value =
        peer.request("node/secrets_open", &json!({"sealed": sealed, "source": source, "plugin": "1password"})).await?;
    let content = opened["items"][0]["content"].as_str().unwrap_or_default();
    let body: Value = serde_json::from_str(content).map_err(|e| anyhow::anyhow!("{target}'s answer: {e}"))?;
    if opened["untrusted"] == true {
        fresh(&body, asked_at).map_err(|why| anyhow::anyhow!("{target}'s answer: {why}"))?;
    }
    let mut out = BTreeMap::new();
    for s in body["secrets"].as_array().into_iter().flatten() {
        if let (Some(r), Some(v)) = (s["ref"].as_str(), s["value"].as_str())
            && refs.iter().any(|x| x == r)
        {
            out.insert(r.to_string(), v.to_string());
        }
    }
    let missing: Vec<&String> = refs.iter().filter(|r| !out.contains_key(*r)).collect();
    if !missing.is_empty() {
        anyhow::bail!("{target} didn't send {}", missing.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "));
    }
    Ok(Revealed::Values(out))
}

/// How far a source's clock may run behind this machine's for [`fresh`].
const CLOCK_SKEW: jiff::SignedDuration = jiff::SignedDuration::from_mins(5);

/// Whether a source's answer was read for this ask (`asked_at`, when this call began), on a node that doesn't trust its
/// control plane: the control plane can't forge an answer there, but it could hand back an older genuine one, such as a
/// value from before a rotation (sc-10854). The source reads the values only in the call that answers, so a fresh
/// answer's signed `readAt` is never before that call began, give or take the clocks.
fn fresh(body: &serde_json::Value, asked_at: jiff::Timestamp) -> Result<(), String> {
    let read_at: jiff::Timestamp = body["readAt"]
        .as_str()
        .and_then(|t| t.parse().ok())
        .ok_or("it doesn't say when it was read, so it could be an older answer replayed by the control plane")?;
    if read_at < asked_at - CLOCK_SKEW {
        return Err(format!(
            "it was read at {read_at}, before this ask began ({asked_at}): an older answer, refused because this node \
             doesn't trust its control plane"
        ));
    }
    Ok(())
}

/// Have the node redact values it got for one run (asked each time, so not in the registry) from everything it sends
/// out, for a day, in memory only: a value a session pastes into a message later is caught like a delivered one.
pub async fn remember(peer: &fleetlayer_plugin::Peer, values: &BTreeMap<String, String>) {
    use serde_json::json;
    let secrets: Vec<serde_json::Value> = values.iter().map(|(r, v)| json!({"ref": r, "value": v})).collect();
    if let Err(e) = peer.request::<_, serde_json::Value>("node/secrets_remember", &json!({"secrets": secrets})).await {
        eprintln!("fleetlayer: the node won't redact this run's asked secrets from what it sends later ({e})");
    }
}

/// Connect to the node's socket for the secrets calls.
pub async fn node_peer(
    socket: &Path,
    what: &str,
) -> anyhow::Result<(fleetlayer_plugin::Peer, tokio::task::JoinHandle<()>)> {
    let stream = tokio::net::UnixStream::connect(socket)
        .await
        .map_err(|e| anyhow::anyhow!("{what} needs the node, which isn't reachable at {} ({e})", socket.display()))?;
    let (r, w) = stream.into_split();
    Ok(fleetlayer_plugin::connect(r, w, std::sync::Arc::new(crate::NoRequests)))
}

/// Ask the 1Password source for 'ask each time' references, once for the whole run, and wait for the person.
async fn ask_values(ask: &Ask<'_>, refs: &[String], command: &[String]) -> anyhow::Result<BTreeMap<String, String>> {
    let what = format!(
        "{} {} delivered here; asking for them",
        refs.join(", "),
        if refs.len() == 1 { "isn't" } else { "aren't" }
    );
    let (peer, _task) = node_peer(ask.socket, &what).await?;
    let (_, sources) = ask_grants(&peer).await?;
    let mut by_source: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut ungranted = vec![];
    for r in refs {
        match sources.get(r) {
            Some(s) => by_source.entry(s.clone()).or_default().push(r.clone()),
            None => ungranted.push(r.clone()),
        }
    }
    if !ungranted.is_empty() {
        anyhow::bail!(
            "not delivered to this node: {}. A secret reaches a role only through a grant in its source's settings \
             (`fleetlayer secrets grants` shows them); ask the person to grant it to this role",
            ungranted.join(", ")
        );
    }
    let Some(why) = ask.why.map(str::trim).filter(|w| !w.is_empty()) else {
        anyhow::bail!(
            "{} {} 'ask each time': the person approves each run, so say why with --why \"<one line>\" (it's shown \
             with the command and the references)",
            refs.join(", "),
            if refs.len() == 1 { "is" } else { "are" }
        );
    };
    let cwd = std::env::current_dir().ok().map(|d| d.display().to_string());
    let started = std::time::Instant::now();

    let mut out = BTreeMap::new();
    for (source, refs) in by_source {
        let ask_once = || reveal_once(&peer, ask.socket, &source, &refs, why, command, cwd.clone());
        let withdraw = || withdraw_wait(ask.socket, &source);
        out.extend(wait_for_approval(&source, refs.len(), started, ask.wait, POLL, ask_once, withdraw).await?);
    }
    remember(&peer, &out).await;
    Ok(out)
}

/// How often a waiting run asks its source again.
const POLL: std::time::Duration = std::time::Duration::from_secs(5);

/// Ask `source` (with `ask_once`) until the person answers or `wait`, counted from `started`, is over; then, or on
/// Ctrl-C, `withdraw` the request. A stream lost before it answered (a control plane restart cuts every stream through
/// it) leaves the request open, so the run keeps waiting and asks again (sc-12441).
async fn wait_for_approval<A, AF, W, WF>(
    source: &str,
    count: usize,
    started: std::time::Instant,
    wait: std::time::Duration,
    poll: std::time::Duration,
    ask_once: A,
    withdraw: W,
) -> anyhow::Result<BTreeMap<String, String>>
where
    A: Fn() -> AF,
    AF: std::future::Future<Output = anyhow::Result<Revealed>>,
    W: Fn() -> WF,
    WF: std::future::Future<Output = ()>,
{
    let (mut told, mut lost_told) = (false, false);
    loop {
        let answer = tokio::select! {
            r = ask_once() => r,
            _ = tokio::signal::ctrl_c() => {
                withdraw().await;
                anyhow::bail!("cancelled while it waited for approval: its request was withdrawn");
            }
        };
        let over = started.elapsed() >= wait;
        match answer {
            Ok(Revealed::Values(v)) => return Ok(v),
            Ok(Revealed::Waiting(id)) => {
                if over {
                    withdraw().await;
                    anyhow::bail!(
                        "1password@{source}: your person didn't answer request {id} while this run waited, so it was \
                         withdrawn: run it again when they're there to approve it"
                    );
                }
                if !told {
                    eprintln!(
                        "fleetlayer: waiting for your person to approve request {id} ({count} secret(s) for this run); \
                         they can answer on their phone, on their Mac or in the dashboard"
                    );
                    told = true;
                }
            }
            Err(e) if e.downcast_ref::<crate::StreamLost>().is_some() => {
                if over {
                    withdraw().await;
                    anyhow::bail!("{e}, and this run's --wait is over: run it again");
                }
                if !lost_told {
                    eprintln!("fleetlayer: {e}; still waiting, and asking again");
                    lost_told = true;
                }
            }
            Err(e) => return Err(e),
        }
        tokio::select! {
            _ = tokio::time::sleep(poll) => {}
            _ = tokio::signal::ctrl_c() => {
                withdraw().await;
                anyhow::bail!("cancelled while it waited for approval: its request was withdrawn");
            }
        }
    }
}

async fn run_command(
    env_files: Vec<PathBuf>,
    no_masking: bool,
    command: Vec<String>,
    ask: Ask<'_>,
) -> anyhow::Result<i32> {
    let mut values = delivered()?;
    let mut file_vars = vec![];
    for f in &env_files {
        let text = std::fs::read_to_string(f).map_err(|e| anyhow::anyhow!("reading {}: {e}", f.display()))?;
        file_vars.extend(parse_env_file(&text).map_err(|e| anyhow::anyhow!("{}: {e}", f.display()))?);
    }
    let mut base: Vec<(String, String)> = std::env::vars().collect();
    // Secrets put on this node with a variable of their own: set unless the environment or an env file sets it.
    for (var, reference) in registry::put_env(&home()) {
        if !base.iter().chain(file_vars.iter()).any(|(k, _)| *k == var) {
            base.push((var, reference));
        }
    }
    // 'Ask each time' references: one request for all of them, before anything runs.
    let mut all = base.clone();
    all.extend(file_vars.iter().cloned());
    let (bao, wanted): (Vec<String>, Vec<String>) =
        undelivered(&all, &values).into_iter().partition(|r| r.starts_with("bao://"));
    // OpenBao: read by the node for this run, with a workload token for it. Ask-each-time items (their own mount)
    // wait for the person's approval first.
    if !bao.is_empty() {
        if bao.iter().any(|r| r.starts_with("bao://secret-ask/")) {
            eprintln!(
                "fleetlayer: asking your person to approve this run's ask-each-time OpenBao items (Touch ID, Face ID or \
                 their passkey)"
            );
        }
        let (peer, _task) = node_peer(ask.socket, "bao:// references").await?;
        let v: serde_json::Value = peer
            .request(
                "node/secrets_resolve",
                &serde_json::json!({"refs": bao, "why": ask.why, "command": command,
                    "cwd": std::env::current_dir().ok().map(|d| d.display().to_string()).unwrap_or_default(),
                    "waitSecs": ask.wait.as_secs()}),
            )
            .await
            .map_err(|e| anyhow::anyhow!("reading from OpenBao: {e}"))?;
        for (r, val) in v["values"].as_object().into_iter().flatten() {
            if let Some(val) = val.as_str() {
                values.insert(r.clone(), val.to_string());
            }
        }
    }
    if !wanted.is_empty() {
        values.extend(ask_values(&ask, &wanted, &command).await?);
    }
    // Made only when a run asks for a file, and removed when this function returns, after the command has ended.
    let mut value_files: Option<ValueFiles> = None;
    let mut as_files = |var: &str, value: &str| {
        if value_files.is_none() {
            value_files = Some(ValueFiles::new().map_err(|e| e.to_string())?);
        }
        value_files.as_ref().expect("just made").write(var, value)
    };
    let env = resolve_env(base, file_vars, &values, &mut as_files).map_err(|e| anyhow::anyhow!("{e}"))?;
    let (program, args) = command.split_first().ok_or_else(|| anyhow::anyhow!("give a command after --"))?;
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args).env_clear().envs(env);
    // Ctrl-C reaches the command (same process group); this process waits for it and passes its output on.
    tokio::spawn(async { while tokio::signal::ctrl_c().await.is_ok() {} });
    // A hang-up or a TERM (a closed tab, a session restart) goes to the command too, and this process waits for it to
    // end, so the run's value files are removed (sc-9461). Only a KILL leaves them, for the next run to sweep.
    let mut hangup = unix_signal(nix::sys::signal::Signal::SIGHUP)?;
    let mut term = unix_signal(nix::sys::signal::Signal::SIGTERM)?;
    let forward = |child: &tokio::process::Child| {
        let pid = child.id().and_then(|p| i32::try_from(p).ok()).map(nix::unistd::Pid::from_raw);
        async move {
            loop {
                let sig = tokio::select! {
                    _ = hangup.recv() => nix::sys::signal::Signal::SIGHUP,
                    _ = term.recv() => nix::sys::signal::Signal::SIGTERM,
                };
                if let Some(pid) = pid {
                    let _ = nix::sys::signal::kill(pid, sig);
                }
            }
        }
    };
    if no_masking {
        let mut child = cmd.spawn().map_err(|e| anyhow::anyhow!("running {program}: {e}"))?;
        let passing = tokio::spawn(forward(&child));
        let status = child.wait().await;
        passing.abort();
        return Ok(exit_code(status?));
    }
    let secrets: Vec<Secret> = values.into_iter().map(|(reference, value)| Secret { reference, value }).collect();
    let scrubber = std::sync::Arc::new(Scrubber::new(&secrets));
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| anyhow::anyhow!("running {program}: {e}"))?;
    let passing = tokio::spawn(forward(&child));
    let out = child.stdout.take().map(|s| tokio::spawn(mask(s, scrubber.clone(), false)));
    let err = child.stderr.take().map(|s| tokio::spawn(mask(s, scrubber.clone(), true)));
    let status = child.wait().await;
    passing.abort();
    let status = status?;
    for t in [out, err].into_iter().flatten() {
        let _ = t.await;
    }
    Ok(exit_code(status))
}

/// A listener for `sig`, set up before the command starts so none is missed.
fn unix_signal(sig: nix::sys::signal::Signal) -> anyhow::Result<tokio::signal::unix::Signal> {
    tokio::signal::unix::signal(tokio::signal::unix::SignalKind::from_raw(sig as i32))
        .map_err(|e| anyhow::anyhow!("listening for {sig}: {e}"))
}

fn exit_code(s: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    s.code().unwrap_or_else(|| 128 + s.signal().unwrap_or(1))
}

/// Copy `r` to stdout or stderr line by line, redacted.
async fn mask(r: impl tokio::io::AsyncRead + Unpin, scrubber: std::sync::Arc<Scrubber>, stderr: bool) {
    use tokio::io::AsyncBufReadExt;
    let mut r = tokio::io::BufReader::new(r);
    let mut line = vec![];
    loop {
        line.clear();
        match r.read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let text = String::from_utf8_lossy(&line);
        let (out, _) = scrubber.scrub(&text);
        let bytes: &[u8] =
            if out == text && matches!(text, std::borrow::Cow::Borrowed(_)) { &line } else { out.as_bytes() };
        let res = if stderr {
            let mut e = std::io::stderr().lock();
            e.write_all(bytes).and_then(|_| e.flush())
        } else {
            let mut o = std::io::stdout().lock();
            o.write_all(bytes).and_then(|_| o.flush())
        };
        if res.is_err() {
            return;
        }
    }
}

/// Live transcript folders, which are refused: rewriting a file a running session appends to loses its lines.
fn live_folders(home: &Path) -> Vec<PathBuf> {
    vec![home.join(".claude/projects"), home.join(".codex/sessions")]
}

fn files_below(p: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    let m = std::fs::symlink_metadata(p)?;
    if m.is_dir() {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(p)?.flatten().map(|e| e.path()).collect();
        entries.sort();
        for e in entries {
            files_below(&e, out)?;
        }
    } else if m.is_file() {
        out.push(p.to_path_buf());
    }
    Ok(())
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Finding {
    #[serde(rename = "RuleID")]
    rule_id: String,
    secret: String,
    file: String,
}

/// gitleaks' findings below `path`, by file.
fn gitleaks(path: &Path) -> anyhow::Result<BTreeMap<PathBuf, Vec<Secret>>> {
    let out = std::process::Command::new("gitleaks")
        .args(["dir", "--no-banner", "--report-format", "json", "--report-path", "-", "--exit-code", "0"])
        .arg(path)
        .stderr(Stdio::null())
        .output()
        .map_err(|e| anyhow::anyhow!("running gitleaks (is it on PATH?): {e}"))?;
    if !out.status.success() {
        anyhow::bail!("gitleaks failed on {} ({})", path.display(), out.status);
    }
    let findings: Vec<Finding> = serde_json::from_slice(&out.stdout).unwrap_or_default();
    let mut by_file: BTreeMap<PathBuf, Vec<Secret>> = BTreeMap::new();
    for f in findings {
        if f.secret.trim().len() >= fleetlayer_secrets::scrub::MIN_LEN {
            let file = PathBuf::from(&f.file);
            let file = if file.is_absolute() { file } else { path.join(file) };
            by_file
                .entry(file)
                .or_default()
                .push(Secret { reference: format!("gitleaks:{}", f.rule_id), value: f.secret });
        }
    }
    Ok(by_file)
}

fn scrub(paths: Vec<PathBuf>, use_gitleaks: bool, check: bool) -> anyhow::Result<i32> {
    let home = home();
    let live = live_folders(&home);
    let mut files = vec![];
    let mut found_by_gitleaks: BTreeMap<PathBuf, Vec<Secret>> = BTreeMap::new();
    for p in &paths {
        let real = std::fs::canonicalize(p).map_err(|e| anyhow::anyhow!("{}: {e}", p.display()))?;
        if let Some(l) = live.iter().find(|l| std::fs::canonicalize(l).is_ok_and(|l| real.starts_with(&l))) {
            anyhow::bail!(
                "{} is inside {}, where sessions write their transcripts as they run; scrub the copy that leaves \
                 (after it's copied for the sync or backup), never the live files",
                p.display(),
                l.display()
            );
        }
        files_below(&real, &mut files).map_err(|e| anyhow::anyhow!("{}: {e}", p.display()))?;
        if use_gitleaks {
            for (f, s) in gitleaks(&real)? {
                let f = std::fs::canonicalize(&f).unwrap_or(f);
                found_by_gitleaks.entry(f).or_default().extend(s);
            }
        }
    }
    let delivered: Vec<Secret> =
        delivered()?.into_iter().map(|(reference, value)| Secret { reference, value }).collect();
    if delivered.is_empty() && !use_gitleaks {
        eprintln!("fleetlayer: nothing is delivered to this node, so there's nothing to redact (add --gitleaks?)");
    }
    let base = Scrubber::new(&delivered);
    let mut changed = 0;
    for f in files {
        let Ok(text) = std::fs::read_to_string(&f) else { continue }; // binary: not text a transcript holds
        let extra = found_by_gitleaks.get(&f);
        let local;
        let scrubber = match extra {
            Some(x) => {
                let mut all = delivered.clone();
                all.extend(x.iter().cloned());
                local = Scrubber::new(&all);
                &local
            }
            None => &base,
        };
        let (out, hits) = scrubber.scrub(&text);
        if hits.is_empty() {
            continue;
        }
        changed += 1;
        let what: Vec<String> = hits.iter().map(|h| format!("{} ({})", h.reference, h.form.label())).collect();
        println!("{}: {}", f.display(), what.join(", "));
        if !check {
            replace_keeping_mode(&f, &out)?;
        }
    }
    if changed > 0 && check {
        return Ok(1);
    }
    if changed > 0 {
        eprintln!(
            "fleetlayer: redacted secrets in {changed} file(s). They were in a transcript, so they reached the model's \
             API: rotate each one named above."
        );
    }
    Ok(0)
}

/// Replace `path` with `content` in one rename, keeping its permission bits.
fn replace_keeping_mode(path: &Path, content: &str) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path)?.permissions().mode() & 0o777;
    fleetlayer_secrets::write::atomic(path, content)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    Ok(())
}

/// The `bao` commands for one node: the auth method (fine to run again), its policy and its role. Ask-each-time items
/// live on a KV mount of their own (`--ask-kv`, default `secret-ask`) that these policies never name: within one
/// OpenBao policy only the most specific path pattern applies, so a deny next to a broad grant wouldn't hold.
pub fn openbao_config(
    node: &str,
    tenant_id: &str,
    issuer: &str,
    read: &[String],
    kv: &str,
    ask_kv: &str,
    mount: &str,
    cidrs: &[String],
) -> anyhow::Result<String> {
    let safe = |s: &str| {
        !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '*' | '+'))
    };
    for (what, v) in
        [("--node", node), ("--tenant-id", tenant_id), ("--kv", kv), ("--ask-kv", ask_kv), ("--mount", mount)]
    {
        anyhow::ensure!(safe(v) && !v.contains(['*', '+', '/']), "{what} {v:?}: letters, digits, '-', '_', '.'");
    }
    anyhow::ensure!(kv != ask_kv, "--kv and --ask-kv must be different mounts: ask-each-time items need their own");
    let issuer = issuer.trim_end_matches('/');
    let parsed = reqwest_url(issuer)?;
    anyhow::ensure!(
        parsed.0 == "https" && parsed.1 && !issuer.contains(['\'', '"', ' ', '\\']),
        "--issuer: the sign-in service's https:// address"
    );
    let read: Vec<String> = if read.is_empty() { vec![format!("{node}/*")] } else { read.to_vec() };
    for r in &read {
        anyhow::ensure!(safe(r) && !r.contains(".."), "--read {r:?}: an OpenBao path such as {node}/* or *");
    }
    for c in cidrs {
        anyhow::ensure!(c.chars().all(|ch| ch.is_ascii_hexdigit() || matches!(ch, '.' | ':' | '/')), "--cidr {c:?}");
    }
    if cidrs.is_empty() {
        eprintln!(
            "fleetlayer: no --cidr: a token for {node} works from anywhere for its five minutes. Any process of the \
             node's Unix user can read its key and ask for one, so give the node's address."
        );
    }
    let mut paths = String::new();
    for r in &read {
        paths.push_str(&format!("path \"{kv}/data/{r}\" {{ capabilities = [\"read\"] }}\n"));
        paths.push_str(&format!("path \"{kv}/metadata/{r}\" {{ capabilities = [\"read\", \"list\"] }}\n"));
    }
    // The role as a JSON body: its maps (bound_claims, claim_mappings) can't be given as key=value.
    let mut role = serde_json::json!({
        "role_type": "jwt",
        "user_claim": "sub",
        "bound_subject": format!("{tenant_id}/node/{node}"),
        "bound_audiences": ["openbao-workload"],
        "bound_claims": {"token_use": "workload", "fleetlayer_tenant": tenant_id, "fleetlayer_node": node},
        "claim_mappings": {"fleetlayer_node": "node", "fleetlayer_tenant": "tenant"},
        "token_policies": [format!("fleetlayer-{node}")],
        "token_no_default_policy": true,
        "token_type": "batch",
        "token_ttl": "5m",
        "token_max_ttl": "5m",
    });
    if !cidrs.is_empty() {
        role["token_bound_cidrs"] = serde_json::json!(cidrs);
    }
    Ok(format!(
        "# The JWT auth method, trusting only Fleetlayer's workload tokens (their own keys and audience).\n\
         bao auth enable -path={mount} jwt 2>/dev/null || true\n\
         bao write auth/{mount}/config jwks_url='{issuer}/workload/jwks' bound_issuer='{issuer}'\n\n\
         # What {node} may read. Ask-each-time items stay on {ask_kv}/, which no plain policy names.\n\
         bao policy write fleetlayer-{node} - <<'EOF'\n{paths}EOF\n\n\
         # Its role: only a workload token for this node, in this tenant (its ID).\n\
         bao write auth/{mount}/role/{node} - <<'EOF'\n{}\nEOF\n",
        serde_json::to_string_pretty(&role)?
    ))
}

/// The `bao` commands for one ask-each-time item: a policy that reads only its current version, and a role bound like
/// the node's plus `fleetlayer_approved` naming the item, which only a token made after the sign-in service checked the
/// person's approval carries. Its tokens last a minute and read once.
pub fn openbao_ask_config(
    node: &str,
    tenant_id: &str,
    ask_kv: &str,
    mount: &str,
    path: &str,
    cidrs: &[String],
) -> anyhow::Result<String> {
    anyhow::ensure!(
        !path.is_empty()
            && path.split('/').all(|p| !p.is_empty() && p != "." && p != "..")
            && path.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/')),
        "--ask {path:?}: an item's path on the ask mount, such as {node}/hetzner"
    );
    let data = format!("{ask_kv}/data/{path}");
    let name = format!("{node}-ask-{}", path.replace('/', "-"));
    let mut role = serde_json::json!({
        "role_type": "jwt",
        "user_claim": "sub",
        "bound_subject": format!("{tenant_id}/node/{node}"),
        "bound_audiences": ["openbao-workload"],
        "bound_claims": {"token_use": "workload", "fleetlayer_tenant": tenant_id, "fleetlayer_node": node,
                         "fleetlayer_approved": data},
        "claim_mappings": {"fleetlayer_node": "node", "fleetlayer_tenant": "tenant"},
        "token_policies": [format!("fleetlayer-{name}")],
        "token_no_default_policy": true,
        "token_type": "service",
        "token_ttl": "1m",
        "token_max_ttl": "1m",
        "token_num_uses": 1,
    });
    if !cidrs.is_empty() {
        role["token_bound_cidrs"] = serde_json::json!(cidrs);
    }
    Ok(format!(
        "\n# Ask-each-time: {path}, read only with the person's approval of a run (and only its current version).\n\
         bao policy write fleetlayer-{name} - <<'EOF'\n\
         path \"{data}\" {{\n  capabilities = [\"read\"]\n  denied_parameters = {{ \"version\" = [] }}\n}}\nEOF\n\
         bao write auth/{mount}/role/{name} - <<'EOF'\n{}\nEOF\n",
        serde_json::to_string_pretty(&role)?
    ))
}

/// A URL's scheme and whether it has a plain host (no user info).
fn reqwest_url(s: &str) -> anyhow::Result<(String, bool)> {
    let (scheme, rest) = s.split_once("://").ok_or_else(|| anyhow::anyhow!("{s} isn't a URL"))?;
    let authority = rest.split('/').next().unwrap_or_default();
    let host_ok = !authority.is_empty()
        && !authority.contains('@')
        && authority.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'));
    Ok((scheme.to_string(), host_ok))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A run waiting longer than the stream through the control plane lasts (sc-12441: a deploy cut it at about ten
    /// minutes): a lost stream keeps it waiting, and it gets the values once the person answers.
    #[tokio::test]
    async fn a_wait_rides_through_lost_streams_until_the_person_answers() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = AtomicUsize::new(0);
        let withdrawn = AtomicUsize::new(0);
        let ask = || {
            let n = calls.fetch_add(1, Ordering::SeqCst);
            async move {
                match n {
                    0 => Ok(Revealed::Waiting("ap_1".into())),
                    1 | 2 => Err(crate::StreamLost("1password@s closed the connection before answering".into()).into()),
                    3 => Ok(Revealed::Waiting("ap_1".into())),
                    _ => Ok(Revealed::Values(BTreeMap::from([("op://v/i/f".to_string(), "x".to_string())]))),
                }
            }
        };
        let withdraw = || async {
            withdrawn.fetch_add(1, Ordering::SeqCst);
        };
        let started = std::time::Instant::now();
        let poll = std::time::Duration::from_millis(5);
        let got = wait_for_approval("s", 1, started, std::time::Duration::from_secs(60), poll, ask, withdraw).await;
        assert_eq!(got.unwrap().get("op://v/i/f").map(String::as_str), Some("x"));
        assert_eq!((calls.load(Ordering::SeqCst), withdrawn.load(Ordering::SeqCst)), (5, 0));
    }

    #[tokio::test]
    async fn a_wait_that_runs_out_while_the_stream_is_lost_withdraws_and_says_so() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let withdrawn = AtomicUsize::new(0);
        let ask =
            || async { Err(crate::StreamLost("1password@s closed the connection before answering".into()).into()) };
        let withdraw = || async {
            withdrawn.fetch_add(1, Ordering::SeqCst);
        };
        let (wait, poll) = (std::time::Duration::from_millis(40), std::time::Duration::from_millis(5));
        let e = wait_for_approval("s", 1, std::time::Instant::now(), wait, poll, ask, withdraw).await.unwrap_err();
        assert!(e.to_string().contains("--wait is over"), "{e}");
        assert_eq!(withdrawn.load(Ordering::SeqCst), 1);
        // Anything else (a refusal) ends the run at once, without waiting.
        let refused = || async { Err(anyhow::anyhow!("1password@s refused: not granted")) };
        let started = std::time::Instant::now();
        let e = wait_for_approval("s", 1, started, std::time::Duration::from_secs(60), poll, refused, || async {})
            .await
            .unwrap_err();
        assert!(e.to_string().contains("refused") && started.elapsed() < std::time::Duration::from_secs(5));
    }

    /// sc-10854: on a node that doesn't trust its control plane, an answer read before the ask began (a replay) is
    /// refused.
    #[test]
    fn an_older_answer_is_refused() {
        let asked: jiff::Timestamp = "2026-12-08T10:00:00Z".parse().unwrap();
        let at = |t: &str| serde_json::json!({"readAt": t, "secrets": []});
        assert!(fresh(&at("2026-12-08T10:00:03Z"), asked).is_ok());
        assert!(fresh(&at("2026-12-08T09:57:00Z"), asked).is_ok(), "a source's clock a little behind");
        assert!(fresh(&at("2026-12-08T09:40:00Z"), asked).unwrap_err().contains("older answer"));
        assert!(fresh(&serde_json::json!({"secrets": []}), asked).unwrap_err().contains("doesn't say when"));
    }

    #[test]
    fn env_files_parse_and_references_resolve() {
        let lines = parse_env_file("# c\nexport GITHUB_TOKEN=op://github/bot/token\nPLAIN='x y'\n\nQ=\"op://a/b/c\"\n")
            .unwrap();
        assert_eq!(lines[0], ("GITHUB_TOKEN".into(), "op://github/bot/token".into()));
        assert_eq!(lines[1], ("PLAIN".into(), "x y".into()));
        let values: BTreeMap<String, String> =
            [("op://github/bot/token".to_string(), "ghp_x".to_string()), ("op://a/b/c".into(), "v".into())].into();
        let env = resolve_env(vec![("HOME".into(), "/h".into())], lines, &values, &mut |_, _| unreachable!()).unwrap();
        let env: BTreeMap<_, _> = env.into_iter().collect();
        assert_eq!(env["GITHUB_TOKEN"], "ghp_x");
        assert_eq!(env["Q"], "v");
        assert_eq!(env["HOME"], "/h");
        let e = resolve_env(vec![("X".into(), "op://nope/i/f".into())], vec![], &values, &mut |_, _| unreachable!())
            .unwrap_err();
        assert!(e.contains("X=op://nope/i/f") && e.contains("grant"), "{e}");
        assert!(parse_env_file("1X=y").is_err());
    }

    /// sc-9461: a value too big for an environment variable (a Terraform state) is refused before anything runs, with
    /// the way round it; `file:` delivers it as a 0600 file, removed with its folder when the run ends.
    #[test]
    fn a_value_too_long_for_the_environment_goes_as_a_file() {
        let big = "x".repeat(ENV_VAR_MAX);
        let values: BTreeMap<String, String> = [("op://infra/state/tfstate".to_string(), big.clone())].into();
        let e = resolve_env(
            vec![("TF".into(), "op://infra/state/tfstate".into())],
            vec![],
            &values,
            &mut |_, _| unreachable!(),
        )
        .unwrap_err();
        assert!(e.contains("TF (128 KiB)") && e.contains("NAME=file:op://"), "{e}");
        assert_eq!(
            undelivered(&[("TF".into(), "file:op://infra/state/tfstate".into())], &BTreeMap::new()),
            ["op://infra/state/tfstate"]
        );
        let files = ValueFiles::new().unwrap();
        let dir = files.0.clone();
        let mut as_files = |var: &str, value: &str| files.write(var, value);
        let env =
            resolve_env(vec![("TF".into(), "file:op://infra/state/tfstate".into())], vec![], &values, &mut as_files)
                .unwrap();
        let path = PathBuf::from(&env[0].1);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), big);
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        drop(files);
        assert!(!dir.exists(), "the run's files go when it ends");
    }

    /// A run killed before it could remove its folder leaves it for the next run, which removes it once that run's
    /// process has ended. A live run's folder, and a symlink, stay.
    #[test]
    fn a_killed_runs_value_folder_is_swept_by_the_next() {
        let base = tempfile::tempdir().unwrap();
        let mut dead = std::process::Command::new("true").spawn().unwrap();
        let gone = dead.id();
        dead.wait().unwrap();
        let stale = base.path().join(format!("fleetlayer-secrets-{gone}-1"));
        std::fs::create_dir(&stale).unwrap();
        std::fs::write(stale.join("TF"), "state").unwrap();
        let live = base.path().join(format!("fleetlayer-secrets-{}-1", std::process::id()));
        std::fs::create_dir(&live).unwrap();
        let link = base.path().join(format!("fleetlayer-secrets-{gone}-2"));
        std::os::unix::fs::symlink(&live, &link).unwrap();
        sweep_value_files(base.path());
        assert!(!stale.exists(), "the dead run's folder goes");
        assert!(live.exists(), "a running one's stays");
        assert!(std::fs::symlink_metadata(&link).is_ok(), "a symlink is never followed or removed");
        let files = ValueFiles::new().unwrap();
        assert!(files.write("../x", "v").is_err() && files.write("/etc/x", "v").is_err());
    }

    #[test]
    fn ask_grants_and_reference_sets() {
        let readings = serde_json::json!([
            {"node": "secrets", "data": {"source": "1password", "role": "infra", "nodes": ["mac", "agents"],
                "items": [{"ref": "op://infra/db/password", "access": "ask"}, {"ref": "op://gh/bot/token", "access": "read"}]}},
            {"node": "other", "data": {"source": "1password", "role": "x", "nodes": ["elsewhere"],
                "items": [{"ref": "op://infra/k/v", "access": "ask"}]}}
        ]);
        let s = ask_sources(&readings, "mac");
        assert_eq!(s.len(), 1);
        assert_eq!(s["op://infra/db/password"], "secrets");
        let a = reference_set(&["op://b/i/f".into(), "op://a/i/f".into()]);
        assert_eq!(
            a,
            reference_set(&["op://a/i/f".into(), "op://b/i/f".into(), "op://a/i/f".into()]),
            "order, repeats"
        );
        assert_eq!(a.len(), 64);
        let values: BTreeMap<String, String> = [("op://gh/bot/token".to_string(), "x".to_string())].into();
        let env = vec![("A".into(), "op://gh/bot/token".into()), ("B".into(), " op://infra/db/password".into())];
        assert_eq!(undelivered(&env, &values), ["op://infra/db/password"]);
        assert_eq!(parse_wait("10m").unwrap().as_secs(), 600);
        assert!(parse_wait("soon").is_err());
    }

    #[test]
    fn live_transcripts_are_refused() {
        let d = tempfile::tempdir().unwrap();
        let live = d.path().join(".claude/projects/p");
        std::fs::create_dir_all(&live).unwrap();
        assert!(live_folders(d.path()).iter().any(|l| live.starts_with(l)));
    }

    #[test]
    fn unpin_finds_the_bundle_in_any_plugins_pins() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join(".local/state/fleetlayer/ai-auth/sources.json");
        fleetlayer_secrets::pin::check(&file, "ai-auth/tokens", "laptop", None, 1, &Default::default()).unwrap();
        assert_eq!(pin_files(home.path()), std::slice::from_ref(&file));
        assert_eq!(unpin(home.path(), Some("cookies/x")).unwrap(), 1, "not pinned anywhere");
        assert_eq!(unpin(home.path(), Some("ai-auth/tokens")).unwrap(), 0);
        assert!(fleetlayer_secrets::pin::list(&file).is_empty());
        assert_eq!(unpin(home.path(), None).unwrap(), 0, "listing");
    }

    #[test]
    fn openbao_config_binds_the_node_and_keeps_ask_items_off_its_policy() {
        let cfg = |read: &[&str], kv: &str| {
            let read: Vec<String> = read.iter().map(|r| r.to_string()).collect();
            super::openbao_config(
                "agents",
                "t_123",
                "https://signin.example.com/",
                &read,
                kv,
                "secret-ask",
                "fleetlayer",
                &["10.0.0.5/32".into()],
            )
        };
        let out = cfg(&["*"], "secret").unwrap();
        assert!(out.contains("jwks_url='https://signin.example.com/workload/jwks'"), "{out}");
        assert!(out.contains(r#""bound_subject": "t_123/node/agents""#), "{out}");
        assert!(out.contains(r#""openbao-workload""#));
        assert!(out.contains(r#""token_use": "workload""#));
        assert!(out.contains(r#"path "secret/data/*" { capabilities = ["read"] }"#));
        assert!(!out.contains("secret-ask/data"), "a plain policy never names the ask mount: {out}");
        assert!(
            out.contains(
                r#""token_bound_cidrs": [
    "10.0.0.5/32"
  ]"#
            ),
            "{out}"
        );
        assert!(cfg(&["*"], "secret-ask").is_err(), "the ask mount can't be the plain one");
        let bad = |node: &str, issuer: &str, read: &[String]| {
            super::openbao_config(node, "t", issuer, read, "secret", "secret-ask", "fleetlayer", &[]).is_err()
        };
        assert!(bad("a b", "https://x", &[]));
        assert!(bad("a", "http://x", &[]));
        assert!(bad("a", "https://u@evil.com", &[]));
        assert!(bad("a", "https://x'; rm -rf ~", &[]));
        assert!(bad("a", "https://x", &["../x".into()]));
    }
}
