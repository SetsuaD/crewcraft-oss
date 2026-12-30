//! Messages a service account suggests to a person (task T553; wire: `crewcraft_proto::suggestions`).
//!
//! Owns: the suggestions that wait and what became of the others (`Suggestions`, kept in `later::Later` and rebuilt from
//! the journal), `DurableServer::suggest`, and the two lists. Called by `connection`. What the person does with one is in
//! `later`: it becomes a message of theirs that waits for its time, or ends. Nothing here posts.
//!
//! Who may suggest what: a service to a person it has a direct message with (`direct`), which is theirs to end, and only
//! for a room that both are in. A suggestion is never sent but by the person's own request.

use std::collections::{BTreeMap, HashMap};

use crewcraft_proto::later::Draft;
use crewcraft_proto::service_post::valid_key;
use crewcraft_proto::suggestions::{Fate, MAX_ANSWERS, MAX_FATES, MAX_SUGGESTIONS, Suggest, Suggested, Told};
use sha2::{Digest, Sha256};

use crate::durable::{DurableError, DurableServer, clip};
use crate::html_text::html_text;
use crate::later::{Kept, LaterError};
use crate::new_room::People;
use crate::op::Op;
use crate::quote::QuoteError;
use crate::room::RoomError;
use crate::room_service::ServiceError;
use crate::server::ServerError;
use crate::service_post::Posted;

/// What services suggested, by its number in `later::Later`.
#[derive(Debug, Default)]
pub(crate) struct Suggestions {
    open: BTreeMap<u64, Open>,
    /// Every one there was: a key makes one for good.
    all: BTreeMap<u64, Asked>,
    by_key: HashMap<(String, String), u64>,
}

/// One that waits for the person.
#[derive(Debug)]
struct Open {
    quoted: Option<u64>,
    text: String,
    note: String,
    made_ms: u64,
}

#[derive(Debug)]
struct Asked {
    by: String,
    person: String,
    room: String,
    key: String,
    print: [u8; 32],
    fate: Fate,
}

/// Why a service's suggestion was not taken. Nothing changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuggestError {
    BadKey,
    /// The key made another suggestion.
    Conflict,
    /// The service and the person have no direct message.
    NotAllowed,
    /// The person cannot use the server, or not write in the room.
    NoSuchPerson,
    /// The message to answer is deleted, or not one the service may read.
    NoSuchMessage,
    /// `MAX_SUGGESTIONS` wait for the person.
    TooMany,
    /// It is not one of the service's that waits for the person.
    NotWaiting,
    /// The service is not in the room, the text is none, or the journal failed (the server is then poisoned).
    Durable(DurableError),
}

impl From<DurableError> for SuggestError {
    fn from(error: DurableError) -> Self {
        Self::Durable(error)
    }
}

impl Suggestions {
    /// Keep what `by` suggested as `number`, from its record.
    pub(crate) fn keep(&mut self, number: u64, by: &str, suggest: Suggest, made_ms: u64) {
        let print = print(&suggest);
        let Suggest { person, room, quoted, key, text, note } = suggest;
        self.open.insert(number, Open { quoted, text, note, made_ms });
        self.by_key.insert((by.to_owned(), key.clone()), number);
        self.all.insert(number, Asked { by: by.to_owned(), person, room, key, print, fate: Fate::Waiting });
    }

    pub(crate) fn is_open(&self, number: u64) -> bool {
        self.open.contains_key(&number)
    }

    /// `number` waits for the person no more, if it is a suggestion.
    pub(crate) fn decided(&mut self, number: u64, fate: Fate) {
        self.open.remove(&number);
        if let Some(asked) = self.all.get_mut(&number) {
            asked.fate = fate;
        }
    }

    /// The suggestion `number`, waiting for `person`, as the message it would be.
    fn draft(&self, number: u64, person: &str) -> Option<(&str, Draft)> {
        let (open, asked) = (self.open.get(&number)?, self.all.get(&number).filter(|asked| asked.person == person)?);
        let (room, text) = (asked.room.clone(), open.text.clone());
        Some((&asked.by, Draft { room, at_ms: 0, importance: None, quoted: open.quoted, text, files: Vec::new() }))
    }
}

/// What stands for a suggestion: another text, room or person makes another.
fn print(suggest: &Suggest) -> [u8; 32] {
    let quoted = suggest.quoted.unwrap_or(0).to_be_bytes();
    let fields = [suggest.person.as_bytes(), suggest.room.as_bytes(), &quoted, suggest.text.as_bytes(), suggest.note.as_bytes()];
    let each = |all: Sha256, field: &&[u8]| all.chain_update(Sha256::digest(field));
    fields.iter().fold(Sha256::new(), each).finalize().into()
}

impl DurableServer {
    /// The suggestion `number`, waiting for `person`, as a message they could send, while they have a direct message with
    /// the service that made it.
    pub(crate) fn suggestion(&self, number: u64, person: &str) -> Option<Kept> {
        let (by, draft) = self.server.later.suggestions.draft(number, person)?;
        crate::direct::room_of(&self.server, by, person)?;
        Some(Kept { author: person.to_owned(), draft, repeat: None, stopped: None })
    }

    /// Take `suggest` from the service at `by`, once for its key.
    ///
    /// Checked in this order: the key's form; the key, so that asking again finds the first; the direct message; the room,
    /// for the service and then for the person.
    pub fn suggest(&mut self, by: &str, suggest: &Suggest, known: &dyn People, now_ms: u64) -> Result<Posted, SuggestError> {
        self.check_alive()?;
        if !valid_key(&suggest.key) {
            return Err(SuggestError::BadKey);
        }
        let had = &self.server.later.suggestions;
        if let Some(number) = had.by_key.get(&(by.to_owned(), suggest.key.clone())) {
            let same = had.all.get(number).is_some_and(|asked| asked.print == print(suggest));
            return if same { Ok(Posted { cursor: *number, found: true }) } else { Err(SuggestError::Conflict) };
        }
        let person = suggest.person.as_str();
        if crate::direct::room_of(&self.server, by, person).is_none() {
            return Err(SuggestError::NotAllowed);
        }
        let refused = |error| SuggestError::Durable(DurableError::Server(error));
        let room = self.server.room(&suggest.room).map_err(refused)?;
        if room.role(by).is_none() {
            return Err(refused(ServerError::Service(ServiceError::Room(RoomError::NotMember))));
        }
        if !known.includes(person) || room.may_post(person).is_err() {
            return Err(SuggestError::NoSuchPerson);
        }
        let draft =
            Draft { room: suggest.room.clone(), at_ms: 0, importance: None, quoted: suggest.quoted, text: suggest.text.clone(), files: Vec::new() };
        self.sendable(person, &draft).map_err(|error| match error {
            LaterError::Post(QuoteError::Durable(error)) => SuggestError::Durable(error),
            _ => SuggestError::NoSuchMessage,
        })?;
        if let Some(quoted) = suggest.quoted
            && !(self.service_may_read(&suggest.room, by, quoted) && self.is_live_post(&suggest.room, person, quoted))
        {
            return Err(SuggestError::NoSuchMessage);
        }
        if self.open_for(person).count() >= MAX_SUGGESTIONS {
            return Err(SuggestError::TooMany);
        }
        if !self.server.take_token(by, now_ms) {
            return Err(refused(ServerError::RateLimited));
        }
        let number = self.server.later.next();
        self.record(&Op::Suggest { number, by: by.to_owned(), suggest: suggest.clone(), now_ms })?;
        self.server.later.suggested(number, by, suggest.clone(), now_ms);
        Ok(Posted { cursor: number, found: false })
    }

    /// Those that wait for `person`, also from services they have no direct message with any more.
    fn open_for<'a>(&'a self, person: &'a str) -> impl Iterator<Item = (u64, &'a Open, &'a Asked)> {
        let kept = &self.server.later.suggestions;
        let both = kept.open.iter().filter_map(|(number, open)| Some((*number, open, kept.all.get(number)?)));
        both.filter(move |(.., asked)| asked.person == person)
    }

    /// What services suggest to `person`, the oldest first.
    pub fn suggestions(&self, person: &str) -> Vec<Suggested> {
        let theirs = self.open_for(person).filter(|(.., asked)| crate::direct::room_of(&self.server, &asked.by, person).is_some());
        let shown = theirs.map(|(number, open, asked)| Suggested {
            number,
            by: asked.by.clone(),
            room: asked.room.clone(),
            made_ms: open.made_ms,
            answers: open.quoted.map(|quoted| self.answered(&asked.room, person, quoted)).unwrap_or_default(),
            text: open.text.clone(),
            note: open.note.clone(),
        });
        shown.collect()
    }

    /// Who wrote the message at `cursor` and what, shortened; nothing when `person` cannot read it now.
    fn answered(&self, room: &str, person: &str, cursor: u64) -> String {
        let message = self.previews.get(room).and_then(|messages| messages.get(&cursor)).filter(|_| self.is_live_post(room, person, cursor));
        message.map(|message| clip(&format!("{}: {}", message.author, html_text(&message.html)), MAX_ANSWERS)).unwrap_or_default()
    }

    /// What became of the newest suggestions of the service at `by`, after it took `withdraw` back.
    pub fn suggested_by(&mut self, by: &str, withdraw: Option<u64>) -> Result<Vec<Told>, SuggestError> {
        self.check_alive()?;
        if let Some(number) = withdraw {
            let kept = &self.server.later.suggestions;
            if !kept.open.contains_key(&number) || kept.all.get(&number).is_none_or(|asked| asked.by != by) {
                return Err(SuggestError::NotWaiting);
            }
            self.record(&Op::LaterEnded { number })?;
            self.server.later.end(number);
        }
        let own = self.server.later.suggestions.all.iter().rev().filter(|(_, asked)| asked.by == by).take(MAX_FATES);
        let told = own.map(|(number, asked)| Told {
            number: *number,
            person: asked.person.clone(),
            room: asked.room.clone(),
            key: asked.key.clone(),
            fate: asked.fate,
        });
        Ok(told.collect())
    }
}
