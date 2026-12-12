//! Getting and renewing the certificate: one ACME account of the service's own, TLS-ALPN-01, renewals when the CA's
//! renewal information (ARI) says, and a retry with backoff whenever the CA refuses or can't be reached.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, anyhow, bail, ensure};
use instant_acme::{
    Account, AccountCredentials, AuthorizationStatus, CertificateIdentifier, ChallengeType, ExternalAccountKey,
    Identifier, Key, NewAccount, NewOrder, OrderStatus, RetryPolicy,
};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::sign::CertifiedKey;
use serde::Serialize;
use tokio::sync::watch;

use crate::resolver::{ACME_TLS_ALPN, Resolver};
use crate::store::{Store, loose, read_private, refuse_unsafe, write_private};

/// Never sleep longer than this without looking again (the CA may move the renewal window, say after an incident).
const MAX_SLEEP: Duration = Duration::from_secs(6 * 3600);
/// The first retry after a failure, doubled each time up to [`MAX_SLEEP`].
const FIRST_RETRY: Duration = Duration::from_secs(60);
/// How far back `/healthz` counts the certificates issued for the same names, and how many it allows there: renewals
/// come about every 60 days, so more than two in 30 days means something orders a new one when none is due (a restart
/// that lost the key or the stored chain, as fleetlayer.link's relay did at every restart for days before 10 Dec
/// 2026). Each counts against the CA's weekly limit for the domain.
const ISSUED_WINDOW: u64 = 30 * 86_400;
const ISSUED_MAX: usize = 2;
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
    /// Serving a certificate valid until `not_after`. `pin` is the SHA-256 of its public key (the leaf's
    /// SubjectPublicKeyInfo), base64url without padding: the key is kept across renewals, so a phone that pinned it at
    /// pairing (`fleetlayer phone`'s link) can refuse any other server answering for the name.
    Ready { not_after: u64, pin: String, last_error: Option<String> },
}

/// The pin of a certificate: the SHA-256 of its SubjectPublicKeyInfo, base64url without padding (43 characters).
pub fn pin(leaf: &CertificateDer<'_>) -> anyhow::Result<String> {
    use base64::Engine;
    use sha2::Digest;
    let (_, cert) =
        x509_parser::parse_x509_certificate(leaf.as_ref()).map_err(|e| anyhow!("tls: bad certificate: {e}"))?;
    let spki = cert.tbs_certificate.subject_pki.raw;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(spki)))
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
    /// When the certificates for these names were issued, within [`ISSUED_WINDOW`]: kept in the store beside the chain,
    /// so a restart doesn't forget them.
    issued: std::sync::Mutex<Vec<u64>>,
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
        let tls = Arc::new(Self {
            resolver: Arc::new(Resolver::new(names.clone())),
            names,
            directory: settings.directory,
            dir: settings.dir,
            acme_root: settings.acme_root,
            eab: settings.eab,
            store,
            status: watch::Sender::new(Status::Waiting { since: now(), last_error: None, next_try: None }),
            issued: std::sync::Mutex::new(vec![]),
        });
        // A link where a key should be, or a key any user could have copied: refuse to start rather than serve it or
        // order a new certificate over it.
        for (_, path) in tls.private_files() {
            refuse_unsafe(&path)?;
        }
        Ok(tls)
    }

    /// What `/healthz` should report as degraded: a key or account file others can read (fsGroup's default policy on
    /// Kubernetes loosens every file at each mount). It's still used, so the certificate keeps the pin paired phones
    /// check; it clears once the file is private again.
    /// Also more than [`ISSUED_MAX`] certificates issued for these names within [`ISSUED_WINDOW`].
    pub fn problems(&self) -> Vec<String> {
        let mut out = self.issued_problem().into_iter().collect::<Vec<_>>();
        out.extend(self.loose_files());
        out
    }

    fn issued_problem(&self) -> Option<String> {
        let since = now().saturating_sub(ISSUED_WINDOW);
        let n = self.issued.lock().expect("issued").iter().filter(|t| **t >= since).count();
        (n > ISSUED_MAX).then(|| {
            format!(
                "tls: {n} new certificates for {} in the last 30 days, where renewals explain at most {ISSUED_MAX}. \
                 Something orders one when none is due, often a restart that lost the key or the stored certificate, \
                 and each counts against the CA's weekly limit",
                self.names.join(", ")
            )
        })
    }

    fn loose_files(&self) -> Vec<String> {
        self.private_files()
            .into_iter()
            .filter_map(|(what, path)| {
                let mode = loose(&path)?;
                let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                Some(format!(
                    "tls: {what} ({file}) can be read by others (mode {mode:o}). It's still used, so the certificate \
                     keeps its pin: set it to 600 (on Kubernetes, set the pod's fsGroupChangePolicy: OnRootMismatch)"
                ))
            })
            .collect()
    }

    /// The files kept only on this machine, each with what it is.
    fn private_files(&self) -> [(&'static str, PathBuf); 3] {
        let (account_key, account_creds) = self.account_paths();
        [
            ("the certificate's key", self.key_path()),
            ("the ACME account's key", account_key),
            ("the ACME account's credentials", account_creds),
        ]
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
        self.note_issued(None).await;
        let found = self.load().await?;
        if let Some(found @ Found { usable: Some(key), .. }) = &found {
            self.resolver.install(key.clone());
            let pin = pin(&found.chain[0])?;
            self.status.send_replace(Status::Ready { not_after: found.not_after, pin, last_error: None });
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
        self.note_issued(Some(now())).await;
        let pin = pin(&key.cert[0])?;
        self.resolver.install(key);
        self.status.send_replace(Status::Ready { not_after, pin, last_error: None });
        tracing::info!(names = ?self.names, not_after, "tls: new certificate installed");
        // Look again at once: the new certificate's renewal window comes from the CA.
        Ok(Duration::ZERO)
    }

    /// The ACME account's key and its credentials, per CA, beside the certificate's key: never in the store, since a
    /// copy of the account could order certificates for our names on the strength of its recent validations.
    fn account_paths(&self) -> (PathBuf, PathBuf) {
        use sha2::Digest;
        let id = hex::encode(sha2::Sha256::digest(self.directory.as_bytes()));
        (self.dir.join(format!("account-{}.key", &id[..16])), self.dir.join(format!("account-{}.json", &id[..16])))
    }

    fn issued_key(&self) -> String {
        format!("issued {} {}", self.directory, self.names.join(","))
    }

    /// Reads when the certificates for these names were issued (within [`ISSUED_WINDOW`]) and, with `new`, adds one. A
    /// store that can't be read or written costs only the count, never the certificate.
    async fn note_issued(&self, new: Option<u64>) {
        let key = self.issued_key();
        let mut list: Vec<u64> = match self.store.get(&key).await {
            Ok(v) => v.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default(),
            Err(e) => {
                tracing::warn!(error = %e, "tls: can't read when certificates were issued");
                self.issued.lock().expect("issued").clone()
            }
        };
        let since = now().saturating_sub(ISSUED_WINDOW);
        list.retain(|t| *t >= since);
        if let Some(t) = new {
            list.push(t);
            let json = serde_json::to_string(&list).unwrap_or_default();
            if let Err(e) = self.store.put(&key, &json).await {
                tracing::warn!(error = %e, "tls: can't keep when the certificate was issued");
            }
        }
        *self.issued.lock().expect("issued") = list;
    }

    fn chain_key(&self) -> String {
        format!("chain {} {}", self.directory, self.names.join(","))
    }

    /// The certificate's key: the one already kept here, so renewals keep the pin phones check (`Status::Ready`), or a
    /// new one when there's none or it can't be read.
    async fn certificate_key(&self) -> anyhow::Result<rcgen::KeyPair> {
        if let Some(bytes) = read_private(&self.key_path()).await?
            && let Ok(pem) = std::str::from_utf8(&bytes)
        {
            match rcgen::KeyPair::from_pem(pem) {
                Ok(key) => return Ok(key),
                Err(e) => tracing::warn!(error = %e, "tls: the key file can't be read; making a new key"),
            }
        }
        Ok(rcgen::KeyPair::generate()?)
    }

    fn key_path(&self) -> PathBuf {
        use sha2::Digest;
        let id = hex::encode(sha2::Sha256::digest(self.chain_key().as_bytes()));
        self.dir.join(format!("key-{}.pem", &id[..16]))
    }

    /// What the store and the key directory hold. A chain or key that can't be read counts as missing, so a damaged
    /// one is replaced rather than stopping renewals for good.
    async fn load(&self) -> anyhow::Result<Option<Found>> {
        let Some(pem) = self.store.get(&self.chain_key()).await? else { return Ok(None) };
        let parsed = CertificateDer::pem_slice_iter(pem.as_bytes())
            .collect::<Result<Vec<CertificateDer<'static>>, _>>()
            .map_err(|e| anyhow!("{e}"))
            .and_then(|chain| {
                let leaf = chain.first().ok_or_else(|| anyhow!("empty"))?;
                let info = leaf_info(leaf)?;
                Ok((chain, info))
            });
        let (chain, (not_before, not_after, sans)) = match parsed {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(error = %e, "tls: the stored certificate chain can't be read; ordering a new one");
                return Ok(None);
            }
        };
        let mut ours = self.names.clone();
        ours.sort();
        let same_names = sans == ours;
        let key = match read_private(&self.key_path()).await? {
            Some(bytes) => PrivateKeyDer::from_pem_slice(&bytes)
                .inspect_err(
                    |e| tracing::warn!(error = %e, "tls: the key file can't be read; ordering a new certificate"),
                )
                .ok(),
            None => None,
        };
        let usable = match key {
            Some(key) if same_names && not_after > now() => certified(chain.clone(), key)
                .ok()
                // A key from another certificate (a crash between writing the two): order a new one.
                .filter(|c| c.keys_match().is_ok()),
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
        let (key_file, creds_file) = self.account_paths();
        if let Some(json) = read_private(&creds_file).await?
            && let Ok(creds) = serde_json::from_slice::<AccountCredentials>(&json)
        {
            return Ok(builder.from_credentials(creds).await?);
        }
        let (account, creds) = match &self.eab {
            // A CA that binds accounts to one of its own (Google Trust Services, ZeroSSL): no limit on new accounts
            // per address to save, and instant-acme binds only on a plain create.
            Some((id, key)) => {
                let eab = ExternalAccountKey::new(id.clone(), key);
                builder
                    .create(
                        &NewAccount { contact: &[], terms_of_service_agreed: true, only_return_existing: false },
                        self.directory.clone(),
                        Some(&eab),
                    )
                    .await
            }
            // The key first, kept before the CA hears of it: a retry after a failure (or a crash) presents the same
            // key, which finds the account made the first time instead of using up another of the 10 new accounts an
            // address may make in 3 hours.
            None => {
                let der = match read_private(&key_file).await? {
                    Some(bytes) => PrivatePkcs8KeyDer::from(bytes),
                    None => {
                        let (_, der) = Key::generate_pkcs8()?;
                        write_private(&key_file, der.secret_pkcs8_der()).await?;
                        der
                    }
                };
                let key = Key::from_pkcs8_der(der.clone_key())?;
                builder.create_from_key((key, PrivateKeyDer::Pkcs8(der)), self.directory.clone()).await
            }
        }
        .context("tls: creating the ACME account")?;
        write_private(&creds_file, serde_json::to_string(&creds)?.as_bytes()).await?;
        tracing::info!(directory = %self.directory, "tls: ACME account ready");
        Ok(account)
    }

    /// When to renew: a random moment in the CA's suggested window (ARI), or two thirds of the way through the
    /// certificate's life when the CA doesn't say.
    async fn renew_at(&self, account: &Account, found: &Found) -> u64 {
        let fallback = found.not_before + (found.not_after.saturating_sub(found.not_before)) * 2 / 3;
        let Ok(id) = CertificateIdentifier::try_from(&found.chain[0]) else { return fallback };
        match account.renewal_info(&id).await {
            Ok((info, _)) => {
                // Never past the certificate's own end, whatever the CA says.
                let end = (info.suggested_window.end.unix_timestamp().max(0) as u64).min(found.not_after);
                let start = (info.suggested_window.start.unix_timestamp().max(0) as u64).min(end);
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

        let key = self.certificate_key().await?;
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
    fn the_pin_is_the_spki_hash_and_stays_with_the_key() {
        use base64::Engine;
        use sha2::Digest;
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = |key: &rcgen::KeyPair| {
            rcgen::CertificateParams::new(vec!["k7m2qx4fpa.example.com".to_owned()]).unwrap().self_signed(key).unwrap()
        };
        let (a, b) = (cert(&key), cert(&key));
        assert_ne!(a.der(), b.der(), "two certificates");
        // The hash of the leaf's SubjectPublicKeyInfo, as OkHttp's and the app's pinning compute it.
        let (_, leaf) = x509_parser::parse_x509_certificate(a.der()).unwrap();
        let expected = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(sha2::Sha256::digest(leaf.tbs_certificate.subject_pki.raw));
        assert_eq!(pin(a.der()).unwrap(), expected);
        assert_eq!(pin(b.der()).unwrap(), expected, "the same key, the same pin");
        assert_eq!(expected.len(), 43);
        let other = rcgen::KeyPair::generate().unwrap();
        assert_ne!(pin(cert(&other).der()).unwrap(), expected);
    }

    /// More certificates for the relay's own name than renewals explain is a problem in `/healthz`, counted across
    /// restarts (sc-12385): fleetlayer.link ordered one at every restart for days and nothing said so.
    #[tokio::test]
    async fn more_new_certificates_than_renewals_explain_is_reported_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(crate::store::DirStore::new(dir.path().join("store")));
        let start = || {
            Tls::new(
                Settings {
                    names: vec!["k7m2qx4fpa.example.com".to_owned()],
                    directory: "https://acme.invalid/directory".to_owned(),
                    dir: dir.path().join("tls"),
                    acme_root: None,
                    eab: None,
                },
                store.clone(),
            )
            .unwrap()
        };
        let tls = start();
        // One issued two months ago (out of the window), then two lately: a renewal and one more is still fine.
        let old = now() - 60 * 86_400;
        store.put(&tls.issued_key(), &serde_json::to_string(&[old]).unwrap()).await.unwrap();
        tls.note_issued(Some(now() - 86_400)).await;
        tls.note_issued(Some(now())).await;
        assert!(tls.problems().is_empty(), "{:?}", tls.problems());
        // A restart that orders another: three in 30 days, remembered by the next start too.
        let tls = start();
        tls.note_issued(Some(now())).await;
        let again = start();
        again.note_issued(None).await;
        let problems = again.problems();
        assert!(problems.len() == 1 && problems[0].contains("3 new certificates"), "{problems:?}");
        let kept: Vec<u64> = serde_json::from_str(&store.get(&tls.issued_key()).await.unwrap().unwrap()).unwrap();
        assert!(!kept.contains(&old), "older ones are dropped");
    }

    #[tokio::test]
    async fn a_renewal_keeps_the_key_kept_here() {
        let dir = tempfile::tempdir().unwrap();
        let tls = Tls::new(
            Settings {
                names: vec!["k7m2qx4fpa.example.com".to_owned()],
                directory: "https://acme.invalid/directory".to_owned(),
                dir: dir.path().to_owned(),
                acme_root: None,
                eab: None,
            },
            Arc::new(crate::store::DirStore::new(dir.path().join("store"))),
        )
        .unwrap();
        let first = tls.certificate_key().await.unwrap();
        write_private(&tls.key_path(), first.serialize_pem().as_bytes()).await.unwrap();
        assert_eq!(tls.certificate_key().await.unwrap().serialize_pem(), first.serialize_pem());
        // A damaged key file: a new key rather than no certificate.
        write_private(&tls.key_path(), b"not a key").await.unwrap();
        assert_ne!(tls.certificate_key().await.unwrap().serialize_pem(), first.serialize_pem());
    }

    /// fsGroup's default policy loosens every file to its group at each mount (fleetlayer.link, 10 Dec 2026): the
    /// stored certificate is still served with its key, so the pin stays, and `/healthz` reports it until it's private
    /// again. A key any user could read, or a link where a key belongs, stops the start instead.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_key_loosened_to_its_group_is_served_and_reported_and_others_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let settings = || Settings {
            names: vec!["k7m2qx4fpa.example.com".to_owned()],
            directory: "https://acme.invalid/directory".to_owned(),
            dir: dir.path().join("tls"),
            acme_root: None,
            eab: None,
        };
        let store = Arc::new(crate::store::DirStore::new(dir.path().join("store")));
        let tls = Tls::new(settings(), store.clone()).unwrap();
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = rcgen::CertificateParams::new(vec!["k7m2qx4fpa.example.com".to_owned()])
            .unwrap()
            .self_signed(&key)
            .unwrap();
        store.put(&tls.chain_key(), &cert.pem()).await.unwrap();
        write_private(&tls.key_path(), key.serialize_pem().as_bytes()).await.unwrap();
        assert!(tls.problems().is_empty());

        std::fs::set_permissions(tls.key_path(), std::fs::Permissions::from_mode(0o640)).unwrap();
        let found = tls.load().await.unwrap().expect("the stored certificate");
        let served = found.usable.expect("still served with the loosened key");
        assert_eq!(pin(&served.cert[0]).unwrap(), pin(cert.der()).unwrap(), "the same pin");
        assert_eq!(tls.certificate_key().await.unwrap().serialize_pem(), key.serialize_pem(), "renewals keep it");
        let problems = tls.problems();
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("the certificate's key") && problems[0].contains("mode 640"), "{problems:?}");
        assert!(problems[0].contains("OnRootMismatch"), "names the fix: {problems:?}");
        std::fs::set_permissions(tls.key_path(), std::fs::Permissions::from_mode(0o644)).unwrap();
        let refused = Tls::new(settings(), store.clone()).err().expect("readable by any user refuses the start");
        assert!(refused.to_string().contains("any user"), "{refused}");
        std::fs::set_permissions(tls.key_path(), std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(tls.problems().is_empty(), "clears once private again");

        let (account_key, _) = tls.account_paths();
        std::os::unix::fs::symlink(tls.key_path(), &account_key).unwrap();
        let refused = Tls::new(settings(), store).err().expect("a link refuses the start").to_string();
        assert!(refused.contains("is a link or not a plain file"), "{refused}");
    }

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
