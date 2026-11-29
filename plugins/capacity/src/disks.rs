//! Local disks from `df -P -k -l` (the same on Linux and macOS), without the file systems that live in memory or
//! belong to containers and the system's own volumes.

use std::collections::HashSet;

use crate::model::Disk;

/// At most this many disks per machine, the fullest first.
pub const MAX_DISKS: usize = 12;

const PSEUDO: &[&str] =
    &["tmpfs", "devtmpfs", "udev", "overlay", "shm", "none", "efivarfs", "devfs", "map", "squashfs", "nsfs", "ramfs"];

const SKIP_UNDER: &[&str] = &[
    "/dev",
    "/proc",
    "/sys",
    "/run",
    "/snap",
    "/var/lib/docker",
    "/var/lib/kubelet",
    "/var/lib/rancher/k3s/agent/containerd",
    "/var/lib/containers",
    "/Library/Developer/CoreSimulator",
    "/private/var/vm",
];

fn under(mount: &str, dir: &str) -> bool {
    mount == dir || mount.strip_prefix(dir).is_some_and(|r| r.starts_with('/'))
}

/// Whether a mount is worth watching.
pub fn keep(device: &str, mount: &str) -> bool {
    let fs = device.split(['/', ' ']).next().unwrap_or(device);
    if PSEUDO.contains(&device) || PSEUDO.contains(&fs) {
        return false;
    }
    if SKIP_UNDER.iter().any(|d| under(mount, d)) {
        return false;
    }
    // macOS: the sealed system volume and the data volume share one container; the other system volumes (VM,
    // Preboot, Update, Hardware, xarts) aren't the person's to fill.
    if under(mount, "/System/Volumes") && mount != "/System/Volumes/Data" {
        return false;
    }
    // A Proxmox host mounts each LXC container's disk (`…/subvol-117-disk-0`) with the container's own quota: the
    // container's node reports it, and it says nothing about the host's room.
    let last = mount.rsplit('/').next().unwrap_or("");
    if let Some(rest) = last.strip_prefix("subvol-")
        && rest.contains("-disk-")
    {
        return false;
    }
    true
}

/// `Filesystem 1024-blocks Used Available Capacity Mounted on`; a mount point may hold spaces.
pub fn parse_df(s: &str, read_only: &HashSet<String>) -> Vec<Disk> {
    let mut out: Vec<Disk> = vec![];
    for l in s.lines().skip(1) {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() < 6 {
            continue;
        }
        let (Ok(total), Ok(avail)) = (f[1].parse::<u64>(), f[3].parse::<u64>()) else { continue };
        let mount = f[5..].join(" ");
        let device = f[0].to_string();
        if total == 0 || !keep(&device, &mount) || read_only.contains(&mount) {
            continue;
        }
        // One entry per device: bind mounts repeat it.
        if out.iter().any(|d| d.device == device) {
            continue;
        }
        // ZFS (and the like) datasets without a quota of their own each show their pool's room: one entry per pool.
        if !device.starts_with('/')
            && let Some((pool, _)) = device.split_once('/')
            && out
                .iter()
                .any(|d| d.device.split('/').next() == Some(pool) && d.avail == avail * 1024 && d.total == total * 1024)
        {
            continue;
        }
        out.push(Disk { mount, device, total: total * 1024, avail: avail * 1024 });
    }
    // macOS: "/" and "/System/Volumes/Data" are one container; keep the data volume, which is what fills.
    if out.iter().any(|d| d.mount == "/System/Volumes/Data") {
        out.retain(|d| d.mount != "/");
    }
    out.sort_by(|a, b| a.free_pct().total_cmp(&b.free_pct()));
    out.truncate(MAX_DISKS);
    out
}

/// Mount points that are read-only, or of a file system that always is (squashfs, iso9660, udf), from
/// `/proc/mounts`: `device mount fstype options 0 0`, with spaces in a path written `\040`.
pub fn read_only_linux(mounts: &str) -> HashSet<String> {
    mounts
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let (mount, fstype, opts) = (f.get(1)?, f.get(2)?, f.get(3)?);
            let ro = opts.split(',').any(|o| o == "ro") || matches!(*fstype, "squashfs" | "iso9660" | "udf");
            ro.then(|| mount.replace("\\040", " "))
        })
        .collect()
}

/// macOS `mount`: `/dev/disk4s1 on /Volumes/Firefox (hfs, local, nodev, nosuid, read-only, …)`.
pub fn read_only_macos(mounts: &str) -> HashSet<String> {
    mounts
        .lines()
        .filter_map(|l| {
            let (_, rest) = l.split_once(" on ")?;
            let (mount, opts) = rest.rsplit_once(" (")?;
            opts.split(", ").any(|o| o.trim_end_matches(')') == "read-only").then(|| mount.to_string())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_df_without_pseudo_file_systems() {
        let s = "Filesystem     1024-blocks      Used Available Capacity Mounted on
udev               4000000         0   4000000       0% /dev
tmpfs               800000      1000    799000       1% /run
/dev/sda1        100000000  90000000  10000000      90% /
/dev/sda15          130000      6000    124000       5% /boot/efi
rpool/data/subvol-117-disk-0 8000000 7900000 100000 99% /rpool/data/subvol-117-disk-0
overlay          100000000  90000000  10000000      90% /var/lib/docker/overlay2/abc/merged
/dev/loop3           60000     60000         0     100% /snap/core/1
/dev/sdb1        200000000  10000000 190000000       5% /mnt/My Data
";
        let d = parse_df(s, &HashSet::new());
        let mounts: Vec<&str> = d.iter().map(|d| d.mount.as_str()).collect();
        assert_eq!(mounts, vec!["/", "/mnt/My Data", "/boot/efi"]);
        assert_eq!(d[0].avail, 10_000_000 * 1024);
    }

    #[test]
    fn a_container_on_a_loop_device_keeps_its_root_and_read_only_images_go() {
        let s = "Filesystem 1024-blocks Used Available Capacity Mounted on
/dev/loop0 8000000 2000000 6000000 25% /
/dev/sr0 700000 700000 0 100% /media/cdrom
rpool/data 900000000 100000000 800000000 12% /rpool/data
rpool/ROOT/pve-1 900000000 100000000 800000000 12% /
";
        let ro = read_only_linux("/dev/sr0 /media/cdrom iso9660 ro,nosuid 0 0\n/dev/loop0 / ext4 rw,relatime 0 0\n");
        let d = parse_df(s, &ro);
        let mounts: Vec<&str> = d.iter().map(|d| d.mount.as_str()).collect();
        assert_eq!(mounts, vec!["/", "/rpool/data"]);
        assert_eq!(d[0].device, "/dev/loop0");
    }

    #[test]
    fn read_only_mounts() {
        let l = read_only_linux(
            "/dev/sda1 / ext4 rw 0 0\n/dev/loop3 /snap/core/1 squashfs ro 0 0\n/dev/sdb1 /mnt/My\\040Disk ext4 ro 0 0\n",
        );
        assert!(l.contains("/snap/core/1") && l.contains("/mnt/My Disk") && !l.contains("/"));
        let m = read_only_macos(
            "/dev/disk3s5 on /System/Volumes/Data (apfs, local, journaled, nobrowse)\n/dev/disk4s1 on /Volumes/Fire fox (hfs, local, nodev, nosuid, read-only, noowners, quarantine, mounted by alex)\n",
        );
        assert_eq!(m.into_iter().collect::<Vec<_>>(), vec!["/Volumes/Fire fox".to_string()]);
    }

    #[test]
    fn macos_keeps_the_data_volume() {
        let s = "Filesystem     1024-blocks      Used Available Capacity  Mounted on
/dev/disk3s1s1   971350180  10000000 400000000     3%    /
devfs                  200       200         0   100%    /dev
/dev/disk3s6     971350180   2000000 400000000     1%    /System/Volumes/VM
/dev/disk3s5     971350180 500000000 400000000    56%    /System/Volumes/Data
map auto_home            0         0         0   100%    /System/Volumes/Data/home
";
        let d = parse_df(s, &HashSet::new());
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].mount, "/System/Volumes/Data");
    }
}
