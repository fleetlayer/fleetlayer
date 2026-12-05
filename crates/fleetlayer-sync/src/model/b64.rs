//! Base64 as base64 0.13 wrote and read it (sc-9724), for what's stored and sent: account keys, public keys and the
//! documents' HMACs in file names. Encoding pads with `=`, as before. Decoding takes a string with its padding or
//! without it (an account key pasted without its `=`), where 0.23's ready-made engines refuse one that isn't padded
//! exactly. Too much padding, a stray character, padding in the middle and non-zero trailing bits are errors: the last
//! is what keeps one HMAC to one spelling.

use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};

const CONFIG: GeneralPurposeConfig =
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent);

/// `+` and `/`: account keys and public keys.
pub const STANDARD: GeneralPurpose = GeneralPurpose::new(&alphabet::STANDARD, CONFIG);

/// `-` and `_`: the HMACs in document file names and in the server's document and file paths.
pub const URL_SAFE: GeneralPurpose = GeneralPurpose::new(&alphabet::URL_SAFE, CONFIG);

#[cfg(test)]
mod tests {
    use base64::Engine as _;

    use super::*;

    /// 32 bytes that use the alphabet's last two characters, as base64 0.13 encoded them.
    const HMAC: [u8; 32] = [
        251, 255, 191, 251, 255, 191, 251, 255, 191, 251, 255, 191, 251, 255, 191, 251, 255, 191, 251, 255, 191, 251,
        255, 191, 251, 255, 191, 251, 255, 191, 251, 255,
    ];

    #[test]
    fn it_writes_what_base64_0_13_wrote() {
        assert_eq!(URL_SAFE.encode(HMAC), "-_-_-_-_-_-_-_-_-_-_-_-_-_-_-_-_-_-_-_-_-_8=");
        assert_eq!(STANDARD.encode(HMAC), "+/+/+/+/+/+/+/+/+/+/+/+/+/+/+/+/+/+/+/+/+/8=");
        let bytes: Vec<u8> = (0..40).collect();
        assert_eq!(STANDARD.encode(&bytes), "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8gISIjJCUmJw==");
    }

    #[test]
    fn it_reads_with_or_without_padding_and_refuses_the_rest() {
        assert_eq!(URL_SAFE.decode("-_-_-_-_-_-_-_-_-_-_-_-_-_-_-_-_-_-_-_-_-_8=").unwrap(), HMAC);
        assert_eq!(URL_SAFE.decode("-_-_-_-_-_-_-_-_-_-_-_-_-_-_-_-_-_-_-_-_-_8").unwrap(), HMAC);
        assert_eq!(STANDARD.decode("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8gISIjJCUmJw").unwrap(), (0..40).collect::<Vec<u8>>());
        // The other alphabet, a stray character and padding in the middle are refused
        assert!(URL_SAFE.decode("+/+/").is_err());
        assert!(STANDARD.decode("-_-_").is_err());
        assert!(STANDARD.decode("AAEC*wQF").is_err());
        assert!(STANDARD.decode("AA==AAEC").is_err());
        assert!(STANDARD.decode("AAA==").is_err(), "too much padding");
        // `B` leaves a 1 in the bits a byte boundary drops: refused, so no value has two spellings
        assert!(URL_SAFE.decode("AB==").is_err());
        assert!(URL_SAFE.decode("AB").is_err());
    }
}
