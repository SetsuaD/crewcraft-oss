//! How the organization wants the app to look (task T653, REQUIREMENTS 2.19): its name, the theme and the colors to begin with,
//! and the theme files of its own. The server's operator keeps them as files; a person's app asks for them after it signed in.
//! Announced by `more::SERVER_LOOK`.
//!
//! Wire (integers big-endian; `str` is a `u16` length then that many bytes of UTF-8):
//! - request `ServerLook` (`request::SERVER_LOOK`, tag 136): `32 bytes`, the SHA-256 of the look the app has, or zeros.
//! - answered `Ok { cursor: 0 }` and then one frame: `u8 tag (205) | u32 id | u8 0` when the app has it already, or
//!   `u8 tag (205) | u32 id | u8 1 | 32 bytes SHA-256 of the look | look`.
//! - a look: `u8 colors (0 as the device, 1 light, 2 dark) | str organization (0 to MAX_ORGANIZATION) | str theme (0 to
//!   MAX_THEME_ID) | u8 n (0 to MAX_THEMES) | n × (u32 length (1 to MAX_THEME) | the theme file) | logo`. An empty name or theme
//!   is none. `theme` is one of the files or a theme every app has.
//! - a logo (task T655): `u32 length (0 to MAX_LOGO) | the PNG file`, and nothing of a file is none. See [`logo_size`].
//!
//! An administrator sets all of it from the app (task T654): `administration` has the request and the answer, whose parts are
//! here, in the order of [`LookAct`] and [`LookNow`]:
//! - what to do: `u8 0` read; `1` the settings `u8 colors | str organization | str theme`, as above; `2` a theme file to add, or
//!   to put in place of the one with its id: `u32 length | file | groups`; `3` who may use a theme: `str theme | groups`; `4`
//!   remove a theme: `str theme`; `5` a logo, as above, or none. Groups are `u8 n (0 to MAX_GROUPS) | n × str`, and none is everybody.
//! - how it is now: the settings, then `u8 n | n × (str id | str name | str version | groups)`, then the names of all groups of
//!   people there are: `u16 n (0 to people_groups::MAX_GROUPS) | n × str`, then the logo.
//!
//! Only the files a person may use are sent to them. What a theme file says is `crewcraft-theme`'s.

use crate::mention::MAX_NAME;
use crate::message::CodecError;
use crate::people_groups;
use crate::request::{read_array, read_string, read_u32, write_str};

/// The first byte of the frame.
pub const SERVER_LOOK_TAG: u8 = 205;
/// The most theme files a server hands out.
pub const MAX_THEMES: usize = 8;
/// The largest theme file, in bytes.
pub const MAX_THEME: usize = 64 * 1024;
/// The largest logo, in bytes.
pub const MAX_LOGO: usize = 64 * 1024;
/// The widest logo, in pixels: four times as wide as it is high.
pub const MAX_LOGO_WIDTH: u32 = 640;
pub const MAX_LOGO_HEIGHT: u32 = 160;
/// The longest name of an organization, in bytes: 64 characters of any script.
pub const MAX_ORGANIZATION: usize = 256;
/// The longest id of a theme, in bytes.
pub const MAX_THEME_ID: usize = 64;

/// The SHA-256 of an encoded look.
pub type LookHash = [u8; 32];

/// What an answer brings: nothing when the app has the look already, or the hash the server gives and the encoded look.
pub type Brought = Option<(LookHash, Vec<u8>)>;

/// The most groups of people a theme is for.
pub const MAX_GROUPS: usize = 20;
/// The longest name of a theme, in bytes: 64 characters of any script.
const MAX_THEME_NAME: usize = 256;
const MAX_VERSION: usize = 32;

/// How wide and high the PNG picture `file` is, as its first chunk says; `None` for any other file.
pub fn logo_size(file: &[u8]) -> Option<(u32, u32)> {
    let sizes = file.strip_prefix(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR")?;
    let mut pos = 0;
    Some((read_u32(sizes, &mut pos).ok()?, read_u32(sizes, &mut pos).ok()?))
}

/// Whether `file` can be a logo: a PNG picture that is not too large. Whether the rest of it is whole is seen where it is drawn.
pub fn is_logo(file: &[u8]) -> bool {
    let fits = |(width, height)| (1..=MAX_LOGO_WIDTH).contains(&width) && (1..=MAX_LOGO_HEIGHT).contains(&height);
    file.len() <= MAX_LOGO && logo_size(file).is_some_and(fits)
}

/// Light, dark, or as the device is set.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Colors {
    #[default]
    AsDevice,
    Light,
    Dark,
}

impl Colors {
    fn code(self) -> u8 {
        match self {
            Self::AsDevice => 0,
            Self::Light => 1,
            Self::Dark => 2,
        }
    }

    fn read(bytes: &[u8], pos: &mut usize) -> Result<Self, CodecError> {
        match read_array(bytes, pos)? {
            [0] => Ok(Self::AsDevice),
            [1] => Ok(Self::Light),
            [2] => Ok(Self::Dark),
            [other] => Err(CodecError::BadKind(other)),
        }
    }
}

/// What an administrator sets for everybody.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LookSettings {
    pub colors: Colors,
    pub organization: Option<String>,
    /// The id of the theme to begin with.
    pub theme: Option<String>,
}

impl LookSettings {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), CodecError> {
        out.push(self.colors.code());
        write_str(out, self.organization.as_deref().unwrap_or_default(), 0, MAX_ORGANIZATION)?;
        write_str(out, self.theme.as_deref().unwrap_or_default(), 0, MAX_THEME_ID)
    }

    fn read(bytes: &[u8], pos: &mut usize) -> Result<Self, CodecError> {
        Ok(Self {
            colors: Colors::read(bytes, pos)?,
            organization: Some(read_string(bytes, pos, 0, MAX_ORGANIZATION)?).filter(|name| !name.is_empty()),
            theme: Some(read_string(bytes, pos, 0, MAX_THEME_ID)?).filter(|id| !id.is_empty()),
        })
    }
}

/// What an administrator does to the look of a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LookAct {
    /// Say how it is.
    Read,
    Set(LookSettings),
    /// Add the theme of this file, or put it in place of the one with its id, for these groups of people or for everybody.
    Add {
        file: Vec<u8>,
        groups: Vec<String>,
    },
    /// The theme with this id is for these groups, or for everybody.
    For {
        theme: String,
        groups: Vec<String>,
    },
    Remove {
        theme: String,
    },
    /// This PNG file is the logo, or there is none.
    Logo(Option<Vec<u8>>),
}

/// A theme of the server's own, as an administrator reads of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedTheme {
    pub id: String,
    pub name: String,
    pub version: String,
    /// Who may use it: the people of these groups, or everybody when there are none.
    pub groups: Vec<String>,
}

/// How a server wants the apps to look now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LookNow {
    pub settings: LookSettings,
    pub themes: Vec<ListedTheme>,
    /// The names of the server's groups of people, for choosing some.
    pub groups: Vec<String>,
    pub logo: Option<Vec<u8>>,
}

fn write_groups(out: &mut Vec<u8>, groups: &[String]) -> Result<(), CodecError> {
    out.push(u8::try_from(groups.len()).ok().filter(|n| usize::from(*n) <= MAX_GROUPS).ok_or(CodecError::FieldLength)?);
    groups.iter().try_for_each(|group| write_str(out, group, 1, MAX_NAME))
}

fn read_groups(bytes: &[u8], pos: &mut usize) -> Result<Vec<String>, CodecError> {
    let [count] = read_array(bytes, pos)?;
    if usize::from(count) > MAX_GROUPS {
        return Err(CodecError::FieldLength);
    }
    (0..count).map(|_| read_string(bytes, pos, 1, MAX_NAME)).collect()
}

fn write_file(out: &mut Vec<u8>, file: &[u8]) -> Result<(), CodecError> {
    if !is_size(file.len()) {
        return Err(CodecError::FieldLength);
    }
    write_bytes(out, file, MAX_THEME)
}

fn write_logo(out: &mut Vec<u8>, logo: Option<&Vec<u8>>) -> Result<(), CodecError> {
    if logo.is_some_and(Vec::is_empty) {
        return Err(CodecError::FieldLength);
    }
    write_bytes(out, logo.map_or(&[], Vec::as_slice), MAX_LOGO)
}

fn write_bytes(out: &mut Vec<u8>, file: &[u8], most: usize) -> Result<(), CodecError> {
    let length = u32::try_from(file.len()).ok().filter(|_| file.len() <= most).ok_or(CodecError::FieldLength)?;
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(file);
    Ok(())
}

fn read_file(bytes: &[u8], pos: &mut usize) -> Result<Vec<u8>, CodecError> {
    Some(read_bytes(bytes, pos, MAX_THEME)?).filter(|file| !file.is_empty()).ok_or(CodecError::FieldLength)
}

fn read_logo(bytes: &[u8], pos: &mut usize) -> Result<Option<Vec<u8>>, CodecError> {
    Ok(Some(read_bytes(bytes, pos, MAX_LOGO)?).filter(|file| !file.is_empty()))
}

fn read_bytes(bytes: &[u8], pos: &mut usize, most: usize) -> Result<Vec<u8>, CodecError> {
    let length = read_u32(bytes, pos)? as usize;
    if length > most {
        return Err(CodecError::FieldLength);
    }
    let file = bytes.get(*pos..*pos + length).ok_or(CodecError::Truncated)?;
    *pos += length;
    Ok(file.to_vec())
}

pub(crate) fn write_look_act(out: &mut Vec<u8>, act: &LookAct) -> Result<(), CodecError> {
    match act {
        LookAct::Read => out.push(0),
        LookAct::Set(settings) => {
            out.push(1);
            settings.write(out)?;
        }
        LookAct::Add { file, groups } => {
            out.push(2);
            write_file(out, file)?;
            write_groups(out, groups)?;
        }
        LookAct::For { theme, groups } => {
            out.push(3);
            write_str(out, theme, 1, MAX_THEME_ID)?;
            write_groups(out, groups)?;
        }
        LookAct::Remove { theme } => {
            out.push(4);
            write_str(out, theme, 1, MAX_THEME_ID)?;
        }
        LookAct::Logo(logo) => {
            out.push(5);
            write_logo(out, logo.as_ref())?;
        }
    }
    Ok(())
}

pub(crate) fn read_look_act(bytes: &[u8], pos: &mut usize) -> Result<LookAct, CodecError> {
    Ok(match read_array(bytes, pos)? {
        [0] => LookAct::Read,
        [1] => LookAct::Set(LookSettings::read(bytes, pos)?),
        [2] => LookAct::Add { file: read_file(bytes, pos)?, groups: read_groups(bytes, pos)? },
        [3] => LookAct::For { theme: read_string(bytes, pos, 1, MAX_THEME_ID)?, groups: read_groups(bytes, pos)? },
        [4] => LookAct::Remove { theme: read_string(bytes, pos, 1, MAX_THEME_ID)? },
        [5] => LookAct::Logo(read_logo(bytes, pos)?),
        [other] => return Err(CodecError::BadKind(other)),
    })
}

pub(crate) fn write_look_now(out: &mut Vec<u8>, now: &LookNow) -> Result<(), CodecError> {
    now.settings.write(out)?;
    out.push(u8::try_from(now.themes.len()).ok().filter(|n| usize::from(*n) <= MAX_THEMES).ok_or(CodecError::FieldLength)?);
    for theme in &now.themes {
        write_str(out, &theme.id, 1, MAX_THEME_ID)?;
        write_str(out, &theme.name, 1, MAX_THEME_NAME)?;
        write_str(out, &theme.version, 1, MAX_VERSION)?;
        write_groups(out, &theme.groups)?;
    }
    let count = u16::try_from(now.groups.len()).ok().filter(|_| now.groups.len() <= people_groups::MAX_GROUPS).ok_or(CodecError::FieldLength)?;
    out.extend_from_slice(&count.to_be_bytes());
    now.groups.iter().try_for_each(|group| write_str(out, group, 1, MAX_NAME))?;
    write_logo(out, now.logo.as_ref())
}

pub(crate) fn read_look_now(bytes: &[u8], pos: &mut usize) -> Result<LookNow, CodecError> {
    let settings = LookSettings::read(bytes, pos)?;
    let [count] = read_array(bytes, pos)?;
    if usize::from(count) > MAX_THEMES {
        return Err(CodecError::FieldLength);
    }
    let mut themes = Vec::with_capacity(count.into());
    for _ in 0..count {
        themes.push(ListedTheme {
            id: read_string(bytes, pos, 1, MAX_THEME_ID)?,
            name: read_string(bytes, pos, 1, MAX_THEME_NAME)?,
            version: read_string(bytes, pos, 1, MAX_VERSION)?,
            groups: read_groups(bytes, pos)?,
        });
    }
    let count = u16::from_be_bytes(read_array(bytes, pos)?);
    if usize::from(count) > people_groups::MAX_GROUPS {
        return Err(CodecError::FieldLength);
    }
    let groups = (0..count).map(|_| read_string(bytes, pos, 1, MAX_NAME)).collect::<Result<_, _>>()?;
    Ok(LookNow { settings, themes, groups, logo: read_logo(bytes, pos)? })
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
    /// The organization's logo, a PNG file that may not be whole.
    pub logo: Option<Vec<u8>>,
}

impl ServerLook {
    pub fn encode(&self) -> Result<Vec<u8>, CodecError> {
        let mut out = vec![self.colors.code()];
        write_str(&mut out, self.organization.as_deref().unwrap_or_default(), 0, MAX_ORGANIZATION)?;
        write_str(&mut out, self.theme.as_deref().unwrap_or_default(), 0, MAX_THEME_ID)?;
        out.push(u8::try_from(self.themes.len()).ok().filter(|n| usize::from(*n) <= MAX_THEMES).ok_or(CodecError::FieldLength)?);
        for theme in &self.themes {
            write_file(&mut out, theme)?;
        }
        write_logo(&mut out, self.logo.as_ref())?;
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        let mut pos = 0;
        let colors = Colors::read(bytes, &mut pos)?;
        let organization = Some(read_string(bytes, &mut pos, 0, MAX_ORGANIZATION)?).filter(|name| !name.is_empty());
        let theme = Some(read_string(bytes, &mut pos, 0, MAX_THEME_ID)?).filter(|id| !id.is_empty());
        let [count] = read_array(bytes, &mut pos)?;
        if usize::from(count) > MAX_THEMES {
            return Err(CodecError::FieldLength);
        }
        let mut themes = Vec::with_capacity(count.into());
        for _ in 0..count {
            themes.push(read_file(bytes, &mut pos)?);
        }
        let logo = read_logo(bytes, &mut pos)?;
        if pos == bytes.len() { Ok(Self { colors, organization, theme, themes, logo }) } else { Err(CodecError::TrailingBytes) }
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
            logo: Some(vec![7; MAX_LOGO]),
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
        for refused in [vec![7; MAX_LOGO + 1], Vec::new()] {
            assert_eq!(ServerLook { logo: Some(refused), ..ServerLook::default() }.encode(), Err(CodecError::FieldLength));
        }
        let small = ServerLook { organization: Some("Example Org".to_owned()), themes: vec![vec![1, 2], vec![3]], ..largest.clone() };
        let small = ServerLook { logo: Some(vec![4, 5]), ..small };
        let bytes = small.encode()?;
        assert_eq!(ServerLook::decode(&bytes)?, small);
        assert!((0..bytes.len()).all(|end| ServerLook::decode(&bytes[..end]).is_err()));
        assert!(ServerLook::decode(&[bytes, vec![0]].concat()).is_err());
        Ok(())
    }

    #[test]
    fn a_picture_of_another_format_or_a_larger_one_is_no_logo() {
        let png =
            |width: u32, height: u32| [b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".as_slice(), &width.to_be_bytes(), &height.to_be_bytes(), &[8; 9]].concat();
        assert_eq!(logo_size(&png(320, 80)), Some((320, 80)));
        assert!(is_logo(&png(MAX_LOGO_WIDTH, MAX_LOGO_HEIGHT)));
        assert!(!is_logo(&[png(320, 80), vec![0; MAX_LOGO]].concat()));
        for other in [png(MAX_LOGO_WIDTH + 1, 80), png(320, MAX_LOGO_HEIGHT + 1), png(0, 80), png(320, 80)[..20].to_vec(), b"GIF89a".to_vec()] {
            assert!(!is_logo(&other));
        }
    }
}
