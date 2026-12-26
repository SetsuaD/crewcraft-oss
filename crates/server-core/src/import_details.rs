//! What an imported message carries besides its words and files (docs/IMPORT.md "Importing a bundle", task T350g): the
//! message it quotes, who reacted to it, and the texts it had before it was edited.
//!
//! Owns: `BundleReaction`, the checks of those fields (`check`), and bringing an archive room's message up to what the
//! bundle says (`DurableServer::import_details`, `apply` for replay). Called by `import` (the engine and its replay);
//! calls `Server::import_react` and the quote store.
//!
//! Nobody can react in an archive room, so its reactions are only ever what the last import said.

use std::collections::BTreeSet;

use crate::durable::{DurableError, DurableServer};
use crate::import::{BundleMessage, Report, valid_email};
use crate::op::Op;
use crate::quote::Quotes;
use crate::room_service::MAX_TEXT_CHARS;
use crate::server::{Server, ServerError};

/// The most reactions one imported message may carry.
pub const MAX_IMPORTED_REACTIONS: usize = 500;
/// The most earlier texts one imported message may carry.
pub const MAX_EARLIER: usize = 100;

/// One person's reaction to a message.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct BundleReaction {
    /// The reaction's code (`crewcraft_proto::push::REACTIONS`).
    pub reaction: u8,
    /// An email address; the person need not have an account.
    pub author: String,
}

/// What the message a bundle says is quoted turned out to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Quoted {
    /// Nothing is quoted.
    None,
    /// The message at this cursor.
    Cursor(u64),
    /// A message a dry run would add: it has no cursor yet.
    Planned,
    /// Not an earlier message of the room, or the quoting message is itself a reply in a thread.
    Missing,
}

/// Why the engine refuses a message for these fields, if it does.
pub(crate) fn check(message: &BundleMessage) -> Option<&'static str> {
    let reactions = message.reactions.as_deref().unwrap_or_default();
    if reactions.len() > MAX_IMPORTED_REACTIONS {
        return Some("more than 500 reactions");
    }
    if reactions.iter().any(|r| !valid_email(&r.author) || crewcraft_proto::push::reaction_name(r.reaction).is_none()) {
        return Some("a reaction is not one of the six, or not by an email address");
    }
    if message.earlier.len() > MAX_EARLIER {
        return Some("more than 100 earlier texts");
    }
    if message.earlier.iter().any(|text| text.trim().is_empty() || text.chars().count() > MAX_TEXT_CHARS) {
        return Some("an earlier text is empty or longer than 4000 characters");
    }
    None
}

/// The texts a new message is written with, oldest first: the first is posted, the others are its edits. A message the
/// source edited without saying what it read before is edited to the same text, so that it shows as edited.
pub(crate) fn texts(message: &BundleMessage, text: &str) -> Vec<String> {
    if message.deleted {
        return vec![String::new()];
    }
    let mut texts: Vec<String> = message.earlier.iter().map(|earlier| earlier.trim().to_owned()).collect();
    if texts.is_empty() && message.edited_ms.is_some() {
        texts.push(text.to_owned());
    }
    texts.push(text.to_owned());
    texts
}

/// Make the message at `cursor` quote `quoted` (0: leave it) and carry exactly `reactions`. Replaying the record does
/// the same steps in the same order.
pub(crate) fn apply(
    server: &mut Server,
    quotes: &mut Quotes,
    slug: &str,
    cursor: u64,
    quoted: u64,
    reactions: &BTreeSet<(u8, String)>,
) -> Result<(), ServerError> {
    let now = current(server, slug, cursor)?;
    for (reaction, person) in now.difference(reactions) {
        server.import_react(slug, person, cursor, *reaction, false)?;
    }
    for (reaction, person) in reactions.difference(&now) {
        server.import_react(slug, person, cursor, *reaction, true)?;
    }
    if quoted != 0 {
        quotes.insert((slug.to_owned(), cursor), quoted);
    }
    Ok(())
}

fn current(server: &Server, slug: &str, cursor: u64) -> Result<BTreeSet<(u8, String)>, ServerError> {
    Ok(server.room(slug)?.reaction_edges(cursor).map(|(reaction, person)| (reaction, person.to_owned())).collect())
}

impl DurableServer {
    /// Bring the quote and the reactions of a live imported message up to date with the bundle. `at` is its room,
    /// external key and cursor, or `None` for one a dry run would add. A quote once set stays; reactions the bundle does
    /// not mention at all stay as they are. Returns whether anything changed; a dry run changes nothing.
    pub(crate) fn import_details(
        &mut self,
        at: Option<(&str, &str, u64)>,
        message: &BundleMessage,
        quoted: Quoted,
        dry_run: bool,
        report: &mut Report,
    ) -> Result<bool, DurableError> {
        if message.deleted {
            return Ok(false);
        }
        let now = match at {
            Some((slug, _, cursor)) => current(&self.server, slug, cursor).map_err(DurableError::Server)?,
            None => BTreeSet::new(),
        };
        let wanted = match &message.reactions {
            Some(reactions) => reactions.iter().map(|r| (r.reaction, r.author.clone())).collect(),
            None => now.clone(),
        };
        let has_quote = at.is_some_and(|(slug, _, cursor)| self.quotes.contains_key(&(slug.to_owned(), cursor)));
        let new_quote = match quoted {
            Quoted::Cursor(_) | Quoted::Planned => !has_quote,
            Quoted::None => false,
            Quoted::Missing => {
                if !has_quote {
                    report.quotes_left_out.push(message.key.clone());
                }
                false
            }
        };
        report.reactions_added += wanted.difference(&now).count();
        report.reactions_taken_back += now.difference(&wanted).count();
        if wanted == now && !new_quote {
            return Ok(false);
        }
        if let Some((slug, external, cursor)) = at
            && !dry_run
        {
            let quoted = match quoted {
                Quoted::Cursor(quoted) if new_quote => quoted,
                _ => 0,
            };
            apply(&mut self.server, &mut self.quotes, slug, cursor, quoted, &wanted).map_err(DurableError::Server)?;
            let reactions = wanted.into_iter().collect();
            self.record(&Op::ImportDetails { slug: slug.to_owned(), key: external.to_owned(), quoted, reactions })?;
        }
        Ok(true)
    }
}
