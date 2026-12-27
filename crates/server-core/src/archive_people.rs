//! Putting a person in the archive rooms that are there (task T496), for someone who came after the import.
//!
//! Owns: `DurableServer::put_in_archives`, and which archive rooms it means. Called by the server program's
//! `person_admin`. An import itself puts in the people its bundle names (`import`).

use crate::durable::{DurableError, DurableServer};
use crate::import::ARCHIVE_OWNER;
use crate::room::Role;

/// What `put_in_archives` did, or would do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ArchivesOf {
    /// Archive rooms the person was put in.
    pub added: usize,
    /// Those they were in already.
    pub already: usize,
    /// Archived one-to-one conversations of others that were left out.
    pub left_out: usize,
}

impl DurableServer {
    /// Make `person` a member of every archive room, as an import does with the members it names, and so a reader of
    /// it. One-to-one conversations they are not in are left out unless `one_to_one`. With `dry_run` nothing changes.
    /// The caller has checked that `person` has an account.
    pub fn put_in_archives(&mut self, person: &str, one_to_one: bool, dry_run: bool) -> Result<ArchivesOf, DurableError> {
        self.check_alive()?;
        let mut of = ArchivesOf::default();
        let mut missing = Vec::new();
        for (slug, room) in self.server.every_room().filter(|(_, room)| room.is_read_only()) {
            if room.role(person).is_some() {
                of.already += 1;
            } else if !one_to_one && self.was_one_to_one(slug) {
                of.left_out += 1;
            } else {
                missing.push(slug.to_owned());
            }
        }
        missing.sort_unstable();
        of.added = missing.len();
        if !dry_run {
            for slug in &missing {
                self.add_member(slug, ARCHIVE_OWNER, person, Role::Member)?;
            }
        }
        Ok(of)
    }
}
