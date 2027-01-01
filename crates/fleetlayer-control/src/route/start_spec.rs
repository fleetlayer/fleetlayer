//! What a start's approval is bound to and shows, and what the plane keeps of a person's words where they're sealed
//! (sc-11991).

use super::{App, l, names_sealed_on};

/// Whether the plane keeps a person's words to `node` off its records (sc-11991): it seals summaries or names
/// plane-wide, or `node` seals its own names. What a person types to a session there, and how they answer it, is
/// recorded by kind and size, never in words.
pub async fn words_sealed_on(app: &App, tenant: &str, node: &str) -> bool {
    crate::summaries::sealed() || names_sealed_on(app, tenant, node).await
}

/// A record of `answers` on a plane that keeps words off it: how many, never what.
pub(crate) fn answers_sealed(answers: &impl serde::Serialize) -> String {
    let n = serde_json::to_value(answers).ok().map_or(0, |v| v.as_array().map_or(1, Vec::len));
    format!("{n} answer{} (sealed: not kept here)", if n == 1 { "" } else { "s" })
}

/// The key a first prompt is hashed with on a plane that keeps words off its records: held in this process only, so
/// an approval's stored hash can't be matched against guessed prompts. An approval asked before a restart is asked
/// again after it.
fn prompt_key() -> &'static [u8; 32] {
    static KEY: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    KEY.get_or_init(rand::random)
}

/// What a start's approval is bound to and shows: its whole spec, the first prompt by its length and hash. Answers
/// (the hash, the detail the person sees).
#[cfg(test)]
pub fn start_spec(t: &l::SessionStart) -> (String, String) {
    start_spec_sealed(t, None, false)
}

/// A JSON object of `fields` in the order given, each value already JSON: what an approval's hash is taken over. Written
/// out by hand so the text, and the hash, never depend on how `serde_json::Value` orders an object's keys, which changes
/// with its `preserve_order` feature (on whenever another crate in the build turns it on, sc-9656). The order is the one
/// every release and image build gave these objects (each also builds a crate that turns the feature on), so approvals
/// given before keep matching.
pub(crate) fn canonical(fields: &[(&str, String)]) -> String {
    let body: Vec<String> = fields.iter().map(|(k, v)| format!("{}:{v}", serde_json::Value::from(*k))).collect();
    format!("{{{}}}", body.join(","))
}

/// A string as JSON text, or `null`.
pub(crate) fn json_text(v: Option<&str>) -> String {
    v.map_or_else(|| "null".to_string(), |v| serde_json::Value::from(v).to_string())
}

/// What a start's approval is bound to, with the usage tier the new session will be given (a person's start from the
/// apps sets it once the session is running, so an approved start can't be given another tier afterwards), as the
/// plane binds it: sealed where the start's node keeps words off the plane
/// ([`words_sealed_on`]), a node that seals its own names included, as a say to it is.
pub async fn start_spec_on(app: &App, tenant: &str, t: &l::SessionStart, tier: Option<u8>) -> (String, String) {
    start_spec_sealed(t, tier, words_sealed_on(app, tenant, &t.node).await)
}

/// [`start_spec_on`] on a plane that keeps words off its records (`sealed_words`) or not (sc-11991): sealed, the
/// first prompt is bound by a keyed hash and shown by its length alone, since a plain SHA-256 of a short prompt ("yes",
/// "continue") is recovered by trying candidates.
pub(super) fn start_spec_sealed(t: &l::SessionStart, tier: Option<u8>, sealed_words: bool) -> (String, String) {
    use sha2::Digest;
    let prompt = t.spec.prompt.as_deref().map(|p| {
        let h = if sealed_words {
            use hmac::{KeyInit, Mac};
            let mut m = <hmac::Hmac<sha2::Sha256> as KeyInit>::new_from_slice(prompt_key()).expect("any key length");
            m.update(p.as_bytes());
            hex::encode(m.finalize().into_bytes())
        } else {
            hex::encode(sha2::Sha256::digest(p.as_bytes()))
        };
        (p.len(), h)
    });
    let j = |v: Option<&str>| json_text(v);
    let mut fields: Vec<(&str, String)> = vec![
        ("node", j(Some(&t.node))),
        ("tab", j(t.spec.tab.as_deref())),
        ("cwd", j(t.spec.cwd.as_deref())),
        ("harness", j(t.spec.harness.as_deref())),
        ("model", j(t.spec.model.as_deref())),
        ("effort", j(t.spec.effort.as_deref())),
        ("resume", j(t.spec.resume.as_deref())),
        ("prompt", j(prompt.as_ref().map(|(_, h)| h.as_str()))),
    ];
    // Only when given, so a start that names none is bound to the same hash as before managers could be named.
    if let Some(m) = &t.spec.manager {
        fields.push(("manager", j(Some(m))));
    }
    // A chat runs under its manager's chat settings, not the node's arguments: another thing to approve. Only when
    // given, too.
    if let Some(s) = &t.spec.surface {
        fields.push(("surface", j(Some(s))));
    }
    // Likewise only when given.
    if let Some(tier) = tier {
        fields.push(("tier", tier.to_string()));
    }
    // A sealed tab, by the hash of its envelope: an approval of one sealed start is spent on that start alone.
    let sealed = t.address.as_ref().map(|a| hex::encode(sha2::Sha256::digest(a.to_string().as_bytes())));
    if let Some(h) = &sealed {
        fields.push(("address", j(Some(h))));
    }
    let hash = hex::encode(sha2::Sha256::digest(canonical(&fields).as_bytes()));
    let mut detail = match (&t.spec.tab, &t.spec.resume) {
        (Some(tab), Some(id)) => format!("resume session {id} as {tab} on {}", t.node),
        (None, Some(id)) => format!("resume session {id} on {}", t.node),
        (Some(tab), None) => format!("start {tab} on {}", t.node),
        (None, None) if sealed.is_some() => format!("start a session on {} (its tab sealed to that node)", t.node),
        (None, None) => format!("start a session on {}", t.node),
    };
    if let Some(cwd) = &t.spec.cwd {
        detail.push_str(&format!(" in {cwd}"));
    }
    let how: Vec<String> =
        [("harness", &t.spec.harness), ("model", &t.spec.model), ("effort", &t.spec.effort), ("in", &t.spec.manager)]
            .iter()
            .filter_map(|(k, v)| v.as_ref().map(|v| format!("{k} {v}")))
            .collect();
    if !how.is_empty() {
        detail.push_str(&format!(" ({})", how.join(", ")));
    }
    if t.spec.surface.as_deref() == Some("chat") {
        detail.push_str(" as a chat in its session manager");
    }
    if let Some((len, h)) = &prompt {
        if sealed_words {
            detail.push_str(&format!(", first prompt of {len} bytes"));
        } else {
            detail.push_str(&format!(", first prompt of {len} bytes (sha256 {})", &h[..12]));
        }
    }
    // Sealed inside the address (sc-10391), so bound by its hash above, but nobody here can read it: say so.
    if t.prompt_sealed {
        detail.push_str(&format!(". The first message is sealed to {}: it can't be shown here", t.node));
    }
    if let Some(tier) = tier {
        detail.push_str(&format!(", usage tier {tier}"));
    }
    (hash, detail)
}
