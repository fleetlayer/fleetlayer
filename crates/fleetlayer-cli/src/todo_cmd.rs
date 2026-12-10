//! `fleetlayer todo done`: what you answered on Needs you to this machine's sessions, newest first (sc-11953). The
//! machine's owner's history, from its sessions only; the apps and the dashboard show all of it.

use std::path::Path;

use serde_json::{Value, json};

#[derive(Debug, clap::Subcommand)]
pub enum TodoCommand {
    /// What you answered or ticked done, newest first.
    ///
    /// Questions, tasks, prompts and approvals, from this machine's sessions.
    Done {
        /// Only those whose title, answer or session hold every word.
        #[arg(short, long)]
        q: Option<String>,
        /// How many (at most 500).
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
}

pub async fn run(socket: &Path, command: TodoCommand, as_json: bool) -> anyhow::Result<()> {
    let TodoCommand::Done { q, limit } = command;
    let stream = tokio::net::UnixStream::connect(socket).await.map_err(|e| {
        anyhow::anyhow!("can't reach the node at {} ({e}). Is fleetlayer-node running?", socket.display())
    })?;
    let (r, w) = stream.into_split();
    let (peer, _task) = fleetlayer_plugin::connect(r, w, std::sync::Arc::new(crate::NoRequests));
    let p = json!({"q": q, "limit": limit});
    let v: Value = crate::ask(&peer, "node/todo_done", &p).await.map_err(|e| anyhow::anyhow!("{}", e.message))?;
    if as_json {
        crate::to_stdout(format_args!("{v}\n"));
        return Ok(());
    }
    let items = v["items"].as_array().cloned().unwrap_or_default();
    if items.is_empty() {
        crate::to_stdout(format_args!("Nothing answered yet.\n"));
    }
    for i in &items {
        crate::to_stdout(format_args!("{}\n", line(i)));
    }
    Ok(())
}

/// One row: when, what it was and where, then the answer on the next line.
pub fn line(i: &Value) -> String {
    let when = i["doneAt"]
        .as_i64()
        .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
        .map(|t| t.strftime("%-d %b %H:%M").to_string())
        .unwrap_or_default();
    let session = &i["session"];
    let place = match (session["name"].as_str(), session["node"].as_str()) {
        (Some(name), Some(node)) => format!(" · {name}@{node}"),
        _ => String::new(),
    };
    let kind = i["kind"].as_str().unwrap_or("question");
    let title = i["title"].as_str().map(str::to_string).unwrap_or_else(|| format!("A {kind} (sealed)"));
    let answer = i["answerText"].as_str().unwrap_or("").replace('\n', "; ");
    if answer.is_empty() {
        format!("{when}  {title}{place}")
    } else {
        format!("{when}  {title}{place}\n        {answer}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_shows_when_what_where_and_the_answer() {
        let at = jiff::Timestamp::from_second(1_765_350_000).unwrap().as_millisecond();
        let i = json!({"kind": "question", "title": "Which database?", "answerText": "SQLite\nit's small",
            "doneAt": at, "session": {"name": "deploy", "node": "workers"}});
        assert_eq!(line(&i), "10 Dec 07:00  Which database? · deploy@workers\n        SQLite; it's small");
        let sealed = json!({"kind": "task", "doneAt": at, "sealed": true, "session": null});
        assert_eq!(line(&sealed), "10 Dec 07:00  A task (sealed)");
    }
}
