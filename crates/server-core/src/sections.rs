//! Each person's own sections of their room list (task T447): what the server keeps and when it changes it.
//!
//! Owns: the rules for a change. The state is a field of `Server`; `durable` journals it as `Op::Sections`, with all of the
//! person's sections in each record, and `connection` sends it. `crewcraft_proto::sections` has the format and its limits.
//!
//! They are the person's own: nobody else is told of them, and a room under one of them is still nothing but a name here.
//! A room the person leaves stays where it was until they next change their sections, should they come back.

use crewcraft_proto::sections::Section;

use crate::server::{Server, ServerError};

impl Server {
    /// `user`'s sections with their revision, 0 before the first.
    pub fn sections(&self, user: &str) -> (u64, &[Section]) {
        self.sections.get(user).map_or((0, &[]), |(revision, sections)| (*revision, sections))
    }

    /// Make `sections` all of `user`'s own, without the rooms they are not in. `Changed` when `base` is not the revision of
    /// what they have; then one token is taken from their bucket, as each change is one more record (`RateLimited`). Returns
    /// the revision afterwards, and whether this changed anything.
    pub fn set_sections(&mut self, user: &str, base: u64, sections: &[Section], now_ms: u64) -> Result<(u64, bool), ServerError> {
        let (revision, have) = self.sections(user);
        if base != revision {
            return Err(ServerError::Changed);
        }
        let member = |room: &String| self.room(room).is_ok_and(|service| service.role(user).is_some());
        let mut wanted = sections.to_vec();
        wanted.iter_mut().for_each(|section| section.rooms.retain(member));
        if wanted == have {
            return Ok((revision, false));
        }
        if !self.take_token(user, now_ms) {
            return Err(ServerError::RateLimited);
        }
        Ok((self.replace_sections(user, wanted), true))
    }

    /// Put `sections`, which were checked, in place of `user`'s, and return their new revision.
    pub(crate) fn replace_sections(&mut self, user: &str, sections: Vec<Section>) -> u64 {
        let kept = self.sections.entry(user.to_owned()).or_default();
        *kept = (kept.0 + 1, sections);
        kept.0
    }
}
