//! Messages the server sends later (task T487).
//!
//! Owns: the messages that wait (`Server::later`), and sending them when their time has come. `connection` hands them in and
//! shows them to their author; the server program asks `due` again and again and calls `send_due`. A message is sent as
//! `durable`, `quote` and `importance` send one its author writes now, under the same rules, and has the time it was sent.
//!
//! What a service suggests to a person (`suggestions`) has its number from the same row, and becomes such a message when the
//! person sends it.
//!
//! One that repeats (task T563) brings its later times with it, worked out by the app, so the server needs no calendar and
//! no time zone. Sending it makes the first of them its next time; times that passed while it could not be sent are left
//! out, so that a room gets it once and not once for each.
//!
//! The journal has one record for a message that waits, written again when it changes, and one that both sends it and ends
//! the waiting, so that a server that stops in between never sends it twice.

use std::collections::BTreeMap;

use crewcraft_proto::later::{Act, Again, Draft, MAX_AHEAD_MS, MAX_WAITING, MIN_APART_MS, Repeat, Stopped, Waiting};
use crewcraft_proto::suggestions::{Fate, Suggest};

use crate::durable::{AttachError, DurableError, DurableServer, post_body};
use crate::op::Op;
use crate::quote::QuoteError;
use crate::room_service::{RoomService, ServiceError};
use crate::server::ServerError;
use crate::suggestions::Suggestions;

#[derive(Debug, Default)]
pub(crate) struct Later {
    /// The number of the last one there was.
    last: u64,
    waiting: BTreeMap<u64, Kept>,
    pub(crate) suggestions: Suggestions,
    /// The one whose post is being made: its record ends the waiting too.
    sending: Option<u64>,
}

/// A message that waits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    pub author: String,
    pub draft: Draft,
    /// When it is sent after `draft.at_ms`, while there is such a time.
    pub repeat: Option<Repeat>,
    pub stopped: Option<Stopped>,
}

impl Kept {
    /// Forget the times up to `until_ms`; whether there were any.
    fn skip(&mut self, until_ms: u64) -> bool {
        let Some(repeat) = &mut self.repeat else { return false };
        let before = repeat.times.len();
        repeat.times.retain(|at_ms| *at_ms > until_ms);
        let skipped = repeat.times.len() < before;
        self.repeat.take_if(|repeat| repeat.times.is_empty());
        skipped
    }

    /// It was sent: its next time, or `None` when that was the last.
    fn after(mut self) -> Option<Self> {
        self.draft.at_ms = *self.repeat.as_ref()?.times.first()?;
        self.skip(self.draft.at_ms);
        Some(self)
    }
}

/// Why a message is not kept for later, or not changed. Nothing changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaterError {
    /// The person has `MAX_WAITING` already.
    TooMany,
    /// It is not waiting any more, or never was.
    NotWaiting,
    /// The message could not be sent now either.
    Post(QuoteError),
}

impl From<DurableError> for LaterError {
    fn from(error: DurableError) -> Self {
        Self::Post(QuoteError::Durable(error))
    }
}

impl From<ServiceError> for LaterError {
    fn from(error: ServiceError) -> Self {
        DurableError::Server(ServerError::Service(error)).into()
    }
}

impl Later {
    pub(crate) fn keep(&mut self, number: u64, kept: Kept) {
        self.last = self.last.max(number);
        self.waiting.insert(number, kept);
        self.suggestions.decided(number, Fate::Later);
    }

    /// Keep what the service at `by` suggests as `number` (task T553).
    pub(crate) fn suggested(&mut self, number: u64, by: &str, suggest: Suggest, now_ms: u64) {
        self.last = self.last.max(number);
        self.suggestions.keep(number, by, suggest, now_ms);
    }

    /// Whether `number` waits for its time, or for the person it is suggested to.
    pub(crate) fn is_open(&self, number: u64) -> bool {
        self.waiting.contains_key(&number) || self.suggestions.is_open(number)
    }

    /// Whether the same messages wait in both (task T578).
    pub(crate) fn says_the_same(&self, other: &Self) -> bool {
        self.last == other.last && self.waiting == other.waiting
    }

    pub(crate) fn next(&self) -> u64 {
        self.last + 1
    }

    /// It is not sent.
    pub(crate) fn end(&mut self, number: u64) {
        self.waiting.remove(&number);
        self.suggestions.decided(number, Fate::Dropped);
    }

    /// It is sent, and waits for its next time if it has one.
    pub(crate) fn sent(&mut self, number: u64) {
        if let Some(next) = self.waiting.remove(&number).and_then(Kept::after) {
            self.waiting.insert(number, next);
        }
        self.suggestions.decided(number, Fate::Sent);
    }

    /// Whether a message that waits has `file`.
    pub(crate) fn has_file(&self, file: &[u8; 16]) -> bool {
        self.waiting.values().any(|kept| kept.draft.files.contains(file))
    }

    /// What to write for the post `op`.
    pub(crate) fn written(&mut self, op: &Op) -> Option<Op> {
        self.sending.take().map(|number| Op::SentLater { number, post: Box::new(op.clone()) })
    }
}

impl DurableServer {
    /// Whether `user` could send `draft` now.
    pub(crate) fn sendable(&self, user: &str, draft: &Draft) -> Result<(), LaterError> {
        let room = self.server().room(&draft.room).map_err(DurableError::Server)?;
        room.may_post(user)?;
        let quoting = draft.quoted.is_some();
        let text = if draft.files.is_empty() && !quoting {
            draft.text.clone()
        } else {
            post_body(&self.files, &self.attached, &draft.room, user, &draft.text, &draft.files, quoting)
                .map_err(|_| LaterError::Post(QuoteError::BadAttachment))?
        };
        RoomService::check_text(&text)?;
        Ok(())
    }

    /// Keep `draft` for `user`, to send when its time comes; its number.
    pub fn send_later(&mut self, user: &str, draft: &Draft, now_ms: u64) -> Result<u64, LaterError> {
        self.first_kept(user, draft, None, now_ms)
    }

    /// Keep `draft` for `user`, to send at its time and at each of `repeat`'s (task T563); its number. A message with files
    /// or a quote is refused: a file belongs to one message, and an answer is given once.
    pub fn send_repeatedly(&mut self, user: &str, draft: &Draft, repeat: &Repeat, now_ms: u64) -> Result<u64, LaterError> {
        let times = std::iter::once(&draft.at_ms).chain(&repeat.times);
        let apart = times.zip(&repeat.times).all(|(before, at)| at.checked_sub(*before).is_some_and(|between| between >= MIN_APART_MS));
        let ends = repeat.times.last().is_some_and(|last| *last <= now_ms.saturating_add(MAX_AHEAD_MS));
        if !(apart && ends && draft.files.is_empty() && draft.quoted.is_none()) {
            return Err(ServiceError::NotAllowed.into());
        }
        self.first_kept(user, draft, Some(repeat.clone()), now_ms)
    }

    fn first_kept(&mut self, user: &str, draft: &Draft, repeat: Option<Repeat>, now_ms: u64) -> Result<u64, LaterError> {
        self.check_alive()?;
        self.sendable(user, draft)?;
        if draft.quoted.is_some_and(|quoted| !self.is_live_post(&draft.room, user, quoted)) {
            return Err(LaterError::Post(QuoteError::NoSuchMessage));
        }
        let later = &self.server.later;
        if later.waiting.values().any(|kept| kept.draft.files.iter().any(|file| draft.files.contains(file))) {
            return Err(LaterError::Post(QuoteError::BadAttachment));
        }
        if later.waiting.values().filter(|kept| kept.author == user).count() >= MAX_WAITING {
            return Err(LaterError::TooMany);
        }
        let number = later.next();
        self.keep(number, Kept { author: user.to_owned(), draft: draft.clone(), repeat, stopped: None }, now_ms)?;
        Ok(number)
    }

    /// Write `kept` down, once the person may do something again and its time is one it can have.
    fn keep(&mut self, number: u64, kept: Kept, now_ms: u64) -> Result<(), LaterError> {
        if kept.draft.at_ms > now_ms.saturating_add(MAX_AHEAD_MS) {
            return Err(ServiceError::NotAllowed.into());
        }
        if !self.server.take_token(&kept.author, now_ms) {
            return Err(DurableError::Server(ServerError::RateLimited).into());
        }
        self.record(&Op::Later { number, kept: kept.clone() })?;
        self.server.later.keep(number, kept);
        Ok(())
    }

    /// The messages of `user` that wait, the first to be sent first, after doing `act` with one of them.
    pub fn waiting(&mut self, user: &str, act: Option<&Act>, now_ms: u64) -> Result<Vec<Waiting>, LaterError> {
        self.check_alive()?;
        if let Some(act) = act {
            let (Act::Remove(number) | Act::Change { number, .. }) = act;
            let kept = self.server.later.waiting.get(number).filter(|kept| kept.author == user).cloned();
            // A service's suggestion is one of theirs from here on, or gone.
            let suggested = kept.is_none();
            let kept = kept.or_else(|| self.suggestion(*number, user)).ok_or(LaterError::NotWaiting)?;
            if let Act::Change { at_ms, text, .. } = act {
                if suggested && self.server.later.waiting.values().filter(|kept| kept.author == user).count() >= MAX_WAITING {
                    return Err(LaterError::TooMany);
                }
                let draft = Draft { at_ms: *at_ms, text: text.clone(), ..kept.draft };
                self.sendable(user, &draft)?;
                // Its new time is in place of the times up to it.
                let mut kept = Kept { draft, stopped: None, ..kept };
                kept.skip(*at_ms);
                self.keep(*number, kept, now_ms)?;
            } else {
                self.record(&Op::LaterEnded { number: *number })?;
                self.server.later.end(*number);
            }
        }
        let mine = self.server.later.waiting.iter().filter(|(_, kept)| kept.author == user);
        let mut waiting: Vec<Waiting> = mine
            .map(|(number, Kept { draft, repeat, stopped, .. })| Waiting {
                number: *number,
                room: draft.room.clone(),
                at_ms: draft.at_ms,
                importance: draft.importance,
                quoting: draft.quoted.is_some(),
                files: u8::try_from(draft.files.len()).unwrap_or(u8::MAX),
                stopped: *stopped,
                text: draft.text.clone(),
                again: repeat.as_ref().map(|repeat| Again {
                    every: repeat.every,
                    times: u16::try_from(repeat.times.len()).unwrap_or(u16::MAX),
                    last_ms: repeat.times.last().copied().unwrap_or_default(),
                }),
            })
            .collect();
        waiting.sort_by_key(|one| (one.at_ms, one.number));
        Ok(waiting)
    }

    /// The messages whose time has come, and who wrote each of them.
    pub fn due(&self, now_ms: u64) -> Vec<(u64, String)> {
        let due = self.server.later.waiting.iter().filter(|(_, kept)| kept.stopped.is_none() && kept.draft.at_ms <= now_ms);
        let mut due: Vec<_> = due.collect();
        due.sort_by_key(|(number, kept)| (kept.draft.at_ms, **number));
        due.into_iter().map(|(number, kept)| (*number, kept.author.clone())).collect()
    }

    /// Send the message `number`, whose time has come. `may`: whether its author can still use the server. When it cannot be
    /// sent it stays, with the reason for its author to read; when the author sends too much right now, it only waits longer.
    pub fn send_due(&mut self, number: u64, may: bool, now_ms: u64) -> Result<(), DurableError> {
        self.check_alive()?;
        // Its author may have changed it since `due` named it.
        let due = |kept: &&Kept| kept.stopped.is_none() && kept.draft.at_ms <= now_ms;
        let Some(mut kept) = self.server.later.waiting.get(&number).filter(due).cloned() else { return Ok(()) };
        let skipped = kept.skip(now_ms);
        let Kept { author, draft, .. } = &kept;
        let stopped = match self.sendable(author, draft) {
            _ if !may => Some(Stopped::Person),
            Ok(()) => None,
            Err(LaterError::Post(QuoteError::BadAttachment)) => Some(Stopped::Files),
            Err(_) => Some(Stopped::Room),
        };
        if stopped.is_some() {
            let kept = Kept { stopped, ..kept };
            self.record(&Op::Later { number, kept: kept.clone() })?;
            self.server.later.keep(number, kept);
            return Ok(());
        }
        if skipped {
            self.record(&Op::Later { number, kept: kept.clone() })?;
            self.server.later.keep(number, kept.clone());
        }
        self.server.later.sending = Some(number);
        let sent = match draft.importance {
            Some(importance) => self.marked(importance, author, now_ms, |server| server.send_now(author, draft, now_ms)),
            None => Some(self.send_now(author, draft, now_ms)),
        };
        // A refused post took no number.
        self.server.later.sending = None;
        match sent {
            Some(Ok(_)) => self.server.later.sent(number),
            Some(Err(QuoteError::Durable(error @ (DurableError::Journal(_) | DurableError::Poisoned)))) => return Err(error),
            Some(Err(_)) | None => {}
        }
        Ok(())
    }

    fn send_now(&mut self, author: &str, draft: &Draft, now_ms: u64) -> Result<u64, QuoteError> {
        let Draft { room, text, files, quoted, .. } = draft;
        // Without the message it quotes, which was deleted since, it still says what its author wrote.
        match quoted.filter(|quoted| self.is_live_post(room, author, *quoted)) {
            Some(quoted) => self.quote(room, author, quoted, text, files, now_ms),
            None if files.is_empty() => self.post(room, author, text, now_ms).map_err(QuoteError::Durable),
            None => self.post_files(room, author, text, files, now_ms).map_err(|error| match error {
                AttachError::BadAttachment => QuoteError::BadAttachment,
                AttachError::Durable(error) => QuoteError::Durable(error),
            }),
        }
    }
}
