//! What the server's tests share: signing a request as a client would, and an upload near the size cap.

use fleetlayer_sync::model::account::Account;
use fleetlayer_sync::model::api::{Request, RequestWrapper};
use fleetlayer_sync::model::clock::{TimeGetter, get_time};
use fleetlayer_sync::model::entropy::Entropy;
use fleetlayer_sync::model::meta::Meta;
use fleetlayer_sync::model::wire::WireFormat;
use fleetlayer_sync_server::network::DEFAULT_MAX_REQUEST;

/// A request signed by `key` at `at`, as the core's client signs it.
pub fn signed<T: Request>(
    key: &libsecp256k1::SecretKey, request: T, at: TimeGetter,
) -> RequestWrapper<T> {
    RequestWrapper::sign(key, request, at, "test".into()).unwrap()
}

/// How a packed upload is signed.
#[derive(Clone, Copy, Debug)]
#[allow(dead_code, reason = "each test binary uses some of them")]
pub enum Signer<'a> {
    /// Signed before the copies go in, so its signature doesn't match.
    Nobody,
    /// Signed properly, by a key no account has.
    Stranger,
    /// Signed properly, by this account.
    Account(&'a Account),
}

/// An upload near the size cap packed with access entries: copies of one access entry in one file's metadata, filling
/// the body, with its two keys in their compressed form when `compressed`, signed as `signer` says.
pub fn packed_upload(signer: Signer, compressed: bool) -> Vec<u8> {
    use fleetlayer_sync::model::api::ChangeDocRequestV2;
    use fleetlayer_sync::model::crypto::AESEncrypted;
    use fleetlayer_sync::model::file_like::FileLike;
    use fleetlayer_sync::model::file_metadata::FileDiff;

    let stranger = Account::new("mallory".into(), "http://localhost".into());
    let account = match signer {
        Signer::Account(account) => account,
        Signer::Nobody | Signer::Stranger => &stranger,
    };
    let meta = Meta::create_root(account, &Entropy::default())
        .unwrap()
        .sign_with(account)
        .unwrap();
    let entry = bincode::serialize(&meta.user_access_keys()[0]).unwrap();
    let request = ChangeDocRequestV2 {
        diff: FileDiff { old: None, new: meta },
        new_content: AESEncrypted {
            value: vec![0; 16],
            nonce: vec![0; 12],
            _t: Default::default(),
        },
    };
    let mut wrapper = signed(&account.private_key, request, get_time);
    let body = &wrapper.signed;

    // the entry, after its list's length (1)
    let at = body
        .windows(entry.len())
        .position(|w| w == entry.as_slice())
        .unwrap();
    assert_eq!(body[at - 8..at], 1u64.to_le_bytes());
    let mut copy = entry.clone();
    if compressed {
        let public = account.public_key();
        let mut full = 65u64.to_le_bytes().to_vec();
        full.extend(public.serialize());
        let mut short = 33u64.to_le_bytes().to_vec();
        short.extend(public.serialize_compressed());
        while let Some(i) = copy.windows(full.len()).position(|w| w == full.as_slice()) {
            copy.splice(i..i + full.len(), short.iter().copied());
        }
        assert_eq!(copy.len(), entry.len() - 2 * 32);
    }
    let around = WireFormat::Bincode.serialize(&wrapper).unwrap().len();
    let entries = (DEFAULT_MAX_REQUEST - around - 4096) / copy.len();
    let mut packed = Vec::with_capacity(DEFAULT_MAX_REQUEST);
    packed.extend(&body[..at - 8]);
    packed.extend((entries as u64).to_le_bytes());
    for _ in 0..entries {
        packed.extend(&copy);
    }
    packed.extend(&body[at + entry.len()..]);
    wrapper.signed = packed;
    if !matches!(signer, Signer::Nobody) {
        wrapper.signature =
            fleetlayer_sync::model::pubkey::sign_bytes(&account.private_key, &wrapper.signed)
                .unwrap();
    }
    WireFormat::Bincode.serialize(&wrapper).unwrap()
}
