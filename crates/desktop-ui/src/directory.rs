//! The directory (task T560, REQUIREMENTS 2.17): the dialog that finds the people of the server by name, title, department or
//! location, shows the card of one with who they report to and who reports to them, and takes the person's own details.
//!
//! Owns: the dialog's state and drawing, the buttons that open it, and writing to or calling someone from their card. Called by
//! `lib.rs`, `members` (the Card button of a person) and `go_to`. Calls: `Command::Directory`, and `Command::OpenDirect`,
//! whose answer `direct.rs` gives to the dialog while that waits for it. The pictures, and the controls for the person's own,
//! are `pictures`.
//!
//! Cards open from one another, so the dialog keeps the way it went: Back and Esc go one card back, then to the list.

use crewcraft_client_core::directory::{Card, Details, DirectoryAnswer, DirectoryAsk, Entry, Field, MAX_DETAIL_CHARS};
use crewcraft_client_core::rules::Doing;
use crewcraft_ui_model::Command;
use egui::{Align2, Button, Id, Key, Label, RichText, ScrollArea, Ui, vec2};

use crate::new_room::part;
use crate::pictures::{Faces, IN_LIST, ON_CARD, OwnPicture};
use crate::{Action, MAX_SEARCH_BYTES, PHONE_MAX_WIDTH, TOUCH_TARGET, Window, app_bar_button, author_text, focus_if, live_label};

/// A control of the dialog that keyboard focus moves to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Focus {
    Find,
    /// The button of a person, by address.
    Person(String),
    /// The first button of a card, or the first field of the form.
    First,
    Edit,
    Save,
}

/// What comes after the direct message with a person is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Then {
    Write,
    Call { video: bool },
}

type Found = Result<(Vec<Entry>, bool), String>;

#[derive(Default)]
pub(crate) struct Directory {
    pub(crate) offered: bool,
    pub(crate) open: bool,
    /// The control that opened the dialog.
    opener: Option<Id>,
    query: String,
    /// The last answer and the search it answers.
    found: Option<(String, Found)>,
    /// The search that was sent and not answered yet.
    asked: Option<String>,
    /// The cards on the way to the one that shows, which is the last; none: the list shows.
    way: Vec<String>,
    /// Whether the list is under the first card.
    from_list: bool,
    /// The card that was read last, or why it could not be.
    card: Option<Result<Card, String>>,
    /// The person's own details as they change them.
    form: Option<Details>,
    saving: bool,
    /// Their direct message was asked for, and what comes after it.
    opening: Option<Then>,
    pub(crate) says: String,
    focus: Option<Focus>,
    pub(crate) picture: OwnPicture,
}

impl Directory {
    /// The app signed in, to a server that has a directory or has none. What was asked before is not answered any more.
    pub(crate) fn offered(&mut self, offered: bool) {
        self.offered = offered;
        self.open &= offered;
        (self.found, self.asked, self.saving, self.picture) = (None, None, false, OwnPicture::default());
    }

    /// What is typed is in what was asked last, or nothing is known of it yet.
    fn matches(&self) -> Option<&Found> {
        self.found.as_ref().filter(|(query, _)| query == self.query.trim()).map(|(_, found)| found)
    }

    fn describe(&self) -> String {
        match self.matches() {
            None => "Looking for people...".to_owned(),
            Some(Err(why)) => why.clone(),
            Some(Ok((people, more))) => match (people.len(), more) {
                (0, _) => "Nobody matches.".to_owned(),
                (1, false) => "1 person found.".to_owned(),
                (count, false) => format!("{count} people found."),
                (count, true) => format!("The first {count} people. Type more to find others."),
            },
        }
    }

    /// The card that shows, once it was read.
    fn shown(&self) -> Option<&Result<Card, String>> {
        let person = self.way.last()?;
        self.card.as_ref().filter(|card| card.as_ref().map_or(true, |card| card.person.address.eq_ignore_ascii_case(person)))
    }
}

/// `Dispatcher, Field work, Duluth`: what is known of what somebody does and where.
pub fn work_words(details: &Details) -> String {
    let parts = [Field::Title, Field::Department, Field::Location].map(|field| details.get(field));
    parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ")
}

/// A person's name with their address, which nobody else can have.
pub fn person_words(entry: &Entry) -> String {
    if entry.details.get(Field::Name).is_empty() { entry.address.clone() } else { format!("{} ({})", entry.called(), entry.address) }
}

fn field_label(field: Field) -> &'static str {
    match field {
        Field::Name => "Name",
        Field::Title => "Job title",
        Field::Department => "Department",
        Field::Manager => "Manager (email address)",
        Field::Phone => "Phone",
        Field::Location => "Location",
    }
}

/// What was pressed.
enum Pressed {
    Show(String),
    Back,
    Done,
    Edit,
    Save,
    Open(Then),
}

/// The button of a person: their name and address, and under it what they do.
fn person_button(ui: &mut Ui, entry: &Entry, faces: &Faces, focus: &mut Option<Focus>) -> Option<Pressed> {
    part(ui, ("directory-person", &entry.address), |ui| {
        let work = work_words(&entry.details);
        let line = if work.is_empty() { "" } else { "\n" };
        let words = format!("{}{line}{work}", person_words(entry));
        let row = ui.horizontal(|ui| {
            faces.draw(ui, &entry.address, entry.called(), IN_LIST);
            ui.add(Button::new(words).wrap().min_size(vec2(ui.available_width(), TOUCH_TARGET)))
        });
        let button = row.inner;
        if focus.take_if(|to| *to == Focus::Person(entry.address.clone())).is_some() {
            button.request_focus();
        }
        if button.gained_focus() {
            button.scroll_to_me(None);
        }
        button.clicked().then(|| Pressed::Show(entry.address.clone()))
    })
}

impl Window {
    /// The app bar's button for the dialog.
    pub(crate) fn directory_button(&mut self, ui: &mut Ui) {
        if !self.directory.offered {
            return;
        }
        let button = app_bar_button(ui, 40.0, self.directory.open, "People");
        if button.clicked() {
            self.open_directory(Some(button.id));
        }
    }

    /// A button that opens the card of `person`, named with them for who cannot see where it is: who was asked for, and the
    /// button.
    pub(crate) fn card_button(ui: &mut Ui, person: &str) -> Option<(String, Id)> {
        let button = ui.button("Card");
        ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(format!("Card of {person}")));
        button.clicked().then(|| (person.to_owned(), button.id))
    }

    pub(crate) fn open_directory(&mut self, opener: Option<Id>) {
        self.directory = Directory { offered: true, open: true, opener, from_list: true, focus: Some(Focus::Find), ..Directory::default() };
    }

    /// Open the card of `person`; empty: the person's own.
    pub(crate) fn open_card(&mut self, person: &str, opener: Option<Id>) {
        self.directory = Directory { offered: true, open: true, opener, ..Directory::default() };
        self.show_card(if person.is_empty() { self.email.clone() } else { person.to_owned() });
    }

    fn show_card(&mut self, person: String) {
        let dialog = &mut self.directory;
        (dialog.card, dialog.focus) = (None, Some(Focus::First));
        dialog.picture.put_away();
        dialog.picture.focus = None;
        dialog.says.clear();
        dialog.way.push(person.clone());
        self.ask_directory(DirectoryAsk::Card { address: person });
    }

    fn ask_directory(&mut self, ask: DirectoryAsk) {
        self.actions.push(Action::Room(Command::Directory(ask)));
    }

    /// The answer to `ask`: `None` for details that are kept now.
    pub(crate) fn directory_told(&mut self, ask: DirectoryAsk, answer: Result<Option<DirectoryAnswer>, String>) {
        let dialog = &mut self.directory;
        match (ask, answer) {
            (DirectoryAsk::Find { query }, answer) => {
                dialog.asked.take_if(|asked| *asked == query);
                let found = answer.map(|answer| match answer {
                    Some(DirectoryAnswer::Found { people, more }) => (people, more),
                    _ => Default::default(),
                });
                dialog.found = Some((query, found));
            }
            // For another card than the one that shows now.
            (DirectoryAsk::Card { address }, _) if dialog.way.last() != Some(&address) => {}
            (DirectoryAsk::Card { .. }, Ok(Some(DirectoryAnswer::Card(card)))) => dialog.card = Some(Ok(*card)),
            (DirectoryAsk::Card { .. }, Ok(_)) => {}
            (DirectoryAsk::Card { .. }, Err(why)) => dialog.card = Some(Err(why)),
            (DirectoryAsk::Give { .. }, answer) => {
                if !std::mem::take(&mut dialog.saving) {
                    return;
                }
                if let Err(why) = answer {
                    (dialog.says, dialog.focus) = (why, Some(Focus::Save));
                    return;
                }
                "Your card is saved.".clone_into(&mut dialog.says);
                // The list may have them under their old name.
                (dialog.form, dialog.found, dialog.focus) = (None, None, Some(Focus::Edit));
                if let Some(own) = dialog.way.last().cloned() {
                    self.ask_directory(DirectoryAsk::Card { address: own });
                }
            }
        }
    }

    /// The direct message a card asked for is there, or why not. What comes after it, when a card asked.
    pub(crate) fn directory_opened(&mut self, not: Option<&str>) -> Option<Then> {
        let then = self.directory.opening.take()?;
        match not {
            Some(why) => (self.directory.says, self.directory.focus) = (why.to_owned(), Some(Focus::First)),
            None => self.directory.open = false,
        }
        Some(then)
    }

    /// Call in `room`, or join the call that is going on there.
    pub(crate) fn begin_call(&mut self, room: &str, video: bool) {
        let command = match self.open_calls.get(room) {
            Some(open) if self.in_call.as_ref().is_some_and(|(_, call)| *call == open.call) => return,
            Some(open) => Command::CallJoin { room: room.to_owned(), call: open.call },
            None => {
                if video {
                    self.video_call_started(room);
                }
                Command::CallStart { room: room.to_owned(), video }
            }
        };
        self.actions.push(Action::Room(command));
    }

    fn directory_back(&mut self) {
        let dialog = &mut self.directory;
        dialog.says.clear();
        if dialog.picture.put_away() {
            return;
        }
        if dialog.form.take().is_some() {
            (dialog.saving, dialog.focus) = (false, Some(Focus::Edit));
            return;
        }
        let left = dialog.way.pop();
        if let Some(before) = dialog.way.pop() {
            self.show_card(before);
            // Back on the button that led to the card just left.
            self.directory.focus = left.map(Focus::Person);
        } else if left.is_some() && dialog.from_list {
            dialog.focus = left.map(Focus::Person);
        } else {
            self.close_directory();
        }
    }

    fn close_directory(&mut self) {
        // A direct message that was asked for still joins the list, without being opened.
        if self.directory.opening.take().is_some() {
            self.direct.unwanted();
        }
        self.directory.open = false;
        let opener = self.directory.opener.take();
        self.give_focus_back(opener);
    }

    /// The dialog, over whatever the window shows.
    pub(crate) fn directory_ui(&mut self, ui: &mut Ui) {
        if !self.directory.open {
            return;
        }
        if self.directory.way.is_empty() && self.directory.asked.is_none() && self.directory.matches().is_none() {
            let query = self.directory.query.trim().to_owned();
            self.directory.asked = Some(query.clone());
            self.ask_directory(DirectoryAsk::Find { query });
        }
        let mut pressed = None;
        let screen = ui.ctx().content_rect().size();
        let id = Id::unique("crewcraft-directory");
        // Hung from the top, so that it stays in its place while what it shows changes.
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(460.0));
            if screen.x < PHONE_MAX_WIDTH {
                ui.spacing_mut().interact_size.y = TOUCH_TARGET;
            }
            let height = (screen.y - 170.0).max(TOUCH_TARGET);
            pressed = match (&self.directory.form, self.directory.way.is_empty()) {
                (Some(_), _) => self.card_form_ui(ui, height),
                (None, true) => self.people_list_ui(ui, height),
                (None, false) => self.card_ui(ui, height),
            };
        });
        if dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape)) {
            pressed = Some(Pressed::Back);
        }
        match pressed {
            None => {}
            Some(Pressed::Back) => self.directory_back(),
            Some(Pressed::Done) => self.close_directory(),
            Some(Pressed::Show(person)) => self.show_card(person),
            Some(Pressed::Edit) => {
                let card = self.directory.shown().and_then(|card| card.as_ref().ok());
                self.directory.form = card.map(|card| card.person.details.clone());
                self.directory.focus = Some(Focus::First);
                self.directory.says.clear();
            }
            Some(Pressed::Save) => {
                if let Some(details) = self.directory.form.clone().filter(|_| !self.directory.saving) {
                    self.directory.saving = true;
                    self.directory.says.clear();
                    self.ask_directory(DirectoryAsk::Give { details });
                }
            }
            Some(Pressed::Open(then)) => {
                if let Some(person) = self.directory.way.last().cloned() {
                    self.directory.opening = Some(then);
                    self.directory.says.clear();
                    self.actions.push(Action::Room(Command::OpenDirect { person }));
                }
            }
        }
    }

    fn people_list_ui(&mut self, ui: &mut Ui, height: f32) -> Option<Pressed> {
        let (dialog, faces) = (&mut self.directory, &self.faces);
        let mut pressed = None;
        ui.heading("People");
        let label = ui.label("Find by name, address, job title, department or location");
        let find = ui.add(crate::one_line(&mut dialog.query).char_limit(MAX_SEARCH_BYTES / 4).desired_width(f32::INFINITY)).labelled_by(label.id);
        focus_if(&mut dialog.focus, Focus::Find, &find);
        // Enter stays here: nobody's card is opened by a search, only by their own button.
        if find.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter)) {
            find.request_focus();
        }
        live_label(ui, "crewcraft-directory-found", RichText::new(dialog.describe()));
        let height = (height - 90.0).max(TOUCH_TARGET);
        ScrollArea::vertical().id_salt("directory-people").max_height(height).min_scrolled_height(height).auto_shrink([false, true]).show(ui, |ui| {
            let Some((_, Ok((people, _)))) = &dialog.found else { return };
            for entry in people {
                pressed = person_button(ui, entry, faces, &mut dialog.focus).or(pressed.take());
            }
        });
        // They are not in the list any more.
        if dialog.found.is_some() && matches!(dialog.focus, Some(Focus::Person(_))) {
            dialog.focus = Some(Focus::Find);
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("Your card").clicked() {
                pressed = Some(Pressed::Show(self.email.clone()));
            }
            if ui.button("Done").clicked() {
                pressed = Some(Pressed::Done);
            }
        });
        pressed
    }

    fn card_ui(&mut self, ui: &mut Ui, height: f32) -> Option<Pressed> {
        let mut pressed = None;
        let person = self.directory.way.last().cloned().unwrap_or_default();
        let own = person.eq_ignore_ascii_case(&self.email);
        // One at a time: an answer says only which room it is.
        let busy = self.directory.opening.is_some() || self.direct.waits();
        let now = self.clock.map_or(0, |clock| (clock.now_ms)());
        // Of someone the person shares no room with, the server does not say whether they are there.
        let near = own || self.status.tells_of(&person) || self.room_labels.values().any(|label| *label == person);
        let shown = self.status.of(&person, &self.email).filter(|_| near).map(crate::shown_words);
        let away = self.status.absence_of(&person, &self.email, now).map(|absence| crate::away_words(self.clock, absence));
        let works = self.working.of(&person, &self.email).map(|hours| format!("Works {}", crate::hours_words(self.clock, hours)));
        let directs = self.direct.offered();
        let card = self.directory.shown().cloned();
        let from = self.files_from();
        let calls = self.may(Doing::StartCalls);
        let (dialog, faces, actions) = (&mut self.directory, &self.faces, &mut self.actions);
        let title = match &card {
            Some(Ok(card)) => card.person.called().to_owned(),
            _ => author_text(&person).into_owned(),
        };
        ui.horizontal(|ui| {
            faces.draw(ui, &person, &title, ON_CARD);
            // Its own column, where a long name goes on in the next line.
            ui.vertical(|ui| live_label(ui, "crewcraft-directory-card", RichText::new(&title).heading()));
        });
        ScrollArea::vertical().id_salt(("directory-card", &person)).max_height(height).auto_shrink([false, true]).show(ui, |ui| {
            let line = |ui: &mut Ui, text: String| ui.add(Label::new(text).wrap());
            let card = match &card {
                None => {
                    ui.label("Reading the card…");
                    return;
                }
                Some(Err(why)) => return live_label(ui, "crewcraft-directory-failed", RichText::new(why).color(ui.visuals().warn_fg_color)),
                Some(Ok(card)) => card,
            };
            let details = &card.person.details;
            if card.person.called() != card.person.address {
                line(ui, card.person.address.clone());
            }
            for field in [Field::Title, Field::Department, Field::Location, Field::Phone] {
                if !details.get(field).is_empty() {
                    line(ui, format!("{}: {}", field_label(field), details.get(field)));
                }
            }
            for text in [shown, away, works].into_iter().flatten() {
                line(ui, text);
            }
            if own && Field::ALL.iter().all(|field| details.get(*field).is_empty()) {
                line(ui, "Your card is empty. Give your name and what you do, so that others find you.".to_owned());
            }
            ui.add_space(8.0);
            // Named: the lines above it come and go with what the person gives, and focus stays.
            let does = |ui: &mut Ui| {
                let mut first = true;
                let mut button = |ui: &mut Ui, text: &str, enabled: bool| {
                    let button = ui.add_enabled(enabled, Button::new(text));
                    if std::mem::take(&mut first) {
                        focus_if(&mut dialog.focus, Focus::First, &button);
                    }
                    button.clicked()
                };
                if own {
                    let edit = ui.button("Change your card");
                    focus_if(&mut dialog.focus, Focus::Edit, &edit);
                    focus_if(&mut dialog.focus, Focus::First, &edit);
                    pressed = edit.clicked().then_some(Pressed::Edit);
                } else if directs {
                    let calls = [("Call", Then::Call { video: false }), ("Video call", Then::Call { video: true })].into_iter().filter(|_| calls);
                    for (text, then) in [("Message", Then::Write)].into_iter().chain(calls) {
                        if button(ui, text, !busy) {
                            pressed = Some(Pressed::Open(then));
                        }
                    }
                }
            };
            part(ui, ("directory-does", &person), |ui| ui.horizontal_wrapped(does));
            if own {
                part(ui, ("directory-picture", ""), |ui| Self::own_picture_ui(ui, dialog, actions, (faces, &person), from));
            }
            if let Some(manager) = &card.manager {
                ui.add_space(8.0);
                ui.strong("Reports to");
                pressed = person_button(ui, manager, faces, &mut dialog.focus).or(pressed.take());
            }
            if !card.reports.is_empty() {
                ui.add_space(8.0);
                let count = if card.more { format!("the first {}", card.reports.len()) } else { card.reports.len().to_string() };
                ui.strong(format!("People who report to {} ({count})", if own { "you" } else { "them" }));
                for entry in &card.reports {
                    pressed = person_button(ui, entry, faces, &mut dialog.focus).or(pressed.take());
                }
            }
        });
        live_label(ui, "crewcraft-directory-says", RichText::new(&dialog.says));
        ui.horizontal_wrapped(|ui| {
            if dialog.from_list || dialog.way.len() > 1 {
                let back = ui.button("Back");
                // Nothing else on the card takes it, or the person it was to go to is gone.
                if card.is_some() && dialog.focus.take().is_some() {
                    back.request_focus();
                }
                if back.clicked() {
                    pressed = Some(Pressed::Back);
                }
            }
            let done = ui.button("Done");
            if card.is_some() && dialog.focus.take().is_some() {
                done.request_focus();
            }
            if done.clicked() {
                pressed = Some(Pressed::Done);
            }
        });
        pressed
    }

    fn card_form_ui(&mut self, ui: &mut Ui, height: f32) -> Option<Pressed> {
        let dialog = &mut self.directory;
        let card = dialog.card.as_ref().and_then(|card| card.as_ref().ok())?;
        let form = dialog.form.as_mut()?;
        let mut pressed = None;
        ui.heading("Your card");
        ScrollArea::vertical().id_salt("directory-form").max_height(height).auto_shrink([false, true]).show(ui, |ui| {
            ui.label("Everybody on this server can read it. Leave empty what they should not know.");
            for field in Field::ALL {
                ui.add_space(4.0);
                if card.is_fixed(field) {
                    ui.add(Label::new(format!("{}: {}. The administrator gave this.", field_label(field), form.get(field))).wrap());
                    continue;
                }
                let label = ui.label(field_label(field));
                let mut text = form.get(field).to_owned();
                let most = if field == Field::Manager { 320 } else { MAX_DETAIL_CHARS };
                let edit = ui.add(crate::one_line(&mut text).char_limit(most).desired_width(f32::INFINITY)).labelled_by(label.id);
                if edit.changed() {
                    form.set(field, text);
                }
                focus_if(&mut dialog.focus, Focus::First, &edit);
                if edit.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter)) {
                    pressed = Some(Pressed::Save);
                }
            }
        });
        live_label(ui, "crewcraft-directory-says", RichText::new(&dialog.says).color(ui.visuals().warn_fg_color));
        ui.horizontal_wrapped(|ui| {
            let save = ui.add_enabled(!dialog.saving, Button::new("Save"));
            focus_if(&mut dialog.focus, Focus::Save, &save);
            if save.clicked() {
                pressed = Some(Pressed::Save);
            }
            if ui.button("Cancel").clicked() {
                pressed = Some(Pressed::Back);
            }
        });
        pressed
    }
}
