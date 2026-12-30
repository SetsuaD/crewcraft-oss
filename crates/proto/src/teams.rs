//! Teams and their channels (task T533, REQUIREMENTS 2.2 "Teams and channels"). Announced by `more::TEAMS`, and what is said
//! of channels shared by several teams by `more::SHARED` (task T539).
//!
//! Owns: the requests' fields, the teams frame, the shared channels frame and their limits. Used by the server's `teams`
//! and `connection`, and by
//! the client's session.
//!
//! A channel is a room, and everything a room can do goes by the requests for rooms. The people of a team are the people
//! of its General room: `members::ListMembers` and `ChangeMember` of that room are the team's, and the server gives every
//! other channel the same people, but for the private ones (task T536): their people are their own, changed there, and
//! always some of the team's.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8):
//! - request `Team` with `TeamAsk::Create` (`request::CREATE_TEAM`, tag 99): `str name | u16 n | n × str address`, the
//!   fields of a `CreateRoom`. Answered `Ok { cursor: 0 }` and then the room frame of `new_room`: the team's General room.
//! - request `Team` with `TeamAsk::AddChannel` (`request::ADD_CHANNEL`, tag 100): `str team | str name`, answered in the
//!   same way: the new channel. With `private` it is `request::ADD_PRIVATE_CHANNEL`, tag 102 (task T536), of the same
//!   fields.
//! - request `Team` with `TeamAsk::Rename` (`request::RENAME_TEAM`, tag 101): `str team | str name`, answered `Ok {
//!   cursor }`: the line in General that says so, or its head when the team has that name.
//! - request `Team` with `TeamAsk::CreateLike` (`request::CREATE_TEAM_LIKE`, tag 115), announced by `more::LIKE_TEAMS` (task
//!   T556): the fields of a `Create`, then `str like`, the short name of a team of the person's. Answered as a `Create`.
//! - teams frame: `u8 tag (175) | u32 id | u16 n | n × (str team | str name | u8 role | u16 k | k × (str room | u8 kind))`,
//!   the last of the frames after a room list, with its id: the teams the person is in, strictly ordered by `team`, their
//!   role there (`members::MemberRole`), and those of the listed rooms that are its channels, in the order to show them.
//!   `kind` is 0 for General, 1 for a channel of the whole team and 2 for a private one, which only its people are told of.
//! - request `Team` with `TeamAsk::Share` (`request::SHARE_CHANNEL`, tag 103): `str room | str team | u8 on (0 or 1)`,
//!   answered `Ok { cursor }`: the line in the channel that says so, or its head when that is how it is.
//! - shared channels frame: `u8 tag (177) | u32 id | u16 n | n × (str room | u8 k | k × (str team | str name))`, before the
//!   teams frame, with its id: those of the listed rooms that are channels of more than one team, and which, by short name
//!   and name, the one the channel was made in first. In the teams frame such a channel is under one team: that first one
//!   for whoever is in it, else another they are in.

use std::collections::BTreeSet;

use crate::members::MemberRole;
use crate::message::{CodecError, MAX_NAME};
use crate::new_room::{MAX_ROOM_NAME, MAX_ROOM_PEOPLE, read_people, write_people};
use crate::request::{MAX_ROOMS, read_array, read_bool, read_string, read_u32, write_str};

/// The first byte of a teams frame.
pub const TEAMS_TAG: u8 = 175;
/// The first byte of a shared channels frame.
pub const SHARED_TAG: u8 = 177;
/// The most teams a channel is shared with, besides its own: as many as fit the frame when every room is such a channel.
pub const MAX_SHARED_WITH: usize = 5;

/// What a person asks of teams.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TeamAsk {
    /// Make a team with these people. The one who asks owns it.
    Create {
        name: String,
        people: Vec<String>,
    },
    /// The same, with channels of the names, topics and rules that those of the team `like` have now, but for private ones
    /// and those of other teams (task T556).
    CreateLike {
        name: String,
        people: Vec<String>,
        like: String,
    },
    AddChannel {
        team: String,
        name: String,
        /// Only for the people who are put in it (task T536), the one who asks being the first.
        private: bool,
    },
    Rename {
        team: String,
        name: String,
    },
    /// Let everyone in `team` into the channel `room` of another team, or no longer (task T539).
    Share {
        room: String,
        team: String,
        on: bool,
    },
}

/// Which of a team's channels one is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelKind {
    /// The one every team has. Its people are the team's.
    General,
    /// Everyone in the team is in it.
    Whole,
    /// Some of the team's people are in it (task T536).
    Private,
}

/// One team, as a person in it is told of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Team {
    /// Its short name, which never changes.
    pub team: String,
    pub name: String,
    pub role: MemberRole,
    pub channels: Vec<(String, ChannelKind)>,
}

/// A channel of several teams.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedChannel {
    pub room: String,
    /// The short name and the name of each, the team the channel was made in first.
    pub teams: Vec<(String, String)>,
}

impl TeamAsk {
    /// Append the fields after the tag and the id.
    pub(crate) fn write(&self, out: &mut Vec<u8>) -> Result<(), CodecError> {
        match self {
            Self::Create { name, people } | Self::CreateLike { name, people, .. } => {
                if people.len() > MAX_ROOM_PEOPLE {
                    return Err(CodecError::FieldLength);
                }
                write_str(out, name, 1, MAX_ROOM_NAME)?;
                write_people(out, people)?;
                if let Self::CreateLike { like, .. } = self { write_str(out, like, 1, MAX_NAME) } else { Ok(()) }
            }
            Self::AddChannel { team, name, .. } | Self::Rename { team, name } => {
                write_str(out, team, 1, MAX_NAME)?;
                write_str(out, name, 1, MAX_ROOM_NAME)
            }
            Self::Share { room, team, on } => {
                write_str(out, room, 1, MAX_NAME)?;
                write_str(out, team, 1, MAX_NAME)?;
                out.push(u8::from(*on));
                Ok(())
            }
        }
    }

    pub(crate) fn read_share(bytes: &[u8], pos: &mut usize) -> Result<Self, CodecError> {
        let (room, team) = (read_string(bytes, pos, 1, MAX_NAME)?, read_string(bytes, pos, 1, MAX_NAME)?);
        Ok(Self::Share { room, team, on: read_bool(bytes, pos)? })
    }

    pub(crate) fn read_create(bytes: &[u8], pos: &mut usize) -> Result<Self, CodecError> {
        Ok(Self::Create { name: read_string(bytes, pos, 1, MAX_ROOM_NAME)?, people: read_people(bytes, pos, MAX_ROOM_PEOPLE)? })
    }

    pub(crate) fn read_create_like(bytes: &[u8], pos: &mut usize) -> Result<Self, CodecError> {
        let (name, people) = (read_string(bytes, pos, 1, MAX_ROOM_NAME)?, read_people(bytes, pos, MAX_ROOM_PEOPLE)?);
        Ok(Self::CreateLike { name, people, like: read_string(bytes, pos, 1, MAX_NAME)? })
    }

    /// The team and the name of an `AddChannel` or a `Rename`.
    pub(crate) fn read_names(bytes: &[u8], pos: &mut usize) -> Result<(String, String), CodecError> {
        Ok((read_string(bytes, pos, 1, MAX_NAME)?, read_string(bytes, pos, 1, MAX_ROOM_NAME)?))
    }
}

/// Encode the teams frame with the id of the `ListRooms` it follows. `FieldLength` for more than `MAX_ROOMS` teams or
/// channels, or a name outside its length; `BadKind(TEAMS_TAG)` for teams not strictly ordered, or a channel listed twice.
pub fn encode_teams(id: u32, teams: &[Team]) -> Result<Vec<u8>, CodecError> {
    check(teams)?;
    let count = |count: usize| u16::try_from(count).map(u16::to_be_bytes).map_err(|_| CodecError::FieldLength);
    let mut out = vec![TEAMS_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&count(teams.len())?);
    for team in teams {
        write_str(&mut out, &team.team, 1, MAX_NAME)?;
        write_str(&mut out, &team.name, 1, MAX_ROOM_NAME)?;
        out.push(team.role.code());
        out.extend_from_slice(&count(team.channels.len())?);
        for (room, kind) in &team.channels {
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.push(match kind {
                ChannelKind::General => 0,
                ChannelKind::Whole => 1,
                ChannelKind::Private => 2,
            });
        }
    }
    Ok(out)
}

/// Decode exactly one teams frame: its request id and the teams.
pub fn decode_teams(bytes: &[u8]) -> Result<(u32, Vec<Team>), CodecError> {
    let mut pos = 0;
    let [tag] = read_array(bytes, &mut pos)?;
    if tag != TEAMS_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let count = |pos: &mut usize| match usize::from(u16::from_be_bytes(read_array(bytes, pos)?)) {
        count if count > MAX_ROOMS => Err(CodecError::FieldLength),
        count => Ok(count),
    };
    let mut teams = Vec::new();
    for _ in 0..count(&mut pos)? {
        let team = read_string(bytes, &mut pos, 1, MAX_NAME)?;
        let name = read_string(bytes, &mut pos, 1, MAX_ROOM_NAME)?;
        let [role] = read_array(bytes, &mut pos)?;
        let role = MemberRole::from_code(role).ok_or(CodecError::BadKind(role))?;
        let mut channels = Vec::new();
        for _ in 0..count(&mut pos)? {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let kind = match read_array(bytes, &mut pos)? {
                [0] => ChannelKind::General,
                [1] => ChannelKind::Whole,
                [2] => ChannelKind::Private,
                [other] => return Err(CodecError::BadKind(other)),
            };
            channels.push((room, kind));
        }
        teams.push(Team { team, name, role, channels });
    }
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    check(&teams)?;
    Ok((id, teams))
}

fn check(teams: &[Team]) -> Result<(), CodecError> {
    let mut rooms = BTreeSet::new();
    if teams.len() > MAX_ROOMS || teams.iter().map(|team| team.channels.len()).sum::<usize>() > MAX_ROOMS {
        return Err(CodecError::FieldLength);
    }
    let ordered = teams.is_sorted_by(|a, b| a.team < b.team);
    let once = teams.iter().flat_map(|team| &team.channels).all(|(room, _)| rooms.insert(room));
    if ordered && once { Ok(()) } else { Err(CodecError::BadKind(TEAMS_TAG)) }
}

/// Encode the shared channels frame with the id of the `ListRooms` it follows. `FieldLength` for more than `MAX_ROOMS`
/// channels, or a name outside its length; `BadKind(SHARED_TAG)` for a channel listed twice, or one that is not in two teams
/// or is in more than `MAX_SHARED_WITH` others, or in one twice.
pub fn encode_shared(id: u32, channels: &[SharedChannel]) -> Result<Vec<u8>, CodecError> {
    check_shared(channels)?;
    let mut out = vec![SHARED_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&u16::try_from(channels.len()).map_err(|_| CodecError::FieldLength)?.to_be_bytes());
    for channel in channels {
        write_str(&mut out, &channel.room, 1, MAX_NAME)?;
        out.push(u8::try_from(channel.teams.len()).map_err(|_| CodecError::FieldLength)?);
        for (team, name) in &channel.teams {
            write_str(&mut out, team, 1, MAX_NAME)?;
            write_str(&mut out, name, 1, MAX_ROOM_NAME)?;
        }
    }
    Ok(out)
}

/// Decode exactly one shared channels frame: its request id and the channels.
pub fn decode_shared(bytes: &[u8]) -> Result<(u32, Vec<SharedChannel>), CodecError> {
    let mut pos = 0;
    let [tag] = read_array(bytes, &mut pos)?;
    if tag != SHARED_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let count = usize::from(u16::from_be_bytes(read_array(bytes, &mut pos)?));
    if count > MAX_ROOMS {
        return Err(CodecError::FieldLength);
    }
    let mut channels = Vec::new();
    for _ in 0..count {
        let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
        let [among] = read_array(bytes, &mut pos)?;
        let mut teams = Vec::new();
        for _ in 0..among {
            teams.push((read_string(bytes, &mut pos, 1, MAX_NAME)?, read_string(bytes, &mut pos, 1, MAX_ROOM_NAME)?));
        }
        channels.push(SharedChannel { room, teams });
    }
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    check_shared(&channels)?;
    Ok((id, channels))
}

fn check_shared(channels: &[SharedChannel]) -> Result<(), CodecError> {
    if channels.len() > MAX_ROOMS {
        return Err(CodecError::FieldLength);
    }
    let mut rooms = BTreeSet::new();
    let sound = |channel: &SharedChannel| {
        let teams: BTreeSet<_> = channel.teams.iter().map(|(team, _)| team).collect();
        teams.len() == channel.teams.len() && (2..=1 + MAX_SHARED_WITH).contains(&teams.len())
    };
    let sound = channels.iter().all(|channel| rooms.insert(&channel.room) && sound(channel));
    if sound { Ok(()) } else { Err(CodecError::BadKind(SHARED_TAG)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};

    fn team(team: &str, channels: &[(&str, ChannelKind)]) -> Team {
        let channels = channels.iter().map(|(room, kind)| ((*room).to_owned(), *kind)).collect();
        Team { team: team.to_owned(), name: "Field crew".to_owned(), role: MemberRole::Owner, channels }
    }

    #[test]
    fn the_requests_and_the_frame_round_trip_and_refuse_cuts_and_extra_bytes() -> Result<(), CodecError> {
        for ask in [
            TeamAsk::Create { name: "Field crew".into(), people: vec!["bo@example.org".into()] },
            TeamAsk::CreateLike { name: "Field crew".into(), people: vec!["bo@example.org".into()], like: "office".into() },
            TeamAsk::AddChannel { team: "field-crew".into(), name: "Site visits".into(), private: false },
            TeamAsk::AddChannel { team: "field-crew".into(), name: "Pay".into(), private: true },
            TeamAsk::Rename { team: "field-crew".into(), name: "Crew".into() },
            TeamAsk::Share { room: "field-crew-site".into(), team: "office".into(), on: true },
            TeamAsk::Share { room: "field-crew-site".into(), team: "office".into(), on: false },
        ] {
            let request = Request::Team(ask);
            let bytes = encode_request(3, &request)?;
            assert_eq!(decode_request(&bytes)?, (3, request));
            assert!((0..bytes.len()).all(|end| decode_request(&bytes[..end]).is_err()));
            assert_eq!(decode_request(&[bytes, vec![0]].concat()), Err(CodecError::TrailingBytes));
        }
        let teams =
            vec![team("a", &[("a-general", ChannelKind::General), ("a-site", ChannelKind::Whole), ("a-pay", ChannelKind::Private)]), team("b", &[])];
        let bytes = encode_teams(4, &teams)?;
        assert_eq!(decode_teams(&bytes)?, (4, teams));
        assert!((0..bytes.len()).all(|end| decode_teams(&bytes[..end]).is_err()));
        assert_eq!(decode_teams(&[bytes, vec![0]].concat()), Err(CodecError::TrailingBytes));
        Ok(())
    }

    #[test]
    fn a_team_or_a_channel_twice_and_more_than_a_person_can_have_are_refused() {
        let twice = Err(CodecError::BadKind(TEAMS_TAG));
        assert_eq!(encode_teams(1, &[team("a", &[]), team("a", &[])]), twice);
        assert_eq!(encode_teams(1, &[team("a", &[("x", ChannelKind::General)]), team("b", &[("x", ChannelKind::Whole)])]), twice);
        let many: Vec<_> = (0..=MAX_ROOMS).map(|at| team(&format!("t{at:04}"), &[])).collect();
        assert!(encode_teams(1, &many[1..]).is_ok());
        assert_eq!(encode_teams(1, &many), Err(CodecError::FieldLength));
    }

    #[test]
    fn the_shared_channels_round_trip_and_only_sound_ones_and_the_most_there_can_be_fit() -> Result<(), CodecError> {
        let shared = |room: &str, teams: &[&str]| SharedChannel {
            room: room.to_owned(),
            teams: teams.iter().map(|team| ((*team).to_owned(), format!("Team {team}"))).collect(),
        };
        let channels = vec![shared("a-site", &["b", "a"]), shared("b-plans", &["b", "a", "c"])];
        let bytes = encode_shared(4, &channels)?;
        assert_eq!(decode_shared(&bytes)?, (4, channels));
        assert!((0..bytes.len()).all(|end| decode_shared(&bytes[..end]).is_err()));
        assert_eq!(decode_shared(&[bytes, vec![0]].concat()), Err(CodecError::TrailingBytes));
        let six = ["a", "b", "c", "d", "e", "f"];
        for bad in [shared("x", &["a"]), shared("x", &["a", "b", "a"]), shared("x", &[&six[..], &["g"]].concat())] {
            assert_eq!(encode_shared(1, &[bad]), Err(CodecError::BadKind(SHARED_TAG)));
        }
        assert_eq!(encode_shared(1, &[shared("x", &six), shared("x", &six)]), Err(CodecError::BadKind(SHARED_TAG)));
        let long = |at: usize| SharedChannel {
            room: format!("{at:0>MAX_NAME$}"),
            teams: six.iter().map(|team| (format!("{team:x>MAX_NAME$}"), "n".repeat(MAX_ROOM_NAME))).collect(),
        };
        let most: Vec<_> = (0..MAX_ROOMS).map(long).collect();
        assert!(encode_shared(1, &most)?.len() <= crate::frame::MAX_FRAME);
        Ok(())
    }

    #[test]
    fn the_most_there_can_be_fits_a_frame() -> Result<(), CodecError> {
        let long = |at: usize| format!("{at:0>MAX_NAME$}");
        let full = |at: usize| Team { name: "n".repeat(MAX_ROOM_NAME), ..team(&long(at), &[(&long(at), ChannelKind::General)]) };
        let teams: Vec<_> = (0..MAX_ROOMS).map(full).collect();
        assert!(encode_teams(1, &teams)?.len() < crate::frame::MAX_FRAME);
        Ok(())
    }
}
