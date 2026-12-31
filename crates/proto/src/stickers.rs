//! Stickers (task T641): pictures with a name that everybody with an account can put in a message.
//!
//! Owns: the fields of request `Stickers`, the frame that lists them, what a name may be, and the limits. Announced by
//! `more::STICKERS`. Used by the server's connection and by the client's session.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8):
//! - request `Stickers` (`request::STICKERS`, tag 133): `u8 1` lists them; `u8 2 | 16 file | str name` makes one
//!   from a picture in a message or library the person can read; `u8 3 | 16 sticker` takes one away.
//! - A list is answered `Ok { cursor: n }` and the frame `u8 tag (200) | u32 id | u16 n | n × (16 file |
//!   str name | u8 kind | str by | u32 size | u32 width | u32 height | u8 may_remove)`, by name. The others are answered `Ok`.
//!
//! A sticker's `file` is read with `Download`, and put in a message with `library::Ask::Take`, as any file they can read.

use crate::message::CodecError;
use crate::request::{MAX_AUTHOR, read_array, read_string, read_u32, write_str};

/// The first byte of the frame.
pub const STICKERS_TAG: u8 = 200;
/// The most a server has.
pub const MAX_STICKERS: usize = 500;
/// The most one person adds.
pub const MAX_EACH: usize = 100;
/// The most bytes of one.
pub const MAX_STICKER: u64 = 2 * 1024 * 1024;
/// The most bytes of a name.
pub const MAX_STICKER_NAME: usize = 64;

/// What a `Stickers` request asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StickerAsk {
    List,
    Add { file: [u8; 16], name: String },
    Remove { file: [u8; 16] },
}

/// What kind of picture one is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Png = 1,
    Jpeg = 2,
    Gif = 3,
    WebP = 4,
}

impl Kind {
    pub fn from_number(number: u8) -> Option<Self> {
        [Self::Png, Self::Jpeg, Self::Gif, Self::WebP].into_iter().find(|kind| *kind as u8 == number)
    }

    /// The kind of the picture that starts with `bytes`.
    pub fn of(bytes: &[u8]) -> Option<Self> {
        match bytes {
            [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => Some(Self::Png),
            [0xff, 0xd8, 0xff, ..] => Some(Self::Jpeg),
            [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some(Self::Gif),
            [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some(Self::WebP),
            _ => None,
        }
    }

    fn ending(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Gif => "gif",
            Self::WebP => "webp",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sticker {
    pub file: [u8; 16],
    pub name: String,
    pub kind: Kind,
    /// Who added it.
    pub by: String,
    pub size: u32,
    pub width: u32,
    pub height: u32,
    /// Whether the person it is listed for may take it away.
    pub may_remove: bool,
}

impl Sticker {
    /// What its file is called in a message.
    pub fn file_name(&self) -> String {
        format!("{}.{}", self.name, self.kind.ending())
    }
}

/// The name for a sticker that somebody wrote as `text`: `None` when it cannot be one. It becomes the name of a file.
pub fn name_of(text: &str) -> Option<&str> {
    let name = text.trim();
    let fits = !name.is_empty() && name.len() <= MAX_STICKER_NAME && !name.starts_with('.');
    (fits && !name.chars().any(|c| c.is_control() || "/\\:*?\"<>|".contains(c))).then_some(name)
}

pub(crate) fn write_ask(out: &mut Vec<u8>, ask: &StickerAsk) -> Result<(), CodecError> {
    match ask {
        StickerAsk::List => out.push(1),
        StickerAsk::Add { file, name } => {
            out.push(2);
            out.extend_from_slice(file);
            write_str(out, name, 1, MAX_STICKER_NAME)?;
        }
        StickerAsk::Remove { file } => {
            out.push(3);
            out.extend_from_slice(file);
        }
    }
    Ok(())
}

pub(crate) fn read_ask(bytes: &[u8], pos: &mut usize) -> Result<StickerAsk, CodecError> {
    match read_array(bytes, pos)? {
        [1] => Ok(StickerAsk::List),
        [2] => Ok(StickerAsk::Add { file: read_array(bytes, pos)?, name: read_string(bytes, pos, 1, MAX_STICKER_NAME)? }),
        [3] => Ok(StickerAsk::Remove { file: read_array(bytes, pos)? }),
        [other] => Err(CodecError::BadKind(other)),
    }
}

/// The frame answering `Stickers` request `id`.
pub fn encode_stickers(id: u32, stickers: &[Sticker]) -> Result<Vec<u8>, CodecError> {
    if stickers.len() > MAX_STICKERS {
        return Err(CodecError::FieldLength);
    }
    let mut out = vec![STICKERS_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&(stickers.len() as u16).to_be_bytes());
    for sticker in stickers {
        out.extend_from_slice(&sticker.file);
        write_str(&mut out, &sticker.name, 1, MAX_STICKER_NAME)?;
        out.push(sticker.kind as u8);
        write_str(&mut out, &sticker.by, 1, MAX_AUTHOR)?;
        for number in [sticker.size, sticker.width, sticker.height] {
            out.extend_from_slice(&number.to_be_bytes());
        }
        out.push(u8::from(sticker.may_remove));
    }
    Ok(out)
}

/// Read the frame: the request it answers, and the stickers.
pub fn decode_stickers(bytes: &[u8]) -> Result<(u32, Vec<Sticker>), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != STICKERS_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let count = usize::from(u16::from_be_bytes(read_array(bytes, &mut pos)?));
    if count > MAX_STICKERS {
        return Err(CodecError::FieldLength);
    }
    let sticker = |_| {
        let file = read_array(bytes, &mut pos)?;
        let name = read_string(bytes, &mut pos, 1, MAX_STICKER_NAME)?;
        let [kind] = read_array(bytes, &mut pos)?;
        Ok(Sticker {
            file,
            name,
            kind: Kind::from_number(kind).ok_or(CodecError::BadKind(kind))?,
            by: read_string(bytes, &mut pos, 1, MAX_AUTHOR)?,
            size: read_u32(bytes, &mut pos)?,
            width: read_u32(bytes, &mut pos)?,
            height: read_u32(bytes, &mut pos)?,
            may_remove: match read_array(bytes, &mut pos)? {
                [0] => false,
                [1] => true,
                [other] => return Err(CodecError::BadKind(other)),
            },
        })
    };
    let stickers = (0..count).map(sticker).collect::<Result<_, CodecError>>()?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, stickers))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};

    #[test]
    fn asks_and_answers_read_back_whole_and_never_cut_short() {
        for ask in [StickerAsk::List, StickerAsk::Add { file: [3; 16], name: "Well done".into() }, StickerAsk::Remove { file: [4; 16] }] {
            let request = Request::Stickers(ask);
            let bytes = encode_request(5, &request).unwrap();
            assert_eq!(decode_request(&bytes), Ok((5, request)));
            assert!((0..bytes.len()).all(|end| decode_request(&bytes[..end]).is_err()));
        }
        let one = |name: &str, kind| Sticker {
            file: [1; 16],
            name: name.into(),
            kind,
            by: "bo@example.org".into(),
            size: 2,
            width: 3,
            height: 4,
            may_remove: kind == Kind::Gif,
        };
        let all = vec![one("Party", Kind::Gif), one("Thanks", Kind::WebP)];
        for stickers in [all, Vec::new()] {
            let frame = encode_stickers(9, &stickers).unwrap();
            assert_eq!(decode_stickers(&frame), Ok((9, stickers)));
            assert!((0..frame.len()).all(|end| decode_stickers(&frame[..end]).is_err()));
            assert!(decode_stickers(&[frame, vec![0]].concat()).is_err());
        }
    }

    #[test]
    fn a_name_is_one_a_file_can_have_on_every_computer() {
        assert_eq!(name_of("  Well done! "), Some("Well done!"));
        assert_eq!(name_of("Grüße 🎉"), Some("Grüße 🎉"));
        for bad in ["", "  ", "a/b", "a\\b", "..", ".hidden", "a\nb", "what?", "C:x", &"a".repeat(MAX_STICKER_NAME + 1)] {
            assert_eq!(name_of(bad), None, "{bad:?}");
        }
    }
}
