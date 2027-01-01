//! Teams and their channels in the window (T534, REQUIREMENTS 2.2 "Teams and channels").
//!
//! Owns: the teams as the worker last listed them, which are folded in the room list, what a channel is called where no
//! team's name is above it, and the buttons that make a team or a channel. The form behind those buttons is New room's
//! (`new_room.rs`), the list is `room_list.rs`, and a team's people and name are its General channel's Members pane
//! (`members.rs`, `room_details.rs`).

use std::collections::BTreeSet;

use crewcraft_proto::members::MemberRole;
use crewcraft_proto::rules::Doing;
use crewcraft_proto::teams::{ChannelKind, Team};
use egui::{Button, RichText, Ui};

use super::Window;
use super::new_room::{Making, part};

#[derive(Default)]
pub(crate) struct Teams {
    /// The server has teams.
    pub(crate) offered: bool,
    pub(crate) list: Vec<Team>,
    /// The teams whose channels are not listed, by the team's short name. This window's, until the person signs out.
    pub(crate) folded: BTreeSet<String>,
}

impl Teams {
    /// The team `room` is a channel of.
    pub(crate) fn of(&self, room: &str) -> Option<&Team> {
        team_of(&self.list, room)
    }

    /// Which of its team's channels `room` is; `None` for a room of no team.
    pub(crate) fn kind(&self, room: &str) -> Option<ChannelKind> {
        self.of(room)?.channels.iter().find(|(channel, _)| channel == room).map(|(_, kind)| *kind)
    }
}

fn team_of<'a>(teams: &'a [Team], room: &str) -> Option<&'a Team> {
    teams.iter().find(|team| team.channels.iter().any(|(channel, _)| channel == room))
}

/// The room where the team's people are, if the person is told of it.
pub(crate) fn general(team: &Team) -> Option<&str> {
    team.channels.iter().find(|(_, kind)| *kind == ChannelKind::General).map(|(room, _)| room.as_str())
}

/// Whether the person makes channels in the team and changes its name.
pub(crate) fn leads(team: &Team) -> bool {
    team.role >= MemberRole::Admin
}

/// What `room`, which people named `name`, is called on its own: a channel has its team's name before it.
pub fn full_name(teams: &[Team], room: &str, name: &str) -> String {
    team_of(teams, room).map_or_else(|| name.to_owned(), |team| format!("{} / {name}", team.name))
}

impl Window {
    /// The teams the person is in, and whether the server has any.
    pub(crate) fn teams_listed(&mut self, offered: bool, list: Vec<Team>) {
        self.teams.offered = offered;
        self.teams.list = list;
        self.new_room.teams_offered(offered);
        self.details.teams_named(&self.teams.list);
        self.name_rooms();
    }

    /// Call each room by its name, and a channel by its team's and its own.
    pub(crate) fn name_rooms(&mut self) {
        let names = self.details.names().into_iter().map(|(room, name)| {
            let full = full_name(&self.teams.list, &room, &name);
            (room, full)
        });
        self.rooms.set_names(names.collect());
    }

    /// List the rooms of the section or the team that `room` is in.
    pub(crate) fn unfold(&mut self, room: &str) {
        self.sections.unfold(room);
        if let Some(team) = self.teams.of(room).map(|team| team.team.clone()) {
            self.teams.folded.remove(&team);
        }
    }

    /// Whether the person can add a channel to `team`: they lead it, and it is not archived (T538).
    pub(crate) fn takes_channels(&self, team: &Team) -> bool {
        self.may(Doing::CreateRooms) && leads(team) && !general(team).is_some_and(|room| self.put_away(room))
    }

    /// The button that opens the form for a team, `height` high, when the server has teams.
    pub(crate) fn new_team_button(&mut self, ui: &mut Ui, height: f32) {
        if self.teams.offered && self.may(Doing::CreateRooms) {
            self.form_button(ui, height, "New team", Making::Team);
        }
    }

    /// The button under a team's channels that opens the form for one more, for its owners and admins.
    pub(crate) fn add_channel_button(&mut self, ui: &mut Ui, height: f32, id: &str) {
        let Some(team) = self.teams.list.iter().find(|team| team.team == id && self.takes_channels(team)) else { return };
        let what = Making::Channel { team: team.team.clone(), name: team.name.clone() };
        // Its name says which team it is for; the heading above shows that.
        let label = format!("Add channel to {}", team.name);
        let button = part(ui, ("add-channel", id), |ui| {
            let text = RichText::new("Add channel").weak();
            let button = Button::selectable(self.new_room.makes(&what), text).truncate();
            let button = ui.add_sized([ui.available_width(), height], button);
            ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(label));
            button
        });
        self.new_room.focus_opener(&what, &button);
        if button.clicked() {
            self.open_form(what);
        }
    }
}
