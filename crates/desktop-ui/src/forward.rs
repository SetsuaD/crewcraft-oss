//! Forwarding a message in the window (T440, docs/REQUIREMENTS.md "forwarding a message"), and where a file goes that is
//! kept in a library or sent from one (T543).
//!
//! Owns: the Forward form (`ForwardForm`), which takes the conversation's place while the person says where a message or
//! a file goes, and the line above a forwarded message that says who wrote it and when. Called by `lib.rs`, which draws the
//! conversation around it and passes on the worker's answers. The form hands `Command::Forward` to the worker: the
//! server makes the copy, so the form holds no more of the message than its place.
//!
//! A file to keep is taken up by the library page of the room chosen, which asks for the folder. A file to send is attached to
//! the next message in the room chosen.
//!
//! Choosing a room sends nothing: a message in the wrong room is read before it can be taken back.

use crewcraft_client_core::room_view::Origin;
use crewcraft_proto::push::MAX_ATTACHMENTS;
use crewcraft_ui_model::library::Ask;
use crewcraft_ui_model::{Command, FeedRow, RoomRow};
use egui::{Button, Key, RichText, ScrollArea, TextEdit, Ui};

use crate::new_room::part;
use crate::quote::line;
use crate::{Action, Clock, FileChip, MAX_SEARCH_BYTES, Window, author_text, focus_if, live_label, message_text, shown_time};

/// What goes somewhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum What {
    /// The message at this cursor.
    Message(u64),
    /// A file, into a library: one of the message at this cursor, or of the library page.
    Keep(FileChip, Option<u64>),
    /// A document of the library page, into a message.
    Send(FileChip),
}

impl What {
    /// The form's heading, and what stands before the room's name on its button.
    fn says(&self) -> (String, &'static str, &'static str) {
        match self {
            Self::Message(_) => ("Forward message".to_owned(), "Forward", "Forward to"),
            Self::Keep(file, _) => (format!("Keep {} in a library", file.name), "Open the library", "Open"),
            Self::Send(file) => (format!("Send {} in a message", file.name), "Attach", "Attach to a message to"),
        }
    }
}

/// The Forward form.
#[derive(Default)]
pub(crate) struct ForwardForm {
    /// The server forwards messages.
    pub(crate) offered: bool,
    /// What it is about, while the form is open, and the room that is from.
    about: Option<(String, What)>,
    /// What rooms are looked for by.
    find: String,
    /// The room it will go to.
    to: Option<String>,
    /// Forward was pressed and the answer has not come.
    sending: bool,
    error: Option<String>,
    focus_to: Option<Return>,
}

/// A control keyboard focus moves to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Return {
    Find,
    Forward,
}

/// What stands above a forwarded message's own words.
pub(crate) fn origin_line(clock: Option<Clock>, origin: &Origin) -> String {
    match origin.sent_ms {
        Some(sent_ms) => format!("Forwarded from {}, {}", author_text(&origin.author), shown_time(clock, sent_ms)),
        None => format!("Forwarded from {}", author_text(&origin.author)),
    }
}

impl Window {
    /// Ask where the message at `cursor` in `room` goes.
    pub(crate) fn start_forward(&mut self, room: &str, cursor: u64) {
        self.selected_message = None;
        self.notice = None;
        self.forward = ForwardForm {
            offered: true,
            about: Some((room.to_owned(), What::Message(cursor))),
            focus_to: Some(Return::Find),
            ..ForwardForm::default()
        };
    }

    /// Ask where a file of `room` goes; most often that is this room.
    pub(crate) fn start_file(&mut self, room: &str, what: What) {
        self.selected_message = None;
        self.notice = None;
        let to = self.takes_posts(room).then(|| room.to_owned());
        let focus_to = Some(if to.is_some() { Return::Forward } else { Return::Find });
        self.forward = ForwardForm { offered: self.forward.offered, about: Some((room.to_owned(), what)), to, focus_to, ..ForwardForm::default() };
    }

    /// Whether the form is open over the conversation of `room`.
    pub(crate) fn forwarding(&self, room: &str) -> bool {
        self.forward.about.as_ref().is_some_and(|(of, _)| of == room)
    }

    /// Put the form away. A message already on its way still arrives.
    pub(crate) fn put_forward_away(&mut self) {
        self.forward = ForwardForm { offered: self.forward.offered, ..ForwardForm::default() };
    }

    /// Put the form away, with focus back on the message; on its thread, for a reply; on the library's document.
    pub(crate) fn cancel_forward(&mut self) {
        match self.forward.about.take() {
            Some((room, What::Message(cursor) | What::Keep(_, Some(cursor)))) => {
                self.focus_to = Some(crate::Return::Message(self.parent_of(&room, cursor).unwrap_or(cursor)));
            }
            Some((_, What::Keep(_, None) | What::Send(_))) => self.library.focus_options(),
            None => {}
        }
        self.put_forward_away();
    }

    /// Whether the form is waiting for the answer about this message and room.
    fn awaits(&self, from: &str, cursor: u64, to: &str) -> bool {
        let form = &self.forward;
        form.sending
            && form.about.as_ref().is_some_and(|(room, what)| room == from && *what == What::Message(cursor))
            && form.to.as_deref() == Some(to)
    }

    pub(crate) fn forwarded(&mut self, from: &str, cursor: u64, to: &str) {
        if self.awaits(from, cursor, to) {
            self.cancel_forward();
        }
        self.announce(format!("Forwarded to {}.", self.label(to)));
    }

    pub(crate) fn not_forwarded(&mut self, from: &str, cursor: u64, to: &str, reason: &str) {
        let error = format!("Not forwarded to {}: {reason}", self.label(to));
        if self.awaits(from, cursor, to) {
            self.forward.sending = false;
            self.forward.error = Some(error);
            self.forward.focus_to = Some(Return::Forward);
        } else {
            self.notice = Some(error);
        }
    }

    /// What a room is called as the place something goes to: the library of the person's notes is their own files.
    fn place_name(&self, room: &str) -> String {
        let keeps = matches!(self.forward.about, Some((_, What::Keep(..))));
        if keeps { self.library_name(room) } else { self.label(room) }
    }

    /// The rooms it can go to: every room of the person's where they can start a post, the hidden ones last.
    fn forward_rooms(&self) -> Vec<RoomRow> {
        let find = self.forward.find.trim().to_lowercase();
        let rooms = self.rooms.rows().into_iter().chain(self.rooms.hidden_rows()).filter(|row| self.takes_posts(&row.name));
        rooms.map(|row| RoomRow { label: self.place_name(&row.name), ..row }).filter(|row| row.label.to_lowercase().contains(&find)).collect()
    }

    /// The room for a file was chosen.
    fn file_goes(&mut self, what: What, to: &str) {
        match what {
            What::Message(_) => {}
            What::Keep(file, _) => {
                self.open_room(to, true);
                self.open_library(to);
                self.library.take_file_up(file);
            }
            What::Send(FileChip { file, name, size }) => {
                if self.pending_files(to).len() + self.phone_files.adding_to(to) >= MAX_ATTACHMENTS {
                    self.forward.error = Some(format!("Your next message there has {MAX_ATTACHMENTS} files already. Send it first."));
                    self.forward.focus_to = Some(Return::Forward);
                    return;
                }
                self.open_room(to, true);
                self.phone_files.adding(to.to_owned(), 1);
                self.actions.push(Action::Room(Command::Library(Ask::Attach { room: to.to_owned(), file, name, size })));
                self.focus_to = Some(crate::Return::Composer);
            }
        }
    }

    /// The form for something of `room`.
    pub(crate) fn forward_ui(&mut self, ui: &mut Ui, room: &str) {
        let Some((_, about)) = self.forward.about.clone() else { return };
        let message = self.feeds.get(room).into_iter().flatten().find_map(|row| match row {
            FeedRow::Message { cursor, author, html, .. } if about == What::Message(*cursor) => Some(line(author, &message_text(html))),
            _ => None,
        });
        let (heading, sends, sends_to) = about.says();
        let rooms = self.forward_rooms();
        let to = self.forward.to.as_deref().map(|to| self.place_name(to));
        let form = &mut self.forward;
        let (mut cancel, mut send) = (false, false);
        // The answer is always in sight, however many rooms there are.
        let place = ui.unique_id();
        egui::Panel::bottom("crewcraft-forward-answer").show(ui, |ui| {
            crate::reading::read_last(ui, place);
            ui.add_space(4.0);
            if let Some(error) = &form.error {
                live_label(ui, "crewcraft-forward-error", RichText::new(error).color(ui.visuals().warn_fg_color));
            }
            if form.sending {
                live_label(ui, "crewcraft-forward-sending", RichText::new("Forwarding..."));
            }
            part(ui, ("forward-buttons", ""), |ui| {
                ui.horizontal_wrapped(|ui| {
                    let text = to.map_or_else(|| sends.to_owned(), |to| format!("{sends_to} {to}"));
                    let forward = ui.add_enabled(form.to.is_some() && !form.sending, Button::new(text).wrap());
                    focus_if(&mut form.focus_to, Return::Forward, &forward);
                    send = forward.clicked();
                    cancel = ui.button("Cancel").clicked();
                });
            });
            ui.add_space(4.0);
        });
        egui::CentralPanel::default_margins().show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(heading).heading()).wrap());
            if let Some(message) = message {
                ui.label(message);
            }
            let label = ui.label("Find a room or a person");
            let find = ui.add(TextEdit::singleline(&mut form.find).char_limit(MAX_SEARCH_BYTES).desired_width(320.0)).labelled_by(label.id);
            focus_if(&mut form.focus_to, Return::Find, &find);
            // Enter stays here: a room is chosen by its own button.
            if find.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter)) {
                find.request_focus();
            }
            let found = match rooms.len() {
                0 => "No room found.".to_owned(),
                1 => "1 room".to_owned(),
                many => format!("{many} rooms"),
            };
            live_label(ui, "crewcraft-forward-found", RichText::new(found));
            ScrollArea::vertical().id_salt("forward").auto_shrink(false).show(ui, |ui| {
                for row in &rooms {
                    part(ui, ("forward", &row.name), |ui| {
                        let chosen = form.to.as_deref() == Some(row.name.as_str());
                        if ui.add_enabled(!form.sending, Button::selectable(chosen, &row.label)).clicked() {
                            form.to = Some(row.name.clone());
                            form.error = None;
                            form.focus_to = Some(Return::Forward);
                        }
                    });
                }
            });
        });
        if send && let Some(to) = form.to.clone() {
            form.error = None;
            if let What::Message(cursor) = about {
                form.sending = true;
                self.actions.push(Action::Room(Command::Forward { from: room.to_owned(), cursor, to }));
            } else {
                self.file_goes(about, &to);
            }
        }
        if cancel {
            self.cancel_forward();
        }
    }
}
