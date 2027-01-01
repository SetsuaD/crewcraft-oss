//! The tabs of a room in the window (task T645): a web page, a document of the room's library, or notes that it writes together.
//!
//! Owns: the row of tabs under the room's name, which on a phone is among its options; the dialog that adds, renames, moves and
//! removes them; and the page with the notes of one, in the conversation's place. Called by `lib.rs`, by `library_page`, whose
//! documents can become a tab, and by `go_to`. Calls: `viewer` for a picture, the library for any other document, `place_link`
//! for an address, and `shared_notes` for the words of notes.
//!
//! A change is shown once the worker's list has it. Leaving notes saves them, and notes that could not be saved stay.

use crewcraft_client_core::tabs::{Document, MAX_ADDRESS, MAX_TAB_NAME, MAX_TABS, Shows, Tab, TabAsk, Tabs, Target, address_of, name_of};
use crewcraft_ui_model::Command;
use crewcraft_ui_model::tabs::{Ask, News};
use egui::{Align2, Button, Id, Key, Label, RichText, Role, ScrollArea, Ui, WidgetInfo, vec2};

use crate::new_room::part;
use crate::shared_notes::{Look, Sheet, Wants};
use crate::{Action, FileChip, Return, Window, entered, focus_if, form_field, list_height, live_label, one_line, scrolled, touch_sized, viewer};

/// A control of the dialog the keyboard moves to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Focus {
    Name,
    Address,
    NewName,
    Close,
    /// The answer that keeps the tab.
    Keep,
    /// A button of this tab: the one that renames, or removes it, or moves it up or down.
    Rename(u32),
    Remove(u32),
    Up(u32),
    Down(u32),
}

/// What a new tab is for, as chosen so far.
#[derive(Clone, PartialEq, Eq)]
enum Kind {
    Page,
    Notes,
    /// The document with this number and name, chosen in the library.
    Document(u32, String),
}

enum Form {
    New,
    Rename(u32, String),
    Remove(Tab),
}

struct Dialog {
    room: String,
    kind: Kind,
    name: String,
    address: String,
    form: Form,
    /// A change was sent and is not answered.
    sent: bool,
    says: String,
    focus: Option<Focus>,
}

/// The notes of a tab on the screen.
struct Page {
    room: String,
    tab: u32,
    name: String,
    sheet: Sheet,
}

#[derive(Default)]
pub(crate) struct RoomTabs {
    pub(crate) offered: bool,
    /// Those of the room that was opened last.
    of: Option<(String, Tabs)>,
    page: Option<Page>,
    dialog: Option<Dialog>,
}

impl RoomTabs {
    pub(crate) fn dialog_open(&self) -> bool {
        self.dialog.is_some()
    }

    fn of(&self, room: &str) -> Option<&Tabs> {
        self.of.as_ref().filter(|(of, _)| of == room).map(|(_, tabs)| tabs)
    }

    fn has_some(&self, room: &str) -> bool {
        self.of(room).is_some_and(|tabs| !tabs.tabs.is_empty())
    }

    /// Whether the person may change the tabs of `room`.
    pub(crate) fn may_change(&self, room: &str) -> bool {
        self.of(room).is_some_and(|tabs| tabs.may_change)
    }

    pub(crate) fn room_gone(&mut self, room: &str) {
        self.of.take_if(|(of, _)| of == room);
        self.page.take_if(|page| page.room == room);
        self.dialog.take_if(|dialog| dialog.room == room);
    }
}

/// What a tab is, after its name.
fn kind_of(tab: &Tab) -> String {
    match &tab.shows {
        Shows::Page(_) => "web page".to_owned(),
        Shows::Document { document: Some(document), .. } if document.name != tab.name => format!("document {}", document.name),
        Shows::Document { document: Some(_), .. } => "document".to_owned(),
        Shows::Document { document: None, .. } => "document that is gone".to_owned(),
        Shows::Notes => "notes".to_owned(),
    }
}

fn spoken(ui: &Ui, button: &egui::Response, name: String) {
    ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(name));
}

impl Window {
    fn ask_tabs(&mut self, ask: Ask) {
        self.actions.push(Action::Room(Command::Tabs(ask)));
    }

    pub(crate) fn tabs_told(&mut self, news: News) {
        match news {
            News::Offered(offered) => self.tabs.offered = offered,
            News::All { room, tabs } => {
                if let Some(page) = self.tabs.page.as_mut().filter(|page| page.room == room)
                    && let Some(tab) = tabs.tabs.iter().find(|tab| tab.id == page.tab)
                {
                    page.name.clone_from(&tab.name);
                }
                self.tabs.of = Some((room, tabs));
            }
            News::Changed { room, change, answer } => self.tab_changed(&room, &change, answer),
            News::Notes { room, tab, answer } => {
                let Some(page) = self.tabs.page.as_mut().filter(|page| page.room == room && page.tab == tab) else { return };
                let wants = page.sheet.told(answer);
                self.tab_notes_want(wants);
            }
            News::NotesSaved { room, tab, answer } => {
                let Some(page) = self.tabs.page.as_mut().filter(|page| page.room == room && page.tab == tab) else { return };
                if let Err(Some(why)) = &answer {
                    self.notice = Some(format!("The notes {} are not saved. {why}", page.name));
                }
                let wants = page.sheet.saved(answer);
                self.tab_notes_want(wants);
            }
        }
    }

    fn tab_changed(&mut self, room: &str, change: &TabAsk, answer: Result<(), String>) {
        let Some(dialog) = self.tabs.dialog.as_mut().filter(|dialog| dialog.room == room && dialog.sent) else { return };
        dialog.sent = false;
        if let Err(why) = answer {
            dialog.says = why;
            dialog.focus = Some(match (&dialog.form, change) {
                (Form::Rename(..), _) => Focus::NewName,
                (_, TabAsk::Move { .. }) => Focus::Close,
                _ => Focus::Name,
            });
            return;
        }
        dialog.form = Form::New;
        match change {
            TabAsk::Add { name, .. } => {
                let from_library = matches!(dialog.kind, Kind::Document(..));
                let said = format!("{name} is a tab now.");
                if from_library {
                    self.tabs.dialog = None;
                    self.library.focus_options();
                    return self.announce(said);
                }
                (dialog.says, dialog.focus) = (said, Some(Focus::Name));
                dialog.name.clear();
                dialog.address.clear();
            }
            TabAsk::Rename { tab, .. } => (dialog.says, dialog.focus) = ("Renamed.".to_owned(), Some(Focus::Rename(*tab))),
            TabAsk::Remove { .. } => (dialog.says, dialog.focus) = ("Removed.".to_owned(), Some(Focus::Close)),
            TabAsk::Move { .. } => dialog.says = "Moved.".to_owned(),
            TabAsk::List | TabAsk::Read { .. } | TabAsk::Save { .. } => {}
        }
    }

    /// Before the header of `room` is drawn: when the control of a tab that gets the keyboard is not in it, the button that shows
    /// the options does. `wide`: the row is in the header itself.
    pub(crate) fn tabs_focus(&mut self, room: &str, wide: bool) {
        let drawn = self.room_options || (wide && self.tabs.has_some(room));
        if !drawn && matches!(self.focus_to, Some(Return::Tab(_) | Return::EditTabs)) {
            self.focus_to = Some(Return::Options);
        }
    }

    /// The row in the header of a wide window, once the room has a tab.
    pub(crate) fn tabs_in_header(&mut self, ui: &mut Ui, room: &str) {
        if self.tabs.has_some(room) {
            self.tabs_row(ui, room);
        }
    }

    /// Among the options of `room`: the row when the header does not have it, and the button that adds the first tab.
    pub(crate) fn tabs_in_options(&mut self, ui: &mut Ui, room: &str, phone: bool) {
        if phone || !self.tabs.has_some(room) {
            self.tabs_row(ui, room);
        }
    }

    fn tabs_row(&mut self, ui: &mut Ui, room: &str) {
        let Some(tabs) = self.tabs.of(room).cloned().filter(|tabs| tabs.may_change || !tabs.tabs.is_empty()) else { return };
        let (mut open, mut edit) = (None, false);
        ui.horizontal_wrapped(|ui| {
            if !tabs.tabs.is_empty() {
                ui.label("Tabs:");
            }
            for tab in &tabs.tabs {
                // A name that no longer fits beside the others goes to the next line, and is cut only there.
                let text = egui::WidgetText::from(tab.name.as_str()).into_galley(
                    ui,
                    Some(egui::TextWrapMode::Extend),
                    f32::INFINITY,
                    egui::TextStyle::Button,
                );
                if text.size().x + 2.0 * ui.spacing().button_padding.x > ui.available_size_before_wrap().x {
                    ui.end_row();
                }
                // It stays the same button when others come or go.
                let made = ui.scope_builder(egui::UiBuilder::new().scope_id(Id::unique(("crewcraft-tab", tab.id))), |ui| {
                    ui.add(Button::new(&tab.name).truncate())
                });
                let button = made.inner;
                spoken(ui, &button, format!("{}, {}", tab.name, kind_of(tab)));
                focus_if(&mut self.focus_to, Return::Tab(tab.id), &button);
                if button.on_hover_text(format!("{}, {}, added by {}", tab.name, kind_of(tab), tab.by)).clicked() {
                    open = Some(tab.clone());
                }
            }
            if tabs.may_change {
                let button = ui.button(if tabs.tabs.is_empty() { "Add a tab" } else { "Edit tabs" });
                if matches!(self.focus_to, Some(Return::EditTabs | Return::Tab(_))) {
                    self.focus_to = None;
                    button.request_focus();
                }
                edit = button.clicked();
            }
        });
        if let Some(tab) = open {
            self.open_tab(room, tab);
        }
        if edit {
            self.edit_tabs(room);
        }
    }

    fn open_tab(&mut self, room: &str, tab: Tab) {
        match tab.shows {
            Shows::Page(address) => self.follow_link(address),
            Shows::Document { document: None, .. } => {
                self.notice = Some(format!("The document of {} is in the library no longer.", tab.name));
            }
            Shows::Document { entry, document: Some(Document { folder, file, size, name }) } => {
                let chip = FileChip { file, size, name };
                if viewer::viewable(&chip) {
                    self.look_at_from(std::iter::once(chip), file, Return::Tab(tab.id));
                } else {
                    self.show_in_library(room, folder, entry);
                }
            }
            Shows::Notes => self.open_tab_notes(room, tab.id, tab.name),
        }
    }

    fn open_tab_notes(&mut self, room: &str, tab: u32, name: String) {
        if let Some(page) = self.tabs.page.as_ref().filter(|page| !page.sheet.is_saved()) {
            // Words that are not saved yet are never dropped for others.
            self.notice = Some(format!("The notes {} are not saved yet.", page.name));
            let room = page.room.clone();
            return self.open_room(&room, true);
        }
        self.tabs.page = Some(Page { room: room.to_owned(), tab, name, sheet: Sheet::new() });
        self.ask_tabs(Ask::Notes { room: room.to_owned(), tab });
    }

    fn tab_notes_want(&mut self, wants: Option<Wants>) {
        let (Some(wants), Some(page)) = (wants, &self.tabs.page) else { return };
        let (room, tab) = (page.room.clone(), page.tab);
        let ask = match wants {
            Wants::Save { version, text } => Ask::SaveNotes { room, tab, version, text },
            Wants::Read => Ask::Notes { room, tab },
            Wants::Close => {
                self.tabs.page = None;
                Ask::CloseNotes
            }
        };
        self.ask_tabs(ask);
    }

    /// Whether the notes of a tab are in the place of the conversation of `room`.
    pub(crate) fn tab_notes_show(&self, room: &str) -> bool {
        self.tabs.page.as_ref().is_some_and(|page| page.room == room)
    }

    /// Leave the notes, saving them first when there is something to save.
    pub(crate) fn leave_tab_notes(&mut self) {
        let Some(page) = self.tabs.page.as_mut() else { return };
        let wants = page.sheet.leave();
        self.tab_notes_want(wants);
    }

    /// Esc, or a phone's Back, in the notes: leave them, and go back to the tab.
    pub(crate) fn tab_notes_escape(&mut self) {
        self.focus_to = self.tabs.page.as_ref().map(|page| Return::Tab(page.tab));
        self.leave_tab_notes();
    }

    /// The notes of a tab, in the conversation's place.
    pub(crate) fn tab_notes_ui(&mut self, ui: &mut Ui, room: &str) {
        let read_only = self.archived.contains(room) || self.tabs.of(room).is_some_and(|tabs| !tabs.may_change);
        let look = Look { clock: self.clock, read_only, back: "Back to the messages" };
        let Some(page) = self.tabs.page.as_mut() else { return };
        let shown = egui::CentralPanel::default_margins().show(ui, |ui| {
            let list = ScrollArea::vertical().id_salt(("crewcraft-tab-notes", page.tab)).auto_shrink(false);
            list.show(ui, |ui| {
                ui.add(Label::new(RichText::new(&page.name).heading()).wrap());
                let head = page.sheet.head_ui(ui, &look);
                page.sheet.words_ui(ui, &look, "You can read these notes, not change them.");
                head
            })
        });
        let (wants, left) = shown.inner.inner;
        if left {
            self.focus_to = Some(Return::Tab(page.tab));
        }
        self.tab_notes_want(wants);
    }

    /// Show the tabs of the open room, to change them.
    pub(crate) fn edit_tabs(&mut self, room: &str) {
        let (name, address) = (String::new(), String::new());
        let (kind, form, says) = (Kind::Page, Form::New, String::new());
        self.tabs.dialog = Some(Dialog { room: room.to_owned(), kind, name, address, form, sent: false, says, focus: Some(Focus::Name) });
    }

    /// Ask what the tab for a document in the library of `room` is to be called.
    pub(crate) fn tab_for_document(&mut self, room: &str, entry: u32, name: &str) {
        self.edit_tabs(room);
        if let Some(dialog) = &mut self.tabs.dialog {
            dialog.kind = Kind::Document(entry, name.to_owned());
            dialog.name = name.to_owned();
            while dialog.name.len() > MAX_TAB_NAME {
                dialog.name.pop();
            }
        }
    }

    /// The dialog, over whatever the window shows. Esc closes it.
    pub(crate) fn tabs_ui(&mut self, ui: &mut Ui) {
        let Some(mut dialog) = self.tabs.dialog.take() else { return };
        let tabs = self.tabs.of(&dialog.room).cloned().unwrap_or_default();
        let (mut close, mut change) = (false, None);
        let screen = ui.ctx().content_rect().size();
        let id = Id::unique("crewcraft-tabs");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let shown = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(560.0));
            touch_sized(ui);
            scrolled(ui, |ui| {
                let of_document = matches!(dialog.kind, Kind::Document(..));
                ui.heading(if of_document { "Make a tab" } else { "Tabs" });
                if !of_document && !tabs.tabs.is_empty() {
                    // The form for a new one is not there while a question about one is.
                    let height = list_height(ui, if matches!(dialog.form, Form::New) { 360.0 } else { 150.0 });
                    let list = ScrollArea::vertical().id_salt("tabs").max_height(height).auto_shrink([false, true]);
                    list.show(ui, |ui| change = rows_ui(ui, &tabs.tabs, &mut dialog));
                    ui.separator();
                }
                if matches!(dialog.form, Form::New) {
                    change = new_ui(ui, &mut dialog, tabs.tabs.len() >= MAX_TABS).or(change.take());
                }
                live_label(ui, "crewcraft-tabs-say", RichText::new(&dialog.says));
                let button = ui.button(if of_document { "Cancel" } else { "Close" });
                focus_if(&mut dialog.focus, Focus::Close, &button);
                close = button.clicked();
            });
        });
        let escaped = ui.input(|input| input.key_pressed(Key::Escape));
        if escaped && !matches!(dialog.form, Form::New) {
            dialog.leave_form();
        } else if close || escaped || shown.should_close() {
            if matches!(dialog.kind, Kind::Document(..)) {
                self.library.focus_options();
            } else {
                self.focus_to = Some(Return::EditTabs);
            }
            return;
        }
        if let Some(change) = change.filter(|_| !dialog.sent) {
            (dialog.sent, dialog.says) = (true, String::new());
            self.ask_tabs(Ask::Change { room: dialog.room.clone(), change });
        }
        self.tabs.dialog = Some(dialog);
    }
}

impl Dialog {
    /// Keep the tab as it is: the keyboard goes back to the button that asked.
    fn leave_form(&mut self) {
        self.focus = match &self.form {
            Form::New => None,
            Form::Rename(tab, _) => Some(Focus::Rename(*tab)),
            Form::Remove(tab) => Some(Focus::Remove(tab.id)),
        };
        self.form = Form::New;
        self.says.clear();
    }
}

/// The tabs there are, with what can be done with each.
fn rows_ui(ui: &mut Ui, tabs: &[Tab], dialog: &mut Dialog) -> Option<TabAsk> {
    let mut change = None;
    for (place, tab) in tabs.iter().enumerate() {
        part(ui, ("tab", &tab.id.to_string()), |ui| {
            ui.add(Label::new(format!("{}, {}", tab.name, kind_of(tab))).wrap());
            match &mut dialog.form {
                Form::Rename(id, name) if *id == tab.id => {
                    let (mut done, mut keep) = (false, false);
                    let label = ui.label("New name");
                    let field = form_field(ui, one_line(name).char_limit(MAX_TAB_NAME)).labelled_by(label.id);
                    focus_if(&mut dialog.focus, Focus::NewName, &field);
                    if field.gained_focus() {
                        field.scroll_to_me(None);
                    }
                    done |= entered(ui, &[field], !dialog.sent);
                    ui.horizontal_wrapped(|ui| {
                        done |= ui.add_enabled(!dialog.sent, Button::new("Save the name")).clicked();
                        keep = ui.button("Cancel").clicked();
                    });
                    match name_of(name) {
                        Some(name) if done => change = Some(TabAsk::Rename { tab: tab.id, name: name.to_owned() }),
                        None if done => (dialog.says, dialog.focus) = ("Write a name, and not too long.".to_owned(), Some(Focus::NewName)),
                        _ => {}
                    }
                    if keep {
                        dialog.leave_form();
                    }
                }
                Form::Remove(asked) if asked.id == tab.id => {
                    let what = if tab.shows == Shows::Notes { "Its notes are deleted for everybody." } else { "What it shows stays." };
                    ui.add(Label::new(format!("Remove this tab? {what}")).wrap());
                    ui.horizontal_wrapped(|ui| {
                        let keep = ui.button("Keep it");
                        focus_if(&mut dialog.focus, Focus::Keep, &keep);
                        if keep.gained_focus() {
                            keep.scroll_to_me(None);
                        }
                        if ui.add_enabled(!dialog.sent, Button::new("Remove it")).clicked() {
                            change = Some(TabAsk::Remove { tab: tab.id });
                        }
                        if keep.clicked() {
                            dialog.leave_form();
                        }
                    });
                }
                _ => {
                    ui.horizontal_wrapped(|ui| {
                        let mut button = |ui: &mut Ui, says: &str, focus: Focus, can: bool| {
                            let button = ui.add_enabled(can, Button::new(says));
                            button.widget_info(|| WidgetInfo::labeled(Role::Button, can, format!("{says}, {}", tab.name)));
                            focus_if(&mut dialog.focus, focus, &button);
                            button.clicked()
                        };
                        if button(ui, "Up", Focus::Up(tab.id), place > 0) {
                            change = Some(TabAsk::Move { tab: tab.id, place: place as u8 - 1 });
                        }
                        if button(ui, "Down", Focus::Down(tab.id), place + 1 < tabs.len()) {
                            change = Some(TabAsk::Move { tab: tab.id, place: place as u8 + 1 });
                        }
                        let (rename, remove) = (button(ui, "Rename", Focus::Rename(tab.id), true), button(ui, "Remove", Focus::Remove(tab.id), true));
                        if rename {
                            (dialog.form, dialog.focus) = (Form::Rename(tab.id, tab.name.clone()), Some(Focus::NewName));
                        } else if remove {
                            (dialog.form, dialog.focus) = (Form::Remove(tab.clone()), Some(Focus::Keep));
                        }
                    });
                }
            }
        });
    }
    if let Some(TabAsk::Move { tab, place }) = change {
        // The button may have nothing left to do once the tab is first or last.
        let up = tabs
            .get(usize::from(place))
            .is_some_and(|other| tabs.iter().position(|one| one.id == tab) > tabs.iter().position(|one| one.id == other.id));
        let (first, last) = (place == 0, usize::from(place) + 1 == tabs.len());
        dialog.focus = Some(if (up && !first) || last { Focus::Up(tab) } else { Focus::Down(tab) });
    }
    change
}

/// The form for a new one.
fn new_ui(ui: &mut Ui, dialog: &mut Dialog, full: bool) -> Option<TabAsk> {
    if full {
        ui.label(format!("This room has {MAX_TABS} tabs, as many as it can."));
        return None;
    }
    match dialog.kind.clone() {
        Kind::Document(_, file) => {
            ui.add(Label::new(format!("{file} is at the top of the room then, for everybody in it.")).wrap());
        }
        kind => {
            ui.strong("Add a tab");
            ui.horizontal_wrapped(|ui| {
                for (one, says) in [(Kind::Page, "Web page"), (Kind::Notes, "Shared notes")] {
                    if ui.radio(kind == one, says).clicked() {
                        dialog.kind = one;
                    }
                }
            });
            ui.add(Label::new("For a document, open the library and choose Make a tab in its options.").wrap());
        }
    }
    let label = ui.label("Name");
    let field = form_field(ui, one_line(&mut dialog.name).char_limit(MAX_TAB_NAME)).labelled_by(label.id);
    focus_if(&mut dialog.focus, Focus::Name, &field);
    let mut fields = vec![field];
    if dialog.kind == Kind::Page {
        let label = ui.label("Address");
        let field = form_field(ui, one_line(&mut dialog.address).char_limit(MAX_ADDRESS)).labelled_by(label.id);
        focus_if(&mut dialog.focus, Focus::Address, &field);
        fields.push(field);
    }
    let add = entered(ui, &fields, !dialog.sent) | ui.add_enabled(!dialog.sent, Button::new("Add")).clicked();
    if !add {
        return None;
    }
    let Some(name) = name_of(&dialog.name) else {
        (dialog.says, dialog.focus) = ("Write a name, and not too long.".to_owned(), Some(Focus::Name));
        return None;
    };
    let target = match &dialog.kind {
        Kind::Notes => Target::Notes,
        Kind::Document(entry, _) => Target::Document(*entry),
        Kind::Page => match address_of(&dialog.address) {
            Some(address) => Target::Page(address),
            None => {
                let says = "Write the address of a web page, such as https://example.org.".to_owned();
                (dialog.says, dialog.focus) = (says, Some(Focus::Address));
                return None;
            }
        },
    };
    Some(TabAsk::Add { name: name.to_owned(), target })
}
