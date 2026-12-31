//! Quote replies (task T342a, docs/REQUIREMENTS.md "Quote replies"): a message that quotes another in its room.
//!
//! Owns: which message each quote reply quotes, and the quote a client is shown. Called by: `connection`, `current`
//! (`quote_of`), `durable` (replay at start-up). Calls: `server`, the durable server's current messages.
//!
//! Only the quoted message's cursor is kept. What the quote says is read from that message whenever it is sent, so an
//! edit changes the quote and a deletion empties it: nothing deleted stays readable in a quote.

use std::collections::HashMap;

use crewcraft_proto::quote::{Quote, Said};
use crewcraft_proto::request::{MAX_AUTHOR, MAX_SNIPPET};

use crate::durable::{AttachError, DurableError, DurableServer, Making, clip};
use crate::html_text::html_text;

/// The message each quote reply quotes, by room and the reply's cursor.
pub(crate) type Quotes = HashMap<(String, u64), u64>;

/// Why a quote reply was refused. Nothing is posted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuoteError {
    /// The quoted message is not a live one in a room the person can read.
    NoSuchMessage,
    /// As `AttachError::BadAttachment`.
    BadAttachment,
    /// The room refused the post (not a member, read-only, rate limit, text), or the journal failed.
    Durable(DurableError),
}

impl DurableServer {
    /// Post `text` in `slug` with `files` (there may be none), quoting the message at `quoted` there. That message must be
    /// live and in a room `author` can read (`NoSuchMessage` otherwise); the rest is as `post` or `post_files`, in ONE
    /// record.
    pub fn quote(&mut self, slug: &str, author: &str, quoted: u64, text: &str, files: &[[u8; 16]], now_ms: u64) -> Result<u64, QuoteError> {
        self.check_alive().map_err(QuoteError::Durable)?;
        if !self.is_live_post(slug, author, quoted) {
            return Err(QuoteError::NoSuchMessage);
        }
        let cursor = self.add_post(slug, author, text, files, now_ms, Making { quoted: Some(quoted), key: None }).map_err(|error| match error {
            AttachError::BadAttachment => QuoteError::BadAttachment,
            AttachError::Durable(error) => QuoteError::Durable(error),
        })?;
        self.quotes.insert((slug.to_owned(), cursor), quoted);
        Ok(cursor)
    }

    /// The quote the live message at `cursor` in `slug` carries, as its quoted message reads now. `None` when it quotes
    /// nothing, or was itself deleted.
    pub fn quote_of(&self, slug: &str, cursor: u64) -> Option<Quote> {
        let of = *self.quotes.get(&(slug.to_owned(), cursor))?;
        let messages = self.previews.get(slug)?;
        messages.get(&cursor)?;
        let said =
            messages.get(&of).map(|message| Said { author: clip(&message.author, MAX_AUTHOR), text: clip(&html_text(&message.html), MAX_SNIPPET) });
        Some(Quote { of, said })
    }
}
