//! Who has read the person's messages (task T485, REQUIREMENTS 2.3 "Read receipts"): the word under each message that is the
//! last one somebody has read.
//!
//! Owns: `Receipts`, a field of `Window`. The app says how far the others in the open room have read with
//! `Update::Receipts`. Whether the person takes part is chosen in the dialog of `status`.

use std::collections::BTreeMap;

use crewcraft_client_core::receipts::Receipts as Read;

use crate::{FeedRow, Side, Window, side};

#[derive(Debug, Default)]
pub(crate) struct Receipts {
    /// Whether the server says who has read how far.
    pub offered: bool,
    pub room: String,
    /// What it last said. Nothing before it did.
    pub read: Option<Read>,
}

/// At most two people by name.
fn words(people: &[&str], direct: bool) -> String {
    match people {
        _ if direct => "Seen".to_owned(),
        [one] => format!("Seen by {one}"),
        [one, other] => format!("Seen by {one} and {other}"),
        [one, rest @ ..] => format!("Seen by {one} and {} others", rest.len()),
        [] => String::new(),
    }
}

impl Window {
    /// What to say under the person's own messages in the conversation of `room`, by cursor: under each one that is the last
    /// that somebody has read, who that is.
    pub(crate) fn seen_words(&self, room: &str) -> BTreeMap<u64, String> {
        let Some(read) = self.receipts.read.as_ref().filter(|_| self.receipts.offered && self.receipts.room == room) else {
            return BTreeMap::new();
        };
        let replies = self.threads.get(room);
        let own = self.feeds.get(room).into_iter().flatten().filter_map(|row| match row {
            FeedRow::Message { cursor, .. } if side(row, &self.email) == Side::Mine => Some(*cursor),
            _ => None,
        });
        let own: Vec<u64> = own.filter(|cursor| replies.is_none_or(|replies| !replies.contains_key(cursor))).collect();
        let mut readers: BTreeMap<u64, Vec<&str>> = BTreeMap::new();
        for (person, through) in &read.people {
            if let Some(last) = own.iter().copied().filter(|cursor| cursor <= through).max() {
                readers.entry(last).or_default().push(person);
            }
        }
        let direct = self.room_labels.contains_key(room);
        readers.into_iter().map(|(cursor, people)| (cursor, words(&people, direct))).collect()
    }
}
