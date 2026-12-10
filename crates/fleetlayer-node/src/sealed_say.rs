//! A person's words sealed to this node (sc-10486, `docs/envelopes.md` "People's messages"): the phone, the dashboard
//! and a page's chat seal what the person says, and the control plane passes it on unread
//! (`SessionAction::Say { sealed }`). Here it's opened and checked before anything of it is typed:
//!
//! - sealed to this node's keys (both layers: `pq::open`), for this node, this session (by its ID) and this message;
//! - sealed within [`SayPlain::MAX_AGE`], and taken once: its body's hash is claimed in `delivery-ids.json` like a
//!   sealed address (`deliver::Deliveries`), so a copy the plane kept can't be typed again;
//! - signed by the person's device, its approver key as the sign-in service pins it now (asked each time, so a removed
//!   device fails at delivery, not only when it sent); a say a node vouches for (the dashboard's or pages') isn't
//!   taken yet (sc-10486 stage 2).
//!
//! Then this node writes the line naming the speaker itself, `From <name> (<via>): `, unless the person is this node's
//! owner as the sign-in service says (`openbao::owner_of`): never on the plane's word. A node with `says: sealed: true`
//! takes no say in the clear from its plane ([`refuse_clear`]).

use std::sync::atomic::{AtomicBool, Ordering};

use fleetlayer_protocol::link::{self as l, SayPlain, SaySpeaker, SignedSay};
use fleetlayer_protocol::rpc::RpcError;
use sha2::Digest;

use crate::Node;

static BY_CONFIG: AtomicBool = AtomicBool::new(false);

/// Take no say in the clear from the control plane from now on (`says: sealed: true` in node.yaml).
pub fn seal_by_config() {
    BY_CONFIG.store(true, Ordering::Relaxed);
}

/// Whether this node takes people's says only sealed.
pub fn on() -> bool {
    BY_CONFIG.load(Ordering::Relaxed)
}

/// A say from the plane with words in the clear, refused on a node that takes them only sealed, whatever the plane
/// says of itself.
pub fn refuse_clear(action: &l::SessionAction) -> Result<(), RpcError> {
    if let l::SessionAction::Say { sealed: None, .. } = action
        && on()
    {
        return Err(RpcError::refused(
            "this node takes people's messages only sealed to it (says: sealed in its node.yaml): send it from an app \
             that seals them",
        ));
    }
    Ok(())
}

/// What a sealed say opened to: what to type, and who said it, named only when they don't own this node.
#[derive(Debug)]
pub struct Opened {
    pub text: String,
    pub images: Vec<l::SayImage>,
    pub files: Vec<l::SayFile>,
    pub speaker: Option<SaySpeaker>,
    /// Signed by the person's own device (not only vouched for by a node).
    pub by_device: bool,
}

/// How many sealed says a minute this node looks up a device's key for: each costs a request to the sign-in service.
const DEVICE_ASKS_PER_MINUTE: u32 = 120;

static DEVICE_ASKS: std::sync::Mutex<(i64, u32)> = std::sync::Mutex::new((0, 0));

fn device_ask_allowed(now_ms: i64) -> bool {
    let mut m = DEVICE_ASKS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let minute = now_ms / 60_000;
    if m.0 != minute {
        *m = (minute, 0);
    }
    m.1 += 1;
    m.1 <= DEVICE_ASKS_PER_MINUTE
}

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// Open and check a sealed say for session `session_id` here, with the plane's message ID `id` (`<person>/<message>`)
/// and its word on who's speaking (`speaker`, only ever used for their name, and only when it names the signer).
pub async fn open(
    node: &Node,
    session_id: &str,
    id: Option<&str>,
    sealed: &str,
    speaker: Option<&SaySpeaker>,
) -> Result<Opened, RpcError> {
    let refused = |why: String| RpcError::refused(format!("a sealed message wasn't taken: {why}"));
    let opened = crate::pq::open(&node.identity, &node.pq_identity, sealed)
        .map_err(|e| refused(format!("it doesn't open with this node's keys ({e})")))?;
    let signed: SignedSay = serde_json::from_slice(&opened).map_err(|_| refused("not a signed message".into()))?;
    drop(opened);
    let plain: SayPlain = serde_json::from_str(&signed.body).map_err(|_| refused("not a person's message".into()))?;
    check_plain(&plain, &node.name, session_id, id, now_ms()).map_err(refused)?;
    let by_device = signed.device.is_some();
    match (&signed.device, &signed.node) {
        (Some(device), None) => device_check(node, device, &plain, &signed).await.map_err(refused)?,
        (None, Some(_)) => {
            return Err(refused("a message a node vouches for isn't taken yet: send it from the app".into()));
        }
        _ => return Err(refused("it's signed by a device or a node, one of them".into())),
    }
    // Taken once: the plane can't hand the same sealed copy over again.
    let hash = hex::encode(sha2::Sha256::digest(signed.body.as_bytes()));
    if node.deliveries.claim(&format!("say:{hash}"), true).await?.is_some() {
        return Err(refused("it was taken already".into()));
    }
    let owner = crate::openbao::owner_of(node, &node.name, 60).await;
    let speaker = named(&plain, speaker, owner);
    let text = match &speaker {
        Some(s) => with_line(&line(s), plain.text),
        None => plain.text,
    };
    Ok(Opened { text, images: plain.images, files: plain.files, speaker, by_device })
}

/// The checks of what's inside that need nothing fetched: what it is, for this node, this session and this message,
/// and sealed recently.
fn check_plain(plain: &SayPlain, me: &str, session_id: &str, id: Option<&str>, now: i64) -> Result<(), String> {
    if plain.kind != SayPlain::KIND {
        return Err("not a person's message".into());
    }
    if plain.node != me {
        return Err(format!("it was sealed for {}, not this node", plain.node));
    }
    if plain.session != session_id {
        return Err("it was sealed for another session".into());
    }
    // The plane keeps one person's message IDs from meeting another's (`<person>/<id>`); the device knows only its own.
    let Some(id) = id else { return Err("it came without its message ID".into()) };
    if plain.id.is_empty() || !(id == plain.id || id.ends_with(&format!("/{}", plain.id))) {
        return Err("it was sealed for another message".into());
    }
    if plain.at > now + SayPlain::CLOCK_SLACK {
        return Err("it says it was sealed in the future".into());
    }
    if now - plain.at > SayPlain::MAX_AGE {
        return Err("it was sealed over ten minutes ago: send it again".into());
    }
    Ok(())
}

/// A device's signature on a say: its key as the sign-in service pins it now, for the person the say names, in this
/// node's fleet.
async fn device_check(
    node: &Node,
    device: &l::DeviceSigner,
    plain: &SayPlain,
    signed: &SignedSay,
) -> Result<(), String> {
    if plain.person != device.person {
        return Err("it names another person than the device's".into());
    }
    if node.workload_identity.is_none() {
        return Err("a message from a phone needs this node to have a sign-in service (identity: in node.yaml)".into());
    }
    let issuer = crate::openbao::issuer(node)?;
    let tenant = crate::openbao::my_tenant(node).await?;
    if !device_ask_allowed(now_ms()) {
        return Err("too many sealed messages from phones this minute: try again shortly".into());
    }
    let pin = crate::openbao::pinned_key(&issuer, &device.approver_key).await?;
    crate::secret_put::check_device_sig(
        device,
        &pin,
        &tenant,
        &l::device_say_message(signed.body.as_bytes()),
        &signed.sig,
    )
}

/// Who to name in front of the words: nobody when the signer owns this node by the sign-in service's word, otherwise
/// the signer, with the plane's name for them only when the plane names the same person.
fn named(plain: &SayPlain, speaker: Option<&SaySpeaker>, owner: Result<Option<String>, String>) -> Option<SaySpeaker> {
    if matches!(&owner, Ok(Some(o)) if *o == plain.person) {
        return None;
    }
    let told = speaker.filter(|s| s.id == plain.person);
    let name = told.map(|s| plain_line(&s.name, 60)).filter(|n| !n.is_empty()).unwrap_or_else(|| plain.person.clone());
    Some(SaySpeaker {
        person: told.map_or_else(|| l::person_signer(&plain.person), |s| s.person.clone()),
        name,
        via: plain_line(&plain.via, 120),
        id: plain.person.clone(),
    })
}

/// The line naming a speaker, as the control plane wrote it before says were sealed.
fn line(s: &SaySpeaker) -> String {
    if s.via.is_empty() { format!("From {}: ", s.name) } else { format!("From {} ({}): ", s.name, s.via) }
}

fn with_line(line: &str, text: String) -> String {
    if text.is_empty() { line.trim_end().to_string() } else { format!("{line}{text}") }
}

/// One line of plain text: no control or hidden characters, spaces collapsed, at most `max` characters.
fn plain_line(s: &str, max: usize) -> String {
    let kept: String =
        s.chars().map(|c| if c.is_control() || fleetlayer_protocol::plain::is_hidden(c) { ' ' } else { c }).collect();
    kept.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(at: i64) -> SayPlain {
        SayPlain {
            kind: SayPlain::KIND.into(),
            node: "home".into(),
            session: "sid-1".into(),
            id: "m-1".into(),
            person: "p_dana".into(),
            via: "the Fleetlayer app".into(),
            at,
            text: "hello".into(),
            images: vec![],
            files: vec![],
        }
    }

    /// A sealed say is for this node, this session (by ID) and this message, sealed in the last ten minutes.
    #[test]
    fn a_sealed_say_is_checked_against_where_it_was_delivered() {
        let now = 1_000_000_000;
        let ok = |p: &SayPlain, session: &str, id: Option<&str>| check_plain(p, "home", session, id, now);
        let p = plain(now - 1000);
        assert_eq!(ok(&p, "sid-1", Some("person:dana/m-1")), Ok(()));
        assert_eq!(ok(&p, "sid-1", Some("m-1")), Ok(()));
        assert!(ok(&p, "sid-2", Some("person:dana/m-1")).unwrap_err().contains("another session"));
        assert!(ok(&p, "sid-1", Some("person:dana/m-2")).unwrap_err().contains("another message"));
        assert!(ok(&p, "sid-1", Some("person:dana/xm-1")).unwrap_err().contains("another message"));
        assert!(ok(&p, "sid-1", None).unwrap_err().contains("message ID"));
        assert!(check_plain(&p, "work", "sid-1", Some("m-1"), now).unwrap_err().contains("not this node"));
        assert!(ok(&plain(now - SayPlain::MAX_AGE - 1), "sid-1", Some("m-1")).unwrap_err().contains("ten minutes"));
        assert!(ok(&plain(now + SayPlain::CLOCK_SLACK + 1), "sid-1", Some("m-1")).unwrap_err().contains("future"));
        let mut other = plain(now);
        other.kind = "fleetlayer.secret-put/1".into();
        assert!(ok(&other, "sid-1", Some("m-1")).is_err());
    }

    /// The node names the speaker itself: nobody only when the sign-in service says the signer owns this node, so a
    /// plane can't make someone else's words read as the owner's; the plane's name only when it names the signer.
    #[test]
    fn the_node_names_whoever_isnt_its_owner() {
        let p = plain(0);
        let told =
            SaySpeaker { person: "person:dana".into(), name: "Dana\nK".into(), via: "x".into(), id: "p_dana".into() };
        assert_eq!(named(&p, Some(&told), Ok(Some("p_dana".into()))), None, "the owner's own machine");
        let s = named(&p, Some(&told), Ok(Some("p_sam".into()))).unwrap();
        assert_eq!(
            (s.name.as_str(), s.via.as_str(), s.person.as_str()),
            ("Dana K", "the Fleetlayer app", "person:dana")
        );
        assert_eq!(line(&s), "From Dana K (the Fleetlayer app): ");
        // Can't check the owner: named. No owner: named.
        assert!(named(&p, Some(&told), Err("down".into())).is_some());
        assert!(named(&p, None, Ok(None)).is_some());
        // The plane names someone else: its name isn't used.
        let wrong = SaySpeaker { id: "p_sam".into(), name: "Sam".into(), ..told.clone() };
        let s = named(&p, Some(&wrong), Ok(None)).unwrap();
        assert_eq!((s.name.as_str(), s.person.as_str()), ("p_dana", "person:p_dana"));
        assert_eq!(with_line("From Dana: ", String::new()), "From Dana:");
        assert_eq!(with_line("From Dana: ", "hi".into()), "From Dana: hi");
    }

    /// A node with `says: sealed: true` refuses a say in the clear, and only that.
    #[test]
    fn a_sealing_node_refuses_clear_says() {
        let clear = l::SessionAction::Say {
            text: "hi".into(),
            id: None,
            images: vec![],
            files: vec![],
            speaker: None,
            sealed: None,
        };
        let sealed = l::SessionAction::Say {
            text: String::new(),
            id: Some("m".into()),
            images: vec![],
            files: vec![],
            speaker: None,
            sealed: Some("x".into()),
        };
        assert!(refuse_clear(&clear).is_ok(), "off by default");
        seal_by_config();
        assert!(refuse_clear(&clear).unwrap_err().message.contains("only sealed"));
        assert!(refuse_clear(&sealed).is_ok());
        assert!(refuse_clear(&l::SessionAction::Interrupt).is_ok());
        BY_CONFIG.store(false, Ordering::Relaxed);
    }
}
