//! The person's own sections of the room list (T447): the dialog that makes, names, orders and removes them, and puts a
//! room in one.
//!
//! Owns: the sections as the server last told them, which of them are folded in this window, and the dialog. `room_list.rs`
//! lists the rooms under them. A change is tried here first (`client_core::sections::edited`), to say at once why it cannot
//! be made; then the worker makes it, and the dialog shows it, and says it, when the server's answer is here.

use std::collections::BTreeSet;

use crewcraft_client_core::sections::{Edit, MAX_SECTION_NAME, Section, edited, section_of};
use crewcraft_ui_model::Command;
use egui::{Align2, Button, Id, Key, Label, RichText, ScrollArea, TextEdit, Ui, vec2};

use crate::new_room::part;
use crate::{Action, PHONE_MAX_WIDTH, TOUCH_TARGET, Window, focus_if, live_label};

/// A control of the dialog that keyboard focus moves to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Focus {
    /// Where the open room is, or else the box for a new name.
    First,
    New,
    /// The Rename button of the section with this name, or its box while it gets a new name.
    Rename(String),
}

#[derive(Default)]
pub(crate) struct Sections {
    pub(crate) offered: bool,
    pub(crate) list: Vec<Section>,
    /// The names of those whose rooms this window does not list.
    pub(crate) folded: BTreeSet<String>,
    pub(crate) open: bool,
    /// The control that opened the dialog.
    opener: Option<Id>,
    new: String,
    /// The section that gets another name, and what is written for it.
    renaming: Option<(String, String)>,
    /// The section with rooms that is to be removed, once the person says so again.
    removing: Option<String>,
    /// What the last change did or why it could not be made.
    says: String,
    /// What a change that was sent does, and where focus goes, once the server has it.
    sent: Option<(String, Option<Focus>)>,
    focus_to: Option<Focus>,
}

impl Sections {
    /// The server's sections now. Returns what to announce: a change that was made with the mouse (T515), without the
    /// dialog, which says its own.
    pub(crate) fn told(&mut self, offered: bool, list: Vec<Section>) -> Option<String> {
        self.offered = offered;
        self.folded.retain(|name| list.iter().any(|section| section.name == *name));
        if self.list == list {
            return None;
        }
        self.list = list;
        if let Some((says, focus)) = self.sent.take() {
            if !self.open {
                return Some(says);
            }
            self.says = says;
            self.focus_to = focus.or(self.focus_to.take());
        }
        None
    }

    /// Something went wrong. While a change is on its way it is that: the dialog says it too, as it covers the window.
    pub(crate) fn failed(&mut self, why: &str) {
        if self.sent.take().is_some() {
            self.says = why.to_owned();
        }
    }

    /// List the rooms of the section `room` is in.
    pub(crate) fn unfold(&mut self, room: &str) {
        if let Some(section) = section_of(&self.list, room) {
            self.folded.remove(&section.name);
        }
    }
}

impl Window {
    /// The button in the room's options that opens the dialog and says which section the room is in.
    pub(crate) fn section_button(&mut self, ui: &mut Ui, room: &str) {
        if !self.sections.offered {
            return;
        }
        let label = section_of(&self.sections.list, room).map_or("Put in a section".to_owned(), |section| format!("Section: {}", section.name));
        let button = ui.add(Button::new(label).truncate());
        if button.clicked() {
            self.open_sections(Some(button.id));
        }
    }

    pub(crate) fn open_sections(&mut self, opener: Option<Id>) {
        let Sections { offered, list, folded, .. } = std::mem::take(&mut self.sections);
        self.sections = Sections { offered, list, folded, open: true, opener, focus_to: Some(Focus::First), ..Sections::default() };
    }

    /// Ask for `edit`, which `done` says once it is made.
    fn edit_sections(&mut self, edit: Edit, done: String, focus: Option<Focus>) {
        let form = &mut self.sections;
        match edited(&form.list, &edit) {
            Err(refused) => form.says = refused.to_string(),
            Ok(after) if after == form.list => {
                form.says = "It is there already.".to_owned();
                (form.renaming, form.removing) = (None, None);
                form.focus_to = focus;
            }
            Ok(_) => {
                form.says.clear();
                (form.renaming, form.removing) = (None, None);
                if matches!(edit, Edit::Make { .. }) {
                    form.new.clear();
                }
                form.sent = Some((done, focus));
                self.actions.push(Action::Room(Command::EditSections { edit }));
            }
        }
    }

    /// What was dragged was let go where it makes this change (T515).
    pub(crate) fn drag_ends(&mut self, edit: Edit, done: String) {
        self.edit_sections(edit, done, None);
    }

    /// The dialog, over whatever the window shows. Esc closes it, or a question or name in it first.
    pub(crate) fn sections_ui(&mut self, ui: &mut Ui) {
        if !self.sections.open {
            return;
        }
        let room = self.room_shown().map(|room| (room.to_owned(), self.label(room).to_owned()));
        let mut wanted = None;
        let mut close = false;
        let screen = ui.ctx().content_rect().size();
        let touch = screen.x < PHONE_MAX_WIDTH;
        let id = Id::unique("crewcraft-sections");
        // Hung from the top, so that it stays in its place while what it lists changes.
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(420.0));
            if touch {
                ui.spacing_mut().interact_size.y = TOUCH_TARGET;
            }
            ui.heading("Sections of the room list");
            live_label(ui, "crewcraft-sections-says", RichText::new(&self.sections.says));
            ScrollArea::vertical().id_salt("sections").max_height(screen.y - 170.0).auto_shrink([false, true]).show(ui, |ui| {
                if let Some((room, label)) = &room {
                    wanted = self.room_section_ui(ui, room, label);
                }
                wanted = self.sections_list_ui(ui).or(wanted.take());
                wanted = self.new_section_ui(ui, room.as_ref()).or(wanted.take());
            });
            close = ui.button("Done").clicked();
        });
        if let Some((edit, done, focus)) = wanted {
            self.edit_sections(edit, done, focus);
        }
        let form = &mut self.sections;
        let escape = dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape));
        if escape && let Some(name) = form.renaming.take().map(|(name, _)| name).or(form.removing.take()) {
            form.focus_to = Some(Focus::Rename(name));
        } else if close || escape {
            form.open = false;
            let opener = form.opener.take();
            self.give_focus_back(opener);
        }
    }

    /// Which section the open room is in, and its place there.
    fn room_section_ui(&mut self, ui: &mut Ui, room: &str, label: &str) -> Option<Wanted> {
        let form = &mut self.sections;
        let within = section_of(&form.list, room);
        let mut wanted = None;
        ui.add(Label::new(RichText::new(format!("{label} is in:")).strong()).wrap());
        let none = ui.radio(within.is_none(), "No section");
        if within.is_none() {
            focus_if(&mut form.focus_to, Focus::First, &none);
        }
        if none.clicked() && within.is_some() {
            wanted = Some((Edit::Put { room: room.to_owned(), section: None }, format!("{label} is in no section now."), None));
        }
        for section in &form.list {
            let chosen = within == Some(section);
            part(ui, ("in-section", &section.name), |ui| {
                let button = ui.add(egui::RadioButton::new(chosen, &section.name));
                if chosen {
                    focus_if(&mut form.focus_to, Focus::First, &button);
                }
                if button.clicked() && !chosen {
                    let edit = Edit::Put { room: room.to_owned(), section: Some(section.name.clone()) };
                    wanted = Some((edit, format!("{label} is in {} now.", section.name), None));
                }
            });
        }
        if within.is_some_and(|section| section.rooms.len() > 1) {
            ui.horizontal_wrapped(|ui| {
                for (text, up) in [("Move room up", true), ("Move room down", false)] {
                    if ui.button(text).clicked() {
                        let way = if up { "up" } else { "down" };
                        wanted = Some((Edit::MoveRoom { room: room.to_owned(), up }, format!("{label} moved {way}."), None));
                    }
                }
            });
        }
        if self.rooms.settings(room).pinned {
            ui.weak("It is pinned, so it is listed at the top.");
        }
        ui.separator();
        wanted
    }

    fn sections_list_ui(&mut self, ui: &mut Ui) -> Option<Wanted> {
        let form = &mut self.sections;
        let mut wanted = None;
        if !form.list.is_empty() {
            ui.strong("Your sections");
        }
        for section in &form.list {
            let name = &section.name;
            part(ui, ("section", name), |ui| {
                if let Some((_, text)) = form.renaming.as_mut().filter(|(of, _)| of == name) {
                    let label = ui.label(format!("New name for {name}"));
                    let typed = ui.add(TextEdit::singleline(text).char_limit(MAX_SECTION_NAME).desired_width(f32::INFINITY)).labelled_by(label.id);
                    focus_if(&mut form.focus_to, Focus::Rename(name.clone()), &typed);
                    let entered = typed.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
                    let (mut save, mut cancel) = (entered, false);
                    ui.horizontal_wrapped(|ui| {
                        save |= ui.button("Save name").clicked();
                        cancel = ui.button("Cancel").clicked();
                    });
                    if save {
                        let to = text.trim().to_owned();
                        let done = format!("{name} is named {to} now.");
                        wanted = Some((Edit::Rename { name: name.clone(), to: to.clone() }, done, Some(Focus::Rename(to))));
                        // Should it be refused.
                        typed.request_focus();
                    } else if cancel {
                        form.renaming = None;
                        form.focus_to = Some(Focus::Rename(name.clone()));
                    }
                    return;
                }
                let rooms = section.rooms.len();
                let count = if rooms == 1 { "1 room".to_owned() } else { format!("{rooms} rooms") };
                ui.add(Label::new(format!("{name} ({count})")).truncate());
                if form.removing.as_ref() == Some(name) {
                    ui.label(format!("Remove {name}? Its rooms stay in the list."));
                }
                ui.horizontal_wrapped(|ui| {
                    // Its name says which section it is for; the line above shows that.
                    let button = |ui: &mut Ui, text: &str| {
                        let button = ui.button(text);
                        ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(format!("{text}: {name}")));
                        button
                    };
                    let remove = |focus| Some((Edit::Remove { name: name.clone() }, format!("{name} is removed."), focus));
                    if form.removing.as_ref() == Some(name) {
                        let yes = button(ui, "Remove");
                        focus_if(&mut form.focus_to, Focus::Rename(name.clone()), &yes);
                        if yes.clicked() {
                            wanted = remove(Some(Focus::New));
                        }
                        if button(ui, "Keep").clicked() {
                            form.removing = None;
                            form.focus_to = Some(Focus::Rename(name.clone()));
                        }
                        return;
                    }
                    for (text, up) in [("Up", true), ("Down", false)] {
                        if button(ui, text).clicked() {
                            let way = if up { "up" } else { "down" };
                            wanted = Some((Edit::Move { name: name.clone(), up }, format!("{name} moved {way}."), None));
                        }
                    }
                    let rename = button(ui, "Rename");
                    focus_if(&mut form.focus_to, Focus::Rename(name.clone()), &rename);
                    if rename.clicked() {
                        form.renaming = Some((name.clone(), name.clone()));
                        form.removing = None;
                        form.focus_to = Some(Focus::Rename(name.clone()));
                    }
                    if button(ui, "Remove").clicked() {
                        if rooms == 0 {
                            wanted = remove(Some(Focus::New));
                        } else {
                            form.removing = Some(name.clone());
                            form.renaming = None;
                            form.focus_to = Some(Focus::Rename(name.clone()));
                        }
                    }
                });
            });
        }
        if !form.list.is_empty() {
            ui.separator();
        }
        wanted
    }

    /// The box for a new section, with the open room in it when that is in none.
    fn new_section_ui(&mut self, ui: &mut Ui, room: Option<&(String, String)>) -> Option<Wanted> {
        let form = &mut self.sections;
        let room = room.filter(|(room, _)| section_of(&form.list, room).is_none());
        let label = ui.label("Name of a new section");
        let id = ui.make_persistent_id("crewcraft-new-section");
        let typed =
            ui.add(TextEdit::singleline(&mut form.new).id(id).char_limit(MAX_SECTION_NAME).desired_width(f32::INFINITY)).labelled_by(label.id);
        focus_if(&mut form.focus_to, Focus::New, &typed);
        // Nothing before it took the focus: there is no open room.
        focus_if(&mut form.focus_to, Focus::First, &typed);
        let entered = typed.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        let button = match room {
            Some((_, label)) => ui.add(Button::new(format!("Make it, with {label} in it")).truncate()),
            None => ui.button("Make it"),
        };
        if entered {
            typed.request_focus();
        }
        if !entered && !button.clicked() {
            return None;
        }
        let name = form.new.trim().to_owned();
        let done = match room {
            Some((_, label)) => format!("Made {name}, with {label} in it."),
            None => format!("Made {name}."),
        };
        Some((Edit::Make { name, room: room.map(|(room, _)| room.clone()) }, done, None))
    }
}

/// A change, what it does in words, and where focus goes after it.
type Wanted = (Edit, String, Option<Focus>);
