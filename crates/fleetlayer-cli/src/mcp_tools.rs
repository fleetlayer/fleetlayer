//! Fleetlayer's own MCP tools come from the CLI's commands (`docs/mcp.md`): each command marked here is one tool, its
//! input schema built from the command's clap arguments (their help, type, defaults, choices and whether they're
//! required). The definitions live in `crates/fleetlayer-protocol/mcp-tools.json`, which the node serves; this test
//! fails when a marked command has no tool, a tool has no command, or a schema differs from the command's.
//! `FLEETLAYER_UPDATE_MCP_TOOLS=1` writes the file again.
//!
//! Adding a tool: mark the command here, give the node a handler for it (`fleetlayer-node`'s `mcp_server.rs`, whose
//! test fails for a tool without one), and say in `docs/mcp.md` what it does.

use clap::{Arg, ArgAction, CommandFactory};
use serde_json::{Map, Value, json};

/// One command offered as a tool.
pub(crate) struct Mark {
    /// The tool's name (`msg_send`).
    pub tool: &'static str,
    /// The command under `fleetlayer` (`["msg", "send"]`).
    pub path: &'static [&'static str],
    /// Arguments the tool leaves out: ones that only make sense in a shell (a file, stdin, a process ID, output
    /// formatting).
    pub skip: &'static [&'static str],
    /// Arguments the CLI takes as JSON text that the tool takes as a JSON object.
    pub objects: &'static [&'static str],
    /// The tool's description, where the command's own talks about the shell (`-` for stdin, what it prints).
    pub about: Option<&'static str>,
}

const fn mark(tool: &'static str, path: &'static [&'static str]) -> Mark {
    Mark { tool, path, skip: &[], objects: &[], about: None }
}

/// The tools, at most thirteen: each one's name and description are in every session's context. `ask` is the
/// thirteenth, since an agent without a shell needs it as much as one with.
pub(crate) const MARKED: &[Mark] = &[
    mark("msg_send", &["msg", "send"]),
    Mark {
        skip: &["format"],
        about: Some(
            "Every session on this node, one flat record each: sessionId, node, tab, cwd, status, input (empty, \
             draft, suggestion or unknown: draft is text typed and not sent), lastActiveAt, running, model when known. raw: the \
             node's own view.",
        ),
        ..mark("sessions", &["sessions"])
    },
    Mark {
        skip: &["tree", "format"],
        about: Some(
            "Sessions across the fleet, one flat record each (sessionId, node, tab, cwd, status, input, \
             lastActiveAt, running, model when known). find: sessions anywhere, ended ones too (kept a year), by words in their tab, folder or \
             summaries. raw: the control plane's view.",
        ),
        ..mark("fleet", &["fleet"])
    },
    mark("me", &["me"]),
    mark("transcript", &["transcript"]),
    mark("watch", &["watch"]),
    Mark {
        about: Some("Answer in a page's chat (what the person sees beside the page): say what changed, in Markdown."),
        ..mark("pages_reply", &["pages", "reply"])
    },
    Mark {
        skip: &["no_notify"],
        about: Some(
            "Start a session in a new tab, without taking focus from anyone. Answers once the agent takes input \
             (with a prompt, once its turn starts), with {node, tab, address, sessionId, promptError, \
             promptDelivered}; with wait, also {reply, replyStatus}: the first lines of its reply.",
        ),
        ..mark("session_start", &["session", "start"])
    },
    Mark { skip: &["no_notify"], ..mark("session_resume", &["session", "resume"]) },
    Mark {
        skip: &["pid"],
        objects: &["payload"],
        about: Some(
            "Take a lease before heavy or shared work (a build server's slot, a claim the person approves). It \
             follows this session: it ends when the session stops or stays idle too long. Release it when you're \
             done.",
        ),
        ..mark("lease_acquire", &["lease", "acquire"])
    },
    mark("lease_release", &["lease", "release"]),
    mark("lease_list", &["lease", "list"]),
    Mark {
        objects: &["form"],
        about: Some(
            "Ask the person something without stopping (instead of a question tool that blocks): one question from \
             the fields, or up to four as form {questions: [{question, kind (one, many, text, yesNo, done), options: \
             [{label, description?, preview?, recommended?: true on the one you recommend}], other?, header?}], title?, priority?, to?, replaces?}. \
             Answers at once with the question's ID; carry on or end your turn, and the answer arrives as a message.",
        ),
        ..mark("ask", &["ask"])
    },
];

fn help(a: &Arg) -> String {
    a.get_long_help().or(a.get_help()).map(|h| h.to_string()).unwrap_or_default()
}

/// One argument as a JSON Schema property.
fn property(a: &Arg, object: bool) -> Value {
    use std::any::TypeId;
    let mut p = Map::new();
    let parser = a.get_value_parser().type_id();
    let integer = [TypeId::of::<u64>(), TypeId::of::<u32>(), TypeId::of::<i64>(), TypeId::of::<i32>()]
        .iter()
        .any(|t| parser == *t);
    let flag = matches!(a.get_action(), ArgAction::SetTrue);
    let list = matches!(a.get_action(), ArgAction::Append);
    let one = if flag {
        json!({"type": "boolean"})
    } else if object {
        json!({"type": "object"})
    } else if integer && a.get_num_args().is_some_and(|n| n.min_values() == 0) {
        // A flag with an optional number (`--wait` or `--wait 90`): true, or the number.
        json!({"type": ["boolean", "integer"]})
    } else if integer {
        json!({"type": "integer"})
    } else {
        let mut s = json!({"type": "string"});
        let choices: Vec<String> = a.get_possible_values().iter().map(|v| v.get_name().to_string()).collect();
        if !choices.is_empty() {
            s["enum"] = json!(choices);
        }
        s
    };
    if list {
        p.insert("type".into(), json!("array"));
        p.insert("items".into(), one);
    } else {
        p.extend(one.as_object().cloned().unwrap_or_default());
    }
    let text = help(a);
    if !text.is_empty() {
        p.insert("description".into(), json!(text));
    }
    if !flag
        && !list
        && let Some(d) = a.get_default_values().first()
    {
        let d = d.to_string_lossy();
        p.insert(
            "default".into(),
            if integer { d.parse::<i64>().map(Value::from).unwrap_or(json!(d)) } else { json!(d) },
        );
    }
    Value::Object(p)
}

/// The tool definitions for every marked command, from the CLI's clap definitions.
pub(crate) fn generate() -> Value {
    let mut root = crate::Cli::command();
    root.build();
    let tools: Vec<Value> = MARKED
        .iter()
        .map(|m| {
            let mut cmd = &root;
            for name in m.path {
                cmd = cmd
                    .find_subcommand(name)
                    .unwrap_or_else(|| panic!("{}: `fleetlayer {}` isn't a command", m.tool, m.path.join(" ")));
            }
            let mut properties = Map::new();
            let mut required = vec![];
            for a in cmd.get_arguments() {
                let id = a.get_id().as_str();
                if a.is_global_set() || a.is_hide_set() || ["help", "version"].contains(&id) || m.skip.contains(&id) {
                    continue;
                }
                let p = property(a, m.objects.contains(&id));
                assert!(p["description"].is_string(), "{}: give {id} a doc comment: it's the tool's help", m.tool);
                properties.insert(id.to_string(), p);
                if a.is_required_set() {
                    required.push(id.to_string());
                }
            }
            for s in m.skip.iter().chain(m.objects) {
                assert!(
                    cmd.get_arguments().any(|a| a.get_id() == *s),
                    "{}: `fleetlayer {}` has no argument {s}",
                    m.tool,
                    m.path.join(" ")
                );
            }
            let about = match m.about {
                Some(a) => a.to_string(),
                None => cmd.get_long_about().or(cmd.get_about()).map(|h| h.to_string()).unwrap_or_default(),
            };
            let mut schema = json!({"type": "object", "properties": properties});
            if !required.is_empty() {
                schema["required"] = json!(required);
            }
            json!({"name": m.tool, "description": about, "inputSchema": schema})
        })
        .collect();
    Value::Array(tools)
}

#[test]
fn every_marked_command_is_a_tool_with_its_schema() {
    let generated = generate();
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../fleetlayer-protocol/mcp-tools.json");
    if std::env::var_os("FLEETLAYER_UPDATE_MCP_TOOLS").is_some() {
        std::fs::write(path, serde_json::to_string_pretty(&generated).unwrap() + "\n").unwrap();
        return;
    }
    let served = fleetlayer_protocol::mcp::tools();
    let names = |v: &Value| -> Vec<String> {
        v.as_array().into_iter().flatten().filter_map(|t| t["name"].as_str().map(String::from)).collect()
    };
    assert_eq!(names(&served), names(&generated), "the tools served aren't the commands marked for MCP");
    for (s, g) in served.as_array().unwrap().iter().zip(generated.as_array().unwrap()) {
        assert_eq!(
            s, g,
            "the {} tool differs from its command: run this test with FLEETLAYER_UPDATE_MCP_TOOLS=1",
            g["name"]
        );
    }
}

#[test]
fn tools_have_unique_names_and_stay_few() {
    let mut names: Vec<&str> = MARKED.iter().map(|m| m.tool).collect();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), MARKED.len());
    assert!(MARKED.len() <= 13, "keep the core set small: every tool's name and description is in every session");
}
