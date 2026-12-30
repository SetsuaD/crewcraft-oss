//! Polls in a room (task T488).
//!
//! Owns: what each poll asks and who chose what (`Server::polls`), and who may choose, close and read. A poll is posted as an
//! ordinary message by `durable`; its record carries the poll too. Used by `connection`.
//!
//! A deleted poll is kept out of every answer, as its message is. Who chose what is told only for a poll that says so.

use std::collections::{BTreeMap, HashMap};

use crewcraft_proto::polls::{Answer, MAX_NAMED, MAX_POLLS, NewPoll, Poll, Polls as Shown};

use crate::durable::{DurableError, DurableServer};
use crate::op::Op;
use crate::room::Role;
use crate::room_service::ServiceError;
use crate::server::ServerError;

/// The most polls of one room that can be open.
pub const MAX_OPEN_POLLS: usize = 20;

#[derive(Debug, Default)]
pub(crate) struct Polls {
    rooms: HashMap<String, InRoom>,
    /// The poll whose message is being posted.
    next: Option<NewPoll>,
}

#[derive(Debug, Default)]
struct InRoom {
    /// How often a poll here was asked, chosen in or closed.
    changes: u64,
    polls: BTreeMap<u64, Kept>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Kept {
    poll: NewPoll,
    author: String,
    votes: BTreeMap<String, u16>,
    closed: bool,
}

/// Why nothing was asked, chosen or closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PollError {
    /// `MAX_OPEN_POLLS` are open.
    TooMany,
    /// There is no such poll in the room, or it was deleted.
    NoSuchPoll,
    Closed,
    Durable(DurableError),
}

impl From<DurableError> for PollError {
    fn from(error: DurableError) -> Self {
        Self::Durable(error)
    }
}

impl From<ServerError> for PollError {
    fn from(error: ServerError) -> Self {
        Self::Durable(DurableError::Server(error))
    }
}

impl From<ServiceError> for PollError {
    fn from(error: ServiceError) -> Self {
        ServerError::Service(error).into()
    }
}

impl Polls {
    pub(crate) fn has(&self, slug: &str, cursor: u64) -> bool {
        self.rooms.get(slug).is_some_and(|room| room.polls.contains_key(&cursor))
    }

    /// Keep `poll`, asked by `author` with the message at `cursor`.
    pub(crate) fn keep(&mut self, slug: &str, author: &str, cursor: u64, poll: NewPoll) {
        let room = self.rooms.entry(slug.to_owned()).or_default();
        room.changes += 1;
        room.polls.insert(cursor, Kept { poll, author: author.to_owned(), votes: BTreeMap::new(), closed: false });
    }

    pub(crate) fn vote(&mut self, slug: &str, user: &str, cursor: u64, choices: u16) {
        if let Some(room) = self.rooms.get_mut(slug)
            && let Some(kept) = room.polls.get_mut(&cursor)
        {
            room.changes += 1;
            if choices == 0 {
                kept.votes.remove(user);
            } else {
                kept.votes.insert(user.to_owned(), choices);
            }
        }
    }

    pub(crate) fn close(&mut self, slug: &str, cursor: u64) {
        if let Some(room) = self.rooms.get_mut(slug)
            && let Some(kept) = room.polls.get_mut(&cursor)
        {
            room.changes += 1;
            kept.closed = true;
        }
    }

    /// What to write for the post `op`, and the poll it asks.
    pub(crate) fn written(&mut self, op: &Op) -> Option<(NewPoll, Op)> {
        let poll = self.next.take()?;
        Some((poll.clone(), Op::Poll { poll, post: Box::new(op.clone()) }))
    }
}

impl Kept {
    fn shown(&self, cursor: u64, user: &str, moderates: bool) -> Poll {
        let count = |at: usize| u32::try_from(self.votes.values().filter(|choices| *choices >> at & 1 == 1).count()).unwrap_or(u32::MAX);
        Poll {
            cursor,
            question: self.poll.question.clone(),
            choices: self.poll.choices.iter().enumerate().map(|(at, choice)| (choice.clone(), count(at))).collect(),
            several: self.poll.several,
            named: self.poll.named,
            closed: self.closed,
            may_close: !self.closed && (moderates || self.author == user),
            people: u32::try_from(self.votes.len()).unwrap_or(u32::MAX),
            mine: self.votes.get(user).copied().unwrap_or(0),
        }
    }
}

impl DurableServer {
    /// Ask `poll` in room `slug`, in a message that says it; its cursor.
    pub fn post_poll(&mut self, slug: &str, author: &str, poll: &NewPoll, now_ms: u64) -> Result<u64, PollError> {
        self.check_alive()?;
        self.server.room(slug)?.may_post(author)?;
        if poll.problem().is_some() {
            return Err(ServiceError::NotAllowed.into());
        }
        let open = |(cursor, kept): (&u64, &Kept)| !kept.closed && self.is_live_post(slug, author, *cursor);
        if self.server.polls.rooms.get(slug).is_some_and(|room| room.polls.iter().filter(|poll| open(*poll)).count() >= MAX_OPEN_POLLS) {
            return Err(PollError::TooMany);
        }
        self.server.polls.next = Some(poll.clone());
        let posted = self.post(slug, author, &poll.message(), now_ms);
        // A refused post took no poll.
        self.server.polls.next = None;
        Ok(posted?)
    }

    /// The polls whose message is there, by room and number (task T578).
    pub(crate) fn live_polls(&self) -> BTreeMap<(&str, u64), &Kept> {
        let all = self.server.polls.rooms.iter().flat_map(|(slug, room)| room.polls.iter().map(move |(at, kept)| ((slug.as_str(), *at), kept)));
        all.filter(|((slug, at), _)| self.previews.get(*slug).is_some_and(|room| room.contains_key(at))).collect()
    }

    /// The open poll at `cursor`, which `user` can take part in.
    fn open_poll(&self, slug: &str, user: &str, cursor: u64) -> Result<&Kept, PollError> {
        self.check_alive()?;
        self.server.room(slug)?.may_write(user)?;
        let kept = self.server.polls.rooms.get(slug).and_then(|room| room.polls.get(&cursor));
        let kept = kept.filter(|_| self.is_live_post(slug, user, cursor)).ok_or(PollError::NoSuchPoll)?;
        if kept.closed { Err(PollError::Closed) } else { Ok(kept) }
    }

    /// `user` chooses `choices` in the poll at `cursor`, and none of the others; none at all takes an earlier choice back.
    pub fn vote(&mut self, slug: &str, user: &str, cursor: u64, choices: u16, now_ms: u64) -> Result<(), PollError> {
        let kept = self.open_poll(slug, user, cursor)?;
        if !kept.poll.takes(choices) {
            return Err(ServiceError::NotAllowed.into());
        }
        if kept.votes.get(user).copied().unwrap_or(0) == choices {
            return Ok(());
        }
        if !self.server.take_token(user, now_ms) {
            return Err(ServerError::RateLimited.into());
        }
        self.record(&Op::Vote { slug: slug.to_owned(), user: user.to_owned(), cursor, choices })?;
        self.server.polls.vote(slug, user, cursor, choices);
        Ok(())
    }

    /// End the poll at `cursor`: whoever asked it can, and an admin or owner of the room.
    pub fn close_poll(&mut self, slug: &str, user: &str, cursor: u64) -> Result<(), PollError> {
        let author = self.open_poll(slug, user, cursor)?.author == user;
        if !author && !self.moderates_room(slug, user)? {
            return Err(ServiceError::NotAllowed.into());
        }
        self.record(&Op::ClosePoll { slug: slug.to_owned(), user: user.to_owned(), cursor })?;
        self.server.polls.close(slug, cursor);
        Ok(())
    }

    fn moderates_room(&self, slug: &str, user: &str) -> Result<bool, PollError> {
        Ok(self.server.room(slug)?.role(user).is_some_and(|role| role >= Role::Admin))
    }

    /// The polls of room `slug` as `user` reads them, unless nothing changed since `version`: the open ones and the newest of
    /// the others, `MAX_POLLS` together, in the order of the room; and who chose what in the one at `names`.
    pub fn polls(&self, slug: &str, user: &str, version: u64, names: u64) -> Result<Answer, PollError> {
        self.check_alive()?;
        let room = self.server.room(slug)?;
        if room.role(user).is_none() {
            return Err(ServerError::NoSuchRoom.into());
        }
        let Some(here) = self.server.polls.rooms.get(slug) else {
            let polls = (version != 1).then(|| Shown { polls: Vec::new(), names: Vec::new() });
            return Ok(Answer { version: 1, polls });
        };
        let mut live: Vec<(&u64, &Kept)> = here.polls.iter().filter(|(cursor, _)| self.is_live_post(slug, user, **cursor)).collect();
        // Every change counts, and so does every poll that was deleted.
        let now = 1 + here.changes + (here.polls.len() - live.len()) as u64;
        if version == now {
            return Ok(Answer { version: now, polls: None });
        }
        let named = live.iter().find(|(cursor, kept)| **cursor == names && kept.poll.named);
        let chosen = named.into_iter().flat_map(|(_, kept)| {
            let of =
                |at: usize| kept.votes.iter().filter(move |(_, choices)| *choices >> at & 1 == 1).map(move |(person, _)| (at as u8, person.clone()));
            (0..kept.poll.choices.len()).flat_map(of)
        });
        let names = chosen.take(MAX_NAMED).collect();
        live.sort_by_key(|(cursor, kept)| (kept.closed, std::cmp::Reverse(**cursor)));
        live.truncate(MAX_POLLS);
        live.sort_by_key(|(cursor, _)| **cursor);
        let moderates = self.moderates_room(slug, user)?;
        let polls = live.into_iter().map(|(cursor, kept)| kept.shown(*cursor, user, moderates)).collect();
        Ok(Answer { version: now, polls: Some(Shown { polls, names }) })
    }
}
