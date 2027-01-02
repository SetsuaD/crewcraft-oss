//! The library the window shows, on the connection worker's side (task T542).
//!
//! Owns: which folder is shown and what the window knows of it, and putting a file that was sent there. Called by: `worker`,
//! which has the session. Calls: `signed_in`; `library_commands` and `share_commands` for what a refusal means.

use crewcraft_proto::library::{Change, Page, Where};
use crewcraft_proto::library_shares::Ask;
use crewcraft_ui_model::library::{LinkAnswer, News, NotPut, Put};

use crate::chat_session::ChatError;
use crate::lab_client::LabError;
use crate::library_commands::{E_NAME_TAKEN, all, why};
use crate::share_commands::{not_made, not_opened, not_saved};
use crate::signed_in::{SignedInSession, Uploaded};

/// The folder on the window, or the bin, and its first page as the window last got it.
#[derive(Default)]
pub(crate) struct Shown(Option<(String, Where, Option<Page>)>);

impl Shown {
    pub(crate) fn show(&mut self, room: String, at: Where) {
        self.0 = Some((room, at, None));
    }

    pub(crate) fn close(&mut self) {
        self.0 = None;
    }

    pub(crate) fn place(&self) -> Option<(String, Where)> {
        self.0.as_ref().map(|(room, at, _)| (room.clone(), *at))
    }

    /// The first page is `page` now: what to tell the window, if it is news, or if it was `asked` for.
    pub(crate) fn read(&mut self, page: Page, asked: bool) -> Option<News> {
        let (room, at, known) = self.0.as_mut()?;
        if !asked && known.as_ref() == Some(&page) {
            return None;
        }
        *known = Some(page.clone());
        Some(News::Page { room: room.clone(), at: *at, after: None, answer: Ok(page) })
    }
}

/// Put `sent`, which is on the server, where it was sent for. `Err` when the connection failed.
pub(crate) fn put(session: &mut SignedInSession, room: &str, put: Put, sent: &Uploaded) -> Result<Result<(), NotPut>, LabError> {
    let change = match put {
        Put::New { folder } => Change::NewDocument { folder, name: sent.name.clone(), file: sent.file },
        Put::Version { entry, seen } => Change::NewVersion { entry, seen, file: sent.file },
        Put::Share { share: to, seen } => {
            return Ok(share(session, &Ask::Save { share: to, seen, file: sent.file })?.map(drop).map_err(NotPut::Refused));
        }
    };
    let error = match session.change_library(room, change) {
        Ok(_) => return Ok(Ok(())),
        Err(error @ LabError::Chat(ChatError::Rejected(_))) => error,
        Err(error) => return Err(error),
    };
    if let (Put::New { folder }, LabError::Chat(ChatError::Rejected(E_NAME_TAKEN))) = (put, &error) {
        let there = all(session, room, Where::Folder(folder)).map(|page| page.entries).unwrap_or_default();
        let same = there.into_iter().find(|entry| entry.name.to_lowercase() == sent.name.to_lowercase());
        if let Some((entry, document)) = same.and_then(|same| Some((same.entry, same.document?))) {
            return Ok(Err(NotPut::Taken { entry, seen: document.version, file: sent.file }));
        }
    }
    Ok(Err(NotPut::Refused(why(&error))))
}

/// Do what the window asked about links to a document (task T547). `Err` when the connection failed.
pub(crate) fn share(session: &mut SignedInSession, ask: &Ask) -> Result<Result<LinkAnswer, String>, LabError> {
    let (answer, why): (_, fn(&LabError) -> String) = match ask {
        Ask::Make { room, entry, may_save, days } => (session.share_document(room, *entry, *may_save, *days).map(LinkAnswer::Made), not_made),
        Ask::List { room, entry } => (session.document_links(room, *entry).map(LinkAnswer::Links), why),
        Ask::End { room, share } => (session.end_share(room, *share).map(|()| LinkAnswer::Ended), why),
        Ask::Open { share } => (session.open_share(*share).map(|shared| LinkAnswer::Shared(Box::new(shared))), not_opened),
        Ask::Save { share, seen, file } => (session.save_share(*share, *seen, *file).map(LinkAnswer::Saved), not_saved),
    };
    match answer {
        Ok(answer) => Ok(Ok(answer)),
        Err(error @ LabError::Chat(ChatError::Rejected(_))) => Ok(Err(why(&error))),
        Err(error) => Err(error),
    }
}
