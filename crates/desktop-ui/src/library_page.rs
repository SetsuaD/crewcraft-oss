//! A room's library in the window (task T542, REQUIREMENTS 2.14): its folders and documents, in the conversation's place.
//!
//! Owns: the page (`LibraryPane`): which folder or the bin is shown and what the worker said is there, the options of one
//! entry with the form that one of them opened, and what is being moved or copied. Called by `lib.rs`, which has the Library
//! button beside Members, draws the page and passes the worker's `library::News` on. Nothing is changed here: `Ask` goes to
//! the worker, and the page shows a change once the server's list has it.
//!
//! An entry is moved or copied as with cut and paste: its button takes it up, the person opens the folder it goes to, and
//! puts it down there. So every folder can be reached the one way there is, by keyboard too.
//!
//! Keyboard focus: a form has it in its field, a question on the answer that changes nothing. After a change it is on the
//! entry it was about, and after opening a folder on the first thing in it.

use std::path::PathBuf;

use crewcraft_client_core::library::{Change, Entry, Page, TOP, Version, Where};
use crewcraft_client_core::library_shares::Ask as LinkAsk;
use crewcraft_client_core::rules::Doing;
use crewcraft_ui_model::Command;
use crewcraft_ui_model::library::{Ask, News, NotPut, Put};
use egui::{Button, Key, RichText, Role, ScrollArea, Ui, WidgetInfo};

use crate::attach::{FilesFor, FilesFrom};
use crate::forward::What;
use crate::new_room::part;
use crate::{Action, Clock, FileChip, PhonePane, Window, attach_path, focus_if, live_label, short_size, shown_time};

pub(crate) mod links;

/// The longest name an entry has, in characters; the server counts bytes.
const MAX_NAME: usize = 255;
/// In a page narrower than this an entry's words have no room beside its buttons.
const SIDE_BY_SIDE: f32 = 420.0;

/// A control keyboard focus moves to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    /// The button in the room's header that opens the page.
    Library,
    Close,
    /// The first entry; without one, Close.
    First,
    /// This entry's options; when it is not there, Close.
    Entry(u32),
    NewFolder,
    AddFile,
    /// The open form's field.
    Field,
    /// The answer that changes nothing.
    Safe,
    /// The button that puts down what was taken up.
    Here,
    /// The first entry after the ones there were before more came.
    Older(usize),
    /// The button that copies this link.
    Link([u8; 16]),
    /// The button that opens the folder in the file manager.
    Outside,
}

/// What is open on the page.
#[derive(Default)]
enum Form {
    #[default]
    None,
    /// And the name typed for it.
    NewFolder(String),
    /// And the path typed of the file on this computer.
    AddFile(String),
    /// The rest are about the entry whose options are shown.
    NewVersion(String),
    Rename(String),
    Delete,
    /// Its versions, once they are here, or why they are not.
    Versions(Option<Result<Vec<Version>, String>>),
    /// The links to it (task T547).
    Links(links::LinksForm),
}

/// What was taken up.
enum Carried {
    /// To be moved.
    Move(Entry),
    /// A file a copy of which is put down, and the entry it was taken up from here.
    Copy(FileChip, Option<u32>),
}

impl Carried {
    fn from(&self) -> Option<Focus> {
        match self {
            Self::Move(entry) => Some(Focus::Entry(entry.entry)),
            Self::Copy(_, from) => Some(from.map_or(Focus::First, Focus::Entry)),
        }
    }
}

/// A file whose name a document in the folder has already.
struct Taken {
    name: String,
    entry: u32,
    seen: u16,
    file: [u8; 16],
}

pub(crate) struct LibraryPane {
    /// Whether the server has libraries.
    pub(crate) offered: bool,
    /// Whether the computer's file manager has them (task T550).
    outside: bool,
    room: Option<String>,
    at: Where,
    page: Option<Page>,
    /// Why what is there could not be read.
    failed: Option<String>,
    /// More entries were asked for, and whether the keyboard was on the button that did.
    asked_more: Option<bool>,
    /// The entry whose options are shown.
    open: Option<u32>,
    form: Form,
    carried: Option<Carried>,
    /// How many files are on their way.
    adding: usize,
    taken: Vec<Taken>,
    /// A change was sent and is not answered.
    changing: bool,
    /// What the last change came to, and whether that is a refusal.
    said: Option<(String, bool)>,
    focus_to: Option<Focus>,
    /// Where focus goes once the page has the change.
    focus_after: Option<Focus>,
}

impl Default for LibraryPane {
    fn default() -> Self {
        Self {
            offered: false,
            outside: false,
            room: None,
            at: Where::Folder(TOP),
            page: None,
            failed: None,
            asked_more: None,
            open: None,
            form: Form::None,
            carried: None,
            adding: 0,
            taken: Vec::new(),
            changing: false,
            said: None,
            focus_to: None,
            focus_after: None,
        }
    }
}

/// What the page is drawn with.
struct Look {
    clock: Option<Clock>,
    /// Whether an entry's words stand above its buttons.
    stacked: bool,
    /// Whether the person may change the library.
    changes: bool,
    /// Whether a document can become a tab of the room (T645).
    tabs: bool,
    /// Whether files come from a phone's own pickers.
    picks: bool,
    /// Whether the person may send files at all (T656).
    sends: bool,
    from: FilesFrom,
    /// Whether the folder can be opened in a file manager.
    outside: bool,
    /// Who is signed in, and where: a link names the server.
    email: String,
    server: String,
}

/// What a person did on the page.
enum Did {
    Close,
    Go(Where),
    Again,
    Form(Form, Option<u32>),
    Open(Option<u32>),
    TakeUp(Carried),
    /// Ask for the room this goes to.
    Elsewhere(What),
    /// Make a tab of the room that shows this document (T645).
    Tab(u32, String),
    PutDown,
    Leave,
    Change(Change),
    Put(Put, PathBuf),
    Pick(Put, bool),
    /// Show the computer's file chooser for this.
    Choose(Put),
    Save {
        file: [u8; 16],
        size: u64,
        name: String,
    },
    More(bool),
    /// Leave the file whose name is taken out.
    LeaveOut,
    Wrong(&'static str),
    Say(&'static str),
    /// Open this folder in the computer's file manager.
    OpenOutside(u32),
    ShutOutside,
    Link(links::MakeOrEnd),
}

impl LibraryPane {
    fn entry(&self, entry: u32) -> Option<&Entry> {
        self.page.as_ref()?.entries.iter().find(|there| there.entry == entry)
    }

    /// A file from elsewhere: the person says which folder a copy of it goes to.
    pub(crate) fn take_file_up(&mut self, file: FileChip) {
        self.carried = Some(Carried::Copy(file, None));
        self.focus_to = Some(Focus::Here);
    }

    /// Keyboard focus goes back to the entry whose options are shown.
    pub(crate) fn focus_options(&mut self) {
        self.focus_to = self.open.map(Focus::Entry);
    }

    fn put_form_away(&mut self, focus: Option<Focus>) {
        self.form = Form::None;
        self.focus_to = focus;
    }

    /// The folder above the one shown; `None` at the top.
    fn above(&self) -> Option<Where> {
        match (self.at, &self.page) {
            (Where::Folder(TOP), _) => None,
            (Where::Bin, _) | (_, None) => Some(Where::Folder(TOP)),
            (Where::Folder(_), Some(page)) => Some(Where::Folder(page.path.iter().rev().nth(1).map_or(TOP, |(folder, _)| *folder))),
        }
    }

    /// Where focus goes when the form that is open is put away.
    fn opener(&self) -> Option<Focus> {
        match (&self.form, self.open) {
            (Form::NewFolder(_), _) => Some(Focus::NewFolder),
            (Form::AddFile(_), _) => Some(Focus::AddFile),
            (_, entry) => entry.map(Focus::Entry),
        }
    }

    /// What is there, in words.
    fn describe(&self) -> String {
        let count = match (&self.failed, &self.page) {
            (Some(why), _) => return why.clone(),
            (None, None) => return "Reading the library...".to_owned(),
            (None, Some(page)) => page.entries.len(),
        };
        let more = self.page.as_ref().is_some_and(|page| page.more);
        match (count, self.at) {
            (0, Where::Bin) => "The bin is empty.".to_owned(),
            (0, _) => "Nothing is here yet.".to_owned(),
            (1, _) => "1 entry.".to_owned(),
            (count, _) if more => format!("The first {count} entries."),
            (count, _) => format!("{count} entries."),
        }
    }

    /// An answer of the worker about the library shown.
    fn told(&mut self, news: News) {
        match news {
            News::Offered(_) | News::Found { .. } | News::NotAttached { .. } | News::Opened(_) | News::Shut => {}
            News::Share { ask, answer } => self.links_told(&ask, answer),
            News::Page { at, after, answer, .. } => {
                if at != self.at {
                    return;
                }
                let by_keyboard = after.as_ref().and_then(|_| self.asked_more.take());
                match (answer, &mut self.page) {
                    (Err(why), _) => {
                        self.failed = Some(why);
                        if after.is_none() {
                            self.page = None;
                        }
                    }
                    (Ok(page), Some(shown)) if after.is_some() => {
                        self.focus_to = (by_keyboard == Some(true)).then_some(Focus::Older(shown.entries.len())).or(self.focus_to);
                        shown.entries.extend(page.entries);
                        shown.more = page.more;
                    }
                    (Ok(page), _) => {
                        (self.page, self.failed) = (Some(page), None);
                        self.focus_to = self.focus_after.take().or(self.focus_to);
                        // Somebody else took it away meanwhile.
                        if self.open.is_some_and(|open| self.entry(open).is_none()) {
                            self.open = None;
                            if !matches!(self.form, Form::NewFolder(_) | Form::AddFile(_)) {
                                self.form = Form::None;
                            }
                            self.focus_to = self.focus_to.or(Some(Focus::Close));
                        }
                    }
                }
            }
            News::Versions { entry, answer, .. } => {
                if let (Some(open), Form::Versions(versions)) = (self.open, &mut self.form)
                    && open == entry
                {
                    *versions = Some(answer);
                }
            }
            News::Changed { change, answer, .. } => {
                self.changing = false;
                match answer {
                    Ok(()) => {
                        self.focus_after = Some(focus_after(&change));
                        self.said = Some((said(&change).to_owned(), false));
                        if matches!(change, Change::Move { .. } | Change::NewDocument { .. }) {
                            self.carried = None;
                        }
                        self.form = Form::None;
                    }
                    Err(why) => {
                        self.said = Some((why, true));
                        self.focus_to = Some(match (&self.form, &self.carried) {
                            (Form::NewFolder(_) | Form::Rename(_), _) => Focus::Field,
                            (Form::Delete, _) => Focus::Safe,
                            (_, Some(_)) => Focus::Here,
                            _ => self.open.map_or(Focus::Close, Focus::Entry),
                        });
                    }
                }
            }
            News::Adding { files, .. } => self.adding += files,
            News::Put { name, answer, .. } => {
                self.adding = self.adding.saturating_sub(1);
                match answer {
                    Ok(()) => self.said = Some((format!("{name} is in the library."), false)),
                    Err(NotPut::Stopped) => {}
                    Err(NotPut::Refused(why)) => self.said = Some((format!("{name} is not in the library. {why}"), true)),
                    Err(NotPut::Taken { entry, seen, file }) => self.taken.push(Taken { name, entry, seen, file }),
                }
            }
        }
    }
}

fn focus_after(change: &Change) -> Focus {
    match change {
        Change::NewFolder { .. } => Focus::NewFolder,
        Change::Rename { entry, .. } | Change::Move { entry, .. } | Change::NewVersion { entry, .. } => Focus::Entry(*entry),
        Change::NewDocument { .. } | Change::Delete { .. } | Change::Restore { .. } => Focus::First,
    }
}

fn said(change: &Change) -> &'static str {
    match change {
        Change::NewFolder { .. } => "The folder is made.",
        Change::NewDocument { .. } => "The copy is here.",
        Change::NewVersion { .. } => "It is the newest version now.",
        Change::Rename { .. } => "It is renamed.",
        Change::Move { .. } => "It is here now.",
        Change::Delete { .. } => "Deleted. It can be restored from the bin for 30 days.",
        Change::Restore { .. } => "Restored.",
    }
}

impl Window {
    /// The name of the library of `room`: a person's own files are in the room with their notes.
    pub(crate) fn library_name(&self, room: &str) -> String {
        if self.is_notes(room) { "Your files".to_owned() } else { format!("Library of {}", self.label(room)) }
    }

    /// The Library button, beside Members.
    pub(crate) fn library_button(&mut self, ui: &mut Ui, room: &str) {
        if !self.library.offered {
            return;
        }
        let button = ui.button(if self.is_notes(room) { "Your files" } else { "Library" });
        focus_if(&mut self.library.focus_to, Focus::Library, &button);
        if button.clicked() {
            self.open_library(room);
        }
    }

    pub(crate) fn library_shows(&self, room: &str) -> bool {
        self.library.room.as_deref() == Some(room)
    }

    pub(crate) fn open_library(&mut self, room: &str) {
        self.open_library_at(room, Where::Folder(TOP));
    }

    fn open_library_at(&mut self, room: &str, at: Where) {
        self.library = LibraryPane {
            offered: true,
            outside: self.library.outside,
            room: Some(room.to_owned()),
            at,
            focus_to: Some(Focus::Close),
            ..LibraryPane::default()
        };
        self.ask_library(Ask::Show { room: room.to_owned(), at });
    }

    /// Open the library of `room` at the folder a document is in, with the focus on it (task T546).
    pub(crate) fn show_in_library(&mut self, room: &str, folder: u32, entry: u32) {
        self.close_activity();
        self.open_room(room, true);
        self.phone_pane = PhonePane::Conversation;
        self.open_library_at(room, Where::Folder(folder));
        self.library.focus_after = Some(Focus::Entry(entry));
    }

    /// Put the page away. Files on their way still arrive.
    pub(crate) fn put_library_away(&mut self) {
        if self.library.room.is_some() {
            self.library = LibraryPane { offered: self.library.offered, outside: self.library.outside, ..LibraryPane::default() };
            self.ask_library(Ask::Close);
        }
    }

    fn close_library(&mut self) {
        self.put_library_away();
        self.library.focus_to = Some(Focus::Library);
    }

    fn ask_library(&mut self, ask: Ask) {
        self.actions.push(Action::Room(Command::Library(ask)));
    }

    /// Esc, or a phone's Back: put the innermost thing away; then go up a folder; from the top, close the page.
    pub(crate) fn library_escape(&mut self) {
        let pane = &mut self.library;
        if !matches!(pane.form, Form::None) {
            let opener = pane.opener();
            pane.put_form_away(opener);
        } else if !pane.taken.is_empty() {
            pane.taken.remove(0);
            pane.focus_to = Some(Focus::Close);
        } else if let Some(carried) = pane.carried.take() {
            pane.focus_to = carried.from();
        } else if let Some(entry) = pane.open.take() {
            pane.focus_to = Some(Focus::Entry(entry));
        } else if let Some(above) = pane.above() {
            self.go_in_library(above);
        } else {
            self.close_library();
        }
    }

    pub(crate) fn library_told(&mut self, news: News) {
        let news = match news {
            News::Found { ask, answer } => return self.found_documents(&ask, answer),
            News::Share { ask: ask @ (LinkAsk::Open { .. } | LinkAsk::Save { .. }), answer } => return self.opened_link_told(&ask, answer),
            News::Opened(answer) => return self.opened_outside(answer),
            News::Shut => {
                self.library.outside = false;
                self.library.said = Some(("Your libraries are no longer in the file manager.".to_owned(), false));
                return;
            }
            news => news,
        };
        let of = match &news {
            News::Found { .. } | News::Opened(_) | News::Shut | News::Share { ask: LinkAsk::Open { .. } | LinkAsk::Save { .. }, .. } => return,
            News::Offered(offered) => {
                self.library.offered = *offered;
                return;
            }
            News::Page { room, .. }
            | News::Versions { room, .. }
            | News::Changed { room, .. }
            | News::NotAttached { room, .. }
            | News::Adding { room, .. }
            | News::Put { room, .. }
            | News::Share { ask: LinkAsk::Make { room, .. } | LinkAsk::List { room, .. } | LinkAsk::End { room, .. }, .. } => room,
        };
        if let News::NotAttached { room, name, why } = &news {
            self.phone_files.one_done(room);
            self.notice = Some(format!("{name} is not attached. {why}"));
            return;
        }
        if self.library.room.as_ref() == Some(of) {
            let entry = self.library.open;
            // Who opened one, and how many there are, may be news as well.
            let again = match &news {
                News::Share { ask: LinkAsk::Make { room, .. } | LinkAsk::End { room, .. }, .. } => entry.map(|entry| (room.clone(), entry)),
                _ => None,
            };
            self.library.told(news);
            if let Some((room, entry)) = again {
                self.ask_library(Ask::Share(LinkAsk::List { room, entry }));
            }
            return;
        }
        // The page was closed meanwhile: what came of a file is still said.
        if let News::Put { room, name, answer } = news {
            let library = self.library_name(&room);
            match answer {
                Ok(()) => self.announce(format!("{library}: {name} is there now.")),
                Err(NotPut::Stopped) => {}
                Err(NotPut::Refused(why)) => self.notice = Some(format!("{library}: {name} was not added. {why}")),
                Err(NotPut::Taken { .. }) => self.notice = Some(format!("{library}: {name} was not added. There is a document with that name.")),
            }
        }
    }

    /// What came of opening a folder in the file manager (task T550).
    fn opened_outside(&mut self, answer: Result<(), String>) {
        let (said, failed) = match answer {
            Ok(()) => ("The file manager has your libraries.".to_owned(), false),
            Err(why) => (format!("The file manager did not open it. {why}"), true),
        };
        self.library.outside |= !failed;
        if self.library.room.is_some() {
            self.library.said = Some((said, failed));
        } else if failed {
            self.notice = Some(said);
        }
    }

    fn go_in_library(&mut self, at: Where) {
        let pane = &mut self.library;
        let Some(room) = pane.room.clone() else { return };
        // What was entered is there no more; what was taken up comes along.
        (pane.at, pane.page, pane.failed, pane.asked_more, pane.open, pane.form, pane.said) = (at, None, None, None, None, Form::None, None);
        pane.focus_after = Some(if pane.carried.is_some() { Focus::Here } else { Focus::First });
        self.ask_library(Ask::Show { room, at });
    }

    pub(crate) fn library_ui(&mut self, ui: &mut Ui, room: &str, phone: bool) {
        let name = self.library_name(room);
        let look = Look {
            clock: self.clock,
            stacked: phone || ui.available_width() < SIDE_BY_SIDE,
            changes: self.takes_posts(room),
            tabs: self.tabs.may_change(room),
            picks: self.phone_files.offered,
            sends: self.may(Doing::SendFiles),
            from: self.files_from(),
            outside: !self.phone_files.offered && !self.archived.contains(room),
            email: self.email.clone(),
            server: self.server.clone(),
        };
        let pane = &mut self.library;
        let mut did = Vec::new();
        egui::Panel::top("crewcraft-library-header").show(ui, |ui| header_ui(ui, &name, pane, &mut did));
        egui::CentralPanel::default_margins().show(ui, |ui| {
            ScrollArea::vertical().id_salt(("crewcraft-library", pane_key(pane.at))).auto_shrink(false).show(ui, |ui| {
                above_ui(ui, pane, &look, &mut did);
                entries_ui(ui, pane, &look, &mut did);
            });
        });
        if look.changes && !look.picks && matches!(self.library.at, Where::Folder(_)) {
            self.library_drops(ui, &mut did);
        }
        for did in did {
            self.library_did(room, did);
        }
    }

    /// Files dropped onto the window go into the folder shown.
    fn library_drops(&self, ui: &Ui, did: &mut Vec<Did>) {
        let Where::Folder(folder) = self.library.at else { return };
        let dropped = ui.ctx().input(|input| input.raw.dropped_files.clone());
        did.extend(
            dropped.iter().map(|file| file.path().to_path_buf()).filter(|path| path.is_absolute()).map(|path| Did::Put(Put::New { folder }, path)),
        );
    }

    /// There is no chooser for `put`: its path is typed, if the person is still there.
    pub(crate) fn type_library_path(&mut self, room: &str, put: Put) {
        if self.library.room.as_deref() == Some(room) {
            self.library_did(room, path_form(put));
        }
    }

    fn library_did(&mut self, room: &str, did: Did) {
        let room = room.to_owned();
        let pane = &mut self.library;
        match did {
            Did::Close => self.close_library(),
            Did::Go(at) => self.go_in_library(at),
            Did::Again => {
                (pane.failed, pane.focus_after) = (None, Some(Focus::Close));
                let at = pane.at;
                self.ask_library(Ask::Show { room, at });
            }
            Did::Form(Form::None, _) => {
                let opener = pane.opener();
                pane.put_form_away(opener);
            }
            Did::Form(form, entry) => {
                pane.focus_to = Some(if matches!(form, Form::Delete | Form::Versions(_) | Form::Links(_)) { Focus::Safe } else { Focus::Field });
                (pane.open, pane.said) = (entry.or(pane.open), None);
                pane.form = form;
                match (&pane.form, entry) {
                    (Form::Versions(_), Some(entry)) => self.ask_library(Ask::Versions { room, entry }),
                    (Form::Links(_), Some(entry)) => self.ask_library(Ask::Share(LinkAsk::List { room, entry })),
                    _ => {}
                }
            }
            Did::Open(entry) => (pane.open, pane.form, pane.said) = (entry, Form::None, None),
            Did::TakeUp(carried) => {
                (pane.carried, pane.open, pane.form, pane.said) = (Some(carried), None, Form::None, None);
                pane.focus_to = Some(Focus::Here);
            }
            Did::Elsewhere(what) => self.start_file(&room, what),
            Did::Tab(entry, name) => self.tab_for_document(&room, entry, &name),
            Did::PutDown => {
                if let (Some(carried), Where::Folder(folder)) = (&pane.carried, pane.at) {
                    let change = match carried {
                        Carried::Copy(file, _) => Change::NewDocument { folder, name: file.name.clone(), file: file.file },
                        Carried::Move(entry) => Change::Move { entry: entry.entry, folder },
                    };
                    self.library_did(&room, Did::Change(change));
                }
            }
            Did::Leave => {
                pane.focus_to = pane.carried.take().and_then(|carried| carried.from());
            }
            Did::Change(change) => {
                (pane.changing, pane.said) = (true, None);
                self.ask_library(Ask::Change { room, change });
            }
            Did::Put(put, path) => {
                (pane.adding, pane.said) = (pane.adding + 1, None);
                if !matches!(pane.form, Form::None) {
                    let opener = pane.opener();
                    pane.put_form_away(opener);
                }
                self.ask_library(Ask::Put { room, put, path });
            }
            Did::Choose(put) => self.actions.push(Action::ChooseFiles(FilesFor::Library { room, put })),
            Did::Pick(put, photos) => self.actions.push(Action::PickForLibrary { room, put, photos }),
            Did::Save { file, size, name } => self.actions.push(Action::Room(Command::Save { file, size, name, to: None })),
            Did::More(by_keyboard) => {
                let after = pane.page.as_ref().and_then(|page| page.entries.last()).map(Entry::place);
                if let Some(after) = after {
                    pane.asked_more = Some(by_keyboard);
                    let at = pane.at;
                    self.ask_library(Ask::More { room, at, after });
                }
            }
            Did::LeaveOut => {
                pane.taken.remove(0);
                pane.focus_to = Some(Focus::Close);
            }
            Did::Say(what) => pane.said = Some((what.to_owned(), false)),
            Did::OpenOutside(folder) => {
                pane.said = Some(("Opening it in the file manager...".to_owned(), false));
                self.ask_library(Ask::OpenFolder { room, folder });
            }
            Did::ShutOutside => {
                pane.focus_to = Some(Focus::Outside);
                self.ask_library(Ask::ShutFolders);
            }
            Did::Link(what) => {
                (pane.changing, pane.said) = (true, None);
                self.ask_library(Ask::Share(match what {
                    links::MakeOrEnd::Make { entry, may_save, days } => LinkAsk::Make { room, entry, may_save, days },
                    links::MakeOrEnd::End(share) => LinkAsk::End { room, share },
                }));
            }
            Did::Wrong(why) => {
                pane.said = Some((why.to_owned(), true));
                pane.focus_to = Some(Focus::Field);
            }
        }
    }
}

fn pane_key(at: Where) -> Option<u32> {
    if let Where::Folder(folder) = at { Some(folder) } else { None }
}

/// The name of the library, the way from its top to what is shown, and Close library: always in sight.
fn header_ui(ui: &mut Ui, name: &str, pane: &mut LibraryPane, did: &mut Vec<Did>) {
    ui.horizontal_wrapped(|ui| {
        ui.heading(name);
        let button = ui.button("Close library");
        if matches!(pane.focus_to, Some(Focus::First)) && pane.page.as_ref().is_some_and(|page| page.entries.is_empty()) {
            pane.focus_to = Some(Focus::Close);
        }
        if let Some(Focus::Entry(entry)) = pane.focus_to
            && pane.page.is_some()
            && pane.entry(entry).is_none()
        {
            pane.focus_to = Some(Focus::Close);
        }
        focus_if(&mut pane.focus_to, Focus::Close, &button);
        if button.clicked() {
            did.push(Did::Close);
        }
    });
    let path = pane.page.as_ref().map(|page| page.path.as_slice()).unwrap_or_default();
    if pane.at == Where::Folder(TOP) {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        let button = ui.button("All folders");
        if button.clicked() {
            did.push(Did::Go(Where::Folder(TOP)));
        }
        if pane.at == Where::Bin {
            ui.strong("Bin");
        }
        for (index, (folder, name)) in path.iter().enumerate() {
            ui.label("/");
            if index + 1 == path.len() {
                ui.strong(name);
            } else {
                let button = ui.add(Button::new(name).truncate());
                button.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("{name}, folder above")));
                if button.clicked() {
                    did.push(Did::Go(Where::Folder(*folder)));
                }
            }
        }
    });
}

/// What stands above the entries: what is there, what is happening, and what can be done in this folder.
fn above_ui(ui: &mut Ui, pane: &mut LibraryPane, look: &Look, did: &mut Vec<Did>) {
    let warn = ui.visuals().warn_fg_color;
    live_label(ui, "crewcraft-library-says", RichText::new(pane.describe()));
    if pane.failed.is_some() && ui.button("Try again").clicked() {
        did.push(Did::Again);
    }
    match pane.adding {
        0 => {}
        1 => live_label(ui, "crewcraft-library-adding", RichText::new("Adding 1 file...")),
        files => live_label(ui, "crewcraft-library-adding", RichText::new(format!("Adding {files} files..."))),
    }
    match &pane.said {
        Some((said, true)) => live_label(ui, "crewcraft-library-said", RichText::new(said).color(warn)),
        Some((said, false)) => live_label(ui, "crewcraft-library-said", RichText::new(said)),
        None if pane.changing => live_label(ui, "crewcraft-library-said", RichText::new("Changing it...")),
        None => {}
    }
    if !look.changes {
        ui.weak("You can read this library, but not change it.");
    }
    if let Some(taken) = pane.taken.first() {
        let (entry, seen, file) = (taken.entry, taken.seen, taken.file);
        let question = format!("There is a document called {} already. Save yours as its next version?", taken.name);
        let change = Change::NewVersion { entry, seen, file };
        part(ui, ("library-taken", ""), |ui| {
            live_label(ui, "question", RichText::new(question));
            ui.horizontal_wrapped(|ui| {
                if ui.button("Leave it out").clicked() {
                    did.push(Did::LeaveOut);
                }
                if ui.add_enabled(!pane.changing, Button::new("Save as next version")).clicked() {
                    did.extend([Did::Change(change), Did::LeaveOut]);
                }
            });
        });
    }
    if let Some(carried) = &pane.carried {
        let (what, name, here) = match carried {
            Carried::Copy(file, _) => ("Copying", &file.name, "Copy here"),
            Carried::Move(entry) => ("Moving", &entry.name, "Move here"),
        };
        let is_folder = matches!(pane.at, Where::Folder(_));
        ui.label(format!("{what} {name}. Open the folder it goes to."));
        part(ui, ("library-carried", ""), |ui| {
            ui.horizontal_wrapped(|ui| {
                let here = ui.add_enabled(is_folder && !pane.changing, Button::new(here));
                focus_if(&mut pane.focus_to, Focus::Here, &here);
                if here.clicked() {
                    did.push(Did::PutDown);
                }
                if ui.button("Cancel").clicked() {
                    did.push(Did::Leave);
                }
            });
        });
    } else {
        folder_ui(ui, pane, look, did);
    }
    ui.add_space(6.0);
}

/// What can be done in this folder, or the form for it.
fn folder_ui(ui: &mut Ui, pane: &mut LibraryPane, look: &Look, did: &mut Vec<Did>) {
    let busy = pane.changing;
    match (&mut pane.form, pane.at) {
        (Form::NewFolder(name), Where::Folder(folder)) => {
            if let Some(answer) = field_ui(ui, ("Name of the new folder", "Make folder"), name, busy, &mut pane.focus_to) {
                did.push(if answer { Did::Change(Change::NewFolder { folder, name: name.trim().to_owned() }) } else { Did::Form(Form::None, None) });
            }
        }
        (Form::AddFile(path), Where::Folder(folder)) => {
            if let Some(answer) = field_ui(ui, ("Path of the file to add", "Add"), path, false, &mut pane.focus_to) {
                did.push(put_at(answer, Put::New { folder }, path));
            }
        }
        (_, at) => {
            // Its buttons keep the focus when something is said above them.
            part(ui, ("library-folder", ""), |ui| {
                ui.horizontal_wrapped(|ui| {
                    if let Where::Folder(folder) = at
                        && look.changes
                    {
                        let make = ui.button("New folder");
                        focus_if(&mut pane.focus_to, Focus::NewFolder, &make);
                        if make.clicked() {
                            did.push(Did::Form(Form::NewFolder(String::new()), None));
                        }
                        if look.sends && look.picks && ui.button("Add photo").clicked() {
                            did.push(Did::Pick(Put::New { folder }, true));
                        }
                        if look.sends {
                            let add = ui.button("Add file");
                            focus_if(&mut pane.focus_to, Focus::AddFile, &add);
                            if add.clicked() {
                                did.push(look.file(Put::New { folder }));
                            }
                        }
                    }
                    if at != Where::Bin && ui.button("Bin").clicked() {
                        did.push(Did::Go(Where::Bin));
                    }
                    if let Where::Folder(folder) = at
                        && look.outside
                    {
                        let open = ui.button("Open in file manager");
                        focus_if(&mut pane.focus_to, Focus::Outside, &open);
                        if open.clicked() {
                            did.push(Did::OpenOutside(folder));
                        }
                    }
                });
                if pane.outside && at != Where::Bin {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            "The file manager has your libraries, and any program can open and save documents there, until you sign out or quit.",
                        );
                        if ui.button("Take them out").clicked() {
                            did.push(Did::ShutOutside);
                        }
                    });
                }
            });
            if at == Where::Bin {
                ui.weak("What was deleted stays here for 30 days.");
            } else if look.changes && !look.picks {
                ui.weak("Files dropped onto the window are added here.");
            }
        }
    }
}

impl Look {
    /// Ask for a file for `put`, the way this device gives them.
    fn file(&self, put: Put) -> Did {
        match self.from {
            FilesFrom::Phone => Did::Pick(put, false),
            FilesFrom::Chooser => Did::Choose(put),
            FilesFrom::Path => path_form(put),
        }
    }
}

/// The form for a typed path.
fn path_form(put: Put) -> Did {
    match put {
        Put::Version { entry, .. } => Did::Form(Form::NewVersion(String::new()), Some(entry)),
        _ => Did::Form(Form::AddFile(String::new()), None),
    }
}

/// A file typed as a path, or Cancel.
fn put_at(answer: bool, put: Put, path: &str) -> Did {
    if !answer {
        return Did::Form(Form::None, None);
    }
    attach_path(path).map_or_else(Did::Wrong, |path| Did::Put(put, path))
}

/// A field with its button and Cancel: true for the button or Enter, false for Cancel.
fn field_ui(ui: &mut Ui, (label, action): (&str, &str), text: &mut String, busy: bool, focus_to: &mut Option<Focus>) -> Option<bool> {
    let mut answer = None;
    part(ui, ("library-field", label), |ui| {
        ui.horizontal_wrapped(|ui| {
            let label = ui.label(label);
            let width = ui.available_width().clamp(80.0, 320.0);
            let field = ui.add(crate::one_line(text).char_limit(MAX_NAME * 4).desired_width(width)).labelled_by(label.id);
            focus_if(focus_to, Focus::Field, &field);
            let enter = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
            let ready = !busy && !text.trim().is_empty();
            if ui.add_enabled(ready, Button::new(action)).clicked() || (enter && ready) {
                answer = Some(true);
            } else if enter {
                field.request_focus();
            }
            if ui.button("Cancel").clicked() {
                answer = Some(false);
            }
        });
    });
    answer
}

fn entries_ui(ui: &mut Ui, pane: &mut LibraryPane, look: &Look, did: &mut Vec<Did>) {
    let Some(page) = pane.page.take() else { return };
    for (index, entry) in page.entries.iter().enumerate() {
        part(ui, ("library-entry", &entry.entry.to_string()), |ui| {
            let first = matches!(pane.focus_to, Some(Focus::First) if index == 0) || pane.focus_to == Some(Focus::Older(index));
            let words = |ui: &mut Ui| words_ui(ui, entry, look.clock);
            if look.stacked {
                words(ui);
                ui.horizontal_wrapped(|ui| buttons_ui(ui, pane, entry, look, first, did));
            } else {
                ui.horizontal(|ui| {
                    buttons_ui(ui, pane, entry, look, first, did);
                    ui.vertical(words);
                });
            }
            if pane.open == Some(entry.entry) && entry.deleted.is_none() {
                ui.indent("options", |ui| options_ui(ui, pane, entry, look, did));
            }
        });
        ui.add_space(6.0);
    }
    if page.more {
        let button = ui.add_enabled(pane.asked_more.is_none(), Button::new("Show more"));
        if button.gained_focus() {
            button.scroll_to_me(None);
        }
        if button.clicked() {
            did.push(Did::More(button.has_focus()));
        }
    }
    pane.page = Some(page);
}

fn words_ui(ui: &mut Ui, entry: &Entry, clock: Option<Clock>) {
    let name =
        entry.document.map_or_else(|| format!("{} (folder)", entry.name), |document| format!("{} ({})", entry.name, short_size(document.size)));
    let about = match (&entry.deleted, entry.document) {
        (Some((at_ms, by)), _) => format!("Deleted by {by}, {}", shown_time(clock, *at_ms)),
        (None, Some(document)) => format!("Version {}, {}, {}", document.version, entry.by, shown_time(clock, entry.at_ms)),
        (None, None) => format!("{}, {}", entry.by, shown_time(clock, entry.at_ms)),
    };
    ui.add(egui::Label::new(name).wrap());
    ui.add(egui::Label::new(RichText::new(about).weak()).wrap());
}

/// The buttons every entry has. The first one opens a folder, saves a document, or restores what was deleted.
fn buttons_ui(ui: &mut Ui, pane: &mut LibraryPane, entry: &Entry, look: &Look, first: bool, did: &mut Vec<Did>) {
    let name = &entry.name;
    let named = |ui: &mut Ui, enabled: bool, says: &str, named: String| {
        let button = ui.add_enabled(enabled, Button::new(says));
        button.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, &named));
        if button.gained_focus() {
            button.scroll_to_me(None);
        }
        button
    };
    let main = match (&entry.deleted, entry.document) {
        (Some(_), _) if !look.changes => return,
        (Some(_), _) => (named(ui, !pane.changing, "Restore", format!("Restore {name}")), Did::Change(Change::Restore { entry: entry.entry })),
        (None, None) => (named(ui, true, "Open", format!("Open {name}")), Did::Go(Where::Folder(entry.entry))),
        (None, Some(document)) => {
            let save = Did::Save { file: document.file, size: document.size, name: name.clone() };
            (named(ui, true, "Save", format!("Save {name}")), save)
        }
    };
    if first {
        main.0.request_focus();
        pane.focus_to = None;
    }
    if main.0.clicked() {
        did.push(main.1);
    }
    // A reader has nothing to do with a folder but open it.
    if entry.deleted.is_some() || (entry.document.is_none() && !look.changes) {
        focus_if(&mut pane.focus_to, Focus::Entry(entry.entry), &main.0);
        return;
    }
    let open = pane.open == Some(entry.entry);
    let options = ui.add(Button::selectable(open, "Options"));
    options.widget_info(|| WidgetInfo::selected(Role::Button, true, open, format!("Options for {name}")));
    focus_if(&mut pane.focus_to, Focus::Entry(entry.entry), &options);
    if options.gained_focus() {
        options.scroll_to_me(None);
    }
    if options.clicked() {
        did.push(Did::Open((!open).then_some(entry.entry)));
    }
}

/// What can be done with the entry whose options are shown, or the form for it.
fn options_ui(ui: &mut Ui, pane: &mut LibraryPane, entry: &Entry, look: &Look, did: &mut Vec<Did>) {
    if matches!(pane.form, Form::Links(_)) {
        return links::links_ui(ui, pane, entry.entry, look, did);
    }
    let (number, busy) = (entry.entry, pane.changing);
    match (&mut pane.form, entry.document) {
        (Form::Rename(name), _) => {
            if let Some(answer) = field_ui(ui, ("New name", "Rename"), name, busy, &mut pane.focus_to) {
                did.push(if answer {
                    Did::Change(Change::Rename { entry: number, name: name.trim().to_owned() })
                } else {
                    Did::Form(Form::None, None)
                });
            }
        }
        (Form::NewVersion(path), Some(document)) => {
            if let Some(answer) = field_ui(ui, ("Path of the new version", "Add"), path, false, &mut pane.focus_to) {
                did.push(put_at(answer, Put::Version { entry: number, seen: document.version }, path));
            }
        }
        (Form::Delete, document) => {
            let what = if document.is_some() { "with all its versions" } else { "with everything in it" };
            ui.label(format!("Delete {} {what}, for everyone here? It can be restored for 30 days.", entry.name));
            ui.horizontal_wrapped(|ui| {
                let keep = ui.button("Keep it");
                focus_if(&mut pane.focus_to, Focus::Safe, &keep);
                if keep.clicked() {
                    did.push(Did::Form(Form::None, None));
                }
                if ui.add_enabled(!busy, Button::new("Delete it")).clicked() {
                    did.push(Did::Change(Change::Delete { entry: number }));
                }
            });
        }
        (Form::Versions(versions), Some(document)) => {
            let hide = ui.button("Hide versions");
            focus_if(&mut pane.focus_to, Focus::Safe, &hide);
            if hide.clicked() {
                did.push(Did::Form(Form::None, None));
            }
            match versions {
                None => live_label(ui, "crewcraft-library-versions", RichText::new("Reading them...")),
                Some(Err(why)) => live_label(ui, "crewcraft-library-versions", RichText::new(why.as_str())),
                Some(Ok(versions)) => {
                    let count = if versions.len() == 1 { "1 version.".to_owned() } else { format!("{} versions, the newest first.", versions.len()) };
                    live_label(ui, "crewcraft-library-versions", RichText::new(count));
                    for version in versions.iter() {
                        let seen = (look.changes && !busy && version.number != document.version).then_some(document.version);
                        version_ui(ui, entry, version, seen, look.clock, did);
                    }
                }
            }
        }
        _ => {
            ui.horizontal_wrapped(|ui| {
                if let Some(document) = entry.document {
                    if ui.button("Versions").clicked() {
                        did.push(Did::Form(Form::Versions(None), Some(number)));
                    }
                    if ui.button("Links").clicked() {
                        did.push(Did::Form(Form::Links(links::LinksForm::default()), Some(number)));
                    }
                    let file = FileChip { file: document.file, name: entry.name.clone(), size: document.size };
                    if ui.button("Send in a message").clicked() {
                        did.push(Did::Elsewhere(What::Send(file.clone())));
                    }
                    if ui.button("Copy to another library").clicked() {
                        did.push(Did::Elsewhere(What::Keep(file.clone(), None)));
                    }
                    if !look.changes {
                        return;
                    }
                    if look.tabs && ui.button("Make a tab").clicked() {
                        did.push(Did::Tab(number, entry.name.clone()));
                    }
                    if look.sends && ui.button("New version").clicked() {
                        let put = Put::Version { entry: number, seen: document.version };
                        did.push(look.file(put));
                    }
                    if ui.button("Copy").clicked() {
                        did.push(Did::TakeUp(Carried::Copy(file, Some(number))));
                    }
                }
                if ui.button("Move").clicked() {
                    did.push(Did::TakeUp(Carried::Move(entry.clone())));
                }
                if ui.button("Rename").clicked() {
                    did.push(Did::Form(Form::Rename(entry.name.clone()), Some(number)));
                }
                if ui.button("Delete").clicked() {
                    did.push(Did::Form(Form::Delete, Some(number)));
                }
            });
        }
    }
}

/// One version; `seen` is the newest one when this can be made it.
fn version_ui(ui: &mut Ui, entry: &Entry, version: &Version, seen: Option<u16>, clock: Option<Clock>, did: &mut Vec<Did>) {
    let number = version.number;
    part(ui, ("library-version", &number.to_string()), |ui| {
        ui.add(
            egui::Label::new(format!("Version {number} ({}), {}, {}", short_size(version.size), version.by, shown_time(clock, version.at_ms))).wrap(),
        );
        ui.horizontal_wrapped(|ui| {
            let save = ui.button("Save");
            save.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("Save version {number}")));
            if save.clicked() {
                did.push(Did::Save { file: version.file, size: version.size, name: entry.name.clone() });
            }
            if let Some(seen) = seen {
                let again = ui.button("Use again");
                again.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("Use again, version {number}")));
                if again.clicked() {
                    did.push(Did::Change(Change::NewVersion { entry: entry.entry, seen, file: version.file }));
                }
            }
        });
    });
}
