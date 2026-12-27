//! The earlier versions of a message that was edited (task T479).
//!
//! Owns: the versions frame. Announced by `more::VERSIONS`. Used by the server's connection and by the client's session.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8):
//! - request `ListVersions` (`request::LIST_VERSIONS`, tag 77): `str room | u64 target | u32 before`. The versions of a
//!   message are numbered from 1, the words it was sent with. `before` 0 asks for the newest earlier ones, and another
//!   number for those below it. Answered `Ok { cursor }` with how many of the asked-for ones there are, and then one
//!   versions frame with the newest of them: `u8 tag (158) | u32 id | u32 first | u8 n | n × (u64 until_ms | str html)`.
//!   `first` is the number of the first in the frame, 0 when there is none; the others count down from it. `until_ms` is
//!   when the version was replaced, 0 when that is not known. The message as it is now is not among them.

use crate::message::CodecError;
use crate::push::MAX_HTML;
use crate::request::{read_array, read_string, read_u32, read_u64, write_str};

/// The first byte of a versions frame.
pub const VERSIONS_TAG: u8 = 158;
/// The most versions one frame carries: as many of the longest as fit in `frame::MAX_FRAME`.
pub const MAX_LISTED_VERSIONS: usize = 16;

/// What a message said before an edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EarlierVersion {
    /// When the edit replaced it (Unix milliseconds); `None` when that is not known.
    pub until_ms: Option<u64>,
    pub html: String,
}

/// The versions frame answering `ListVersions` request `id`. `FieldLength` for more than `MAX_LISTED_VERSIONS`, for words
/// longer than `MAX_HTML`, and for a `first` that does not leave every version a number.
pub fn encode_versions(id: u32, first: u32, versions: &[EarlierVersion]) -> Result<Vec<u8>, CodecError> {
    check(first, versions.len())?;
    let mut out = vec![VERSIONS_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&first.to_be_bytes());
    out.push(versions.len() as u8);
    for version in versions {
        out.extend_from_slice(&version.until_ms.unwrap_or(0).to_be_bytes());
        write_str(&mut out, &version.html, 0, MAX_HTML)?;
    }
    Ok(out)
}

/// Read exactly one versions frame: its request id, the number of its first version, and the versions.
pub fn decode_versions(bytes: &[u8]) -> Result<(u32, u32, Vec<EarlierVersion>), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != VERSIONS_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let (id, first) = (read_u32(bytes, &mut pos)?, read_u32(bytes, &mut pos)?);
    let [count] = read_array::<1>(bytes, &mut pos)?;
    check(first, usize::from(count))?;
    let mut versions = Vec::new();
    for _ in 0..count {
        let until_ms = Some(read_u64(bytes, &mut pos)?).filter(|ms| *ms != 0);
        versions.push(EarlierVersion { until_ms, html: read_string(bytes, &mut pos, 0, MAX_HTML)? });
    }
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, first, versions))
}

fn check(first: u32, count: usize) -> Result<(), CodecError> {
    let numbered = if count == 0 { first == 0 } else { u32::try_from(count).is_ok_and(|count| count <= first) };
    if numbered && count <= MAX_LISTED_VERSIONS { Ok(()) } else { Err(CodecError::FieldLength) }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::frame::MAX_FRAME;
    use crate::request::{Request, decode_request, encode_request};

    fn version(until_ms: Option<u64>, html: &str) -> EarlierVersion {
        EarlierVersion { until_ms, html: html.to_owned() }
    }

    #[test]
    fn the_request_and_the_frame_come_back_as_they_were() {
        let request = Request::ListVersions { room: "general".into(), target: 7, before: 3 };
        let bytes = encode_request(2, &request).unwrap();
        assert_eq!(decode_request(&bytes).unwrap(), (2, request));
        assert!((0..bytes.len()).all(|end| decode_request(&bytes[..end]).is_err()));

        let versions = vec![version(Some(9), "<p>second</p>"), version(None, "")];
        let bytes = encode_versions(4, 2, &versions).unwrap();
        assert_eq!(decode_versions(&bytes).unwrap(), (4, 2, versions));
        assert!((0..bytes.len()).all(|end| decode_versions(&bytes[..end]).is_err()));
        assert_eq!(decode_versions(&[&bytes[..], &[0]].concat()), Err(CodecError::TrailingBytes));
        assert_eq!(decode_versions(&encode_versions(4, 0, &[]).unwrap()).unwrap(), (4, 0, vec![]));
    }

    #[test]
    fn every_version_has_a_number_and_a_full_frame_fits() {
        assert!(encode_versions(1, 1, &[version(None, "a"), version(None, "b")]).is_err());
        assert!(encode_versions(1, 1, &[]).is_err());
        let mut bytes = encode_versions(1, 1, &[version(None, "a")]).unwrap();
        bytes[8] = 0;
        assert!(decode_versions(&bytes).is_err(), "a version with the number 0");
        let long = vec![version(None, &"x".repeat(MAX_HTML)); MAX_LISTED_VERSIONS];
        assert!(encode_versions(1, 16, &long).unwrap().len() <= MAX_FRAME);
        assert!(encode_versions(1, 17, &vec![version(None, ""); MAX_LISTED_VERSIONS + 1]).is_err());
    }
}
