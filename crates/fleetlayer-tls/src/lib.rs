//! HTTPS for a Fleetlayer service that holds its own certificate (docs/tls.md).
//!
//! The service gets its certificate from an ACME CA (Let's Encrypt by default) with TLS-ALPN-01, answering the CA's
//! check on the same port and name it serves, so a passthrough ingress that routes by name (SNI) is all it needs in
//! front: no DNS token, no port 80, and nothing in front of it ever holds its key. Renewals follow the CA's renewal
//! information (ARI, RFC 9773), which Let's Encrypt exempts from every rate limit.
//!
//! - The private key stays in a directory on the machine (`Settings::dir`), never in the [`Store`], so a store that's
//!   replicated or backed up (a hosted cell's SQLite) never holds what could serve the service's names. A copy that
//!   finds the store's certificate but not its key (it moved) makes a new key and orders a replacement for the
//!   certificate it found, which the CA treats as a renewal.
//! - The ACME account's key stays there too: the CA reuses an account's validations for up to 30 days, so a copy of
//!   the account could order certificates for the service's names without reaching it. A copy without it makes a new
//!   account and passes the check again. Only the certificate chain, which is public, lives in the [`Store`].
//! - A handshake is answered only for the service's own names, compared whole after normalising (lowercase, no
//!   trailing dot). An unknown name, or no name at all, gets no certificate.

mod issue;
mod listener;
mod names;
mod resolver;
mod store;

pub use issue::{Settings, Status, Tls, pin};
pub use listener::{TlsAddr, TlsListener, plain_connect_info};
pub use names::normalise;
pub use resolver::ACME_TLS_ALPN;
pub use store::{DirStore, Store};

/// Let's Encrypt's production directory.
pub const LETS_ENCRYPT: &str = "https://acme-v02.api.letsencrypt.org/directory";
/// Let's Encrypt's staging directory: untrusted certificates, much higher limits. For tests.
pub const LETS_ENCRYPT_STAGING: &str = "https://acme-staging-v02.api.letsencrypt.org/directory";

#[cfg(test)]
pub(crate) mod test_util {
    use std::sync::Arc;

    use rustls::sign::CertifiedKey;

    /// A self-signed certificate for `name`, ready to serve.
    pub fn self_signed(name: &str) -> Arc<CertifiedKey> {
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = rcgen::CertificateParams::new(vec![name.to_owned()]).unwrap().self_signed(&key).unwrap();
        let provider = rustls::crypto::aws_lc_rs::default_provider();
        let der = rustls::pki_types::PrivateKeyDer::Pkcs8(key.serialize_der().into());
        let signing = provider.key_provider.load_private_key(der).unwrap();
        Arc::new(CertifiedKey::new(vec![cert.der().clone()], signing))
    }
}
