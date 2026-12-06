//! What `fleetlayer identity status` prints about anchoring (sc-10511): which other nodes' sealing keys this node
//! anchored at the sign-in service, and with `--fleet`, the same for every node from its `node.status` reading. While
//! session names are sealed, a node can name sessions only on the nodes it anchored.

use serde_json::Value;

/// This node's anchoring, from `node/identity_status`'s `anchoring`.
pub fn print_own(a: &Value) {
    let nodes = a["nodes"].as_array().map(Vec::as_slice).unwrap_or_default();
    if a["issuer"] == false {
        println!(
            "No sign-in service (identity.issuer in node.yaml): this node anchors no node's keys, so with session names \
             sealed it can name sessions on no other node."
        );
    }
    if nodes.is_empty() {
        println!("No other node listed or pinned.");
        return;
    }
    let anchored = nodes.iter().filter(|n| n["state"] == "anchored").count();
    println!("Sealing keys anchored here for {anchored} of {} other nodes:", nodes.len());
    for n in nodes {
        let name = n["node"].as_str().unwrap_or("?");
        let what = match n["state"].as_str().unwrap_or("") {
            "anchored" => match n["checked"].as_i64().and_then(|t| jiff::Timestamp::from_second(t).ok()) {
                Some(t) => format!("anchored (checked {})", t.strftime("%Y-%m-%d %H:%M UTC")),
                None => "anchored".into(),
            },
            "refused" => format!("refused: {}", n["why"].as_str().unwrap_or("?")),
            "pinned" | "not_pinned" => match n["why"].as_str() {
                Some(why) => format!("not anchored: {why}"),
                None => "not anchored yet: checked at the sign-in service every ten minutes".into(),
            },
            "no_key" => "not anchored: it hasn't linked since keys arrived".into(),
            other => other.to_string(),
        };
        println!("  {name:<24} {what}");
    }
    if a["fleetListed"] == false {
        println!("(The control plane couldn't be asked: only nodes pinned here are shown.)");
    }
    if anchored < nodes.len() {
        println!("With session names sealed, a send by name to a node that isn't anchored here is refused.");
    }
}

/// Every node's anchoring, from the `node.status` readings (`node/readings`): one line each, then whether every node
/// anchored every other.
pub fn print_fleet(readings: &Value) {
    let mut rows: Vec<(&str, &Value)> = readings
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["kind"] == "node.status")
        .filter_map(|r| Some((r["key"].as_str().or(r["node"].as_str())?, &r["data"]["anchoring"])))
        .collect();
    rows.sort_by_key(|(n, _)| *n);
    if rows.is_empty() {
        println!("No node.status readings this node may read.");
        return;
    }
    let mut gaps = 0;
    for (node, a) in &rows {
        let list = |k: &str| a[k].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>();
        if a.is_null() {
            gaps += 1;
            println!("{node:<24} doesn't say (a node older than this check)");
            continue;
        }
        let (anchored, missing) = (list("anchored"), list("missing"));
        let total = anchored.len() + missing.len();
        let mut line = format!("{node:<24} anchored {} of {total}", anchored.len());
        if a["issuer"] == false {
            line.push_str(", no sign-in service set");
        }
        if !missing.is_empty() {
            gaps += 1;
            line.push_str(&format!("; not: {}", missing.join(", ")));
        }
        if a["fleetListed"] == false {
            line.push_str(" (couldn't list the fleet)");
        }
        println!("{line}");
    }
    if gaps == 0 {
        println!("Every node has anchored every other node's keys: sends by name work with session names sealed.");
    } else {
        println!(
            "With session names sealed, a node can't send by name to the nodes after \"not\" on its line: those sends \
             are refused until it anchors them."
        );
    }
}
