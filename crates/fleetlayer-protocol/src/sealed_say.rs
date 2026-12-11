//! A person's words sealed to the session's node (sc-10486, `docs/envelopes.md`): the phone, the dashboard and a page's
//! chat seal what the person says, so the control plane routes and checks it by who's saying it, to which session, how
//! big and how often, but never reads it. The node opens it ([`SignedSay`] inside a nested seal to its keys, as secret
//! puts are), checks it's for this node, this session and this message, fresh and taken once, and signed by the
//! person's device (its approver key as the sign-in service pins it) or vouched for by a node allowed to speak for
//! them; then it writes the line naming the speaker itself.

use serde::{Deserialize, Serialize};

use crate::link::{SayFile, SayImage};
use crate::secret_put::DeviceSigner;

/// The most a sealed say may be, base64: a say's pictures and files (8 MB) and its words, sealed and encoded.
pub const SEALED_SAY_MAX: usize = 12 << 20;

/// What a device signs for a say: its own domain, never a put's or a node's.
pub const DEVICE_SAY_DOMAIN: &[u8] = b"fleetlayer-say/device/1\0";
/// What a node signs when it vouches for a person's say (the dashboard's or pages' node, sc-10486 stage 2).
pub const NODE_SAY_DOMAIN: &[u8] = b"fleetlayer-say/node/1\0";

/// The bytes a device's approver key signs for a say whose [`SignedSay::body`] is `body`.
pub fn device_say_message(body: &[u8]) -> Vec<u8> {
    let mut m = DEVICE_SAY_DOMAIN.to_vec();
    m.extend_from_slice(body);
    m
}

/// The bytes a node's key signs for a say it vouches for.
pub fn node_say_message(body: &[u8]) -> Vec<u8> {
    let mut m = NODE_SAY_DOMAIN.to_vec();
    m.extend_from_slice(body);
    m
}

/// What's sealed: the signed body, its signature, and who signed it (a device, or the node that vouches).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignedSay {
    /// A [`SayPlain`] as JSON: signed as these exact bytes.
    pub body: String,
    /// base64url without padding.
    pub sig: String,
    /// The person's device that signed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceSigner>,
    /// The node that vouches for it, by name: one that hosts the dashboard or pages for the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    /// Which of the device's keys signed it: none for its approver key, [`SignedSay::MESSAGES`] for the messages key its
    /// approver key vouched for (`crate::messages_key`, sc-10486 stage 3). Not signed itself: a say marked with the
    /// wrong key fails against the other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_with: Option<String>,
}

impl SignedSay {
    /// [`SignedSay::signed_with`] for a say signed with the device's messages key.
    pub const MESSAGES: &str = "messages";
}

impl std::fmt::Debug for SignedSay {
    /// Never the words.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignedSay")
            .field("device", &self.device)
            .field("node", &self.node)
            .field("signed_with", &self.signed_with)
            .finish_non_exhaustive()
    }
}

/// A person's say, everything the node checks it against inside: the node and session it's for, the message, who said
/// it and when, so a sealed copy can't be typed into another session, as another message, or twice.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SayPlain {
    /// [`SayPlain::KIND`].
    pub kind: String,
    /// The node it's for, by its own name.
    pub node: String,
    /// The session it's for, by its session ID (a tab can be renamed).
    pub session: String,
    /// The message's ID: the say's `id`.
    pub id: String,
    /// The person who said it (`p_…`).
    pub person: String,
    /// Where they wrote it (`the Fleetlayer app`, `a page's chat: <space>/<folder>`), for the line naming them.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub via: String,
    /// When it was sealed (Unix milliseconds).
    pub at: i64,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<SayImage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<SayFile>,
    /// An answer's chosen options ([`SayPlain::ANSWER_KIND`]): the node refuses the answer when the ones the plane passes
    /// on differ, so a plane can't flip a choice beside the person's sealed words (sc-12477).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chosen: Option<Vec<u32>>,
}

impl SayPlain {
    pub const KIND: &str = "fleetlayer.say/1";
    /// A person's answer to one question of a form: its words (maybe none) and its chosen options, with
    /// [`answer_id`] as its `id` (sc-12477).
    pub const ANSWER_KIND: &str = "fleetlayer.answer/1";
    /// How old a sealed say may be when it's opened.
    pub const MAX_AGE: i64 = 600_000;
    /// How far ahead of the node's clock its sealing may say it was.
    pub const CLOCK_SLACK: i64 = 60_000;
}

/// What a long answer ID is hashed under ([`answer_id`]).
pub const ANSWER_ID_DOMAIN: &[u8] = b"fleetlayer-answer-id/1\0";

/// The ID a sealed answer to question `question` (from 0) of version `version` of form `form_id` is sealed with: the
/// node builds it again from the answer the plane passes on, so a sealed answer can't be moved to another question,
/// version or form. `answer:<form>:<version>:<question>` when that's at most 64 characters with no `/`; otherwise the
/// SHA-256 of it under [`ANSWER_ID_DOMAIN`], in lowercase hex (64 characters, never a `:`).
pub fn answer_id(form_id: &str, version: u32, question: usize) -> String {
    use sha2::Digest;
    let whole = format!("answer:{form_id}:{version}:{question}");
    if whole.len() <= 64 && !whole.contains('/') {
        return whole;
    }
    let mut h = sha2::Sha256::new();
    h.update(ANSWER_ID_DOMAIN);
    h.update(whole.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

impl std::fmt::Debug for SayPlain {
    /// Never the words.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SayPlain")
            .field("node", &self.node)
            .field("session", &self.session)
            .field("id", &self.id)
            .field("person", &self.person)
            .finish_non_exhaustive()
    }
}

/// `_fleetlayer.dev/say/seal`: what a person says to one session, by its node and ID, for this node to sign and seal.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaySeal {
    /// The session's node.
    pub node: String,
    /// The session's ID.
    pub session: String,
    /// Who says it: the signed-in person's ID (`p_…`).
    pub for_person: String,
    /// The say's message ID, as the plugin sends it (`messageId`).
    pub id: String,
    /// Where they said it, shown after their name (`dashboard`, a page's address).
    #[serde(default)]
    pub via: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub images: Vec<SayImage>,
    #[serde(default)]
    pub files: Vec<SayFile>,
    /// Seal it as an answer ([`SayPlain::ANSWER_KIND`]) with these chosen options, `id` being its [`answer_id`]: no
    /// pictures or files (sc-12477).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<Vec<u32>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An answer's ID whole while it's short and has no `/`, and otherwise the domain-separated SHA-256 of it: the
    /// phone builds the same bytes (`SealedAnswersTests` in the app checks these values).
    #[test]
    fn an_answer_id_names_its_form_version_and_question() {
        assert_eq!(answer_id("f-deploy", 2, 0), "answer:f-deploy:2:0");
        assert_ne!(answer_id("f-deploy", 2, 0), answer_id("f-deploy", 2, 1));
        assert_ne!(answer_id("f-deploy", 2, 0), answer_id("f-deploy", 3, 0));
        let long = "q".repeat(60);
        let hashed = answer_id(&long, 1, 0);
        assert_eq!(hashed.len(), 64);
        assert!(hashed.chars().all(|c| c.is_ascii_hexdigit()) && !hashed.contains(':'));
        assert_ne!(hashed, answer_id(&long, 1, 1));
        assert_eq!(answer_id("a/b", 1, 0).len(), 64, "never a / in an ID");
        assert_eq!(
            answer_id("a/b", 1, 0),
            "dfe357c495a6ceba78695e981cb412d5ebc7ac7abfb9fe95a9fe314cb4917650",
            "pinned"
        );
    }
}
