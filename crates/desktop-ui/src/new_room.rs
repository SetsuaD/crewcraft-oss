//! Making a group room (T317, REQUIREMENTS 2.2 "Group rooms"), a team or a channel (T534): the New room form, which
//! takes the conversation's place.
//!
//! Owns: the form's state (`NewRoom`), its drawing and its updates. Called by `lib.rs`, which draws the New room button
//! where the room list is and passes on the worker's answers. The form asks for people as an address is typed, one
//! request at a time, and never makes a room itself: it hands `Command::CreateRoom`, `CreateTeam`, `CreateTeamLike` or
//! `AddChannel` to the worker, which answers them all in the same way.
//!
//! What was typed and picked stays until the room is made or the person cancels: opening a room or another area only
//! puts the form away. Finding people (`PeopleSearch`) is shared with the Direct message form (`direct`) and the
//! Members pane (`members`).

use std::collections::BTreeSet;

use crewcraft_proto::new_room::{FoundPeople, MAX_ROOM_PEOPLE};
use crewcraft_proto::rules::Doing;
use crewcraft_proto::teams::ChannelKind;
use crewcraft_ui_model::Command;
use egui::{Button, ComboBox, Id, Key, Response, RichText, ScrollArea, Ui, UiBuilder, vec2};

use crate::{Action, MAX_SEARCH_BYTES, PhonePane, Window, focus_if, live_label};

/// The longest room name the form takes, in characters: the server's limit.
const MAX_NAME_CHARS: usize = 64;

/// What the form makes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum Making {
    #[default]
    Room,
    Team,
    /// A channel of `team`, which people call `name`.
    Channel {
        team: String,
        name: String,
    },
}

impl Making {
    fn word(&self) -> &'static str {
        match self {
            Self::Room => "room",
            Self::Team => "team",
            Self::Channel { .. } => "channel",
        }
    }
}

/// The New room form.
#[derive(Default)]
pub(crate) struct NewRoom {
    /// The server lets people make rooms.
    pub(crate) offered: bool,
    /// The form shows, unless another area covers it.
    pub(crate) open: bool,
    what: Making,
    name: String,
    /// The channel is only for the people who are added to it (T536).
    private: bool,
    /// A team can start with the channels of another (T556).
    pub(crate) likes_offered: bool,
    /// The one it starts with those of, by its short name.
    like: Option<String>,
    pub(crate) people: PeopleSearch,
    picked: BTreeSet<String>,
    /// The room was asked for and the answer has not come.
    making: bool,
    /// How many answers are still to come for rooms asked for by a form that was cancelled since. They come in order,
    /// before this form's.
    cancelled: u32,
    /// Rooms someone else just added the person to, whose first unread count is not said over it.
    added: BTreeSet<String>,
    error: Option<String>,
    focus_to: Option<Return>,
}

/// Finding people by address as it is typed, one request at a time.
#[derive(Default)]
pub(crate) struct PeopleSearch {
    /// What was typed.
    pub(crate) text: String,
    /// The last answer and the search it answers; `None` in it when the people could not be read.
    found: Option<(String, Option<FoundPeople>)>,
    /// The search that was sent and not answered yet.
    asked: Option<String>,
}

impl PeopleSearch {
    /// The connection is new: what was asked over the last one is not answered any more, and people may have changed.
    fn reconnected(&mut self) {
        self.asked = None;
        self.found = None;
    }

    /// Look again for what is typed: people may have changed since.
    pub(crate) fn ask_again(&mut self) {
        self.found = None;
    }

    /// Nothing typed, on the same connection.
    pub(crate) fn cleared(self) -> Self {
        Self { asked: self.asked, ..Self::default() }
    }

    fn answered(&mut self, query: &str, found: Option<FoundPeople>) {
        if self.asked.as_deref() == Some(query) {
            self.asked = None;
        }
        self.found = Some((query.to_owned(), found));
    }

    /// The request for what is typed now, when it is not known and nothing is being asked.
    pub(crate) fn ask(&mut self) -> Option<Command> {
        if self.asked.is_some() || self.matches().is_some() {
            return None;
        }
        let query = self.search().to_owned();
        self.asked = Some(query.clone());
        Some(Command::FindPeople { query })
    }

    /// What was typed, without the space around it.
    fn search(&self) -> &str {
        self.text.trim()
    }

    /// What the search found, once it is about what is typed now.
    fn matches(&self) -> Option<&Option<FoundPeople>> {
        self.found.as_ref().filter(|(query, _)| query == self.search()).map(|(_, found)| found)
    }

    /// The people it found.
    pub(crate) fn found(&self) -> Vec<String> {
        self.matches().and_then(Option::as_ref).map(|found| found.people.clone()).unwrap_or_default()
    }

    /// The line under the search: how many people it found.
    pub(crate) fn describe(&self) -> String {
        match self.matches() {
            None => "Looking for people...".to_owned(),
            Some(None) => "The people here could not be loaded. Change the search to try again.".to_owned(),
            Some(Some(found)) => match (found.people.len(), found.more) {
                (0, _) if self.search().is_empty() => "Nobody else has an account here yet.".to_owned(),
                (0, _) => "Nobody matches.".to_owned(),
                (1, false) => "1 person found.".to_owned(),
                (count, false) => format!("{count} people found."),
                (count, true) => format!("The first {count} people. Type more of an address to find others."),
            },
        }
    }
}

/// Draw part of the form with ids of its own, so a list that grows or shrinks above it does not move keyboard focus to
/// another control.
pub(crate) fn part<R>(ui: &mut Ui, name: (&str, &str), draw: impl FnOnce(&mut Ui) -> R) -> R {
    ui.scope_builder(UiBuilder::new().scope_id(Id::unique(("crewcraft-new-room", name))), draw).inner
}

/// A control of the form that keyboard focus moves to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Return {
    /// The button that opens the form for this.
    Open(Making),
    Name,
    /// The list of teams whose channels a new one can start with.
    Like,
    Find,
    Create,
}

impl NewRoom {
    /// The connection is new: what was asked over the last one is not answered any more, and people may have changed.
    pub(crate) fn reconnected(&mut self) {
        self.people.reconnected();
        self.added.clear();
    }

    /// Whether the person was just told they are in `room`, so its first unread count need not be said too.
    pub(crate) fn just_added(&mut self, room: &str) -> bool {
        self.added.remove(room)
    }

    /// An empty form, put away, on the same connection.
    fn cleared(&mut self) -> Self {
        let NewRoom { offered, likes_offered, people, cancelled, added, .. } = std::mem::take(self);
        Self { offered, likes_offered, people: people.cleared(), cancelled, added, ..Self::default() }
    }

    /// Whether the form is open to make `what`.
    pub(crate) fn makes(&self, what: &Making) -> bool {
        self.open && self.what == *what
    }

    /// Without teams on the server, a form for one is put away.
    pub(crate) fn teams_offered(&mut self, offered: bool) {
        self.open &= offered || self.what == Making::Room;
    }

    /// The button that opens the form for `what` was drawn.
    pub(crate) fn focus_opener(&mut self, what: &Making, button: &Response) {
        focus_if(&mut self.focus_to, Return::Open(what.clone()), button);
    }

    /// The button for a channel that focus was to go back to is not listed now. Whether there was one.
    pub(crate) fn opener_unlisted(&mut self) -> bool {
        self.focus_to.take_if(|to| matches!(to, Return::Open(Making::Channel { .. }))).is_some()
    }

    /// Forget what was typed. A room already asked for is still made: it joins the list without being opened.
    fn forget(&mut self) {
        let making = self.making;
        *self = self.cleared();
        self.cancelled += u32::from(making);
    }

    /// What came of asking, and the buttons at the end: whether Create was pressed, and Cancel.
    fn buttons_ui(&mut self, ui: &mut Ui) -> (bool, bool) {
        let word = self.what.word();
        ui.add_space(8.0);
        if let Some(error) = &self.error {
            live_label(ui, "crewcraft-new-room-error", RichText::new(error).color(ui.visuals().warn_fg_color));
        }
        if self.making {
            live_label(ui, "crewcraft-new-room-making", RichText::new(format!("Making the {word}...")));
        }
        part(ui, ("buttons", ""), |ui| {
            ui.horizontal_wrapped(|ui| {
                let button = ui.add_enabled(!self.making && !self.name.trim().is_empty(), Button::new(format!("Create {word}")));
                focus_if(&mut self.focus_to, Return::Create, &button);
                (button.clicked(), ui.button("Cancel").clicked())
            })
            .inner
        })
    }

    /// Whether the answer that came is for a form that was cancelled.
    fn answers_cancelled(&mut self) -> bool {
        let answers = self.cancelled > 0;
        self.cancelled = self.cancelled.saturating_sub(1);
        answers
    }
}

impl Window {
    /// The button that opens the form, `height` high, when the server lets people make rooms.
    pub(crate) fn new_room_button(&mut self, ui: &mut Ui, height: f32) {
        if !self.new_room.offered || !self.may(Doing::CreateRooms) {
            return;
        }
        self.form_button(ui, height, "New room", Making::Room);
    }

    pub(crate) fn form_button(&mut self, ui: &mut Ui, height: f32, text: &str, what: Making) {
        let open = self.new_room.makes(&what);
        let button = ui.add_sized([ui.available_width(), height], Button::selectable(open, text));
        self.new_room.focus_opener(&what, &button);
        if button.clicked() && !open {
            self.open_form(what);
        }
    }

    /// Open the form for `what`. A room and a team take the same name and people, so those stay from one to the other.
    pub(crate) fn open_form(&mut self, what: Making) {
        self.put_forms_away();
        let form = &mut self.new_room;
        let channel = |what: &Making| matches!(what, Making::Channel { .. });
        if form.what != what && (form.making || channel(&form.what) || channel(&what)) {
            form.forget();
        }
        if form.what != what {
            // It was about the other.
            form.error = None;
            form.what = what;
        }
        form.open = true;
        self.new_room.people.ask_again();
        self.new_room.focus_to = Some(Return::Name);
    }

    /// Put the form away and forget what was typed, with focus back on the button that opened it.
    pub(crate) fn cancel_new_room(&mut self) {
        let opener = Return::Open(self.new_room.what.clone());
        self.new_room.forget();
        self.new_room.focus_to = Some(opener);
    }

    pub(crate) fn found_people(&mut self, query: String, found: Option<FoundPeople>) {
        // A service can be written to, and nobody can put it in a room (T552).
        let mut people = found.clone();
        if let Some(found) = people.as_mut() {
            found.people.retain(|address| crewcraft_proto::service::name_of(address).is_none());
        }
        self.new_room.people.answered(&query, people.clone());
        self.members.people.answered(&query, people.clone());
        self.ring_in.people.answered(&query, people);
        self.direct.people.answered(&query, found);
    }

    /// The connection is new, for the forms and the Members pane.
    pub(crate) fn forms_reconnected(&mut self) {
        self.new_room.reconnected();
        self.members.people.reconnected();
        self.direct.people.reconnected();
        self.ring_in.people.reconnected();
    }

    /// Whether a form that is `open` is what the person is looking at, not behind another area.
    pub(crate) fn form_shows(&self, open: bool) -> bool {
        let covered = self.activity_filter.is_some()
            || self.calendar.open
            || self.saved_view
            || self.files_view.is_some()
            || self.calls_page.open
            || self.find.open;
        open && !covered && self.phone_pane != PhonePane::Account
    }

    /// The room was made: list it, and open it if the person is still waiting for it.
    pub(crate) fn room_made(&mut self, room: &str) {
        self.list_room(room);
        if !self.new_room.answers_cancelled() {
            let waiting = self.form_shows(self.new_room.open);
            self.new_room = self.new_room.cleared();
            if waiting {
                self.unfold(room);
                self.list_all_rooms();
                self.results = None;
                self.open_room(room, true);
                self.phone_pane = PhonePane::Conversation;
                self.focus_room = Some(room.to_owned());
            }
        }
        self.announce(match (self.teams.kind(room), self.teams.of(room)) {
            (Some(ChannelKind::General), Some(team)) => format!("Made the team {}.", team.name),
            (Some(ChannelKind::Whole), _) => format!("Made the channel {}.", self.label(room)),
            (Some(ChannelKind::Private), _) => format!("Made the private channel {}. Only you are in it.", self.label(room)),
            _ => format!("Made the room {}.", self.label(room)),
        });
    }

    pub(crate) fn room_not_made(&mut self, reason: String) {
        // For a form that was cancelled, or for one that signing out put away: not for the form there now.
        if self.new_room.answers_cancelled() || !std::mem::take(&mut self.new_room.making) {
            self.notice = Some(reason);
            return;
        }
        // Kept with what was typed, wherever the person is now: the room may have been made after all.
        self.new_room.error = Some(reason.clone());
        if self.form_shows(self.new_room.open) {
            self.new_room.focus_to = Some(Return::Create);
        } else {
            self.notice = Some(reason);
        }
    }

    pub(crate) fn rooms_added(&mut self, rooms: &[String]) {
        for room in rooms {
            self.list_room(room);
        }
        // Nobody is added to a direct message: it comes with what the other person wrote, which its unread count says.
        let (directs, rooms): (Vec<&String>, Vec<&String>) = rooms.iter().partition(|room| self.room_labels.contains_key(*room));
        self.new_room.added.extend(rooms.iter().map(|room| (*room).clone()));
        match (rooms.as_slice(), directs.as_slice()) {
            ([], []) => {}
            ([], [room]) => self.announce(format!("{} is in your room list now.", self.label(room))),
            ([], directs) => self.announce(format!("{} direct messages are in your room list now.", directs.len())),
            ([room], _) => self.announce(format!("You were added to {room}.")),
            (rooms, _) => self.announce(format!("You were added to {} rooms.", rooms.len())),
        }
    }

    /// List a room the person is in now, with their settings for it.
    pub(crate) fn list_room(&mut self, room: &str) {
        self.rooms.add(room);
        if let Some(settings) = self.room_settings.get(room) {
            self.rooms.set_settings(room, *settings);
        }
    }

    pub(crate) fn new_room_ui(&mut self, ui: &mut Ui) {
        // What the other layout showed is behind the form now, should the window be resized or the phone turned.
        self.phone_pane = PhonePane::Chats;
        self.files_view = None;
        let teams = &self.teams.list;
        let form = &mut self.new_room;
        // They may have left it meanwhile.
        form.like.take_if(|like| !teams.iter().any(|team| team.team == *like));
        if let Some(command) = form.people.ask() {
            self.actions.push(Action::Room(command));
        }
        // Create lost focus while it waited; a field the person went on to keeps it.
        if form.focus_to == Some(Return::Create) && ui.memory(|memory| memory.focused()).is_some() {
            form.focus_to = None;
        }
        let mut cancel = false;
        let mut create = false;
        egui::CentralPanel::default_margins().show(ui, |ui| {
            ScrollArea::vertical().id_salt("new-room").auto_shrink(false).show(ui, |ui| {
                let word = form.what.word();
                let (heading, label) = match &form.what {
                    Making::Room => ("New room".to_owned(), "Room name"),
                    Making::Team => ("New team".to_owned(), "Team name"),
                    Making::Channel { name, .. } => (format!("New channel in {name}"), "Channel name"),
                };
                ui.heading(heading);
                let label = ui.label(label);
                let name = ui.add(crate::one_line(&mut form.name).char_limit(MAX_NAME_CHARS).desired_width(320.0)).labelled_by(label.id);
                focus_if(&mut form.focus_to, Return::Name, &name);
                if let Making::Channel { name: team, .. } = &form.what {
                    if name.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter)) {
                        name.request_focus();
                    }
                    ui.add_space(8.0);
                    ui.strong("Who is in the channel");
                    ui.radio_value(&mut form.private, false, format!("Everyone in {team}"));
                    ui.radio_value(&mut form.private, true, "Only people you add");
                    ui.weak(if form.private {
                        format!("A private channel starts with only you. Then add people of {team} to it. Nobody else is told of it.")
                    } else {
                        "Whoever joins the team later will be in it too.".to_owned()
                    });
                    (create, cancel) = form.buttons_ui(ui);
                    return;
                }
                if form.what == Making::Team {
                    if form.likes_offered && !teams.is_empty() {
                        let label = ui.label("Start with the channels of");
                        let name = |like: &Option<String>| {
                            let team = teams.iter().find(|team| Some(&team.team) == like.as_ref());
                            team.map_or("No other team", |team| team.name.as_str())
                        };
                        // On a phone the list is as easy to touch as the rest of the form, and a long name stays inside the window.
                        let (width, height) = (ui.available_width().min(320.0), ui.spacing().interact_size.y);
                        let mut picked = None;
                        let list = ComboBox::from_id_salt("team-like")
                            .width(width)
                            .truncate()
                            .selected_text(name(&form.like))
                            .show_ui(ui, |ui| {
                                ui.set_max_width(width);
                                for like in std::iter::once(None).chain(teams.iter().map(|team| Some(team.team.clone()))) {
                                    let row = Button::selectable(form.like == like, name(&like)).wrap().min_size(vec2(width, height));
                                    if ui.add(row).clicked() {
                                        picked = Some(like);
                                    }
                                }
                            })
                            .response
                            .labelled_by(label.id);
                        if let Some(like) = picked {
                            form.like = like;
                            form.focus_to = Some(Return::Like);
                        }
                        focus_if(&mut form.focus_to, Return::Like, &list);
                    }
                    ui.weak(if form.like.is_some() {
                        "The new team gets channels with the same names, topics and rules for who can write. It gets no messages, files or people of that team, and none of its private channels."
                    } else {
                        "A team starts with one channel, General. You can add more channels, for the same people."
                    });
                }
                let label = ui.label("Find people by email address");
                let find =
                    ui.add(crate::one_line(&mut form.people.text).char_limit(MAX_SEARCH_BYTES).desired_width(320.0)).labelled_by(label.id);
                focus_if(&mut form.focus_to, Return::Find, &find);
                // Enter goes on to the people, and stays there: a room is only made by its button, never before the
                // people are picked.
                if (name.lost_focus() || find.lost_focus()) && ui.input(|input| input.key_pressed(Key::Enter)) {
                    find.request_focus();
                }
                live_label(ui, "crewcraft-people-found", RichText::new(form.people.describe()));
                for person in form.people.found() {
                    part(ui, ("found", &person), |ui| {
                        let mut on = form.picked.contains(&person);
                        if ui.checkbox(&mut on, &person).changed() {
                            form.error = None;
                            if !on {
                                form.picked.remove(&person);
                            } else if form.picked.len() < MAX_ROOM_PEOPLE {
                                form.picked.insert(person.clone());
                            } else {
                                form.error = Some(format!("A new {word} takes up to {MAX_ROOM_PEOPLE} people."));
                            }
                        }
                    });
                }
                ui.add_space(8.0);
                ui.strong(match form.picked.len() {
                    0 => format!("Only you will be in the {word}."),
                    1 => format!("You and 1 other person will be in the {word}:"),
                    count => format!("You and {count} other people will be in the {word}:"),
                });
                let mut removed = None;
                for person in &form.picked {
                    part(ui, ("picked", person), |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(person);
                            // Its name says whom it removes; the row already shows the address.
                            let remove = ui.button("Remove");
                            ui.ctx().accesskit_node_builder(remove.id, |node| node.set_label(format!("Remove {person}")));
                            if remove.clicked() {
                                removed = Some(person.clone());
                            }
                        });
                    });
                }
                if let Some(person) = removed {
                    form.picked.remove(&person);
                    form.error = None;
                    // The button that had focus is gone.
                    form.focus_to = Some(Return::Find);
                }
                (create, cancel) = form.buttons_ui(ui);
            });
        });
        if create {
            form.making = true;
            form.error = None;
            self.notice = None;
            let (name, people) = (form.name.trim().to_owned(), form.picked.iter().cloned().collect());
            self.actions.push(Action::Room(match &form.what {
                Making::Room => Command::CreateRoom { name, people },
                Making::Team => match form.like.clone() {
                    Some(like) => Command::CreateTeamLike { name, people, like },
                    None => Command::CreateTeam { name, people },
                },
                Making::Channel { team, .. } => Command::AddChannel { team: team.clone(), name, private: form.private },
            }));
        }
        if cancel {
            self.cancel_new_room();
        }
    }
}
