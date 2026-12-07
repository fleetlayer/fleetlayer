//! The little of S3 the purger needs: list every key under a prefix, and delete one. Requests are path-style and signed
//! with SigV4 (`aws-sigv4`), over the same reqwest client as the rest of the manager.

use std::time::SystemTime;

use anyhow::{Context, bail};
use aws_credential_types::Credentials as AwsCredentials;
use aws_sigv4::http_request::{
    PayloadChecksumKind, PercentEncodingMode, SignableBody, SignableRequest, SigningSettings, UriPathNormalizationMode,
    sign,
};
use aws_sigv4::sign::v4;
use reqwest::Method;

use crate::creds::Credentials;

pub struct Bucket {
    http: reqwest::Client,
    /// `<endpoint>/<bucket>`, no trailing slash.
    base: String,
    region: String,
    identity: AwsCredentials,
}

/// Percent-encodes everything but RFC 3986's unreserved characters, and `/` too when `keep_slash`.
fn encode(s: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') || (keep_slash && b == b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The text of each `<tag>…</tag>` in an S3 XML answer, unescaped.
fn elements<'a>(xml: &'a str, tag: &str) -> Vec<String> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    let mut out = Vec::new();
    let mut rest: &'a str = xml;
    while let Some(start) = rest.find(&open) {
        let after = &rest[start + open.len()..];
        let Some(end) = after.find(&close) else { break };
        out.push(
            after[..end]
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&quot;", "\"")
                .replace("&apos;", "'")
                .replace("&amp;", "&"),
        );
        rest = &after[end + close.len()..];
    }
    out
}

impl Bucket {
    pub fn new(
        http: reqwest::Client,
        endpoint: &str,
        region: &str,
        bucket: &str,
        creds: &Credentials,
    ) -> anyhow::Result<Bucket> {
        let expiry =
            creds.expiration.map(|t| SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(t.as_second() as u64));
        Ok(Bucket {
            http,
            base: format!("{}/{}", endpoint.trim_end_matches('/'), encode(bucket, false)),
            region: region.to_string(),
            identity: AwsCredentials::new(
                &creds.access_key_id,
                &creds.secret_access_key,
                creds.session_token.clone(),
                expiry,
                "fleetlayer-cells-purger",
            ),
        })
    }

    async fn send(&self, method: Method, url: &str) -> anyhow::Result<(reqwest::StatusCode, String)> {
        let mut settings = SigningSettings::default();
        settings.payload_checksum_kind = PayloadChecksumKind::XAmzSha256;
        // The URL is encoded already, once.
        settings.percent_encoding_mode = PercentEncodingMode::Single;
        settings.uri_path_normalization_mode = UriPathNormalizationMode::Disabled;
        let identity = self.identity.clone().into();
        let params = v4::SigningParams::builder()
            .identity(&identity)
            .region(&self.region)
            .name("s3")
            .time(SystemTime::now())
            .settings(settings)
            .build()
            .context("signing")?
            .into();
        let signable = SignableRequest::new(method.as_str(), url, std::iter::empty(), SignableBody::Bytes(&[]))
            .context("signing")?;
        let (instructions, _) = sign(signable, &params).context("signing")?.into_parts();
        let mut request = self.http.request(method, url);
        for (name, value) in instructions.headers() {
            request = request.header(name, value);
        }
        let answer = request.send().await.context("reaching the bucket")?;
        let status = answer.status();
        let body = answer.text().await.context("reading the bucket's answer")?;
        Ok((status, body))
    }

    /// Every key under `prefix`, page by page.
    pub async fn list(&self, prefix: &str) -> anyhow::Result<Vec<String>> {
        let mut keys = Vec::new();
        let mut token: Option<String> = None;
        loop {
            // Query parameters in sorted order, as SigV4's canonical request has them.
            let mut query = String::new();
            if let Some(t) = &token {
                query.push_str(&format!("continuation-token={}&", encode(t, false)));
            }
            query.push_str(&format!("list-type=2&prefix={}", encode(prefix, false)));
            let (status, body) = self.send(Method::GET, &format!("{}?{query}", self.base)).await?;
            if !status.is_success() {
                bail!("listing {prefix}: {status}: {}", body.chars().take(300).collect::<String>());
            }
            keys.extend(elements(&body, "Key"));
            let truncated = elements(&body, "IsTruncated").first().is_some_and(|t| t == "true");
            token = elements(&body, "NextContinuationToken").into_iter().next();
            if !truncated || token.is_none() {
                return Ok(keys);
            }
        }
    }

    /// Deletes one key. Deleting a key that isn't there succeeds, as S3 has it.
    pub async fn delete(&self, key: &str) -> anyhow::Result<()> {
        let (status, body) = self.send(Method::DELETE, &format!("{}/{}", self.base, encode(key, true))).await?;
        if !status.is_success() && status != reqwest::StatusCode::NOT_FOUND {
            bail!("deleting {key}: {status}: {}", body.chars().take(300).collect::<String>());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_tokens_are_read_from_a_listing() {
        let xml = "<ListBucketResult><IsTruncated>true</IsTruncated><Contents><Key>acme/g1/a&amp;b.ltx</Key></Contents>\
            <Contents><Key>acme/g2/0000.ltx</Key></Contents><NextContinuationToken>1x/y=</NextContinuationToken>\
            </ListBucketResult>";
        assert_eq!(elements(xml, "Key"), ["acme/g1/a&b.ltx", "acme/g2/0000.ltx"]);
        assert_eq!(elements(xml, "IsTruncated"), ["true"]);
        assert_eq!(elements(xml, "NextContinuationToken"), ["1x/y="]);
        assert!(elements("<a>", "Key").is_empty());
    }

    #[test]
    fn keys_are_encoded_once_with_their_slashes() {
        assert_eq!(encode("acme/g1/a b+c.ltx", true), "acme/g1/a%20b%2Bc.ltx");
        assert_eq!(encode("acme/", false), "acme%2F");
    }
}
