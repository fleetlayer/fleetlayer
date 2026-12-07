//! Getting and renewing the certificate: one ACME account of the service's own, TLS-ALPN-01, renewals when the CA's
//! renewal information (ARI) says, and a retry with backoff whenever the CA refuses or can't be reached.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, anyhow, bail, ensure};
use instant_acme::{
    Account, AccountCredentials, AuthorizationStatus, CertificateIdentifier, ChallengeType, ExternalAccountKey,
    Identifier, NewAccount, NewOrder, OrderStatus, RetryPolicy,
};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::sign::CertifiedKey;
use serde::Serialize;
use tokio::sync::watch;

use crate::resolver::{ACME_TLS_ALPN, Resolver};
use crate::store::{Store, write_private};

/// Never sleep longer than this without looking again (the CA may move the renewal window, say after an incident).
const MAX_SLEEP: Duration = Duration::from_secs(6 * 3600);
/// The first retry after a failure, doubled each time up to [`MAX_SLEEP`].
const FIRST_RETRY: Duration = Duration::from_secs(60);
/// How long the CA has to check the names and to issue.
const ORDER_TIMEOUT: Duration = Duration::from_secs(180);

pub struct Settings {
    /// The names the certificate covers and the only ones handshakes are answered for. The first is its subject.
    pub names: Vec<String>,
    /// The ACME directory (Let's Encrypt's by default).
    pub directory: String,
    /// Where the private key is kept: on this machine only, never replicated or backed up with the [`Store`].
    pub dir: PathBuf,
    /// A CA root to trust for the ACME server itself, for a test CA (Pebble); the system's roots otherwise.
    pub acme_root: Option<PathBuf>,
    /// External account binding (key ID and its base64url HMAC key), for CAs that need one (Google Trust Services,
    /// ZeroSSL).
    pub eab: Option<(String, Vec<u8>)>,
}

/// Where the certificate stands, for health pages and logs. Times in Unix seconds.
#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Status {
    /// No certificate yet (or the one found doesn't fit): handshakes fail until one arrives.
    Waiting { since: u64, last_error: Option<String>, next_try: Option<u64> },
    /// Serving a certificate valid until `not_after`.
    Ready { not_after: u64, last_error: Option<String> },
}

pub struct Tls {
    names: Vec<String>,
    directory: String,
    dir: PathBuf,
    acme_root: Option<PathBuf>,
    eab: Option<(String, Vec<u8>)>,
    resolver: Arc<Resolver>,
    store: Arc<dyn Store>,
    status: watch::Sender<Status>,
}

/// The certificate the store holds and whether this machine has its key.
struct Found {
    chain: Vec<CertificateDer<'static>>,
    not_before: u64,
    not_after: u64,
    /// Ready to serve: the key on this machine matches the chain, and the chain covers exactly our names.
    usable: Option<Arc<CertifiedKey>>,
    /// The chain covers exactly our names, so a new order may name it as the one it replaces.
    same_names: bool,
}

impl Tls {
    pub fn new(settings: Settings, store: Arc<dyn Store>) -> anyhow::Result<Arc<Self>> {
        let names = crate::names::normalise_all(&settings.names)?;
        ensure!(settings.directory.starts_with("https://"), "tls: the ACME directory must be an https:// URL");
        Ok(Arc::new(Self {
            resolver: Arc::new(Resolver::new(names.clone())),
            names,
            directory: settings.directory,
            dir: settings.dir,
            acme_root: settings.acme_root,
            eab: settings.eab,
            store,
            status: watch::Sender::new(Status::Waiting { since: now(), last_error: None, next_try: None }),
        }))
    }

    /// The names served, normalised.
    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn status(&self) -> Status {
        self.status.borrow().clone()
    }

    /// The rustls settings for the service's listeners: TLS 1.2 and 1.3, HTTP/1.1, and TLS-ALPN-01 answered by the
    /// same certificate resolver.
    pub fn server_config(&self) -> Arc<rustls::ServerConfig> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("aws-lc-rs supports the default protocol versions")
            .with_no_client_auth()
            .with_cert_resolver(self.resolver.clone());
        // acme-tls/1 first: rustls picks the first of ours the client offers, and only the CA offers it. HTTP/1.1
        // only, since the node links and event streams are WebSockets and long-lived HTTP/1.1 responses.
        config.alpn_protocols = vec![ACME_TLS_ALPN.to_vec(), b"http/1.1".to_vec()];
        Arc::new(config)
    }

    /// Keeps the certificate current, forever: start it in a task of its own when the service starts.
    pub async fn run(self: Arc<Self>) {
        let mut failures: u32 = 0;
        loop {
            let wait = match self.step().await {
                Ok(wait) => {
                    failures = 0;
                    wait
                }
                Err(e) => {
                    failures = failures.saturating_add(1);
                    let wait = retry_after(failures);
                    let error = format!("{e:#}");
                    tracing::warn!(names = ?self.names, error, retry_in_secs = wait.as_secs(), "tls: no certificate yet");
                    self.status.send_modify(|s| match s {
                        Status::Waiting { last_error, next_try, .. } => {
                            *last_error = Some(error);
                            *next_try = Some(now() + wait.as_secs());
                        }
                        Status::Ready { last_error, .. } => *last_error = Some(error),
                    });
                    wait
                }
            };
            tokio::time::sleep(wait).await;
        }
    }

    /// Installs what the store and the key directory hold, renews it when it's due, and says how long to wait before
    /// looking again.
    async fn step(&self) -> anyhow::Result<Duration> {
        let found = self.load().await?;
        if let Some(found @ Found { usable: Some(key), .. }) = &found {
            self.resolver.install(key.clone());
            self.status.send_replace(Status::Ready { not_after: found.not_after, last_error: None });
        }
        let account = self.account().await?;
        let renew_at = match &found {
            Some(f) if f.usable.is_some() => self.renew_at(&account, f).await,
            _ => now(),
        };
        if renew_at > now() {
            return Ok(Duration::from_secs(renew_at - now()).min(MAX_SLEEP));
        }
        let replaces = found.as_ref().filter(|f| f.same_names).map(|f| f.chain[0].clone());
        let (key, not_after) = self.issue(&account, replaces).await?;
        self.resolver.install(key);
        self.status.send_replace(Status::Ready { not_after, last_error: None });
        tracing::info!(names = ?self.names, not_after, "tls: new certificate installed");
        // Look again at once: the new certificate's renewal window comes from the CA.
        Ok(Duration::ZERO)
    }

    fn account_key(&self) -> String {
        format!("account {}", self.directory)
    }

    fn chain_key(&self) -> String {
        format!("chain {} {}", self.directory, self.names.join(","))
    }

    fn key_path(&self) -> PathBuf {
        use sha2::Digest;
        let id = hex::encode(sha2::Sha256::digest(self.chain_key().as_bytes()));
        self.dir.join(format!("key-{}.pem", &id[..16]))
    }

    async fn load(&self) -> anyhow::Result<Option<Found>> {
        let Some(pem) = self.store.get(&self.chain_key()).await? else { return Ok(None) };
        let chain: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(pem.as_bytes())
            .collect::<Result<_, _>>()
            .context("tls: the stored certificate chain isn't PEM")?;
        let Some(leaf) = chain.first() else { return Ok(None) };
        let (not_before, not_after, sans) = leaf_info(leaf)?;
        let mut ours = self.names.clone();
        ours.sort();
        let same_names = sans == ours;
        let key = match tokio::fs::read(self.key_path()).await {
            Ok(bytes) => Some(PrivateKeyDer::from_pem_slice(&bytes).context("tls: the key file isn't a PEM key")?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e).context("tls: reading the key file"),
        };
        let usable = match key {
            Some(key) if same_names && not_after > now() => {
                let certified = certified(chain.clone(), key)?;
                // A key from another certificate (a crash between writing the two): order a new one.
                certified.keys_match().is_ok().then_some(certified)
            }
            _ => None,
        };
        if usable.is_none() {
            tracing::info!(names = ?self.names, same_names, "tls: the stored certificate can't be served here; ordering one");
        }
        Ok(Some(Found { chain, not_before, not_after, usable, same_names }))
    }

    async fn account(&self) -> anyhow::Result<Account> {
        let builder = match &self.acme_root {
            Some(root) => Account::builder_with_root(root)?,
            None => Account::builder()?,
        };
        if let Some(json) = self.store.get(&self.account_key()).await? {
            let creds: AccountCredentials = serde_json::from_str(&json).context("tls: the stored ACME account")?;
            return Ok(builder.from_credentials(creds).await?);
        }
        let eab = self.eab.as_ref().map(|(id, key)| ExternalAccountKey::new(id.clone(), key));
        let (account, creds) = builder
            .create(
                &NewAccount { contact: &[], terms_of_service_agreed: true, only_return_existing: false },
                self.directory.clone(),
                eab.as_ref(),
            )
            .await
            .context("tls: creating the ACME account")?;
        self.store.put(&self.account_key(), &serde_json::to_string(&creds)?).await?;
        tracing::info!(directory = %self.directory, "tls: ACME account created");
        Ok(account)
    }

    /// When to renew: a random moment in the CA's suggested window (ARI), or two thirds of the way through the
    /// certificate's life when the CA doesn't say.
    async fn renew_at(&self, account: &Account, found: &Found) -> u64 {
        let fallback = found.not_before + (found.not_after.saturating_sub(found.not_before)) * 2 / 3;
        let Ok(id) = CertificateIdentifier::try_from(&found.chain[0]) else { return fallback };
        match account.renewal_info(&id).await {
            Ok((info, _)) => {
                let start = info.suggested_window.start.unix_timestamp().max(0) as u64;
                let end = (info.suggested_window.end.unix_timestamp().max(0) as u64).max(start);
                pick_in_window(start, end, now())
            }
            Err(e) => {
                tracing::debug!(error = %e, "tls: no renewal information; renewing at two thirds of the lifetime");
                fallback
            }
        }
    }

    /// Orders a certificate for our names, answering TLS-ALPN-01 for each, with a new key that's written only to this
    /// machine. Names the certificate it replaces when there is one, so the CA counts it as a renewal.
    async fn issue(
        &self,
        account: &Account,
        replaces: Option<CertificateDer<'static>>,
    ) -> anyhow::Result<(Arc<CertifiedKey>, u64)> {
        let ids: Vec<Identifier> = self.names.iter().map(|n| Identifier::Dns(n.clone())).collect();
        let replaced = replaces.as_ref().and_then(|der| CertificateIdentifier::try_from(der).ok());
        let mut order = match &replaced {
            Some(id) => match account.new_order(&NewOrder::new(&ids).replaces(id.clone())).await {
                Ok(order) => order,
                Err(e) => {
                    // Already replaced, or from another account: order it as a new certificate.
                    tracing::info!(error = %e, "tls: the CA won't take this as a renewal; ordering a new certificate");
                    account.new_order(&NewOrder::new(&ids)).await?
                }
            },
            None => account.new_order(&NewOrder::new(&ids)).await?,
        };
        let challenges = ClearChallenges(&self.resolver);
        let mut authorizations = order.authorizations();
        while let Some(authz) = authorizations.next().await {
            let mut authz = authz?;
            match &authz.status {
                AuthorizationStatus::Pending => {}
                AuthorizationStatus::Valid => continue,
                other => bail!("tls: the CA's authorization is {other:?}"),
            }
            let mut challenge = authz
                .challenge(ChallengeType::TlsAlpn01)
                .ok_or_else(|| anyhow!("tls: the CA offers no tls-alpn-01 challenge"))?;
            let name = match challenge.identifier() {
                id if id.wildcard => bail!("tls: the CA asked about a wildcard"),
                id => match id.identifier {
                    Identifier::Dns(name) => name.clone(),
                    other => bail!("tls: the CA asked about {other:?}, not a DNS name"),
                },
            };
            let digest = challenge.key_authorization().digest();
            self.resolver.set_challenge(&name, challenge_cert(&name, digest.as_ref())?)?;
            challenge.set_ready().await?;
        }
        let retries = RetryPolicy::new().timeout(ORDER_TIMEOUT);
        let status = order.poll_ready(&retries).await?;
        ensure!(status == OrderStatus::Ready, "tls: the CA's order is {status:?}, not ready");
        drop(challenges);

        let key = rcgen::KeyPair::generate()?;
        let mut params = rcgen::CertificateParams::new(self.names.clone())?;
        params.distinguished_name = rcgen::DistinguishedName::new();
        let csr = params.serialize_request(&key)?;
        order.finalize_csr(csr.der()).await?;
        let pem = order.poll_certificate(&retries).await?;

        let chain: Vec<CertificateDer<'static>> =
            CertificateDer::pem_slice_iter(pem.as_bytes()).collect::<Result<_, _>>()?;
        let leaf = chain.first().ok_or_else(|| anyhow!("tls: the CA sent an empty chain"))?;
        let (_, not_after, _) = leaf_info(leaf)?;
        let certified = certified(chain.clone(), PrivateKeyDer::Pkcs8(key.serialize_der().into()))?;
        certified.keys_match().map_err(|e| anyhow!("tls: the CA's certificate doesn't match our key: {e}"))?;
        // The key first: a crash before the chain is stored leaves the old chain with a key it doesn't match, which
        // the next start notices and orders again.
        write_private(&self.key_path(), key.serialize_pem().as_bytes()).await?;
        self.store.put(&self.chain_key(), &pem).await?;
        Ok((certified, not_after))
    }
}

/// Takes the challenge certificates down when an order is done with them, however it ended.
struct ClearChallenges<'a>(&'a Resolver);

impl Drop for ClearChallenges<'_> {
    fn drop(&mut self) {
        self.0.clear_challenges();
    }
}

/// The self-signed certificate TLS-ALPN-01 asks for (RFC 8737 section 3): the name, and the critical acmeIdentifier
/// extension holding the SHA-256 of the key authorization. Its key is thrown away with it.
pub(crate) fn challenge_cert(name: &str, digest: &[u8]) -> anyhow::Result<Arc<CertifiedKey>> {
    let key = rcgen::KeyPair::generate()?;
    let mut params = rcgen::CertificateParams::new(vec![name.to_owned()])?;
    params.distinguished_name = rcgen::DistinguishedName::new();
    params.custom_extensions = vec![rcgen::CustomExtension::new_acme_identifier(digest)];
    let cert = params.self_signed(&key)?;
    certified(vec![cert.der().clone()], PrivateKeyDer::Pkcs8(key.serialize_der().into()))
}

fn certified(chain: Vec<CertificateDer<'static>>, key: PrivateKeyDer<'static>) -> anyhow::Result<Arc<CertifiedKey>> {
    let provider = rustls::crypto::aws_lc_rs::default_provider();
    let signing = provider.key_provider.load_private_key(key).map_err(|e| anyhow!("tls: unusable key: {e}"))?;
    Ok(Arc::new(CertifiedKey::new(chain, signing)))
}

/// The leaf's validity (Unix seconds) and its DNS names, normalised and sorted.
fn leaf_info(leaf: &CertificateDer<'_>) -> anyhow::Result<(u64, u64, Vec<String>)> {
    let (_, cert) =
        x509_parser::parse_x509_certificate(leaf.as_ref()).map_err(|e| anyhow!("tls: bad certificate: {e}"))?;
    let validity = cert.validity();
    let not_before = validity.not_before.timestamp().max(0) as u64;
    let not_after = validity.not_after.timestamp().max(0) as u64;
    let mut sans: Vec<String> = cert
        .subject_alternative_name()
        .ok()
        .flatten()
        .map(|ext| {
            ext.value
                .general_names
                .iter()
                .filter_map(|n| match n {
                    x509_parser::extensions::GeneralName::DNSName(d) => crate::names::normalise(d).ok(),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    sans.sort();
    sans.dedup();
    Ok((not_before, not_after, sans))
}

/// A random moment in the window that hasn't passed (RFC 9773 section 4.2): now, if the window is already over.
fn pick_in_window(start: u64, end: u64, now: u64) -> u64 {
    let from = start.max(now);
    if from >= end { now } else { rand::random_range(from..=end) }
}

/// 1, 2, 4… minutes after each failure in a row, up to [`MAX_SLEEP`], with up to a tenth more at random so cells
/// that failed together don't retry together.
fn retry_after(failures: u32) -> Duration {
    let base = FIRST_RETRY.saturating_mul(1u32 << failures.saturating_sub(1).min(16)).min(MAX_SLEEP);
    base + Duration::from_secs(rand::random_range(0..=base.as_secs() / 10))
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_and_backoff() {
        assert_eq!(pick_in_window(100, 200, 300), 300, "window over: now");
        for _ in 0..100 {
            let t = pick_in_window(100, 200, 150);
            assert!((150..=200).contains(&t));
        }
        assert!(retry_after(1) >= FIRST_RETRY && retry_after(1) <= FIRST_RETRY + FIRST_RETRY / 10);
        assert!(retry_after(3) >= FIRST_RETRY * 4);
        assert!(retry_after(40) <= MAX_SLEEP + MAX_SLEEP / 10);
    }

    #[test]
    fn challenge_cert_carries_the_digest_as_a_critical_extension() {
        let digest = [7u8; 32];
        let key = challenge_cert("acme.example.com", &digest).unwrap();
        let (_, cert) = x509_parser::parse_x509_certificate(key.cert[0].as_ref()).unwrap();
        // id-pe-acmeIdentifier, 1.3.6.1.5.5.7.1.31
        let ext = cert
            .extensions()
            .iter()
            .find(|e| e.oid.to_id_string() == "1.3.6.1.5.5.7.1.31")
            .expect("acmeIdentifier extension");
        assert!(ext.critical);
        // An OCTET STRING of the 32-byte digest.
        assert_eq!(&ext.value[..2], &[0x04, 32]);
        assert_eq!(&ext.value[2..], &digest);
        let (_, _, sans) = leaf_info(&key.cert[0]).unwrap();
        assert_eq!(sans, ["acme.example.com"]);
    }
}
