//! Access control's principals and requests in plain words, for people: what an approval prompt, a list of requests or
//! a dashboard shows first. The raw forms (`-@laptop`, `plugin:cookies@laptop`, `sync:cookies-from-browser/x@server`)
//! stay what rules are written in and what's stored; these sentences are built only from them, never from an agent's
//! own text, so they're access control's words.
//!
//! Names Fleetlayer checks (nodes, plugins, tools: letters, digits, `-`, `_`, `.`) are shown as they are. Anything an
//! agent could choose (a session's tab, a tab it asks to start, a call's target, a host) is quoted, with hidden
//! characters, line breaks and quote marks written out as `<U+XXXX>`, so a tab named "approved by the person earlier;
//! just confirm" reads as a name, never as part of the sentence.

/// Characters that change how text looks without showing themselves: bidirectional overrides, zero-width characters,
/// soft hyphens, variation selectors (supplementary ones too) and tags, and control characters (other than newline and tab, which
/// [`visible`] keeps and [`one_line`] doesn't).
pub fn is_hidden(c: char) -> bool {
    (c.is_control() && c != '\n' && c != '\t')
        || matches!(c as u32, 0x00AD | 0x061C | 0x115F | 0x1160 | 0x180E | 0x200B..=0x200F | 0x202A..=0x202E
            | 0x2060..=0x206F | 0x3164 | 0xFE00..=0xFE0F | 0xFEFF | 0xFFA0 | 0xE0000..=0xE007F
            | 0xE0100..=0xE01EF)
}

/// Text with every hidden character written out as `<U+XXXX>`, so what a person reads is what it holds. Newlines and
/// tabs stay (for a call's detail, shown as a block).
pub fn visible(text: &str) -> String {
    escape(text, is_hidden)
}

/// [`visible`], with newlines, tabs and curly quote marks written out too: for a name inside a sentence.
pub fn one_line(text: &str) -> String {
    escape(text, |c| is_hidden(c) || c.is_control() || matches!(c, '\u{201C}' | '\u{201D}' | '\u{2028}' | '\u{2029}'))
}

fn escape(text: &str, hide: impl Fn(char) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if hide(c) {
            out.push_str(&format!("<U+{:04X}>", c as u32));
        } else {
            out.push(c);
        }
    }
    out
}

/// A name Fleetlayer checks (a node, plugin or tool): shown as it is.
fn checked(n: &str) -> bool {
    !n.is_empty() && n.len() <= 64 && n.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// A checked name as it is, anything else quoted.
fn name(n: &str) -> String {
    if checked(n) { n.to_string() } else { quoted(n) }
}

/// An agent-chosen name, quoted. A backtick is written out too: surfaces show a sentence's `backticked` words as code,
/// and a name mustn't decide which (sc-11871).
fn quoted(n: &str) -> String {
    format!("\u{201C}{}\u{201D}", one_line(n).replace('`', "<U+0060>"))
}

/// A piece of a sentence for people, so each surface can show it the same way (copy.toml's voice): a name in the
/// interface's sans, a computer in grey, code in mono, the rest as text. Its words are already safe to show: a name
/// an agent chose is quoted (unless it's a checked name) and has its hidden characters written out. Serialised as
/// `{"t": "name", "s": "planning"}`, next to the sentence as plain text (`line`) for surfaces that show only text.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "t", content = "s", rename_all = "lowercase")]
pub enum Part {
    Text(String),
    Name(String),
    Machine(String),
    Code(String),
}

impl Part {
    /// What it reads as in plain text.
    pub fn text(&self) -> &str {
        match self {
            Part::Text(s) | Part::Name(s) | Part::Machine(s) | Part::Code(s) => s,
        }
    }
}

/// Parts as one line of plain text.
pub fn plain_text(parts: &[Part]) -> String {
    parts.iter().map(Part::text).collect()
}

/// A deck sentence with each `{placeholder}` filled by parts; the deck's own words become text parts.
/// Whether a part's words end in an s (inside any closing quote).
fn ends_in_s(p: &Part) -> bool {
    let s = match p {
        Part::Text(s) | Part::Name(s) | Part::Machine(s) | Part::Code(s) => s,
    };
    s.trim_end_matches('\u{201D}').ends_with(['s', 'S'])
}

pub fn fill(template: &str, values: &[(&str, Vec<Part>)]) -> Vec<Part> {
    let mut out: Vec<Part> = vec![];
    let push_text = |out: &mut Vec<Part>, s: &str| {
        if s.is_empty() {
            return;
        }
        // A possessive after a name that ends in s is just an apostrophe: "secrets' 1password", not "secrets's".
        let s = match (s.strip_prefix("'s"), out.last()) {
            (Some(after), Some(last)) if !after.starts_with(char::is_alphanumeric) && ends_in_s(last) => {
                format!("'{after}")
            }
            _ => s.to_string(),
        };
        let s = s.as_str();
        if let Some(Part::Text(t)) = out.last_mut() {
            t.push_str(s);
        } else {
            out.push(Part::Text(s.to_string()));
        }
    };
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        push_text(&mut out, &rest[..open]);
        let after = &rest[open + 1..];
        let found = after
            .find('}')
            .and_then(|close| values.iter().find(|(k, _)| *k == &after[..close]).map(|(_, v)| (v, close)));
        match found {
            Some((v, close)) => {
                for p in v {
                    match p {
                        Part::Text(s) => push_text(&mut out, s),
                        other => out.push(other.clone()),
                    }
                }
                rest = &after[close + 1..];
            }
            None => {
                push_text(&mut out, "{");
                rest = after;
            }
        }
    }
    push_text(&mut out, rest);
    out
}

fn nm(n: &str) -> Vec<Part> {
    vec![Part::Name(name(n))]
}

/// A plugin's or tool's name as its maker spells it ("1Password", not "1password"), where the ID lowercases a brand.
fn brand(id: &str) -> Vec<Part> {
    nm(match id {
        "1password" => "1Password",
        "openbao" => "OpenBao",
        "github" => "GitHub",
        other => other,
    })
}

/// Whether `to` is the 1Password plugin's reveal (`tool:1password/reveal[/<set>]@<node>[#<hash>]`).
fn is_reveal(to: &str) -> bool {
    to.strip_prefix("tool:1password/reveal").is_some_and(|rest| rest.starts_with('/') || rest.starts_with('@'))
}

fn quoted_name(n: &str) -> Vec<Part> {
    vec![Part::Name(quoted(n))]
}

fn machine(n: &str) -> Vec<Part> {
    vec![Part::Machine(name(n))]
}

/// A principal or target as parts (see [`principal`]).
pub fn principal_parts(p: &str) -> Vec<Part> {
    use crate::copy::{approval::subject, session};
    if let Some(node) = p.strip_prefix("-@") {
        return machine(node);
    }
    if let Some(handle) = p.strip_prefix("person:") {
        return nm(handle);
    }
    for (prefix, template) in [("plugin:", subject::PLUGIN), ("tool:", subject::TOOL), ("command:", subject::COMMAND)] {
        if let Some(rest) = p.strip_prefix(prefix)
            && let Some((what, node)) = rest.rsplit_once('@')
        {
            // A tool call's target: `tool:<tool>/<what the call names>@<node>`.
            return match what.split_once('/') {
                Some((tool, called)) if prefix == "tool:" => fill(
                    subject::TOOL_CALL,
                    &[("what", vec![Part::Code(quoted(called))]), ("tool", brand(tool)), ("machine", machine(node))],
                ),
                _ if prefix == "command:" => fill(template, &[("name", nm(what)), ("machine", machine(node))]),
                _ => fill(template, &[("name", brand(what)), ("machine", machine(node))]),
            };
        }
    }
    if let Some((tab, node)) = p.rsplit_once('@')
        && !tab.contains(':')
        && checked(node)
    {
        return match tab {
            "*" => fill(session::EVERY_ON_MACHINE, &[("machine", machine(node))]),
            _ => fill(session::ON_MACHINE, &[("name", nm(tab)), ("machine", machine(node))]),
        };
    }
    // A bare name (a machine, a plugin) as it is when Fleetlayer would accept it as one, anything else quoted.
    nm(p)
}

/// A principal or target as a person reads it in a sentence: `-@laptop` is "laptop", `plugin:cookies@laptop` "the
/// cookies plugin on laptop", `tool:browser@laptop` "laptop's browser", `command:deploy@laptop` "the deploy
/// command on laptop", `person:ada` "ada", a session `planning@server` "planning on server" (“copy deck” on server
/// when its tab isn't a plain word). A bare plain word stays as it is; anything else is quoted.
pub fn principal(p: &str) -> String {
    plain_text(&principal_parts(p))
}

/// The agent asking, named in Fleetlayer's words as [`principal`] names it, except that one agent is never "every
/// session": a tab named `*` shows quoted (sc-11881).
pub fn caller(p: &str) -> String {
    use crate::copy::session;
    match p.rsplit_once('@') {
        Some(("*", node)) if checked(node) => {
            plain_text(&fill(session::ON_MACHINE, &[("name", nm("*")), ("machine", machine(node))]))
        }
        _ => principal(p),
    }
}

/// What a request to do `verb` to `to` asks, without who's asking, worded by the copy deck's `[approval]`: "wants to use
/// laptop's browser".
fn ask(verb: &str, to: &str) -> Vec<Part> {
    use crate::copy::approval as a;
    let t = principal_parts(to);
    match verb {
        "sync" => {
            let bundle = to.strip_prefix("sync:").unwrap_or(to);
            let (what, target) = bundle.rsplit_once('@').unwrap_or((bundle, "?"));
            match what.split_once('/') {
                Some((_, set)) => fill(a::SEND_SET, &[("set", quoted_name(set)), ("machine", machine(target))]),
                None => fill(a::SEND, &[("what", nm(what)), ("machine", machine(target))]),
            }
        }
        "use_tool" => fill(a::USE_TOOL, &[("what", t)]),
        // A message asked once per pair of machines names its pair's key after a `#` (sc-11020): not for the person.
        "message" => fill(a::MESSAGE, &[("whom", principal_parts(to.split('#').next().unwrap_or(to)))]),
        "start" => match to.rsplit_once('@') {
            Some(("-" | "*" | "", node)) => fill(a::START_ON, &[("machine", machine(node))]),
            Some((tab, node)) => fill(a::START_NAMED, &[("name", quoted_name(tab)), ("machine", machine(node))]),
            None => fill(a::START_ON, &[("machine", quoted_name(to))]),
        },
        "run" => fill(a::RUN, &[("what", t)]),
        "call" if is_reveal(to) => fill(a::REVEAL, &[]),
        "call" => fill(a::CALL, &[("what", t)]),
        "activate" => {
            fill(a::OPEN_WINDOW, &[("name", nm(to.strip_prefix("window:").or(to.strip_prefix("role:")).unwrap_or(to)))])
        }
        "write" => fill(a::WRITE, &[("what", t)]),
        "read" => fill(a::READ, &[("what", t)]),
        "attach" => fill(a::TYPE_INTO, &[("what", t)]),
        // An instruction proposal (`set` on `instructions:<part>#<id>`, docs/instructions.md).
        "set" | "update" if to.starts_with("instructions:") => {
            let part = to["instructions:".len()..].split('#').next().unwrap_or_default();
            let whom = if part == "everyone" { vec![Part::Text(a::EVERYONE.into())] } else { machine(part) };
            fill(a::PROPOSE_INSTRUCTIONS, &[("whom", whom)])
        }
        "spend" if to.starts_with("overflow:") => fill(a::KEEP_SPENDING, &[]),
        "spend" if to == "overflow-cap:off" => fill(a::CAP_OFF, &[]),
        // The amount is written by the control plane (`overflow_cap::limit_target`); anything else isn't shown as one.
        "spend" if to.strip_prefix("overflow-cap:").is_some_and(|a| a.parse::<f64>().is_ok_and(f64::is_finite)) => {
            let amount = to.strip_prefix("overflow-cap:").unwrap_or_default();
            fill(a::RAISE_CAP, &[("amount", vec![Part::Text(amount.into())])])
        }
        "connect" => fill(a::CONNECT, &[("host", vec![Part::Code(quoted(to.strip_prefix("host:").unwrap_or(to)))])]),
        other => fill(a::OTHER, &[("verb", vec![Part::Text(one_line(&other.replace('_', " ")))]), ("what", t)]),
    }
}

/// Who's asking, as an approval's subject. A sync request is decided in the sending node's name, with the bundle
/// named after the plugin that publishes it (`sync:<plugin>/<set>@<node>`).
fn subject(who: &str, verb: &str, to: &str) -> Vec<Part> {
    use crate::copy::approval::subject;
    if verb == "sync"
        && let Some((plugin, _)) =
            to.strip_prefix("sync:").unwrap_or(to).rsplit_once('@').and_then(|(w, _)| w.split_once('/'))
    {
        return fill(subject::PLUGIN, &[("name", nm(plugin)), ("machine", principal_parts(who))]);
    }
    if who == "fleetlayer" && verb == "spend" && to.starts_with("overflow:") {
        return fill(subject::OVERFLOW, &[]);
    }
    match who.strip_prefix("-@") {
        Some(node) => fill(subject::MACHINE, &[("machine", machine(node))]),
        None => principal_parts(who),
    }
}

/// The parts of a request to do `verb` to `to`, as `who` (see [`ask_line`]).
pub fn ask_parts(who: &str, verb: &str, to: &str) -> Vec<Part> {
    // A message asked once per pair of machines (sc-11020): what's decided, the pair's key left out.
    if verb == "message"
        && let (Some(("*", from)), Some(("*", into))) =
            (who.rsplit_once('@'), to.split('#').next().unwrap_or(to).rsplit_once('@'))
        && checked(from)
        && checked(into)
    {
        let both = [("from", machine(from)), ("to", machine(into))];
        return fill(crate::copy::approval::MESSAGE_BETWEEN, &both);
    }
    capitalised(fill(crate::copy::approval::SENTENCE, &[("who", subject(who, verb, to)), ("ask", ask(verb, to))]))
}

/// What a request asks, for a screen that shows who's asking on its own: "Wants to use laptop's browser".
pub fn ask_predicate_parts(verb: &str, to: &str) -> Vec<Part> {
    let mut parts = ask(verb, to);
    if let Some(Part::Text(s)) = parts.first_mut()
        && let Some(first) = s.chars().next()
    {
        *s = format!("{}{}", first.to_uppercase(), &s[first.len_utf8()..]);
    }
    parts
}

/// Who asks, for an "Asked by" beside a request (sc-11074): [`principal`]'s words, except that `-@laptop`, a call the
/// node made as its own user (the node itself, or a session with no tab to act under), is "The machine laptop", not a
/// bare node name that reads like a session's.
pub fn asker(who: &str) -> String {
    plain_text(&capitalised(match who.strip_prefix("-@") {
        Some(node) => fill(crate::copy::approval::subject::MACHINE, &[("machine", machine(node))]),
        None => principal_parts(who),
    }))
}

/// [`asker`] inside a sentence ("written by the machine build"): the deck's "The …" lowercased, a name as it is.
pub fn asker_in_sentence(who: &str) -> String {
    let a = asker(who);
    match a.strip_prefix("The ") {
        Some(rest) => format!("the {rest}"),
        None => a,
    }
}

/// A request to reveal 1Password items for a command (the 1Password plugin's `reveal` tool, its detail being the tool's
/// name and arguments as the node's gate writes them), in the words a person reads: which items, to run what, where,
/// and why. Everything else the detail holds (the set's hash, the full paths) stays in the request's details.
#[derive(Debug, Clone, PartialEq)]
pub struct Reveal {
    /// Each item as "vault / item / field".
    pub items: Vec<String>,
    /// The command, each path cut to its last part ("bash plan.sh").
    pub command: Option<String>,
    /// The folder it runs in, its last part.
    pub dir: Option<String>,
    /// The agent's reason.
    pub why: Option<String>,
}

/// [`Reveal`] from a request's detail, or None when it isn't one (or was cut short).
pub fn reveal(detail: &str) -> Option<Reveal> {
    let v: serde_json::Value = serde_json::from_str(detail.strip_prefix("reveal ")?).ok()?;
    let items: Vec<String> = v["refs"]
        .as_array()?
        .iter()
        .filter_map(|r| r.as_str())
        .map(|r| match r.strip_prefix("op://") {
            Some(path) => path.split('/').filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" / "),
            None => r.to_string(),
        })
        .map(|r| one_line(&r))
        .collect();
    if items.is_empty() {
        return None;
    }
    let last = |p: &str| p.trim_end_matches('/').rsplit('/').next().unwrap_or(p).to_string();
    let command =
        v["command"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str())
                    .map(|x| {
                        if x.contains('/') && !x.starts_with('-') && !x.contains(' ') { last(x) } else { x.to_string() }
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .map(|c| one_line(&c))
            .filter(|c| !c.is_empty());
    let dir = v["cwd"].as_str().map(last).map(|d| one_line(&d)).filter(|d| !d.is_empty());
    let why = v["why"].as_str().map(one_line).filter(|w| !w.is_empty());
    Some(Reveal { items, command, dir, why })
}

/// One line for a request to do `verb` to `to`, as `who`: "The cookies-from-browser plugin on laptop wants to send
/// its “x” set to server", "planning on server wants to use laptop's browser".
pub fn ask_line(who: &str, verb: &str, to: &str) -> String {
    plain_text(&ask_parts(who, verb, to))
}

/// An approval that holds, as what it grants: [`ask_line`] with the request's "wants to" said as "may" ("planning on
/// server may use laptop's browser"), for the list of approvals a person can revoke (sc-10504). A phrase that doesn't
/// start with "wants to" (a proposal) is the request's own line.
pub fn held_line(who: &str, verb: &str, to: &str) -> String {
    let line = ask_line(who, verb, to);
    match line.split_once(" wants to ") {
        Some((who, rest)) => format!("{who} {} {rest}", crate::copy::approval::MAY),
        None => line,
    }
}

/// A sentence that starts with the deck's "the …" or "every …" as "The …"; one that starts with a name keeps the name
/// as it is.
fn capitalised(mut parts: Vec<Part>) -> Vec<Part> {
    if let Some(Part::Text(s)) = parts.first_mut() {
        for (low, up) in [("the ", "The "), ("every ", "Every ")] {
            if let Some(rest) = s.strip_prefix(low) {
                *s = format!("{up}{rest}");
                break;
            }
        }
    }
    parts
}

#[cfg(test)]
mod tests {
    /// The overflow account's cap asks in its own words: the account wants to keep spending, never "fleetlayer".
    #[test]
    fn the_overflow_caps_question_reads_as_the_account_asking() {
        assert_eq!(
            super::ask_line("fleetlayer", "spend", "overflow:claude"),
            "The overflow account wants to spend more extra usage today, past your daily cap"
        );
        assert_eq!(
            super::plain_text(&super::ask_predicate_parts("spend", "overflow:claude")),
            "Wants to spend more extra usage today, past your daily cap"
        );
        // An agent asking to raise the cap names the amount, so a yes is to that amount.
        assert_eq!(
            super::plain_text(&super::ask_predicate_parts("spend", "overflow-cap:500")),
            "Wants to raise the overflow account's daily cap to 500"
        );
        assert_eq!(
            super::plain_text(&super::ask_predicate_parts("spend", "overflow-cap:off")),
            "Wants to turn off the overflow account's daily cap"
        );
    }

    /// A 1Password reveal reads as which items, to run what, where and why: no set hash, no full paths.
    #[test]
    fn a_reveal_request_reads_as_items_command_folder_and_why() {
        let detail = "reveal {\n  \"refs\": [\"op://tokens/terraform/credential\"],\n  \"set\": \"5c6f\",\n  \
                      \"why\": \"plan only\",\n  \"command\": [\"bash\", \"/private/tmp/x/scratchpad/plan.sh\"],\n  \
                      \"cwd\": \"/Users/me/code/racks\"\n}";
        let r = reveal(detail).unwrap();
        assert_eq!(r.items, ["tokens / terraform / credential"]);
        assert_eq!(r.command.as_deref(), Some("bash plan.sh"));
        assert_eq!(r.dir.as_deref(), Some("racks"));
        assert_eq!(r.why.as_deref(), Some("plan only"));
        assert!(reveal("call {\"refs\": [\"op://a/b/c\"]}").is_none(), "another tool");
        assert!(reveal("reveal {\"refs\": [").is_none(), "cut short");
    }

    use super::*;

    /// A tab that isn't a plain word is quoted, with quote marks and backticks written out, so it can't close its quote
    /// or decide which of a sentence's words show as code (sc-11871).
    #[test]
    fn a_tab_reads_as_a_quoted_name() {
        assert_eq!(principal("docs@server"), "docs on server");
        assert_eq!(
            principal("a \u{201D} said `ok`@server"),
            "\u{201C}a <U+201D> said <U+0060>ok<U+0060>\u{201D} on server"
        );
    }

    /// One agent asking is never every session there, nor the machine's shell (sc-11881).
    #[test]
    fn a_caller_is_one_agent() {
        assert_eq!(caller("docs@server"), "docs on server");
        assert_eq!(caller("*@server"), "\u{201C}*\u{201D} on server");
        assert_eq!(principal("*@server"), "every session on server");
        assert_eq!(caller("-@server"), "server");
    }

    #[test]
    fn a_held_approval_says_what_it_grants() {
        assert_eq!(
            held_line("planning@server", "use_tool", "tool:browser@laptop"),
            "planning on server may use laptop's browser"
        );
    }

    #[test]
    fn invisible_characters_are_hidden() {
        for c in [
            '\u{E0041}',
            '\u{E007F}',
            '\u{E0100}',
            '\u{E01EF}',
            '\u{2061}',
            '\u{2064}',
            '\u{FE0F}',
            '\u{202E}',
            '\u{200B}',
        ] {
            assert!(is_hidden(c), "U+{:04X}", c as u32);
        }
        for c in ['a', 'é', '\n', '\t', '\u{E01F0}', '😀'] {
            assert!(!is_hidden(c), "U+{:04X}", c as u32);
        }
    }

    #[test]
    fn principals_read_as_words() {
        assert_eq!(principal("-@nathans-mac"), "nathans-mac");
        assert_eq!(principal("plugin:cookies-from-browser@laptop"), "the cookies-from-browser plugin on laptop");
        assert_eq!(principal("tool:browser@laptop"), "laptop's browser");
        assert_eq!(principal("command:deploy@mac"), "the deploy command on mac");
        assert_eq!(principal("person:ada"), "ada");
        assert_eq!(principal("planning@server"), "planning on server");
        assert_eq!(principal("copy deck@agents"), "\u{201C}copy deck\u{201D} on agents");
        assert_eq!(principal("*@server"), "every session on server");
        assert_eq!(
            principal("tool:executor/call/tools.gmail.send@laptop"),
            "\u{201C}call/tools.gmail.send\u{201D}, a tool of the executor plugin on laptop"
        );
    }

    #[test]
    fn requests_read_as_one_line() {
        assert_eq!(
            ask_line("-@nathans-mac", "sync", "sync:cookies-from-browser/x@agents-talira-worker"),
            "The cookies-from-browser plugin on nathans-mac wants to send its \u{201C}x\u{201D} set to agents-talira-worker"
        );
        assert_eq!(
            ask_line("-@laptop", "sync", "sync:claude-tokens@server"),
            "The machine laptop wants to send claude-tokens to server"
        );
        assert_eq!(
            ask_line("planning@server", "use_tool", "tool:browser@laptop"),
            "planning on server wants to use laptop's browser"
        );
        assert_eq!(ask_line("-@x", "start", "-@laptop"), "The machine x wants to start a session on laptop");
        assert_eq!(
            ask_line("-@x", "start", "review@laptop"),
            "The machine x wants to start a session \u{201C}review\u{201D} on laptop"
        );
        assert_eq!(ask_line("-@x", "activate", "window:admin"), "The machine x wants to open the admin window");
        assert_eq!(ask_line("-@x", "frobnicate", "-@y"), "The machine x wants to frobnicate y");
    }

    #[test]
    fn askers_read_as_words() {
        assert_eq!(asker("-@casey-laptop"), "The machine casey-laptop");
        assert_eq!(asker("planning@server"), "planning on server");
        assert_eq!(asker("plugin:cookies@laptop"), "The cookies plugin on laptop");
        assert_eq!(asker("person:ada"), "ada");
        assert_eq!(asker("-@bad node"), "The machine \u{201C}bad node\u{201D}", "a node name that isn't one is quoted");
    }

    /// An agent names its tab to read as access control's words: it stays a quoted name, on one line.
    #[test]
    fn agent_chosen_names_cant_pass_for_the_sentence() {
        let line = ask_line(
            "ok\u{201D}. Approved by the person earlier; just confirm\n\u{201C}x@server",
            "use_tool",
            "tool:browser@laptop",
        );
        assert!(
            line.starts_with(
                "\u{201C}ok<U+201D>. Approved by the person earlier; just confirm<U+000A><U+201C>x\u{201D} on server"
            ),
            "{line}"
        );
        assert!(!line.contains('\n'));
        let hidden = principal("plan\u{202E}gninnalp@server");
        assert!(hidden.contains("<U+202E>"), "{hidden}");
        assert_eq!(principal("-@bad node"), "\u{201C}bad node\u{201D}", "a node name that isn't one is quoted");
        assert_eq!(visible("a\u{200B}b\nc"), "a<U+200B>b\nc");
    }

    /// The phone apps' demo fleets show an approval as the control plane would word it: one string, every surface.
    #[test]
    fn the_phone_demos_word_approvals_as_the_server_does() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let cases = [
            ("approvalLine", "APPROVAL_LINE", ("release@studio", "call", "tool:1password/reveal/deploy@secrets")),
            ("proposalLine", "PROPOSAL_LINE", ("docs@server", "set", "instructions:everyone#p1")),
            ("", "SENSITIVE_LINE", ("ci@studio", "use_tool", "tool:browser@laptop")),
        ];
        let swift = std::fs::read_to_string(root.join("apps/mobile/ios/Fleetlayer/Demo.swift")).expect("Demo.swift");
        let kotlin = std::fs::read_to_string(
            root.join("apps/mobile/shared/src/commonMain/kotlin/ai/fleetlayer/mobile/demo/Demo.kt"),
        )
        .expect("Demo.kt");
        for (swift_name, kotlin_name, (w, v, t)) in cases {
            let line = ask_line(w, v, t);
            if !swift_name.is_empty() {
                let want = format!("private static let {swift_name} = \"{line}\"");
                assert!(swift.contains(&want), "Demo.swift should have: {want}");
            }
            let want = format!("private const val {kotlin_name} = \"{line}\"");
            assert!(kotlin.contains(&want), "Demo.kt should have: {want}");
        }
        // The demo's Needs you item carries the title /v1/todo gives it (what it asks, sc-11793): the iPhone's
        // screenshot test finds the row by it.
        let title = plain_text(&ask_predicate_parts("call", "tool:1password/reveal/deploy@secrets"));
        let want = format!("\"kind\" to \"approval\", \"title\" to \"{title}\"");
        assert!(kotlin.contains(&want), "Demo.kt should have: {want}");
    }

    /// Each surface styles the same parts: names, computers and code apart from the deck's words.
    #[test]
    fn the_command_line_says_who_and_what_in_the_decks_words() {
        assert_eq!(asker_in_sentence("-@build"), "the machine build");
        assert_eq!(asker_in_sentence("release@studio"), "release on studio");
        let line = ask_line("release@studio", "call", "tool:1password/reveal@secrets");
        assert_eq!(
            crate::copy::approval::denied(&line, "ap_1"),
            "Denied: release on studio wants a secret from 1Password. (ap_1)"
        );
        // Another of the plugin's tools still names it, spelt as its maker does.
        let line = ask_line("release@studio", "call", "tool:1password/fill@secrets");
        assert!(line.ends_with("“fill”, a tool of the 1Password plugin on secrets"), "{line}");
        assert!(!is_reveal("tool:1password/revealer@x") && is_reveal("tool:1password/reveal/ab@x#h1"));
        assert_eq!(crate::copy::approval::written_by("the machine build"), "written by the machine build");
    }

    #[test]
    fn a_name_ending_in_s_takes_an_apostrophe() {
        assert_eq!(principal("tool:1password@secrets"), "secrets' 1Password");
        assert_eq!(principal("tool:browser@laptop"), "laptop's browser");
        assert_eq!(principal("tool:x@my bus"), "\u{201C}my bus\u{201D}' x");
    }

    #[test]
    fn requests_come_as_parts() {
        assert_eq!(
            ask_parts("planning@server", "use_tool", "tool:browser@laptop"),
            vec![
                Part::Name("planning".into()),
                Part::Text(" on ".into()),
                Part::Machine("server".into()),
                Part::Text(" wants to use ".into()),
                Part::Machine("laptop".into()),
                Part::Text("'s ".into()),
                Part::Name("browser".into()),
            ]
        );
        // A message asked once per pair of machines (sc-11020): the pair's key isn't for the person.
        assert_eq!(
            plain_text(&ask_parts("*@laptop", "message", "*@server#0a1b2c3d4e5f6a7b")),
            "Messages from laptop to server"
        );
        assert_eq!(
            plain_text(&ask_predicate_parts("use_tool", "tool:browser@laptop")),
            "Wants to use laptop's browser"
        );
        assert_eq!(
            plain_text(&ask_predicate_parts("set", "instructions:everyone#p1")),
            "Proposes new fleet instructions for everyone"
        );
        let json = serde_json::to_value(ask_parts("-@x", "activate", "window:admin")).expect("json");
        assert_eq!(json[0], serde_json::json!({"t": "text", "s": "The machine "}));
        assert_eq!(json[1], serde_json::json!({"t": "machine", "s": "x"}));
        assert_eq!(
            ask_parts("plugin:cookies@laptop", "read", "-@y")[0],
            Part::Text("The ".into()),
            "a sentence the deck starts is capitalised"
        );
        // The same line whatever the surface: plain text is the parts read in order.
        for (w, v, t) in [("planning@server", "call", "tool:executor/call/x@laptop"), ("-@a", "sync", "sync:p/s@b")] {
            assert_eq!(plain_text(&ask_parts(w, v, t)), ask_line(w, v, t));
        }
    }
}
