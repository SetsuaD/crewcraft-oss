//! Forwarding a message in the window (T440, docs/REQUIREMENTS.md "forwarding a message").
//!
//! Owns: the Forward form (`ForwardForm`), which takes the conversation's place while the person says where a message
//! goes, and the line above a forwarded message that says who wrote it and when. Called by `lib.rs`, which draws the
//! conversation around it and passes on the worker's answers. The form hands `Command::Forward` to the worker: the
//! server makes the copy, so the form holds no more of the message than its place.
//!
//! Choosing a room sends nothing: a message in the wrong room is read before it can be taken back.

use crewcraft_client_core::room_view::Origin;
use crewcraft_ui_model::{Command, FeedRow, RoomRow};
use egui::{Button, Key, RichText, ScrollArea, TextEdit, Ui};

use crate::new_room::part;
use crate::quote::line;
use crate::{Action, Clock, MAX_SEARCH_BYTES, Window, author_text, focus_if, live_label, message_text, shown_time};

/// The Forward form.
#[derive(Default)]
pub(crate) struct ForwardForm {
    /// The server forwards messages.
    pub(crate) offered: bool,
    /// The message being forwarded, while the form is open: its room and cursor.
    message: Option<(String, u64)>,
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
        self.forward =
            ForwardForm { offered: true, message: Some((room.to_owned(), cursor)), focus_to: Some(Return::Find), ..ForwardForm::default() };
    }

    /// Whether the form is open over the conversation of `room`.
    pub(crate) fn forwarding(&self, room: &str) -> bool {
        self.forward.message.as_ref().is_some_and(|(of, _)| of == room)
    }

    /// Put the form away. A message already on its way still arrives.
    pub(crate) fn put_forward_away(&mut self) {
        self.forward = ForwardForm { offered: self.forward.offered, ..ForwardForm::default() };
    }

    /// Put the form away, with focus back on the message; on its thread, for a reply.
    pub(crate) fn cancel_forward(&mut self) {
        if let Some((room, cursor)) = self.forward.message.take() {
            self.focus_to = Some(crate::Return::Message(self.parent_of(&room, cursor).unwrap_or(cursor)));
        }
        self.put_forward_away();
    }

    /// Whether the form is waiting for the answer about this message and room.
    fn awaits(&self, from: &str, cursor: u64, to: &str) -> bool {
        let form = &self.forward;
        form.sending && form.message.as_ref().is_some_and(|(room, at)| room == from && *at == cursor) && form.to.as_deref() == Some(to)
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

    /// The rooms a message can go to: every room of the person's where they can start a post, the hidden ones last.
    fn forward_rooms(&self) -> Vec<RoomRow> {
        let find = self.forward.find.trim().to_lowercase();
        let rooms = self.rooms.rows().into_iter().chain(self.rooms.hidden_rows());
        rooms.filter(|row| self.takes_posts(&row.name) && row.label.to_lowercase().contains(&find)).collect()
    }

    /// The form for a message of `room`.
    pub(crate) fn forward_ui(&mut self, ui: &mut Ui, room: &str) {
        let Some((_, cursor)) = self.forward.message else { return };
        let what = self.feeds.get(room).into_iter().flatten().find_map(|row| match row {
            FeedRow::Message { cursor: at, author, html, .. } if *at == cursor => Some(line(author, &message_text(html))),
            _ => None,
        });
        let rooms = self.forward_rooms();
        let to = self.forward.to.as_deref().map(|to| self.label(to));
        let form = &mut self.forward;
        let (mut cancel, mut send) = (false, false);
        // The answer is always in sight, however many rooms there are.
        egui::Panel::bottom("crewcraft-forward-answer").show(ui, |ui| {
            ui.add_space(4.0);
            if let Some(error) = &form.error {
                live_label(ui, "crewcraft-forward-error", RichText::new(error).color(ui.visuals().warn_fg_color));
            }
            if form.sending {
                live_label(ui, "crewcraft-forward-sending", RichText::new("Forwarding..."));
            }
            part(ui, ("forward-buttons", ""), |ui| {
                ui.horizontal_wrapped(|ui| {
                    let text = to.map_or_else(|| "Forward".to_owned(), |to| format!("Forward to {to}"));
                    let forward = ui.add_enabled(form.to.is_some() && !form.sending, Button::new(text).wrap());
                    focus_if(&mut form.focus_to, Return::Forward, &forward);
                    send = forward.clicked();
                    cancel = ui.button("Cancel").clicked();
                });
            });
            ui.add_space(4.0);
        });
        egui::CentralPanel::default_margins().show(ui, |ui| {
            ui.heading("Forward message");
            if let Some(what) = what {
                ui.label(what);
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
            form.sending = true;
            form.error = None;
            self.actions.push(Action::Room(Command::Forward { from: room.to_owned(), cursor, to }));
        }
        if cancel {
            self.cancel_forward();
        }
    }
}
