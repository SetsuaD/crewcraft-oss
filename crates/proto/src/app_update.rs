//! Which version of the app the server has for this device (task T413a, docs/REQUIREMENTS.md 2.21): a signed-in app
//! says what it is and learns whether a newer version exists, and whether its own may still be used. Announced by
//! `request::FEATURE_APP_UPDATE`.
//!
//! Wire (integers big-endian; `str` is a `u16` length then that many bytes of UTF-8):
//! - request `AppUpdate` (`request::APP_UPDATE`, tag 69): `str platform (1 to MAX_PLATFORM) | str version (1 to
//!   MAX_VERSION)`. Answered `Ok { cursor: 0 }` when there is nothing newer, or `Ok { cursor: 1 }` and then one offer
//!   frame: `u8 tag (155) | u32 id | u8 required (0 or 1) | str newest (1 to MAX_VERSION) | str link (0 to MAX_LINK)`.

use crate::message::CodecError;
use crate::request::{read_bool, read_string, read_u32, write_str};

/// The first byte of an offer frame.
pub const OFFER_TAG: u8 = 155;
pub const MAX_PLATFORM: usize = 16;
pub const MAX_VERSION: usize = 64;
pub const MAX_LINK: usize = 1024;

/// A newer version of the app than the one that asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    /// The version that asked may not be used any more.
    pub required: bool,
    pub newest: String,
    /// Where to get it: an https link, or empty when the server names none.
    pub link: String,
}

/// Encode the offer frame answering `AppUpdate` request `id`. `FieldLength` for text outside its range.
pub fn encode_offer(id: u32, offer: &Offer) -> Result<Vec<u8>, CodecError> {
    let mut out = vec![OFFER_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.push(u8::from(offer.required));
    write_str(&mut out, &offer.newest, 1, MAX_VERSION)?;
    write_str(&mut out, &offer.link, 0, MAX_LINK)?;
    Ok(out)
}

/// Decode exactly one offer frame: its request id and the offer. Errors in the order the bytes are read.
pub fn decode_offer(bytes: &[u8]) -> Result<(u32, Offer), CodecError> {
    match bytes.first() {
        None => return Err(CodecError::Truncated),
        Some(&OFFER_TAG) => {}
        Some(&other) => return Err(CodecError::BadKind(other)),
    }
    let mut pos = 1;
    let id = read_u32(bytes, &mut pos)?;
    let required = read_bool(bytes, &mut pos)?;
    let newest = read_string(bytes, &mut pos, 1, MAX_VERSION)?;
    let link = read_string(bytes, &mut pos, 0, MAX_LINK)?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, Offer { required, newest, link }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};

    #[test]
    fn the_question_and_the_offer_round_trip_and_partial_bytes_are_refused() -> Result<(), CodecError> {
        let ask = Request::AppUpdate { platform: "p".repeat(MAX_PLATFORM), version: "v".repeat(MAX_VERSION) };
        let bytes = encode_request(7, &ask)?;
        assert_eq!(decode_request(&bytes)?, (7, ask));
        for end in 0..bytes.len() {
            assert!(decode_request(&bytes[..end]).is_err());
        }
        let offer = Offer { required: true, newest: "2026.12.26".into(), link: "l".repeat(MAX_LINK) };
        let bytes = encode_offer(9, &offer)?;
        assert_eq!(decode_offer(&bytes)?, (9, offer));
        for end in 0..bytes.len() {
            assert!(decode_offer(&bytes[..end]).is_err());
        }
        let mut longer = bytes.clone();
        longer.push(0);
        assert_eq!(decode_offer(&longer), Err(CodecError::TrailingBytes));
        Ok(())
    }

    #[test]
    fn text_outside_its_range_is_refused_both_ways() {
        let ask =
            |platform: usize, version: usize| encode_request(1, &Request::AppUpdate { platform: "p".repeat(platform), version: "v".repeat(version) });
        for refused in [ask(0, 1), ask(MAX_PLATFORM + 1, 1), ask(1, 0), ask(1, MAX_VERSION + 1)] {
            assert_eq!(refused, Err(CodecError::FieldLength));
        }
        let offer = |newest: usize, link: usize| encode_offer(1, &Offer { required: false, newest: "v".repeat(newest), link: "l".repeat(link) });
        assert!(offer(1, 0).is_ok());
        for refused in [offer(0, 0), offer(MAX_VERSION + 1, 0), offer(1, MAX_LINK + 1)] {
            assert_eq!(refused, Err(CodecError::FieldLength));
        }
        let long = [&[OFFER_TAG, 0, 0, 0, 1, 0, 0, 65][..], &[b'v'; 65], &[0, 0]].concat();
        assert_eq!(decode_offer(&long), Err(CodecError::FieldLength));
    }
}
