//! The notes of a meeting (task T558): a page of the Calendar area on which everybody in the meeting's room writes one text.
//!
//! Owns: `Writing` (whether the server keeps notes, and the page), and whose notes the page has. Called by: `calendar` and
//! `Window::apply`. Calls: `shared_notes` for the words, what is saved when and what the page says, and `Command::Notes`,
//! `Command::SaveNotes`, `Command::CloseNotes`.
//!
//! Leaving the page saves it. A page that could not be saved stays as it is, also behind the closed calendar.

use crewcraft_client_core::meeting_notes::Notes;
use crewcraft_proto::meeting::Meeting;
use crewcraft_ui_model::Command;
use egui::Ui;

use crate::shared_notes::{Look, Sheet, Wants};
use crate::{Action, Window};

#[derive(Default)]
pub(crate) struct Writing {
    /// Whether the server keeps notes for meetings.
    pub(crate) offered: bool,
    pub(crate) page: Option<Page>,
}

/// The notes on the screen.
pub(crate) struct Page {
    meeting: Meeting,
    sheet: Sheet,
}

impl Window {
    /// Read the notes of `meeting` and show them.
    pub(crate) fn open_notes(&mut self, meeting: Meeting) {
        self.actions.push(Action::Room(Command::Notes { meeting: meeting.id }));
        self.notes.page = Some(Page { meeting, sheet: Sheet::new() });
    }

    /// The notes of `meeting` as they are now: asked for, or changed by somebody while the page is open.
    pub(crate) fn notes_told(&mut self, meeting: u64, answer: Result<Notes, String>) {
        let Some(page) = self.notes.page.as_mut().filter(|page| page.meeting.id == meeting) else { return };
        let wants = page.sheet.told(answer);
        self.notes_want(wants);
    }

    /// What became of a save: the notes as saved, or why not; `Err(None)` when somebody else saved first.
    pub(crate) fn notes_saved(&mut self, meeting: u64, answer: Result<Notes, Option<String>>) {
        let Some(page) = self.notes.page.as_mut().filter(|page| page.meeting.id == meeting) else { return };
        if let Err(Some(why)) = &answer {
            self.notice = Some(format!("The notes of {} are not saved. {why}", page.meeting.title));
        }
        let wants = page.sheet.saved(answer);
        self.notes_want(wants);
    }

    fn notes_want(&mut self, wants: Option<Wants>) {
        let (Some(wants), Some(page)) = (wants, &self.notes.page) else { return };
        let meeting = page.meeting.id;
        self.actions.push(Action::Room(match wants {
            Wants::Save { version, text } => Command::SaveNotes { meeting, version, text },
            Wants::Read => Command::Notes { meeting },
            Wants::Close => {
                self.notes.page = None;
                Command::CloseNotes
            }
        }));
    }

    /// Leave the page, saving it first when there is something to save. The meeting it is about, or `None` when no page was
    /// open.
    pub(crate) fn leave_notes(&mut self) -> Option<u64> {
        let page = self.notes.page.as_mut()?;
        let (meeting, wants) = (page.meeting.id, page.sheet.leave());
        self.notes_want(wants);
        Some(meeting)
    }

    /// The page. The meeting it was about once it was left.
    pub(crate) fn notes_ui(&mut self, ui: &mut Ui) -> Option<u64> {
        let page = self.notes.page.as_mut()?;
        let meeting = page.meeting.id;
        let look = Look { clock: self.clock, read_only: self.archived.contains(&page.meeting.room), back: "Back to the calendar" };
        ui.heading(format!("Notes of {}", page.meeting.title));
        let (wants, left) = page.sheet.head_ui(ui, &look);
        if !page.meeting.agenda.is_empty() {
            ui.strong("Agenda");
            ui.label(&page.meeting.agenda);
        }
        page.sheet.words_ui(ui, &look, "This room is archived: its notes can be read, not changed.");
        self.notes_want(wants);
        left.then_some(meeting)
    }
}
