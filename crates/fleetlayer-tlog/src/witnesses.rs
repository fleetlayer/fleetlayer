//! The check every witness list goes through, wherever it's set: a control plane's `audit_witnesses` and
//! `key_log_witnesses` (fleetlayer-control's settings) and the hosted provisioner's `key_log_witnesses`
//! (fleetlayer-cells), so a list one accepts the other never refuses.

use crate::Cosigner;

/// Check a list of witnesses, each its submission prefix and its cosignature key (C2SP vkey), as `field` names them
/// in its settings: the prefix is an http(s) address with a host, and nothing else (no user name or password, query
/// or fragment, nor spaces around it); the key parses; no witness is listed twice, by key or by name and ID. Answers
/// each witness's key, in order.
pub fn check<'a>(field: &str, list: impl IntoIterator<Item = (&'a str, &'a str)>) -> Result<Vec<Cosigner>, String> {
    let mut seen: Vec<Cosigner> = vec![];
    for (url, key) in list {
        prefix(url).map_err(|(why, shown)| format!("{field}: {shown} isn't a witness's address: {why}"))?;
        let key = Cosigner::parse(key).map_err(|e| format!("{field}: the key of {url}: {e}"))?;
        if seen.iter().any(|o| o.key == key.key || (o.name == key.name && o.id == key.id)) {
            return Err(format!("{field} lists {} twice", key.name));
        }
        seen.push(key);
    }
    Ok(seen)
}

/// A witness's submission prefix: `…/add-checkpoint` is posted under it. A refusal comes with the address as it may
/// be shown: without its user name and password, which mustn't reach a log. Before it parses, an address with an `@`
/// in it isn't shown at all, since what comes before the `@` may be one.
fn prefix(s: &str) -> Result<(), (&'static str, String)> {
    let shown = if s.contains('@') { "an address with an '@' in it".to_string() } else { s.to_string() };
    let refuse = |why| Err((why, shown.clone()));
    if s.trim() != s {
        return refuse("it has spaces around it");
    }
    let Ok(mut u) = url::Url::parse(s) else { return refuse("it isn't a URL") };
    if !matches!(u.scheme(), "https" | "http") {
        return refuse("it isn't http(s)");
    }
    if u.host_str().is_none_or(str::is_empty) {
        return refuse("it has no host");
    }
    if !u.username().is_empty() || u.password().is_some() {
        // An http(s) URL with a host always takes these.
        let _ = u.set_username("");
        let _ = u.set_password(None);
        return Err(("it holds a user name or password", u.to_string()));
    }
    if u.query().is_some() || u.fragment().is_some() {
        return refuse("it has a query or fragment");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CosignerKey;

    fn key(name: &str, seed: u8) -> String {
        CosignerKey::from_seed(name, &[seed; 32]).unwrap().cosigner().to_string()
    }

    #[test]
    fn a_good_list_answers_its_keys_in_order() {
        let (a, b) = (key("w1.example", 1), key("w2.example", 2));
        let ks = check("f", [("https://w1.example/", a.as_str()), ("http://10.0.0.5:8080/w/", b.as_str())]).unwrap();
        assert_eq!(ks.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(), ["w1.example", "w2.example"]);
        assert!(check("f", []).unwrap().is_empty());
    }

    #[test]
    fn only_a_plain_http_address_is_a_prefix() {
        let k = key("w1.example", 1);
        for (url, why) in [
            ("ftp://w1.example/", "isn't http(s)"),
            ("https//w1.example/", "isn't a URL"),
            ("w1.example", "isn't a URL"),
            ("https://", "isn't a URL"),
            ("file:///etc/passwd", "isn't http(s)"),
            ("https://user:pw@w1.example/", "user name or password"),
            ("https://user@w1.example/", "user name or password"),
            ("https://w1.example/?a=1", "query or fragment"),
            ("https://w1.example/#x", "query or fragment"),
            (" https://w1.example/", "spaces around it"),
            ("https://w1.example/\n", "spaces around it"),
            // Refused before they parse (or as another scheme): what's before the '@' may be a password, so the address
            // isn't shown
            (" https://user:pw@w1.example/", "spaces around it"),
            ("https//user:pw@w1.example/", "isn't a URL"),
            ("user:pw@w1.example", "isn't http(s)"),
        ] {
            let err = check("audit_witnesses", [(url, k.as_str())]).unwrap_err();
            assert!(err.starts_with("audit_witnesses: ") && err.contains(why), "{url:?}: {err}");
            assert!(!err.contains("pw") && !err.contains("user@"), "the user info stays out of the message: {err}");
        }
    }

    #[test]
    fn a_bad_key_or_a_witness_twice_is_refused() {
        let (a, b) = (key("w1.example", 1), key("w2.example", 2));
        let err = check("f", [("https://w1.example/", "KEY")]).unwrap_err();
        assert!(err.starts_with("f: the key of https://w1.example/"), "{err}");
        let err = check("f", [("https://w1.example/", a.as_str()), ("https://w3.example/", a.as_str())]).unwrap_err();
        assert_eq!(err, "f lists w1.example twice");
        assert!(check("f", [("https://a.example/", a.as_str()), ("https://b.example/", b.as_str())]).is_ok());
    }
}
