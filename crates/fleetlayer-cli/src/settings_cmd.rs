//! `fleetlayer notify` and `fleetlayer icon`: people's notification settings and sessions' icons, set on the control
//! plane through this node (sc-10142).

use clap::{Args, Subcommand};
use serde_json::{Value, json};

#[derive(Debug, Args)]
pub struct NotifyArgs {
    /// Whose settings, by handle. Default: this node's owner. Someone else's only for a session shared with them (or
    /// one you started), and only while they let agents.
    #[arg(long = "for", value_name = "HANDLE")]
    pub person: Option<String>,
    /// One session: `<tab or ID>@<node>`, or a tab or session ID on this node. Without it, the person's defaults.
    #[arg(long)]
    pub session: Option<String>,
    /// Which events notify, comma-separated: needs-you, question, done, message (`--events none` for none).
    #[arg(long, value_delimiter = ',')]
    pub events: Option<Vec<String>>,
    /// On which devices, comma-separated: phone, web, desktop, slack, email (`--devices none` for none).
    #[arg(long, value_delimiter = ',')]
    pub devices: Option<Vec<String>>,
    /// Mute the session: nothing from it notifies (a permission prompt the person may answer still does when you,
    /// not they, muted it).
    #[arg(long, conflicts_with = "unmute", requires = "session")]
    pub mute: bool,
    #[arg(long, requires = "session")]
    pub unmute: bool,
    /// Back to the defaults (a session), or to the built-in defaults.
    #[arg(long)]
    pub reset: bool,
    #[arg(long, env = "FLEETLAYER_WHY")]
    pub why: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum IconCommand {
    /// Give sessions an icon: `--session <name>`, `--folder <path>[@<node>]` (every session in it) or
    /// `--project <name>`, and one of `--icon <library name>`, `--text <1-2 characters>`, `--site <host>` (its
    /// icon) or `--picture <https URL>` (a logo).
    Set {
        #[command(flatten)]
        scope: Scope,
        /// An icon from the library, by its name.
        #[arg(long, group = "kind", required = true)]
        icon: Option<String>,
        /// One or two characters to show instead.
        #[arg(long, group = "kind")]
        text: Option<String>,
        /// A website whose icon to show, by its host.
        #[arg(long, group = "kind")]
        site: Option<String>,
        /// A picture to show, such as a logo, by its https URL.
        #[arg(long, group = "kind")]
        picture: Option<String>,
        /// Its colour, as #rrggbb.
        #[arg(long)]
        colour: Option<String>,
        /// Why, in one line, if the access rules ask.
        #[arg(long, env = "FLEETLAYER_WHY")]
        why: Option<String>,
    },
    /// Take a rule away: its sessions go back to the next rule that matches, or none.
    Clear {
        #[command(flatten)]
        scope: Scope,
        /// Why, in one line, if the access rules ask.
        #[arg(long, env = "FLEETLAYER_WHY")]
        why: Option<String>,
    },
    /// Every icon rule.
    List,
}

#[derive(Debug, Args)]
#[group(required = true, multiple = false)]
pub struct Scope {
    /// One session, by its name.
    #[arg(long)]
    session: Option<String>,
    /// Every session in a folder, as `<path>[@<node>]`.
    #[arg(long)]
    folder: Option<String>,
    /// Every session of a project, by its name.
    #[arg(long)]
    project: Option<String>,
}

impl Scope {
    fn text(&self) -> String {
        match (&self.session, &self.folder, &self.project) {
            (Some(s), _, _) => format!("session:{s}"),
            (_, Some(f), _) => format!("folder:{f}"),
            (_, _, Some(p)) => format!("project:{p}"),
            _ => unreachable!("clap requires one"),
        }
    }
}

fn names(v: Option<Vec<String>>) -> Option<Vec<String>> {
    v.map(|l| l.into_iter().filter(|n| !n.trim().is_empty() && n.trim() != "none").collect())
}

pub async fn notify(peer: &fleetlayer_plugin::Peer, a: NotifyArgs, as_json: bool) -> anyhow::Result<()> {
    let muted = if a.mute {
        Some(true)
    } else if a.unmute {
        Some(false)
    } else {
        None
    };
    let req = json!({
        "person": a.person, "session": a.session, "events": names(a.events), "devices": names(a.devices),
        "muted": muted, "reset": a.reset, "why": a.why, "caller": crate::caller(),
    });
    let v: Value = crate::ask(peer, "node/notify", &req).await?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&v)?);
        return Ok(());
    }
    let s = &v["settings"];
    let join = |k: &str| {
        let l: Vec<&str> = s[k].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        if l.is_empty() { "none".to_string() } else { l.join(", ") }
    };
    let whose = v["person"].as_str().unwrap_or("?");
    match v["session"].as_str() {
        Some(session) => {
            println!("{whose}, from {session}: {}", if s["muted"] == json!(true) { "muted" } else { "not muted" });
        }
        None => println!("{whose}'s defaults (agents may set theirs for shared sessions: {})", v["agentsMay"]),
    }
    println!("  events:  {}\n  devices: {}", join("events"), join("devices"));
    Ok(())
}

pub async fn icon(peer: &fleetlayer_plugin::Peer, c: IconCommand, as_json: bool) -> anyhow::Result<()> {
    let req = match c {
        IconCommand::Set { scope, icon, text, site, picture, colour, why } => {
            let mut i = match (icon, text, site, picture) {
                (Some(n), ..) => json!({"icon": n}),
                (_, Some(t), ..) => json!({"text": t}),
                (_, _, Some(s), _) => json!({"site": s}),
                (_, _, _, Some(p)) => json!({"picture": p}),
                _ => unreachable!("clap requires one"),
            };
            if let Some(c) = colour {
                i["colour"] = json!(c);
            }
            json!({"scope": scope.text(), "icon": i, "why": why, "caller": crate::caller()})
        }
        IconCommand::Clear { scope, why } => {
            json!({"scope": scope.text(), "clear": true, "why": why, "caller": crate::caller()})
        }
        IconCommand::List => json!({"caller": crate::caller()}),
    };
    let v: Value = crate::ask(peer, "node/icon", &req).await?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&v)?);
        return Ok(());
    }
    let rules = v["rules"].as_array().cloned().unwrap_or_default();
    if rules.is_empty() {
        println!("No icon rules.");
    }
    for r in rules {
        println!(
            "{}  {}  (set by {})",
            r["scope"].as_str().unwrap_or("?"),
            r["icon"],
            r["setBy"].as_str().unwrap_or("?")
        );
    }
    Ok(())
}

/// What `fleetlayer session overflow` did.
pub fn print_overflow(v: &Value, json: bool) {
    if json {
        println!("{v}");
        return;
    }
    let who = format!(
        "{}@{}",
        v["tab"].as_str().or(v["sessionId"].as_str()).unwrap_or("?"),
        v["node"].as_str().unwrap_or("?")
    );
    match (v["on"].as_bool() == Some(true), v["all"].as_bool() == Some(true)) {
        (true, _) => println!(
            "{who} may carry on on the overflow account once every other Claude account is spent. It's paid with extra \
             usage: `fleetlayer session overflow {who} off` stops it."
        ),
        (false, false) => println!("{who} won't use the overflow account."),
        (false, true) => println!(
            "{who} isn't chosen by name now, but the control plane's usage.overflow.sessions: all still lets every \
             session use the overflow account."
        ),
    }
}

/// `fleetlayer usage cap`: the overflow account's daily cap and each account's last 24 hours.
pub fn print_cap(v: &Value, json: bool) {
    if json {
        println!("{v}");
        return;
    }
    let money = |a: f64, c: &str| format!("{a:.2} {c}").trim_end().to_string();
    let accounts = v["accounts"].as_array().cloned().unwrap_or_default();
    let currency = accounts.first().and_then(|a| a["currency"].as_str()).unwrap_or("");
    match v["cap"].as_f64() {
        Some(cap) => println!("The overflow account may spend {} in any 24 hours.", money(cap, currency)),
        None => println!("The overflow account has no daily cap."),
    }
    if v["from"] == "settings" && !v["cap"].is_null() {
        println!("That's usage.overflow.daily_cap from the control plane's settings, until someone changes it.");
    }
    for a in &accounts {
        let email = a["email"].as_str().unwrap_or("the overflow account");
        let spent = a["spentDay"].as_f64().unwrap_or(0.0);
        let c = a["currency"].as_str().unwrap_or("");
        let state = match a["state"].as_str() {
            Some("capped") => ": closed by the cap until you allow more, raise it, or the spending falls under it",
            Some("unread") => ": closed, because its spending hasn't been read for over 30 minutes",
            Some("carry_on") => ": over the cap, carrying on with the more you allowed today",
            _ => "",
        };
        println!("{email} spent {} in the last 24 hours{state}.", money(spent, c));
    }
}
