//! `fleetlayer --help`: the commands in four groups (Start here, Everyday, Your fleet, Admin), one line each, on one
//! 80x24 screen; `fleetlayer help --all` lists every command the same way. Each command's one line lives here, in
//! `COMMANDS`; its doc comment in `main.rs` stays the whole description, shown by `fleetlayer <command> --help`.

use clap::Command;

/// The groups, in the order they're shown.
const GROUPS: [&str; 4] = ["Start here", "Everyday", "Your fleet", "Admin"];

/// Every visible command: its group (an index into `GROUPS`), name, one line, and whether `fleetlayer --help` shows it
/// (the rest appear in `fleetlayer help --all`). A test checks this against the command line, both ways.
const COMMANDS: &[(usize, &str, &str, bool)] = &[
    (0, "up", "Start Fleetlayer on this machine (`down` stops it)", true),
    (0, "status", "Whether Fleetlayer is running here, and its parts", true),
    (0, "phone", "Connect your phone: a QR code to scan", false),
    (0, "down", "Stop what `up` started; every file stays", false),
    (0, "help", "This list; `help --all` for every command", false),
    (1, "session", "Start, resume, hand off or close a session", true),
    (1, "msg", "Message another session", true),
    (1, "ask", "Ask the person a question; the answer arrives as a message", true),
    (1, "watch", "Be told once: a session stops, a CI run ends, an alert", true),
    (1, "subscribe", "Every CI result or event as a message, until you stop", true),
    (1, "lease", "Take a slot on a shared build machine, or a lock", true),
    (1, "sessions", "The sessions on this machine", false),
    (1, "attach", "Watch or drive a session's terminal", false),
    (1, "unsubscribe", "Undo a subscription", false),
    (1, "unwatch", "Remove a watch before it fires", false),
    (1, "events", "The channel events this session missed", false),
    (1, "presence", "Whether the person is at their desk, away or asleep", false),
    (1, "todo", "What the person answered on Needs you, here", false),
    (1, "me", "What this session may use from here", false),
    (1, "inbox", "Read this session's messages, for an agent with no terminal", false),
    (2, "fleet", "Every machine and session in the fleet", true),
    (2, "find", "Find any session, ended ones too", true),
    (2, "pages", "Show a person a page: a report, screenshots, a mock-up", true),
    (2, "transcript", "Read part of another session's transcript", false),
    (2, "transcript-search", "Search every transcript on a machine for a text", false),
    (2, "summaries", "Search session summaries, or one session's timeline", false),
    (2, "machines", "Rent a machine for a job, pause it when done", false),
    (2, "run", "Run a command another machine shares", false),
    (2, "commands", "The commands other machines share with you", false),
    (2, "tools", "Shared tools: call one, list them, offer one", false),
    (2, "mcp", "Use a shared tool as this session's MCP server", false),
    (2, "secrets", "Run a command with the secrets this machine gets", false),
    (2, "readings", "The newest readings, such as Claude usage", false),
    (2, "usage", "The overflow account's daily cap", false),
    (2, "subscriptions", "Every subscription in the fleet", false),
    (2, "watches", "This machine's sessions' watches", false),
    (2, "endpoints", "The webhook endpoints you may read", false),
    (2, "endpoint", "A webhook endpoint's settings", false),
    (2, "notify", "Notification settings: which events, which devices", false),
    (2, "icon", "Sessions' icons", false),
    (2, "instructions", "The instructions every agent reads", false),
    (2, "role", "Open or close a role's approved window (sudo mode)", false),
    (2, "node", "Drain a machine before it pauses or stops", false),
    (3, "admin", "People, teams, machines and access rules", true),
    (3, "move", "Move one part of Fleetlayer to another machine", false),
    (3, "services", "Every web service here and where it runs", false),
    (3, "plane", "Who administers the fleet, and its recovery kit", false),
    (3, "recover", "Make this computer the only admin, with your recovery kit", false),
    (3, "identity", "This machine's identity for short-lived tokens", false),
    (3, "contracts", "The protocol versions this build speaks", false),
];

/// Examples shown before the flags in a front-page command's help (`fleetlayer <command> -h`): what it's for, then
/// the command line. A test runs every one through the command line's own checks.
const EXAMPLES: &[(&str, &[(&str, &str)])] = &[
    (
        "up",
        &[
            ("Run everything on this machine", "fleetlayer up"),
            (
                "Join a fleet that runs elsewhere",
                "fleetlayer up --join wss://control.example/v1/link --token-file node.token",
            ),
        ],
    ),
    (
        "session",
        &[
            (
                "Start a session on another machine, with its first prompt",
                "fleetlayer session start --on server --tab ci --cwd /srv --prompt \"Fix CI\"",
            ),
            (
                "Hand your work to a new session on another machine",
                "fleetlayer session handoff --to server --note \"Over to you\"",
            ),
            ("Resume an ended session by its ID", "fleetlayer session resume 4f2c9e1a-…"),
            ("Close a session you started", "fleetlayer session close review@server"),
        ],
    ),
    (
        "msg",
        &[("Message another session", "fleetlayer msg send --to review@server \"The build is green: over to you.\"")],
    ),
    (
        "ask",
        &[
            ("A yes-or-no question", "fleetlayer ask \"Ship it today?\""),
            (
                "Choices, with the one you recommend",
                "fleetlayer ask \"Which one?\" --option SQLite --option Postgres --recommend 1",
            ),
            ("A step only they can do", "fleetlayer ask \"Approve the sign-in on your phone\" --done"),
        ],
    ),
    (
        "watch",
        &[
            ("Be told when another session stops working", "fleetlayer watch --session planning@laptop"),
            ("Be told about the next alert, or after two hours that none came", "fleetlayer watch alerts --for 2h"),
        ],
    ),
    (
        "subscribe",
        &[
            ("This commit's CI results, then it ends", "fleetlayer subscribe ci --commit"),
            (
                "Only this branch's failed CI runs, and its pull request's reviews",
                "fleetlayer subscribe ci --branch --failures",
            ),
            ("Stop", "fleetlayer unsubscribe ci --branch"),
        ],
    ),
    (
        "lease",
        &[
            ("Hold a build slot for one command", "fleetlayer lease run build-server -- cargo test"),
            ("Take one now, release it later", "fleetlayer lease acquire build-server --reason \"cargo test\" --wait"),
        ],
    ),
    (
        "fleet",
        &[
            ("Who's working right now", "fleetlayer fleet --status working"),
            ("Each session under the one that started it", "fleetlayer fleet --tree"),
        ],
    ),
    ("find", &[("Sessions that worked on something, ended ones too", "fleetlayer find \"cli help\" --since 3d")]),
    ("pages", &[("Show your person a report", "fleetlayer pages push ./2026-12-08-report --space personal")]),
];

/// Flags of a front-page command left out of its `-h`, being rarely used (`--help` still lists them).
const RARE_FLAGS: &[(&str, &[&str])] = &[
    // Joining with these follows a guide that names them.
    ("up", &["root", "plane"]),
    ("ask", &["form", "replaces", "header", "title"]),
    ("subscribe", &["remote", "target", "start", "cwd", "harness", "actions", "skip_authors", "subject"]),
    (
        "unsubscribe",
        &["remote", "target", "start", "cwd", "harness", "actions", "skip_authors", "subject", "each", "within"],
    ),
];

/// The first sentence of a description: up to its first full stop, colon, semicolon or bracket.
fn first_sentence(text: &str) -> String {
    let text = text.trim();
    let mut end = text.len();
    for stop in [". ", ": ", "; ", " ("] {
        if let Some(i) = text.find(stop) {
            end = end.min(i);
        }
    }
    text[..end].trim_end_matches('.').to_string()
}

/// A front-page command, and every command under it, made short for `-h`: each subcommand's and flag's first
/// sentence, with the whole text kept for `--help`; and its examples before the flags.
fn shorten(cmd: Command) -> Command {
    let mut cmd = cmd;
    let subs: Vec<String> = cmd.get_subcommands().map(|c| c.get_name().to_string()).collect();
    for name in subs {
        cmd = cmd.mut_subcommand(name, |c| {
            let long = c.get_long_about().or(c.get_about()).map(|a| a.to_string());
            let c = match long {
                Some(long) => c.about(first_sentence(&long)).long_about(long),
                None => c,
            };
            shorten(c)
        });
    }
    let rare = RARE_FLAGS.iter().find(|r| r.0 == cmd.get_name()).map(|r| r.1).unwrap_or(&[]);
    let args: Vec<_> = cmd.get_arguments().map(|a| a.get_id().clone()).collect();
    for id in args {
        let hide = rare.contains(&id.as_str());
        cmd = cmd.mut_arg(id, |a| {
            let mut long = a.get_long_help().or(a.get_help()).map(|h| h.to_string());
            // The environment variable is said in words in the long help, not as clap's `[env: …]` on every line.
            let env = a.get_env().map(|e| e.to_string_lossy().to_string());
            if let (Some(text), Some(env)) = (long.as_mut(), env.as_ref())
                && !text.contains(&format!("${env}"))
            {
                // Clap drops a one-sentence description's full stop.
                if !text.ends_with('.') {
                    text.push('.');
                }
                text.push_str(&format!(" Also read from ${env}."));
            }
            let a = if env.is_some() { a.hide_env(true) } else { a };
            let a = match long {
                Some(long) => a.help(first_sentence(&long)).long_help(long),
                None => a,
            };
            if hide { a.hide_short_help(true) } else { a }
        });
    }
    if let Some((_, examples)) = EXAMPLES.iter().find(|e| e.0 == cmd.get_name()) {
        let mut text = String::from("Examples:\n");
        for (what, line) in *examples {
            text.push_str(&format!("  {what}:\n    {line}\n"));
        }
        let text = text.trim_end().to_string();
        cmd = cmd
            .before_help(text.clone())
            .before_long_help(text)
            .help_template("{about-with-newline}\n{usage-heading} {usage}\n\n{before-help}{all-args}{after-help}");
    }
    cmd
}

/// A usage line split between whole arguments (never inside `<…>` or `[…]`) so each row fits 80 columns after
/// clap's `Usage: `; rows after the first are indented as its continuation.
fn wrap_usage(usage: &str) -> Option<String> {
    const WIDTH: usize = 80 - "Usage: ".len();
    if usage.chars().count() <= WIDTH {
        return None;
    }
    let (mut words, mut word, mut depth) = (vec![], String::new(), 0i32);
    for ch in usage.chars() {
        match ch {
            '<' | '[' => depth += 1,
            '>' | ']' => depth -= 1,
            ' ' if depth == 0 => {
                words.push(std::mem::take(&mut word));
                continue;
            }
            _ => {}
        }
        word.push(ch);
    }
    words.push(word);
    let mut rows = vec![String::new()];
    for w in words {
        let row = rows.last_mut().unwrap();
        if !row.trim().is_empty() && row.chars().count() + 1 + w.chars().count() > WIDTH {
            rows.push(format!("  {w}"));
        } else {
            if !row.is_empty() {
                row.push(' ');
            }
            row.push_str(&w);
        }
    }
    Some(rows.join("\n"))
}

/// Every command whose usage line is too wide, by its path under the root, with that line wrapped.
fn wide_usages(cmd: &Command) -> Vec<(Vec<String>, String)> {
    fn walk(c: &mut Command, path: Vec<String>, out: &mut Vec<(Vec<String>, String)>) {
        let usage = c.render_usage().to_string();
        if let Some(wrapped) = wrap_usage(usage.trim_start_matches("Usage: ").trim()) {
            out.push((path.clone(), wrapped));
        }
        for sub in c.get_subcommands_mut() {
            let mut p = path.clone();
            p.push(sub.get_name().to_string());
            walk(sub, p, out);
        }
    }
    let mut built = cmd.clone();
    built.build();
    let mut out = vec![];
    for sub in built.get_subcommands_mut().filter(|s| s.get_name() != "admin") {
        let name = sub.get_name().to_string();
        walk(sub, vec![name], &mut out);
    }
    out
}

/// `cmd` with `f` applied to the subcommand at `path`.
fn mut_path(cmd: Command, path: &[String], f: &dyn Fn(Command) -> Command) -> Command {
    match path.split_first() {
        None => f(cmd),
        Some((first, rest)) => cmd.mut_subcommand(first, |c| mut_path(c, rest, f)),
    }
}

/// The command line with the grouped help: each command's one line as its short help (its doc comment kept as the
/// long one), and the root's help replaced by the front page.
pub fn command(cmd: Command) -> Command {
    // On every command, so `-h` leaves them out: `fleetlayer help --all` names them once.
    let mut cmd = cmd.mut_arg("socket", |a| a.hide_short_help(true)).mut_arg("json", |a| a.hide_short_help(true));
    for (_, name, line, _) in COMMANDS {
        cmd = cmd.mut_subcommand(*name, |c| {
            let long = c.get_long_about().or(c.get_about()).cloned();
            let c = c.about(*line);
            let c = match long {
                Some(long) => c.long_about(long),
                None => c,
            };
            if *name != "admin" { shorten(c) } else { c }
        });
    }
    for (path, usage) in wide_usages(&cmd) {
        cmd = mut_path(cmd, &path, &|c| c.override_usage(usage.clone()));
    }
    let front = render(&cmd, false);
    cmd.override_help(front)
}

/// The front page (`all` false) or every command (`all` true), grouped, one line each.
pub fn render(cmd: &Command, all: bool) -> String {
    let about = cmd.get_about().map(|a| a.to_string()).unwrap_or_default();
    let shown: Vec<_> = COMMANDS.iter().filter(|c| all || c.3).collect();
    let width = shown.iter().map(|c| c.1.len()).max().unwrap_or(0) + 2;
    let mut out = format!("{about}\n");
    for (g, group) in GROUPS.iter().enumerate() {
        out.push_str(&format!("\n{group}:\n"));
        for (_, name, line, _) in shown.iter().filter(|c| c.0 == g) {
            out.push_str(&format!("  {name:width$}{line}\n"));
        }
    }
    if all {
        out.push_str(
            "\nOn every command:\n  --json            Print JSON instead of text\n  --socket <PATH>   This machine's \
             Fleetlayer socket\n\nOne command's help: fleetlayer <command> --help\n",
        );
    } else {
        out.push_str("\nEvery command: fleetlayer help --all    One command: fleetlayer <command> -h\n");
    }
    out
}

/// `fleetlayer help [--all] [<command>…]`: the front page, every command, or one command's whole help.
pub fn help(all: bool, path: &[String]) -> anyhow::Result<()> {
    let cmd = command(<crate::Cli as clap::CommandFactory>::command());
    if path.is_empty() {
        print!("{}", render(&cmd, all));
        return Ok(());
    }
    if path[0] == "admin" {
        let mut args = path[1..].to_vec();
        args.push("--help".to_string());
        return crate::admin::run(&args);
    }
    let mut args = vec!["fleetlayer".to_string()];
    args.extend(path.iter().cloned());
    args.push("--help".to_string());
    match cmd.try_get_matches_from(args) {
        Err(e) => e.exit(),
        Ok(_) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use clap::CommandFactory;

    use super::*;

    #[test]
    fn every_visible_command_has_one_line_and_every_line_a_command() {
        let cmd = crate::Cli::command();
        let visible: BTreeSet<&str> =
            cmd.get_subcommands().filter(|c| !c.is_hide_set()).map(|c| c.get_name()).collect();
        let listed: Vec<&str> = COMMANDS.iter().map(|c| c.1).collect();
        let set: BTreeSet<&str> = listed.iter().copied().collect();
        assert_eq!(set.len(), listed.len(), "a command is listed twice in help.rs");
        let missing: Vec<_> = visible.difference(&set).collect();
        let extra: Vec<_> = set.difference(&visible).collect();
        assert!(missing.is_empty(), "commands with no line in help.rs's COMMANDS: {missing:?}");
        assert!(extra.is_empty(), "help.rs lists commands that don't exist: {extra:?}");
    }

    #[test]
    fn the_front_page_fits_one_80x24_screen() {
        let cmd = command(crate::Cli::command());
        let front = render(&cmd, false);
        // Shown with --nocapture, to look at.
        std::println!("{front}\n{}", render(&cmd, true));
        // 23 lines, leaving the last row for the prompt.
        assert!(front.lines().count() <= 23, "{} lines:\n{front}", front.lines().count());
        for text in [front, render(&cmd, true)] {
            for line in text.lines() {
                assert!(line.chars().count() <= 80, "past 80 columns: {line:?}");
            }
        }
    }

    #[test]
    fn each_group_shows_something_and_the_long_help_keeps_the_whole_description() {
        for (g, group) in GROUPS.iter().enumerate() {
            assert!(COMMANDS.iter().any(|c| c.0 == g && c.3), "{group} has nothing on the front page");
        }
        let mut cmd = command(crate::Cli::command());
        cmd.build();
        let up = cmd.find_subcommand("up").unwrap();
        assert_eq!(up.get_about().unwrap().to_string(), "Start Fleetlayer on this machine (`down` stops it)");
        assert!(up.get_long_about().unwrap().to_string().contains("user services"));
        let help = cmd.render_help().to_string();
        assert!(
            help.contains("Start here:") && help.contains("Admin:") && !help.contains("transcript-search"),
            "{help}"
        );
    }

    #[test]
    fn every_example_parses_and_each_front_page_command_has_some() {
        for (name, examples) in EXAMPLES {
            assert!(COMMANDS.iter().any(|c| c.1 == *name && c.3), "examples for {name}, which isn't on the front page");
            for (_, line) in *examples {
                let mut words = vec!["fleetlayer".to_string()];
                words.extend(crate::skill_check::invocations(line, "fleetlayer").remove(0));
                if let Err(e) = command(crate::Cli::command()).try_get_matches_from(words) {
                    panic!("{line}: {e}");
                }
            }
        }
        for (_, name, _, front) in COMMANDS {
            if *front && !["status", "admin"].contains(name) {
                assert!(EXAMPLES.iter().any(|e| e.0 == *name), "{name} is on the front page with no examples");
            }
        }
    }

    #[test]
    fn short_help_is_first_sentences_and_long_help_keeps_the_rest() {
        assert_eq!(first_sentence("Close a session's tab (asked by default). Refused while…"), "Close a session's tab");
        assert_eq!(first_sentence("Start a session: `fleetlayer session start`. Answers once"), "Start a session");
        let mut cmd = command(crate::Cli::command());
        let short = cmd.try_get_matches_from_mut(["fleetlayer", "session", "-h"]).unwrap_err().render().to_string();
        let long = cmd.try_get_matches_from_mut(["fleetlayer", "session", "--help"]).unwrap_err().render().to_string();
        // Shown with --nocapture, to look at.
        for name in ["up", "msg", "ask", "watch", "subscribe", "lease", "fleet", "find", "pages"] {
            let e = cmd.try_get_matches_from_mut(["fleetlayer", name, "-h"]).unwrap_err();
            std::println!("=== fleetlayer {name} -h\n{}", e.render());
        }
        std::println!("=== fleetlayer session -h\n{short}");
        // Every visible command's -h, the whole tree, within 80 columns (clap here doesn't wrap).
        fn paths(c: &Command, path: Vec<String>, out: &mut Vec<Vec<String>>) {
            for sub in c.get_subcommands().filter(|s| !s.is_hide_set() && s.get_name() != "admin") {
                let mut p = path.clone();
                p.push(sub.get_name().to_string());
                out.push(p.clone());
                paths(sub, p, out);
            }
        }
        let mut all = vec![];
        cmd.build();
        paths(&cmd, vec![], &mut all);
        let mut wide = vec![];
        for path in &all {
            let mut args = vec!["fleetlayer".to_string()];
            args.extend(path.iter().cloned());
            args.push("-h".to_string());
            let page = cmd.try_get_matches_from_mut(args).unwrap_err().render().to_string();
            for line in page.lines().filter(|l| l.chars().count() > 80) {
                wide.push(format!("fleetlayer {} -h: {line}", path.join(" ")));
            }
        }
        assert!(all.len() > 100, "only {} commands walked", all.len());
        assert!(wide.is_empty(), "{} lines past 80 columns:\n{}", wide.len(), wide.join("\n"));
        assert!(short.find("Examples:").unwrap() < short.find("Commands:").unwrap(), "{short}");
        assert!(short.find("  resume").unwrap() < short.find("  tier").unwrap(), "{short}");
        assert!(!short.contains("--socket") && long.contains("--socket"), "{short}");
        let send_now = cmd.try_get_matches_from_mut(["fleetlayer", "session", "send-now", "--help"]).unwrap_err();
        assert!(!short.contains("ctrl+x") && send_now.render().to_string().contains("ctrl+x"), "{short}");
    }
}
