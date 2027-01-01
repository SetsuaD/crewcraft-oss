//! Whether people come to a meeting: yes, maybe or no (docs/MEETINGS.md, task T570), announced by `more::MEETING_ANSWERS`.
//! Everybody in the meeting's room is asked. An answer is about the start the meeting has: when that changes, it counts no more.
//!
//! Owns: `Answer`, `AnswerAct`, `Tally`, `Answered` and their codec. Used by: `request` (the request), the server's connection
//! and the client (the frame).
//!
//! - request `MeetingAnswers` (`request::MEETING_ANSWERS`, tag 124): `u8 what`, then
//!   - 1 answer: `u8 answer | u16 n | n x u64 meeting`, for one meeting or several of one room, all or none; answer 0 takes it back
//!   - 2 how it stands for the meetings of a time: `u64 from_ms | u64 to_ms`, as in `MeetingList`
//!   - 3 who said what about one: `u64 meeting`
//!   - with `more::PROPOSED_TIMES` (task T647): 4 another time for one: `u64 meeting | u64 start_ms`; start 0 takes it back
//!   - 5 the times proposed for one: `u64 meeting`; 6 those for the meetings of a time: `u64 from_ms | u64 to_ms`
//! - its answer is `Ok { cursor: n }`, then the answers frame: `u8 195 | u32 id | u8 what`, then
//!   - 1, after the first two: `u16 n | n x (u64 meeting | u8 mine | u16 yes | u16 maybe | u16 no)`
//!   - 2, after the third: `u64 meeting | u8 more | u16 n | n x (str person | u8 answer)`, everybody in the room, who has not
//!     answered with 0; `more` 1 says that there are more people than one frame lists.
//!   - 3, after the last three: `u8 more | u16 n | n x (u64 meeting | str person | u64 start_ms)`

use crate::message::CodecError;
use crate::request::{MAX_AUTHOR, read_array, read_bool, read_string, read_u32, read_u64, write_str};
use crate::series::MAX_OCCURRENCES;

/// The first byte of an answers frame.
pub const ANSWERS_TAG: u8 = 195;
/// The most people one frame lists.
pub const MAX_ANSWERED: usize = 1024;

/// What somebody said about coming.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Answer {
    Yes,
    Maybe,
    No,
}

impl Answer {
    pub const ALL: [Self; 3] = [Self::Yes, Self::Maybe, Self::No];

    pub fn code(self) -> u8 {
        match self {
            Self::Yes => 1,
            Self::Maybe => 2,
            Self::No => 3,
        }
    }

    /// The answer of a code; 0 is none.
    pub fn from_code(code: u8) -> Result<Option<Self>, CodecError> {
        match code {
            0 => Ok(None),
            1 => Ok(Some(Self::Yes)),
            2 => Ok(Some(Self::Maybe)),
            3 => Ok(Some(Self::No)),
            other => Err(CodecError::BadKind(other)),
        }
    }
}

/// What a `MeetingAnswers` request asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswerAct {
    /// The person's answer about one meeting, or several of one room. `None` takes back what they said.
    Give { meetings: Vec<u64>, answer: Option<Answer> },
    /// How it stands for the meetings between two times.
    Between { from_ms: u64, to_ms: u64 },
    /// Who said what about one.
    Of { meeting: u64 },
    /// The person proposes that it begins at another time. `None` takes back what they proposed.
    Propose { meeting: u64, start_ms: Option<u64> },
    /// The times that people propose for one.
    Proposed { meeting: u64 },
    /// Those for the meetings between two times.
    ProposedBetween { from_ms: u64, to_ms: u64 },
}

impl AnswerAct {
    /// Whether it is about other times for a meeting, which `more::PROPOSED_TIMES` announces.
    pub fn proposes(&self) -> bool {
        matches!(self, Self::Propose { .. } | Self::Proposed { .. } | Self::ProposedBetween { .. })
    }
}

/// Another time that somebody proposes for a meeting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    pub meeting: u64,
    pub person: String,
    pub start_ms: u64,
}

/// How it stands for one meeting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tally {
    pub meeting: u64,
    /// What the person who asked said.
    pub mine: Option<Answer>,
    pub yes: u16,
    pub maybe: u16,
    pub no: u16,
}

/// The answer to a `MeetingAnswers` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answered {
    Tallies(Vec<Tally>),
    People { meeting: u64, people: Vec<(String, Option<Answer>)>, more: bool },
    Proposals { all: Vec<Proposal>, more: bool },
}

pub(crate) fn write_answers(out: &mut Vec<u8>, act: &AnswerAct) -> Result<(), CodecError> {
    match act {
        AnswerAct::Give { meetings, answer } => {
            out.extend_from_slice(&[1, code(*answer)]);
            write_count(out, Some(meetings.len()).filter(|count| *count > 0), MAX_OCCURRENCES)?;
            meetings.iter().for_each(|meeting| out.extend_from_slice(&meeting.to_be_bytes()));
        }
        AnswerAct::Between { from_ms, to_ms } => {
            out.push(2);
            [from_ms, to_ms].into_iter().for_each(|at_ms| out.extend_from_slice(&at_ms.to_be_bytes()));
        }
        AnswerAct::Of { meeting } => {
            out.push(3);
            out.extend_from_slice(&meeting.to_be_bytes());
        }
        AnswerAct::Propose { meeting, start_ms } => {
            out.push(4);
            [*meeting, start_ms.unwrap_or_default()].into_iter().for_each(|number| out.extend_from_slice(&number.to_be_bytes()));
        }
        AnswerAct::Proposed { meeting } => {
            out.push(5);
            out.extend_from_slice(&meeting.to_be_bytes());
        }
        AnswerAct::ProposedBetween { from_ms, to_ms } => {
            out.push(6);
            [from_ms, to_ms].into_iter().for_each(|at_ms| out.extend_from_slice(&at_ms.to_be_bytes()));
        }
    }
    Ok(())
}

pub(crate) fn read_answers(bytes: &[u8], pos: &mut usize) -> Result<AnswerAct, CodecError> {
    let [what] = read_array::<1>(bytes, pos)?;
    Ok(match what {
        1 => {
            let answer = read_answer(bytes, pos)?;
            let count = read_count(bytes, pos, MAX_OCCURRENCES)?;
            if count == 0 {
                return Err(CodecError::FieldLength);
            }
            AnswerAct::Give { meetings: (0..count).map(|_| read_u64(bytes, pos)).collect::<Result<_, _>>()?, answer }
        }
        2 => AnswerAct::Between { from_ms: read_u64(bytes, pos)?, to_ms: read_u64(bytes, pos)? },
        3 => AnswerAct::Of { meeting: read_u64(bytes, pos)? },
        4 => AnswerAct::Propose { meeting: read_u64(bytes, pos)?, start_ms: Some(read_u64(bytes, pos)?).filter(|start_ms| *start_ms > 0) },
        5 => AnswerAct::Proposed { meeting: read_u64(bytes, pos)? },
        6 => AnswerAct::ProposedBetween { from_ms: read_u64(bytes, pos)?, to_ms: read_u64(bytes, pos)? },
        other => return Err(CodecError::BadKind(other)),
    })
}

/// Encode the answers frame answering request `id`.
pub fn encode_answers(id: u32, answered: &Answered) -> Result<Vec<u8>, CodecError> {
    let mut out = vec![ANSWERS_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    match answered {
        Answered::Tallies(tallies) => {
            out.push(1);
            write_count(&mut out, Some(tallies.len()), MAX_OCCURRENCES)?;
            for one in tallies {
                out.extend_from_slice(&one.meeting.to_be_bytes());
                out.push(code(one.mine));
                [one.yes, one.maybe, one.no].into_iter().for_each(|count| out.extend_from_slice(&count.to_be_bytes()));
            }
        }
        Answered::People { meeting, people, more } => {
            out.push(2);
            out.extend_from_slice(&meeting.to_be_bytes());
            out.push(u8::from(*more));
            write_count(&mut out, Some(people.len()), MAX_ANSWERED)?;
            for (person, answer) in people {
                write_str(&mut out, person, 1, MAX_AUTHOR)?;
                out.push(code(*answer));
            }
        }
        Answered::Proposals { all, more } => {
            out.extend_from_slice(&[3, u8::from(*more)]);
            write_count(&mut out, Some(all.len()), MAX_ANSWERED)?;
            for one in all {
                out.extend_from_slice(&one.meeting.to_be_bytes());
                write_str(&mut out, &one.person, 1, MAX_AUTHOR)?;
                out.extend_from_slice(&one.start_ms.to_be_bytes());
            }
        }
    }
    Ok(out)
}

/// Decode exactly one answers frame, and the id of the request it answers.
pub fn decode_answers(bytes: &[u8]) -> Result<(u32, Answered), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != ANSWERS_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let [what] = read_array::<1>(bytes, &mut pos)?;
    let answered = match what {
        1 => {
            let count = read_count(bytes, &mut pos, MAX_OCCURRENCES)?;
            let mut tallies = Vec::new();
            for _ in 0..count {
                let (meeting, mine) = (read_u64(bytes, &mut pos)?, read_answer(bytes, &mut pos)?);
                let (yes, maybe, no) = (read_u16(bytes, &mut pos)?, read_u16(bytes, &mut pos)?, read_u16(bytes, &mut pos)?);
                tallies.push(Tally { meeting, mine, yes, maybe, no });
            }
            Answered::Tallies(tallies)
        }
        2 => {
            let (meeting, more) = (read_u64(bytes, &mut pos)?, read_bool(bytes, &mut pos)?);
            let count = read_count(bytes, &mut pos, MAX_ANSWERED)?;
            let mut people = Vec::new();
            for _ in 0..count {
                people.push((read_string(bytes, &mut pos, 1, MAX_AUTHOR)?, read_answer(bytes, &mut pos)?));
            }
            Answered::People { meeting, people, more }
        }
        3 => {
            let more = read_bool(bytes, &mut pos)?;
            let count = read_count(bytes, &mut pos, MAX_ANSWERED)?;
            let mut all = Vec::new();
            for _ in 0..count {
                let (meeting, person) = (read_u64(bytes, &mut pos)?, read_string(bytes, &mut pos, 1, MAX_AUTHOR)?);
                all.push(Proposal { meeting, person, start_ms: read_u64(bytes, &mut pos)? });
            }
            Answered::Proposals { all, more }
        }
        other => return Err(CodecError::BadKind(other)),
    };
    if pos == bytes.len() { Ok((id, answered)) } else { Err(CodecError::TrailingBytes) }
}

fn code(answer: Option<Answer>) -> u8 {
    answer.map_or(0, Answer::code)
}

fn read_answer(bytes: &[u8], pos: &mut usize) -> Result<Option<Answer>, CodecError> {
    let [code] = read_array::<1>(bytes, pos)?;
    Answer::from_code(code)
}

fn read_u16(bytes: &[u8], pos: &mut usize) -> Result<u16, CodecError> {
    Ok(u16::from_be_bytes(read_array::<2>(bytes, pos)?))
}

fn write_count(out: &mut Vec<u8>, count: Option<usize>, most: usize) -> Result<(), CodecError> {
    let count = count.filter(|count| *count <= most).and_then(|count| u16::try_from(count).ok()).ok_or(CodecError::FieldLength)?;
    out.extend_from_slice(&count.to_be_bytes());
    Ok(())
}

fn read_count(bytes: &[u8], pos: &mut usize, most: usize) -> Result<u16, CodecError> {
    let count = read_u16(bytes, pos)?;
    if usize::from(count) <= most { Ok(count) } else { Err(CodecError::FieldLength) }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};

    #[test]
    fn what_is_asked_about_answers_survives_the_wire_and_is_not_read_when_cut_or_too_long() {
        let acts = [
            AnswerAct::Give { meetings: vec![4, 5], answer: Some(Answer::Maybe) },
            AnswerAct::Give { meetings: vec![4], answer: None },
            AnswerAct::Between { from_ms: 1, to_ms: 2 },
            AnswerAct::Of { meeting: 9 },
            AnswerAct::Propose { meeting: 9, start_ms: Some(5) },
            AnswerAct::Propose { meeting: 9, start_ms: None },
            AnswerAct::Proposed { meeting: 9 },
            AnswerAct::ProposedBetween { from_ms: 1, to_ms: 2 },
        ];
        for act in acts {
            let request = Request::MeetingAnswers(act);
            let bytes = encode_request(7, &request).unwrap();
            assert_eq!(decode_request(&bytes).unwrap(), (7, request));
            for end in 0..bytes.len() {
                assert!(decode_request(&bytes[..end]).is_err(), "{end}");
            }
            assert!(decode_request(&[&bytes[..], &[0]].concat()).is_err());
        }
        let many = |count| Request::MeetingAnswers(AnswerAct::Give { meetings: vec![1; count], answer: None });
        assert!(encode_request(1, &many(MAX_OCCURRENCES)).is_ok());
        assert!(encode_request(1, &many(MAX_OCCURRENCES + 1)).is_err() && encode_request(1, &many(0)).is_err());
        let mut bytes = encode_request(1, &many(1)).unwrap();
        bytes[7..9].copy_from_slice(&[0, 0]);
        assert_eq!(decode_request(&bytes[..9]), Err(CodecError::FieldLength));
        bytes[7..9].copy_from_slice(&[0xff, 0xff]);
        assert_eq!(decode_request(&bytes), Err(CodecError::FieldLength), "refused before anything is read");
        bytes[6] = 7;
        assert_eq!(decode_request(&bytes), Err(CodecError::BadKind(7)));
    }

    #[test]
    fn an_answers_frame_survives_the_wire_and_nothing_else_is_one() {
        let person = |n: usize| (format!("p{n}@example.org"), Answer::from_code((n % 4) as u8).unwrap());
        let tally = Tally { meeting: 3, mine: Some(Answer::No), yes: 1, maybe: 2, no: 300 };
        let all = ["bo@example.org", "cy@example.org"].map(|person| Proposal { meeting: 3, person: person.to_owned(), start_ms: 8 });
        let both = [
            Answered::Proposals { all: all.into(), more: true },
            Answered::Tallies(vec![tally, Tally { meeting: 4, mine: None, ..tally }]),
            Answered::People { meeting: 3, people: (0..4).map(person).collect(), more: true },
        ];
        for answered in both {
            let bytes = encode_answers(9, &answered).unwrap();
            assert_eq!(decode_answers(&bytes).unwrap(), (9, answered.clone()));
            for end in 0..bytes.len() {
                assert!(decode_answers(&bytes[..end]).is_err(), "{end}");
            }
            assert_eq!(decode_answers(&[&bytes[..], &[0]].concat()), Err(CodecError::TrailingBytes));
            let mut other = bytes;
            other[0] = crate::series::SERIES_TAG;
            assert!(decode_answers(&other).is_err());
        }
        assert!(encode_answers(9, &Answered::Tallies(vec![tally; MAX_OCCURRENCES + 1])).is_err());
        let crowd = |count| Answered::People { meeting: 3, people: (0..count).map(person).collect(), more: false };
        assert!(encode_answers(9, &crowd(MAX_ANSWERED)).is_ok() && encode_answers(9, &crowd(MAX_ANSWERED + 1)).is_err());
    }
}
