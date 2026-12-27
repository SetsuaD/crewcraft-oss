//! Polls in a room (task T488).
//!
//! Owns: a poll as it is asked, as each person in the room reads it, and the frame that answers. Announced by
//! `more::POLLS`. A poll is a message of its room too, which says `NewPoll::message`: a client from before polls shows that.
//! Used by the server's connection and the client's session.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8; a flag is `u8`, 0 or 1). Request `PostPoll` (tag 87):
//! `str room | str question | flag several | flag named | u8 n | n × str choice`, answered `Ok { cursor: its message }`.
//! Request `Polls` (tag 88): `str room | u64 version | u64 names`: the version the client has (0 none), and the poll whose
//! names it wants (0 none). Answered `Ok { cursor: 0 }` and one frame: `u8 tag (165) | u32 id | u64 version | flag changed |
//! [u8 n | n × poll | u16 m | m × (u8 choice | str person)]`. A poll is `u64 cursor | str question | flag several | flag named
//! | flag closed | flag may_close | u32 people | u16 mine | u8 n | n × (str choice | u32 votes)`. Request `Vote` (tag 89):
//! `str room | u64 cursor | u16 choices`, and `ClosePoll` (tag 90): `str room | u64 cursor`, both answered `Ok`. Choices are a
//! set of bits, the first choice the lowest.

use crate::message::CodecError;
use crate::request::{MAX_AUTHOR, read_array, read_bool, read_string, read_u32, read_u64, write_str};

/// The first byte of the frame that answers.
pub const POLLS_TAG: u8 = 165;
pub const MIN_CHOICES: usize = 2;
pub const MAX_CHOICES: usize = 10;
/// In characters.
pub const MAX_QUESTION_CHARS: usize = 300;
pub const MAX_CHOICE_CHARS: usize = 100;
/// The most polls one frame has.
pub const MAX_POLLS: usize = 50;
/// The most people one frame names.
pub const MAX_NAMED: usize = 500;

/// A poll as a person asks it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPoll {
    pub question: String,
    pub choices: Vec<String>,
    /// Whether one person can choose several.
    pub several: bool,
    /// Whether the people in the room can see who chose what.
    pub named: bool,
}

/// Why something cannot be asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    Question,
    Choices,
    TooLong,
    Same,
}

impl NewPoll {
    /// What is wrong with it, if anything is. Every text is one line without space around it.
    pub fn problem(&self) -> Option<Problem> {
        let line = |text: &str| !text.is_empty() && text.trim() == text && !text.chars().any(char::is_control);
        let same = |(at, choice): (usize, &String)| self.choices[..at].contains(choice);
        if !line(&self.question) {
            Some(Problem::Question)
        } else if !(MIN_CHOICES..=MAX_CHOICES).contains(&self.choices.len()) || !self.choices.iter().all(|choice| line(choice)) {
            Some(Problem::Choices)
        } else if self.question.chars().count() > MAX_QUESTION_CHARS || self.choices.iter().any(|choice| choice.chars().count() > MAX_CHOICE_CHARS) {
            Some(Problem::TooLong)
        } else if self.choices.iter().enumerate().any(same) {
            Some(Problem::Same)
        } else {
            None
        }
    }

    /// The message that asks it.
    pub fn message(&self) -> String {
        let choices = self.choices.iter().enumerate().map(|(at, choice)| format!("\n{}. {choice}", at + 1));
        format!("Poll: {}\n{}", self.question, choices.collect::<String>())
    }

    /// Whether somebody can choose `choices`, which may be none.
    pub fn takes(&self, choices: u16) -> bool {
        u32::from(choices) < 1 << self.choices.len() && (self.several || choices.count_ones() <= 1)
    }
}

/// A poll as one person in the room reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Poll {
    /// Its message.
    pub cursor: u64,
    pub question: String,
    /// Each with how many people chose it.
    pub choices: Vec<(String, u32)>,
    pub several: bool,
    pub named: bool,
    pub closed: bool,
    /// Whether this person can close it.
    pub may_close: bool,
    /// How many people chose something.
    pub people: u32,
    /// What this person chose.
    pub mine: u16,
}

/// The polls of a room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Polls {
    pub polls: Vec<Poll>,
    /// Who chose what in the poll the client named: the number of the choice, from 0, and the person.
    pub names: Vec<(u8, String)>,
}

/// `polls` is `None` when nothing changed since the version the client had.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub version: u64,
    pub polls: Option<Polls>,
}

fn count(len: usize, most: usize) -> Result<u8, CodecError> {
    u8::try_from(len).ok().filter(|_| len <= most).ok_or(CodecError::FieldLength)
}

fn read_count(bytes: &[u8], pos: &mut usize, most: usize) -> Result<u8, CodecError> {
    let [count] = read_array::<1>(bytes, pos)?;
    if usize::from(count) > most { Err(CodecError::FieldLength) } else { Ok(count) }
}

pub(crate) fn write_new(out: &mut Vec<u8>, poll: &NewPoll) -> Result<(), CodecError> {
    write_str(out, &poll.question, 1, 4 * MAX_QUESTION_CHARS)?;
    out.extend_from_slice(&[u8::from(poll.several), u8::from(poll.named), count(poll.choices.len(), MAX_CHOICES)?]);
    poll.choices.iter().try_for_each(|choice| write_str(out, choice, 1, 4 * MAX_CHOICE_CHARS))
}

pub(crate) fn read_new(bytes: &[u8], pos: &mut usize) -> Result<NewPoll, CodecError> {
    let question = read_string(bytes, pos, 1, 4 * MAX_QUESTION_CHARS)?;
    let (several, named) = (read_bool(bytes, pos)?, read_bool(bytes, pos)?);
    let count = read_count(bytes, pos, MAX_CHOICES)?;
    let choices = (0..count).map(|_| read_string(bytes, pos, 1, 4 * MAX_CHOICE_CHARS)).collect::<Result<_, _>>()?;
    Ok(NewPoll { question, choices, several, named })
}

pub fn encode_polls(id: u32, answer: &Answer) -> Result<Vec<u8>, CodecError> {
    let mut out = vec![POLLS_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&answer.version.to_be_bytes());
    out.push(u8::from(answer.polls.is_some()));
    let Some(Polls { polls, names }) = &answer.polls else { return Ok(out) };
    out.push(count(polls.len(), MAX_POLLS)?);
    for poll in polls {
        out.extend_from_slice(&poll.cursor.to_be_bytes());
        write_str(&mut out, &poll.question, 1, 4 * MAX_QUESTION_CHARS)?;
        out.extend([poll.several, poll.named, poll.closed, poll.may_close].map(u8::from));
        out.extend_from_slice(&poll.people.to_be_bytes());
        out.extend_from_slice(&poll.mine.to_be_bytes());
        out.push(count(poll.choices.len(), MAX_CHOICES)?);
        for (choice, votes) in &poll.choices {
            write_str(&mut out, choice, 1, 4 * MAX_CHOICE_CHARS)?;
            out.extend_from_slice(&votes.to_be_bytes());
        }
    }
    let named = u16::try_from(names.len()).ok().filter(|_| names.len() <= MAX_NAMED).ok_or(CodecError::FieldLength)?;
    out.extend_from_slice(&named.to_be_bytes());
    for (choice, person) in names {
        out.push(*choice);
        write_str(&mut out, person, 1, MAX_AUTHOR)?;
    }
    Ok(out)
}

pub fn decode_polls(bytes: &[u8]) -> Result<(u32, Answer), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != POLLS_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let version = read_u64(bytes, &mut pos)?;
    let polls = if read_bool(bytes, &mut pos)? { Some(read_all(bytes, &mut pos)?) } else { None };
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, Answer { version, polls }))
}

fn read_all(bytes: &[u8], pos: &mut usize) -> Result<Polls, CodecError> {
    let polls = (0..read_count(bytes, pos, MAX_POLLS)?).map(|_| read_poll(bytes, pos)).collect::<Result<_, _>>()?;
    let named = u16::from_be_bytes(read_array(bytes, pos)?);
    if usize::from(named) > MAX_NAMED {
        return Err(CodecError::FieldLength);
    }
    let name = |_| {
        let [choice] = read_array::<1>(bytes, pos)?;
        Ok((choice, read_string(bytes, pos, 1, MAX_AUTHOR)?))
    };
    Ok(Polls { polls, names: (0..named).map(name).collect::<Result<_, CodecError>>()? })
}

fn read_poll(bytes: &[u8], pos: &mut usize) -> Result<Poll, CodecError> {
    let cursor = read_u64(bytes, pos)?;
    let question = read_string(bytes, pos, 1, 4 * MAX_QUESTION_CHARS)?;
    let mut flag = || read_bool(bytes, pos);
    let (several, named, closed, may_close) = (flag()?, flag()?, flag()?, flag()?);
    let people = read_u32(bytes, pos)?;
    let mine = u16::from_be_bytes(read_array(bytes, pos)?);
    let count = read_count(bytes, pos, MAX_CHOICES)?;
    let choice = |_| Ok((read_string(bytes, pos, 1, 4 * MAX_CHOICE_CHARS)?, read_u32(bytes, pos)?));
    let choices = (0..count).map(choice).collect::<Result<_, CodecError>>()?;
    Ok(Poll { cursor, question, choices, several, named, closed, may_close, people, mine })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{
        Answer, MAX_CHOICE_CHARS, MAX_CHOICES, MAX_NAMED, MAX_POLLS, MAX_QUESTION_CHARS, NewPoll, Poll, Polls, Problem, decode_polls, encode_polls,
    };
    use crate::message::CodecError;
    use crate::request::{MAX_AUTHOR, Request, decode_request, encode_request};

    fn asked(choices: &[&str]) -> NewPoll {
        NewPoll { question: "Where?".into(), choices: choices.iter().map(|choice| (*choice).into()).collect(), several: false, named: true }
    }

    fn poll(cursor: u64) -> Poll {
        let choices = vec![("Here".into(), 2), ("There".into(), 0)];
        Poll { cursor, question: "Where?".into(), choices, several: true, named: false, closed: true, may_close: false, people: 2, mine: 1 }
    }

    #[test]
    fn a_frame_comes_back_and_a_damaged_one_does_not() {
        let full = Polls { polls: vec![poll(1), poll(2)], names: vec![(0, "ana@example.org".into())] };
        for polls in [None, Some(full)] {
            let answer = Answer { version: 7, polls };
            let bytes = encode_polls(9, &answer).unwrap();
            assert_eq!(decode_polls(&bytes), Ok((9, answer)));
            (0..bytes.len()).for_each(|end| assert!(decode_polls(&bytes[..end]).is_err(), "{end}"));
            assert_eq!(decode_polls(&[bytes.as_slice(), &[0]].concat()), Err(CodecError::TrailingBytes));
        }
    }

    #[test]
    fn the_longest_frame_fits_and_a_longer_one_is_refused() {
        let choices = vec![("\u{10ffff}".repeat(MAX_CHOICE_CHARS), u32::MAX); MAX_CHOICES];
        let longest = Poll { question: "\u{10ffff}".repeat(MAX_QUESTION_CHARS), choices, ..poll(1) };
        let names = vec![(0, "n".repeat(MAX_AUTHOR)); MAX_NAMED];
        let frame = |polls, names| encode_polls(9, &Answer { version: 1, polls: Some(Polls { polls, names }) });
        assert!(frame(vec![longest.clone(); MAX_POLLS], names.clone()).unwrap().len() <= crate::frame::MAX_FRAME);
        assert!(frame(vec![poll(1); MAX_POLLS + 1], Vec::new()).is_err());
        assert!(frame(Vec::new(), vec![(0, "n".into()); MAX_NAMED + 1]).is_err());
        // The number of polls comes after the tag, the id, the version and the flag, and here the number of names after it.
        let mut bytes = frame(Vec::new(), Vec::new()).unwrap();
        bytes[14] = MAX_POLLS as u8 + 1;
        assert_eq!(decode_polls(&bytes), Err(CodecError::FieldLength));
        bytes[14] = 0;
        bytes[15..17].copy_from_slice(&(MAX_NAMED as u16 + 1).to_be_bytes());
        assert_eq!(decode_polls(&bytes), Err(CodecError::FieldLength));
    }

    #[test]
    fn a_request_comes_back() {
        let requests = [
            Request::PostPoll { room: "plans".into(), poll: asked(&["Here", "There"]) },
            Request::Polls { room: "plans".into(), version: 3, names: 4 },
            Request::Vote { room: "plans".into(), cursor: 4, choices: 0b10 },
            Request::ClosePoll { room: "plans".into(), cursor: 4 },
        ];
        for request in requests {
            let bytes = encode_request(9, &request).unwrap();
            assert_eq!(decode_request(&bytes), Ok((9, request)));
            (0..bytes.len()).for_each(|end| assert!(decode_request(&bytes[..end]).is_err(), "{end}"));
        }
    }

    #[test]
    fn what_can_be_asked_and_chosen() {
        assert_eq!(asked(&["Here", "There"]).problem(), None);
        assert_eq!(asked(&["Here", "There"]).message(), "Poll: Where?\n\n1. Here\n2. There");
        for (choices, problem) in [
            (vec!["Here"], Problem::Choices),
            (vec!["Here", " "], Problem::Choices),
            (vec!["Here", "Two\nlines"], Problem::Choices),
            (vec!["Here"; 2], Problem::Same),
        ] {
            assert_eq!(asked(&choices).problem(), Some(problem), "{choices:?}");
        }
        let many: Vec<String> = (0..=MAX_CHOICES).map(|number| number.to_string()).collect();
        assert_eq!(NewPoll { choices: many, ..asked(&[]) }.problem(), Some(Problem::Choices));
        assert_eq!(NewPoll { question: String::new(), ..asked(&["Here", "There"]) }.problem(), Some(Problem::Question));
        let long = "\u{e9}".repeat(MAX_CHOICE_CHARS);
        assert_eq!(asked(&[&long, "There"]).problem(), None);
        assert_eq!(asked(&[&format!("{long}x"), "There"]).problem(), Some(Problem::TooLong));

        let (one, several) = (asked(&["Here", "There"]), NewPoll { several: true, ..asked(&["Here", "There"]) });
        assert!(one.takes(0) && one.takes(0b10) && !one.takes(0b11) && !one.takes(0b100));
        assert!(several.takes(0b11) && !several.takes(0b100));
        assert!(NewPoll { choices: vec!["x".into(); MAX_CHOICES], ..several }.takes((1 << MAX_CHOICES) - 1));
    }
}
