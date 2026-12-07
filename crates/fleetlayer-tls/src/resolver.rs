//! Which certificate a handshake gets: the service's, for its own names only, or a TLS-ALPN-01 challenge certificate
//! (RFC 8737) while the CA checks a name.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;

/// The ALPN protocol of TLS-ALPN-01. A connection that negotiates it is closed after the handshake: no request is
/// ever read on it.
pub const ACME_TLS_ALPN: &[u8] = b"acme-tls/1";

#[derive(Debug)]
pub(crate) struct Resolver {
    /// The service's names, normalised.
    names: Vec<String>,
    current: RwLock<Option<Arc<CertifiedKey>>>,
    /// Challenge certificates by name, only while an order is being validated.
    challenges: Mutex<HashMap<String, Arc<CertifiedKey>>>,
}

impl Resolver {
    pub(crate) fn new(names: Vec<String>) -> Self {
        Self { names, current: RwLock::new(None), challenges: Mutex::new(HashMap::new()) }
    }

    pub(crate) fn install(&self, key: Arc<CertifiedKey>) {
        *self.current.write().unwrap_or_else(|e| e.into_inner()) = Some(key);
    }

    pub(crate) fn current(&self) -> Option<Arc<CertifiedKey>> {
        self.current.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Answers the CA's check for `name` with `key` until [`Self::clear_challenges`]. Refused for any name that isn't
    /// the service's.
    pub(crate) fn set_challenge(&self, name: &str, key: Arc<CertifiedKey>) -> anyhow::Result<()> {
        let n = crate::names::normalise(name)?;
        anyhow::ensure!(
            self.names.contains(&n),
            "the CA asked about {name:?}, which isn't one of this service's names"
        );
        self.challenges.lock().unwrap_or_else(|e| e.into_inner()).insert(n, key);
        Ok(())
    }

    pub(crate) fn clear_challenges(&self) {
        self.challenges.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    fn pick(&self, sni: Option<&str>, acme: bool) -> Option<Arc<CertifiedKey>> {
        // No name, or one that isn't ours: no certificate, so the handshake fails. Never a default.
        let name = crate::names::normalise(sni?).ok()?;
        if !self.names.contains(&name) {
            return None;
        }
        if acme {
            return self.challenges.lock().unwrap_or_else(|e| e.into_inner()).get(&name).cloned();
        }
        self.current()
    }
}

impl ResolvesServerCert for Resolver {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let acme = hello.alpn().is_some_and(|mut protocols| protocols.any(|p| p == ACME_TLS_ALPN));
        self.pick(hello.server_name(), acme)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::self_signed;

    #[test]
    fn only_own_names_get_a_certificate() {
        let r = Resolver::new(vec!["acme.example.com".into(), "hooks.acme.example.com".into()]);
        assert!(r.pick(Some("acme.example.com"), false).is_none(), "nothing installed yet");
        let cert = self_signed("acme.example.com");
        r.install(cert.clone());
        assert!(Arc::ptr_eq(&r.pick(Some("ACME.example.com."), false).unwrap(), &cert));
        assert!(r.pick(Some("hooks.acme.example.com"), false).is_some());
        for other in [None, Some("badacme.example.com"), Some("x.acme.example.com"), Some("example.com"), Some("")] {
            assert!(r.pick(other, false).is_none(), "{other:?} got a certificate");
        }
    }

    #[test]
    fn challenges_only_for_acme_and_own_names() {
        let r = Resolver::new(vec!["acme.example.com".into()]);
        let served = self_signed("acme.example.com");
        r.install(served.clone());
        let challenge = self_signed("acme.example.com");
        assert!(r.set_challenge("other.example.com", challenge.clone()).is_err());
        assert!(r.pick(Some("acme.example.com"), true).is_none(), "no challenge set: no certificate");
        r.set_challenge("Acme.Example.com", challenge.clone()).unwrap();
        assert!(Arc::ptr_eq(&r.pick(Some("acme.example.com"), true).unwrap(), &challenge));
        assert!(Arc::ptr_eq(&r.pick(Some("acme.example.com"), false).unwrap(), &served), "ordinary clients unchanged");
        r.clear_challenges();
        assert!(r.pick(Some("acme.example.com"), true).is_none());
    }
}
