//! How the organization wants the app to look (task T653, REQUIREMENTS 2.19): its name, the theme and the colors to begin with,
//! and the theme files of its own. The server's operator keeps them as files; a person's app asks for them after it signed in.
//! Announced by `more::SERVER_LOOK`.
//!
//! Wire (integers big-endian; `str` is a `u16` length then that many bytes of UTF-8):
//! - request `ServerLook` (`request::SERVER_LOOK`, tag 136): `32 bytes`, the SHA-256 of the look the app has, or zeros.
//! - answered `Ok { cursor: 0 }` and then one frame: `u8 tag (205) | u32 id | u8 0` when the app has it already, or
//!   `u8 tag (205) | u32 id | u8 1 | 32 bytes SHA-256 of the look | look`.
//! - a look: `u8 colors (0 as the device, 1 light, 2 dark) | str organization (0 to MAX_ORGANIZATION) | str theme (0 to
//!   MAX_THEME_ID) | u8 n (0 to MAX_THEMES) | n × (u32 length (1 to MAX_THEME) | the theme file)`. An empty name or theme is
//!   none. `theme` is one of the files or a theme every app has.
//!
//! Only the files a person may use are sent to them. What a theme file says is `crewcraft-theme`'s.

use crate::message::CodecError;
use crate::request::{read_array, read_string, read_u32, write_str};

/// The first byte of the frame.
pub const SERVER_LOOK_TAG: u8 = 205;
/// The most theme files a server hands out.
pub const MAX_THEMES: usize = 8;
/// The largest theme file, in bytes.
pub const MAX_THEME: usize = 64 * 1024;
/// The longest name of an organization, in bytes: 64 characters of any script.
pub const MAX_ORGANIZATION: usize = 256;
/// The longest id of a theme, in bytes.
pub const MAX_THEME_ID: usize = 64;

/// The SHA-256 of an encoded look.
pub type LookHash = [u8; 32];

/// What an answer brings: nothing when the app has the look already, or the hash the server gives and the encoded look.
pub type Brought = Option<(LookHash, Vec<u8>)>;

/// Light, dark, or as the device is set.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Colors {
    #[default]
    AsDevice,
    Light,
    Dark,
}

/// How the organization wants the app to look. Empty when it says nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerLook {
    pub colors: Colors,
    pub organization: Option<String>,
    /// The id of the theme to begin with.
    pub theme: Option<String>,
    /// Theme files, as they are on the server.
    pub themes: Vec<Vec<u8>>,
}

impl ServerLook {
    pub fn encode(&self) -> Result<Vec<u8>, CodecError> {
        let mut out = vec![match self.colors {
            Colors::AsDevice => 0,
            Colors::Light => 1,
            Colors::Dark => 2,
        }];
        write_str(&mut out, self.organization.as_deref().unwrap_or_default(), 0, MAX_ORGANIZATION)?;
        write_str(&mut out, self.theme.as_deref().unwrap_or_default(), 0, MAX_THEME_ID)?;
        out.push(u8::try_from(self.themes.len()).ok().filter(|n| usize::from(*n) <= MAX_THEMES).ok_or(CodecError::FieldLength)?);
        for theme in &self.themes {
            let length = u32::try_from(theme.len()).ok().filter(|_| is_size(theme.len())).ok_or(CodecError::FieldLength)?;
            out.extend_from_slice(&length.to_be_bytes());
            out.extend_from_slice(theme);
        }
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        let mut pos = 0;
        let [colors] = read_array(bytes, &mut pos)?;
        let colors = match colors {
            0 => Colors::AsDevice,
            1 => Colors::Light,
            2 => Colors::Dark,
            other => return Err(CodecError::BadKind(other)),
        };
        let organization = Some(read_string(bytes, &mut pos, 0, MAX_ORGANIZATION)?).filter(|name| !name.is_empty());
        let theme = Some(read_string(bytes, &mut pos, 0, MAX_THEME_ID)?).filter(|id| !id.is_empty());
        let [count] = read_array(bytes, &mut pos)?;
        if usize::from(count) > MAX_THEMES {
            return Err(CodecError::FieldLength);
        }
        let mut themes = Vec::with_capacity(count.into());
        for _ in 0..count {
            let length = read_u32(bytes, &mut pos)? as usize;
            if !is_size(length) {
                return Err(CodecError::FieldLength);
            }
            let file = bytes.get(pos..pos + length).ok_or(CodecError::Truncated)?;
            themes.push(file.to_vec());
            pos += length;
        }
        if pos == bytes.len() { Ok(Self { colors, organization, theme, themes }) } else { Err(CodecError::TrailingBytes) }
    }
}

fn is_size(length: usize) -> bool {
    (1..=MAX_THEME).contains(&length)
}

/// The frame that answers request `id`: the encoded `look` with its hash, or that the app has it already.
pub fn encode_answer(id: u32, look: Option<(&LookHash, &[u8])>) -> Vec<u8> {
    let mut out = vec![SERVER_LOOK_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.push(look.is_some().into());
    if let Some((hash, look)) = look {
        out.extend_from_slice(hash);
        out.extend_from_slice(look);
    }
    out
}

/// The id of a frame, and what it brings. The look itself is not read here.
pub fn decode_answer(bytes: &[u8]) -> Result<(u32, Brought), CodecError> {
    let mut pos = 0;
    let [tag] = read_array(bytes, &mut pos)?;
    if tag != SERVER_LOOK_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    match read_array(bytes, &mut pos)? {
        [0] if pos == bytes.len() => Ok((id, None)),
        [0] => Err(CodecError::TrailingBytes),
        [1] => {
            let hash = read_array(bytes, &mut pos)?;
            Ok((id, Some((hash, bytes[pos..].to_vec()))))
        }
        [other] => Err(CodecError::BadKind(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame;

    #[test]
    fn the_largest_look_fits_a_frame_and_a_larger_or_damaged_one_is_refused() -> Result<(), CodecError> {
        let largest = ServerLook {
            colors: Colors::Dark,
            organization: Some("o".repeat(MAX_ORGANIZATION)),
            theme: Some("t".repeat(MAX_THEME_ID)),
            themes: vec![vec![7; MAX_THEME]; MAX_THEMES],
        };
        let look = largest.encode()?;
        let frame = encode_answer(9, Some((&[3; 32], &look)));
        assert!(frame::encode(&frame).is_ok());
        let (id, brought) = decode_answer(&frame)?;
        assert_eq!((id, brought), (9, Some(([3; 32], look))));
        assert_eq!(decode_answer(&encode_answer(9, None))?, (9, None));

        for refused in [vec![vec![7; MAX_THEME + 1]], vec![Vec::new()], vec![vec![7]; MAX_THEMES + 1]] {
            assert_eq!(ServerLook { themes: refused, ..ServerLook::default() }.encode(), Err(CodecError::FieldLength));
        }
        let small = ServerLook { organization: Some("Example Org".to_owned()), themes: vec![vec![1, 2], vec![3]], ..ServerLook::default() };
        let bytes = small.encode()?;
        assert_eq!(ServerLook::decode(&bytes)?, small);
        assert!((0..bytes.len()).all(|end| ServerLook::decode(&bytes[..end]).is_err()));
        assert!(ServerLook::decode(&[bytes, vec![0]].concat()).is_err());
        Ok(())
    }
}
