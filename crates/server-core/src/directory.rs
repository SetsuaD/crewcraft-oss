//! The directory (task T560, REQUIREMENTS 2.12 and 2.17): the details of each person, finding people by them, and who
//! reports to whom.
//!
//! Owns: `Cards`, a field of `Server`; the rules for a detail (`cleaned`); `DurableServer::find_in_directory`, `card`,
//! `give_details` and `name_detail`; and the journal's record of them (`Op::Card`). Called by `connection`, and by the server
//! program for its operator. The wire is `crewcraft_proto::directory`.
//!
//! What the operator gave for a field goes before what the person gave, which is kept and shows again when the operator's is
//! taken away. A phone number and a location are only the person's to give: giving them is how a person decides that others
//! see them. Everybody with an account sees every card. Someone who can no longer use the server is in no list, and is
//! nobody's manager, but what is known of them is kept.

use std::collections::BTreeMap;

use crewcraft_proto::directory::{Card, Details, Entry, Field, MAX_DETAIL_CHARS, MAX_ENTRIES};
use crewcraft_proto::room_details::hidden;

use crate::durable::{DurableError, DurableServer};
use crate::new_room::People;
use crate::op::Op;
use crate::server::ServerError;

/// The fields the operator gives. The others are only the person's to give.
pub const OPERATORS: [Field; 4] = [Field::Name, Field::Title, Field::Department, Field::Manager];

/// Why details were not changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardError {
    /// Not a text a detail can be, or a field the operator does not give.
    BadText,
    /// Nobody here has the address given for them, or they would be their own manager.
    NoSuchPerson,
    Durable(DurableError),
}

/// What is known of each person.
#[derive(Debug, Clone, Default)]
pub(crate) struct Cards(BTreeMap<String, Kept>);

#[derive(Debug, Clone, Default)]
struct Kept {
    /// By the operator.
    named: Details,
    /// By the person.
    own: Details,
}

impl Cards {
    pub(crate) fn keep(&mut self, person: &str, by_operator: bool, details: Details) {
        let kept = self.0.entry(person.to_owned()).or_default();
        if by_operator {
            kept.named = details;
        } else {
            kept.own = details;
        }
    }

    /// What others see of `person`, one of `known`.
    fn entry(&self, person: &str, known: &dyn People) -> Entry {
        let mut entry = Entry { address: person.to_owned(), details: Details::default() };
        let Some(Kept { named, own }) = self.0.get(person) else { return entry };
        for field in Field::ALL {
            let text = if named.get(field).is_empty() { own.get(field) } else { named.get(field) };
            if field != Field::Manager || known.includes(text) {
                entry.details.set(field, text);
            }
        }
        entry
    }

    fn fixed(&self, person: &str) -> u8 {
        let named = |field: &Field| self.0.get(person).is_some_and(|kept| !kept.named.get(*field).is_empty());
        Field::ALL.into_iter().filter(named).fold(0, |bits, field| bits | 1 << field as u8)
    }
}

/// `text` as `field` keeps it: one line without space around it. `None` for one with characters nobody sees, or too long.
fn cleaned(field: Field, text: &str) -> Option<String> {
    if text.chars().any(|character| character.is_control() || hidden(character)) {
        return None;
    }
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if field == Field::Manager {
        return Some(text.to_lowercase());
    }
    (text.chars().count() <= MAX_DETAIL_CHARS).then_some(text)
}

/// `text` for `person`'s `field`, when it can be that. Empty: none.
fn checked(person: &str, field: Field, text: &str, known: &dyn People) -> Result<String, CardError> {
    let text = cleaned(field, text).ok_or(CardError::BadText)?;
    if field == Field::Manager && !text.is_empty() && (text == person || !known.includes(&text)) {
        return Err(CardError::NoSuchPerson);
    }
    Ok(text)
}

/// The first of `entries` by name, as many as one frame has, and whether there are more.
fn first(mut entries: Vec<Entry>) -> (Vec<Entry>, bool) {
    entries.sort_by_cached_key(|entry| (entry.called().to_lowercase(), entry.address.clone()));
    let more = entries.len() > MAX_ENTRIES;
    entries.truncate(MAX_ENTRIES);
    (entries, more)
}

impl DurableServer {
    /// Everybody of `known`, with their details.
    pub fn directory(&self, known: &dyn People) -> Vec<Entry> {
        let cards = &self.server().cards;
        known.everyone().into_iter().map(|person| cards.entry(person, known)).collect()
    }

    /// The people of `known` in whose name, address, title, department or location every word of `query` is, by name, and
    /// whether others match too. Without a word that is everybody.
    pub fn find_in_directory(&self, query: &str, known: &dyn People) -> (Vec<Entry>, bool) {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        let mut people = self.directory(known);
        people.retain(|entry| {
            let searched = [Field::Name, Field::Title, Field::Department, Field::Location].map(|field| entry.details.get(field));
            let text = format!("{}\n{}", entry.address, searched.join("\n")).to_lowercase();
            words.iter().all(|word| text.contains(word))
        });
        first(people)
    }

    /// The card of `person` as `asking` sees it; `None` when they are not one of `known`.
    pub fn card(&self, asking: &str, person: &str, known: &dyn People) -> Option<Card> {
        if !known.includes(person) {
            return None;
        }
        let cards = &self.server().cards;
        let entry = cards.entry(person, known);
        let manager = Some(entry.details.get(Field::Manager)).filter(|manager| !manager.is_empty());
        let manager = manager.map(|manager| cards.entry(manager, known));
        let mut reports = self.directory(known);
        reports.retain(|entry| entry.details.get(Field::Manager) == person);
        let (reports, more) = first(reports);
        Some(Card { person: entry, fixed: if asking == person { cards.fixed(person) } else { 0 }, manager, reports, more })
    }

    /// `person` gives these details of themself from now on. What they give for a field the operator gave changes nothing.
    /// Recorded only when something changes, which takes one token from their bucket (`RateLimited`).
    pub fn give_details(&mut self, person: &str, details: &Details, known: &dyn People, now_ms: u64) -> Result<(), CardError> {
        self.check_alive().map_err(CardError::Durable)?;
        let Kept { named, own } = self.server().cards.0.get(person).cloned().unwrap_or_default();
        let mut now = own.clone();
        for field in Field::ALL {
            if named.get(field).is_empty() {
                now.set(field, checked(person, field, details.get(field), known)?);
            }
        }
        if now == own {
            return Ok(());
        }
        if !self.server.take_token(person, now_ms) {
            return Err(CardError::Durable(DurableError::Server(ServerError::RateLimited)));
        }
        self.keep_card(person, false, now)
    }

    /// The operator gives one of `OPERATORS` for `person`, or takes what they gave away with an empty `text`. `Ok(false)` when
    /// it was so already.
    pub fn name_detail(&mut self, person: &str, field: Field, text: &str, known: &dyn People) -> Result<bool, CardError> {
        self.check_alive().map_err(CardError::Durable)?;
        if !OPERATORS.contains(&field) {
            return Err(CardError::BadText);
        }
        if !known.includes(person) {
            return Err(CardError::NoSuchPerson);
        }
        let text = checked(person, field, text, known)?;
        let mut named = self.server().cards.0.get(person).map(|kept| kept.named.clone()).unwrap_or_default();
        if named.get(field) == text {
            return Ok(false);
        }
        named.set(field, text);
        self.keep_card(person, true, named).map(|()| true)
    }

    fn keep_card(&mut self, person: &str, by_operator: bool, details: Details) -> Result<(), CardError> {
        self.record(&Op::Card { person: person.to_owned(), by_operator, details: details.clone() }).map_err(CardError::Durable)?;
        self.server.cards.keep(person, by_operator, details);
        Ok(())
    }
}
