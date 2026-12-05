use serde::Serialize;
use serde::de::DeserializeOwned;

/// Header used by both client and server to negotiate body encoding.
pub const WIRE_FORMAT_HEADER: &str = "X-Lockbook-Wire-Format";

// https://github.com/lockbook/lockbook/issues/4768
pub const OS_HEADER: &str = "X-Lockbook-OS";

pub const CLIENT_HEADER: &str = "X-Lockbook-Client";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireFormat {
    Json,
    Bincode,
}

impl WireFormat {
    pub const CLIENT_DEFAULT: Self = WireFormat::Bincode;

    pub fn as_str(self) -> &'static str {
        match self {
            WireFormat::Json => "json",
            WireFormat::Bincode => "bincode",
        }
    }

    pub fn from_header(value: Option<&str>) -> Self {
        match value.map(|v| v.trim()) {
            Some(v) if v.eq_ignore_ascii_case("bincode") => WireFormat::Bincode,
            _ => WireFormat::Json,
        }
    }

    pub fn serialize<T: Serialize + ?Sized>(self, value: &T) -> Result<Vec<u8>, WireError> {
        match self {
            WireFormat::Json => {
                serde_json::to_vec(value).map_err(|e| WireError::Serialize(e.to_string()))
            }
            WireFormat::Bincode => {
                bincode::serialize(value).map_err(|e| WireError::Serialize(e.to_string()))
            }
        }
    }

    pub fn deserialize<T: DeserializeOwned>(self, bytes: &[u8]) -> Result<T, WireError> {
        match self {
            WireFormat::Json => {
                serde_json::from_slice(bytes).map_err(|e| WireError::Deserialize(e.to_string()))
            }
            // From a slice, bincode refuses a length prefix that claims more than the slice holds before allocating
            // for it, and serde caps a list's preallocation: a hostile prefix costs no more than its body, which the
            // server's routes cap (tested below). Never decode the network's bincode from a reader without a limit.
            WireFormat::Bincode => {
                bincode::deserialize(bytes).map_err(|e| WireError::Deserialize(e.to_string()))
            }
        }
    }
}

/// Fleetlayer: the bytes a request's signer signs: its bincode, as Lockbook's signatures always hashed (sc-10017).
pub fn encode_signed<T: Serialize>(value: &T) -> Result<Vec<u8>, WireError> {
    bincode::serialize(value).map_err(|e| WireError::Serialize(e.to_string()))
}

/// Fleetlayer: what [encode_signed] wrote, read back only once their signature checks out. Strict: bytes left over
/// after the value are refused, so the signed bytes have one reading.
pub fn decode_signed<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, WireError> {
    use bincode::Options;
    bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .reject_trailing_bytes()
        .deserialize(bytes)
        .map_err(|e| WireError::Deserialize(e.to_string()))
}

impl WireFormat {
    /// A value that borrows from `bytes` where the format can (bincode's byte strings, not JSON's arrays).
    pub fn deserialize_borrowed<'a, T: serde::Deserialize<'a>>(
        self, bytes: &'a [u8],
    ) -> Result<T, WireError> {
        match self {
            WireFormat::Json => {
                serde_json::from_slice(bytes).map_err(|e| WireError::Deserialize(e.to_string()))
            }
            // as deserialize: from a slice, a hostile length prefix costs no more than its body
            WireFormat::Bincode => {
                bincode::deserialize(bytes).map_err(|e| WireError::Deserialize(e.to_string()))
            }
        }
    }
}

#[derive(Debug)]
pub enum WireError {
    Serialize(String),
    Deserialize(String),
}

impl std::fmt::Display for WireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WireError::Serialize(e) => write!(f, "serialize: {e}"),
            WireError::Deserialize(e) => write!(f, "deserialize: {e}"),
        }
    }
}

impl std::error::Error for WireError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_reads_what_bincode_wrote() {
        let value = (7u8, "fleetlayer".to_string(), vec![1u64, 2, 3], Some(-4i64));
        let bytes = bincode::serialize(&value).unwrap();
        assert_eq!(WireFormat::Bincode.serialize(&value).unwrap(), bytes);
        assert_eq!(
            WireFormat::Bincode
                .deserialize::<(u8, String, Vec<u64>, Option<i64>)>(&bytes)
                .unwrap(),
            value
        );
        // trailing bytes are allowed, as bincode::deserialize allows them
        let mut longer = bytes.clone();
        longer.extend([9, 9]);
        assert_eq!(
            WireFormat::Bincode
                .deserialize::<(u8, String, Vec<u64>, Option<i64>)>(&longer)
                .unwrap(),
            value
        );
    }

    /// A length prefix that claims far more than the message holds is refused at once, for a string, bytes, a list
    /// and a nested list: nothing the size of the claim is allocated or looped over.
    #[test]
    fn a_huge_length_prefix_is_refused_without_allocating_it() {
        let start = std::time::Instant::now();
        for claim in [u64::MAX, 1 << 62, 1 << 40, 1 << 31] {
            let mut bytes = claim.to_le_bytes().to_vec();
            bytes.extend([0u8; 64]);
            assert!(WireFormat::Bincode.deserialize::<String>(&bytes).is_err(), "{claim}");
            assert!(WireFormat::Bincode.deserialize::<Vec<u8>>(&bytes).is_err(), "{claim}");
            assert!(WireFormat::Bincode.deserialize::<Vec<u64>>(&bytes).is_err(), "{claim}");
            assert!(
                WireFormat::Bincode
                    .deserialize::<Vec<Vec<u8>>>(&bytes)
                    .is_err(),
                "{claim}"
            );
            assert!(
                WireFormat::Bincode
                    .deserialize::<std::collections::HashMap<u64, u64>>(&bytes)
                    .is_err(),
                "{claim}"
            );
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(1), "{:?}", start.elapsed());
    }

    #[test]
    fn from_header_handles_common_inputs() {
        assert_eq!(WireFormat::from_header(None), WireFormat::Json);
        assert_eq!(WireFormat::from_header(Some("")), WireFormat::Json);
        assert_eq!(WireFormat::from_header(Some("json")), WireFormat::Json);
        assert_eq!(WireFormat::from_header(Some("bincode")), WireFormat::Bincode);
        assert_eq!(WireFormat::from_header(Some("BINCODE")), WireFormat::Bincode);
        assert_eq!(WireFormat::from_header(Some(" bincode ")), WireFormat::Bincode);
        // Unknown values fall back to JSON.
        assert_eq!(WireFormat::from_header(Some("msgpack")), WireFormat::Json);
    }

    #[test]
    fn roundtrip_byte_heavy_payload() {
        #[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq, Eq)]
        struct Doc {
            #[serde(with = "serde_bytes")]
            bytes: Vec<u8>,
        }

        let doc = Doc { bytes: vec![0u8, 1, 2, 200, 255] };

        for fmt in [WireFormat::Json, WireFormat::Bincode] {
            let encoded = fmt.serialize(&doc).unwrap();
            let decoded: Doc = fmt.deserialize(&encoded).unwrap();
            assert_eq!(doc, decoded, "{fmt:?} roundtrip mismatch");
        }
    }

    #[test]
    fn bincode_is_more_compact_for_bytes_than_json() {
        #[derive(serde::Serialize, serde::Deserialize)]
        struct Doc {
            #[serde(with = "serde_bytes")]
            bytes: Vec<u8>,
        }

        let doc = Doc { bytes: (0u8..=255).collect() };
        let json_len = WireFormat::Json.serialize(&doc).unwrap().len();
        let bincode_len = WireFormat::Bincode.serialize(&doc).unwrap().len();
        assert!(
            bincode_len * 3 < json_len,
            "bincode={bincode_len} json={json_len} — bincode should be much smaller"
        );
    }
}
