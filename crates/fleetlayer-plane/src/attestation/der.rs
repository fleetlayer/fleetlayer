//! A small, strict DER reader for the two structures X.509 libraries don't parse: Android's KeyDescription and
//! Apple's nonce extension. DER, not BER: definite lengths in their shortest form (at most four length bytes),
//! integers in their shortest form, tag numbers below 2^28 and in the short form when they fit, and every read
//! bounded by its parent's length. Fuzzing comes next (sc-11235).

use super::{Reason, Unconfirmed, no};

pub(super) const UNIVERSAL: u8 = 0;
pub(super) const CONTEXT: u8 = 2;

pub(super) const BOOLEAN: u32 = 1;
pub(super) const INTEGER: u32 = 2;
pub(super) const OCTET_STRING: u32 = 4;
pub(super) const NULL: u32 = 5;
pub(super) const ENUMERATED: u32 = 10;
pub(super) const SEQUENCE: u32 = 16;
pub(super) const SET: u32 = 17;

#[derive(Debug, Clone, Copy)]
pub(super) struct Tlv<'a> {
    pub class: u8,
    pub constructed: bool,
    pub tag: u32,
    pub value: &'a [u8],
}

pub(super) struct Reader<'a> {
    rest: &'a [u8],
}

fn bad(what: &str) -> Unconfirmed {
    no(Reason::Malformed, format!("bad DER: {what}"))
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Reader<'a> {
        Reader { rest: bytes }
    }

    pub fn is_empty(&self) -> bool {
        self.rest.is_empty()
    }

    fn byte(&mut self) -> Result<u8, Unconfirmed> {
        let (&b, rest) = self.rest.split_first().ok_or_else(|| bad("truncated"))?;
        self.rest = rest;
        Ok(b)
    }

    /// The next element, whatever it is.
    pub fn any(&mut self) -> Result<Tlv<'a>, Unconfirmed> {
        let first = self.byte()?;
        let class = first >> 6;
        let constructed = first & 0x20 != 0;
        let mut tag = u32::from(first & 0x1f);
        if tag == 0x1f {
            tag = 0;
            for i in 0.. {
                let b = self.byte()?;
                if i == 0 && b == 0x80 {
                    return Err(bad("a tag number with a leading zero"));
                }
                if i == 4 {
                    return Err(bad("a tag number too large"));
                }
                tag = (tag << 7) | u32::from(b & 0x7f);
                if b & 0x80 == 0 {
                    break;
                }
            }
            if tag < 0x1f {
                return Err(bad("a short tag number in the long form"));
            }
        }
        let first_len = self.byte()?;
        let len = if first_len < 0x80 {
            usize::from(first_len)
        } else {
            let n = usize::from(first_len & 0x7f);
            if n == 0 {
                return Err(bad("an indefinite length"));
            }
            if n > 4 {
                return Err(bad("a length too large"));
            }
            let mut len = 0usize;
            for i in 0..n {
                let b = self.byte()?;
                if i == 0 && b == 0 {
                    return Err(bad("a length with a leading zero byte"));
                }
                len = (len << 8) | usize::from(b);
            }
            if len < 0x80 {
                return Err(bad("a short length in the long form"));
            }
            len
        };
        if len > self.rest.len() {
            return Err(bad("a length past the end"));
        }
        let (value, rest) = self.rest.split_at(len);
        self.rest = rest;
        Ok(Tlv { class, constructed, tag, value })
    }

    /// The next element, which must be this universal type.
    pub fn expect(&mut self, tag: u32) -> Result<&'a [u8], Unconfirmed> {
        let t = self.any()?;
        let constructed = matches!(tag, SEQUENCE | SET);
        if t.class != UNIVERSAL || t.tag != tag || t.constructed != constructed {
            return Err(bad(&format!("expected universal tag {tag}, found class {} tag {}", t.class, t.tag)));
        }
        Ok(t.value)
    }

    pub fn integer(&mut self) -> Result<i64, Unconfirmed> {
        integer(self.expect(INTEGER)?)
    }

    pub fn enumerated(&mut self) -> Result<i64, Unconfirmed> {
        integer(self.expect(ENUMERATED)?)
    }

    pub fn boolean(&mut self) -> Result<bool, Unconfirmed> {
        match self.expect(BOOLEAN)? {
            [0x00] => Ok(false),
            [0xff] => Ok(true),
            _ => Err(bad("a boolean that isn't 00 or ff")),
        }
    }

    pub fn finish(&self) -> Result<(), Unconfirmed> {
        if self.rest.is_empty() { Ok(()) } else { Err(bad("bytes after the end")) }
    }
}

/// A two's complement integer that fits in an i64.
pub(super) fn integer(v: &[u8]) -> Result<i64, Unconfirmed> {
    if v.is_empty() || v.len() > 8 {
        return Err(bad("an integer of 0 or more than 8 bytes"));
    }
    if v.len() > 1 && ((v[0] == 0 && v[1] & 0x80 == 0) || (v[0] == 0xff && v[1] & 0x80 != 0)) {
        return Err(bad("an integer with a redundant leading byte"));
    }
    let mut n: i64 = if v[0] & 0x80 != 0 { -1 } else { 0 };
    for &b in v {
        n = (n << 8) | i64::from(b);
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_high_tag_numbers_and_long_lengths() {
        // [704] EXPLICIT, constructed: bf 85 40, then a length of 3 holding a NULL and a byte.
        let bytes = [0xbf, 0x85, 0x40, 0x03, 0x05, 0x00, 0x01];
        let mut r = Reader::new(&bytes[..6]);
        let t = r.any().unwrap_err();
        assert_eq!(t.reason, Reason::Malformed, "a length past the end");
        let mut r = Reader::new(&bytes);
        let t = r.any().unwrap();
        assert_eq!((t.class, t.constructed, t.tag, t.value.len()), (CONTEXT, true, 704, 3));
        r.finish().unwrap();
    }

    #[test]
    fn refuses_indefinite_lengths_and_padded_tags() {
        assert!(Reader::new(&[0x30, 0x80, 0x00, 0x00]).any().is_err());
        assert!(Reader::new(&[0xbf, 0x80, 0x01, 0x00]).any().is_err());
        assert!(Reader::new(&[0xbf, 0x1e, 0x00]).any().is_err());
        assert!(Reader::new(&[0x04, 0x85, 1, 0, 0, 0, 0]).any().is_err());
    }

    #[test]
    fn refuses_lengths_not_in_their_shortest_form() {
        assert!(Reader::new(&[0x04, 0x81, 0x05, 1, 2, 3, 4, 5]).any().is_err(), "81 05");
        assert!(Reader::new(&[0x04, 0x82, 0x00, 0x05, 1, 2, 3, 4, 5]).any().is_err(), "82 00 05");
        let mut long = vec![0x04, 0x81, 0x80];
        long.extend([0; 0x80]);
        assert!(Reader::new(&long).any().is_ok(), "81 80 is the shortest form of 128");
    }

    #[test]
    fn integers_are_twos_complement() {
        assert_eq!(integer(&[0x01, 0x2c]).unwrap(), 300);
        assert_eq!(integer(&[0xff]).unwrap(), -1);
        assert_eq!(integer(&[0x00, 0xff]).unwrap(), 255);
        assert_eq!(integer(&[0xff, 0x7f]).unwrap(), -129);
        assert!(integer(&[0x00, 0x7f]).is_err(), "a redundant 00");
        assert!(integer(&[0xff, 0x80]).is_err(), "a redundant ff");
        assert!(integer(&[]).is_err());
        assert!(integer(&[1; 9]).is_err());
    }
}
