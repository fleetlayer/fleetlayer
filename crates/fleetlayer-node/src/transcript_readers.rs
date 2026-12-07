//! Who this node shows its sessions' transcripts to, by ownership (sc-10323, step 1). The control plane checks `read`
//! before it asks for a transcript; while same-owner sealing is on (`summaries: {same_owner: true}`, or started by
//! itself once the sign-in service shows machines with another owner, sc-10378) this node checks too, so a wrong policy can't show one person's sessions to another. A node
//! owned by a person serves its transcripts, and searches over them, only to the readers of its sealed summaries:
//!
//! - **Nodes:** itself, and the anchored nodes with its owner, as the sign-in service records owners
//!   ([`crate::sealed::same_owner`]).
//! - **People** reading through the control plane (the phone apps, the dashboard): its owner alone. An admin who owns
//!   it reads as its owner; no other admin does, whatever the control plane says about the machine, since that rests
//!   on the policy this check guards against.
//! - **A share:** a read the control plane makes through a share of the session it holds.
//!
//! A terminal on a session (`link/terminal_serve`) is held to the same readers, since its scrollback shows the same
//! conversation (sc-10390); it's opened only by sessions, never by a person through the control plane. A person route
//! that ever opens one must fill in `reader`, as the transcript routes do, or a node a person owns refuses it.
//!
//! The caller and the person are the control plane's word: this guards against a wrong policy, not a control plane
//! that lies. Sealing pages to the reader (step 2) closes that.
//!
//! **A control plane the node doesn't trust** (`control.untrusted`, [`crate::hosted`]) never gets a page on the word
//! of its caller alone: such a node always seals its transcripts ([`crate::sealed_transcripts`] is forced on as it
//! starts), so a page opens only for the reader the node itself seals it to, whoever the plane says asked. Terminals
//! from such a plane are refused ([`check_terminal`]): a terminal's stream isn't sealed to a reader, so the node can't
//! hold it to the transcript's readers. [`hosted`] is the one place that decides this, for signed policy to take over
//! later (sc-10787 step 3). A node owned by nobody, a team or the tenant, or one
//! with same-owner sealing off, serves as the policy decides. A node whose owner the sign-in service can't confirm serves
//! only itself.

use fleetlayer_protocol::link::TranscriptReader;
use fleetlayer_protocol::rpc::RpcError;

use crate::Node;

/// What the decision needs to know about this node.
#[derive(Debug, Clone, PartialEq)]
pub enum Mine {
    /// Not held to its owner: no `same_owner`, or owned by nobody, a team or the tenant.
    Open,
    /// Owned by this person (`p_…`).
    Person(String),
    /// Its owner couldn't be confirmed at the sign-in service.
    Unknown(String),
}

/// Whether `caller` may read: `Ok` or the refusal's words. `same_owner_nodes` are the anchored nodes with this
/// node's owner.
pub fn decide(
    mine: &Mine,
    this_node: &str,
    caller: &str,
    reader: Option<&TranscriptReader>,
    shared: bool,
    same_owner_nodes: &[String],
) -> Result<(), String> {
    let owner = match mine {
        Mine::Open => return Ok(()),
        Mine::Person(p) => p,
        Mine::Unknown(why) => {
            if reader.is_none()
                && !caller.starts_with("person:")
                && caller.rsplit_once('@').is_some_and(|(_, n)| n == this_node)
            {
                return Ok(());
            }
            return Err(format!(
                "{this_node} shows its transcripts only to its owner's machines and devices, and its owner can't be \
                 confirmed at the sign-in service now ({why})"
            ));
        }
    };
    if shared {
        return Ok(());
    }
    if let Some(handle) = caller.strip_prefix("person:") {
        return match reader {
            Some(r) if r.person_id == *owner => Ok(()),
            Some(_) => Err(format!("{this_node} shows its transcripts only to its owner, and {handle} isn't")),
            None => Err(format!(
                "{this_node} shows its transcripts only to its owner, and the control plane didn't say who {handle} \
                 is (update the control plane)"
            )),
        };
    }
    let Some((who, node)) = caller.rsplit_once('@') else {
        return Err(format!("{this_node} shows its transcripts only to its owner's machines"));
    };
    // A plugin of one of her machines reading for a person (the dashboard, sc-10439): for her alone.
    if let Some(r) = reader
        && r.person_id != *owner
    {
        return Err(format!("{this_node} shows its transcripts only to its owner, and {who} reads for someone else"));
    }
    if node == this_node || same_owner_nodes.iter().any(|n| n == node) {
        return Ok(());
    }
    Err(format!(
        "{this_node} shows its transcripts only to its owner's machines, and {node} isn't one (her machines are the \
         ones confirmed at the sign-in service with her as their owner)"
    ))
}

/// What a plane the node doesn't trust may read: a transcript only while this node seals them (so the caller the plane
/// names doesn't decide who opens a page), and never a terminal. `Ok` or the refusal's words.
pub fn hosted(terminal: bool, sealed: bool) -> Result<(), &'static str> {
    if terminal {
        return Err("a terminal's stream isn't sealed to the reader who asked, so the node can't hold it to the \
                    transcript's readers on the control plane's word about who's watching");
    }
    if !sealed {
        return Err("this node serves transcripts to its control plane only sealed to their reader, and its sealing is \
                    off");
    }
    Ok(())
}

/// [`decide`] for this node: a refusal is logged and audited, and comes back as the caller's error.
pub async fn check(node: &Node, caller: &str, reader: Option<&TranscriptReader>, shared: bool) -> Result<(), RpcError> {
    if crate::hosted::untrusted(node) {
        hosted(false, crate::sealed_transcripts::on())
            .map_err(|why| crate::hosted::refuse(node, "a transcript read in the clear", why))?;
    }
    // Its same-owner readers, which also starts same-owner sealing once the sign-in service shows another owner.
    let readers = crate::sealed::same_owner(node).await;
    if !crate::sealed::same_owner_on(node) {
        return Ok(());
    }
    let mine = match crate::sealed::own_owner(node).await {
        Ok(Some(p)) if p.starts_with("p_") => Mine::Person(p),
        Ok(_) => Mine::Open,
        Err(e) => Mine::Unknown(e),
    };
    if mine == Mine::Open {
        return Ok(());
    }
    let nodes: Vec<String> = match &mine {
        Mine::Person(_) => readers.into_iter().map(|(n, _)| n).collect(),
        _ => vec![],
    };
    decide(&mine, &node.name, caller, reader, shared, &nodes).map_err(|why| {
        tracing::warn!(caller, "refused a transcript read: {why}");
        node.audit.note("transcript-refused", caller, &why);
        RpcError::refused(why)
    })
}

/// [`check`] for a terminal on a session (`link/terminal_serve`): held to the transcript's readers, and refused
/// outright by a node whose control plane it doesn't trust.
pub async fn check_terminal(node: &Node, caller: &str) -> Result<(), RpcError> {
    if crate::hosted::untrusted(node) {
        hosted(true, crate::sealed_transcripts::on())
            .map_err(|why| crate::hosted::refuse(node, "a terminal on a session", why))?;
    }
    check(node, caller, None, false).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_untrusted_plane_reads_only_sealed_and_never_a_terminal() {
        assert!(hosted(false, true).is_ok());
        assert!(hosted(false, false).unwrap_err().contains("sealing is off"));
        assert!(hosted(true, true).unwrap_err().contains("terminal's stream isn't sealed"));
        assert!(hosted(true, false).is_err());
    }

    fn person(id: &str) -> TranscriptReader {
        TranscriptReader { person_id: id.into() }
    }

    #[test]
    fn a_persons_machine_shows_transcripts_to_her_own_machines_and_her_alone() {
        let mine = Mine::Person("p_masha".into());
        let hers = vec!["masha-phone-box".to_string()];
        let d = |caller: &str, reader: Option<&TranscriptReader>, shared: bool| {
            decide(&mine, "masha-mac", caller, reader, shared, &hers)
        };
        assert!(d("review@masha-mac", None, false).is_ok(), "itself");
        assert!(d("worker@masha-phone-box", None, false).is_ok(), "her other machine");
        assert!(d("plugin:dashboard@masha-mac", None, false).is_ok());
        let e = d("fleetlayer@agents", None, false).unwrap_err();
        assert!(e.contains("agents isn't one") && e.contains("sign-in service"), "{e}");
        assert!(d("person:masha", Some(&person("p_masha")), false).is_ok(), "her phone");
        // An admin isn't let in on a member's machine, whatever the control plane says the machine is.
        let e = d("person:nathan", Some(&person("p_nathan")), false).unwrap_err();
        assert!(e.contains("nathan isn't"), "{e}");
        assert!(d("person:masha", None, false).unwrap_err().contains("update the control plane"));
        assert!(d("person:dana", Some(&person("p_dana")), true).is_ok(), "through a share");
        assert!(d("fleetlayer@agents", None, true).is_ok(), "a session through a share");
        // The dashboard reading for a person (sc-10439): on her machine, for her alone.
        assert!(d("plugin:dashboard@masha-phone-box", Some(&person("p_masha")), false).is_ok());
        let e = d("plugin:dashboard@masha-mac", Some(&person("p_nathan")), false).unwrap_err();
        assert!(e.contains("reads for someone else"), "{e}");
        assert!(d("plugin:dashboard@agents", Some(&person("p_masha")), false).is_err(), "not her machine");
    }

    #[test]
    fn an_admin_who_owns_the_machine_reads_as_its_owner() {
        let mine = Mine::Person("p_nathan".into());
        assert!(decide(&mine, "laptop", "person:nathan", Some(&person("p_nathan")), false, &[]).is_ok());
        assert!(decide(&mine, "laptop", "person:ana", Some(&person("p_ana")), false, &[]).is_err());
    }

    #[test]
    fn open_machines_serve_as_the_policy_decides_and_an_unknown_owner_only_itself() {
        assert!(decide(&Mine::Open, "box", "x@elsewhere", None, false, &[]).is_ok());
        let unknown = Mine::Unknown("the sign-in service didn't answer".into());
        assert!(decide(&unknown, "mac", "review@mac", None, false, &[]).is_ok());
        let e = decide(&unknown, "mac", "x@box", None, false, &["box".into()]).unwrap_err();
        assert!(e.contains("can't be confirmed") && e.contains("didn't answer"), "{e}");
        assert!(decide(&unknown, "mac", "person:masha", Some(&person("p_masha")), false, &[]).is_err());
        assert!(decide(&unknown, "mac", "person:x@mac", None, false, &[]).is_err(), "a person is never the node");
        let e = decide(&unknown, "mac", "plugin:dashboard@mac", Some(&person("p_masha")), false, &[]);
        assert!(e.is_err(), "a read for a person needs her confirmed as the owner");
    }
}
