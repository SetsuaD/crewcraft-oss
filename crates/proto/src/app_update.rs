//! Which version of the app the server has for this device (task T413a, docs/REQUIREMENTS.md 2.21): a signed-in app
//! says what it is and learns whether a newer version exists, and whether its own may still be used. Announced by
//! `request::FEATURE_APP_UPDATE`.
//!
//! Wire (integers big-endian; `str` is a `u16` length then that many bytes of UTF-8):
//! - request `AppUpdate` (`request::APP_UPDATE`, tag 69): `str platform (1 to MAX_PLATFORM) | str version (1 to
//!   MAX_VERSION)`. Answered `Ok { cursor: 0 }` when there is nothing newer, or `Ok { cursor: 1 }` and then one offer
//!   frame: `u8 tag (155) | u32 id | u8 required (0 or 1) | str newest (1 to MAX_VERSION) | str link (0 to MAX_LINK)`.
//! - request `AppPackage` (`request::APP_PACKAGE`, tag 129; task T598, announced by `more::APP_PACKAGES`): `u8 piece (0
//!   manifest, 1 its signature, 2 package) | str platform (1 to MAX_PLATFORM) | str version (1 to MAX_VERSION) | u64 offset |
//!   u32 length (1 to request::MAX_CHUNK)`. Answered as `Download` is: `Ok { cursor: n }` and one bytes frame of `n` bytes,
//!   fewer than `length` only at the end; `n` is 0 from the end on. A server that has none refuses it (`E_NO_SUCH_FILE`).

use crate::message::CodecError;
use crate::request::{MAX_CHUNK, read_bool, read_string, read_u32, read_u64, write_str};

/// The first byte of an offer frame.
pub const OFFER_TAG: u8 = 155;
pub const MAX_PLATFORM: usize = 16;
pub const MAX_VERSION: usize = 64;
pub const MAX_LINK: usize = 1024;

/// What there is of a release of the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Piece {
    /// The signed list of its packages (`crewcraft-update`).
    Manifest,
    Signature,
    /// The package for the platform.
    Package,
}

/// Some bytes of one piece of `version`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackagePart {
    pub piece: Piece,
    /// The platform as a release names it, such as `windows-x64`.
    pub platform: String,
    pub version: String,
    pub offset: u64,
    pub length: u32,
}

/// Write the fields of request `AppPackage` after its id. `FieldLength` for one outside its range.
pub fn write_part(out: &mut Vec<u8>, part: &PackagePart) -> Result<(), CodecError> {
    if part.length == 0 || part.length as usize > MAX_CHUNK {
        return Err(CodecError::FieldLength);
    }
    out.push(match part.piece {
        Piece::Manifest => 0,
        Piece::Signature => 1,
        Piece::Package => 2,
    });
    write_str(out, &part.platform, 1, MAX_PLATFORM)?;
    write_str(out, &part.version, 1, MAX_VERSION)?;
    out.extend_from_slice(&part.offset.to_be_bytes());
    out.extend_from_slice(&part.length.to_be_bytes());
    Ok(())
}

/// Read the fields of request `AppPackage`, in the order of their bytes.
pub fn read_part(bytes: &[u8], pos: &mut usize) -> Result<PackagePart, CodecError> {
    let kind = *bytes.get(*pos).ok_or(CodecError::Truncated)?;
    *pos += 1;
    let piece = match kind {
        0 => Piece::Manifest,
        1 => Piece::Signature,
        2 => Piece::Package,
        other => return Err(CodecError::BadKind(other)),
    };
    let platform = read_string(bytes, pos, 1, MAX_PLATFORM)?;
    let version = read_string(bytes, pos, 1, MAX_VERSION)?;
    let offset = read_u64(bytes, pos)?;
    let length = read_u32(bytes, pos)?;
    if length == 0 || length as usize > MAX_CHUNK {
        return Err(CodecError::FieldLength);
    }
    Ok(PackagePart { piece, platform, version, offset, length })
}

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
    fn a_question_for_a_part_round_trips_and_a_wrong_one_is_refused_both_ways() -> Result<(), CodecError> {
        let part = |piece, length| {
            let (platform, version) = ("p".repeat(MAX_PLATFORM), "v".repeat(MAX_VERSION));
            Request::AppPackage(PackagePart { piece, platform, version, offset: u64::MAX, length })
        };
        for piece in [Piece::Manifest, Piece::Signature, Piece::Package] {
            let ask = part(piece, MAX_CHUNK as u32);
            let bytes = encode_request(7, &ask)?;
            assert_eq!(decode_request(&bytes)?, (7, ask));
            for end in 0..bytes.len() {
                assert!(decode_request(&bytes[..end]).is_err());
            }
        }
        let mut bytes = encode_request(7, &part(Piece::Package, 1))?;
        for length in [0, MAX_CHUNK as u32 + 1] {
            assert_eq!(encode_request(7, &part(Piece::Package, length)), Err(CodecError::FieldLength));
            let end = bytes.len() - 4;
            bytes[end..].copy_from_slice(&length.to_be_bytes());
            assert_eq!(decode_request(&bytes), Err(CodecError::FieldLength));
        }
        bytes[5] = 3;
        assert_eq!(decode_request(&bytes), Err(CodecError::BadKind(3)));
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
