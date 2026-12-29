//! What an operator's list of rooms says of each (task T507).
//!
//! Owns: `DurableServer::about_rooms`. Called by the server program's `room_admin`. What moderators see is `look_into`'s.

use crate::durable::DurableServer;
use crate::room::Role;

/// One room of the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AboutRoom {
    pub slug: String,
    pub name: String,
    /// An imported archive.
    pub archive: bool,
    /// Archived by its people (task T509).
    pub put_away: bool,
    /// A direct message, or an archived one-to-one conversation.
    pub one_to_one: bool,
    pub members: Vec<(String, Role)>,
}

impl DurableServer {
    /// Every room but people's own notes, which nobody else may know of, in no order.
    pub fn about_rooms(&self) -> Vec<AboutRoom> {
        let rooms = self.server.every_room().filter(|(slug, _)| !crate::direct::is_notes(&self.server, slug));
        rooms
            .map(|(slug, room)| AboutRoom {
                slug: slug.to_owned(),
                name: crate::teams::full_name(&self.server, slug).unwrap_or_default(),
                archive: room.is_imported(),
                put_away: room.is_put_away(),
                one_to_one: self.is_direct(slug) || room.is_imported() && self.was_one_to_one(slug),
                members: room.members(),
            })
            .collect()
    }
}
