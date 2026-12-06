//! JSON-RPC 2.0, as ACP uses it: UTF-8 JSON, one message per line, requests in both directions.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Any message on the wire. Which fields are set says what it is: see [`Message::kind`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Message {
    pub jsonrpc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

/// What a [`Message`] is.
#[derive(Debug, PartialEq)]
pub enum Kind<'a> {
    Request { id: &'a Value, method: &'a str },
    Notification { method: &'a str },
    Response { id: &'a Value },
    Invalid,
}

impl Message {
    pub fn kind(&self) -> Kind<'_> {
        match (&self.id, &self.method) {
            (Some(id), Some(method)) => Kind::Request { id, method },
            (None, Some(method)) => Kind::Notification { method },
            (Some(id), None) if self.result.is_some() || self.error.is_some() => Kind::Response { id },
            _ => Kind::Invalid,
        }
    }

    pub fn request(id: i64, method: &str, params: Value) -> Message {
        Message {
            jsonrpc: "2.0".into(),
            id: Some(id.into()),
            method: Some(method.into()),
            params: Some(params),
            ..Default::default()
        }
    }

    pub fn notification(method: &str, params: Value) -> Message {
        Message { jsonrpc: "2.0".into(), method: Some(method.into()), params: Some(params), ..Default::default() }
    }

    pub fn response(id: Value, result: Result<Value, RpcError>) -> Message {
        let (result, error) = match result {
            Ok(v) => (Some(v), None),
            Err(e) => (None, Some(e)),
        };
        Message { jsonrpc: "2.0".into(), id: Some(id), result, error, ..Default::default() }
    }
}

/// A JSON-RPC error object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

impl std::error::Error for RpcError {}

/// Error codes: JSON-RPC's, ACP's and Fleetlayer's.
pub mod code {
    pub const PARSE_ERROR: i64 = -32700;
    pub const INVALID_REQUEST: i64 = -32600;
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const INVALID_PARAMS: i64 = -32602;
    pub const INTERNAL_ERROR: i64 = -32603;
    /// ACP: the session isn't known.
    pub const UNKNOWN_SESSION: i64 = -32002;
    /// Fleetlayer: the session isn't on this machine, or isn't running.
    pub const NOT_HERE: i64 = -32010;
    /// Fleetlayer: understood, and won't do it. The message says why, in a sentence a person can read.
    pub const REFUSED: i64 = -32011;
    /// Fleetlayer: the session runs, but can't take input now (blocked on a permission prompt or a question).
    pub const BUSY: i64 = -32012;
    /// Fleetlayer: this plugin has no way in for this session; the node may try another.
    pub const NO_CHANNEL: i64 = -32013;
    /// Fleetlayer: no session or node has that name (a typo, not an outage). `data.suggestions` lists up to three
    /// running names that contain it.
    pub const NO_SUCH: i64 = -32014;
    /// The blocked prompt an answer was for isn't showing any more: answered already, or gone.
    pub const PROMPT_GONE: i64 = -32015;
    /// Fleetlayer: too many requests of this kind in the last minute; try again later. Nothing was done.
    pub const RATE_LIMITED: i64 = -32016;
    /// Fleetlayer: the session is waiting on its person (a question, a permission prompt), so a message to it wasn't
    /// sent. `data` says what it waits on; the sender may send it anyway to wait in its queue (`queue`).
    pub const BLOCKED: i64 = -32017;
    /// Fleetlayer: the session is paused for usage, so a message to it was held: it's delivered when the session carries
    /// on (a newer one with the same repeat key replaces it). `data` says until when.
    pub const HELD: i64 = -32018;
    /// Fleetlayer: the two sides speak no version of a contract in common (docs/compatibility.md). `data` has
    /// `contract`, `ours` and `theirs` (each `[oldest, newest]`), `upgrade` (the side that must) and `release`.
    pub const VERSION_MISMATCH: i64 = -32019;
    /// Fleetlayer: the other side went away before answering.
    pub const CLOSED: i64 = -32099;
}

impl RpcError {
    pub fn new(code: i64, message: impl Into<String>) -> RpcError {
        RpcError { code, message: message.into(), data: None }
    }
    /// Whether this answer to a session start says for certain that no session started: refused, not there, not
    /// allowed, or limited. A timeout, a closed link, an unexpected error or one marked `data.mayHaveArrived` (a session
    /// that opened and waits at its startup screen) may have started one.
    pub fn certainly_not_started(&self) -> bool {
        let certain = [
            code::INVALID_PARAMS,
            code::METHOD_NOT_FOUND,
            code::UNKNOWN_SESSION,
            code::NOT_HERE,
            code::REFUSED,
            code::BUSY,
            code::NO_SUCH,
            code::RATE_LIMITED,
            code::BLOCKED,
        ];
        certain.contains(&self.code) && !self.data.as_ref().is_some_and(|d| d["mayHaveArrived"] == true)
    }
    pub fn method_not_found(method: &str) -> RpcError {
        RpcError::new(code::METHOD_NOT_FOUND, format!("unknown method {method}"))
    }
    pub fn invalid_params(e: impl std::fmt::Display) -> RpcError {
        RpcError::new(code::INVALID_PARAMS, e.to_string())
    }
    pub fn internal(e: impl std::fmt::Display) -> RpcError {
        RpcError::new(code::INTERNAL_ERROR, e.to_string())
    }
    pub fn not_here(message: impl Into<String>) -> RpcError {
        RpcError::new(code::NOT_HERE, message)
    }
    /// No session or node by that name, with up to three names that contain it (`did you mean …?` in the message).
    pub fn no_such(what: &str, suggestions: Vec<String>) -> RpcError {
        let message = match suggestions.as_slice() {
            [] => what.to_string(),
            [one] => format!("{what}; did you mean '{one}'?"),
            [rest @ .., last] => format!(
                "{what}; did you mean {} or '{last}'?",
                rest.iter().map(|s| format!("'{s}'")).collect::<Vec<_>>().join(", ")
            ),
        };
        RpcError { code: code::NO_SUCH, message, data: Some(serde_json::json!({ "suggestions": suggestions })) }
    }
    pub fn refused(message: impl Into<String>) -> RpcError {
        RpcError::new(code::REFUSED, message)
    }

    /// A link's hello refused because a key it presented doesn't match the one the control plane pinned for the node
    /// (sc-10329): `data: {reason: "key"}`, so the node can tell it from a refusal its build caused.
    pub fn key_refused(message: impl Into<String>) -> RpcError {
        RpcError { data: Some(serde_json::json!({"reason": KEY_REASON})), ..RpcError::refused(message) }
    }

    /// Whether this is a [`RpcError::key_refused`].
    pub fn is_key_refusal(&self) -> bool {
        self.code == code::REFUSED && self.data.as_ref().and_then(|d| d.get("reason")).and_then(|r| r.as_str()) == Some(KEY_REASON)
    }
}

/// `data.reason` of a hello refused for a key that doesn't match its pin.
pub const KEY_REASON: &str = "key";

#[cfg(test)]
mod key_refusal_tests {
    use super::*;

    /// Only a hello refused for its keys is a key refusal: a plain refusal (the same code) isn't, so a node can't take
    /// a build that can't speak its plane's protocol for a key problem (sc-10329).
    #[test]
    fn a_key_refusal_is_told_apart_from_other_refusals() {
        assert!(RpcError::key_refused("node x presented a different sign key").is_key_refusal());
        assert!(!RpcError::refused("node x presented a different sign key").is_key_refusal());
        let round: RpcError =
            serde_json::from_value(serde_json::to_value(RpcError::key_refused("k")).unwrap()).unwrap();
        assert!(round.is_key_refusal(), "it survives the wire");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A start refused or not allowed certainly didn't start; a timeout, a closed link or a session waiting at its
    /// startup screen may have.
    #[test]
    fn which_start_answers_are_certain() {
        assert!(RpcError::refused("no").certainly_not_started());
        assert!(RpcError::new(code::RATE_LIMITED, "slow down").certainly_not_started());
        assert!(!RpcError::internal("didn't start within two and a half minutes").certainly_not_started());
        assert!(!RpcError::new(code::CLOSED, "link lost").certainly_not_started());
        let opened = RpcError { data: Some(json!({"mayHaveArrived": true})), ..RpcError::refused("sign in") };
        assert!(!opened.certainly_not_started());
    }

    #[test]
    fn messages_say_what_they_are() {
        let m: Message =
            serde_json::from_value(json!({"jsonrpc":"2.0","id":1,"method":"session/list","params":{}})).unwrap();
        assert_eq!(m.kind(), Kind::Request { id: &json!(1), method: "session/list" });
        let m: Message =
            serde_json::from_value(json!({"jsonrpc":"2.0","method":"session/update","params":{}})).unwrap();
        assert_eq!(m.kind(), Kind::Notification { method: "session/update" });
        let m: Message = serde_json::from_value(json!({"jsonrpc":"2.0","id":"a","result":null})).unwrap();
        // A null result deserializes as None: still a response, because it has an id and no method.
        assert_eq!(m.kind(), Kind::Invalid, "serde reads result: null as absent");
        let m: Message = serde_json::from_value(json!({"jsonrpc":"2.0","id":"a","result":{}})).unwrap();
        assert_eq!(m.kind(), Kind::Response { id: &json!("a") });
    }

    #[test]
    fn a_response_serializes_one_of_result_or_error() {
        let ok = serde_json::to_value(Message::response(json!(3), Ok(json!({})))).unwrap();
        assert_eq!(ok, json!({"jsonrpc":"2.0","id":3,"result":{}}));
        let err = serde_json::to_value(Message::response(json!(3), Err(RpcError::not_here("gone")))).unwrap();
        assert_eq!(err, json!({"jsonrpc":"2.0","id":3,"error":{"code":-32010,"message":"gone"}}));
    }
}
