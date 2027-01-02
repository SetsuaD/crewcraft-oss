//! The files in a person's rooms, page after page (task T493; wire: `crewcraft_proto::file_pages`).
//!
//! Owns: `DurableServer::find_files`, called by `connection.rs`, and what a search over libraries (`library`) does the same way. Which files there are comes from the durable server and,
//! for an archive, from `import`.

use std::collections::HashMap;

use crewcraft_proto::file_pages::{Ask, Kind, MAX_PAGE, PagedFile, Place};
use crewcraft_proto::find::Place as Message;
use crewcraft_proto::message::MAX_NAME;
use crewcraft_proto::request::{MAX_AUTHOR, MAX_FILE_NAME};

use crate::durable::{DurableServer, StoredFile, clip};

impl DurableServer {
    /// The stored files `ask` is about on the messages in the rooms `user` is in now, those of the newest message first, and
    /// whether there are more. A room the person is not in is as one that does not exist: it has no files.
    pub fn find_files(&self, user: &str, ask: &Ask) -> (Vec<PagedFile>, bool) {
        let text = ask.text.trim().to_lowercase();
        let rooms = self.rooms_named(user, ask.room.as_deref(), &text);

        let mut files = Vec::new();
        let mut look_at = |slug: &str, cursor: u64, nth: usize, file: [u8; 16], name: Option<&str>| {
            let (Some(&in_named), Some(stored)) = (rooms.get(slug), self.files.get(&file)) else { return };
            let name = name.unwrap_or(&stored.name);
            if name.is_empty() || !is_of(ask.kind, stored, name) {
                return;
            }
            // An imported file was stored by whoever ran the import: its message says who sent it.
            let author =
                self.previews.get(slug).and_then(|room| room.get(&cursor)).map_or(stored.uploader.as_str(), |message| message.author.as_str());
            if !(in_named || name.to_lowercase().contains(&text) || author.to_lowercase().contains(&text)) {
                return;
            }
            let message = Message { sent_ms: self.sent_ms(slug, cursor).unwrap_or(0), room: slug.to_owned(), cursor };
            let place = Place { message, nth: u16::try_from(nth).unwrap_or(u16::MAX) };
            if ask.after.as_ref().is_none_or(|after| after.order() < place.order()) {
                files.push(PagedFile { place, file, sender: clip(author, MAX_AUTHOR), name: clip(name, MAX_FILE_NAME), size: stored.size });
            }
        };
        for ((slug, cursor), ids) in &self.attachments {
            for (nth, id) in ids.iter().enumerate().filter(|(_, id)| !self.detached.contains(*id)) {
                look_at(slug, *cursor, nth, *id, None);
            }
        }
        for (slug, cursor, imported) in self.imported_file_lists() {
            for (nth, (id, name, _)) in imported.into_iter().enumerate() {
                look_at(&slug, cursor, nth, id, Some(&name));
            }
        }
        files.sort_unstable_by(|one, other| one.place.order().cmp(&other.place.order()));
        files.dedup_by(|next, one| next.place == one.place);
        let more = files.len() > MAX_PAGE;
        files.truncate(MAX_PAGE);
        (files, more)
    }

    /// The rooms `user` is in now, or `only` that one, and whether what a room is called for them has `text`, which is in lower
    /// case: then all its files do.
    pub(crate) fn rooms_named(&self, user: &str, only: Option<&str>, text: &str) -> HashMap<String, bool> {
        let mut rooms: Vec<String> = self.server.rooms_of(user).into_iter().map(|room| room.slug).collect();
        rooms.retain(|slug| slug.len() <= MAX_NAME && only.is_none_or(|only| only == slug));
        let directs = crate::direct::among(&self.server, user, rooms.clone());
        let named = |slug: &str| {
            let person = directs.iter().find(|direct| direct.room == slug).map(|direct| direct.person.as_str()).filter(|person| !person.is_empty());
            person.or_else(|| self.server.room_name(slug)).unwrap_or(slug).to_lowercase().contains(text)
        };
        rooms.into_iter().map(|slug| (named(&slug), slug)).map(|(named, slug)| (slug, named)).collect()
    }
}

/// Whether a file called `name` is of this kind.
pub(crate) fn is_of(kind: Kind, stored: &StoredFile, name: &str) -> bool {
    let picture = || stored.image.is_some() || named_as_picture(name);
    match kind {
        Kind::All => true,
        Kind::Images => picture(),
        Kind::Documents => !picture(),
    }
}

/// Whether a file is a picture by its name: the server reads the size of the most common kinds only.
fn named_as_picture(name: &str) -> bool {
    let kinds = ["avif", "bmp", "gif", "heic", "heif", "jpeg", "jpg", "png", "svg", "tif", "tiff", "webp"];
    name.rsplit_once('.').is_some_and(|(_, kind)| kinds.iter().any(|known| kind.eq_ignore_ascii_case(known)))
}
