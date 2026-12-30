//! A moderator looks into rooms they are not in (task T495, REQUIREMENTS 2.11; wire: `crewcraft_proto::look_into`).
//!
//! Owns: `DurableServer::look_into`, called by `connection.rs`, which asks who is a moderator. Every page is handed to
//! `take_looked` for the audit log, and whoever sends the answer sends it only once that is written. A person's own
//! notes are in no list, and asking for them is answered like asking for a room there is not. For a service (task T554) the
//! same goes for every direct message.

use crewcraft_proto::look_into::{Ask, MAX_LOOK, MAX_LOOK_TEXT, Page, RoomPlace, SomeMessage, SomeRoom};
use crewcraft_proto::message::MAX_NAME;
use crewcraft_proto::new_room::MAX_ROOM_NAME;
use crewcraft_proto::push::MAX_HTML;
use crewcraft_proto::request::MAX_AUTHOR;

use crate::durable::{DurableServer, clip};
use crate::html_text::html_text;
use crate::server::ServerError;

/// What a moderator read, for the audit log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Looked {
    /// The rooms that have `words`.
    AtRooms { words: String },
    /// The messages of a room from one cursor to the other; `None` when there were none.
    Into { room: String, called: String, cursors: Option<(u64, u64)> },
}

impl DurableServer {
    /// What was read since the last call. Whoever sends the answers writes this down first.
    pub fn take_looked(&mut self) -> Vec<Looked> {
        std::mem::take(&mut self.looked)
    }

    /// What `ask` is about, and whether there are more. `NoSuchRoom` for somebody's own notes too.
    pub fn look_into(&mut self, ask: &Ask) -> Result<(Page, bool), ServerError> {
        self.look(ask, false)
    }

    /// The same for a service: as if there were no direct messages (task T554).
    pub fn service_look_into(&mut self, ask: &Ask) -> Result<(Page, bool), ServerError> {
        self.look(ask, true)
    }

    fn look(&mut self, ask: &Ask, for_service: bool) -> Result<(Page, bool), ServerError> {
        match ask {
            Ask::Rooms { words, after } => {
                let page = self.every_room(words, after.as_ref(), for_service);
                // The audit log takes no control characters, and must take this.
                self.looked.push(Looked::AtRooms { words: words.trim().replace(char::is_control, " ") });
                Ok(page)
            }
            Ask::Messages { room, before } => {
                if self.is_kept_from(room, for_service) || self.server.room(room).is_err() {
                    return Err(ServerError::NoSuchRoom);
                }
                let (messages, more) = self.messages_before(room, *before);
                let cursors = messages.last().zip(messages.first()).map(|(oldest, newest)| (oldest.cursor, newest.cursor));
                let (_, called) = self.called(room);
                self.looked.push(Looked::Into { room: room.clone(), called: called.replace(char::is_control, " "), cursors });
                Ok((Page::Messages(messages), more))
            }
        }
    }

    /// Whether `slug` is nobody's to look into: somebody's own notes, and for a service any direct message.
    fn is_kept_from(&self, slug: &str, service: bool) -> bool {
        crate::direct::is_notes(&self.server, slug) || (service && crate::direct::is_direct(&self.server, slug))
    }

    /// The people of a direct message, none for another room; and what the room is called, a direct message by its people.
    fn called(&self, slug: &str) -> (Vec<String>, String) {
        if crate::direct::is_direct(&self.server, slug) {
            let members = self.server.room(slug).map(|room| room.members()).unwrap_or_default();
            let people: Vec<String> = members.into_iter().map(|(person, _)| clip(&person, MAX_AUTHOR)).collect();
            let called = people.join(" and ");
            return (people, called);
        }
        (Vec::new(), clip(&crate::teams::full_name(&self.server, slug).unwrap_or_else(|| slug.to_owned()), MAX_ROOM_NAME))
    }

    /// What a room is called for somebody who looks after the server and need not be in it, a channel with its team.
    pub fn called_outside(&self, slug: &str) -> String {
        self.called(slug).1
    }

    /// The words of the message at `cursor`, then the names of its files.
    fn said(&self, slug: &str, cursor: u64, html: &str) -> String {
        let text = html_text(html);
        let files = self.attachments.get(&(slug.to_owned(), cursor)).into_iter().flatten().filter_map(|file| self.files.get(file));
        let imported = self.imported_files(slug, cursor).unwrap_or_default().iter().map(|file| file.name.as_str());
        let names: Vec<&str> = files.map(|file| file.name.as_str()).chain(imported).collect();
        // A message of files only says their names itself.
        if names.is_empty() || text.starts_with("Files: ") { text } else { format!("{text}\nFiles: {}", names.join(", ")) }
    }

    fn every_room(&self, words: &str, after: Option<&RoomPlace>, for_service: bool) -> (Page, bool) {
        let words = words.trim().to_lowercase();
        let has = |text: &str| text.to_lowercase().contains(&words);
        let mut rooms = Vec::new();
        for (slug, room) in self.server.every_room() {
            if slug.len() > MAX_NAME || self.is_kept_from(slug, for_service) {
                continue;
            }
            let newest = self.previews.get(slug).and_then(|messages| messages.keys().next_back());
            let last_ms = newest.and_then(|cursor| self.sent_ms(slug, *cursor)).unwrap_or(0);
            let place = RoomPlace { last_ms, room: slug.to_owned() };
            if after.is_some_and(|after| after.order() >= place.order()) {
                continue;
            }
            let members = room.members();
            let (people, called) = self.called(slug);
            if has(&called) || members.iter().any(|(person, _)| has(person)) {
                let name = if people.is_empty() { called } else { String::new() };
                rooms.push(SomeRoom { place, name, archive: room.is_read_only(), members: u32::try_from(members.len()).unwrap_or(u32::MAX), people });
            }
        }
        rooms.sort_unstable_by(|one, other| one.place.order().cmp(&other.place.order()));
        let more = rooms.len() > MAX_LOOK;
        rooms.truncate(MAX_LOOK);
        (Page::Rooms(rooms), more)
    }

    /// The newest messages of `slug` before the cursor `before`, all of them with 0, that fit in a page.
    fn messages_before(&self, slug: &str, before: u64) -> (Vec<SomeMessage>, bool) {
        let (mut page, mut size) = (Vec::new(), 0);
        let end = if before == 0 { u64::MAX } else { before };
        for (cursor, message) in self.previews.get(slug).into_iter().flat_map(|messages| messages.range(..end).rev()) {
            let text = clip(&self.said(slug, *cursor, &message.html), MAX_HTML);
            size += text.len();
            if page.len() == MAX_LOOK || (size > MAX_LOOK_TEXT && !page.is_empty()) {
                return (page, true);
            }
            let sent_ms = self.sent_ms(slug, *cursor).unwrap_or(0);
            page.push(SomeMessage { cursor: *cursor, sent_ms, author: clip(&message.author, MAX_AUTHOR), text });
        }
        (page, false)
    }
}
