//! fleetlayer-cells: many control planes on one Kubernetes cluster, one cell each. See docs/cells.md.

mod config;
mod crd;
mod creds;
mod deletion;
mod failover;
mod init;
mod key_log_pool;
mod plan;
mod policy;
mod provision;
mod purge;
mod reconcile;
mod render;
mod rollout;
mod s3;
mod support;
mod witnesses;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use base64::Engine;
use clap::{Parser, Subcommand};
use k8s_openapi::api::core::v1::Namespace;
use kube::api::{Api, DeleteParams, ListParams, Patch, PatchParams};
use kube::{Client, ResourceExt};
use serde_json::json;

use crate::config::{Config, namespace};
use crate::crd::Cell;

#[derive(Parser)]
#[command(name = "fleetlayer-cells", version = fleetlayer_protocol::build::VERSION_LINE, about = "Run many Fleetlayer control planes on one Kubernetes cluster: one cell each, started only from approved templates")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the manager: reconcile every Cell, check each one's health, push heartbeats.
    Serve {
        #[arg(long, env = "FLEETLAYER_CELLS_CONFIG", default_value = "/etc/fleetlayer-cells/config.yaml")]
        config: PathBuf,
    },
    /// Print everything that installs the manager (the Cell resource, its rights, the admission policies and their
    /// parameters, its settings and Deployment), for `kubectl apply -f -` by the cluster's administrator.
    Install {
        #[arg(long)]
        config: PathBuf,
        /// The manager's image (the cells image), by digest.
        #[arg(long)]
        image: String,
    },
    /// Print only the admission policy's parameters: apply them after adding or removing a release, before the
    /// manager's settings name it.
    Policy {
        #[arg(long)]
        config: PathBuf,
    },
    /// Make a cell, with your own credentials (which the manager never has): its namespace, the manager's access to
    /// it, its secrets (where its database streams to and with which keys, from the settings' `replica:`) and the Cell.
    Create {
        name: String,
        /// The manager's settings: the replica's endpoint and bucket come from here.
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        release: String,
        /// The node its volume goes on. Default: wherever the scheduler puts it first.
        #[arg(long)]
        node: Option<String>,
        /// The volume's size, when not the manager's default.
        #[arg(long)]
        storage: Option<String>,
        /// A file holding the access key ID cells' credentials are made from: the cells' shared key (`static`), or
        /// R2's parent key (`r2`, which makes the cell its own credentials, limited to its prefix).
        #[arg(long)]
        replica_key_id_file: PathBuf,
        /// A file holding its secret access key.
        #[arg(long)]
        replica_secret_file: PathBuf,
        /// The replica's encryption key (SSE-C, 32 bytes, base64): read from this file if it exists, otherwise made
        /// and written there (mode 0600). Keep it outside the cluster: without it the replica can't be read, and it
        /// goes with the cell's namespace.
        #[arg(long)]
        sse_key_file: PathBuf,
    },
    /// Run the provisioner: make cells on requests signed by an account service's key (the settings'
    /// `provisioner:`), and renew cells' storage credentials before they run out.
    Provision {
        #[arg(long, env = "FLEETLAYER_CELLS_CONFIG", default_value = "/etc/fleetlayer-cells/config.yaml")]
        config: PathBuf,
    },
    /// Unfreeze the provisioner's key log pool once the leak that froze it is dealt with: at its next renewal pass it
    /// starts a fresh set of keys and hands them out again. Run it where the provisioner runs (its volume).
    KeyLogPoolUnfreeze {
        #[arg(long, env = "FLEETLAYER_CELLS_CONFIG", default_value = "/etc/fleetlayer-cells/config.yaml")]
        config: PathBuf,
    },
    /// Run the purger: delete what's left of cells deleted through the provisioner once their time has come (the
    /// settings' `purger:`).
    Purge {
        #[arg(long, env = "FLEETLAYER_CELLS_CONFIG", default_value = "/etc/fleetlayer-cells/config.yaml")]
        config: PathBuf,
        /// One pass, then exit (failing if anything couldn't go on): for tests.
        #[arg(long)]
        once: bool,
    },
    /// Send one signed request to a provisioner, as an account service would: for trying it out and for tests.
    Request {
        /// GET, POST or DELETE.
        method: String,
        /// The full URL (`http://provisioner.fleetlayer-cells.svc:7701/v1/cells`).
        url: String,
        /// The key's ID in the provisioner's settings.
        #[arg(long)]
        key_id: String,
        /// A file holding the signing key's seed (base64), as `new-request-key` prints it.
        #[arg(long)]
        key_file: PathBuf,
        /// The JSON body.
        #[arg(long)]
        body: Option<String>,
    },
    /// Make a key for signing requests to a provisioner: writes its seed to the file (mode 0600) and prints the
    /// public key for the provisioner's settings.
    NewRequestKey { file: PathBuf },
    /// Renew every cell's storage credentials that run out soon, now (what the provisioner does on its own).
    Renew {
        #[arg(long)]
        config: PathBuf,
        /// The parent key's ID and secret, in two files.
        #[arg(long)]
        replica_key_id_file: PathBuf,
        #[arg(long)]
        replica_secret_file: PathBuf,
    },
    /// The AWS SDK's credential process in a cell's pod: prints the credentials in the mounted Secret. Not for people.
    #[command(hide = true)]
    S3Credentials {
        #[arg(long, default_value = render::REPLICA_DIR)]
        dir: PathBuf,
    },
    /// Mint one cell's storage credentials from the parent key and print them as the credential process does, for
    /// checking a store's scoping (scripts/cells-r2-check). Touches no cluster.
    #[command(hide = true)]
    MintCredentials {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        replica_key_id_file: PathBuf,
        #[arg(long)]
        replica_secret_file: PathBuf,
        cell: String,
    },
    /// List the cells.
    List,
    /// Show one cell's spec and status.
    Show { name: String },
    /// Move a cell's volume to another node: it stops, and starts there from its replica.
    Move {
        name: String,
        #[arg(long)]
        to: String,
    },
    /// Restore a cell from its replica on a new volume now, without waiting for its pod to stop: for a lost node.
    Failover {
        name: String,
        /// The node to restore it on. Default: wherever the scheduler puts it.
        #[arg(long)]
        to: Option<String>,
    },
    /// Go back to the release before the last upgrade, with the database as it was just before it (writes since are
    /// lost).
    Rollback {
        name: String,
        /// Say yes, having read how old the restore point is.
        #[arg(long)]
        yes: bool,
    },
    /// Stop a cell's pod, keeping its volume and replica.
    Suspend { name: String },
    /// Start a suspended cell again.
    Resume { name: String },
    /// Delete a cell: its namespace, volume and secrets, with your own credentials (the manager can't). Its replica stays
    /// in its bucket, readable with the encryption key you kept.
    Delete {
        name: String,
        /// Say yes: this can't be undone from the cluster.
        #[arg(long)]
        yes: bool,
    },
    /// Move cells to a release in waves, each wave health-checked; stop at the first cell that fails (the manager
    /// has rolled that one back).
    Rollout {
        release: String,
        /// Each wave as a count or a share of the cells to upgrade, cumulative.
        #[arg(long, default_value = "1,10%,50%,100%")]
        waves: String,
        /// Only these cells.
        #[arg(long = "cell")]
        cells: Vec<String>,
        /// Seconds to wait for one wave.
        #[arg(long, default_value_t = 900)]
        wave_timeout: u64,
    },
    /// Print the pod a cell's template makes, for checking it against the admission policy
    /// (`kubectl create --dry-run=server -f -`).
    RenderPod {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        cell: String,
        #[arg(long)]
        release: String,
        /// Which pod: `control` or `signer` (the signer needs a node image in the release).
        #[arg(long, default_value = "control")]
        template: String,
    },
    /// Print the TCP route `create` makes for a cell (with `tls:` in the settings), for checking it against the
    /// admission policy (`kubectl create --dry-run=server -f -`).
    RenderRoute {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        cell: String,
    },
    /// The restore step in a cell's pod (its init container). Not for people.
    #[command(hide = true)]
    CellInit {
        #[arg(long, default_value = render::CELL_DIR)]
        cell_dir: PathBuf,
        #[arg(long, default_value = render::REPLICA_DIR)]
        replica_dir: PathBuf,
        #[arg(long, default_value = "/data")]
        data_dir: PathBuf,
        #[arg(long, default_value = "/tmp")]
        scratch_dir: PathBuf,
        /// Write control's settings here (a cell with a signer).
        #[arg(long)]
        control_config: Option<PathBuf>,
    },
    /// The plane signer pod's first step: put its join token where its node trades it for its own token. Not for
    /// people.
    #[command(hide = true)]
    SignerInit {
        #[arg(long, default_value = render::SIGNER_SECRET_DIR)]
        secret_dir: PathBuf,
        #[arg(long, default_value = render::SIGNER_HOME)]
        home: PathBuf,
        #[arg(long, default_value = render::SIGNER_NODE_CONFIG_PATH)]
        node_config: PathBuf,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    if let Some(code) = as_sh() {
        std::process::exit(code);
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("FLEETLAYER_LOG").unwrap_or_else(|_| "info,kube=warn".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    match Cli::parse().cmd {
        Cmd::Serve { config } => serve(Config::load(&config)?).await,
        Cmd::Install { config, image } => {
            let text = std::fs::read_to_string(&config)?;
            let c = Config::load(&config)?;
            print_docs(&policy::install(&c, &text, &image)?)
        }
        Cmd::Policy { config } => print_docs(&[policy::params(&Config::load(&config)?)]),
        Cmd::RenderPod { config, cell, release, template } => {
            let c = Config::load(&config)?;
            config::check_cell_name(&cell)?;
            let status = crd::CellStatus { release, generation: 1, volume: 1, ..Default::default() };
            let r = render::render(&cell, &status, None, 1, &c)?;
            let deployment = match template.as_str() {
                "control" => r.deployment,
                "signer" => r.signer.context("the release has no node image, so no signer")?.deployment,
                "dashboard" => r.dashboard.context("the release has no dashboard image, so no dashboard")?.deployment,
                other => anyhow::bail!("no pod template {other:?}: control, signer or dashboard"),
            };
            let tpl = deployment.spec.context("deployment has a spec")?.template;
            let mut meta = tpl.metadata.unwrap_or_default();
            meta.name = Some(format!("{template}-check"));
            meta.namespace = Some(namespace(&cell));
            print_docs(&[json!({ "apiVersion": "v1", "kind": "Pod", "metadata": meta, "spec": tpl.spec })])
        }
        Cmd::RenderRoute { config, cell } => {
            let c = Config::load(&config)?;
            config::check_cell_name(&cell)?;
            let tls = c.tls.as_ref().context("the settings have no tls:, so cells have no route")?;
            print_docs(&[render::route_object(&cell, tls)])
        }
        Cmd::CellInit { cell_dir, replica_dir, data_dir, scratch_dir, control_config } => init::run(&init::Paths {
            cell_dir: &cell_dir,
            replica_dir: &replica_dir,
            data_dir: &data_dir,
            scratch_dir: &scratch_dir,
            control_config: control_config.as_deref(),
        }),
        Cmd::SignerInit { secret_dir, home, node_config } => init::signer_init(&secret_dir, &home, &node_config),
        Cmd::Provision { config } => provision::serve(Config::load(&config)?).await,
        Cmd::Purge { config, once } => purge::run(Config::load(&config)?, once).await,
        Cmd::KeyLogPoolUnfreeze { config } => {
            let c = Config::load(&config)?;
            let p = c.provisioner.context("the settings have no provisioner: section")?;
            anyhow::ensure!(p.key_log_pool.is_some(), "the provisioner has no key_log_pool");
            let dir = std::path::Path::new(&p.log).parent().unwrap_or(std::path::Path::new("/data")).to_path_buf();
            key_log_pool::ask_unfreeze(&dir)?;
            println!("the provisioner unfreezes its key log pool at its next renewal pass, with a fresh set of keys");
            Ok(())
        }
        Cmd::Request { method, url, key_id, key_file, body } => {
            provision::request(&url, &method.to_ascii_uppercase(), &key_id, &key_file, body).await
        }
        Cmd::NewRequestKey { file } => {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let (seed, public) = provision::new_key();
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&file)
                .with_context(|| format!("writing {} (it mustn't exist yet)", file.display()))?;
            writeln!(f, "{seed}")?;
            f.sync_all()?;
            println!("{public}");
            Ok(())
        }
        Cmd::S3Credentials { dir } => {
            println!("{}", creds::Credentials::read(&dir)?.process_json());
            Ok(())
        }
        Cmd::MintCredentials { config, replica_key_id_file, replica_secret_file, cell } => {
            let config = Config::load(&config)?;
            config::check_cell_name(&cell)?;
            let key = creds::Key::read(&replica_key_id_file, &replica_secret_file)?;
            let r = &config.replica;
            let c = creds::mint(
                &r.credentials,
                &key,
                creds::endpoint_host(&r.endpoint)?,
                &config.bucket(&cell),
                &config.prefix(&cell),
                jiff::Timestamp::now(),
            )?;
            println!("{}", c.process_json());
            Ok(())
        }
        cmd => admin(cmd).await,
    }
}

/// The image has no shell, but the AWS SDK runs its `credential_process` through `sh -c`. So `fleetlayer-cells` is
/// also installed as `sh`, and as `sh` it runs exactly one command, `fleetlayer-cells s3-credentials`, and refuses
/// anything else: it isn't a shell.
fn as_sh() -> Option<i32> {
    let mut args = std::env::args();
    let argv0 = args.next()?;
    if std::path::Path::new(&argv0).file_name()? != "sh" {
        return None;
    }
    let rest: Vec<String> = args.collect();
    if rest.len() == 2 && rest[0] == "-c" && rest[1].trim() == "fleetlayer-cells s3-credentials" {
        return Some(match creds::Credentials::read(std::path::Path::new(render::REPLICA_DIR)) {
            Ok(c) => {
                println!("{}", c.process_json());
                0
            }
            Err(e) => {
                eprintln!("fleetlayer-cells: {e:#}");
                1
            }
        });
    }
    eprintln!("this image has no shell: `sh` here runs only the AWS SDK's credential process");
    Some(127)
}

fn print_docs(docs: &[serde_json::Value]) -> anyhow::Result<()> {
    for d in docs {
        println!("---\n{}", yaml_serde::to_string(d)?.trim_end());
    }
    Ok(())
}

async fn serve(config: Config) -> anyhow::Result<()> {
    let client = Client::try_default().await.context("connecting to the cluster")?;
    let heartbeat_token = match config.heartbeat.as_ref().and_then(|h| h.token_file.as_ref()) {
        Some(f) => Some(std::fs::read_to_string(f).with_context(|| format!("reading {f}"))?.trim().to_string()),
        None => None,
    };
    let listen = config.listen.clone();
    let ctx = Arc::new(reconcile::Ctx {
        client,
        config,
        http: reqwest::Client::builder().build()?,
        heartbeat_token,
        checked: Mutex::new(BTreeMap::new()),
    });
    let health = Arc::new(Mutex::new(reconcile::ManagerHealth::default()));
    let started = Instant::now();
    let interval = ctx.config.health.interval();

    let h = health.clone();
    let app = axum::Router::new()
        .route(
            "/healthz",
            axum::routing::get(move || {
                let h = h.clone();
                async move {
                    let h = h.lock().expect("health lock");
                    // Before the first full check, the manager is healthy while it's young.
                    let fresh = h.at.is_some_and(|t| t.elapsed() < interval * 3);
                    let ok = (h.ok && fresh) || (h.at.is_none() && started.elapsed() < interval * 3);
                    let body = axum::Json(json!({ "ok": ok, "problem": h.problem }));
                    let code =
                        if ok { axum::http::StatusCode::OK } else { axum::http::StatusCode::SERVICE_UNAVAILABLE };
                    (code, body)
                }
            }),
        )
        .route("/livez", axum::routing::get(|| async { "ok" }))
        .layer(axum::middleware::from_fn(fleetlayer_web::style_errors));
    let listener = tokio::net::TcpListener::bind(&listen).await.with_context(|| format!("listening on {listen}"))?;
    tracing::info!("fleetlayer-cells manager; health on {listen}");
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            tracing::error!("health server stopped: {e}");
        }
    });
    tokio::spawn(reconcile::watch_nodes(ctx.clone(), health.clone()));
    tokio::spawn(reconcile::watch_health(ctx.clone(), health));
    reconcile::run(ctx).await
}

async fn admin(cmd: Cmd) -> anyhow::Result<()> {
    let client = Client::try_default().await.context("connecting to the cluster (your kubeconfig)")?;
    let cells: Api<Cell> = Api::all(client.clone());
    match cmd {
        Cmd::Create {
            name,
            config,
            release,
            node,
            storage,
            replica_key_id_file,
            replica_secret_file,
            sse_key_file,
        } => {
            let config = Config::load(&config)?;
            config::check_cell_name(&name)?;
            if config.release(&release).is_none() {
                bail!("release {release} isn't one of the settings' approved releases");
            }
            let ns = namespace(&name);
            let namespaces: Api<Namespace> = Api::all(client.clone());
            if cells.get_opt(&name).await?.is_some() || namespaces.get_opt(&ns).await?.is_some() {
                bail!("cell {name} or its namespace {ns} exists already: delete it first, or pick another name");
            }
            let key = creds::Key::read(&replica_key_id_file, &replica_secret_file)?;
            let sse_key = sse_key(&sse_key_file)?;
            let new = provision::NewCell {
                name: name.clone(),
                release,
                node,
                storage,
                plane: None,
                standing_code: true,
                key_log_secret: None,
                key_log_check: None,
            };
            if config.replica.credentials.renew_hours().is_none() {
                eprintln!(
                    "note: with static credentials this cell gets the key you gave, which can reach every cell's \
                     replica made with it: fine for one team's cells"
                );
            }
            let setup_code = match provision::create_cell(&client, &config, &key, &new, Some(sse_key)).await {
                Ok(c) => c.setup_code,
                Err(provision::CreateError::Taken(why)) => bail!("{why}"),
                Err(provision::CreateError::Other(e)) => return Err(e),
            };
            println!(
                "cell {name} created, streaming to {}/{}; `fleetlayer-cells show {name}` follows it starting",
                config.bucket(&name),
                config.prefix(&name)
            );
            if let Some(code) = setup_code {
                // Shown once: only its hash is kept. Its owner's app sets the plane up with it.
                println!("setup code for its owner (shown once): {code}");
            }
        }
        Cmd::Renew { config, replica_key_id_file, replica_secret_file } => {
            let config = Config::load(&config)?;
            let key = creds::Key::read(&replica_key_id_file, &replica_secret_file)?;
            let n = provision::renew(&client, &config, &key, None).await?;
            println!("renewed {n} cells' credentials");
        }
        Cmd::List => {
            let list = cells.list(&ListParams::default()).await?;
            println!("{:<24} {:<10} {:<12} {:<8} {:<16} {:>4}", "CELL", "RELEASE", "PHASE", "HEALTHY", "NODE", "GEN");
            for c in list {
                let s = c.status.clone().unwrap_or_default();
                println!(
                    "{:<24} {:<10} {:<12} {:<8} {:<16} {:>4}",
                    c.name_any(),
                    s.release,
                    format!("{:?}", s.phase),
                    s.healthy,
                    s.node.unwrap_or_default(),
                    s.generation
                );
            }
        }
        Cmd::Show { name } => {
            let c = cells.get(&name).await?;
            println!("{}", yaml_serde::to_string(&json!({ "spec": c.spec, "status": c.status }))?);
        }
        Cmd::Move { name, to } => patch_spec(&cells, &name, json!({ "node": to })).await?,
        Cmd::Failover { name, to } => {
            let c = cells.get(&name).await?;
            patch_spec(&cells, &name, json!({ "failover": c.spec.failover + 1, "node": to })).await?;
            println!("cell {name}: restoring from its replica on a new volume; older pods are deleted at once");
        }
        Cmd::Rollback { name, yes } => {
            let c = cells.get(&name).await?;
            let Some(prev) = c.status.as_ref().and_then(|s| s.previous.clone()) else {
                bail!(
                    "cell {name} has nothing to roll back to: no upgrade since it started, or it was rolled back already"
                );
            };
            let age = prev
                .at
                .parse::<jiff::Timestamp>()
                .map(|t| format!("{}h ago", jiff::Timestamp::now().duration_since(t).as_secs() / 3600))
                .unwrap_or_else(|_| "at an unknown time".into());
            if !yes {
                bail!(
                    "rolling cell {name} back restores {} as its database was when that upgrade started ({}, {age}): \
                     everything written since is lost. Run it again with --yes to go ahead",
                    prev.release,
                    prev.at
                );
            }
            patch_spec(&cells, &name, json!({ "rollback": c.spec.rollback + 1, "release": prev.release })).await?;
            println!(
                "cell {name}: going back to {} from generation {}'s replica ({age})",
                prev.release, prev.generation
            );
        }
        Cmd::Suspend { name } => patch_spec(&cells, &name, json!({ "suspended": true })).await?,
        Cmd::Resume { name } => patch_spec(&cells, &name, json!({ "suspended": false })).await?,
        Cmd::Delete { name, yes } => {
            if !yes {
                bail!("deleting cell {name} deletes its namespace, volume and secrets: run it again with --yes");
            }
            let namespaces: Api<Namespace> = Api::all(client.clone());
            match namespaces.delete(&namespace(&name), &DeleteParams::default()).await {
                Ok(_) => {}
                Err(kube::Error::Api(e)) if e.code == 404 => {}
                Err(e) => return Err(e.into()),
            }
            match cells.delete(&name, &DeleteParams::default()).await {
                Ok(_) => {}
                Err(kube::Error::Api(e)) if e.code == 404 => {}
                Err(e) => return Err(e.into()),
            }
            println!("cell {name} deleted; its replica stays in the bucket, readable with the encryption key you kept");
        }
        Cmd::Rollout { release, waves, cells: only, wave_timeout } => {
            run_rollout(&cells, &release, &waves, &only, Duration::from_secs(wave_timeout)).await?
        }
        Cmd::Serve { .. }
        | Cmd::Install { .. }
        | Cmd::Policy { .. }
        | Cmd::RenderPod { .. }
        | Cmd::RenderRoute { .. }
        | Cmd::CellInit { .. }
        | Cmd::SignerInit { .. }
        | Cmd::Provision { .. }
        | Cmd::Purge { .. }
        | Cmd::KeyLogPoolUnfreeze { .. }
        | Cmd::Request { .. }
        | Cmd::NewRequestKey { .. }
        | Cmd::S3Credentials { .. }
        | Cmd::MintCredentials { .. } => {
            unreachable!("handled in main")
        }
    }
    Ok(())
}

async fn patch_spec(cells: &Api<Cell>, name: &str, spec: serde_json::Value) -> anyhow::Result<()> {
    cells
        .patch(name, &PatchParams::default(), &Patch::Merge(json!({ "spec": spec })))
        .await
        .with_context(|| format!("changing cell {name}"))?;
    Ok(())
}

/// The replica's encryption key: the file's, or a new one written there (0600) for the administrator to keep.
fn sse_key(path: &PathBuf) -> anyhow::Result<String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if path.exists() {
        let key =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?.trim().to_string();
        let raw = base64::engine::general_purpose::STANDARD
            .decode(&key)
            .with_context(|| format!("{} isn't base64", path.display()))?;
        anyhow::ensure!(raw.len() == 32, "{} holds {} bytes; an SSE-C key is 32", path.display(), raw.len());
        return Ok(key);
    }
    let key = base64::engine::general_purpose::STANDARD.encode(provision::random_bytes(32));
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("writing {}", path.display()))?;
    writeln!(f, "{key}")?;
    f.sync_all()?;
    eprintln!("wrote a new replica encryption key to {}: keep it outside the cluster", path.display());
    Ok(key)
}

async fn run_rollout(
    cells: &Api<Cell>,
    release: &str,
    waves: &str,
    only: &[String],
    wave_timeout: Duration,
) -> anyhow::Result<()> {
    let waves = rollout::parse_waves(waves)?;
    let mut todo: Vec<Cell> = cells
        .list(&ListParams::default())
        .await?
        .items
        .into_iter()
        .filter(|c| only.is_empty() || only.contains(&c.name_any()))
        .filter(|c| c.status.as_ref().is_none_or(|s| s.release != release) || c.spec.release != release)
        .collect();
    todo.sort_by_key(|c| (!c.labels().contains_key("fleetlayer.dev/canary"), c.name_any()));
    if todo.is_empty() {
        println!("every cell is on {release} already");
        return Ok(());
    }
    let ends = rollout::wave_ends(&waves, todo.len());
    let mut start = 0;
    for (i, end) in ends.iter().enumerate() {
        let wave: Vec<String> = todo[start..*end].iter().map(|c| c.name_any()).collect();
        println!("wave {} of {}: {}", i + 1, ends.len(), wave.join(", "));
        for name in &wave {
            patch_spec(cells, name, json!({ "release": release })).await?;
        }
        let deadline = Instant::now() + wave_timeout;
        let mut waiting: Vec<String> = wave.clone();
        while !waiting.is_empty() {
            let mut still = Vec::new();
            for name in &waiting {
                let c = cells.get(name).await?;
                match rollout::outcome(c.status.as_ref(), release) {
                    rollout::Outcome::Done => println!("  {name}: healthy on {release}"),
                    rollout::Outcome::Failed(why) => {
                        bail!(
                            "{name} failed on {release} and was rolled back: {why}. The rollout stops here; cells \
                             already on {release} stay there"
                        )
                    }
                    rollout::Outcome::Waiting => still.push(name.clone()),
                }
            }
            waiting = still;
            if !waiting.is_empty() {
                if Instant::now() > deadline {
                    bail!(
                        "wave {} didn't finish within {}s: still waiting on {}",
                        i + 1,
                        wave_timeout.as_secs(),
                        waiting.join(", ")
                    );
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
        start = *end;
    }
    println!("every cell is on {release}");
    Ok(())
}
