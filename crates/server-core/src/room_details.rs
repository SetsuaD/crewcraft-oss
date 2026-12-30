//! A room's name and topic, whether it is archived (T509) and who can write in it (T521): changing them, and what they are
//! for the rooms a person lists (T319c, REQUIREMENTS 2.2 "Group rooms").
//!
//! Owns: `DurableServer::describe_room`, the replay of its record (`replay`, called by `DurableServer::open`), the
//! words of the line a change writes in the room, the topic's own rules (`clean_topic`; the name's are `room_name`'s),
//! and the details frame's rows (`of`). Called by `connection`. The wire is `crewcraft_proto::room_details`.
//!
//! To archive the General room of a team is to archive the team, with every channel of it (T538).
//!
//! A room's short name never changes: the journal, cursors, settings, search and every request go by it. A rename
//! changes only the name people read.
//!
//! Every refusal is made here, on the live request only, so a journal written under other rules still replays.

use crewcraft_proto::members::Changes;
use crewcraft_proto::new_room::MAX_ROOM_NAME;
use crewcraft_proto::posting::{Posting, Rule};
use crewcraft_proto::room_details::{ARCHIVED, Detail, MAX_ROOM_TOPIC, RoomDetail, hidden};
use crewcraft_proto::teams::ChannelKind;

use crate::durable::{DurableError, DurableServer};
use crate::op::Op;
use crate::room::Role;
use crate::server::{Server, ServerError};

/// The most characters a topic has.
pub const MAX_TOPIC_CHARS: usize = 200;

/// Why a room's name or topic was not changed. Nothing changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DescribeError {
    /// No such room, or the asker is not in it.
    NoSuchRoom,
    /// The room is a direct message, someone's notes or an archive: it is named for its people. Or it is a channel that is
    /// archived with its team, and is restored with it (task T538).
    Fixed,
    /// The asker is not an admin or an owner of the room.
    NotAllowed,
    /// The name or the topic is not one a room may have.
    BadText,
    /// Another channel of the room's team has this name (task T533).
    NameTaken,
    /// There is a call in the room, or in a channel of the team, which cannot be archived until it is over (task T509).
    InCall,
    /// The asker's message bucket is empty.
    RateLimited,
    /// The journal failed (the server is then poisoned), or the room refused what the checks let through.
    Durable(DurableError),
}

/// The cleaned topic: one line, every run of whitespace one space, none at either end, at most `MAX_TOPIC_CHARS`
/// characters. `None` for a control character anywhere, or for more. Empty means no topic.
pub fn clean_topic(topic: &str) -> Option<String> {
    if topic.chars().any(char::is_control) {
        return None;
    }
    let cleaned = topic.split_whitespace().collect::<Vec<_>>().join(" ");
    (cleaned.chars().count() <= MAX_TOPIC_CHARS).then_some(cleaned)
}

/// The text as the room will have it, or `None` when it is not one a room may have. Nothing in it draws nothing or
/// turns the text around (`hidden`), so a name is not made to read like another by a character nobody sees.
fn cleaned(what: Detail, text: &str) -> Option<String> {
    if text.chars().any(hidden) {
        return None;
    }
    match what {
        Detail::Name => crate::room_name::validate(text).ok(),
        Detail::Topic => clean_topic(text),
        Detail::Archived => (text.is_empty() || text == ARCHIVED).then(|| text.to_owned()),
        Detail::Posting => Posting::from_text(text).map(|rule| rule.text().to_owned()),
    }
}

/// The words of the line for a change `actor` made, in the General room of a `team` or any other.
fn line(actor: &str, what: Detail, text: &str, team: bool) -> String {
    let room = if team { "team" } else { "room" };
    match what {
        Detail::Name => format!("{actor} renamed the room to {text}."),
        Detail::Archived if text.is_empty() => format!("{actor} restored the {room}."),
        Detail::Archived => format!("{actor} archived the {room}."),
        Detail::Posting => match Posting::from_text(text).unwrap_or_default() {
            Posting::Everyone => format!("{actor} let everyone write in this room."),
            Posting::Replies => format!("{actor} let only admins start posts in this room. Everyone can reply."),
            Posting::Admins => format!("{actor} let only admins write in this room."),
        },
        Detail::Topic if text.is_empty() => format!("{actor} removed the topic."),
        Detail::Topic => format!("{actor} changed the topic to {text}."),
    }
}

/// Apply a `Describe` record at start-up, as the change that wrote it did: `None` once applied, any other record
/// handed back untouched. `Err` means the journal does not match (corrupt).
pub(crate) fn replay(server: &mut Server, op: Op) -> Result<Option<Op>, ()> {
    match op {
        Op::Describe { slug, actor, what, text, .. } => describe(server, &slug, &actor, what, &text).map(|_| None).map_err(|_| ()),
        other => Ok(Some(other)),
    }
}

/// Whether the room is the General channel of a team.
fn is_general(server: &Server, slug: &str) -> bool {
    crate::teams::kind_of(server, slug) == Some(ChannelKind::General)
}

/// Make the change one `Describe` record describes, on a live request and on replay alike, and return the cursor of
/// its line.
pub(crate) fn describe(server: &mut Server, slug: &str, actor: &str, what: Detail, text: &str) -> Result<u64, ServerError> {
    let team = is_general(server, slug);
    let cursor = server.describe_room(slug, what, text, actor, &line(actor, what, text, team))?;
    if team && what == Detail::Archived {
        crate::teams::archive_channels(server, slug, !text.is_empty());
    }
    Ok(cursor)
}

/// The name and topic of each of the `listed` rooms, in their order. A name or topic that would not fit the frame
/// (none is stored by a live request) is left as the short name, or as no topic, so one room never costs a person their
/// whole list. A room whose details are fixed lists no topic: one it was given while they were not has no field that
/// would remove it.
///
/// Without `teams`, which the person's app then does not show, a channel's name has its team's before it (task T533).
pub fn of(server: &Server, listed: &[String], teams: bool) -> Vec<RoomDetail> {
    let detail = |room: &String| {
        let fits = |text: &&str, least: usize, most: usize| (least..=most).contains(&text.len());
        let name = if teams { server.room_name(room).map(str::to_owned) } else { crate::teams::full_name(server, room) };
        let name = name.filter(|name| fits(&name.as_str(), 1, MAX_ROOM_NAME)).unwrap_or_else(|| room.clone());
        let fixed = crate::members::own_changes(server, room) == Changes::Fixed;
        let topic = Some(server.room_topic(room)).filter(|topic| !fixed && fits(topic, 0, MAX_ROOM_TOPIC)).unwrap_or_default();
        RoomDetail { room: room.clone(), name, topic: topic.to_owned() }
    };
    listed.iter().map(detail).collect()
}

/// Which of the `listed` rooms their people archived, in their order (task T509).
pub fn archived(server: &Server, listed: &[String]) -> Vec<String> {
    listed.iter().filter(|room| server.room(room).is_ok_and(|room| room.is_put_away())).cloned().collect()
}

/// Which of the `listed` rooms do not let everyone write, in their order, for `person` (task T521).
pub fn posting(server: &Server, listed: &[String], person: &str) -> Vec<(String, Rule)> {
    let rule = |slug: &String| Some((slug.clone(), server.room(slug).ok()?.rule_for(person)));
    listed.iter().filter_map(rule).filter(|(_, rule)| rule.posting != Posting::Everyone).collect()
}

impl DurableServer {
    /// Give the room `slug` the name or the topic `text`, archive it or restore it, or say who can write in it, as `actor`, and return the cursor of
    /// the line that says so, or the room's head when the room already has it. Checks, in order: `actor` is in the room (`NoSuchRoom`
    /// otherwise, exactly as for a room that does not exist); the room is not a direct message, someone's notes or an
    /// archive, nor, to archive it or to say who writes, one that was a direct message, nor a channel archived with its team; `actor` is an admin or an owner; the text, cleaned, is one a room may have; a room that is archived has
    /// no call open, nor a team that is archived in any channel; and `actor`'s message bucket, which is asked last and only for a change the rest allows.
    pub fn describe_room(&mut self, actor: &str, slug: &str, what: Detail, text: &str, now_ms: u64) -> Result<u64, DescribeError> {
        self.check_alive().map_err(DescribeError::Durable)?;
        // A call everyone has left is over before it can be in the way.
        self.sweep_calls(now_ms).map_err(DescribeError::Durable)?;
        let room = self.server.room(slug).map_err(|_| DescribeError::NoSuchRoom)?;
        let mine = room.role(actor).ok_or(DescribeError::NoSuchRoom)?;
        // What was a direct message can become one again, where nobody could restore it.
        let changes = crate::members::own_changes(&self.server, slug);
        // The General channel of a team keeps its name (task T533), and what is archived with its team is restored with it.
        if what == Detail::Name && is_general(&self.server, slug) || what == Detail::Archived && room.is_away_with_team() {
            return Err(DescribeError::Fixed);
        }
        if changes == Changes::Fixed || matches!(what, Detail::Archived | Detail::Posting) && changes != Changes::Any {
            return Err(DescribeError::Fixed);
        }
        if mine < Role::Admin {
            return Err(DescribeError::NotAllowed);
        }
        let text = if what == Detail::Name { crate::teams::own_name(&self.server, slug, text) } else { text };
        let text = cleaned(what, text).ok_or(DescribeError::BadText)?;
        if what == Detail::Name && crate::teams::name_taken(&self.server, slug, &text) {
            return Err(DescribeError::NameTaken);
        }
        let has = match what {
            Detail::Name => self.server.room_name(slug).unwrap_or_default(),
            Detail::Topic => self.server.room_topic(slug),
            Detail::Archived => ["", ARCHIVED][usize::from(room.is_put_away())],
            Detail::Posting => room.rule_for(actor).posting.text(),
        };
        if has == text {
            return Ok(room.head());
        }
        let in_call = || crate::teams::with_followers(&self.server, slug).iter().any(|room| self.open_call(room).is_some());
        if what == Detail::Archived && !text.is_empty() && in_call() {
            return Err(DescribeError::InCall);
        }
        if !self.server.take_token(actor, now_ms) {
            return Err(DescribeError::RateLimited);
        }
        let cursor = describe(&mut self.server, slug, actor, what, &text).map_err(|error| DescribeError::Durable(DurableError::Server(error)))?;
        let record = Op::Describe { slug: slug.to_owned(), actor: actor.to_owned(), what, text, now_ms };
        self.record(&record).map_err(DescribeError::Durable)?;
        Ok(cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_topic_is_one_clean_line_of_at_most_its_length() {
        assert_eq!(clean_topic("  what we ship,\u{a0} and   when "), Some("what we ship, and when".to_owned()));
        assert_eq!(clean_topic("   "), Some(String::new()));
        assert_eq!(clean_topic("two\nlines"), None);
        assert_eq!(clean_topic(&"é".repeat(MAX_TOPIC_CHARS)).map(|topic| topic.chars().count()), Some(MAX_TOPIC_CHARS));
        assert_eq!(clean_topic(&"é".repeat(MAX_TOPIC_CHARS + 1)), None);
    }

    #[test]
    fn details_no_request_could_have_stored_do_not_cost_the_person_their_list() -> Result<(), ServerError> {
        let mut server = Server::new();
        let room = server.create_room("ana@example.org", "Plans")?;
        let listed = vec![room.clone()];
        describe(&mut server, &room, "ana@example.org", Detail::Topic, "May")?;
        assert_eq!(of(&server, &listed, true), [RoomDetail { room: room.clone(), name: "Plans".into(), topic: "May".into() }]);
        // As a journal from a server with other limits would replay them.
        describe(&mut server, &room, "ana@example.org", Detail::Name, &"n".repeat(MAX_ROOM_NAME + 1))?;
        describe(&mut server, &room, "ana@example.org", Detail::Topic, &"t".repeat(MAX_ROOM_TOPIC + 1))?;
        let details = of(&server, &listed, true);
        assert_eq!(details, [RoomDetail { room: room.clone(), name: room, topic: String::new() }]);
        assert!(crewcraft_proto::room_details::encode_details(1, &details).is_ok());
        Ok(())
    }
}
