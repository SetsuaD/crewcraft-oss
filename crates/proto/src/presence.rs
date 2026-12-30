//! Who is there (task T481, REQUIREMENTS 2.3): what a person chose to show, what others see, and the line they wrote.
//!
//! Owns: the two requests' fields, the presence frame and what makes a status line valid. Announced by `more::PRESENCE`.
//! Used by the server's connection and journal, and by the client's session.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8; `line` is `str text | u64 until_ms`, 0: until it is
//! changed):
//! - request `Here` (`request::HERE`, tag 79): `u32 idle_s | u64 known`. The person is at this device and last used it
//!   `idle_s` seconds ago; with `NOT_HERE` the client only asks. `known` is the cursor of the last answer, 0 for none.
//!   Answered `Ok { cursor }`, and when that is not `known`, by one presence frame: `u8 tag (160) | u32 id | u8 choice |
//!   u8 state | line | u16 n | n × (str person | u8 state | line)`: the asking person's choice and what others see of them,
//!   then everybody they share a room with who is not simply offline, by name.
//! - request `SetStatus` (`request::SET_STATUS`, tag 80): `u8 choice | str text | u32 minutes`. What the person shows from
//!   now on, on all their devices, for that many minutes and then `Automatic` without a line again; 0: until they change it.
//!   Answered `Ok { cursor: 0 }`.
//! - request `SetAbsence` (`request::SET_ABSENCE`, tag 97; task T513, `more::ABSENCE`): `u64 from_ms | u64 until_ms | str
//!   text`. The person is out of office between these times, and whoever writes to them sees the text; all of it 0 and empty:
//!   they are not. Answered `Ok { cursor: 0 }`. The server ends the presence frame with who is out of office, if anybody is:
//!   `u8 own (0 or 1) [| absence] | u16 n | n × (str person | absence)`, where `absence` is `u64 from_ms | u64 until_ms | str
//!   text`: what the asking person set until it is over, then who else is out of office now, by name.
//!
//! The cursor only says whether anything is another than before. It is no position in a log.

use crate::message::CodecError;
use crate::request::{MAX_AUTHOR, read_array, read_string, read_u32, read_u64, write_str};

/// The first byte of a presence frame.
pub const PRESENCE_TAG: u8 = 160;
/// `idle_s` of a client that asks without being where the person is.
pub const NOT_HERE: u32 = u32::MAX;
/// The most people one frame lists.
pub const MAX_LISTED_PEOPLE: usize = 1024;
/// The most characters of a status line, and the most bytes they take.
pub const MAX_STATUS_CHARS: usize = 140;
const MAX_STATUS_BYTES: usize = 4 * MAX_STATUS_CHARS;
/// The longest a status can be set for: a year.
pub const MAX_STATUS_MINUTES: u32 = 366 * 24 * 60;

/// The most people out of office one frame lists: as many as fit beside `MAX_LISTED_PEOPLE` with the longest addresses.
pub const MAX_LISTED_ABSENCES: usize = 112;
/// The most characters of what somebody says while they are out of office, and the most bytes they take.
pub const MAX_ABSENCE_CHARS: usize = 200;
const MAX_ABSENCE_BYTES: usize = 4 * MAX_ABSENCE_CHARS;
/// How far ahead the end of an absence can be: a year.
pub const MAX_ABSENCE_MS: u64 = 366 * 24 * 60 * 60 * 1000;

/// What a person chose to show.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Choice {
    /// What they do says it: there, away, or in a call.
    #[default]
    Automatic,
    Available,
    Busy,
    /// Busy, and no device of theirs notifies them.
    DoNotDisturb,
    BeRightBack,
    Away,
    Offline,
}

impl Choice {
    pub const ALL: [Self; 7] = [Self::Automatic, Self::Available, Self::Busy, Self::DoNotDisturb, Self::BeRightBack, Self::Away, Self::Offline];

    fn code(self) -> u8 {
        self as u8
    }

    fn from_code(code: u8) -> Result<Self, CodecError> {
        Self::ALL.get(usize::from(code)).copied().ok_or(CodecError::BadKind(code))
    }
}

/// What others see.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Available,
    Busy,
    DoNotDisturb,
    BeRightBack,
    Away,
    Offline,
    InCall,
    /// They were named on the server and have not signed in for the first time (task T497). Only with `more::NOT_YET`.
    NotYet,
}

impl State {
    pub const ALL: [Self; 8] =
        [Self::Available, Self::Busy, Self::DoNotDisturb, Self::BeRightBack, Self::Away, Self::Offline, Self::InCall, Self::NotYet];

    fn from_code(code: u8) -> Result<Self, CodecError> {
        Self::ALL.get(usize::from(code)).copied().ok_or(CodecError::BadKind(code))
    }
}

/// What others see of one person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub state: State,
    /// What they wrote; empty: nothing.
    pub text: String,
    /// When their choice and the line end, in Unix milliseconds; 0: when they change them.
    pub until_ms: u64,
}

/// A person is out of office from one time until another, in Unix milliseconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Absence {
    pub from_ms: u64,
    pub until_ms: u64,
    /// What they tell whoever writes to them; empty: nothing.
    pub text: String,
}

impl Absence {
    /// Whether it can be set at `now_ms`: it ends after it begins, later than now, and within a year.
    pub fn valid(&self, now_ms: u64) -> bool {
        self.from_ms < self.until_ms && now_ms < self.until_ms && self.until_ms - now_ms <= MAX_ABSENCE_MS && valid_absence_text(&self.text)
    }
}

/// The person's own choice and what they and the people around them show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Presence {
    pub choice: Choice,
    pub own: Shown,
    /// By name. Whoever is not listed is offline and says nothing.
    pub people: Vec<(String, Shown)>,
    /// When they are out of office themself, now or later (task T513).
    pub absence: Option<Absence>,
    /// Who else is out of office now, by name.
    pub absent: Vec<(String, Absence)>,
}

/// Whether `text` can be a status line: empty, or up to `MAX_STATUS_CHARS` characters without space around them, a control
/// character, or one that changes how the rest is shown.
pub fn valid_text(text: &str) -> bool {
    valid_line(text, MAX_STATUS_CHARS)
}

/// Whether somebody can say `text` while they are out of office: as a status line, only longer.
pub fn valid_absence_text(text: &str) -> bool {
    valid_line(text, MAX_ABSENCE_CHARS)
}

fn valid_line(text: &str, most: usize) -> bool {
    text.trim() == text
        && text.chars().count() <= most
        && !text.chars().any(|character| character.is_control() || crate::room_details::hidden(character))
}

/// Append a choice and its line; `FieldLength` for a line that is not valid.
pub fn write_choice(out: &mut Vec<u8>, choice: Choice, text: &str) -> Result<(), CodecError> {
    out.push(choice.code());
    write_text(out, text)
}

pub fn read_choice(bytes: &[u8], pos: &mut usize) -> Result<(Choice, String), CodecError> {
    let [code] = read_array::<1>(bytes, pos)?;
    Ok((Choice::from_code(code)?, read_text(bytes, pos)?))
}

fn write_text(out: &mut Vec<u8>, text: &str) -> Result<(), CodecError> {
    if !valid_text(text) {
        return Err(CodecError::FieldLength);
    }
    write_str(out, text, 0, MAX_STATUS_BYTES)
}

fn read_text(bytes: &[u8], pos: &mut usize) -> Result<String, CodecError> {
    let text = read_string(bytes, pos, 0, MAX_STATUS_BYTES)?;
    if valid_text(&text) { Ok(text) } else { Err(CodecError::FieldLength) }
}

/// Append an absence, or that there is none; `FieldLength` for one that ends before it begins or a text that is not valid.
pub fn write_absence(out: &mut Vec<u8>, absence: Option<&Absence>) -> Result<(), CodecError> {
    let (from_ms, until_ms, text) = absence.map_or((0, 0, ""), |absence| (absence.from_ms, absence.until_ms, absence.text.as_str()));
    if absence.is_some() && (from_ms >= until_ms || !valid_absence_text(text)) {
        return Err(CodecError::FieldLength);
    }
    out.extend_from_slice(&from_ms.to_be_bytes());
    out.extend_from_slice(&until_ms.to_be_bytes());
    write_str(out, text, 0, MAX_ABSENCE_BYTES)
}

pub fn read_absence(bytes: &[u8], pos: &mut usize) -> Result<Option<Absence>, CodecError> {
    let (from_ms, until_ms) = (read_u64(bytes, pos)?, read_u64(bytes, pos)?);
    let text = read_string(bytes, pos, 0, MAX_ABSENCE_BYTES)?;
    if (from_ms, until_ms, text.as_str()) == (0, 0, "") {
        return Ok(None);
    }
    if from_ms >= until_ms || !valid_absence_text(&text) {
        return Err(CodecError::FieldLength);
    }
    Ok(Some(Absence { from_ms, until_ms, text }))
}

fn write_shown(out: &mut Vec<u8>, shown: &Shown) -> Result<(), CodecError> {
    out.push(shown.state as u8);
    write_text(out, &shown.text)?;
    out.extend_from_slice(&shown.until_ms.to_be_bytes());
    Ok(())
}

fn read_shown(bytes: &[u8], pos: &mut usize) -> Result<Shown, CodecError> {
    let [state] = read_array::<1>(bytes, pos)?;
    Ok(Shown { state: State::from_code(state)?, text: read_text(bytes, pos)?, until_ms: read_u64(bytes, pos)? })
}

/// The cursor that answers `Here` with `presence`: the same for the same, and never 0.
pub fn cursor(presence: &Presence) -> Result<u64, CodecError> {
    Ok(digest(&encode_presence(0, presence)?))
}

/// FNV-1a, never 0. Two frames that are not the same and get the same number would show the old one until the next change.
pub(crate) fn digest(body: &[u8]) -> u64 {
    body.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)).max(1)
}

/// The presence frame answering `Here` request `id`. `FieldLength` for more than `MAX_LISTED_PEOPLE` people, more than
/// `MAX_LISTED_ABSENCES` out of office, or a line that is not valid.
pub fn encode_presence(id: u32, presence: &Presence) -> Result<Vec<u8>, CodecError> {
    if presence.people.len() > MAX_LISTED_PEOPLE || presence.absent.len() > MAX_LISTED_ABSENCES {
        return Err(CodecError::FieldLength);
    }
    let mut out = vec![PRESENCE_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.push(presence.choice.code());
    write_shown(&mut out, &presence.own)?;
    out.extend_from_slice(&(presence.people.len() as u16).to_be_bytes());
    for (person, shown) in &presence.people {
        write_str(&mut out, person, 1, MAX_AUTHOR)?;
        write_shown(&mut out, shown)?;
    }
    if presence.absence.is_some() || !presence.absent.is_empty() {
        out.push(u8::from(presence.absence.is_some()));
        if presence.absence.is_some() {
            write_absence(&mut out, presence.absence.as_ref())?;
        }
        out.extend_from_slice(&(presence.absent.len() as u16).to_be_bytes());
        for (person, absence) in &presence.absent {
            write_str(&mut out, person, 1, MAX_AUTHOR)?;
            write_absence(&mut out, Some(absence))?;
        }
    }
    Ok(out)
}

/// Read a presence frame: the request it answers, and what it says.
pub fn decode_presence(bytes: &[u8]) -> Result<(u32, Presence), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != PRESENCE_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let [choice] = read_array::<1>(bytes, &mut pos)?;
    let (choice, own) = (Choice::from_code(choice)?, read_shown(bytes, &mut pos)?);
    let count = usize::from(u16::from_be_bytes(read_array::<2>(bytes, &mut pos)?));
    if count > MAX_LISTED_PEOPLE {
        return Err(CodecError::FieldLength);
    }
    let people =
        (0..count).map(|_| Ok((read_string(bytes, &mut pos, 1, MAX_AUTHOR)?, read_shown(bytes, &mut pos)?))).collect::<Result<_, CodecError>>()?;
    let (mut absence, mut absent) = (None, Vec::new());
    if pos != bytes.len() {
        let there = |bytes: &[u8], pos: &mut usize| read_absence(bytes, pos)?.ok_or(CodecError::FieldLength);
        absence = match read_array::<1>(bytes, &mut pos)? {
            [0] => None,
            [1] => Some(there(bytes, &mut pos)?),
            [other] => return Err(CodecError::BadKind(other)),
        };
        let count = usize::from(u16::from_be_bytes(read_array::<2>(bytes, &mut pos)?));
        if count > MAX_LISTED_ABSENCES {
            return Err(CodecError::FieldLength);
        }
        for _ in 0..count {
            absent.push((read_string(bytes, &mut pos, 1, MAX_AUTHOR)?, there(bytes, &mut pos)?));
        }
    }
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, Presence { choice, own, people, absence, absent }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn shown(state: State, text: &str) -> Shown {
        Shown { state, text: text.into(), until_ms: 7 }
    }

    #[test]
    fn the_frame_reads_back_and_its_cursor_follows_every_change() {
        let people = State::ALL.into_iter().map(|state| (format!("{state:?}@example.org"), shown(state, "In the workshop"))).collect();
        let presence = Presence { choice: Choice::Offline, own: shown(State::Offline, ""), people, absence: None, absent: Vec::new() };
        let frame = encode_presence(9, &presence).unwrap();
        assert_eq!(decode_presence(&frame), Ok((9, presence.clone())));
        let mut other = presence.clone();
        other.people[6].1.until_ms = 8;
        assert_ne!(cursor(&presence), cursor(&other));
        for end in 0..frame.len() {
            assert!(decode_presence(&frame[..end]).is_err());
        }
        assert!(decode_presence(&[frame, vec![0]].concat()).is_err());
    }

    #[test]
    fn who_is_out_of_office_ends_the_frame() {
        let absence = |text: &str| Absence { from_ms: 5, until_ms: 9, text: text.into() };
        let nobody = Presence { choice: Choice::Automatic, own: shown(State::Away, ""), people: Vec::new(), absence: None, absent: Vec::new() };
        let before = encode_presence(1, &nobody).unwrap().len();
        let absent = vec![("bo@example.org".to_owned(), absence("")), ("cy@example.org".to_owned(), absence("Ask Bo"))];
        for all in [Presence { absence: Some(absence("Back on Monday")), ..nobody.clone() }, Presence { absent, ..nobody.clone() }] {
            let frame = encode_presence(1, &all).unwrap();
            assert_eq!(decode_presence(&frame), Ok((1, all.clone())));
            assert_ne!(cursor(&all), cursor(&nobody));
            for end in before + 1..frame.len() {
                assert!(decode_presence(&frame[..end]).is_err());
            }
            assert!(decode_presence(&[frame, vec![0]].concat()).is_err());
        }
        let refused = |absence: Absence| encode_presence(1, &Presence { absence: Some(absence), ..nobody.clone() }).is_err();
        assert!(refused(absence("a\nb")) && refused(Absence { until_ms: 5, ..absence("") }));
    }

    #[test]
    fn the_largest_frame_fits() {
        let name = |number: usize| format!("{number:0>width$}", width = MAX_AUTHOR);
        let line = "\u{1f600}".repeat(MAX_STATUS_CHARS);
        let absence = Absence { from_ms: 1, until_ms: 2, text: "\u{1f600}".repeat(MAX_ABSENCE_CHARS) };
        let presence = Presence {
            choice: Choice::Automatic,
            own: shown(State::Away, &line),
            people: (0..MAX_LISTED_PEOPLE).map(|number| (name(number), shown(State::Busy, &line))).collect(),
            absence: Some(absence.clone()),
            absent: (0..MAX_LISTED_ABSENCES).map(|number| (name(number), absence.clone())).collect(),
        };
        assert!(encode_presence(1, &presence).unwrap().len() <= crate::frame::MAX_FRAME);
    }

    #[test]
    fn what_a_line_may_say() {
        let long = "ü".repeat(MAX_STATUS_CHARS);
        for (text, valid) in
            [("", true), ("Back at two", true), (&long, true), (&format!("{long}ü"), false), (" x", false), ("a\nb", false), ("a\u{202e}b", false)]
        {
            assert_eq!(valid_text(text), valid, "{text:?}");
            assert_eq!(write_choice(&mut Vec::new(), Choice::Busy, text).is_ok(), valid);
        }
        assert!(read_choice(&[7, 0, 0], &mut 0).is_err() && read_choice(&[1, 0, 1, b'\n'], &mut 0).is_err());
    }
}
