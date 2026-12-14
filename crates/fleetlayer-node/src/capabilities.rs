//! What the node can do with each session (`meta.capabilities`): its harness plugin's word for what the agent
//! supports, less what its session manager or this node can't do. The apps read it to offer only what would be
//! carried out, and the node's own acts check the same value, so the two can't drift apart.

use fleetlayer_protocol::ext::{
    FileLimits, HarnessRole, ModelCapabilities, ModelOption, PictureLimits, SayCapabilities, SessionCapabilities,
    SessionManagerRole, SlashCommand, WhileWorking,
};

/// What the node can do with a session of `harness`, given its harness plugin's role (`None`: no plugin speaks for
/// it; one without `capabilities` doesn't say), what its session manager can do, and the node's own settings
/// (`commands_allowed`: its `session_commands:`, None when unset).
pub fn compute(
    harness: Option<&str>,
    plugin: Option<&HarnessRole>,
    manager: Option<&SessionManagerRole>,
    commands_allowed: Option<&[String]>,
    mcp_server: bool,
) -> SessionCapabilities {
    let builtin;
    let agent = match plugin.and_then(|p| p.capabilities.as_ref()) {
        Some(d) => d,
        None => {
            builtin = known(harness);
            &builtin
        }
    };
    let keys = manager.is_some_and(|m| m.keys);
    let cancel = manager.is_some_and(|m| m.interrupt);
    // What goes through the agent's own API needs no keys.
    let (api_say, api_answer, api_stop) = plugin.map_or((false, false, false), |p| (p.say, p.answer, p.interrupt));
    let api_send_now = plugin.is_some_and(|p| p.send_now);
    // A plugin that keeps the queue itself (an ACP agent's host) takes a message back out of it.
    let api_withdraw = plugin.is_some_and(|p| p.withdraw);
    // A plugin that runs its sessions itself gives each Fleetlayer's tools as it starts it.
    let hosted = plugin.is_some_and(|p| p.hosts);
    // The commands its harness says are safe to type; one that only says it takes commands gets the two every agent
    // the node types commands into has had. The node's own list, when set, is the list: with the harness's words for
    // the ones it knows.
    let declared = match (agent.command_list.is_empty(), agent.commands) {
        (true, true) => default_commands(),
        _ => agent.command_list.clone(),
    };
    let command_list: Vec<SlashCommand> = match commands_allowed {
        _ if !keys || declared.is_empty() => vec![],
        None => declared,
        Some(allowed) => allowed
            .iter()
            .map(|a| a.trim())
            .filter(|a| !a.is_empty())
            .map(|a| {
                let known = declared.iter().find(|d| d.command == a).cloned();
                known.unwrap_or_else(|| SlashCommand { command: a.to_string(), description: None })
            })
            .collect(),
    };
    SessionCapabilities {
        // Typed in through the session manager or said through the agent's API, the pictures within the link's limits.
        // Files go to any agent that takes several lines: the node keeps them and adds a `File: <path>` line for each.
        say: agent.say.clone().filter(|_| keys || api_say).map(|s| SayCapabilities {
            pictures: s.pictures.map(|_| PictureLimits::say()),
            files: s.multiline.then(FileLimits::say),
            ..s
        }),
        queue: agent.queue.clone().map(|mut q| {
            q.edit &= keys || api_withdraw;
            q.send_now &= keys || api_send_now;
            q
        }),
        interrupt: agent.interrupt && (keys || cancel || api_stop),
        prompts: agent.prompts.clone().map(|mut p| {
            p.answer = p.answer.filter(|_| keys || api_answer);
            p
        }),
        commands: !command_list.is_empty(),
        command_list,
        // Through its own model menu, which only Claude Code's is known well enough to drive.
        model: agent.model.clone().filter(|m| keys && harness == Some("claude") && !m.models.is_empty()),
        subagents: agent.subagents,
        transcript: agent.transcript,
        // The registry sets it: it knows every plugin's role (`sessions::finish`)
        missing_plugin: None,
        mcp: mcp_server && (hosted || harness.is_some_and(crate::start::takes_mcp)),
        // Its tab, through its session manager (sc-12754): never a session its harness plugin runs itself.
        rename: manager.is_some_and(|m| m.rename) && !hosted,
    }
}

/// What the agent supports when no harness plugin says: what the node knows of it by name, through its terminal
/// alone. Claude Code takes what's typed (several lines, pictures, queued while it works) and slash commands; every
/// agent, known or not, stops on its interrupt key. No queue, prompts or transcript: those come from a harness plugin.
fn known(harness: Option<&str>) -> SessionCapabilities {
    match harness {
        Some("claude") => SessionCapabilities {
            say: Some(SayCapabilities {
                while_working: WhileWorking::Queue,
                multiline: true,
                pictures: Some(PictureLimits::say()),
                files: None,
            }),
            interrupt: true,
            commands: true,
            command_list: default_commands(),
            model: Some(claude_models()),
            ..Default::default()
        },
        // Stopped only while its screen offers its interrupt key, so an agent the node doesn't know is safe too.
        _ => SessionCapabilities { interrupt: true, ..Default::default() },
    }
}

/// The slash commands typed into an agent that takes them and names none: the two that act at once in every agent
/// that has them.
fn default_commands() -> Vec<SlashCommand> {
    let c = |command: &str, description: &str| SlashCommand {
        command: command.into(),
        description: Some(description.into()),
    };
    vec![
        c("/compact", "Summarise the conversation so far to free up context"),
        c("/clear", "Start a new conversation in this session"),
    ]
}

/// The harnesses Fleetlayer has a plugin for: the harness, its name to show, and the plugin's command in node.yaml.
const PLUGINS: &[(&str, &str, &str)] = &[
    ("claude", "Claude Code", "fleetlayer-claude-code"),
    ("codex", "Codex", "fleetlayer-harness codex"),
    ("pi", "pi", "fleetlayer-harness pi"),
    ("opencode", "OpenCode", "fleetlayer-harness opencode"),
    ("gemini", "Gemini CLI", "fleetlayer-harness gemini"),
    ("cursor", "Cursor", "fleetlayer-harness cursor"),
    ("agy", "Antigravity CLI", "fleetlayer-harness agy"),
];

/// Why a session of `harness` can't reach Fleetlayer, when no plugin on this node speaks for that harness and
/// Fleetlayer has one for it (sc-12591: Codex sessions on a machine without the codex plugin for 11 days, unnoticed).
/// `speaks`: whether some plugin on the node speaks for a harness.
pub fn missing_plugin(harness: Option<&str>, speaks: impl Fn(&str) -> bool) -> Option<String> {
    let (h, name, command) = PLUGINS.iter().find(|(h, ..)| Some(*h) == harness)?;
    (!speaks(h)).then(|| {
        format!(
            "{name} sessions run here, but this machine has no {h} plugin running, so their transcripts, messages and \
             approvals can't reach Fleetlayer. Add it to the node's plugins (command: {command}), or see why it stopped"
        )
    })
}

/// One line per harness whose sessions run here without its plugin (`capabilities.missing_plugin`), for the node's
/// health.
pub async fn missing_plugin_problems(registry: &crate::sessions::Registry) -> Vec<String> {
    let mut lines: Vec<String> = registry
        .all()
        .await
        .into_iter()
        .filter(|s| s.ended.is_none())
        .filter_map(|s| s.meta.capabilities.and_then(|c| c.missing_plugin))
        .collect();
    lines.sort();
    lines.dedup();
    lines
}

/// The models Claude Code's own model menu offers by name, when no harness plugin says.
fn claude_models() -> ModelCapabilities {
    let m = |value: &str, name: &str| ModelOption { value: value.into(), name: name.into() };
    ModelCapabilities {
        models: vec![m("opus", "Opus"), m("fable", "Fable"), m("sonnet", "Sonnet"), m("haiku", "Haiku")],
    }
}

/// A harness plugin's role, if it speaks for `harness`.
pub fn speaking<'a>(role: Option<&'a HarnessRole>, harness: Option<&str>) -> Option<&'a HarnessRole> {
    role.filter(|r| harness.is_none_or(|h| r.harnesses.iter().any(|x| x == h)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_harness_fleetlayer_has_a_plugin_for_says_so_when_none_runs_here() {
        let note = missing_plugin(Some("codex"), |_| false).unwrap();
        assert!(note.starts_with("Codex sessions run here, but this machine has no codex plugin running"), "{note}");
        assert!(note.contains("command: fleetlayer-harness codex"), "{note}");
        // A plugin speaks for it: nothing to say
        assert_eq!(missing_plugin(Some("codex"), |h| h == "codex"), None);
        // Another harness's plugin doesn't count
        assert!(missing_plugin(Some("codex"), |h| h == "claude").is_some());
        // A harness Fleetlayer has no plugin for, or none named: nothing to fix here
        assert_eq!(missing_plugin(Some("aider"), |_| false), None);
        assert_eq!(missing_plugin(None, |_| false), None);
    }
    use fleetlayer_protocol::ext::{AnswerCapabilities, PromptCapabilities, PromptKind, QueueCapabilities};

    fn role(c: SessionCapabilities) -> HarnessRole {
        HarnessRole { harnesses: vec!["claude".into()], capabilities: Some(c), ..Default::default() }
    }

    fn claude_code() -> SessionCapabilities {
        SessionCapabilities {
            say: Some(SayCapabilities {
                while_working: WhileWorking::Queue,
                multiline: true,
                pictures: None,
                files: None,
            }),
            queue: Some(QueueCapabilities { edit: true, send_now: true }),
            interrupt: true,
            prompts: Some(PromptCapabilities {
                kinds: vec![PromptKind::Question],
                answer: Some(AnswerCapabilities {
                    multi_select: true,
                    multi_question: true,
                    other: true,
                    multi_select_other: true,
                    only: vec![],
                }),
            }),
            commands: true,
            subagents: true,
            transcript: true,
            missing_plugin: None,
            mcp: true,
            rename: false,
            command_list: default_commands(),
            model: Some(claude_models()),
        }
    }

    fn herdr() -> SessionManagerRole {
        SessionManagerRole { keys: true, interrupt: true, ..Default::default() }
    }

    #[test]
    fn what_the_harness_declares_reaches_the_session_when_its_manager_can_type() {
        let mut d = claude_code();
        d.say.as_mut().unwrap().pictures = Some(PictureLimits { max: 99, ..PictureLimits::say() });
        let c = compute(Some("claude"), Some(&role(d)), Some(&herdr()), None, true);
        // The node's own picture limits, never a plugin's.
        assert_eq!(c.say.as_ref().unwrap().pictures, Some(PictureLimits::say()));
        // Files to any agent that takes several lines: the node writes them and adds a line for each.
        assert_eq!(c.say.as_ref().unwrap().files, Some(FileLimits::say()));
        assert!(c.queue.as_ref().is_some_and(|q| q.edit && q.send_now));
        assert!(c.interrupt && c.commands && c.subagents && c.transcript && c.mcp);
        assert!(c.prompts.unwrap().answer.is_some());
    }

    #[test]
    fn a_manager_that_cant_type_takes_away_everything_typed() {
        let watch_only = SessionManagerRole { interrupt: true, ..Default::default() };
        let c = compute(Some("claude"), Some(&role(claude_code())), Some(&watch_only), None, false);
        assert_eq!(c.say, None);
        assert_eq!(c.queue, Some(QueueCapabilities { edit: false, send_now: false }), "still shown, not editable");
        assert!(c.interrupt, "ACP's session/cancel still stops it");
        assert!(!c.commands && !c.mcp);
        assert_eq!(c.prompts.unwrap().answer, None);
        let none = compute(Some("claude"), Some(&role(claude_code())), None, None, false);
        assert!(!none.interrupt && none.say.is_none());
    }

    /// Rename is the session manager's to offer (sc-12754), and never for a session its harness plugin runs itself.
    #[test]
    fn a_session_can_be_renamed_only_where_its_manager_renames_tabs() {
        let renames = SessionManagerRole { keys: true, rename: true, ..Default::default() };
        assert!(compute(Some("claude"), Some(&role(claude_code())), Some(&renames), None, false).rename);
        assert!(!compute(Some("claude"), Some(&role(claude_code())), Some(&herdr()), None, false).rename);
        assert!(!compute(Some("claude"), Some(&role(claude_code())), None, None, false).rename);
        let hosting = HarnessRole { hosts: true, ..role(claude_code()) };
        assert!(!compute(Some("claude"), Some(&hosting), Some(&renames), None, false).rename);
    }

    #[test]
    fn no_slash_commands_when_the_node_allows_none() {
        assert!(!compute(Some("claude"), Some(&role(claude_code())), Some(&herdr()), Some(&[]), false).commands);
    }

    #[test]
    fn without_a_harness_plugin_the_node_knows_claude_codes_terminal_and_everyones_interrupt_key() {
        let claude = compute(Some("claude"), None, Some(&herdr()), None, false);
        let say = claude.say.unwrap();
        assert_eq!((say.while_working, say.multiline, say.pictures.is_some()), (WhileWorking::Queue, true, true));
        assert!(claude.interrupt && claude.commands);
        assert!(claude.queue.is_none() && claude.prompts.is_none() && !claude.transcript);
        let codex = compute(Some("codex"), None, Some(&herdr()), None, true);
        assert_eq!(codex, SessionCapabilities { interrupt: true, mcp: true, ..Default::default() });
        let unknown = compute(None, None, Some(&herdr()), None, true);
        assert_eq!(unknown, SessionCapabilities { interrupt: true, ..Default::default() });
    }

    #[test]
    fn a_plugins_declaration_counts_only_for_the_harnesses_it_speaks_for() {
        let role =
            HarnessRole { harnesses: vec!["pi".into()], capabilities: Some(claude_code()), ..Default::default() };
        assert!(speaking(Some(&role), Some("pi")).is_some());
        assert!(speaking(Some(&role), Some("claude")).is_none());
        assert!(speaking(None, Some("pi")).is_none());
    }

    #[test]
    fn what_the_agents_api_takes_needs_no_keys() {
        let pi = HarnessRole {
            harnesses: vec!["pi".into()],
            say: true,
            answer: true,
            capabilities: Some(SessionCapabilities {
                say: Some(SayCapabilities {
                    while_working: WhileWorking::Steer,
                    multiline: true,
                    pictures: None,
                    files: None,
                }),
                prompts: Some(PromptCapabilities {
                    kinds: vec![PromptKind::Question],
                    answer: Some(AnswerCapabilities { other: true, ..Default::default() }),
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        let watch_only = SessionManagerRole::default();
        let c = compute(Some("pi"), Some(&pi), Some(&watch_only), None, false);
        assert_eq!(c.say.unwrap().while_working, WhileWorking::Steer);
        assert!(c.prompts.unwrap().answer.is_some());
        // Without the API, the same declaration needs a manager that types.
        let typed = HarnessRole { say: false, answer: false, ..pi };
        let c = compute(Some("pi"), Some(&typed), Some(&watch_only), None, false);
        assert!(c.say.is_none() && c.prompts.unwrap().answer.is_none());
        // A turn stopped through the agent's API needs no session manager at all.
        let codex = HarnessRole {
            harnesses: vec!["codex".into()],
            interrupt: true,
            capabilities: Some(SessionCapabilities { interrupt: true, ..Default::default() }),
            ..Default::default()
        };
        assert!(compute(Some("codex"), Some(&codex), None, None, false).interrupt);
        let keys_only = HarnessRole { interrupt: false, ..codex };
        assert!(!compute(Some("codex"), Some(&keys_only), None, None, false).interrupt);
    }

    #[test]
    fn absent_and_false_members_are_left_out_so_an_app_reads_absent_as_unsupported() {
        let c = compute(Some("codex"), None, Some(&herdr()), None, false);
        assert_eq!(serde_json::to_value(&c).unwrap(), serde_json::json!({"interrupt": true}));
        assert_eq!(serde_json::to_value(SessionCapabilities::default()).unwrap(), serde_json::json!({}));
    }

    #[test]
    fn send_now_through_the_agents_api_needs_no_keys_but_an_edit_still_does() {
        let mut d = claude_code();
        d.queue = Some(QueueCapabilities { edit: true, send_now: true });
        let mut r = role(d);
        let c = compute(Some("claude"), Some(&r), None, None, true);
        assert!(c.queue.as_ref().is_some_and(|q| !q.edit && !q.send_now));
        r.send_now = true;
        let c = compute(Some("claude"), Some(&r), None, None, true);
        assert!(c.queue.as_ref().is_some_and(|q| !q.edit && q.send_now));
    }
}
