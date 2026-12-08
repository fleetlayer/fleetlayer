//! Checking the commands that skills tell agents to run against a command line's clap definition. Shared, by
//! `#[path]`, with the other binaries whose commands skills name (`fleetlayer-control`), each in its own test.

use std::path::{Path, PathBuf};

/// The files agents and people read: every skill in the repo, the basics every session starts with, and every page of
/// the docs (fleetlayer.ai/docs/). The changelog and its unreleased entries (`docs/changelog.d/`) are left out, since
/// they name commands as they were, and so are the guides to write (`docs/guides-to-write.d/`), which quote what went wrong.
pub fn agent_docs(root: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    walk(root, &mut |p| {
        if p.file_name().is_some_and(|n| n == "SKILL.md" || n == "basics.md") {
            out.push(p.to_path_buf());
        }
    });
    walk(&root.join("docs"), &mut |p| {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let fragment = p.parent().is_some_and(|d| d.ends_with("changelog.d") || d.ends_with("guides-to-write.d"));
        if name.ends_with(".md") && name != "changelog.md" && !fragment {
            out.push(p.to_path_buf());
        }
    });
    out.sort();
    out.dedup();
    out
}

fn walk(dir: &Path, f: &mut dyn FnMut(&Path)) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let p = e.path();
        let name = e.file_name();
        let name = name.to_string_lossy();
        if p.is_dir() {
            if !name.starts_with('.') && name != "target" && name != "node_modules" {
                walk(&p, f);
            }
        } else {
            f(&p);
        }
    }
}

/// The code in a Markdown file, line by line: lines of fenced blocks, and each `inline span`.
fn code(text: &str) -> Vec<(usize, String)> {
    let mut out = vec![];
    let mut fenced = false;
    for (i, line) in text.lines().enumerate() {
        let n = i + 1;
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            out.push((n, line.to_string()));
            continue;
        }
        let mut parts = line.split('`');
        parts.next();
        while let Some(span) = parts.next() {
            out.push((n, span.to_string()));
            parts.next();
        }
    }
    out
}

/// Words as a shell splits them, roughly: quotes group, and a comment ends the line.
fn words(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    for c in s.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => cur.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                started = true;
            }
            None if c == '#' && !started => break,
            None if c == ';' => {
                if started {
                    out.push(std::mem::take(&mut cur));
                    started = false;
                }
                out.push(";".to_string());
            }
            None if c.is_whitespace() => {
                if started {
                    out.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            None => {
                cur.push(c);
                started = true;
            }
        }
    }
    if started {
        out.push(cur);
    }
    out
}

/// Every `<program> …` invocation in a line of code, as its words after the program's name. A choice written
/// `start|resume` gives one invocation per choice. Left out: the program's name as another command's argument (a flag's
/// value, after a placeholder or a script), and the header of a signed format (`fleetlayer browser key v1`).
pub fn invocations(line: &str, program: &str) -> Vec<Vec<String>> {
    let w = words(line);
    let mut out = vec![];
    for (i, word) in w.iter().enumerate() {
        if word != program {
            continue;
        }
        if i > 0
            && ((w[i - 1].starts_with('-') && w[i - 1] != "--")
                || w[i - 1].starts_with('<')
                || w[i - 1].ends_with(".sh"))
        {
            continue;
        }
        let rest: Vec<String> = w[i + 1..]
            .iter()
            .take_while(|t| !matches!(t.as_str(), "|" | "||" | "&&" | ";" | ">" | "<" | "2>&1" | "…" | "..."))
            .cloned()
            .collect();
        let header = |t: &String| t.len() > 1 && t.starts_with('v') && t[1..].chars().all(|c| c.is_ascii_digit());
        if rest.is_empty() || rest.iter().any(header) {
            continue;
        }
        // One invocation per choice in the first word that offers some (`session start|resume`).
        match rest.iter().position(|t| t.len() > 1 && t.contains('|') && !t.starts_with('-')) {
            Some(at) => {
                for choice in rest[at].split('|') {
                    let mut one = rest.clone();
                    one[at] = choice.trim_matches('\\').to_string();
                    out.push(one);
                }
            }
            None => out.push(rest),
        }
    }
    out
}

/// What's wrong with `<cmd> <args>`, if anything: an unknown subcommand or flag.
pub fn check(cmd: &clap::Command, args: &[String]) -> Option<String> {
    let mut cmd = cmd.clone();
    cmd.build();
    let mut at = &cmd;
    let mut path = vec![cmd.get_name().to_string()];
    let mut walking = true;
    let mut value_next = false;
    for a in args {
        // A command that hands every word to another program (`fleetlayer admin`, which runs `fleetlayer-control`)
        // takes them all, its own --help included: that program's test checks them.
        if at.is_disable_help_flag_set() && at.get_positionals().any(|p| p.is_trailing_var_arg_set()) {
            break;
        }
        if std::mem::take(&mut value_next) && !a.starts_with('-') {
            // The value of the flag before it (`--tenant acme`).
            continue;
        }
        if a.starts_with("--") {
            // Past its positionals, a command that passes the rest through (`fleetlayer run <target> --rack x`) takes
            // any flag as its own argument.
            if !walking && at.get_positionals().any(|p| p.is_trailing_var_arg_set()) {
                break;
            }
            let long = a.trim_start_matches("--").split('=').next().unwrap_or("");
            if long.is_empty() {
                // `--` ends the flags.
                break;
            }
            let known = at
                .get_arguments()
                .find(|arg| arg.get_long() == Some(long) || arg.get_all_aliases().is_some_and(|al| al.contains(&long)));
            let Some(known) = known else {
                return Some(format!("`{}` has no flag --{long}", path.join(" ")));
            };
            value_next = !a.contains('=') && known.get_action().takes_values();
            continue;
        }
        if !walking || a.starts_with('-') {
            continue;
        }
        if at.has_subcommands() {
            match at.find_subcommand(a) {
                Some(sub) => {
                    at = sub;
                    path.push(a.clone());
                }
                // A command that takes its own words as well as subcommands (`fleetlayer ask "Ship it?"`).
                None if at.get_positionals().next().is_some() => walking = false,
                None => return Some(format!("`{}` has no subcommand {a}", path.join(" "))),
            }
        } else {
            walking = false;
        }
    }
    None
}

/// Every `<program> …` command in the files agents read under `root`, checked against `cmd`: how many there were, and
/// what's wrong with them.
pub fn problems(root: &Path, program: &str, cmd: &clap::Command) -> (usize, Vec<String>) {
    problems_under(root, program, None, cmd)
}

/// As `problems`, for the commands under one subcommand that another binary runs (`fleetlayer admin …` is
/// `fleetlayer-control …`): only `<program> <sub> …`, checked from after `<sub>`.
pub fn problems_under(root: &Path, program: &str, sub: Option<&str>, cmd: &clap::Command) -> (usize, Vec<String>) {
    let mut problems = vec![];
    let mut seen = 0;
    for file in agent_docs(root) {
        let text = std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        for (n, line) in code(&text) {
            for mut args in invocations(&line, program) {
                if let Some(sub) = sub {
                    if args.first().map(String::as_str) != Some(sub) {
                        continue;
                    }
                    args.remove(0);
                }
                seen += 1;
                if let Some(p) = check(cmd, &args) {
                    let shown = file.strip_prefix(root).unwrap_or(&file).display().to_string();
                    problems.push(format!("{shown}:{n}: {p}"));
                }
            }
        }
    }
    (seen, problems)
}
