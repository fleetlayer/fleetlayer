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
    (1, "watch", "Be told once when something happens: CI, another session", true),
    (1, "subscribe", "Hear CI results and other events as messages", true),
    (1, "lease", "Take a slot on a shared build machine, or a lock", true),
    (1, "sessions", "The sessions on this machine", false),
    (1, "attach", "Watch or drive a session's terminal", false),
    (1, "unsubscribe", "Undo a subscription", false),
    (1, "unwatch", "Remove a watch before it fires", false),
    (1, "events", "The channel events this session missed", false),
    (1, "presence", "Whether the person is at their desk, away or asleep", false),
    (1, "me", "What this session may use from here", false),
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
    (3, "identity", "This machine's identity for short-lived tokens", false),
    (3, "contracts", "The protocol versions this build speaks", false),
];

/// The command line with the grouped help: each command's one line as its short help (its doc comment kept as the
/// long one), and the root's help replaced by the front page.
pub fn command(cmd: Command) -> Command {
    let mut cmd = cmd;
    for (_, name, line, _) in COMMANDS {
        cmd = cmd.mut_subcommand(*name, |c| {
            let long = c.get_long_about().or(c.get_about()).cloned();
            let c = c.about(*line);
            match long {
                Some(long) => c.long_about(long),
                None => c,
            }
        });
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
}
