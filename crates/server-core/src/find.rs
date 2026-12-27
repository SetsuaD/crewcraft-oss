//! Search over all messages of a person's rooms, page after page (task T492; wire: `crewcraft_proto::find`).
//!
//! Owns: `DurableServer::find`, called by `connection.rs`. The words come from `room_search`; the times, authors and texts
//! from the durable server.

use crewcraft_proto::find::{Ask, Found, MAX_FOUND, Place, Scope};
use crewcraft_proto::message::MAX_NAME;
use crewcraft_proto::request::{MAX_AUTHOR, MAX_SNIPPET};

use crate::durable::{DurableServer, clip};
use crate::html_text::html_text;

impl DurableServer {
    /// The messages `ask` is about in the rooms `user` is in now, newest first by when they were sent, and whether there are
    /// more. A room the person is not in is searched as one that does not exist: nothing is found.
    pub fn find(&self, user: &str, ask: &Ask) -> (Vec<Found>, bool) {
        let looked_in = |slug: &str| {
            let Ok(room) = self.server.room(slug) else { return false };
            let in_scope = match ask.scope {
                Scope::All => true,
                Scope::Active => !room.is_read_only(),
                Scope::Archive => room.is_read_only(),
            };
            in_scope && ask.room.as_deref().is_none_or(|only| only == slug) && room.role(user).is_some() && slug.len() <= MAX_NAME
        };
        let mut places: Vec<Place> = self
            .search
            .every(&ask.query, looked_in)
            .into_iter()
            .map(|hit| Place { sent_ms: self.sent_ms(&hit.slug, hit.cursor).unwrap_or(0), room: hit.slug, cursor: hit.cursor })
            .filter(|place| ask.after.as_ref().is_none_or(|after| after.order() < place.order()))
            .collect();
        places.sort_unstable_by(|one, other| one.order().cmp(&other.order()));
        let more = places.len() > MAX_FOUND;
        places.truncate(MAX_FOUND);
        let found = places.into_iter().map(|place| {
            let message = self.previews.get(&place.room).and_then(|room| room.get(&place.cursor));
            let author = message.map(|message| clip(&message.author, MAX_AUTHOR)).unwrap_or_default();
            let snippet = message.map(|message| clip(&html_text(&message.html), MAX_SNIPPET)).unwrap_or_default();
            Found { place, author, snippet }
        });
        (found.collect(), more)
    }
}
