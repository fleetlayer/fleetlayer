//! The oldest node version this control plane fully supports, and which linked nodes fall below it (sc-10084). A
//! control plane upgraded ahead of its nodes into a combination that breaks a feature (v0.4.28 with v0.4.27 nodes gets
//! no secrets) used to answer `/healthz` all green: now each linked node below the floor is degraded, naming the node
//! and its version, and one merely older than the control plane is a warning.

use std::collections::HashSet;
use std::sync::Arc;

use sqlx::Row;

use crate::App;

/// The oldest node version that works fully with this control plane. Raise it in the release that stops supporting
/// older nodes, in the same change as the changelog's "Upgrading from an older release" note that says so
/// (docs/releasing.md). 0.4.28 removed what kept nodes before it working: they get no secrets.
pub const NODE_FLOOR: &str = "0.4.28";

/// At most this many nodes are named in one line; the rest are counted.
const NAMED: usize = 5;

/// `v0.4.28`, `0.4.28-rc.1` → (0, 4, 28). None for anything else (a development build's own string).
fn parse(v: &str) -> Option<(u64, u64, u64)> {
    let mut it = v.trim().trim_start_matches('v').split(['.', '-', '+']).take(3).map(|p| p.parse::<u64>().ok());
    Some((it.next()??, it.next()??, it.next()??))
}

/// Whether a node reporting `version` is below the floor. A version that can't be read isn't: nothing to compare.
pub fn below_floor(version: &str) -> bool {
    matches!((parse(version), parse(NODE_FLOOR)), (Some(v), Some(f)) if v < f)
}

/// Whether a node reporting `version` is older than this control plane (and at or above the floor).
fn older_than_me(version: &str, me: &str) -> bool {
    matches!((parse(version), parse(me)), (Some(v), Some(m)) if v < m) && !below_floor(version)
}

/// What the node list says of a node below the floor (`versionProblem`), or None.
pub fn version_problem(version: Option<&str>) -> Option<String> {
    version.filter(|v| below_floor(v)).map(|v| {
        format!(
            "v{} is older than the oldest node version this control plane supports (v{NODE_FLOOR}): features break \
             (see the changelog's Upgrading section); upgrade it",
            v.trim_start_matches('v')
        )
    })
}

/// One line naming up to [`NAMED`] nodes (`name (v0.4.27)`), the rest counted.
fn names(nodes: &[(String, String)]) -> String {
    let mut out: Vec<String> =
        nodes.iter().take(NAMED).map(|(n, v)| format!("{n} (v{})", v.trim_start_matches('v'))).collect();
    if nodes.len() > NAMED {
        out.push(format!("and {} more", nodes.len() - NAMED));
    }
    out.join(", ")
}

/// `/healthz`'s lines about linked nodes' versions: (degraded, warnings). Nodes below the floor are degraded (a
/// feature breaks for them); nodes older than this control plane but at or above the floor are a warning.
pub async fn problems(app: &Arc<App>) -> (Vec<String>, Vec<String>) {
    let linked: HashSet<(String, String)> = app.links.nodes.lock().await.keys().cloned().collect();
    if linked.is_empty() {
        return (vec![], vec![]);
    }
    let Ok(rows) = sqlx::query("SELECT tenant, name, version FROM nodes WHERE version IS NOT NULL AND version != ''")
        .fetch_all(&app.db)
        .await
    else {
        return (vec![], vec![]);
    };
    let me = fleetlayer_protocol::build::VERSION;
    let (mut low, mut old) = (vec![], vec![]);
    for r in rows {
        let (tenant, name, version): (String, String, String) = (r.get(0), r.get(1), r.get(2));
        if !linked.contains(&(tenant, name.clone())) {
            continue;
        }
        if below_floor(&version) {
            low.push((name, version));
        } else if older_than_me(&version, me) {
            old.push((name, version));
        }
    }
    low.sort();
    old.sort();
    let degraded = (!low.is_empty())
        .then(|| {
            format!(
                "{} linked node(s) older than the oldest node version this control plane supports (v{NODE_FLOOR}), so \
                 features break for them (see the changelog's Upgrading section): {}",
                low.len(),
                names(&low)
            )
        })
        .into_iter()
        .collect();
    let warnings = (!old.is_empty())
        .then(|| format!("{} linked node(s) older than this control plane (v{me}): {}", old.len(), names(&old)))
        .into_iter()
        .collect();
    (degraded, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number() {
        assert!(below_floor("0.4.27") && below_floor("v0.3.99") && below_floor("0.4.27-rc.1"));
        assert!(!below_floor("0.4.28") && !below_floor("0.4.29") && !below_floor("1.0.0") && !below_floor("0.10.0"));
        // A version that can't be read compares as nothing.
        assert!(!below_floor("dev") && !below_floor(""));
        assert!(older_than_me("0.4.28", "0.4.29") && !older_than_me("0.4.29", "0.4.29"));
        assert!(!older_than_me("0.4.27", "0.4.29"), "below the floor is degraded, not also a warning");
        assert!(!older_than_me("0.4.30", "0.4.29"));
    }

    #[test]
    fn the_node_list_says_why_and_lines_name_a_few() {
        let p = version_problem(Some("0.4.27")).unwrap();
        assert!(p.starts_with("v0.4.27 is older") && p.contains(&format!("v{NODE_FLOOR}")), "{p}");
        assert!(version_problem(Some("0.4.28")).is_none() && version_problem(None).is_none());
        let many: Vec<(String, String)> = (0..7).map(|i| (format!("n{i}"), "0.4.27".to_string())).collect();
        assert_eq!(names(&many), "n0 (v0.4.27), n1 (v0.4.27), n2 (v0.4.27), n3 (v0.4.27), n4 (v0.4.27), and 2 more");
    }

    struct Nothing;
    #[async_trait::async_trait]
    impl fleetlayer_plugin::Handler for Nothing {
        async fn request(
            &self,
            _peer: &fleetlayer_plugin::Peer,
            method: &str,
            _p: serde_json::Value,
        ) -> Result<serde_json::Value, fleetlayer_protocol::rpc::RpcError> {
            Err(fleetlayer_protocol::rpc::RpcError::method_not_found(method))
        }
    }

    /// Only linked nodes count: below the floor is degraded, merely older a warning, and an offline node neither.
    #[tokio::test]
    async fn healthz_lines_name_linked_nodes_below_the_floor() {
        let app = Arc::new(App {
            db: crate::db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: Default::default(),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        });
        assert_eq!(problems(&app).await, (vec![], vec![]));
        let me = fleetlayer_protocol::build::VERSION;
        let (mj, mn, pt) = parse(me).unwrap();
        // A version just below this build's own, but at or above the floor, when there is one.
        let older = (pt > 0).then(|| format!("{mj}.{mn}.{}", pt - 1)).filter(|v| !below_floor(v));
        let mut nodes = vec![("old-box", "0.4.27".to_string()), ("offline-old", "0.4.20".to_string()), ("current", me.to_string())];
        if let Some(v) = &older {
            nodes.push(("lagging", v.clone()));
        }
        for (name, version) in &nodes {
            crate::db::enrol(&app.db, "default", name).await.unwrap();
            crate::db::node_seen(&app.db, "default", name, "m", "u", version, None).await.unwrap();
            if *name == "offline-old" {
                continue;
            }
            let (a_tx, a_rx) = tokio::sync::mpsc::channel(4);
            let (b_tx, b_rx) = tokio::sync::mpsc::channel(4);
            let (control_side, _) = fleetlayer_plugin::connect_frames(a_rx, b_tx, Arc::new(Nothing));
            let (_node_side, _) = fleetlayer_plugin::connect_frames(b_rx, a_tx, Arc::new(Nothing));
            app.links
                .nodes
                .lock()
                .await
                .insert(("default".into(), name.to_string()), crate::link::NodeConn { peer: control_side, conn: 0 });
        }
        let (degraded, warnings) = problems(&app).await;
        assert_eq!(degraded.len(), 1, "{degraded:?}");
        assert!(degraded[0].starts_with("1 linked node(s) older than") && degraded[0].ends_with("old-box (v0.4.27)"));
        assert!(!degraded[0].contains("offline-old") && !degraded[0].contains("current"), "{degraded:?}");
        match older {
            Some(v) => assert_eq!(warnings, [format!("1 linked node(s) older than this control plane (v{me}): lagging (v{v})")]),
            None => assert!(warnings.is_empty(), "{warnings:?}"),
        }
        // The node list says it too.
        let listed = crate::db::nodes(&app.db, "default").await.unwrap();
        let old = listed.iter().find(|n| n.name == "old-box").unwrap();
        assert!(old.version_problem.as_deref().is_some_and(|p| p.starts_with("v0.4.27 is older")));
        assert!(listed.iter().find(|n| n.name == "current").unwrap().version_problem.is_none());
    }
}
