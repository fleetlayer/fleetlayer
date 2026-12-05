//! Access: who may use what. A matrix from the control plane's access map (`GET /v1/access`): a row per node (one role:
//! a machine, or one Unix user on it), a column per kind of reach and per thing a node shares, each cell as the access
//! policy decides it now. A matrix reads better than lines here: every row is one question an auditor asks.

use super::{Fleet, Role, Svg, clip, text_w};

const W: f64 = 1440.0;
const TOP: f64 = 112.0;
const LEFT: f64 = 300.0;
const ROW: f64 = 52.0;

/// A column's heading on two lines: a shared thing's name over the node that shares it, a reach's verb over its object.
fn heading(label: &str) -> (String, String) {
    if let Some((what, node)) = label.split_once(" on ") {
        return (what.to_string(), format!("on {node}"));
    }
    if let Some(space) = label.strip_prefix("Pages: ") {
        return ("Pages".into(), space.to_string());
    }
    match label.split_once(' ') {
        Some((a, b)) => (a.to_string(), b.to_string()),
        None => (label.to_string(), String::new()),
    }
}

pub fn draw(f: &Fleet, title: &str) -> (String, f64, f64) {
    let mut s = Svg::new();
    s.text(32.0, 44.0, "a-title", &format!("{title}: who may use what"));
    let Some(map) = f.access.as_ref().filter(|m| !m.rows.is_empty()) else {
        s.text(
            32.0,
            70.0,
            "a-sub",
            "The access map comes from the control plane, for its admins. It isn't available here.",
        );
        return (s.o, W, 110.0);
    };
    s.text(
        32.0,
        66.0,
        "a-sub",
        &format!(
            "{} roles (one per node) against {} things they could reach, as the access policy decides now",
            map.rows.len(),
            map.columns.len()
        ),
    );
    let n = map.columns.len().max(1) as f64;
    let cw = ((W - LEFT - 24.0) / n).max(96.0);
    let width = (LEFT + cw * n + 24.0).max(W);

    for (j, c) in map.columns.iter().enumerate() {
        let x = LEFT + j as f64 * cw + cw / 2.0;
        let (a, b) = heading(&c.label);
        let chars = (cw / 6.6) as usize;
        s.text_mid(x, TOP, "a-th", &clip(&a, chars));
        s.text_mid(x, TOP + 15.0, "a-meta", &clip(&b, chars));
    }
    let top = TOP + 30.0;
    for (i, r) in map.rows.iter().enumerate() {
        let y = top + i as f64 * ROW;
        if i % 2 == 0 {
            s.rect(24.0, y, width - 48.0, ROW, 0.0, "a-stripe");
        }
        let node = f.machines.iter().flat_map(|m| &m.nodes).find(|nd| nd.name == r.node);
        let mark = match (r.untrusted, node.map(|nd| nd.role)) {
            (true, _) => "a-mark c-denied",
            (false, Some(Role::Agents)) => "a-mark a-agents",
            _ => "a-mark",
        };
        s.rect(32.0, y + 12.0, 4.0, ROW - 24.0, 2.0, mark);
        s.text(46.0, y + 23.0, "a-name", &clip(&r.node, 30));
        let about = match (r.untrusted, r.sessions) {
            (true, _) => format!("outside data · as {}", r.decided_as),
            (false, 0) => "no live session".to_string(),
            (false, _) => format!("as {} · {}", r.decided_as, super::count(r.sessions, "session", "sessions")),
        };
        s.text(46.0, y + 39.0, "a-meta", &clip(&about, 42));
        for (j, c) in map.columns.iter().enumerate() {
            let x = LEFT + j as f64 * cw + 5.0;
            let (w, cx) = (cw - 10.0, LEFT + j as f64 * cw + cw / 2.0);
            let Some(cell) = r.cells.get(&c.key) else {
                s.text_mid(cx, y + 31.0, "a-meta", "—");
                continue;
            };
            let (class, word) = match cell.state.as_str() {
                "allowed" => ("c-allowed", "allowed".to_string()),
                "ask" => ("c-ask", "asks first".to_string()),
                "some" => ("c-some", format!("{} of {}", cell.allowed, cell.total)),
                _ => ("c-denied", "denied".to_string()),
            };
            s.rect(x, y + 9.0, w, ROW - 18.0, 6.0, &format!("a-cell {class}"));
            s.text_mid(cx, y + 30.0, &format!("a-cell-t {class}"), &word);
        }
    }

    // The legend: what each cell means.
    let ly = top + map.rows.len() as f64 * ROW + 40.0;
    s.text(32.0, ly, "a-col", "LEGEND");
    let items = [
        ("c-allowed", "allowed", "allowed to every target"),
        ("c-some", "2 of 5", "allowed to some of the other nodes"),
        ("c-ask", "asks first", "waits for a person's approval"),
        ("c-denied", "denied", "refused by a rule, or the sharing node's own list"),
    ];
    let mut x = 32.0;
    for (class, word, about) in items {
        s.rect(x, ly + 14.0, 70.0, 24.0, 6.0, &format!("a-cell {class}"));
        s.text_mid(x + 35.0, ly + 30.0, &format!("a-cell-t {class}"), word);
        s.text(x + 80.0, ly + 30.0, "a-meta", about);
        x += 80.0 + text_w(about, 6.0) + 40.0;
    }
    s.text(
        32.0,
        ly + 64.0,
        "a-meta",
        "Each row is decided as one of the node's sessions; a rule that names one tab can differ for the node's other tabs.",
    );
    (s.o, width, ly + 84.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_split_into_what_and_where() {
        assert_eq!(heading("browser on laptop"), ("browser".into(), "on laptop".into()));
        assert_eq!(heading("Pages: handbook"), ("Pages".into(), "handbook".into()));
        assert_eq!(heading("Message sessions"), ("Message".into(), "sessions".into()));
    }
}
