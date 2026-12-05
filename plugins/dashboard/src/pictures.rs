//! Pictures sent from a session's message box (sc-9814, stage 4): the page's script shrinks each one in the browser
//! and sends it with the words; the dashboard checks them against what the session takes (its node's
//! `capabilities.say.pictures`, or the control plane's own limits when it says nothing) before passing them on as
//! the person, and the control plane and the node check them again.

use base64::Engine as _;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::model::Session;

/// What one message to a session may carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max: usize,
    pub max_bytes: usize,
    pub total_bytes: usize,
}

/// The control plane's own limits: at most 4 pictures, 5 MiB each, 8 MiB together.
const PLANE: Limits = Limits { max: 4, max_bytes: 5 << 20, total_bytes: 8 << 20 };

/// The most a message box's request may be: its pictures as base64 and its words, as the control plane takes.
pub const BODY_MAX: usize = 14 << 20;

/// What the session takes, or None when it takes no pictures: only a session whose node says it does
/// (`capabilities.say.pictures`), as the control plane sends pictures to no other.
pub fn limits(x: &Session) -> Option<Limits> {
    let p = x.meta.capabilities.as_ref()?.get("say")?.get("pictures").filter(|p| p.is_object())?;
    let n = |k: &str, d: usize| p[k].as_u64().map_or(d, |v| v as usize);
    Some(Limits {
        max: n("max", PLANE.max).clamp(1, PLANE.max),
        max_bytes: n("maxBytes", PLANE.max_bytes).min(PLANE.max_bytes),
        total_bytes: n("totalBytes", PLANE.total_bytes).min(PLANE.total_bytes),
    })
}

/// One picture as the page's script sends it: its bytes, base64. What it says its type is (`mediaType`) is left
/// unread: the type comes from the bytes.
#[derive(Debug, Deserialize)]
pub struct Sent {
    pub data: String,
}

/// The pictures checked, as the control plane's say takes them (`[{mediaType, data}]`), with their type read from
/// their first bytes, never from what the browser said; or why they can't go, in words.
pub fn check(x: &Session, sent: &[Sent]) -> Result<Vec<Value>, String> {
    if sent.is_empty() {
        return Ok(vec![]);
    }
    let l = limits(x).ok_or("This session doesn't take pictures: send words only.")?;
    if sent.len() > l.max {
        return Err(format!("At most {} {} with one message.", l.max, if l.max == 1 { "picture" } else { "pictures" }));
    }
    let mut total = 0usize;
    let mut out = vec![];
    for p in sent {
        // Base64 is four characters for every three bytes: anything longer than the limit allows is refused unread.
        if p.data.len() > l.max_bytes.div_ceil(3) * 4 + 4 {
            return Err(too_big(l));
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(p.data.as_bytes())
            .map_err(|_| "A picture didn't arrive whole: add it again.".to_string())?;
        if bytes.len() > l.max_bytes {
            return Err(too_big(l));
        }
        total += bytes.len();
        let media_type = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            "image/png"
        } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            "image/jpeg"
        } else {
            return Err("Only PNG and JPEG pictures can be sent.".into());
        };
        out.push(json!({"mediaType": media_type, "data": p.data}));
    }
    if total > l.total_bytes {
        return Err(format!("Those pictures are too big together: at most {} MB.", l.total_bytes >> 20));
    }
    Ok(out)
}

fn too_big(l: Limits) -> String {
    format!("A picture is too big: at most {} MB each.", l.max_bytes >> 20)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(caps: Option<Value>) -> Session {
        let mut meta = json!({"tab": "api"});
        if let Some(c) = caps {
            meta["capabilities"] = c;
        }
        serde_json::from_value(json!({"sessionId": "s1", "node": "laptop", "meta": meta})).unwrap()
    }

    fn pic(bytes: &[u8], _claimed_type: &str) -> Sent {
        Sent { data: base64::engine::general_purpose::STANDARD.encode(bytes) }
    }

    /// The type comes from the bytes; the session's own limits apply, never above the control plane's; a session
    /// that takes no pictures is told so in words.
    #[test]
    fn pictures_are_checked_against_what_the_session_takes() {
        let png = b"\x89PNG\r\n\x1a\nrest";
        let jpeg = [0xff, 0xd8, 0xff, 0xe0, 1, 2];
        assert_eq!(limits(&session(None)), None, "a session that says nothing takes none");
        let x = session(Some(json!({"say": {"pictures": {}}})));
        let ok = check(&x, &[pic(png, "image/jpeg"), pic(&jpeg, "")]).unwrap();
        assert_eq!(ok[0]["mediaType"], "image/png", "the bytes say what it is");
        assert_eq!(ok[1]["mediaType"], "image/jpeg");
        assert!(check(&x, &[pic(b"<svg/>", "image/png")]).unwrap_err().contains("PNG and JPEG"));
        assert!(check(&x, &[Sent { data: "!!".into() }]).unwrap_err().contains("whole"));
        let five: Vec<Sent> = (0..5).map(|_| pic(png, "image/png")).collect();
        assert!(check(&x, &five).unwrap_err().contains("At most 4 pictures"));
        let none = session(Some(json!({"say": {"multiline": true}})));
        assert_eq!(limits(&none), None);
        assert!(check(&none, &[pic(png, "image/png")]).unwrap_err().contains("doesn't take pictures"));
        assert_eq!(check(&none, &[]).unwrap(), Vec::<Value>::new(), "words alone always go");
        let small =
            session(Some(json!({"say": {"pictures": {"max": 9, "maxBytes": 8, "totalBytes": 99999999999u64}}})));
        assert_eq!(limits(&small), Some(Limits { max: 4, max_bytes: 8, total_bytes: 8 << 20 }));
        assert!(
            check(&small, &[pic(png, "image/png"), pic(b"\x89PNG\r\n\x1a\n-too-long", "image/png")])
                .unwrap_err()
                .contains("too big")
        );
        let one = session(Some(json!({"say": {"pictures": {"max": 1}}})));
        assert!(check(&one, &[pic(png, ""), pic(png, "")]).unwrap_err().contains("At most 1 picture "));
    }
}
