//! Fleetlayer's hosted cells, as everything that treats them differently recognises them: the domain their planes live
//! under, and the mark on the setup codes the cell provisioner gives (sc-10901). The one place for both: the node's
//! untrusted default, the provisioner and `fleetlayer plane root init` read them from here.

/// The domain hosted cells' planes live under (`<name>.fleetlayer.cloud`).
pub const CELL_DOMAIN: &str = "fleetlayer.cloud";

/// How a hosted cell's setup code starts: `frs_h_` and 32 base32 characters. A self-hosted control plane's codes are
/// `frs_` and base32 alone, which never holds `_`, so the two can't be confused; both start `frs_`, which is what the
/// apps check.
pub const HOSTED_CODE_PREFIX: &str = "frs_h_";

/// Whether `host` is under [`CELL_DOMAIN`] (case and a trailing dot aside).
#[must_use]
pub fn is_cell_host(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == CELL_DOMAIN || host.strip_suffix(CELL_DOMAIN).is_some_and(|rest| rest.ends_with('.'))
}

/// Whether `code` was given by a hosted cell's provisioner.
#[must_use]
pub fn is_hosted_code(code: &str) -> bool {
    code.trim().starts_with(HOSTED_CODE_PREFIX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_and_codes() {
        for (host, hosted) in [
            ("fleetlayer.cloud", true),
            ("acme.fleetlayer.cloud", true),
            ("ACME.fleetlayer.cloud.", true),
            ("evilfleetlayer.cloud", false),
            ("fleetlayer.cloud.example.com", false),
            ("acme.cells.test", false),
        ] {
            assert_eq!(is_cell_host(host), hosted, "{host}");
        }
        assert!(is_hosted_code(" frs_h_abcdefghijklmnopqrstuvwxyz234567"));
        assert!(!is_hosted_code("frs_habcdefghijklmnopqrstuvwxyz23456"), "a self-hosted code may start with h");
    }
}
