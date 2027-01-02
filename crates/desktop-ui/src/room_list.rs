//! The room list beside the conversation, and the phone layout's Chats pane (T446).
//!
//! Owns: which rooms are listed, in which order and under which heading (a person's own section or a team), the buttons that narrow the list, and drawing
//! it. `ui_model::RoomList` holds the rooms and the person's settings; `lib.rs` draws the panel around the list. The
//! keys that go from room to room (`go_to.rs`) follow the same list.

use egui::{Button, Response, RichText, ScrollArea, Ui, vec2};

use crewcraft_proto::teams::ChannelKind;
use crewcraft_ui_model::RoomRow;

use super::new_room::part;
use super::section_drag::Part;
use super::teams::leads;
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

/// Rooms that are listed together, under their heading if they have one.
pub(crate) struct Group {
    heading: Option<String>,
    part: Part,
    pub(crate) folded: bool,
    /// It ends with the button that adds a channel.
    adds: bool,
    pub(crate) rooms: Vec<RoomRow>,
}

/// The rooms in the order the window lists them.
pub(crate) struct Listed {
    /// The pinned rooms, the person's sections in their order (T447), the teams with their channels (T534), the other rooms, and the archive: imported rooms
    /// nobody writes in any more (T350d2).
    pub(crate) groups: Vec<Group>,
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
        let of = |part, heading: Option<&str>, rooms| Group { heading: heading.map(str::to_owned), part, folded: false, adds: false, rooms };
        let (pinned, mut rows): (Vec<_>, Vec<_>) = rows.into_iter().partition(|row| self.rooms.settings(&row.name).pinned);
        let mut groups = vec![of(Part::Pinned, None, pinned)];
        // What was looked for is listed wherever it is, without the sections that have none of it.
        let everything = typed.is_empty() && self.show_rooms == Show::All;
        for section in &self.sections.list {
            let place = |row: &RoomRow| section.rooms.iter().position(|room| *room == row.name);
            let mut rooms: Vec<_> = rows.extract_if(.., |row| place(row).is_some()).collect();
            rooms.sort_by_key(place);
            if everything || !rooms.is_empty() {
                let folded = everything && self.sections.folded.contains(&section.name);
                groups.push(Group { heading: Some(section.name.clone()), part: Part::Section(section.name.clone()), folded, adds: false, rooms });
            }
        }
        let (archive, mut others): (Vec<_>, Vec<_>) = rows.into_iter().partition(|row| self.archived.contains(&row.name));
        for team in &self.teams.list {
            // In the order the server gives them: General first.
            let place = |row: &RoomRow| team.channels.iter().position(|(room, _)| *room == row.name);
            let mut rooms: Vec<_> = others.extract_if(.., |row| place(row).is_some()).collect();
            rooms.sort_by_key(place);
            for row in &mut rooms {
                // The team's name is above it.
                row.label = self.details.name(&row.name).unwrap_or(&row.name).to_owned();
                if self.teams.kind(&row.name) == Some(ChannelKind::Private) {
                    row.label.push_str(" (private)");
                } else if self.sharing.is_shared(&row.name) {
                    row.label.push_str(" (shared)");
                }
            }
            let folded = everything && self.teams.folded.contains(&team.team);
            let adds = everything && !folded && leads(team);
            groups.push(Group { heading: Some(team.name.clone()), part: Part::Team(team.team.clone()), folded, adds, rooms });
        }
        groups.push(of(Part::Others, (groups.len() > 1).then_some("Other rooms"), others));
        groups.push(of(Part::Archive, Some("Archive"), archive));
        // Also without rooms while there is one to put there with the mouse (T515).
        let kept = |part: &Part| matches!(part, Part::Section(_)) || (*part == Part::Others && self.drags_out());
        groups.retain(|group| kept(&group.part) || !group.rooms.is_empty());
        Listed { groups, hidden }
    }

    /// List every room again, so that the one that is to be shown is among them.
    pub(crate) fn list_all_rooms(&mut self) {
        self.room_filter.clear();
        self.show_rooms = Show::All;
    }

    /// The buttons that narrow the list, and the list, each row `height` high. Returns the room chosen.
    pub(crate) fn room_list_ui(&mut self, ui: &mut Ui, height: f32, narrow: bool) -> Option<String> {
        self.show_buttons(ui, height, narrow);
        // A room that gets the focus is listed.
        if let Some(room) = self.focus_room.clone() {
            self.unfold(&room.clone());
        }
        let Listed { groups, hidden } = self.listed_rooms(narrow);
        let count = groups.iter().map(|group| group.rooms.len()).sum::<usize>() + hidden.len();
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
            self.drag_begins();
            for group in groups {
                if matches!(group.part, Part::Section(_) | Part::Team(_)) {
                    let heading = self.section_heading(ui, height, &group);
                    self.drag_line(ui, &heading, narrow, group.part.clone(), None);
                } else if let Some(heading) = &group.heading {
                    ui.add_space(10.0);
                    let heading = ui.strong(heading);
                    self.drag_line(ui, &heading, narrow, group.part.clone(), None);
                }
                let team = group.heading.as_deref().filter(|_| matches!(group.part, Part::Team(_)));
                for row in group.rooms.into_iter().filter(|_| !group.folded) {
                    let settings = self.rooms.settings(&row.name);
                    let text = self.lobby_room_label(&row.name, room_label(&row, settings, self.shows_unsent(&row, narrow)));
                    let strong = !narrow && row.unread > 0 && !settings.muted;
                    let text = if strong { RichText::new(text).strong() } else { RichText::new(text) };
                    let name = row.name.clone();
                    let row = self.room_row(ui, height, row, text, team, &mut open);
                    self.drag_line(ui, &row, narrow, group.part.clone(), Some(&name));
                }
                if let Part::Team(team) = group.part.clone()
                    && group.adds
                {
                    self.add_channel_button(ui, height, &team);
                }
            }
            self.drag_ui(ui);
            if !hidden.is_empty() {
                ui.add_space(10.0);
                ui.strong("Hidden");
                for row in hidden {
                    let text = room_label(&row, self.rooms.settings(&row.name), self.shows_unsent(&row, narrow));
                    self.room_row(ui, height, row, RichText::new(text), None, &mut open);
                }
            }
        });
        // Focus for a room that is not listed now goes to the button that says what is.
        let unlisted = self.focus_room.take_if(|room| self.rooms.rows().iter().any(|row| row.name == *room));
        if unlisted.is_some() | self.new_room.opener_unlisted() {
            self.focus_shown = true;
            ui.ctx().request_repaint();
        }
        open
    }

    /// The section's or the team's name, which folds its rooms away and lists them again, and how many of them are unread
    /// meanwhile.
    /// It can be dragged by that, but not by the note under it.
    fn section_heading(&mut self, ui: &mut Ui, height: f32, group: &Group) -> Response {
        let name = group.heading.as_deref().unwrap_or_default();
        let unread = group.rooms.iter().filter(|row| row.unread > 0 && !self.rooms.settings(&row.name).muted).count();
        let label = if group.folded && unread > 0 { format!("{name}, {unread} unread") } else { name.to_owned() };
        let does = if group.folded { "Show" } else { "Hide" };
        ui.add_space(6.0);
        // Two teams can have one name, and a section a team's.
        let (kind, of) = match &group.part {
            Part::Team(team) => ("team-heading", team.as_str()),
            _ => ("heading", name),
        };
        let folds = if kind == "heading" { &mut self.sections.folded } else { &mut self.teams.folded };
        let heading = part(ui, (kind, of), |ui| {
            let button = Button::new(RichText::new(&label).strong()).truncate().frame_when_inactive(false).right_text(RichText::new(does).weak());
            let button = ui.add_sized([ui.available_width(), height], button);
            ui.ctx().accesskit_node_builder(button.id, |node| {
                node.set_label(label);
                node.set_expanded(!group.folded);
            });
            if button.clicked() && !folds.remove(of) {
                folds.insert(of.to_owned());
            }
            button
        });
        if group.rooms.is_empty() {
            ui.weak("No rooms here yet");
        }
        heading
    }

    /// One room. A channel under its team shows only its own name, and says the team's too.
    fn room_row(&mut self, ui: &mut Ui, height: f32, row: RoomRow, text: RichText, team: Option<&str>, open: &mut Option<String>) -> Response {
        let state = self.shown_in(&row.name).map(|shown| shown.state);
        let away = if self.other_away(&row.name) { ", out of office" } else { "" };
        let name = state.map(|state| format!("{}, {}{away}", text.text(), super::status::state_words(state).to_lowercase()));
        let name = team.map(|team| format!("{}, in {team}", text.text())).or(name);
        let response = self.with_mark(ui, state, height, |ui| room_button(ui, height, &row, text));
        if let Some(name) = name {
            ui.ctx().accesskit_node_builder(response.id, |node| node.set_label(name));
        }
        if self.focus_room.as_deref() == Some(row.name.as_str()) {
            response.request_focus();
            self.focus_room = None;
        }
        if response.clicked() {
            *open = Some(row.name);
        }
        response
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
