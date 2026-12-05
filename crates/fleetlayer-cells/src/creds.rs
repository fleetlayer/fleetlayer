//! A cell's S3 credentials: what goes in its `cell-replica` Secret, and what the pod reads back.
//!
//! Every cell shares one bucket, under a prefix of its own. With `static` credentials every cell gets the same key
//! (one team's own cluster); with `r2` each cell gets Cloudflare R2 temporary credentials limited to its own prefix,
//! minted here from a parent key without calling Cloudflare (a JWT signed with the parent's secret, as R2 documents),
//! so one cell's key can't list, read or overwrite another's. They last at most seven days: the provisioner renews
//! them in the Secret, and the pod picks the new ones up without a restart (the AWS SDK asks again through
//! `credential_process` before they expire).

use std::path::Path;

use anyhow::{Context, bail, ensure};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// R2's own limit for temporary credentials.
pub const R2_MAX_TTL_HOURS: u64 = 168;

/// How cells get their S3 credentials (the settings' `replica.credentials`).
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Default)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum CredentialsKind {
    /// Every cell gets the key it's created with. Any cell can then reach every cell's replica (each still encrypted
    /// with its own key): for one team's cells, never for cells of different people.
    #[default]
    Static,
    /// Cloudflare R2: per-cell temporary credentials, limited to the cell's prefix, minted from a parent key.
    R2 {
        account_id: String,
        /// How long each set lasts, at most 168 (R2's limit).
        #[serde(default = "default_ttl_hours")]
        ttl_hours: u64,
        /// Renewed when less than this is left.
        #[serde(default = "default_renew_hours")]
        renew_hours: u64,
    },
}

fn default_ttl_hours() -> u64 {
    R2_MAX_TTL_HOURS
}
fn default_renew_hours() -> u64 {
    72
}

impl CredentialsKind {
    pub fn check(&self) -> anyhow::Result<()> {
        if let CredentialsKind::R2 { account_id, ttl_hours, renew_hours } = self {
            ensure!(
                !account_id.is_empty() && account_id.bytes().all(|b| b.is_ascii_hexdigit()),
                "replica.credentials.account_id isn't a Cloudflare account ID"
            );
            ensure!(
                (1..=R2_MAX_TTL_HOURS).contains(ttl_hours),
                "replica.credentials.ttl_hours must be between 1 and {R2_MAX_TTL_HOURS}"
            );
            ensure!(renew_hours < ttl_hours, "replica.credentials.renew_hours must be shorter than ttl_hours");
        }
        Ok(())
    }

    pub fn renew_hours(&self) -> Option<u64> {
        match self {
            CredentialsKind::Static => None,
            CredentialsKind::R2 { renew_hours, .. } => Some(*renew_hours),
        }
    }
}

/// The key credentials are made from: the cells' own key (static) or R2's parent key.
#[derive(Clone)]
pub struct Key {
    pub access_key_id: String,
    pub secret_access_key: String,
}

impl Key {
    /// From two files (a mounted Secret, or files the administrator passes).
    pub fn read(id_file: &Path, secret_file: &Path) -> anyhow::Result<Key> {
        let read = |p: &Path| -> anyhow::Result<String> {
            Ok(std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?.trim().to_string())
        };
        let key = Key { access_key_id: read(id_file)?, secret_access_key: read(secret_file)? };
        ensure!(!key.access_key_id.is_empty() && !key.secret_access_key.is_empty(), "the S3 key files are empty");
        Ok(key)
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Key").field("access_key_id", &self.access_key_id).finish_non_exhaustive()
    }
}

/// One cell's credentials, as its Secret holds them.
#[derive(Clone, PartialEq)]
pub struct Credentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: Option<String>,
    pub expiration: Option<jiff::Timestamp>,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("access_key_id", &self.access_key_id)
            .field("expiration", &self.expiration)
            .finish_non_exhaustive()
    }
}

impl Credentials {
    /// The Secret's keys for these credentials. A key left out (`session-token`, `expiration`) is written empty, so
    /// renewing static credentials over temporary ones clears them.
    pub fn secret_data(&self) -> serde_json::Value {
        serde_json::json!({
            "access-key-id": self.access_key_id,
            "secret-access-key": self.secret_access_key,
            "session-token": self.session_token.clone().unwrap_or_default(),
            "expiration": self.expiration.map(|t| t.to_string()).unwrap_or_default(),
        })
    }

    /// Read back from the mounted Secret.
    pub fn read(dir: &Path) -> anyhow::Result<Credentials> {
        Credentials::from_values(|name| {
            let p = dir.join(name);
            match std::fs::read_to_string(&p) {
                Ok(s) => Ok(s.trim().to_string()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
                Err(e) => Err(e).with_context(|| format!("reading {}", p.display())),
            }
        })
    }

    /// From the Secret's values, by key (empty for a missing one).
    pub fn from_values(get: impl Fn(&str) -> anyhow::Result<String>) -> anyhow::Result<Credentials> {
        let c = Credentials {
            access_key_id: get("access-key-id")?,
            secret_access_key: get("secret-access-key")?,
            session_token: Some(get("session-token")?).filter(|s| !s.is_empty()),
            expiration: match get("expiration")?.as_str() {
                "" => None,
                t => Some(t.parse().with_context(|| format!("cell-replica's expiration {t:?} isn't a time"))?),
            },
        };
        ensure!(!c.access_key_id.is_empty() && !c.secret_access_key.is_empty(), "cell-replica has no access key");
        Ok(c)
    }

    /// The answer `credential_process` expects (the AWS SDKs' process credentials, version 1).
    pub fn process_json(&self) -> serde_json::Value {
        let mut v = serde_json::json!({
            "Version": 1,
            "AccessKeyId": self.access_key_id,
            "SecretAccessKey": self.secret_access_key,
        });
        if let Some(t) = &self.session_token {
            v["SessionToken"] = serde_json::json!(t);
        }
        if let Some(e) = self.expiration {
            v["Expiration"] = serde_json::json!(e.to_string());
        }
        v
    }

    /// Whether these should be replaced now.
    pub fn due(&self, kind: &CredentialsKind, now: jiff::Timestamp) -> bool {
        match (kind.renew_hours(), self.expiration) {
            (None, _) => false,
            (Some(_), None) => true,
            (Some(h), Some(exp)) => exp.as_second() - now.as_second() < (h * 3600) as i64,
        }
    }
}

/// Credentials for one cell's prefix.
pub fn mint(
    kind: &CredentialsKind,
    key: &Key,
    endpoint_host: &str,
    bucket: &str,
    prefix: &str,
    now: jiff::Timestamp,
) -> anyhow::Result<Credentials> {
    match kind {
        CredentialsKind::Static => Ok(Credentials {
            access_key_id: key.access_key_id.clone(),
            secret_access_key: key.secret_access_key.clone(),
            session_token: None,
            expiration: None,
        }),
        CredentialsKind::R2 { account_id, ttl_hours, .. } => {
            ensure!(!prefix.is_empty(), "R2 credentials are limited to a prefix: replica.prefix can't be empty");
            let exp = now.as_second() + (ttl_hours * 3600) as i64;
            let aud = if endpoint_host.is_empty() {
                format!("{account_id}.r2.cloudflarestorage.com")
            } else {
                endpoint_host.to_string()
            };
            let claims = serde_json::json!({
                "bucket": bucket,
                "scope": "object-read-write",
                "paths": { "prefixPaths": [prefix], "objectPaths": [] },
                "sub": account_id,
                "iss": key.access_key_id,
                "aud": aud,
                "iat": now.as_second(),
                "exp": exp,
            });
            let jwt = hs256(&claims, key.secret_access_key.as_bytes())?;
            Ok(Credentials {
                access_key_id: key.access_key_id.clone(),
                secret_access_key: hex::encode(Sha256::digest(jwt.as_bytes())),
                session_token: Some(STANDARD.encode(format!("jwt/{jwt}"))),
                expiration: Some(jiff::Timestamp::from_second(exp)?),
            })
        }
    }
}

fn hs256(claims: &serde_json::Value, secret: &[u8]) -> anyhow::Result<String> {
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256","typ":"JWT"}"#);
    let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims)?);
    let input = format!("{header}.{payload}");
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).map_err(|e| anyhow::anyhow!("HMAC key: {e}"))?;
    mac.update(input.as_bytes());
    Ok(format!("{input}.{}", URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())))
}

/// The host part of an endpoint URL (`https://host[:port]/…` → `host[:port]`).
pub fn endpoint_host(endpoint: &str) -> anyhow::Result<&str> {
    let rest = endpoint
        .strip_prefix("https://")
        .or_else(|| endpoint.strip_prefix("http://"))
        .context("the endpoint isn't an http(s) URL")?;
    let host = rest.split('/').next().unwrap_or_default();
    if host.is_empty() {
        bail!("the endpoint has no host");
    }
    Ok(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> Key {
        Key { access_key_id: "parent-id".into(), secret_access_key: "parent-secret".into() }
    }
    fn r2() -> CredentialsKind {
        CredentialsKind::R2 { account_id: "0123abcd".into(), ttl_hours: 168, renew_hours: 72 }
    }

    #[test]
    fn r2_credentials_are_limited_to_the_prefix_and_derived_from_the_jwt() {
        let now = jiff::Timestamp::from_second(1_800_000_000).unwrap();
        let c = mint(&r2(), &key(), "0123abcd.r2.cloudflarestorage.com", "cells", "acme/", now).unwrap();
        assert_eq!(c.access_key_id, "parent-id");
        assert_eq!(c.expiration.unwrap().as_second(), 1_800_000_000 + 168 * 3600);
        let token = String::from_utf8(STANDARD.decode(c.session_token.as_ref().unwrap()).unwrap()).unwrap();
        let jwt = token.strip_prefix("jwt/").unwrap();
        // The secret is the SHA-256 of the signed JWT, so whoever holds the token can't work out the parent's.
        assert_eq!(c.secret_access_key, hex::encode(Sha256::digest(jwt.as_bytes())));
        let parts: Vec<&str> = jwt.split('.').collect();
        let claims: serde_json::Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).unwrap()).unwrap();
        assert_eq!(claims["paths"]["prefixPaths"], serde_json::json!(["acme/"]));
        assert_eq!(claims["bucket"], "cells");
        assert_eq!(claims["iss"], "parent-id");
        assert_eq!(claims["aud"], "0123abcd.r2.cloudflarestorage.com");
        // Signed with the parent's secret.
        let mut mac = Hmac::<Sha256>::new_from_slice(b"parent-secret").unwrap();
        mac.update(format!("{}.{}", parts[0], parts[1]).as_bytes());
        assert_eq!(URL_SAFE_NO_PAD.decode(parts[2]).unwrap(), mac.finalize().into_bytes().to_vec());
        // Another cell's credentials differ.
        let other = mint(&r2(), &key(), "0123abcd.r2.cloudflarestorage.com", "cells", "globex/", now).unwrap();
        assert_ne!(other.secret_access_key, c.secret_access_key);
        assert!(mint(&r2(), &key(), "", "cells", "", now).is_err());
    }

    #[test]
    fn temporary_credentials_are_renewed_before_they_run_out() {
        let now = jiff::Timestamp::from_second(1_800_000_000).unwrap();
        let c = mint(&r2(), &key(), "", "cells", "acme/", now).unwrap();
        assert!(!c.due(&r2(), now));
        let later = jiff::Timestamp::from_second(1_800_000_000 + 97 * 3600).unwrap();
        assert!(c.due(&r2(), later));
        let s = mint(&CredentialsKind::Static, &key(), "", "cells", "acme/", now).unwrap();
        assert!(!s.due(&CredentialsKind::Static, later));
        assert!(s.process_json().get("Expiration").is_none());
    }

    #[test]
    fn credentials_round_trip_through_the_secret_and_print_for_the_sdk() {
        let dir = tempfile::tempdir().unwrap();
        let now = jiff::Timestamp::from_second(1_800_000_000).unwrap();
        let c = mint(&r2(), &key(), "", "cells", "acme/", now).unwrap();
        for (k, v) in c.secret_data().as_object().unwrap() {
            std::fs::write(dir.path().join(k), v.as_str().unwrap()).unwrap();
        }
        let back = Credentials::read(dir.path()).unwrap();
        assert_eq!(back, c);
        let j = back.process_json();
        assert_eq!(j["Version"], 1);
        assert_eq!(j["Expiration"], c.expiration.unwrap().to_string());
        assert!(format!("{c:?}").find(&c.secret_access_key).is_none(), "Debug shows no secret");
    }

    #[test]
    fn settings_are_checked() {
        assert!(r2().check().is_ok());
        let long = CredentialsKind::R2 { account_id: "ab".into(), ttl_hours: 200, renew_hours: 1 };
        assert!(long.check().is_err());
        let renew = CredentialsKind::R2 { account_id: "ab".into(), ttl_hours: 24, renew_hours: 24 };
        assert!(renew.check().is_err());
        assert_eq!(endpoint_host("https://x.example:8443/path").unwrap(), "x.example:8443");
    }
}
