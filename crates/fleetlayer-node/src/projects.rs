//! Grouping a node's sessions under projects (sc-9141). The node's `projects:` setting lists projects in order, each
//! with tab patterns (`talira*`) and folder patterns (`~/code/visualci*`); a session goes under the first project whose
//! tabs match its tab name, else the first whose folders hold its folder, else [`OTHER`]. A project the person chose wins, the latest choice: one picked in their session manager
//! (`chosenProject`, herdr's group menu) or set with `fleetlayer session project`, kept in the node's state folder so
//! it survives a restart.
//! The result is the session's `meta.project`, set by the node alone ([`crate::sessions::Registry`]), which works the
//! same whichever session manager holds the session, or none. [`push`] shows it in the managers that can show groups.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fleetlayer_protocol::ext;
use serde::{Deserialize, Serialize};

/// The project of a session no project's folders hold.
pub const OTHER: &str = ext::OTHER_PROJECT;

/// One project in `projects:`.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ProjectConfig {
    /// Its heading (`VisualCI`).
    pub name: String,
    /// The folders its sessions work in: a pattern holds a session when it matches the session's folder or any folder
    /// above it. `*` matches any run of characters, and a leading `~` is the node's home.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
    /// Tab names its sessions go by (`talira*`, `ds *`): checked before any project's folders, so sessions sharing a
    /// folder can still land in different projects. `*` matches any run of characters; case counts, as in folders.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tabs: Vec<String>,
}

/// One project, ready to match.
#[derive(Debug)]
struct Project {
    name: String,
    /// Folder patterns, `~` expanded.
    folders: Vec<String>,
    tabs: Vec<String>,
}

/// The node's projects and the person's own choices.
#[derive(Debug, Default)]
pub struct Projects {
    /// The projects, in order.
    list: Vec<Project>,
    /// Projects set with `fleetlayer session project`, by session ID.
    chosen: std::sync::Mutex<BTreeMap<String, String>>,
    /// Where `chosen` is kept; None in tests.
    path: Option<PathBuf>,
}

impl Projects {
    /// From `projects:`, with the choices kept in `state` (the node's state folder), if any.
    pub fn new(config: &[ProjectConfig], home: &Path, state: Option<&Path>) -> Projects {
        let home = home.to_string_lossy();
        let list = config
            .iter()
            .map(|p| {
                let folders = p
                    .folders
                    .iter()
                    .map(|f| match f.strip_prefix('~') {
                        Some(rest) => format!("{}{rest}", home.trim_end_matches('/')),
                        None => f.clone(),
                    })
                    .map(|f| f.trim_end_matches('/').to_string())
                    .collect();
                Project { name: p.name.clone(), folders, tabs: p.tabs.clone() }
            })
            .collect();
        let path = state.map(|s| s.join("projects.json"));
        let chosen = path
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Projects { list, chosen: std::sync::Mutex::new(chosen), path }
    }

    /// Whether the node groups sessions at all.
    pub fn enabled(&self) -> bool {
        !self.list.is_empty()
    }

    /// The names of the projects, in order, then [`OTHER`].
    pub fn names(&self) -> Vec<String> {
        let mut out: Vec<String> = self.list.iter().map(|p| p.name.clone()).collect();
        if !out.iter().any(|n| n == OTHER) {
            out.push(OTHER.to_string());
        }
        out
    }

    /// A session's project: the person's latest choice, else the first project whose tabs match its tab name, else the
    /// first holding its folder, else [`OTHER`]. None when the node has no projects.
    pub fn of(&self, session_id: &str, tab: Option<&str>, cwd: Option<&str>) -> Option<String> {
        if !self.enabled() {
            return None;
        }
        if let Some(p) = self.chosen.lock().expect("projects").get(session_id) {
            return Some(p.clone());
        }
        let by_tab = tab.and_then(|t| self.by_tab(t));
        Some(by_tab.or_else(|| cwd.and_then(|c| self.by_folder(c))).unwrap_or(OTHER).to_string())
    }

    /// The first project whose tabs match `tab`.
    fn by_tab(&self, tab: &str) -> Option<&str> {
        let tab = tab.trim();
        if tab.is_empty() {
            return None;
        }
        self.list
            .iter()
            .find(|p| p.tabs.iter().any(|t| fleetlayer_protocol::session_list::glob(t, tab)))
            .map(|p| p.name.as_str())
    }

    /// The first project whose folders hold `cwd`.
    fn by_folder(&self, cwd: &str) -> Option<&str> {
        let cwd = cwd.trim_end_matches('/');
        self.list.iter().find(|p| p.folders.iter().any(|f| holds(f, cwd))).map(|p| p.name.as_str())
    }

    /// The person picked `project` for a session in its session manager: their latest choice, unless it's the one
    /// already kept (no write then).
    pub fn picked(&self, session_id: &str, project: &str) {
        let project = project.trim();
        if !self.enabled()
            || project.is_empty()
            || self.chosen.lock().expect("projects").get(session_id).is_some_and(|p| p == project)
        {
            return;
        }
        if let Err(e) = self.choose(session_id, Some(project)) {
            tracing::warn!(session = session_id, "can't keep the project chosen for it: {e}");
        }
    }

    /// Choose a session's project (`None`: back to its folder's), kept across restarts.
    pub fn choose(&self, session_id: &str, project: Option<&str>) -> std::io::Result<()> {
        let mut chosen = self.chosen.lock().expect("projects");
        match project {
            Some(p) => chosen.insert(session_id.to_string(), p.to_string()),
            None => chosen.remove(session_id),
        };
        let Some(path) = &self.path else { return Ok(()) };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&*chosen)?)?;
        std::fs::rename(tmp, path)
    }
}

/// Whether folder pattern `pattern` holds `cwd`: matches it or a folder above it.
fn holds(pattern: &str, cwd: &str) -> bool {
    let mut at = cwd;
    loop {
        if fleetlayer_protocol::session_list::glob(pattern, at) {
            return true;
        }
        match at.rfind('/') {
            Some(0) | None => return false,
            Some(i) => at = &at[..i],
        }
    }
}

/// Show each session's project in its session manager, when the manager can show groups (its role says `groups`):
/// sends `SESSION_GROUP` whenever a session's project changes, and every session's again after a reset and every five
/// minutes (a manager that restarted, or a herdr whose server lost its tokens, gets them back: the plugin skips a value
/// it already set). Runs for the node's lifetime.
pub async fn push(node: Arc<crate::Node>) {
    let mut changes = node.registry.subscribe();
    // What each manager was last told per session, by (manager, session ID).
    let mut told: HashMap<(String, String), Option<String>> = HashMap::new();
    let mut resync = true;
    let mut every = tokio::time::interval(std::time::Duration::from_secs(300));
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        if resync {
            resync = false;
            told.retain(|_, _| false);
            for s in node.registry.all().await {
                tell(&node, &s, &mut told).await;
            }
        }
        let change = tokio::select! {
            c = changes.recv() => c,
            _ = every.tick() => {
                resync = true;
                continue;
            }
        };
        match change {
            Ok(crate::sessions::Change::Updated { session }) => tell(&node, &session, &mut told).await,
            Ok(crate::sessions::Change::Removed { session_id, .. }) => told.retain(|(_, id), _| *id != session_id),
            Ok(crate::sessions::Change::Reset) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                resync = true
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
        }
    }
}

async fn tell(node: &crate::Node, s: &crate::sessions::Session, told: &mut HashMap<(String, String), Option<String>>) {
    let Some(manager) = s.manager.as_deref() else { return };
    // A node with no projects groups nothing, and never touches a manager's groups.
    if s.ended.is_some() || !node.registry.projects().enabled() || !node.registry.manager_groups(manager) {
        return;
    }
    let key = (manager.to_string(), s.session_id.clone());
    if told.get(&key) == Some(&s.meta.project) {
        return;
    }
    let Some(peer) = (match node.plugin(manager) {
        Some(p) => p.peer().await,
        None => None,
    }) else {
        return;
    };
    let g = ext::SessionGroup { session_id: s.manager_session_id().to_string(), project: s.meta.project.clone() };
    if peer.notify(ext::method::SESSION_GROUP, &g) {
        told.insert(key, s.meta.project.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn projects() -> Projects {
        let cfg: Vec<ProjectConfig> = yaml_serde::from_str(
            r#"
- { name: VisualCI, folders: ["~/code/visualci*"] }
- { name: Fleetlayer + Quietdeck, folders: ["~/code/fleetlayer*", "~/code/quietdeck"] }
- { name: DocSpring, folders: ["~/code/docspring", "/srv/docspring-*"], tabs: ["ds *"] }
- { name: Talira, tabs: ["talira*"] }
"#,
        )
        .unwrap();
        Projects::new(&cfg, Path::new("/home/sam"), None)
    }

    #[test]
    fn the_first_project_holding_its_folder_or_other() {
        let p = projects();
        let of = |cwd: &str| p.of("s", None, Some(cwd)).unwrap();
        assert_eq!(of("/home/sam/code/visualci"), "VisualCI");
        assert_eq!(of("/home/sam/code/visualci-site/src"), "VisualCI");
        assert_eq!(of("/home/sam/code/quietdeck/web/"), "Fleetlayer + Quietdeck");
        assert_eq!(of("/home/sam/code/fleetlayer-managers"), "Fleetlayer + Quietdeck");
        assert_eq!(of("/home/sam/code/docspring/app/models"), "DocSpring");
        assert_eq!(of("/srv/docspring-eu"), "DocSpring");
        assert_eq!(of("/home/sam/code/docspringer"), OTHER, "a folder that only starts the same isn't held");
        assert_eq!(of("/home/sam/Notes"), OTHER);
        assert_eq!(p.of("s", None, None).as_deref(), Some(OTHER));
        assert_eq!(p.names().last().map(String::as_str), Some(OTHER));
    }

    #[test]
    fn a_matching_tab_comes_before_any_folder() {
        let p = projects();
        let of = |tab: &str, cwd: &str| p.of("s", Some(tab), Some(cwd)).unwrap();
        assert_eq!(of("talira worker", "/home/sam/code/docspring"), "Talira", "a later project's tab beats a folder");
        assert_eq!(of("ds billing", "/home/sam/code/visualci"), "DocSpring");
        assert_eq!(of("dsbilling", "/home/sam/code/visualci"), "VisualCI", "the space counts");
        assert_eq!(of("Talira", "/home/sam/code/docspring"), "DocSpring", "case counts, as in folders");
        assert_eq!(of("  ", "/home/sam/code/docspring"), "DocSpring");
        assert_eq!(of("talira", "/tmp"), "Talira");
        assert_eq!(of("notes", "/tmp"), OTHER);
        p.choose("s", Some("VisualCI")).unwrap();
        assert_eq!(of("talira", "/tmp"), "VisualCI", "the person's choice still wins");
    }

    #[test]
    fn the_latest_choice_wins() {
        let p = projects();
        let cwd = Some("/home/sam/code/visualci");
        p.choose("s", Some("DocSpring")).unwrap();
        assert_eq!(p.of("s", None, cwd).as_deref(), Some("DocSpring"));
        p.picked("s", "Fleetlayer + Quietdeck");
        assert_eq!(p.of("s", None, cwd).as_deref(), Some("Fleetlayer + Quietdeck"), "picked in the manager later");
        p.picked("s", "  ");
        assert_eq!(p.of("s", None, cwd).as_deref(), Some("Fleetlayer + Quietdeck"), "a blank pick isn't a choice");
        assert_eq!(p.of("other", None, cwd).as_deref(), Some("VisualCI"), "only that session");
        p.choose("s", None).unwrap();
        assert_eq!(p.of("s", None, cwd).as_deref(), Some("VisualCI"));
    }

    #[test]
    fn no_projects_no_grouping() {
        let p = Projects::new(&[], Path::new("/home/sam"), None);
        assert_eq!(p.of("s", None, Some("/home/sam/code/visualci")), None);
        p.picked("s", "VisualCI");
        assert_eq!(
            p.of("s", None, Some("/home/sam/code/visualci")),
            None,
            "a group set in herdr isn't kept as a choice"
        );
    }

    #[test]
    fn choices_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = vec![ProjectConfig { name: "A".into(), folders: vec!["/a".into()], tabs: vec![] }];
        let p = Projects::new(&cfg, Path::new("/home/sam"), Some(dir.path()));
        p.choose("s1", Some("B")).unwrap();
        p.choose("s2", Some("C")).unwrap();
        let again = Projects::new(&cfg, Path::new("/home/sam"), Some(dir.path()));
        assert_eq!(again.of("s1", None, Some("/a")).as_deref(), Some("B"));
        assert_eq!(again.of("s2", None, Some("/a")).as_deref(), Some("C"));
    }
}
