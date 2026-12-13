//! The Codex threads a start made or resumed for a tab, and that tab's name (sc-12766). The node joins a thread with no
//! terminal address to the one Codex pane in its folder; a thread made for a tab may join only that tab's pane. A
//! thread's own name can't say which, since Codex also names a thread itself from its first message (sc-12759). Kept in
//! the plugin's state folder, so the record outlives a node restart, when such joins are made again (sc-12674).

use std::path::Path;

use serde::{Deserialize, Serialize};

const FILE: &str = "codex-tabs.json";
/// The newest threads kept: far more than a machine runs at once.
const KEEP: usize = 500;

#[derive(Default, Serialize, Deserialize)]
pub struct Tabs {
    /// Thread ID and tab, oldest first.
    #[serde(default)]
    threads: Vec<(String, String)>,
}

impl Tabs {
    /// What the state folder holds: none when there's no file, or it can't be read.
    pub fn load(state: &Path) -> Self {
        std::fs::read(state.join(FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    /// The tab a start made or last resumed thread `id` for.
    pub fn tab(&self, id: &str) -> Option<&str> {
        self.threads.iter().find(|(t, _)| t == id).map(|(_, tab)| tab.as_str())
    }

    /// Thread `id` is for `tab` now, written at once.
    pub fn record(&mut self, state: &Path, id: &str, tab: &str) -> Result<(), String> {
        self.threads.retain(|(t, _)| t != id);
        self.threads.push((id.to_string(), tab.to_string()));
        let over = self.threads.len().saturating_sub(KEEP);
        self.threads.drain(..over);
        crate::files::write_atomic(&state.join(FILE), &serde_json::to_vec(self).map_err(|e| e.to_string())?)
    }
}

#[cfg(test)]
mod tests {
    use super::Tabs;

    #[test]
    fn a_thread_s_tab_is_kept_across_loads_and_follows_a_resume() {
        let d = tempfile::tempdir().unwrap();
        let mut t = Tabs::load(d.path());
        assert_eq!(t.tab("t1"), None, "no file: none");
        t.record(d.path(), "t1", "parity 1").unwrap();
        t.record(d.path(), "t2", "parity 2").unwrap();
        t.record(d.path(), "t1", "renamed").unwrap();
        let again = Tabs::load(d.path());
        assert_eq!((again.tab("t1"), again.tab("t2")), (Some("renamed"), Some("parity 2")));
        let mut many = Tabs::load(d.path());
        for i in 0..super::KEEP {
            many.record(d.path(), &format!("n{i}"), "x").unwrap();
        }
        let kept = Tabs::load(d.path());
        assert_eq!((kept.tab("t2"), kept.tab("n0").is_some()), (None, true), "the oldest goes first");
    }
}
