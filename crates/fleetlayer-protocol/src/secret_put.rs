//! Secrets put on a node (sc-10117): what `link/secret_put` and `link/secret_deliver` carry, and what's sealed inside.
//! Re-exported from [`crate::link`].

use serde::{Deserialize, Serialize};

/// What a put does to the target's copy of a secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PutAction {
    /// Store the value (replacing one of the same name).
    #[default]
    Put,
    /// Remove it.
    Remove,
    /// Prove the target holds its post-quantum key: `sealed` holds only a challenge (`pq::challenge`), answered with
    /// a proof, never stored.
    Probe,
}

/// `link/secret_put`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretPut {
    pub target: String,
    /// The secret's name ([`secret_name_ok`]): known to the plane, which checks the policy on it and shows it in the
    /// audit log. Everything else is only in `sealed`.
    pub name: String,
    #[serde(default)]
    pub action: PutAction,
    /// An ASCII-armored age file sealed to the target's keys (both layers), holding a [`SignedPut`] as JSON for a put
    /// or a removal, or a probe's challenge.
    pub sealed: String,
}

/// `link/secret_deliver`: a [`SecretPut`] as the plane relays it, with who sent it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretDeliver {
    pub name: String,
    #[serde(default)]
    pub action: PutAction,
    pub sealed: String,
    /// Who sent it, as the plane knows them (`-@<node>`, or `person:<id>` for a person's device): the target checks it
    /// names whoever signed it.
    pub by: String,
}

/// What a put came to.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretPutResult {
    pub ok: bool,
    /// A probe's answer (`pq::answer` over the prober, the target, its post-quantum key and the challenge).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof: Option<String>,
    /// The target's proof that it opened and applied this put or removal: a hash over the nonce sealed in it (`secret_put::receipt`),
    /// which only a holder of the target's keys could read. The sender checks it, so a plane can't say "done" for a
    /// put it dropped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<String>,
    /// Whether the named session was told.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub told: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What a put or a removal seals: `body` (a [`SecretPlain`] as JSON, exactly as signed) and its signature.
///
/// - **A node's** (`device` absent): the putting node's Ed25519 signature (`NodeKey::sign_secret_put`), which the
///   target checks with the key it holds for that node (anchored at the sign-in service, or pinned the first time),
///   never with one the plane hands it on the way.
/// - **A person's device's** (`device` set, sc-10117 stage 2): the device's approver key's ES256 signature (ASN.1 DER,
///   base64url) over [`device_put_message`], which the target checks with that key as the sign-in service pins it for
///   the person, in the target's own fleet. Never a key carried here.
/// - **A person's passkey's** (`passkey` set, `sig` empty: the dashboard's put form at the sign-in service): a WebAuthn
///   assertion whose challenge is the SHA-256 of [`passkey_put_message`], which the target checks with the passkey's public key as
///   the sign-in service serves it for the person in the target's fleet (`/workload/passkeys/<tenant>/<id>`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedPut {
    pub body: String,
    pub sig: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceSigner>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passkey: Option<PasskeySigner>,
}

/// A person's passkey that signed a put through WebAuthn: who, which passkey, and the assertion as the browser gave it
/// (each base64url without padding).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PasskeySigner {
    /// The person's ID (`p_…`); the put's [`SecretPlain::signer`] is `person:<id>`.
    pub person: String,
    /// The passkey's ID at the sign-in service: the SHA-256 of its credential ID, in hex.
    pub passkey: String,
    pub authenticator_data: String,
    #[serde(rename = "clientDataJSON")]
    pub client_data_json: String,
    pub signature: String,
}

/// What a passkey's assertion signs for a put: its challenge is the SHA-256 of [`passkey_put_message`], so no other
/// assertion of the same passkey (a sign-in, a confirmation) can stand for a put.
pub const PASSKEY_PUT_DOMAIN: &[u8] = b"fleetlayer-secret-put/passkey/1\0";

/// The bytes whose SHA-256 is the WebAuthn challenge for a put whose [`SignedPut::body`] is `body`.
pub fn passkey_put_message(body: &[u8]) -> Vec<u8> {
    let mut m = PASSKEY_PUT_DOMAIN.to_vec();
    m.extend_from_slice(body);
    m
}

/// `GET /workload/passkeys/<tenant>/<id>` at the sign-in service: a passkey's public key, for whom and in which fleet. `alg` is
/// `ES256` (`key`: the uncompressed P-256 point), `EdDSA` (the Ed25519 key) or `RS256` (`key`: the modulus, `e`: the
/// exponent, big-endian); every byte string base64url without padding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PasskeyKey {
    pub passkey: String,
    pub tenant: String,
    pub person: String,
    /// The WebAuthn relying party ID the passkey is for (the sign-in service's passkey domain).
    pub rp_id: String,
    pub alg: String,
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub e: Option<String>,
}

/// The person's device that signed a put: who, and which approver key (its ID at the sign-in service).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeviceSigner {
    /// The person's ID (`p_…`); the put's [`SecretPlain::signer`] is `person:<id>`.
    pub person: String,
    pub approver_key: String,
}

/// What a device signs for a put: its own domain, so a node's signature and a device's can never stand for each other.
pub const DEVICE_PUT_DOMAIN: &[u8] = b"fleetlayer-secret-put/device/1\0";

/// The bytes a device's approver key signs for a put whose [`SignedPut::body`] is `body`.
pub fn device_put_message(body: &[u8]) -> Vec<u8> {
    let mut m = DEVICE_PUT_DOMAIN.to_vec();
    m.extend_from_slice(body);
    m
}

/// The signer a person's put names ([`SecretPlain::signer`], and the plane's `by`): `person:<id>`. Node names never
/// hold a `:`, so a node can't pass as a person.
pub fn person_signer(person: &str) -> String {
    format!("person:{person}")
}

/// A put or a removal, everything the target checks it against inside: the node it's for, the name, who put it and
/// when, so a sealed copy can't be replayed to another node, under another name, or after a newer one.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretPlain {
    /// [`SecretPlain::KIND`].
    pub kind: String,
    pub action: PutAction,
    pub target: String,
    pub name: String,
    /// The node that signed it, or `person:<id>` for a person's device ([`person_signer`]).
    pub signer: String,
    /// Empty for a removal.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub value: String,
    /// When it was sealed (Unix milliseconds, so a put and its removal a moment later are in order): the target refuses
    /// one more than [`SecretPlain::MAX_AGE`] old, or not newer than the last put or removal of that name.
    pub at: i64,
    /// Random, for the receipt.
    pub nonce: String,
    /// The environment variable `fleetlayer secrets run` sets to it on the target ([`put_env_ok`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    /// A file name ([`put_file_ok`]) the target writes it to, in its folder for put secrets, mode 0600.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// A session on the target to tell that the secret is there (never its value).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The fleet (tenant ID) a person's device put it in, which the target checks is its own: a device's approver key
    /// is pinned per tenant. None for a node's put.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
}

impl SecretPlain {
    pub const KIND: &'static str = "fleetlayer.dev/secret-put/1";
    /// How old a sealed copy may be when it arrives, in milliseconds (ten minutes).
    pub const MAX_AGE: i64 = 600_000;
    /// How far ahead of the target's clock the sealing machine's may be, in milliseconds.
    pub const CLOCK_SLACK: i64 = 60_000;
}

impl std::fmt::Debug for SecretPlain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretPlain")
            .field("target", &self.target)
            .field("name", &self.name)
            .field("value", &"…")
            .finish()
    }
}

/// Whether `name` may name a put secret: 1 to 64 of letters, digits, `-`, `_` and `.`, starting with a letter or digit.
pub fn secret_name_ok(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// A put secret's file name: the same shape as a secret's name (no folders), so it can only land in the target's
/// folder for put secrets.
pub fn put_file_ok(file: &str) -> bool {
    secret_name_ok(file)
}

/// The endings an environment variable for a put secret must have: names that say they hold a credential, which no
/// variable that changes how programs run (`LD_PRELOAD`, `NODE_OPTIONS`, `BASH_ENV`, `PATH`, `*_PROXY`, `*_BASE_URL`)
/// has.
pub const PUT_ENV_ENDINGS: &[&str] = &["_KEY", "_TOKEN", "_SECRET", "_PASSWORD", "_PASS", "_PAT", "_CREDENTIALS"];

/// Whether a put secret may set environment variable `name`: upper case letters, digits and `_`, ending in one of
/// [`PUT_ENV_ENDINGS`], never one of the loaders' (`LD_`, `DYLD_`).
pub fn put_env_ok(name: &str) -> bool {
    (2..=64).contains(&name.len())
        && name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && PUT_ENV_ENDINGS.iter().any(|e| name.ends_with(e) && name.len() > e.len())
        && !name.starts_with("LD_")
        && !name.starts_with("DYLD_")
}
