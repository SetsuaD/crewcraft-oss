//! Links to a document, in the window (task T547): the ones a document of the library has, with the form for another; and
//! the dialog such a link opens, for somebody who need not be in the room.
//!
//! Owns: `LinksForm`, which stands under a document's options, and `OpenedLink`, the dialog. The page the form stands on is
//! `library_page`; what a link is, `crewcraft_enroll::share_link`; `place_link` says when one was pressed.
//!
//! Keyboard focus: the dialog has it on Close until the document is there, then on Save a copy. What the dialog says is in a
//! live region. Closing it gives the focus back to what had it.

use std::path::PathBuf;

use crewcraft_client_core::library_shares::{Ask, Link, MAX_DAYS, ShareId, Shared};
use crewcraft_enroll::share_link::ShareLink;
use crewcraft_ui_model::library::{Ask as LibraryAsk, LinkAnswer, Put};
use egui::{Align2, Button, Id, Key, Modifiers, RichText, Role, TextEdit, Ui, WidgetInfo, vec2};

use super::{Did, Focus, Form, LibraryPane, Look, field_ui};
use crate::attach::{FilesFor, FilesFrom};
use crate::new_room::part;
use crate::{Action, Clock, Command, PHONE_MAX_WIDTH, TOUCH_TARGET, Window, attach_path, focus_if, live_label, short_size, shown_time};

/// How long a link works when the person says nothing else.
const DAYS: &str = "7";
/// So many of the people who opened a link are named.
const NAMED: usize = 20;

/// The links to a document.
pub(super) struct LinksForm {
    /// Once they are here, or why they are not.
    links: Option<Result<Vec<Link>, String>>,
    may_save: bool,
    days: String,
    /// The one that was made here just now.
    made: Option<ShareId>,
}

impl Default for LinksForm {
    fn default() -> Self {
        Self { links: None, may_save: false, days: DAYS.to_owned(), made: None }
    }
}

impl LibraryPane {
    /// What came of an ask about the links of a document here.
    pub(super) fn links_told(&mut self, ask: &Ask, answer: Result<LinkAnswer, String>) {
        let Form::Links(form) = &mut self.form else {
            self.changing = false;
            return;
        };
        match (ask, answer) {
            (Ask::List { entry, .. }, answer) if self.open == Some(*entry) => {
                let links = answer.map(|answer| if let LinkAnswer::Links(links) = answer { links } else { Vec::new() });
                let made = form.made.take().filter(|made| links.iter().flatten().any(|link| link.share == *made));
                self.focus_to = made.map(Focus::Link).or(self.focus_to);
                form.links = Some(links);
            }
            (Ask::Make { .. }, Ok(LinkAnswer::Made(share))) => {
                form.made = Some(share);
                (self.changing, self.said) = (false, Some(("The link is made. Copy it and send it to who should have it.".to_owned(), false)));
            }
            (Ask::End { .. }, Ok(_)) => {
                (self.changing, self.focus_to) = (false, Some(Focus::Safe));
                self.said = Some(("The link does not work any more.".to_owned(), false));
            }
            (Ask::Make { .. } | Ask::End { .. }, Err(why)) => {
                self.focus_to = Some(if matches!(ask, Ask::Make { .. }) { Focus::Field } else { Focus::Safe });
                (self.changing, self.said) = (false, Some((why, true)));
            }
            _ => {}
        }
    }
}

/// The links to the document `entry`, and the form for another one.
pub(super) fn links_ui(ui: &mut Ui, pane: &mut LibraryPane, entry: u32, look: &Look, did: &mut Vec<Did>) {
    let Form::Links(form) = &mut pane.form else { return };
    let hide = ui.button("Hide links");
    focus_if(&mut pane.focus_to, Focus::Safe, &hide);
    if hide.clicked() {
        did.push(Did::Form(Form::None, None));
    }
    ui.label("Somebody who is not in this room can open the document with a link, if they have an account here.");
    let links = match &form.links {
        None => return live_label(ui, "crewcraft-library-links", RichText::new("Reading them...")),
        Some(Err(why)) => return live_label(ui, "crewcraft-library-links", RichText::new(why.as_str())),
        Some(Ok(links)) => links,
    };
    let count = match links.len() {
        0 => "No links.".to_owned(),
        1 => "1 link.".to_owned(),
        count => format!("{count} links, the newest first."),
    };
    live_label(ui, "crewcraft-library-links", RichText::new(count));
    for (index, link) in links.iter().enumerate() {
        part(ui, ("library-link", &index.to_string()), |ui| {
            let (number, ends) = (index + 1, !pane.changing && (look.changes || link.by == look.email));
            link_ui(ui, link, number, look, (&mut pane.focus_to, ends), did);
        });
    }
    if !look.changes {
        return;
    }
    part(ui, ("library-new-link", ""), |ui| {
        ui.checkbox(&mut form.may_save, "Who opens it can save new versions");
        ui.horizontal_wrapped(|ui| {
            let label = ui.label(format!("Days it works, 1 to {MAX_DAYS}"));
            let field = ui.add(TextEdit::singleline(&mut form.days).char_limit(3).desired_width(48.0)).labelled_by(label.id);
            focus_if(&mut pane.focus_to, Focus::Field, &field);
            let enter = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
            if ui.add_enabled(!pane.changing, Button::new("Make link")).clicked() || (enter && !pane.changing) {
                did.push(match form.days.trim().parse() {
                    Ok(days) if (1..=MAX_DAYS).contains(&days) => Did::Link(MakeOrEnd::Make { entry, may_save: form.may_save, days }),
                    _ => Did::Wrong("A link works for 1 to 90 days."),
                });
            }
        });
    });
}

/// What the form asks of the links to a document.
pub(super) enum MakeOrEnd {
    Make { entry: u32, may_save: bool, days: u8 },
    End(ShareId),
}

fn link_ui(ui: &mut Ui, link: &Link, number: usize, look: &Look, (focus_to, ends): (&mut Option<Focus>, bool), did: &mut Vec<Did>) {
    let what = if link.may_save { "Opens the document and saves new versions" } else { "Opens the document" };
    let until = shown_time(look.clock, link.until_ms);
    ui.add(egui::Label::new(format!("Link {number}. {what}, until {until}. Made by {}.", link.by)).wrap());
    let named: Vec<String> = link.opened.iter().take(NAMED).map(|(person, at_ms)| format!("{person}, {}", shown_time(look.clock, *at_ms))).collect();
    let opened = match link.opened.len().saturating_sub(NAMED) {
        0 if named.is_empty() => "Nobody has opened it yet.".to_owned(),
        0 => format!("Opened by {}.", named.join("; ")),
        more => format!("Opened by {}; and {more} more.", named.join("; ")),
    };
    ui.add(egui::Label::new(RichText::new(opened).weak()).wrap());
    ui.horizontal_wrapped(|ui| {
        let copy = ui.button("Copy link");
        copy.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("Copy link {number}")));
        focus_if(focus_to, Focus::Link(link.share), &copy);
        if copy.clicked() {
            did.push(match ShareLink::new(&look.server, link.share) {
                Ok(address) => {
                    ui.ctx().copy_text(address.to_string());
                    Did::Say("The link is copied.")
                }
                Err(_) => Did::Say("There is no link to this server."),
            });
        }
        if look.changes || link.by == look.email {
            let end = ui.add_enabled(ends, Button::new("End link"));
            end.widget_info(|| WidgetInfo::labeled(Role::Button, ends, format!("End link {number}")));
            if end.clicked() {
                did.push(Did::Link(MakeOrEnd::End(link.share)));
            }
        }
    });
}

/// The dialog of the link that was opened.
#[derive(Default)]
pub(crate) struct OpenedLink {
    /// The link; `None` while the dialog is closed.
    share: Option<ShareId>,
    /// What it leads to, once that is here, or why it leads nowhere.
    shared: Option<Result<Shared, String>>,
    /// The path typed of a new version.
    path: Option<String>,
    /// A new version is on its way.
    sending: bool,
    /// What came of it, and whether that is a refusal.
    said: Option<(String, bool)>,
    focus_to: Option<Focus>,
    /// What had the focus before, once the dialog was drawn.
    opener: Option<Option<Id>>,
}

/// What a person did in the dialog.
enum Pressed {
    Close,
    Again,
    Copy,
    Version,
    Send(PathBuf),
    Wrong(&'static str),
    NoVersion,
}

impl OpenedLink {
    pub(crate) fn open(&self) -> bool {
        self.share.is_some()
    }

    fn describe(&self, clock: Option<Clock>) -> String {
        let shared = match &self.shared {
            None => return "Opening the link...".to_owned(),
            Some(Err(why)) => return why.clone(),
            Some(Ok(shared)) => shared,
        };
        let (at, until) = (shown_time(clock, shared.at_ms), shown_time(clock, shared.until_ms));
        let what = if shared.may_save { "You can open it and save new versions" } else { "You can open it" };
        let (version, size) = (shared.document.version, short_size(shared.document.size));
        format!("Version {version} ({size}), {}, {at}.\nShared by {}. {what} until {until}.", shared.by, shared.shared_by)
    }
}

impl Window {
    /// Open the document `link` leads to.
    pub(crate) fn open_share_link(&mut self, link: &ShareLink) {
        if !link.is_on(&self.server) {
            self.notice = Some(format!("This link leads to another server, {}.", link.server()));
            return;
        }
        // Another link takes the dialog of the one before, and what that gives the focus back to.
        let opener = self.opened_link.opener.take();
        self.opened_link = OpenedLink { share: Some(link.share()), focus_to: Some(Focus::Close), opener, ..OpenedLink::default() };
        self.ask_opened(link.share());
    }

    fn ask_opened(&mut self, share: ShareId) {
        self.actions.push(Action::Room(Command::Library(LibraryAsk::Share(Ask::Open { share }))));
    }

    /// What came of opening a link, or of saving a new version by one.
    pub(super) fn opened_link_told(&mut self, ask: &Ask, answer: Result<LinkAnswer, String>) {
        let dialog = &mut self.opened_link;
        match (ask, answer) {
            (Ask::Open { share }, answer) if dialog.share == Some(*share) => {
                let first = !matches!(dialog.shared, Some(Ok(_)));
                match answer {
                    Ok(LinkAnswer::Shared(shared)) => {
                        dialog.shared = Some(Ok(*shared));
                        dialog.focus_to = if first { Some(Focus::First) } else { dialog.focus_to };
                    }
                    Ok(_) => {}
                    Err(why) => (dialog.shared, dialog.path, dialog.focus_to) = (Some(Err(why)), None, Some(Focus::Close)),
                }
            }
            (Ask::Save { share, .. }, answer) if dialog.share == Some(*share) => {
                match answer {
                    Ok(LinkAnswer::Sending) => {
                        (dialog.sending, dialog.said) = (true, None);
                        return;
                    }
                    Ok(LinkAnswer::Saved(version)) => {
                        (dialog.path, dialog.said) = (None, Some((format!("Yours is version {version} now."), false)));
                        dialog.focus_to = Some(Focus::AddFile);
                    }
                    Ok(_) => {}
                    Err(why) => {
                        dialog.said = Some((format!("Yours is not saved. {why}"), true));
                        dialog.focus_to = Some(if dialog.path.is_some() { Focus::Field } else { Focus::AddFile });
                    }
                }
                dialog.sending = false;
                self.ask_opened(*share);
            }
            // The dialog was closed meanwhile.
            (Ask::Save { .. }, Ok(LinkAnswer::Saved(version))) => self.announce(format!("The linked document has your version {version}.")),
            (Ask::Save { .. }, Err(why)) => self.notice = Some(format!("Your version of the linked document is not saved. {why}")),
            _ => {}
        }
    }

    /// A room a file for a linked document is sent through; nobody sees it there.
    fn room_for_link(&self) -> Option<String> {
        let rooms = || self.rooms.rows().into_iter().chain(self.rooms.hidden_rows()).map(|row| row.name.clone());
        rooms().find(|room| self.is_notes(room)).or_else(|| rooms().find(|room| self.takes_posts(room)))
    }

    /// There is no chooser for the version of the shared document: its path is typed, if it is still open.
    pub(crate) fn type_shared_path(&mut self, share: ShareId) {
        let dialog = &mut self.opened_link;
        if dialog.share == Some(share) {
            (dialog.path, dialog.said, dialog.focus_to) = (Some(String::new()), None, Some(Focus::Field));
        }
    }

    /// The person's version of the shared document is on its way.
    pub(crate) fn sending_shared(&mut self, share: ShareId) {
        let dialog = &mut self.opened_link;
        if dialog.share == Some(share) {
            (dialog.sending, dialog.said) = (true, None);
        }
    }

    pub(crate) fn opened_link_ui(&mut self, ui: &mut Ui) {
        let Some(share) = self.opened_link.share else { return };
        // The dialog is the innermost thing open: what is behind it does not hear this key too.
        let escape = ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
        let (clock, from) = (self.clock, self.files_from());
        let sends = self.may(crewcraft_client_core::rules::Doing::SendFiles);
        let dialog = &mut self.opened_link;
        let opener = *dialog.opener.get_or_insert_with(|| ui.memory(|memory| memory.focused()));
        let mut pressed = None;
        let screen = ui.ctx().content_rect().size();
        let id = Id::unique("crewcraft-opened-link");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let shown = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(440.0));
            if screen.x < PHONE_MAX_WIDTH {
                ui.spacing_mut().interact_size.y = TOUCH_TARGET;
            }
            dialog_ui(ui, dialog, clock, (from == FilesFrom::Phone, sends), &mut pressed);
        });
        let Some(did) = pressed.or_else(|| (escape || shown.should_close()).then_some(Pressed::Close)) else { return };
        let there = dialog.shared.as_ref().and_then(|shared| shared.as_ref().ok()).map(|shared| (shared.document, shared.name.clone()));
        match (did, there) {
            (Pressed::Close, _) if escape && dialog.path.is_some() => (dialog.path, dialog.focus_to) = (None, Some(Focus::AddFile)),
            (Pressed::Close, _) => {
                self.opened_link = OpenedLink::default();
                self.give_focus_back(opener);
            }
            (Pressed::Again, _) => {
                (dialog.shared, dialog.focus_to) = (None, Some(Focus::Close));
                self.ask_opened(share);
            }
            (Pressed::NoVersion, _) => (dialog.path, dialog.focus_to) = (None, Some(Focus::AddFile)),
            (Pressed::Wrong(why), _) => (dialog.said, dialog.focus_to) = (Some((why.to_owned(), true)), Some(Focus::Field)),
            (Pressed::Copy, Some((document, name))) => {
                // How far it is, and the file, are shown behind the dialog.
                self.opened_link = OpenedLink::default();
                self.give_focus_back(opener);
                self.actions.push(Action::Room(Command::Save { file: document.file, size: document.size, name, to: None }));
            }
            (Pressed::Version, _) if from == FilesFrom::Path => {
                (dialog.path, dialog.said, dialog.focus_to) = (Some(String::new()), None, Some(Focus::Field));
            }
            (did @ (Pressed::Version | Pressed::Send(_)), Some((document, _))) => {
                let Some(room) = self.room_for_link() else {
                    self.opened_link.said = Some(("A file is sent through one of your rooms, and there is none you can write in.".to_owned(), true));
                    return;
                };
                let put = Put::Share { share, seen: document.version };
                self.actions.push(match did {
                    Pressed::Send(path) => {
                        (self.opened_link.sending, self.opened_link.said) = (true, None);
                        Action::Room(Command::Library(LibraryAsk::Put { room, put, path }))
                    }
                    _ if from == FilesFrom::Chooser => Action::ChooseFiles(FilesFor::Library { room, put }),
                    _ => Action::PickForLibrary { room, put, photos: false },
                });
            }
            (_, None) => {}
        }
    }
}

fn dialog_ui(ui: &mut Ui, dialog: &mut OpenedLink, clock: Option<Clock>, (picks, sends): (bool, bool), pressed: &mut Option<Pressed>) {
    let shared = dialog.shared.as_ref().and_then(|shared| shared.as_ref().ok());
    ui.heading(shared.map_or("Shared document", |shared| shared.name.as_str()));
    live_label(ui, "crewcraft-opened-link", RichText::new(dialog.describe(clock)));
    ui.add_space(8.0);
    match &dialog.said {
        _ if dialog.sending => live_label(ui, "crewcraft-opened-link-said", RichText::new("Sending your version...")),
        Some((said, true)) => live_label(ui, "crewcraft-opened-link-said", RichText::new(said).color(ui.visuals().warn_fg_color)),
        Some((said, false)) => live_label(ui, "crewcraft-opened-link-said", RichText::new(said)),
        None => {}
    }
    let (is_there, may_save) = (shared.is_some(), shared.is_some_and(|shared| shared.may_save));
    if let Some(path) = dialog.path.as_mut().filter(|_| may_save)
        && let Some(answer) = field_ui(ui, ("Path of the new version", "Send"), path, dialog.sending, &mut dialog.focus_to)
    {
        *pressed = Some(if answer { attach_path(path).map_or_else(Pressed::Wrong, Pressed::Send) } else { Pressed::NoVersion });
    }
    ui.horizontal_wrapped(|ui| {
        if is_there {
            let copy = ui.button("Save a copy");
            focus_if(&mut dialog.focus_to, Focus::First, &copy);
            if copy.clicked() {
                *pressed = Some(Pressed::Copy);
            }
        }
        if may_save && sends && (picks || dialog.path.is_none()) {
            let version = ui.add_enabled(!dialog.sending, Button::new("Save a new version"));
            focus_if(&mut dialog.focus_to, Focus::AddFile, &version);
            if version.clicked() {
                *pressed = Some(Pressed::Version);
            }
        }
        if matches!(dialog.shared, Some(Err(_))) && ui.button("Try again").clicked() {
            *pressed = Some(Pressed::Again);
        }
        let close = ui.button("Close");
        focus_if(&mut dialog.focus_to, Focus::Close, &close);
        if close.clicked() {
            *pressed = Some(Pressed::Close);
        }
    });
}
