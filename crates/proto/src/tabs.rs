//! The tabs of a room (task T645): a web page, a document of the room's library, or notes that the room writes together.
//!
//! Owns: the fields of request `Tabs`, the frame that lists them, what a name and an address may be, and the limits.
//! Announced by `more::TABS`. Used by the server's connection and journal, and by the client's session.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8):
//! - request `Tabs` (`request::TABS`, tag 134): `str room`, then what is asked:
//!   - `u8 1`: list them. Answered `Ok { cursor: n }` and one tabs frame.
//!   - `u8 2 | str name | target`: add one, at the end. Answered `Ok { cursor: tab }`.
//!   - `u8 3 | u32 tab | str name`: rename it.
//!   - `u8 4 | u32 tab | u8 place`: put it at this place, 0 for the first; past the end is the end.
//!   - `u8 5 | u32 tab`: remove it, and with it the notes it has.
//!   - `u8 6 | u32 tab | u64 known`: read its notes, as `meeting_notes` kind 1 does, with the same frame (187).
//!   - `u8 7 | u32 tab | u64 version | str text`: save its notes, as `meeting_notes` kind 2 does.
//! - target: `u8 1 | str address`, `u8 2 | u32 entry` (a document of the library), or `u8 3` (notes).
//! - tabs frame: `u8 tag (201) | u32 id | u8 may_change | u8 n | n × (u32 tab | str name | str by | u8 kind | fields)`, in
//!   their order. The fields: of a page (1) `str address`; of a document (2) `u32 entry | u8 there`, and with 1 `u32 folder |
//!   16 file | u64 size | str name`; of notes (3) none.
//!
//! A change puts a line in the room, by which everybody learns of it, but not one of the order or of the notes.

use crate::message::{CodecError, MAX_BODY};
use crate::request::{MAX_AUTHOR, MAX_FILE_NAME, read_array, read_string, read_u32, read_u64, write_str};

/// The first byte of the frame.
pub const TABS_TAG: u8 = 201;
/// The most a room has.
pub const MAX_TABS: usize = 20;
/// The most bytes of a name.
pub const MAX_TAB_NAME: usize = 64;
/// The most bytes of an address.
pub const MAX_ADDRESS: usize = 2048;

/// What a new tab is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Page(String),
    /// The document with this number in the room's library.
    Document(u32),
    Notes,
}

/// What a `Tabs` request asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabAsk {
    List,
    Add {
        name: String,
        target: Target,
    },
    Rename {
        tab: u32,
        name: String,
    },
    Move {
        tab: u32,
        place: u8,
    },
    Remove {
        tab: u32,
    },
    /// Read the notes; `known` is the version the client has, 0 for none.
    Read {
        tab: u32,
        known: u64,
    },
    /// Save `text` in the place of version `version`.
    Save {
        tab: u32,
        version: u64,
        text: String,
    },
}

/// The newest version of a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    pub folder: u32,
    pub file: [u8; 16],
    pub size: u64,
    pub name: String,
}

/// What a tab shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shows {
    Page(String),
    /// `None` when it is in the library no longer, or in its bin.
    Document {
        entry: u32,
        document: Option<Document>,
    },
    Notes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tab {
    pub id: u32,
    pub name: String,
    /// Who added it.
    pub by: String,
    pub shows: Shows,
}

/// The tabs of a room, in their order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tabs {
    /// Whether the person they are listed for may change them.
    pub may_change: bool,
    pub tabs: Vec<Tab>,
}

/// The name for a tab that somebody wrote as `text`: `None` when it cannot be one.
pub fn name_of(text: &str) -> Option<&str> {
    let name = text.trim();
    (!name.is_empty() && name.len() <= MAX_TAB_NAME && !name.chars().any(char::is_control)).then_some(name)
}

/// The address of the web page that somebody wrote as `text`, `https://` before it when it says no other: `None` when it is no
/// such address.
pub fn address_of(text: &str) -> Option<String> {
    let text = text.trim();
    let address = if text.contains("://") { text.to_owned() } else { format!("https://{text}") };
    let (scheme, rest) = address.split_once("://")?;
    let web = ["http", "https"].iter().any(|known| scheme.eq_ignore_ascii_case(known));
    let plain = address.len() <= MAX_ADDRESS && address.bytes().all(|byte| byte.is_ascii_graphic() && !b"\"<>".contains(&byte));
    (web && plain && rest.starts_with(|first: char| first.is_ascii_alphanumeric() || first == '[')).then_some(address)
}

/// What is asked, as the request and the server's journal have it.
pub fn write_ask(out: &mut Vec<u8>, ask: &TabAsk) -> Result<(), CodecError> {
    match ask {
        TabAsk::List => out.push(1),
        TabAsk::Add { name, target } => {
            out.push(2);
            write_str(out, name, 1, MAX_TAB_NAME)?;
            match target {
                Target::Page(address) => {
                    out.push(1);
                    write_str(out, address, 1, MAX_ADDRESS)?;
                }
                Target::Document(entry) => {
                    out.push(2);
                    out.extend_from_slice(&entry.to_be_bytes());
                }
                Target::Notes => out.push(3),
            }
        }
        TabAsk::Rename { tab, name } => {
            out.push(3);
            out.extend_from_slice(&tab.to_be_bytes());
            write_str(out, name, 1, MAX_TAB_NAME)?;
        }
        TabAsk::Move { tab, place } => {
            out.push(4);
            out.extend_from_slice(&tab.to_be_bytes());
            out.push(*place);
        }
        TabAsk::Remove { tab } => {
            out.push(5);
            out.extend_from_slice(&tab.to_be_bytes());
        }
        TabAsk::Read { tab, known } => {
            out.push(6);
            out.extend_from_slice(&tab.to_be_bytes());
            out.extend_from_slice(&known.to_be_bytes());
        }
        TabAsk::Save { tab, version, text } => {
            out.push(7);
            out.extend_from_slice(&tab.to_be_bytes());
            out.extend_from_slice(&version.to_be_bytes());
            write_str(out, text, 0, MAX_BODY)?;
        }
    }
    Ok(())
}

/// Read what `write_ask` wrote, from `pos` on.
pub fn read_ask(bytes: &[u8], pos: &mut usize) -> Result<TabAsk, CodecError> {
    let [kind] = read_array(bytes, pos)?;
    if kind == 1 {
        return Ok(TabAsk::List);
    }
    if kind == 2 {
        let name = read_string(bytes, pos, 1, MAX_TAB_NAME)?;
        let target = match read_array(bytes, pos)? {
            [1] => Target::Page(read_string(bytes, pos, 1, MAX_ADDRESS)?),
            [2] => Target::Document(read_u32(bytes, pos)?),
            [3] => Target::Notes,
            [other] => return Err(CodecError::BadKind(other)),
        };
        return Ok(TabAsk::Add { name, target });
    }
    let tab = read_u32(bytes, pos)?;
    Ok(match kind {
        3 => TabAsk::Rename { tab, name: read_string(bytes, pos, 1, MAX_TAB_NAME)? },
        4 => {
            let [place] = read_array(bytes, pos)?;
            TabAsk::Move { tab, place }
        }
        5 => TabAsk::Remove { tab },
        6 => TabAsk::Read { tab, known: read_u64(bytes, pos)? },
        7 => TabAsk::Save { tab, version: read_u64(bytes, pos)?, text: read_string(bytes, pos, 0, MAX_BODY)? },
        other => return Err(CodecError::BadKind(other)),
    })
}

/// The frame answering `Tabs` request `id`.
pub fn encode_tabs(id: u32, tabs: &Tabs) -> Result<Vec<u8>, CodecError> {
    if tabs.tabs.len() > MAX_TABS {
        return Err(CodecError::FieldLength);
    }
    let mut out = vec![TABS_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.push(u8::from(tabs.may_change));
    out.push(tabs.tabs.len() as u8);
    for tab in &tabs.tabs {
        out.extend_from_slice(&tab.id.to_be_bytes());
        write_str(&mut out, &tab.name, 1, MAX_TAB_NAME)?;
        write_str(&mut out, &tab.by, 1, MAX_AUTHOR)?;
        match &tab.shows {
            Shows::Page(address) => {
                out.push(1);
                write_str(&mut out, address, 1, MAX_ADDRESS)?;
            }
            Shows::Document { entry, document } => {
                out.push(2);
                out.extend_from_slice(&entry.to_be_bytes());
                out.push(u8::from(document.is_some()));
                if let Some(document) = document {
                    out.extend_from_slice(&document.folder.to_be_bytes());
                    out.extend_from_slice(&document.file);
                    out.extend_from_slice(&document.size.to_be_bytes());
                    write_str(&mut out, &document.name, 1, MAX_FILE_NAME)?;
                }
            }
            Shows::Notes => out.push(3),
        }
    }
    Ok(out)
}

fn read_flag(bytes: &[u8], pos: &mut usize) -> Result<bool, CodecError> {
    match read_array(bytes, pos)? {
        [0] => Ok(false),
        [1] => Ok(true),
        [other] => Err(CodecError::BadKind(other)),
    }
}

/// Read the frame: the request it answers, and the tabs.
pub fn decode_tabs(bytes: &[u8]) -> Result<(u32, Tabs), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != TABS_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let may_change = read_flag(bytes, &mut pos)?;
    let [count] = read_array(bytes, &mut pos)?;
    if usize::from(count) > MAX_TABS {
        return Err(CodecError::FieldLength);
    }
    let tab = |_| {
        let id = read_u32(bytes, &mut pos)?;
        let name = read_string(bytes, &mut pos, 1, MAX_TAB_NAME)?;
        let by = read_string(bytes, &mut pos, 1, MAX_AUTHOR)?;
        let shows = match read_array(bytes, &mut pos)? {
            [1] => Shows::Page(read_string(bytes, &mut pos, 1, MAX_ADDRESS)?),
            [2] => {
                let entry = read_u32(bytes, &mut pos)?;
                let document = if read_flag(bytes, &mut pos)? {
                    Some(Document {
                        folder: read_u32(bytes, &mut pos)?,
                        file: read_array(bytes, &mut pos)?,
                        size: read_u64(bytes, &mut pos)?,
                        name: read_string(bytes, &mut pos, 1, MAX_FILE_NAME)?,
                    })
                } else {
                    None
                };
                Shows::Document { entry, document }
            }
            [3] => Shows::Notes,
            [other] => return Err(CodecError::BadKind(other)),
        };
        Ok(Tab { id, name, by, shows })
    };
    let tabs = (0..count).map(tab).collect::<Result<_, CodecError>>()?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, Tabs { may_change, tabs }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};

    #[test]
    fn asks_and_answers_read_back_whole_and_never_cut_short() {
        let add = |target| TabAsk::Add { name: "Plans".into(), target };
        for ask in [
            TabAsk::List,
            add(Target::Page("https://example.org/plans".into())),
            add(Target::Document(4)),
            add(Target::Notes),
            TabAsk::Rename { tab: 2, name: "Drawings".into() },
            TabAsk::Move { tab: 2, place: 0 },
            TabAsk::Remove { tab: 2 },
            TabAsk::Read { tab: 2, known: 6 },
            TabAsk::Save { tab: 2, version: 6, text: "Paint: blue\n".into() },
        ] {
            let request = Request::Tabs { room: "site-north".into(), ask };
            let bytes = encode_request(5, &request).unwrap();
            assert_eq!(decode_request(&bytes), Ok((5, request)));
            assert!((0..bytes.len()).all(|end| decode_request(&bytes[..end]).is_err()));
        }
        let one = |id, shows| Tab { id, name: "Plans".into(), by: "ana@example.org".into(), shows };
        let document = Document { folder: 3, file: [7; 16], size: 9, name: "North.pdf".into() };
        let tabs = Tabs {
            may_change: true,
            tabs: vec![
                one(1, Shows::Page("https://example.org/".into())),
                one(5, Shows::Document { entry: 8, document: Some(document) }),
                one(3, Shows::Document { entry: 9, document: None }),
                one(4, Shows::Notes),
            ],
        };
        let bytes = encode_tabs(9, &tabs).unwrap();
        assert_eq!(decode_tabs(&bytes), Ok((9, tabs.clone())));
        assert!((0..bytes.len()).all(|end| decode_tabs(&bytes[..end]).is_err()));
        assert_eq!(decode_tabs(&[bytes, vec![0]].concat()), Err(CodecError::TrailingBytes));
        let many = Tabs { may_change: true, tabs: vec![one(1, Shows::Notes); MAX_TABS + 1] };
        assert!(encode_tabs(9, &many).is_err());
    }

    #[test]
    fn only_a_web_page_has_an_address() {
        for (written, address) in [
            ("https://example.org/a?b=c#d", "https://example.org/a?b=c#d"),
            (" example.org/plans ", "https://example.org/plans"),
            ("HTTP://example.org", "HTTP://example.org"),
        ] {
            assert_eq!(address_of(written).as_deref(), Some(address));
        }
        for bad in ["", "https://", "file:///etc/passwd", "javascript://example.org", "https://example.org/a b", "https://example.org/\"", "/plans"] {
            assert_eq!(address_of(bad), None, "{bad}");
        }
        assert_eq!(address_of(&format!("https://example.org/{}", "a".repeat(MAX_ADDRESS))), None);
    }
}
