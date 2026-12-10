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
    /// Options to choose from (two to eight; repeat the flag). None: a yes-or-no question, --text or --done.
    #[arg(long = "option")]
    options: Vec<String>,
    /// Any number of the options may be chosen.
    #[arg(long)]
    many: bool,
    /// Asks for their own words, with no options.
    #[arg(long, conflicts_with_all = ["options", "many"])]
    text: bool,
    /// A step for them to do (create a token, sign in somewhere): one "Done" button they press when it's done, or
    /// their own words instead. Use it for "do this and tell me", never a yes-or-no question.
    #[arg(long, conflicts_with_all = ["options", "many", "text", "recommend"])]
    done: bool,
    /// The option you recommend, by its number from 1.
    #[arg(long)]
    recommend: Option<u32>,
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
    /// Replace it even while someone is typing an answer (they keep what they typed). Without it, the questions
    /// plugin refuses for a moment and says who's typing.
    #[arg(long, requires = "replaces")]
    force: bool,
    /// Where they can do it: anywhere, desk (their computer, not the phone) or machine:<node>. Left out, it's read from
    /// --needs and the text (Touch ID or the Mac's browser mean desk; 1Password and passkeys work on the phone too).
    #[arg(long = "where", id = "where", value_name = "WHERE")]
    place: Option<String>,
    /// What doing it takes, comma-separated: touch-id, 1password, passkey, browser. Left out, it's read from the text.
    #[arg(long, value_delimiter = ',')]
    needs: Vec<String>,
    /// A page for them to look at, <space>/<folder>: the question becomes a step ticked Done once they've looked.
    #[arg(long)]
    page: Option<String>,
    /// The whole question as JSON (`-` reads stdin): {questions: [{question, kind, options: [{label, description?,
    /// recommended?: true}], header}], title?, priority?, to?, replaces?, where?, page?, needs?}.
    #[arg(long, conflicts_with_all = ["question", "options", "many", "text", "done", "recommend", "header", "title", "priority", "to", "replaces", "where", "page", "needs"])]
    form: Option<String>,
}

#[derive(Subcommand)]
enum AskCommand {
    /// This session's questions, or one by its ID: open, answered (with the answer) or withdrawn.
    #[command(visible_alias = "list")]
    Status { id: Option<String> },
    /// Withdraw an open question of this session's. While someone is typing an answer to it, it's refused for a
    /// moment, saying who: wait, or withdraw it anyway with --force.
    Cancel {
        id: String,
        /// Withdraw it even while someone is typing an answer.
        #[arg(long)]
        force: bool,
    },
    /// Every question waiting for a person here, this session's first. It's what a terminal shows above the prompt,
    /// for the sessions this node may see (sc-10596). --json gives `{questions: [{sessionId, node, tab, address, mine, form}]}`.
    Pending {
        /// Keep going: print the list again each time it changes (a JSON line each with --json), woken by the control
        /// control plane, never by polling.
        #[arg(long)]
        follow: bool,
    },
    /// Answer a question waiting on a session, from this session's terminal (what Claude Code's Fleetlayer plugin
    /// sends when the person answers above the prompt), or dismiss it with --dismiss. It's taken as a message from
    /// this session would be, and the asking session is told it was answered (or dismissed) from this terminal. A
    /// question whose session has ended stays open: answering it resumes that session with the answer.
    Answer {
        /// The asking session: `<tab or session ID>@<node>`, as `ask pending` names it.
        to: String,
        /// The question's ID (`q_3`).
        id: String,
        /// The question's version, as `ask pending` showed it (not needed with --dismiss)
        #[arg(long, required_unless_present = "dismiss")]
        version: Option<u32>,
        /// One answer per question, as JSON: `[{"chosen": [0]}, {"text": "eu first"}]` (options by index from 0).
        #[arg(long, required_unless_present = "dismiss", conflicts_with = "dismiss")]
        answers: Option<String>,
        /// Dismiss the question instead of answering it: it leaves every screen, and its asker is told who
        /// dismissed it.
        #[arg(long)]
        dismiss: bool,
    },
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
    let tools: Vec<&str> =
        v["me"]["tools"].as_array().into_iter().flatten().filter_map(|t| t["name"].as_str()).collect();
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
    if let Some(AskCommand::Pending { follow }) = args.command {
        return crate::ask_pending::run(socket, follow, as_json).await;
    }
    if let Some(AskCommand::Answer { to, id, version, answers, dismiss }) = args.command {
        let reply = match answers {
            Some(a) if !dismiss => crate::ask_pending::Reply::Answers(a),
            _ => crate::ask_pending::Reply::Dismiss,
        };
        return crate::ask_pending::answer(socket, &to, &id, version, reply, as_json).await;
    }
    let target = own_tool(socket).await?;
    let call = |name: &'static str, a: Value| {
        let target = target.clone();
        async move { call_tool(socket, &target, CLIENT, name, a).await }
    };
    let (op, v) = match args.command {
        Some(AskCommand::Status { id }) => ("status", call("status", json!({"id": id})).await?),
        Some(AskCommand::Cancel { id, force }) => {
            ("cancel", call("cancel", json!({"id": id, "force": force, "cli": true})).await?)
        }
        Some(AskCommand::Hook | AskCommand::Pending { .. } | AskCommand::Answer { .. }) => return Ok(()),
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
    if let Some(problem) = a.question.as_deref().and_then(not_a_question) {
        anyhow::bail!(problem);
    }
    let flags = fleetlayer_protocol::forms::AskFlags {
        question: a.question.clone(),
        options: a.options.clone(),
        many: a.many,
        text: a.text,
        done: a.done,
        recommend: a.recommend.map(u64::from),
        header: a.header.clone(),
        title: a.title.clone(),
        priority: a.priority.clone(),
        to: a.to.clone(),
        replaces: a.replaces.clone(),
        place: a.place.clone(),
        page: a.page.clone(),
        needs: a.needs.clone(),
        force: a.force,
    };
    let mut form = fleetlayer_protocol::forms::ask_form(&flags).map_err(|e| anyhow::anyhow!("{e}"))?;
    // So a refusal names the flag (--force) rather than the MCP tool's field; the plugin drops it.
    if flags.replaces.is_some() {
        form["cli"] = serde_json::json!(true);
    }
    Ok(form)
}

/// Why a question given on the command line isn't one: a single word with no question mark is almost always a
/// mistyped subcommand (`fleetlayer ask ls` sent the person a question reading "ls", 8 Dec 2026), never something to
/// put in front of them.
fn not_a_question(question: &str) -> Option<String> {
    let q = question.trim();
    if q.contains(char::is_whitespace) || q.contains('?') {
        return None;
    }
    Some(format!(
        "\"{q}\" isn't a question, so nothing was asked. Ask in a full sentence (a question ends with \"?\", a step \
         with --done says what to do), or use a subcommand: status (alias list) for this session's questions, pending \
         for every question waiting on a person, cancel <id> to withdraw one"
    ))
}

#[cfg(test)]
mod tests {
    use super::not_a_question;

    #[test]
    fn a_lone_word_is_a_mistyped_subcommand_not_a_question() {
        for word in ["list", "ls", "show", "help", " pending ", "Deploy"] {
            let problem = not_a_question(word).unwrap();
            assert!(problem.contains("nothing was asked") && problem.contains("status (alias list)"), "{problem}");
        }
        for question in ["Deploy?", "Deploy the EU rack now", "Create the deploy key in GitHub"] {
            assert_eq!(not_a_question(question), None, "{question}");
        }
    }
}
