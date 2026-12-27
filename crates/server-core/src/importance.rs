//! Important and urgent messages (task T441): a post's mark, kept with the message.
//!
//! Owns: which messages are marked, and how many urgent ones each person sent in the last hour. Called by: `connection` (a
//! `Marked` request), `current` (`importance_of`), `durable` (what is written, and replay at start-up).
//!
//! A mark goes on when the message is posted, in the same journal record, and stays as long as the message: an edit keeps
//! it. A copy forwarded elsewhere is an ordinary message.

use std::collections::HashMap;

use crewcraft_proto::importance::Importance;

use crate::durable::DurableServer;
use crate::op::Op;

/// How many urgent messages a person can send in an hour. Each one tells people again and again until they read it.
pub const MAX_URGENT_AN_HOUR: usize = 5;
const HOUR_MS: u64 = 60 * 60 * 1000;

#[derive(Default)]
pub(crate) struct Marks {
    /// By room and the message's cursor.
    kept: HashMap<(String, u64), Importance>,
    /// When each person sent their urgent messages of the last hour.
    urgent: HashMap<String, Vec<u64>>,
    /// The mark the post being made gets.
    next: Option<Importance>,
}

impl Marks {
    /// Keep that `post`, which got `cursor`, has this mark.
    pub(crate) fn keep(&mut self, importance: Importance, post: &Op, cursor: u64) {
        let (Op::Post { slug, author, now_ms, .. }
        | Op::PostFiles { slug, author, now_ms, .. }
        | Op::Reply { slug, author, now_ms, .. }
        | Op::Quote { slug, author, now_ms, .. }) = post
        else {
            return;
        };
        self.kept.insert((slug.clone(), cursor), importance);
        if importance == Importance::Urgent {
            self.urgent_in_last_hour(author, *now_ms);
            self.urgent.entry(author.clone()).or_default().push(*now_ms);
        }
    }

    fn urgent_in_last_hour(&mut self, person: &str, now_ms: u64) -> usize {
        let Some(times) = self.urgent.get_mut(person) else { return 0 };
        times.retain(|at| now_ms.saturating_sub(*at) < HOUR_MS);
        times.len()
    }

    /// What to write for `op`, and the mark to keep once it is written.
    pub(crate) fn written(&mut self, op: &Op) -> Option<(Importance, Op)> {
        let importance = self.next.take()?;
        Some((importance, Op::Marked { importance, post: Box::new(op.clone()) }))
    }
}

impl DurableServer {
    /// Make the one post `post` makes, marked. `None`, and nothing is posted, when it is urgent and `author` sent
    /// `MAX_URGENT_AN_HOUR` of those in the hour before `now_ms`.
    pub fn marked<T>(&mut self, importance: Importance, author: &str, now_ms: u64, post: impl FnOnce(&mut Self) -> T) -> Option<T> {
        if importance == Importance::Urgent && self.marks.urgent_in_last_hour(author, now_ms) >= MAX_URGENT_AN_HOUR {
            return None;
        }
        self.marks.next = Some(importance);
        let made = post(self);
        // A refused post took no mark.
        self.marks.next = None;
        Some(made)
    }

    /// The mark of the live message at `cursor` in `slug`.
    pub fn importance_of(&self, slug: &str, cursor: u64) -> Option<Importance> {
        self.previews.get(slug)?.get(&cursor)?;
        self.marks.kept.get(&(slug.to_owned(), cursor)).copied()
    }
}
