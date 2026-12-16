//! A release's signature, checked in the node itself (sc-13028): no cosign to install.
//!
//! Each release (`release.yml`) and each main build (`main-build.yml`) signs its `SHA256SUMS` with Sigstore's keyless
//! signing, as `SHA256SUMS.sigstore.json`. [`verify`] checks that bundle the way `cosign verify-blob` does, with the
//! Sigstore project's own Rust verifier (`sigstore-verify`): the Fulcio certificate chains to Sigstore's root, its SCT
//! and Rekor's log entry (inclusion proof, checkpoint, signed entry timestamp) are good, the signature is over these
//! exact `SHA256SUMS`, and the certificate names the signer: the workflow file at its ref, as GitHub Actions' issuer
//! vouched. Then [`check_claims`] reads what Fulcio wrote about the run from the same certificate (the repository, the
//! ref and the event that started it), as cosign's `--certificate-github-workflow-*` flags did.
//!
//! **The trusted root** comes from Sigstore's TUF repository ([`trusted_root`]), cached in
//! `~/.local/state/fleetlayer/sigstore-tuf/`, so a key Sigstore rotates in reaches the node without a new release. TUF
//! itself starts from the root built into the verifier, and each update is signed by the one before it. When the TUF
//! repository can't be reached, the node falls back to the trusted root built into this binary: it may be older, never
//! less trustworthy, and at worst refuses a release signed with a key it doesn't know yet (the node says so and tries
//! again at its next check).

use std::path::Path;
use std::time::Duration;

use sigstore_verify::trust_root::{SigstoreInstance, TrustedRoot, TufConfig};
use sigstore_verify::types::Bundle;
use sigstore_verify::{IdentityMatcher, VerificationPolicy, Verifier};

/// GitHub Actions' OIDC issuer, as Fulcio records it.
pub const OIDC_ISSUER: &str = "https://token.actions.githubusercontent.com";

/// The TUF cache's folder under the node's home.
pub const TUF_CACHE: &str = ".local/state/fleetlayer/sigstore-tuf";

/// How long the trusted root's refresh may take before the built-in one is used.
const TUF_WAIT: Duration = Duration::from_secs(60);

/// Fulcio's certificate extensions (github.com/sigstore/fulcio, docs/oid-info.md): DER UTF8Strings.
const SOURCE_REPOSITORY_URI: &str = "1.3.6.1.4.1.57264.1.12";
const SOURCE_REPOSITORY_REF: &str = "1.3.6.1.4.1.57264.1.14";
const BUILD_TRIGGER: &str = "1.3.6.1.4.1.57264.1.20";

/// Who must have signed, and what the certificate must say about the run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signer {
    /// The certificate's identity (its SAN URI): the workflow file at its ref.
    pub identity: String,
    /// The repository the workflow ran in (`https://github.com/<owner>/<repo>`).
    pub repository: String,
    /// The ref it ran on (`refs/tags/v0.5.0`, `refs/heads/main`).
    pub git_ref: String,
    /// The event that started it (`push`, `workflow_run`).
    pub trigger: String,
}

/// Sigstore's trusted root: refreshed over TUF into `home`'s cache, else the one built into this binary.
pub async fn trusted_root(client: &reqwest::Client, home: &Path) -> anyhow::Result<TrustedRoot> {
    let tuf = TufConfig::production().with_cache_dir(home.join(TUF_CACHE)).with_http_client(client.clone());
    let why = match tokio::time::timeout(TUF_WAIT, TrustedRoot::from_tuf(tuf)).await {
        Ok(Ok(root)) => return Ok(root),
        Ok(Err(e)) => e.to_string(),
        Err(_) => format!("no answer within {} s", TUF_WAIT.as_secs()),
    };
    tracing::warn!("Sigstore's trusted root couldn't be refreshed ({why}): checking with the one built in");
    built_in()
}

/// The trusted root built into this binary.
pub fn built_in() -> anyhow::Result<TrustedRoot> {
    TrustedRoot::from_embedded(SigstoreInstance::PublicGood)
        .map_err(|e| anyhow::anyhow!("the built-in Sigstore trusted root: {e}"))
}

/// Check `bundle` (a `SHA256SUMS.sigstore.json`) over `sums` against `root`: signed by `signer` and logged.
pub fn verify(root: &TrustedRoot, signer: &Signer, sums: &[u8], bundle: &[u8]) -> anyhow::Result<()> {
    let parsed: Bundle =
        serde_json::from_slice(bundle).map_err(|e| anyhow::anyhow!("the signature isn't a Sigstore bundle: {e}"))?;
    let policy = VerificationPolicy::new(IdentityMatcher::Uri(signer.identity.clone()), OIDC_ISSUER);
    let result = Verifier::new(root)
        .and_then(|v| v.verify(sums, &parsed, &policy))
        .map_err(|e| anyhow::anyhow!("the signature doesn't check out: {e}"))?;
    // The strict policy checks all of these; said again so a looser policy can never slip in unnoticed.
    anyhow::ensure!(
        result.certificate_verified()
            && result.sct_verified()
            && result.tlog_verified()
            && result.identity_policy_checked(),
        "the signature was only partly checked"
    );
    // The claims come from the certificate the verifier checked: the typed bundle's, never a second reading of the
    // JSON, which could pick another of two `certificate` keys (hosted audit, on #655).
    let leaf = parsed.signing_certificate().ok_or_else(|| anyhow::anyhow!("the signature has no certificate"))?;
    check_claims(leaf.as_bytes(), signer)
}

/// What Fulcio wrote about the run that signed: each claim once, and the one `signer` names.
fn check_claims(der: &[u8], signer: &Signer) -> anyhow::Result<()> {
    let (_, cert) = x509_parser::parse_x509_certificate(der).map_err(|e| anyhow::anyhow!("the certificate: {e}"))?;
    let claim = |oid: &str, what: &str| -> anyhow::Result<String> {
        let mut found = cert.extensions().iter().filter(|e| e.oid.to_id_string() == oid);
        let (Some(ext), None) = (found.next(), found.next()) else {
            anyhow::bail!("the certificate doesn't name the {what} once");
        };
        let (_, value) = x509_parser::der_parser::der::parse_der_utf8string(ext.value)
            .map_err(|e| anyhow::anyhow!("the certificate's {what}: {e}"))?;
        Ok(value.as_str().map_err(|e| anyhow::anyhow!("the certificate's {what}: {e}"))?.to_string())
    };
    for (oid, what, want) in [
        (SOURCE_REPOSITORY_URI, "repository", &signer.repository),
        (SOURCE_REPOSITORY_REF, "ref", &signer.git_ref),
        (BUILD_TRIGGER, "event that started the run", &signer.trigger),
    ] {
        let got = claim(oid, what)?;
        anyhow::ensure!(got == *want, "signed by a run whose {what} is {got}, not {want}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/release-sig");

    fn read(name: &str) -> Vec<u8> {
        std::fs::read(Path::new(FIXTURES).join(name)).unwrap()
    }

    fn release(tag: &str) -> Signer {
        Signer {
            identity: format!("https://github.com/fleetlayer/fleetlayer/.github/workflows/release.yml@refs/tags/{tag}"),
            repository: "https://github.com/fleetlayer/fleetlayer".into(),
            git_ref: format!("refs/tags/{tag}"),
            trigger: "push".into(),
        }
    }

    fn main_build() -> Signer {
        Signer {
            identity: "https://github.com/fleetlayer/fleetlayer/.github/workflows/main-build.yml@refs/heads/main"
                .into(),
            repository: "https://github.com/fleetlayer/fleetlayer".into(),
            git_ref: "refs/heads/main".into(),
            trigger: "workflow_run".into(),
        }
    }

    /// v0.4.33 and main-9bb483200bbb, as published: their real SHA256SUMS and signatures.
    #[test]
    fn a_real_release_and_main_build_check_out_with_the_built_in_root() {
        let root = built_in().unwrap();
        verify(&root, &release("v0.4.33"), &read("v0.4.33.SHA256SUMS"), &read("v0.4.33.sigstore.json")).unwrap();
        let (sums, sig) = (read("main-9bb483200bbb.SHA256SUMS"), read("main-9bb483200bbb.sigstore.json"));
        verify(&root, &main_build(), &sums, &sig).unwrap();
    }

    #[test]
    fn changed_sums_are_refused() {
        let root = built_in().unwrap();
        let mut sums = read("v0.4.33.SHA256SUMS");
        sums[0] ^= 1;
        let e = verify(&root, &release("v0.4.33"), &sums, &read("v0.4.33.sigstore.json")).unwrap_err();
        assert!(e.to_string().contains("doesn't check out"), "{e}");
    }

    /// A release's signature isn't another tag's, and a main build's isn't a release's.
    #[test]
    fn another_signer_is_refused() {
        let root = built_in().unwrap();
        let (sums, sig) = (read("v0.4.33.SHA256SUMS"), read("v0.4.33.sigstore.json"));
        assert!(verify(&root, &release("v0.4.34"), &sums, &sig).is_err());
        assert!(verify(&root, &main_build(), &sums, &sig).is_err());
        let (sums, sig) = (read("main-9bb483200bbb.SHA256SUMS"), read("main-9bb483200bbb.sigstore.json"));
        assert!(verify(&root, &release("v0.4.33"), &sums, &sig).is_err());
    }

    /// The run's claims are checked on their own: the identity alone matching isn't enough.
    #[test]
    fn the_runs_repository_ref_and_trigger_must_match() {
        let root = built_in().unwrap();
        let (sums, sig) = (read("v0.4.33.SHA256SUMS"), read("v0.4.33.sigstore.json"));
        for (change, what) in [
            (
                Box::new(|s: &mut Signer| s.repository = "https://github.com/someone/fork".into())
                    as Box<dyn Fn(&mut Signer)>,
                "repository",
            ),
            (Box::new(|s: &mut Signer| s.git_ref = "refs/heads/main".into()), "ref"),
            (Box::new(|s: &mut Signer| s.trigger = "workflow_dispatch".into()), "event"),
        ] {
            let mut s = release("v0.4.33");
            change(&mut s);
            let e = verify(&root, &s, &sums, &sig).unwrap_err().to_string();
            assert!(e.contains(what), "{what}: {e}");
        }
    }

    /// A bundle naming two certificates: whichever one the verifier takes, the claims are that one's. Here the
    /// release's certificate, then a main build's (which claims `refs/heads/main` and `workflow_run`).
    #[test]
    fn the_claims_are_the_verified_certificates_even_with_two_named() {
        let root = built_in().unwrap();
        let sums = read("v0.4.33.SHA256SUMS");
        let other: serde_json::Value = serde_json::from_slice(&read("main-9bb483200bbb.sigstore.json")).unwrap();
        let other = other["verificationMaterial"]["certificate"].to_string();
        let bundle = String::from_utf8(read("v0.4.33.sigstore.json")).unwrap();
        let at = bundle.find(r#""certificate":"#).unwrap();
        let end = at + bundle[at..].find('}').unwrap() + 1;
        let twice = format!("{},\"certificate\":{other}{}", &bundle[..end], &bundle[end..]);
        assert_eq!(twice.matches(r#""certificate":"#).count(), 2);
        // Refused by the parser, or verified with the release's certificate and its claims: never a mix.
        if let Err(e) = verify(&root, &release("v0.4.33"), &sums, twice.as_bytes()) {
            let e = e.to_string();
            assert!(!e.contains("ref is refs/heads/main") && !e.contains("is workflow_run"), "{e}");
        }
        assert!(verify(&root, &main_build(), &sums, twice.as_bytes()).is_err());
    }

    #[test]
    fn something_that_isnt_a_bundle_is_refused() {
        let root = built_in().unwrap();
        let e = verify(&root, &release("v0.4.33"), &read("v0.4.33.SHA256SUMS"), b"{}").unwrap_err();
        assert!(e.to_string().contains("isn't a Sigstore bundle"), "{e}");
    }

    /// The real refresh, from Sigstore's TUF repository into a fresh cache: needs the internet, so run by hand
    /// (`on-dev test -p fleetlayer-node -- release_sig --ignored`).
    #[tokio::test]
    #[ignore = "reaches tuf-repo-cdn.sigstore.dev"]
    async fn the_trusted_root_refreshes_from_sigstores_tuf_repository() {
        crate::test_watchdog::watch();
        let home = tempfile::tempdir().unwrap();
        let client = reqwest::Client::builder().timeout(Duration::from_secs(30)).build().unwrap();
        let tuf = TufConfig::production().with_cache_dir(home.path().join(TUF_CACHE)).with_http_client(client);
        let root = TrustedRoot::from_tuf(tuf).await.unwrap();
        assert!(home.path().join(TUF_CACHE).read_dir().unwrap().next().is_some(), "cached");
        verify(&root, &release("v0.4.33"), &read("v0.4.33.SHA256SUMS"), &read("v0.4.33.sigstore.json")).unwrap();
    }

    /// No TUF repository to reach: the built-in root, quickly.
    #[tokio::test]
    async fn an_unreachable_tuf_repository_falls_back_to_the_built_in_root() {
        crate::test_watchdog::watch();
        let home = tempfile::tempdir().unwrap();
        let client = reqwest::Client::builder().timeout(Duration::from_secs(5)).build().unwrap();
        // The production URL can't be swapped here; a home whose cache folder is a file makes TUF fail at once.
        std::fs::create_dir_all(home.path().join(".local/state/fleetlayer")).unwrap();
        std::fs::write(home.path().join(TUF_CACHE), b"not a folder").unwrap();
        let root = trusted_root(&client, home.path()).await.unwrap();
        verify(&root, &release("v0.4.33"), &read("v0.4.33.SHA256SUMS"), &read("v0.4.33.sigstore.json")).unwrap();
    }
}
