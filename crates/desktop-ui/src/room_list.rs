//! The room list beside the conversation, and the phone layout's Chats pane (T446).
//!
//! Owns: which rooms are listed, in which order and under which heading, the buttons that narrow the list, and drawing
//! it. `ui_model::RoomList` holds the rooms and the person's settings; `lib.rs` draws the panel around the list. The
//! keys that go from room to room (`go_to.rs`) follow the same list.

use egui::{Button, RichText, ScrollArea, Ui, vec2};

use crewcraft_ui_model::RoomRow;

use super::{Window, live_label, room_button, room_label, visible_rooms};

/// What the list is narrowed to. It is this window's, not saved, and stays until another is chosen or the person signs
/// out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Show {
    #[default]
    All,
    /// With messages nobody read here yet, muted rooms too.
    Unread,
    /// Direct messages and notes to self.
    Direct,
    /// Everything that is no direct message.
    Rooms,
}

impl Show {
    pub(crate) const ALL: [Self; 4] = [Self::All, Self::Unread, Self::Direct, Self::Rooms];

    /// What its button says, and its name, which begins with that.
    fn button(self) -> (&'static str, &'static str) {
        match self {
            Self::All => ("All", "All rooms and direct messages"),
            Self::Unread => ("Unread", "Unread only"),
            Self::Direct => ("Direct", "Direct messages only"),
            Self::Rooms => ("Rooms", "Rooms only, no direct messages"),
        }
    }
}

/// The rooms in the order the window lists them.
pub(crate) struct Listed {
    pub(crate) rooms: Vec<RoomRow>,
    /// Imported rooms nobody writes in any more (T350d2).
    pub(crate) archive: Vec<RoomRow>,
    /// Rooms the person hid, when what they typed finds them (T346).
    hidden: Vec<RoomRow>,
}

impl Window {
    pub(crate) fn listed_rooms(&self, narrow: bool) -> Listed {
        // The phone layout has no box to type a room's name in.
        let typed = if narrow { "" } else { self.room_filter.trim() };
        let shown = |row: &RoomRow| match self.show_rooms {
            Show::All => true,
            // The room being read stays where it is until the person leaves it.
            Show::Unread => row.unread > 0 || (row.selected && !narrow),
            Show::Direct => self.room_labels.contains_key(&row.name),
            Show::Rooms => !self.room_labels.contains_key(&row.name),
        };
        let mut rows = visible_rooms(self.rooms.rows(), typed);
        rows.retain(shown);
        let mut hidden = if typed.is_empty() { Vec::new() } else { visible_rooms(self.rooms.hidden_rows(), typed) };
        hidden.retain(shown);
        let (archive, rooms) = rows.into_iter().partition(|row| self.archived.contains(&row.name));
        Listed { rooms, archive, hidden }
    }

    /// List every room again, so that the one that is to be shown is among them.
    pub(crate) fn list_all_rooms(&mut self) {
        self.room_filter.clear();
        self.show_rooms = Show::All;
    }

    /// The buttons that narrow the list, and the list, each row `height` high. Returns the room chosen.
    pub(crate) fn room_list_ui(&mut self, ui: &mut Ui, height: f32, narrow: bool) -> Option<String> {
        self.show_buttons(ui, height, narrow);
        let Listed { rooms, archive, hidden } = self.listed_rooms(narrow);
        let count = rooms.len() + archive.len() + hidden.len();
        let says = match self.show_rooms {
            _ if count == 0 && !narrow && !self.room_filter.trim().is_empty() => "No room matches.".to_owned(),
            Show::Unread if count == 0 => "Nothing is unread.".to_owned(),
            Show::Direct if count == 0 => "No direct messages yet.".to_owned(),
            _ if count == 0 && narrow => "You are not in any rooms yet.".to_owned(),
            _ if count == 0 => "No rooms yet.".to_owned(),
            Show::All => String::new(),
            _ => format!("{count} of {} shown", self.rooms.rows().len()),
        };
        if !says.is_empty() {
            live_label(ui, "crewcraft-rooms-shown", RichText::new(says).weak());
        }
        let mut open = None;
        ScrollArea::vertical().id_salt("rooms").auto_shrink(false).show(ui, |ui| {
            for row in rooms {
                let settings = self.rooms.settings(&row.name);
                let text = self.lobby_room_label(&row.name, room_label(&row, settings, self.shows_unsent(&row, narrow)));
                let strong = !narrow && row.unread > 0 && !settings.muted;
                let text = if strong { RichText::new(text).strong() } else { RichText::new(text) };
                self.room_row(ui, height, row, text, &mut open);
            }
            if !archive.is_empty() {
                ui.add_space(10.0);
                ui.strong("Archive");
                for row in archive {
                    let text = RichText::new(&row.label);
                    self.room_row(ui, height, row, text, &mut open);
                }
            }
            if !hidden.is_empty() {
                ui.add_space(10.0);
                ui.strong("Hidden");
                for row in hidden {
                    let text = room_label(&row, self.rooms.settings(&row.name), self.shows_unsent(&row, narrow));
                    self.room_row(ui, height, row, RichText::new(text), &mut open);
                }
            }
        });
        // Focus for a room that is not listed now goes to the button that says what is.
        let unlisted = self.focus_room.take_if(|room| self.rooms.rows().iter().any(|row| row.name == *room));
        if unlisted.is_some() {
            self.focus_shown = true;
            ui.ctx().request_repaint();
        }
        open
    }

    fn room_row(&mut self, ui: &mut Ui, height: f32, row: RoomRow, text: RichText, open: &mut Option<String>) {
        let response = room_button(ui, height, &row, text);
        if self.focus_room.as_deref() == Some(row.name.as_str()) {
            response.request_focus();
            self.focus_room = None;
        }
        if response.clicked() {
            *open = Some(row.name);
        }
    }

    /// Whether the row says that something in the room is not sent. The room being written in shows that itself.
    fn shows_unsent(&self, row: &RoomRow, narrow: bool) -> bool {
        (narrow || !row.selected) && self.has_unsent(&row.name)
    }

    fn show_buttons(&mut self, ui: &mut Ui, height: f32, narrow: bool) {
        ui.horizontal_wrapped(|ui| {
            if !narrow {
                // Four in one row of the panel as wide as it is at first.
                ui.spacing_mut().item_spacing.x = 2.0;
                ui.spacing_mut().button_padding.x = 5.0;
            }
            let share = (ui.available_width() - 3.0 * ui.spacing().item_spacing.x) / 4.0;
            for show in Show::ALL {
                let (text, name) = show.button();
                let button = Button::selectable(self.show_rooms == show, text);
                let button = if narrow { ui.add_sized([share, height], button) } else { ui.add(button.min_size(vec2(0.0, height))) };
                ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(name));
                if button.clicked() {
                    self.show_rooms = show;
                }
                if self.show_rooms == show && std::mem::take(&mut self.focus_shown) {
                    button.request_focus();
                }
            }
        });
    }
}
