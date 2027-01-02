//! Messages people reported to the moderators (task T486).
//!
//! Owns: the open reports (`Server::reports`), who may report what, and what closing one does. A report is journaled as
//! `Op::Report` with the message as it was then, so moderators need no way into the room, and later changes to the message
//! hide nothing. Who is a moderator is `new_room::People::moderates`. Called by `connection`.
//!
//! What a moderator does with a report goes in the audit log, through `DurableServer::take_moderated`.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crewcraft_proto::new_room::MAX_ROOM_NAME;
use crewcraft_proto::reports::{Handle, MAX_LISTED_REPORTS, MAX_REASON, MAX_REPORTED, Report, Reports};

use crate::durable::{CurrentMessage, DurableError, DurableServer, Moderated, Moderation, live_message};
use crate::html_text::html_text;
use crate::op::Op;
use crate::room_search::RoomSearch;
use crate::room_service::ServiceError;
use crate::server::{Server, ServerError};

/// The most open reports one person has.
pub const MAX_OPEN_REPORTS: usize = 20;

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Open {
    /// The number of the last one there was.
    last: u64,
    reports: BTreeMap<u64, Reported>,
}

/// A message as somebody reported it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reported {
    pub slug: String,
    pub target: u64,
    pub reporter: String,
    pub author: String,
    pub text: String,
    pub reason: String,
    pub at_ms: u64,
}

impl Open {
    pub(crate) fn add(&mut self, report: Reported) {
        self.last += 1;
        self.reports.insert(self.last, report);
    }

    /// Every report of the message is done with.
    pub(crate) fn close(&mut self, slug: &str, target: u64) {
        self.reports.retain(|_, report| report.slug != slug || report.target != target);
    }

    /// The messages of `slug` that somebody reported and no moderator has seen to.
    pub(crate) fn reported_in(&self, slug: &str) -> BTreeSet<u64> {
        self.reports.values().filter(|report| report.slug == slug).map(|report| report.target).collect()
    }
}

/// The start of `text`, at most `limit` bytes.
fn start_of(text: &str, limit: usize) -> &str {
    let end = (0..=limit.min(text.len())).rev().find(|end| text.is_char_boundary(*end)).unwrap_or(0);
    &text[..end]
}

/// A message is deleted by somebody who may not be in the room: search and the current messages forget it.
pub(crate) fn forget(
    server: &Server,
    search: &mut RoomSearch,
    messages: &mut HashMap<String, BTreeMap<u64, CurrentMessage>>,
    slug: &str,
    target: u64,
    cursor: u64,
) {
    if let Some(event) = server.room(slug).ok().and_then(|room| room.event_at(cursor)) {
        search.index(slug, cursor, &event);
    }
    if let Some(messages) = messages.get_mut(slug) {
        messages.remove(&target);
    }
}

impl DurableServer {
    /// `user`, who is in room `slug`, reports the message at `target`, which somebody else wrote. A second report of the same
    /// message by the same person changes nothing. `RateLimited` too when `MAX_OPEN_REPORTS` of theirs are open.
    pub fn report(&mut self, slug: &str, user: &str, target: u64, reason: &str, now_ms: u64) -> Result<(), DurableError> {
        self.check_alive()?;
        let message = live_message(&self.server, &self.previews, slug, user, target).map_err(DurableError::Server)?;
        if message.author == user {
            return Err(DurableError::Server(ServerError::Service(ServiceError::NotAllowed)));
        }
        let mine = self.server.reports.reports.values().filter(|report| report.reporter == user);
        if mine.clone().any(|report| report.slug == slug && report.target == target) {
            return Ok(());
        }
        let (mine, author) = (mine.count(), message.author.clone());
        let mut text = html_text(&message.html);
        let files = self.attachments.get(&(slug.to_owned(), target)).into_iter().flatten();
        let names: Vec<&str> = files.filter_map(|file| self.files.get(file)).map(|file| file.name.as_str()).collect();
        // A message of files only says their names itself.
        if !names.is_empty() && !text.starts_with("Files: ") {
            text = format!("{}\nFiles: {}", start_of(&text, MAX_REPORTED / 2), names.join(", "));
        }
        if mine >= MAX_OPEN_REPORTS || !self.server.take_token(user, now_ms) {
            return Err(DurableError::Server(ServerError::RateLimited));
        }
        let report = Reported {
            slug: slug.to_owned(),
            target,
            reporter: user.to_owned(),
            author,
            text: start_of(&text, MAX_REPORTED).to_owned(),
            reason: start_of(reason.trim(), MAX_REASON).to_owned(),
            at_ms: now_ms,
        };
        self.record(&Op::Report(report.clone()))?;
        self.server.reports.add(report);
        Ok(())
    }

    /// The open reports, for the moderator `user`, after doing `handle` with the message of the report with that number. One
    /// that is closed already is left as it is. `NotAllowed`: the message cannot be deleted from an archive.
    pub fn handle_reports(&mut self, user: &str, handle: Option<(Handle, u64)>) -> Result<Reports, DurableError> {
        self.check_alive()?;
        if let Some((what, number)) = handle
            && let Some(Reported { slug, target, author, .. }) = self.server.reports.reports.get(&number).cloned()
        {
            // Its author may have deleted it by now.
            let there = self.previews.get(&slug).is_some_and(|messages| messages.contains_key(&target));
            let did = if what == Handle::Delete && there {
                let cursor = self.server.delete_reported(&slug, user, target).map_err(DurableError::Server)?;
                self.record(&Op::DeleteReported { slug: slug.clone(), actor: user.to_owned(), target })?;
                self.detach(&slug, target);
                forget(&self.server, &mut self.search, &mut self.previews, &slug, target, cursor);
                Moderation::Deleted
            } else {
                self.record(&Op::CloseReports { slug: slug.clone(), actor: user.to_owned(), target })?;
                Moderation::ClosedReport
            };
            self.server.reports.close(&slug, target);
            self.moderated.push(Moderated { what: did, room: slug, target, author });
        }
        let open = &self.server.reports.reports;
        let listed = open.iter().take(MAX_LISTED_REPORTS).map(|(number, report)| {
            let slug = &report.slug;
            let name = crate::teams::full_name(&self.server, slug).filter(|_| !crate::direct::is_direct(&self.server, slug)).unwrap_or_default();
            let there = self.previews.get(slug).is_some_and(|messages| messages.contains_key(&report.target));
            Report {
                number: *number,
                room: start_of(&name, MAX_ROOM_NAME).to_owned(),
                deletable: there && self.server.room(slug).is_ok_and(|room| !room.is_imported()),
                author: report.author.clone(),
                reporter: report.reporter.clone(),
                reported_ms: report.at_ms,
                text: report.text.clone(),
                reason: report.reason.clone(),
            }
        });
        Ok(Reports { open: u32::try_from(open.len()).unwrap_or(u32::MAX), listed: listed.collect() })
    }
}
