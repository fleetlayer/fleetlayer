//! Fleetlayer's key names (herdr's, lower case: `enter`, `escape`, `ctrl+c`) as the bytes a terminal sends for them,
//! for session managers that type into a terminal byte by byte (Rex, Orca).

use serde_json::Value;

/// Fleetlayer's key names (herdr's, lower case) as the bytes a terminal sends for them. A single character is typed
/// as it is.
pub fn key_bytes(name: &str) -> Option<String> {
    if name.chars().count() == 1 {
        return Some(name.into());
    }
    let lower = name.to_ascii_lowercase();
    let bytes = match lower.as_str() {
        "enter" | "return" => "\r",
        "tab" => "\t",
        "shift+tab" | "btab" | "backtab" => "\u{1b}[Z",
        "backspace" | "bspace" => "\u{7f}",
        "escape" | "esc" => "\u{1b}",
        "space" => " ",
        "up" => "\u{1b}[A",
        "down" => "\u{1b}[B",
        "right" => "\u{1b}[C",
        "left" => "\u{1b}[D",
        "home" => "\u{1b}[H",
        "end" => "\u{1b}[F",
        "pageup" | "pgup" => "\u{1b}[5~",
        "pagedown" | "pgdn" => "\u{1b}[6~",
        "delete" | "del" => "\u{1b}[3~",
        "insert" => "\u{1b}[2~",
        _ => {
            let rest = ["ctrl+", "ctrl-", "c-"].iter().find_map(|p| lower.strip_prefix(p))?;
            let mut chars = rest.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else { return None };
            return c.is_ascii_lowercase().then(|| char::from(c as u8 - b'a' + 1).to_string());
        }
    };
    Some(bytes.into())
}

/// The bytes for a list of key names, or the first name this helper doesn't know.
pub fn keys_bytes(keys: &[Value]) -> Result<String, String> {
    let mut out = String::new();
    for k in keys {
        let name = k.as_str().unwrap_or_default();
        out.push_str(&key_bytes(name).ok_or_else(|| format!("unknown key {name:?}"))?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn key_names_become_terminal_bytes() {
        assert_eq!(key_bytes("enter").as_deref(), Some("\r"));
        assert_eq!(key_bytes("Esc").as_deref(), Some("\u{1b}"));
        assert_eq!(key_bytes("ctrl+c").as_deref(), Some("\u{3}"));
        assert_eq!(key_bytes("down").as_deref(), Some("\u{1b}[B"));
        assert_eq!(key_bytes("y").as_deref(), Some("y"));
        assert_eq!(key_bytes("hyper+q"), None);
        assert_eq!(keys_bytes(&[json!("1"), json!("enter")]), Ok("1\r".into()));
        assert!(keys_bytes(&[json!("enter"), json!("nonsense")]).unwrap_err().contains("nonsense"));
    }
}
