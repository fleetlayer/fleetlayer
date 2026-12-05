//! Fleetlayer: documents kept in an S3-compatible bucket (AWS S3, MinIO, Backblaze B2 and the like), with Object Lock,
//! so someone holding the server's storage credentials (or the server itself, gone wrong) can't erase a file or its
//! history before the retention passes.
//!
//! Each version is one object, `<prefix>documents/<id>/<hmac in hex>`. With `object_lock` set, each is written locked
//! for the retention and the index records the bucket's version id for it (`locks`). Each hour
//! ([crate::history::ServerState::keep_locks]) a file's current version is locked again once less than half the
//! retention is left, and each version replaced or deleted is locked until the retention after that, always naming the
//! bucket's version id, so a copy someone writes over the key later gets nothing. Removing an object adds a delete
//! marker; the locked version stays in the bucket until its lock passes and the bucket's lifecycle rule expires it.
//! Requests are signed with SigV4 (`aws-sigv4`). [S3Documents::check] proves, at startup, that the bucket really holds
//! a locked version against these credentials.

use base64::Engine as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aws_credential_types::Credentials;
use aws_sigv4::http_request::{
    PayloadChecksumKind, PercentEncodingMode, SignableBody, SignableRequest, SigningSettings,
    UriPathNormalizationMode, sign,
};
use aws_sigv4::sign::v4;
use fleetlayer_sync::io::docs::DocumentStore;
use fleetlayer_sync::model::crypto::EncryptedDocument;
use fleetlayer_sync::model::errors::{LbErr, LbErrKind, LbResult};
use fleetlayer_sync::model::file_metadata::DocumentHmac;
use md5::{Digest, Md5};
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use uuid::Uuid;

use crate::document_service::{DocumentService, StoredLock};

/// The bucket's settings (`[s3]` in the server's settings file).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct S3Settings {
    /// The service's address, e.g. "https://s3.eu-central-1.amazonaws.com" or "http://127.0.0.1:9000".
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    /// Put before every key, e.g. "sync/". Letters, digits and `/ _ . -`.
    #[serde(default)]
    pub prefix: String,
    /// The bucket in the path (`endpoint/bucket/key`), which every S3-compatible service takes; off for
    /// `bucket.endpoint/key`.
    #[serde(default = "path_style")]
    pub path_style: bool,
    pub access_key_id: String,
    /// A file holding the secret access key, and nothing else.
    pub secret_access_key_file: PathBuf,
    /// Lock each version for the retention: "governance" or "compliance". The bucket needs Object Lock (and so
    /// versioning) turned on.
    #[serde(default)]
    pub object_lock: Option<LockMode>,
}

fn path_style() -> bool {
    true
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LockMode {
    /// Accounts with `s3:BypassGovernanceRetention` can still remove a locked version: give the server's credentials
    /// no such right (the startup check refuses credentials that have it).
    Governance,
    /// Nobody can remove a locked version before its lock passes, the bucket's owner included.
    Compliance,
}

impl LockMode {
    fn header(self) -> &'static str {
        match self {
            LockMode::Governance => "GOVERNANCE",
            LockMode::Compliance => "COMPLIANCE",
        }
    }
}

/// How long the startup check's probe stays locked.
const PROBE_LOCK: Duration = Duration::from_secs(24 * 60 * 60);
/// How long a request to the bucket may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Documents in an S3-compatible bucket.
#[derive(Clone)]
pub struct S3Documents {
    http: reqwest::Client,
    settings: Arc<S3Settings>,
    credentials: Credentials,
    retention: Duration,
}

fn unexpected(err: impl std::fmt::Display) -> LbErr {
    LbErrKind::Unexpected(format!("storage: {err}")).into()
}

/// An answer the bucket gave.
struct Answer {
    status: StatusCode,
    headers: reqwest::header::HeaderMap,
    body: Vec<u8>,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }

    fn error(&self, what: &str) -> String {
        let body = String::from_utf8_lossy(&self.body);
        let code = body
            .split("<Code>")
            .nth(1)
            .and_then(|rest| rest.split("</Code>").next())
            .unwrap_or("");
        format!("{what}: {} {code}", self.status)
    }
}

impl S3Documents {
    /// A store for `settings`, signing with `secret_access_key`, locking each version for `retention` when the settings
    /// ask for Object Lock.
    pub fn new(
        settings: S3Settings, secret_access_key: String, retention: Duration,
    ) -> Result<Self, String> {
        let prefix_ok = settings
            .prefix
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/_.-".contains(c))
            && !settings.prefix.starts_with('/')
            && !settings.prefix.split('/').any(|part| part == "." || part == "..");
        if !prefix_ok {
            return Err("s3.prefix may hold only letters, digits and / _ . -, with no . or .. part".into());
        }
        if !(settings.endpoint.starts_with("https://") || settings.endpoint.starts_with("http://"))
        {
            return Err("s3.endpoint must start with https:// (or http:// for a local test)".into());
        }
        if settings.bucket.is_empty() || settings.bucket.contains('/') {
            return Err("s3.bucket must be a bucket's name".into());
        }
        let credentials = Credentials::new(
            settings.access_key_id.clone(),
            secret_access_key.trim().to_string(),
            None,
            None,
            "fleetlayer-sync-server",
        );
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|err| format!("an HTTP client: {err}"))?;
        Ok(Self { http, settings: Arc::new(settings), credentials, retention })
    }

    pub fn lock(&self) -> Option<LockMode> {
        self.settings.object_lock
    }

    fn key(&self, id: Uuid, hmac: DocumentHmac) -> String {
        format!("{}documents/{id}/{}", self.settings.prefix, hex::encode(hmac))
    }

    /// The URL of `key` (made of characters that need no escaping), with `query`.
    fn url(&self, key: &str, query: &str) -> String {
        let endpoint = self.settings.endpoint.trim_end_matches('/');
        let base = if self.settings.path_style {
            format!("{endpoint}/{}", self.settings.bucket)
        } else {
            let (scheme, host) = endpoint.split_once("://").unwrap_or(("https", endpoint));
            format!("{scheme}://{}.{host}", self.settings.bucket)
        };
        if query.is_empty() { format!("{base}/{key}") } else { format!("{base}/{key}?{query}") }
    }

    async fn send(
        &self, method: Method, key: &str, query: &str, headers: Vec<(String, String)>,
        body: Vec<u8>,
    ) -> Result<Answer, String> {
        self.send_with(&self.http, method, key, query, headers, body)
            .await
    }

    async fn send_with(
        &self, http: &reqwest::Client, method: Method, key: &str, query: &str,
        mut headers: Vec<(String, String)>, body: Vec<u8>,
    ) -> Result<Answer, String> {
        let url = self.url(key, query);
        let mut settings = SigningSettings::default();
        settings.payload_checksum_kind = PayloadChecksumKind::XAmzSha256;
        settings.percent_encoding_mode = PercentEncodingMode::Single;
        settings.uri_path_normalization_mode = UriPathNormalizationMode::Disabled;
        let identity = self.credentials.clone().into();
        let params = v4::SigningParams::builder()
            .identity(&identity)
            .region(&self.settings.region)
            .name("s3")
            .time(SystemTime::now())
            .settings(settings)
            .build()
            .map_err(|err| format!("signing: {err}"))?
            .into();
        let signable = SignableRequest::new(
            method.as_str(),
            url.as_str(),
            headers.iter().map(|(k, v)| (k.as_str(), v.as_str())),
            SignableBody::Bytes(&body),
        )
        .map_err(|err| format!("signing: {err}"))?;
        let (instructions, _) = sign(signable, &params)
            .map_err(|err| format!("signing: {err}"))?
            .into_parts();
        headers.extend(
            instructions
                .headers()
                .map(|(k, v)| (k.to_string(), v.to_string())),
        );
        let mut request = http.request(method, &url).body(body);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let answer = request
            .send()
            .await
            .map_err(|err| format!("reaching the bucket: {err}"))?;
        let (status, headers) = (answer.status(), answer.headers().clone());
        let body = answer
            .bytes()
            .await
            .map_err(|err| format!("reading the bucket's answer: {err}"))?
            .to_vec();
        Ok(Answer { status, headers, body })
    }

    /// Writes `body` at `key`, locked until `until` (milliseconds since the epoch) in `mode`, and answers its version.
    async fn put(
        &self, key: &str, body: Vec<u8>, lock: Option<(LockMode, i64)>,
    ) -> Result<Option<String>, String> {
        let mut headers = vec![("content-md5".to_string(), base64::engine::general_purpose::STANDARD.encode(Md5::digest(&body)))];
        if let Some((mode, until)) = lock {
            headers.push(("x-amz-object-lock-mode".into(), mode.header().into()));
            headers.push(("x-amz-object-lock-retain-until-date".into(), iso8601(until)));
        }
        let answer = self.send(Method::PUT, key, "", headers, body).await?;
        if !answer.status.is_success() {
            return Err(answer.error("writing an object"));
        }
        Ok(answer.header("x-amz-version-id").map(str::to_string))
    }

    /// Extends the lock of `key`'s copy `version` to `until` (milliseconds since the epoch). Locks only ever grow.
    pub async fn extend_lock(&self, key: &str, version: &str, until: i64) -> Result<(), String> {
        let Some(mode) = self.settings.object_lock else { return Ok(()) };
        let body = format!(
            "<Retention xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Mode>{}</Mode><RetainUntilDate>{}</RetainUntilDate></Retention>",
            mode.header(),
            iso8601(until)
        )
        .into_bytes();
        let headers = vec![("content-md5".to_string(), base64::engine::general_purpose::STANDARD.encode(Md5::digest(&body)))];
        let query = format!("retention=&versionId={}", escape(version));
        let answer = self.send(Method::PUT, key, &query, headers, body).await?;
        if !answer.status.is_success() {
            return Err(answer.error("extending a lock"));
        }
        Ok(())
    }

    /// Proves the bucket works for these credentials, and with `object_lock` that it holds a locked version: a probe
    /// is written locked for a day, its lock read back, and removing that version (asking to bypass a governance lock)
    /// must be refused. A store that ignores Object Lock, a bucket without versioning, or credentials that can bypass the
    /// lock fail it. Each start leaves one small probe, removed once its lock passes.
    pub async fn check(&self) -> Result<(), String> {
        let key = format!("{}fleetlayer-probe/{}", self.settings.prefix, Uuid::new_v4());
        let now = fleetlayer_sync::model::clock::get_time().0;
        let lock = self
            .settings
            .object_lock
            .map(|mode| (mode, now + PROBE_LOCK.as_millis() as i64));
        let version = self.put(&key, b"fleetlayer probe".to_vec(), lock).await?;
        let read = self.send(Method::GET, &key, "", vec![], vec![]).await?;
        if !read.status.is_success() || read.body != b"fleetlayer probe" {
            return Err(read.error("reading the probe back"));
        }
        let Some(mode) = self.settings.object_lock else {
            let removed = self.send(Method::DELETE, &key, "", vec![], vec![]).await?;
            return if removed.status.is_success() {
                Ok(())
            } else {
                Err(removed.error("removing the probe"))
            };
        };
        let Some(version) = version else {
            return Err("the bucket doesn't keep versions: turn on Object Lock (which turns on versioning)".into());
        };
        let head = self.send(Method::HEAD, &key, "", vec![], vec![]).await?;
        if head.header("x-amz-object-lock-mode") != Some(mode.header())
            || head
                .header("x-amz-object-lock-retain-until-date")
                .is_none()
        {
            return Err(format!(
                "the bucket didn't lock the probe ({} asked): turn on Object Lock for the bucket",
                mode.header()
            ));
        }
        let version = format!("versionId={}", escape(&version));
        let bypass = vec![("x-amz-bypass-governance-retention".to_string(), "true".to_string())];
        let removed = self
            .send(Method::DELETE, &key, &version, bypass, vec![])
            .await?;
        if removed.status.is_success() {
            return Err(
                "removed a locked version: these credentials can bypass the lock (s3:BypassGovernanceRetention), \
                 or the store ignores Object Lock"
                    .into(),
            );
        }
        // services refuse differently (AWS 403 AccessDenied, MinIO 400 InvalidRequest); the version still being there
        // is the proof
        if !removed.status.is_client_error() {
            return Err(removed.error("removing the locked probe should be refused, but"));
        }
        let still = self.send(Method::HEAD, &key, &version, vec![], vec![]).await?;
        if !still.status.is_success() {
            return Err(still.error("the locked probe isn't there after a refused removal"));
        }
        // a delete marker, so the lifecycle rule removes the probe once its lock passes
        let marked = self.send(Method::DELETE, &key, "", vec![], vec![]).await?;
        if !marked.status.is_success() {
            return Err(marked.error("removing the probe"));
        }
        Ok(())
    }
}

/// `ms` (milliseconds since the epoch) as an ISO 8601 time in UTC, rounded up to the second, so a lock never ends early.
fn iso8601(ms: i64) -> String {
    chrono::DateTime::from_timestamp(ms.div_euclid(1000) + i64::from(ms.rem_euclid(1000) > 0), 0)
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// `value` escaped for a URL's query, as SigV4 expects: everything but letters, digits and `- _ . ~`.
fn escape(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

impl DocumentStore for S3Documents {
    async fn insert(
        &self, id: Uuid, hmac: DocumentHmac, content: &EncryptedDocument,
    ) -> LbResult<()> {
        self.insert_locked(id, hmac, content).await.map(|_| ())
    }

    async fn maybe_get(&self, id: Uuid, hmac: DocumentHmac) -> LbResult<Option<EncryptedDocument>> {
        let answer = self
            .send(Method::GET, &self.key(id, hmac), "", vec![], vec![])
            .await
            .map_err(unexpected)?;
        match answer.status {
            StatusCode::NOT_FOUND => Ok(None),
            status if status.is_success() => {
                Ok(Some(bincode::deserialize(&answer.body).map_err(unexpected)?))
            }
            _ => Err(unexpected(answer.error("reading an object"))),
        }
    }

    async fn delete(&self, id: Uuid, hmac: DocumentHmac) -> LbResult<()> {
        let answer = self
            .send(Method::DELETE, &self.key(id, hmac), "", vec![], vec![])
            .await
            .map_err(unexpected)?;
        if answer.status.is_success() || answer.status == StatusCode::NOT_FOUND {
            Ok(())
        } else {
            Err(unexpected(answer.error("removing an object")))
        }
    }

    /// Asks the bucket, blocking this thread (on a thread and runtime of its own, whatever runtime called it): only
    /// the server's consistency checks use it.
    fn exists(&self, id: Uuid, hmac: DocumentHmac) -> bool {
        let key = self.key(id, hmac);
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .ok()?;
                    let http = reqwest::Client::new();
                    runtime
                        .block_on(self.send_with(&http, Method::HEAD, &key, "", vec![], vec![]))
                        .ok()
                })
                .join()
                .ok()
                .flatten()
                .is_some_and(|answer| answer.status.is_success())
        })
    }
}

impl DocumentService for S3Documents {
    fn get_path(&self, id: Uuid, hmac: DocumentHmac) -> PathBuf {
        PathBuf::from(self.key(id, hmac))
    }

    async fn insert_locked(
        &self, id: Uuid, hmac: DocumentHmac, content: &EncryptedDocument,
    ) -> LbResult<Option<StoredLock>> {
        let body = bincode::serialize(content).map_err(unexpected)?;
        let until = fleetlayer_sync::model::clock::get_time().0 + self.retention.as_millis() as i64;
        let lock = self.settings.object_lock.map(|mode| (mode, until));
        let version = self
            .put(&self.key(id, hmac), body, lock)
            .await
            .map_err(unexpected)?;
        match (lock, version) {
            (None, _) => Ok(None),
            (Some(_), Some(version)) => Ok(Some(StoredLock { version, until })),
            (Some(_), None) => Err(unexpected("the bucket stored a copy without a version: is versioning off?")),
        }
    }

    async fn keep_until(
        &self, id: Uuid, hmac: DocumentHmac, lock: &StoredLock, until: i64,
    ) -> LbResult<()> {
        self.extend_lock(&self.key(id, hmac), &lock.version, until)
            .await
            .map_err(unexpected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The signing settings give AWS's own worked example ("Example: GET Object", Signature Version 4 for S3).
    #[test]
    fn requests_are_signed_as_aws_documents() {
        let credentials = Credentials::new(
            "AKIAIOSFODNN7EXAMPLE",
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            None,
            None,
            "test",
        );
        let identity = credentials.into();
        let mut settings = SigningSettings::default();
        settings.payload_checksum_kind = PayloadChecksumKind::XAmzSha256;
        settings.percent_encoding_mode = PercentEncodingMode::Single;
        settings.uri_path_normalization_mode = UriPathNormalizationMode::Disabled;
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_369_353_600); // 2013-05-24T00:00:00Z
        let params = v4::SigningParams::builder()
            .identity(&identity)
            .region("us-east-1")
            .name("s3")
            .time(time)
            .settings(settings)
            .build()
            .unwrap()
            .into();
        let headers = [("host", "examplebucket.s3.amazonaws.com"), ("range", "bytes=0-9")];
        let request = SignableRequest::new(
            "GET",
            "https://examplebucket.s3.amazonaws.com/test.txt",
            headers.into_iter(),
            SignableBody::Bytes(&[]),
        )
        .unwrap();
        let (_, signature) = sign(request, &params).unwrap().into_parts();
        assert_eq!(signature, "f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41");
    }

    #[test]
    fn keys_and_urls() {
        let settings = |path_style| S3Settings {
            endpoint: "https://s3.example.com/".into(),
            region: "auto".into(),
            bucket: "notes".into(),
            prefix: "sync/".into(),
            path_style,
            access_key_id: "id".into(),
            secret_access_key_file: "/dev/null".into(),
            object_lock: None,
        };
        let store = S3Documents::new(settings(true), "secret".into(), Duration::ZERO).unwrap();
        let id = Uuid::nil();
        let key = store.key(id, [0xab; 32]);
        assert_eq!(key, format!("sync/documents/{id}/{}", "ab".repeat(32)));
        assert_eq!(store.url(&key, ""), format!("https://s3.example.com/notes/{key}"));
        let store = S3Documents::new(settings(false), "secret".into(), Duration::ZERO).unwrap();
        assert_eq!(store.url("k", "retention="), "https://notes.s3.example.com/k?retention=");
        let mut bad = settings(true);
        bad.prefix = "a b".into();
        assert!(S3Documents::new(bad, "s".into(), Duration::ZERO).is_err());
        assert_eq!(iso8601(1_369_353_600_000), "2013-05-24T00:00:00Z");
        assert_eq!(iso8601(1_369_353_600_001), "2013-05-24T00:00:01Z", "never early");
        assert_eq!(escape("a+b/c=d_e"), "a%2Bb%2Fc%3Dd_e");
        for prefix in ["../x/", "/x/", "x/./y/"] {
            let mut bad = settings(true);
            bad.prefix = prefix.into();
            assert!(S3Documents::new(bad, "s".into(), Duration::ZERO).is_err(), "{prefix}");
        }
    }
}
