//! Host names, compared whole: one normal form for the settings, the SNI a client sends and the CA's identifiers.

use anyhow::{bail, ensure};

/// A DNS name in the form every comparison uses: lowercase ASCII, without a trailing dot. Refuses anything that isn't
/// a plain host name of letters, digits, hyphens and dots (so no wildcards, IP addresses, empty labels or non-ASCII
/// text: an internationalised name is given in its `xn--` form, and compared as such).
pub fn normalise(name: &str) -> anyhow::Result<String> {
    let n = name.strip_suffix('.').unwrap_or(name).to_ascii_lowercase();
    ensure!(!n.is_empty() && n.len() <= 253, "{name:?} isn't a host name");
    for label in n.split('.') {
        ensure!(!label.is_empty() && label.len() <= 63, "{name:?} has an empty or overlong label");
        ensure!(
            label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
            "{name:?} isn't a host name (letters, digits, hyphens and dots only)"
        );
        ensure!(!label.starts_with('-') && !label.ends_with('-'), "{name:?} has a label starting or ending with '-'");
    }
    if n.split('.').all(|l| l.bytes().all(|b| b.is_ascii_digit())) {
        bail!("{name:?} is an IP address, not a host name");
    }
    ensure!(n.contains('.'), "{name:?} has no domain (a certificate needs a full name)");
    Ok(n)
}

/// The names a client may ask for, normalised, in the order given (the first is the certificate's subject), without
/// repeats.
pub fn normalise_all(names: &[String]) -> anyhow::Result<Vec<String>> {
    let mut out: Vec<String> = Vec::with_capacity(names.len());
    for name in names {
        let n = normalise(name)?;
        if !out.contains(&n) {
            out.push(n);
        }
    }
    ensure!(!out.is_empty(), "tls needs at least one name");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_form() {
        assert_eq!(normalise("Acme.Fleetlayer.Cloud.").unwrap(), "acme.fleetlayer.cloud");
        assert_eq!(normalise("xn--bcher-kva.example").unwrap(), "xn--bcher-kva.example");
        for bad in [
            "",
            ".",
            "*.example.com",
            "a..example.com",
            "-a.example.com",
            "a-.example.com",
            "bücher.example",
            "10.0.0.1",
            "localhost",
            "a b.example.com",
            "a_b.example.com",
        ] {
            assert!(normalise(bad).is_err(), "{bad:?} was accepted");
        }
    }

    #[test]
    fn all_keeps_order_and_drops_repeats() {
        let n = normalise_all(&["B.example.com".into(), "a.example.com".into(), "b.example.com.".into()]).unwrap();
        assert_eq!(n, ["b.example.com", "a.example.com"]);
        assert!(normalise_all(&[]).is_err());
    }
}
