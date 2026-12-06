//! `fleetlayer ask`: ask the person something without stopping (sc-10149). The question goes to the `questions` tool
//! this session's own node shares (the questions plugin, `docs/plugins/questions.md`), shows on the session in the person's apps,
//! and the answer comes back to the session as a message. Like `fleetlayer lease`, each call opens the tool through
//! the node's tools socket, so the control plane checks and audits it.

use std::path::Path;

use clap::{Args, Subcommand};
use serde_json::{Value, json};

use crate::lease::call_tool;

#[derive(Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct AskArgs {
    #[command(subcommand)]
    command: Option<AskCommand>,
    /// The question, for one question from the flags below. For up to four at once, give them as JSON with --form.
    question: Option<String>,
    /// Options to choose from (two to eight; repeat the flag). None: a yes-or-no question, or --text.
    #[arg(long = "option")]
    options: Vec<String>,
    /// Any number of the options may be chosen.
    #[arg(long)]
    many: bool,
    /// Asks for their own words, with no options.
    #[arg(long, conflicts_with_all = ["options", "many"])]
    text: bool,
    /// The option you recommend, by its number from 1.
    #[arg(long)]
    recommend: Option<u32>,
    /// They choose an option, with no answer in their own words.
    #[arg(long)]
    no_other: bool,
    /// A short label for the question (up to 24 characters).
    #[arg(long)]
    header: Option<String>,
    /// A title for the whole form.
    #[arg(long)]
    title: Option<String>,
    /// low, normal or high.
    #[arg(long)]
    priority: Option<String>,
    /// The handle of the one person who may answer.
    #[arg(long)]
    to: Option<String>,
    /// The ID of an open question of this session's that this one replaces.
    #[arg(long)]
    replaces: Option<String>,
    /// The whole question as JSON (`-` reads stdin): {questions: [{question, kind, options, recommended, other,
    /// header}], title?, priority?, to?, replaces?}.
    #[arg(long, conflicts_with_all = ["question", "options", "many", "text", "recommend", "no_other", "header", "title", "priority", "to", "replaces"])]
    form: Option<String>,
}

#[derive(Subcommand)]
enum AskCommand {
    /// This session's questions, or one by its ID: open, answered (with the answer) or withdrawn.
    Status { id: Option<String> },
    /// Withdraw an open question of this session's.
    Cancel { id: String },
    /// Claude Code's `PreToolUse` hook on `AskUserQuestion` (installed by the claude-code plugin's `ask: true`): reads
    /// the hook's JSON on stdin and, where this node's questions plugin serves the session, refuses the question with
    /// how to ask it with `fleetlayer ask` instead. Prints nothing (the question goes ahead) anywhere else.
    #[command(hide = true)]
    Hook,
}

const CLIENT: &str = "fleetlayer ask";

/// The `questions` tool on this session's own node: questions belong to the node the session runs on.
async fn own_tool(socket: &Path) -> anyhow::Result<(String, String)> {
    Ok(own_tools(socket).await?.0)
}

/// [`own_tool`], and the presence tool this session may use, if any.
pub(crate) async fn own_tools(socket: &Path) -> anyhow::Result<((String, String), Option<(String, String)>)> {
    let stream = tokio::net::UnixStream::connect(socket).await.map_err(|e| {
        anyhow::anyhow!("can't reach the node at {} ({e}). Is fleetlayer-node running?", socket.display())
    })?;
    let (r, w) = stream.into_split();
    let (peer, _task) = fleetlayer_plugin::connect(r, w, std::sync::Arc::new(crate::NoRequests));
    let v: Value = crate::ask(&peer, "node/me", &json!({"caller": crate::caller()})).await?;
    let node = v["node"].as_str().unwrap_or_default().to_string();
    // A session the node doesn't know (a `claude` it didn't start) can't ask through its questions plugin, which takes
    // questions only from the node's own sessions.
    anyhow::ensure!(v["caller"] != "-", "{node} doesn't know this session, so its questions plugin can't ask for it");
    let tools: Vec<&str> = v["me"]["tools"].as_array().into_iter().flatten().filter_map(|t| t["name"].as_str()).collect();
    anyhow::ensure!(
        tools.contains(&format!("questions@{node}").as_str()),
        "{node} doesn't share a questions tool with this session: its questions plugin isn't set up \
         (docs: fleetlayer-questions)"
    );
    let presence = tools
        .iter()
        .filter_map(|t| t.rsplit_once('@'))
        .find(|(tool, _)| *tool == "presence")
        .map(|(t, n)| (t.to_string(), n.to_string()));
    Ok((("questions".into(), node), presence))
}

pub async fn run(socket: &Path, args: AskArgs, as_json: bool) -> anyhow::Result<()> {
    if matches!(args.command, Some(AskCommand::Hook)) {
        return crate::ask_hook::run(socket).await;
    }
    let target = own_tool(socket).await?;
    let call = |name: &'static str, a: Value| {
        let target = target.clone();
        async move { call_tool(socket, &target, CLIENT, name, a).await }
    };
    let (op, v) = match args.command {
        Some(AskCommand::Status { id }) => ("status", call("status", json!({"id": id})).await?),
        Some(AskCommand::Cancel { id }) => ("cancel", call("cancel", json!({"id": id})).await?),
        Some(AskCommand::Hook) => return Ok(()),
        None => ("ask", call("ask", form(&args)?).await?),
    };
    if as_json {
        println!("{}", serde_json::to_string_pretty(&v)?);
        return Ok(());
    }
    let id = v["id"].as_str().unwrap_or("?");
    if op == "ask" {
        println!("Asked: question {id} is on this session. Carry on: the answer comes here as a message.");
    } else if op == "cancel" {
        println!("Question {id} withdrawn.");
    } else {
        let list = v["questions"].as_array().cloned().unwrap_or_else(|| vec![v.clone()]);
        if list.is_empty() {
            println!("This session has no questions.");
        }
        for q in &list {
            let title = q["title"].as_str().map(|t| format!(" \"{t}\"")).unwrap_or_default();
            println!("{}{title}: {}", q["id"].as_str().unwrap_or("?"), q["state"].as_str().unwrap_or("?"));
            for line in q["answer"].as_array().into_iter().flatten() {
                println!("  {}", line.as_str().unwrap_or(""));
            }
        }
    }
    Ok(())
}

/// The question to send, from --form or the flags.
fn form(a: &AskArgs) -> anyhow::Result<Value> {
    if let Some(f) = &a.form {
        let text = if f == "-" { std::io::read_to_string(std::io::stdin())? } else { f.clone() };
        return Ok(serde_json::from_str(&text)?);
    }
    let question = a.question.as_deref().ok_or_else(|| anyhow::anyhow!("what's the question? (or --form)"))?;
    anyhow::ensure!(!(a.many && a.options.is_empty()), "--many needs the options to choose from (--option)");
    let kind = match (a.text, a.options.is_empty(), a.many) {
        (true, ..) => "text",
        (_, true, _) => "yesNo",
        (_, false, true) => "many",
        (_, false, false) => "one",
    };
    let options: Vec<Value> = a.options.iter().map(|o| json!({"label": o})).collect();
    let mut q = json!({"question": question, "kind": kind, "options": options, "other": !a.no_other});
    if let Some(h) = &a.header {
        q["header"] = json!(h);
    }
    if let Some(r) = a.recommend {
        anyhow::ensure!(r >= 1, "--recommend counts from 1");
        q["recommended"] = json!(r - 1);
    }
    let mut v = json!({"questions": [q]});
    for (k, val) in [("title", &a.title), ("priority", &a.priority), ("to", &a.to), ("replaces", &a.replaces)] {
        if let Some(val) = val {
            v[k] = json!(val);
        }
    }
    Ok(v)
}
