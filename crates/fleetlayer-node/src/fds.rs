//! The node's open files: a leak (a child it never reaps, a socket it never closes) shows in its health well before
//! the node runs out and can't start a plugin, a tool or a lease (3 Dec 2026: kept tool servers that never stopped
//! used all 1024 in four hours). The node is made non-dumpable when it handles secrets, so its own user can't list its
//! files from outside: it counts them itself, by kind, and says so.

/// A problem from this share of the limit.
const WARN_SHARE: f64 = 0.8;
/// And from this many, whatever the limit: a node uses a few hundred.
const WARN_ABOVE: usize = 2000;
/// The soft limit the node raises itself to at start, within the hard limit.
const WANT: u64 = 65536;

/// Raise the soft limit on open files towards the hard one (many systems start a service at 1024), so a slow leak
/// warns ([`problem`]) long before the node can't open anything.
pub fn raise_limit() {
    use nix::sys::resource::{Resource, getrlimit, setrlimit};
    let Ok((soft, hard)) = getrlimit(Resource::RLIMIT_NOFILE) else { return };
    let want = WANT.min(hard);
    if want > soft
        && let Err(e) = setrlimit(Resource::RLIMIT_NOFILE, want, hard)
    {
        tracing::warn!("couldn't raise the open-files limit from {soft} to {want}: {e}");
    }
}

/// The node's open files now, by kind (`socket`, `pipe`, `anon_inode` (a pidfd or an eventfd), `file`), and its
/// soft limit.
pub fn count() -> Option<(std::collections::BTreeMap<String, usize>, u64)> {
    let dir = if cfg!(target_os = "linux") { "/proc/self/fd" } else { "/dev/fd" };
    let mut kinds = std::collections::BTreeMap::new();
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let kind = match std::fs::read_link(e.path()) {
            Ok(t) => {
                let t = t.to_string_lossy();
                if t.starts_with('/') { "file".to_string() } else { t.split(':').next().unwrap_or("other").to_string() }
            }
            Err(_) => "other".to_string(),
        };
        *kinds.entry(kind).or_insert(0) += 1;
    }
    let limit = nix::sys::resource::getrlimit(nix::sys::resource::Resource::RLIMIT_NOFILE).map(|(s, _)| s).ok()?;
    Some((kinds, limit))
}

/// A problem when the node has too many files open: how many, of what, and the limit.
pub fn problem() -> Option<String> {
    let (kinds, limit) = count()?;
    judge(&kinds, limit)
}

fn judge(kinds: &std::collections::BTreeMap<String, usize>, limit: u64) -> Option<String> {
    let total: usize = kinds.values().sum();
    if (total as f64) < WARN_SHARE * limit as f64 && total < WARN_ABOVE {
        return None;
    }
    let by: Vec<String> = kinds.iter().map(|(k, n)| format!("{n} {k}")).collect();
    Some(format!(
        "{total} files open of {limit} allowed ({}): something isn't closing them; restart the node if it nears the limit",
        by.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn too_many_open_files_is_a_problem_before_the_limit() {
        let k = |pipes: usize| std::collections::BTreeMap::from([("pipe".to_string(), pipes), ("socket".into(), 10)]);
        assert_eq!(judge(&k(100), 1024), None);
        let p = judge(&k(810), 1024).unwrap();
        assert!(p.starts_with("820 files open of 1024 allowed (810 pipe, 10 socket)"), "{p}");
        assert!(judge(&k(2000), 65536).is_some(), "far more than a node uses, whatever the limit");
        let (now, _) = count().unwrap();
        assert!(now.values().sum::<usize>() > 0);
    }
}
