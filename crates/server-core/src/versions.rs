//! What a message said before it was edited, and who may read that (task T479, REQUIREMENTS 2.1 "Editing").
//!
//! Owns: the answer to `ListVersions`. The versions themselves are kept with each message's current words in
//! `durable::CurrentMessage`, are there again after a restart from the journal, and go when the message is deleted. Called
//! by `connection`.

use crewcraft_proto::members::Changes;
use crewcraft_proto::versions::{EarlierVersion, MAX_LISTED_VERSIONS};

use crate::durable::{DurableServer, Moderated, Moderation, live_message};
use crate::room::Role;
use crate::room_service::ServiceError;
use crate::server::ServerError;

/// One page of earlier versions, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionsPage {
    /// How many there are from the first of the page on.
    pub count: u32,
    pub versions: Vec<EarlierVersion>,
}

impl DurableServer {
    /// The versions of the message at `target` before number `before` (0: before the current one). Its author may read
    /// them, and an admin or an owner of a room with roles of its own, whose reading `take_moderated` then names for the
    /// audit log. A direct message has no such roles.
    pub fn earlier_versions(&mut self, user: &str, slug: &str, target: u64, before: u32) -> Result<VersionsPage, ServerError> {
        let message = live_message(&self.server, &self.previews, slug, user, target)?;
        let author = message.author.clone();
        if author != user {
            let role = self.server.room(slug)?.role(user);
            if role < Some(Role::Admin) || crate::members::own_changes(&self.server, slug) != Changes::Any {
                return Err(ServerError::Service(ServiceError::NotAllowed));
            }
        }
        let below = usize::try_from(before).unwrap_or(usize::MAX).wrapping_sub(1).min(message.earlier.len());
        let versions: Vec<_> = message.earlier.iter().take(below).rev().take(MAX_LISTED_VERSIONS).cloned().collect();
        if author != user && !versions.is_empty() {
            self.moderated.push(Moderated { what: Moderation::ReadVersions, room: slug.to_owned(), target, author });
        }
        Ok(VersionsPage { count: u32::try_from(below).unwrap_or(u32::MAX), versions })
    }
}
