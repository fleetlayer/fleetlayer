//! Replacing or removing a file the mirror last saw, without losing a write that lands in between.
//!
//! Checking a file is unchanged and then replacing it leaves a moment in which someone's write is overwritten
//! unseen. So the mirror swaps its file into place in one step (Linux's `RENAME_EXCHANGE`, macOS's `RENAME_SWAP`), or
//! moves the old file aside in one step, and only then checks what it displaced: a file that changed since the mirror
//! last saw it is kept, as a conflict copy or back at its path. The folder mirror's model
//! (`crates/fleetlayer-models`, "swap then check") shows the check-first order loses writes and this one doesn't. On
//! a system or filesystem without an exchange, the mirror falls back to checking first.

use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use crate::scan::mtime_of;
use crate::state::temp_beside;

/// A file's size and modification time, as the mirror last saw it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seen {
    pub size: u64,
    pub mtime: u128,
}

impl Seen {
    pub fn of(metadata: &std::fs::Metadata) -> Seen {
        Seen { size: metadata.len(), mtime: mtime_of(metadata) }
    }
}

/// What was at the path when the mirror put its file there or took the old one away.
#[derive(Debug, PartialEq, Eq)]
pub enum Displaced {
    /// Nothing.
    Nothing,
    /// The file as the mirror last saw it: gone now.
    AsSeen,
    /// A file that changed since the mirror last saw it (or one it didn't expect), now at this path: still the old
    /// path when it could go back there, otherwise a temporary name beside it, for the caller to keep as a copy.
    Changed(PathBuf),
}

fn is(path: &Path, expect: Option<Seen>) -> bool {
    match (std::fs::symlink_metadata(path), expect) {
        (Ok(metadata), Some(expect)) => metadata.is_file() && Seen::of(&metadata) == expect,
        _ => false,
    }
}

fn exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
fn exchange(a: &Path, b: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    renameat_with(CWD, a, CWD, b, RenameFlags::EXCHANGE).map_err(io::Error::from)
}

#[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
fn exchange(_: &Path, _: &Path) -> io::Result<()> {
    Err(ErrorKind::Unsupported.into())
}

/// Puts `temp` at `target`, which the mirror last saw as `expect` (`None`: nothing there), and says what it
/// displaced. `temp` is gone afterwards unless this fails.
pub fn swap_in(temp: &Path, target: &Path, expect: Option<Seen>) -> io::Result<Displaced> {
    for _ in 0..3 {
        if std::fs::symlink_metadata(target).is_ok_and(|metadata| metadata.is_dir()) {
            return Err(io::Error::other("a folder is where the file goes"));
        }
        if !exists(target) {
            // only if that's still so: a link fails where a file has appeared since
            match std::fs::hard_link(temp, target) {
                Ok(()) => {
                    // the file is in place; a leftover temporary name is hidden, and the scan skips it
                    let _ = std::fs::remove_file(temp);
                    return Ok(Displaced::Nothing);
                }
                Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
                // no hard links on this filesystem
                Err(err)
                    if matches!(
                        err.kind(),
                        ErrorKind::Unsupported | ErrorKind::PermissionDenied | ErrorKind::CrossesDevices
                    ) =>
                {
                    std::fs::rename(temp, target)?;
                    return Ok(Displaced::Nothing);
                }
                Err(err) => return Err(err),
            }
        }
        match exchange(temp, target) {
            // `temp` now holds what was at the path
            Ok(()) if is(temp, expect) => {
                std::fs::remove_file(temp)?;
                return Ok(Displaced::AsSeen);
            }
            Ok(()) => return Ok(Displaced::Changed(temp.to_path_buf())),
            // gone since: try again
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            // no exchange here: check, then rename
            Err(_) => {
                if !is(target, expect) {
                    return Err(io::Error::other("the file changed since the mirror looked"));
                }
                std::fs::rename(temp, target)?;
                return Ok(Displaced::AsSeen);
            }
        }
    }
    Err(io::Error::other("the path kept changing"))
}

/// Removes `target` if it's still as the mirror last saw it (`expect`). One that changed since stays at its path, or
/// beside it when something new took the path meanwhile.
pub fn take_away(target: &Path, expect: Seen) -> io::Result<Displaced> {
    let aside = temp_beside(target);
    match std::fs::rename(target, &aside) {
        Ok(()) => {}
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Displaced::Nothing),
        Err(err) => return Err(err),
    }
    if is(&aside, Some(expect)) {
        std::fs::remove_file(&aside)?;
        return Ok(Displaced::AsSeen);
    }
    // back where it was, unless something new is there now
    match std::fs::hard_link(&aside, target) {
        Ok(()) => {
            std::fs::remove_file(&aside)?;
            Ok(Displaced::Changed(target.to_path_buf()))
        }
        Err(_) => Ok(Displaced::Changed(aside)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(path: &Path) -> Seen {
        Seen::of(&std::fs::metadata(path).unwrap())
    }

    #[test]
    fn a_file_as_seen_is_replaced_and_a_changed_one_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let (target, temp) = (dir.path().join("notes.md"), dir.path().join(".tmp-notes"));

        // nothing there
        std::fs::write(&temp, "one").unwrap();
        assert_eq!(swap_in(&temp, &target, None).unwrap(), Displaced::Nothing);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "one");
        assert!(!temp.exists());

        // as seen
        let before = seen(&target);
        std::fs::write(&temp, "two").unwrap();
        assert_eq!(swap_in(&temp, &target, Some(before)).unwrap(), Displaced::AsSeen);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "two");

        // written after the mirror looked: kept, and the mirror's file is in place
        let before = seen(&target);
        std::fs::write(&target, "someone's edit, longer").unwrap();
        std::fs::write(&temp, "three").unwrap();
        let Displaced::Changed(kept) = swap_in(&temp, &target, Some(before)).unwrap() else { panic!() };
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "someone's edit, longer");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "three");
    }

    #[test]
    fn a_folder_where_the_file_goes_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let (target, temp) = (dir.path().join("notes.md"), dir.path().join(".tmp-notes"));
        std::fs::create_dir(&target).unwrap();
        std::fs::write(&temp, "one").unwrap();
        assert!(swap_in(&temp, &target, None).is_err());
        assert!(target.is_dir());
    }

    #[test]
    fn only_a_file_as_seen_is_taken_away() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("notes.md");
        assert_eq!(take_away(&target, Seen { size: 0, mtime: 0 }).unwrap(), Displaced::Nothing);

        std::fs::write(&target, "one").unwrap();
        let before = seen(&target);
        assert_eq!(take_away(&target, before).unwrap(), Displaced::AsSeen);
        assert!(!target.exists());

        std::fs::write(&target, "one").unwrap();
        let before = seen(&target);
        std::fs::write(&target, "someone's edit, longer").unwrap();
        assert_eq!(take_away(&target, before).unwrap(), Displaced::Changed(target.clone()));
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "someone's edit, longer");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
