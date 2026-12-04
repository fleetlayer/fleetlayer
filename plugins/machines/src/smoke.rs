//! `fleetlayer-machines smoke`: one real round trip at the provider, with no control plane and no node. For each disk
//! size it makes a server the way a create does (the same cloud-init, the host key pinned from the first connection,
//! the box's own key swapped in), fills that much of its disk with random data, powers it off, snapshots it, deletes
//! it, makes a server from the snapshot the way a resume does, and checks over SSH, against the key pinned before the
//! pause, that the box and its data came back. Then it deletes everything. It prints how long each step took, so
//! profiles' snapshot times can be guessed from real numbers.
//!
//! Everything it makes carries a fleet label of its own (`smoke-<random>`), and it deletes every server, snapshot,
//! SSH key and firewall with that label at the end, whether the run passed or not.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::boxes;
use crate::provider::{self, ImageStatus, Provider, ServerSpec, ServerStatus};
use crate::transport::{ADMIN, BoxAddr, Ssh, Transport};

pub struct Options {
    pub token_file: PathBuf,
    pub server_type: String,
    pub location: String,
    pub image: String,
    pub sizes_gb: Vec<u64>,
}

/// One size's timings, in seconds.
#[derive(Debug, Default, serde::Serialize)]
struct Round {
    gb: u64,
    create_secs: u64,
    fill_secs: u64,
    snapshot_secs: u64,
    snapshot_gb: f64,
    resume_secs: u64,
    host_key_kept: bool,
    data_kept: bool,
    error: Option<String>,
}

const USER: &str = "agent";

pub async fn run(o: Options) -> anyhow::Result<()> {
    let token = crate::engine::read_token(&o.token_file).map_err(anyhow::Error::msg)?;
    let prov = crate::hetzner::Hetzner::new(token);
    let dir = tempfile::Builder::new().prefix("fl-machines-smoke-").tempdir()?;
    let key = dir.path().join("admin");
    let out = tokio::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "fleetlayer-machines-smoke", "-f"])
        .arg(&key)
        .output()
        .await?;
    anyhow::ensure!(out.status.success(), "ssh-keygen: {}", String::from_utf8_lossy(&out.stderr));
    let public = std::fs::read_to_string(key.with_extension("pub"))?.trim().to_string();
    let fleet = format!("smoke-{:08x}", rand_u32());
    eprintln!("smoke run {fleet}: {} in {}, from {}", o.server_type, o.location, o.image);
    let info = prov.server_type(&o.server_type).await?;
    anyhow::ensure!(
        info.available.contains(&o.location),
        "{} can't be ordered in {} now (it can in: {})",
        o.server_type,
        o.location,
        info.available.join(", ")
    );
    let ssh = Ssh { key: key.clone(), admin: ADMIN.into() };
    let mut rounds = Vec::new();
    for &gb in &o.sizes_gb {
        let mut r = Round { gb, ..Round::default() };
        if let Err(e) = round(&prov, &ssh, &o, &fleet, &public, dir.path(), &mut r).await {
            eprintln!("{gb} GB: {e}");
            r.error = Some(e.to_string());
        }
        // Each size's server and snapshot go before the next size starts, so at most one of each bills at a time.
        clean(&prov, &provider::machine_labels(&fleet, &format!("m{gb}"), "smoke")).await;
        rounds.push(r);
    }
    clean(&prov, &provider::fleet_labels(&fleet)).await;
    println!(
        "{:>5}  {:>7}  {:>6}  {:>9}  {:>8}  {:>7}  {:>8}  {:>5}",
        "disk", "create", "fill", "snapshot", "size", "resume", "host key", "data"
    );
    for r in &rounds {
        println!(
            "{:>3}GB  {:>6}s  {:>5}s  {:>8}s  {:>5.1} GB  {:>6}s  {:>8}  {:>5}{}",
            r.gb,
            r.create_secs,
            r.fill_secs,
            r.snapshot_secs,
            r.snapshot_gb,
            r.resume_secs,
            if r.host_key_kept { "kept" } else { "-" },
            if r.data_kept { "kept" } else { "-" },
            r.error.as_ref().map(|e| format!("  failed: {e}")).unwrap_or_default()
        );
    }
    println!("{}", serde_json::to_string(&rounds)?);
    anyhow::ensure!(rounds.iter().all(|r| r.error.is_none()), "the smoke run failed");
    Ok(())
}

async fn round(
    prov: &dyn Provider,
    ssh: &Ssh,
    o: &Options,
    fleet: &str,
    public: &str,
    dir: &Path,
    r: &mut Round,
) -> anyhow::Result<()> {
    let name = format!("{fleet}-{}gb", r.gb);
    let labels = provider::machine_labels(fleet, &format!("m{}", r.gb), "smoke");
    let fleet_labels = provider::fleet_labels(fleet);
    let ssh_key = prov.ensure_ssh_key(&format!("fleetlayer-{fleet}"), public, &fleet_labels).await?;
    let firewall = prov.ensure_firewall(&format!("fleetlayer-{fleet}"), &fleet_labels).await?;
    let known_hosts = dir.join(format!("known_hosts-{}", r.gb));
    let spec = |image: String, user_data: Option<String>| ServerSpec {
        name: name.clone(),
        server_type: o.server_type.clone(),
        location: o.location.clone(),
        image,
        labels: labels.clone(),
        user_data,
        ssh_key: Some(ssh_key.clone()),
        firewall: Some(firewall.clone()),
        ipv4: true,
        ipv6: true,
    };

    // Create, as a create does.
    let t = Instant::now();
    let (host_private, host_public) = boxes::ssh_keypair(&name).await?;
    let ud = boxes::cloud_init(USER, public, &host_private, &host_public, false);
    let sv = prov.create(&spec(o.image.clone(), Some(ud))).await?;
    let addr = running(prov, &sv.id).await?;
    std::fs::write(&known_hosts, format!("{addr} {host_public}\n"))?;
    let to = BoxAddr { host: addr.clone(), known_hosts: known_hosts.clone(), user: USER.into() };
    reachable(ssh, &to).await?;
    let o2 = ssh.run(&to, boxes::NEW_HOST_KEY, b"", Duration::from_secs(60)).await.map_err(anyhow::Error::msg)?;
    anyhow::ensure!(o2.ok(), "making the box's own host key: {}", o2.why());
    let own = o2.stdout.lines().next().unwrap_or("").trim().to_string();
    anyhow::ensure!(own.starts_with("ssh-ed25519 "), "the box's new host key wasn't readable");
    std::fs::write(&known_hosts, format!("{addr} {host_public}\n{addr} {own}\n"))?;
    let o2 = ssh.run(&to, boxes::SWAP_HOST_KEY, b"", Duration::from_secs(60)).await.map_err(anyhow::Error::msg)?;
    anyhow::ensure!(o2.ok(), "swapping the host key: {}", o2.why());
    std::fs::write(&known_hosts, format!("{addr} {own}\n"))?;
    tokio::time::sleep(Duration::from_secs(2)).await;
    reachable(ssh, &to).await?;
    r.create_secs = t.elapsed().as_secs();
    eprintln!("{} GB: created and reachable with its own host key in {}s", r.gb, r.create_secs);

    // Fill the disk with data that doesn't compress, and keep a fingerprint to check after the resume.
    let t = Instant::now();
    let fill = format!(
        "$FL_ROOT dd if=/dev/urandom of=/var/tmp/fill bs=1M count={} status=none\n\
         $FL_ROOT head -c 1048576 /dev/urandom | $FL_ROOT tee /var/tmp/marker >/dev/null\n\
         sync\n$FL_ROOT fstrim -a >/dev/null 2>&1 || true\n$FL_ROOT sha256sum /var/tmp/marker | cut -d' ' -f1",
        r.gb * 1024
    );
    let o2 = ssh.run(&to, &fill, b"", Duration::from_secs(3600)).await.map_err(anyhow::Error::msg)?;
    anyhow::ensure!(o2.ok(), "filling the disk: {}", o2.why());
    let marker = o2.stdout.trim().to_string();
    r.fill_secs = t.elapsed().as_secs();
    eprintln!("{} GB: filled in {}s", r.gb, r.fill_secs);

    // Pause: power off, snapshot, delete.
    let t = Instant::now();
    prov.power_off(&sv.id).await?;
    let img = prov.snapshot(&sv.id, &format!("fleetlayer smoke {name}"), &labels).await?;
    let deadline = Instant::now() + Duration::from_secs(7200);
    let image = loop {
        match prov.image(&img.id).await? {
            Some(i) if i.status == ImageStatus::Available => break i,
            Some(i) if i.status == ImageStatus::Creating => {}
            _ => anyhow::bail!("snapshot {} failed", img.id),
        }
        anyhow::ensure!(Instant::now() < deadline, "snapshot {} took over two hours", img.id);
        tokio::time::sleep(Duration::from_secs(5)).await;
    };
    r.snapshot_secs = t.elapsed().as_secs();
    r.snapshot_gb = image.size_gb.unwrap_or(0.0);
    prov.delete(&sv.id).await?;
    eprintln!("{} GB: snapshot of {:.1} GB in {}s, server deleted", r.gb, r.snapshot_gb, r.snapshot_secs);

    // Resume: a server from the snapshot, reached with the host key pinned before the pause.
    let t = Instant::now();
    let sv = prov.create(&spec(image.id.clone(), None)).await?;
    let addr = running(prov, &sv.id).await?;
    std::fs::write(&known_hosts, format!("{addr} {own}\n"))?;
    let to = BoxAddr { host: addr, known_hosts, user: USER.into() };
    reachable(ssh, &to).await.map_err(|e| anyhow::anyhow!("after the resume (its host key changed?): {e}"))?;
    r.host_key_kept = true;
    r.resume_secs = t.elapsed().as_secs();
    let o2 = ssh
        .run(&to, "$FL_ROOT sha256sum /var/tmp/marker | cut -d' ' -f1", b"", Duration::from_secs(60))
        .await
        .map_err(anyhow::Error::msg)?;
    r.data_kept = o2.ok() && o2.stdout.trim() == marker;
    anyhow::ensure!(r.data_kept, "the data didn't come back: {}", o2.why());
    eprintln!("{} GB: resumed with the same host key and data in {}s", r.gb, r.resume_secs);
    Ok(())
}

/// Wait for a server to run, and give its address.
async fn running(prov: &dyn Provider, id: &str) -> anyhow::Result<String> {
    let deadline = Instant::now() + Duration::from_secs(600);
    loop {
        if let Some(sv) = prov.get(id).await?
            && sv.status == ServerStatus::Running
            && let Some(a) = sv.address()
        {
            return Ok(a.to_string());
        }
        anyhow::ensure!(Instant::now() < deadline, "server {id} didn't start within 10 minutes");
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

/// Wait until SSH lets us in with the pinned key and cloud-init has finished.
async fn reachable(ssh: &Ssh, to: &BoxAddr) -> anyhow::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(600);
    loop {
        match ssh.run(to, boxes::WAIT_BOOT, b"", Duration::from_secs(600)).await {
            Ok(o) if o.ok() => return Ok(()),
            Ok(o) => anyhow::bail!("the box didn't finish setting itself up: {}", o.why()),
            Err(e) if Instant::now() > deadline => anyhow::bail!("not reachable over SSH within 10 minutes: {e}"),
            Err(_) => tokio::time::sleep(Duration::from_secs(5)).await,
        }
    }
}

/// Delete every server, snapshot, SSH key and firewall carrying `labels`, saying what fails.
async fn clean(prov: &dyn Provider, labels: &provider::Labels) {
    if let Ok(servers) = prov.servers(labels).await {
        for s in servers {
            if let Err(e) = prov.delete(&s.id).await {
                eprintln!("couldn't delete server {}: {e} (delete it in the console)", s.id);
            }
        }
    }
    if let Ok(images) = prov.images(labels).await {
        for i in images {
            if let Err(e) = prov.delete_image(&i.id).await {
                eprintln!("couldn't delete snapshot {}: {e} (delete it in the console)", i.id);
            }
        }
    }
    if labels.contains_key(provider::MACHINE_LABEL) {
        return;
    }
    // A firewall can't go while a server being deleted still holds it.
    for _ in 0..12 {
        let Ok(rs) = prov.resources(labels).await else { return };
        if rs.is_empty() {
            return;
        }
        for r in &rs {
            let _ = prov.delete_resource(r).await;
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    eprintln!("some SSH keys or firewalls labelled {labels:?} are left: delete them in the console");
}

fn rand_u32() -> u32 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
    h.finish() as u32
}
