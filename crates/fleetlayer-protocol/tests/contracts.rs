//! Breaks in contracts since the last snapshot (docs/compatibility.md). Each contract with schemas
//! (`contract::schemas`) has a snapshot in `schemas/<contract>.json`, taken at a release. This test compares the
//! schemas this build has with it and reports what changed: during alpha only reported (in the test's output, and on
//! the CI run's summary page); in beta it fails on a break whose contract version wasn't bumped; in stable on any break.
//!
//! `scripts/check-contracts` prints the report; `scripts/check-contracts snapshot` takes new snapshots (at a release),
//! from what [`print_snapshots`] prints.

use fleetlayer_protocol::contract::{self, Stability};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::PathBuf;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("schemas")
}

#[test]
fn contracts_break_only_as_their_stage_allows() {
    let schemas = contract::schemas();
    let mut report = Vec::new();
    let mut failures = Vec::new();
    for (name, messages) in &schemas {
        let c = contract::get(name);
        let path = dir().join(format!("{name}.json"));
        let Ok(text) = std::fs::read_to_string(&path) else {
            failures.push(format!(
                "{name}: no snapshot at {}; take one with scripts/check-contracts snapshot",
                path.display()
            ));
            continue;
        };
        let snapshot: Value = serde_json::from_str(&text).unwrap();
        let mut changes = Changes::default();
        let old = snapshot["messages"].as_object().cloned().unwrap_or_default();
        for (message, schema) in messages {
            match old.get(*message) {
                Some(was) => changes.compare(message, was, was, schema, schema),
                None => changes.added.push(format!("{message}: a new message")),
            }
        }
        for message in old.keys().filter(|m| !messages.contains_key(m.as_str())) {
            changes.breaks.push(format!("{message}: removed"));
        }
        if changes.breaks.is_empty() && changes.added.is_empty() {
            continue;
        }
        let from = snapshot["from"].as_str().unwrap_or("?");
        let bumped = snapshot["version"].as_u64().is_some_and(|v| v < u64::from(c.version));
        let fails = !changes.breaks.is_empty()
            && match c.stability {
                Stability::Alpha => false,
                Stability::Beta => !bumped,
                Stability::Stable => true,
            };
        report.push(format!("### {name} ({:?}, version {}) since {from}", c.stability, c.version));
        report.extend(changes.breaks.iter().map(|b| format!("- break: {b}")));
        report.extend(changes.added.iter().map(|a| format!("- addition: {a}")));
        if fails {
            failures.push(format!(
                "{name}: a break in a {:?} contract{}",
                c.stability,
                if bumped { "" } else { " without a version bump" }
            ));
        }
    }
    if !report.is_empty() {
        let text = format!("## Contract changes since the last snapshot\n\n{}\n", report.join("\n"));
        println!("{text}");
        if let Ok(summary) = std::env::var("GITHUB_STEP_SUMMARY") {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(summary) {
                let _ = writeln!(f, "{text}");
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Each contract's snapshot as this build would take it, one per line after `@@@ <contract>`: read by
/// `scripts/check-contracts snapshot`, which writes them to `schemas/` with the release they're from.
#[test]
#[ignore = "run by scripts/check-contracts snapshot"]
fn print_snapshots() {
    for (name, messages) in contract::schemas() {
        let snapshot = json!({"version": contract::get(name).version, "messages": messages});
        println!("@@@ {name}\n{snapshot}");
    }
}

/// What changed between two schemas, each judged by whether a build on the other side would still read it.
#[derive(Default)]
struct Changes {
    breaks: Vec<String>,
    added: Vec<String>,
}

impl Changes {
    /// Compares `old` (in the snapshot whose root is `old_root`) with `new`, at `path`.
    fn compare(&mut self, path: &str, old_root: &Value, old: &Value, new_root: &Value, new: &Value) {
        let (old, new) = (resolve(old_root, old), resolve(new_root, new));
        let (old_types, new_types) = (types(old), types(new));
        if old_types != new_types {
            let widened_to_null = new_types.contains("null")
                && old_types.iter().all(|t| new_types.contains(t))
                && new_types.len() == old_types.len() + 1;
            if widened_to_null {
                self.added.push(format!("{path}: may now be null"));
            } else {
                self.breaks.push(format!("{path}: type {old_types:?} became {new_types:?}"));
            }
        }
        let (old_enum, new_enum) = (values(old), values(new));
        for v in old_enum.difference(&new_enum) {
            self.breaks.push(format!("{path}: value {v} removed"));
        }
        for v in new_enum.difference(&old_enum).filter(|_| !old_enum.is_empty()) {
            self.added.push(format!("{path}: value {v} added"));
        }
        if old.get("additionalProperties") != Some(&Value::Bool(false))
            && new.get("additionalProperties") == Some(&Value::Bool(false))
        {
            self.breaks.push(format!("{path}: now refuses fields it doesn't know"));
        }
        let (old_props, new_props) = (props(old), props(new));
        let (old_req, new_req) = (required(old), required(new));
        for (name, was) in &old_props {
            let at = format!("{path}.{name}");
            match new_props.iter().find(|(n, _)| n == name) {
                Some((_, now)) => self.compare(&at, old_root, was, new_root, now),
                None => self.breaks.push(format!("{at}: removed")),
            }
        }
        for (name, _) in new_props.iter().filter(|(n, _)| !old_props.iter().any(|(o, _)| o == n)) {
            let at = format!("{path}.{name}");
            if new_req.contains(name) {
                self.breaks.push(format!("{at}: a new required field"));
            } else {
                self.added.push(format!("{at}: a new optional field"));
            }
        }
        for name in new_req.difference(&old_req).filter(|n| old_props.iter().any(|(o, _)| o == *n)) {
            self.breaks.push(format!("{path}.{name}: now required"));
        }
        for name in old_req.difference(&new_req).filter(|n| new_props.iter().any(|(o, _)| o == *n)) {
            self.added.push(format!("{path}.{name}: now optional"));
        }
        if let (Some(a), Some(b)) = (old.get("items"), new.get("items")) {
            self.compare(&format!("{path}[]"), old_root, a, new_root, b);
        }
        for key in ["anyOf", "oneOf"] {
            if let (Some(Value::Array(a)), Some(Value::Array(b))) = (old.get(key), new.get(key))
                && a.len() == b.len()
            {
                for (i, (x, y)) in a.iter().zip(b).enumerate() {
                    self.compare(&format!("{path}<{i}>"), old_root, x, new_root, y);
                }
            }
        }
    }
}

/// `schema`, with a `$ref` into the root's `$defs` followed.
fn resolve<'a>(root: &'a Value, schema: &'a Value) -> &'a Value {
    match schema.get("$ref").and_then(Value::as_str).and_then(|r| r.strip_prefix("#/$defs/")) {
        Some(name) => root["$defs"].get(name).map_or(schema, |s| resolve(root, s)),
        None => schema,
    }
}

fn types(schema: &Value) -> BTreeSet<String> {
    match schema.get("type") {
        Some(Value::String(t)) => BTreeSet::from([t.clone()]),
        Some(Value::Array(ts)) => ts.iter().filter_map(Value::as_str).map(String::from).collect(),
        _ => BTreeSet::new(),
    }
}

fn values(schema: &Value) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = schema["enum"].as_array().into_iter().flatten().map(Value::to_string).collect();
    out.extend(schema.get("const").map(Value::to_string));
    out
}

fn props(schema: &Value) -> Vec<(String, Value)> {
    schema["properties"]
        .as_object()
        .map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default()
}

fn required(schema: &Value) -> BTreeSet<String> {
    schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect()
}

/// The rules themselves, on small schemas.
#[test]
fn the_rules_tell_a_break_from_an_addition() {
    let old = json!({"type": "object", "properties": {"a": {"type": "string"}, "b": {"type": "integer"},
        "k": {"enum": ["x", "y"]}}, "required": ["a"]});
    let new = json!({"type": "object", "properties": {"a": {"type": ["string", "null"]}, "b": {"type": "string"},
        "c": {"type": "string"}, "d": {"type": "string"}, "k": {"enum": ["x", "z"]}}, "required": ["a", "d"],
        "additionalProperties": false});
    let mut c = Changes::default();
    c.compare("M", &old, &old, &new, &new);
    assert_eq!(
        c.breaks,
        [
            "M: now refuses fields it doesn't know",
            "M.b: type {\"integer\"} became {\"string\"}",
            "M.k: value \"y\" removed",
            "M.d: a new required field",
        ]
    );
    assert_eq!(c.added, ["M.a: may now be null", "M.k: value \"z\" added", "M.c: a new optional field"]);
    let mut c = Changes::default();
    c.compare("M", &new, &new, &old, &old);
    assert!(c.breaks.contains(&"M.c: removed".to_string()), "{:?}", c.breaks);
}
