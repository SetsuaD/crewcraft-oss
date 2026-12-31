//! An administrator looks after the rooms of the server (task T574): which there are, who is in one, and what somebody may do
//! there.
//!
//! Owns: the dialog, and the words the command line says too. The server decides what an administrator may do, writes it to its
//! audit log and to the room. Nobody can be put in a room here, and nothing that is written in one is shown. `administration`
//! is the same for the people, and `server_keeping` has the page about how long messages are kept.

use crewcraft_client_core::administration::{AdminAct, ListedRoom, MAX_CONTAINS};
use crewcraft_client_core::keeping::Keep;
use crewcraft_proto::members::{MemberChange, MemberRole};
use crewcraft_ui_model::Command;
use crewcraft_ui_model::administration::Administered;
use egui::{Align2, Button, Id, Key, Label, RichText, ScrollArea, Ui, vec2};

use crate::new_room::part;
use crate::server_keeping::{Page, bad_days};
use crate::{Action, PHONE_MAX_WIDTH, TOUCH_TARGET, Window, author_text, focus_if, live_label, members};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Focus {
    Words,
    /// This room in the list.
    Room(String),
    Back,
    /// The Change button of this person.
    Change(String),
    /// The first of what can be done with them, or the answer that changes nothing.
    Choice,
    /// The button that opens the page about how long messages are kept, and that page's field and button.
    Keeping,
    Days,
    Save,
}

/// What is being done with somebody in the room.
struct Changing {
    person: String,
    /// What is asked once more before it is done.
    question: Option<MemberChange>,
}

/// The room whose page is open.
struct Looking {
    room: ListedRoom,
    /// `None` until the server listed them.
    people: Option<Vec<(String, MemberRole)>>,
    more: bool,
    changing: Option<Changing>,
}

#[derive(Default)]
pub(crate) struct ServerRooms {
    pub(crate) open: bool,
    opener: Option<Id>,
    words: String,
    /// What the server was asked and has not answered yet.
    asked: Option<AdminAct>,
    /// What the list is of; `None` before the first list.
    listed: Option<String>,
    rooms: Vec<ListedRoom>,
    more: bool,
    looking: Option<Looking>,
    /// The page about how long messages are kept, in the room that is looked at or on the whole server.
    keeping: Option<Page>,
    /// What the last change did, or why something was not done.
    says: String,
    focus_to: Option<Focus>,
}

/// What the administrator pressed.
pub(crate) enum Did {
    List {
        older: bool,
    },
    Open(ListedRoom),
    Back,
    Close,
    Change(String),
    Ask(MemberChange),
    Keep,
    Make(MemberChange),
    /// Open the page about how long messages are kept.
    Keeping,
    /// Keep them that long, or ask first what would go.
    KeepFor {
        keep: Keep,
        now: bool,
    },
    BadDays,
}

pub fn role_word(role: MemberRole) -> &'static str {
    members::role_word(role)
}

/// A room in one line: what it is called, and how it is looked after.
pub fn room_line(room: &ListedRoom) -> String {
    let people = if room.people == 1 { "1 person".to_owned() } else { format!("{} people", room.people) };
    let archived = if room.archived { ", archived" } else { "" };
    let owner = if room.owner.is_empty() { "no owner who can sign in".to_owned() } else { format!("owner {}", author_text(&room.owner)) };
    format!("{}: {people}{archived}, {owner}", author_text(&room.name))
}

/// What is so once `change` was made to `person`.
pub fn changed_line(person: &str, change: MemberChange) -> String {
    members::done(&author_text(person), change, false)
}

/// What can be done with somebody who has `role`.
fn choices(role: MemberRole) -> Vec<MemberChange> {
    let roles =
        [(MemberRole::Member, MemberChange::MakeMember), (MemberRole::Admin, MemberChange::MakeAdmin), (MemberRole::Owner, MemberChange::MakeOwner)];
    let other = roles.into_iter().filter(|(given, _)| role != MemberRole::Guest && *given != role).map(|(_, change)| change);
    other.chain([MemberChange::Remove]).collect()
}

fn choice_word(change: MemberChange) -> &'static str {
    match change {
        MemberChange::MakeMember => "Make member",
        MemberChange::MakeAdmin => "Make admin",
        MemberChange::MakeOwner => "Make owner",
        _ => "Remove from room",
    }
}

impl ServerRooms {
    fn ask(&mut self, act: AdminAct) -> Action {
        self.asked = Some(act.clone());
        Action::Room(Command::Administer(act))
    }

    /// `change` was made to `person` in the room whose page is open: show it, in the list too.
    fn is_changed(&mut self, person: &str, change: MemberChange) {
        let Some(looking) = &mut self.looking else { return };
        let people = looking.people.get_or_insert_default();
        match members::role_given(change) {
            Some(role) => people.iter_mut().filter(|(one, _)| one == person).for_each(|(_, has)| *has = role),
            None => {
                people.retain(|(one, _)| one != person);
                looking.room.people = looking.room.people.saturating_sub(1);
            }
        }
        let owns = |owner: &str| people.iter().any(|(one, role)| one == owner && *role == MemberRole::Owner);
        if !owns(&looking.room.owner) {
            looking.room.owner = people.iter().find(|(_, role)| *role == MemberRole::Owner).map(|(one, _)| one.clone()).unwrap_or_default();
        }
        looking.changing = None;
        self.focus_to = Some(if members::role_given(change).is_some() { Focus::Change(person.to_owned()) } else { Focus::Back });
        if let Some(one) = self.rooms.iter_mut().find(|one| one.room == looking.room.room) {
            *one = looking.room.clone();
        }
    }
}

impl Window {
    /// The button in a phone's Account pane.
    pub(crate) fn server_rooms_button(&mut self, ui: &mut Ui) {
        if self.administration.offered {
            let button = ui.add_sized([ui.available_width(), TOUCH_TARGET], Button::new("Rooms of this server"));
            if button.clicked() {
                self.open_server_rooms(Some(button.id));
            }
        }
    }

    pub(crate) fn open_server_rooms(&mut self, opener: Option<Id>) {
        let mut form = ServerRooms { open: true, opener, focus_to: Some(Focus::Words), ..ServerRooms::default() };
        self.actions.push(form.ask(AdminAct::Rooms { contains: String::new(), after: String::new() }));
        self.server_rooms = form;
    }

    /// The server's answer about a room. One that nobody waits for any more is not shown.
    pub(crate) fn rooms_administered(&mut self, act: &AdminAct, answer: Result<Administered, String>) {
        let form = &mut self.server_rooms;
        if !form.open || form.asked.as_ref() != Some(act) {
            return;
        }
        form.asked = None;
        match (act, answer) {
            (AdminAct::RoomMember { room, .. }, Err(why)) => {
                form.says = why;
                form.focus_to = Some(Focus::Choice);
                // Somebody else may have changed it meanwhile.
                let action = form.ask(AdminAct::RoomPeople { room: room.clone() });
                self.actions.push(action);
            }
            (AdminAct::Kept { .. } | AdminAct::KeepFor { .. }, Err(why)) => {
                form.says = why;
                form.focus_to = Some(match &mut form.keeping {
                    Some(page) if page.is_known() => {
                        page.unask();
                        Focus::Save
                    }
                    _ => Focus::Back,
                });
            }
            (_, Err(why)) => {
                form.says = why;
                form.focus_to = Some(if form.looking.is_some() { Focus::Back } else { Focus::Words });
            }
            (AdminAct::Rooms { contains, after }, Ok(Administered::Rooms { rooms, more })) => {
                if after.is_empty() {
                    form.rooms.clear();
                    form.listed = Some(contains.clone());
                } else {
                    form.focus_to = rooms.first().map(|first| Focus::Room(first.room.clone()));
                }
                form.rooms.extend(rooms);
                form.more = more;
            }
            (AdminAct::RoomPeople { .. }, Ok(Administered::RoomPeople { people, more })) => {
                let Some(looking) = &mut form.looking else { return };
                // What was asked about somebody who is out by now has nobody to be about.
                if looking.changing.take_if(|changing| !people.iter().any(|(one, _)| *one == changing.person)).is_some() {
                    form.focus_to = Some(Focus::Back);
                }
                (looking.people, looking.more) = (Some(people), more);
            }
            (AdminAct::RoomMember { person, change, .. }, Ok(Administered::Done(_))) => {
                form.says = changed_line(person, *change);
                form.is_changed(person, *change);
            }
            (AdminAct::Kept { .. }, Ok(Administered::Kept(kept))) => {
                if let Some(page) = &mut form.keeping {
                    page.is(kept);
                }
            }
            (AdminAct::KeepFor { keep, now, .. }, Ok(Administered::Kept(kept))) => {
                let Some(page) = &mut form.keeping else { return };
                if *now {
                    page.is(kept);
                    form.says = format!("Saved. {}", page.line().unwrap_or_default());
                    form.focus_to = Some(Focus::Save);
                } else if kept.older > 0 {
                    page.ask(*keep, kept);
                    form.focus_to = Some(Focus::Choice);
                } else {
                    let act = page.act(*keep, true);
                    let action = form.ask(act);
                    self.actions.push(action);
                }
            }
            _ => form.says = "The server's answer was not understood.".to_owned(),
        }
    }

    /// The dialog, over whatever the window shows. Esc takes back what is being done with somebody, then goes back to the list,
    /// then closes it.
    pub(crate) fn server_rooms_ui(&mut self, ui: &mut Ui) {
        if !self.server_rooms.open {
            return;
        }
        let says_how_long = self.details.says_how_long;
        let form = &mut self.server_rooms;
        let mut did = None;
        let screen = ui.ctx().content_rect().size();
        let id = Id::unique("crewcraft-server-rooms");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(560.0));
            if screen.x < PHONE_MAX_WIDTH {
                ui.spacing_mut().interact_size.y = TOUCH_TARGET;
            }
            did = match &mut form.keeping {
                Some(page) => crate::scrolled(ui, |ui| page.ui(ui, &form.says, form.asked.is_some(), &mut form.focus_to)),
                None if form.looking.is_some() => room_ui(ui, form, says_how_long, screen.y),
                None => rooms_ui(ui, form, says_how_long, screen.y),
            };
        });
        if dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape)) {
            did = Some(match &form.looking {
                _ if form.keeping.is_some() => {
                    if form.keeping.as_ref().is_some_and(Page::asks) {
                        Did::Keep
                    } else {
                        Did::Back
                    }
                }
                Some(Looking { changing: Some(_), .. }) => Did::Keep,
                Some(_) => Did::Back,
                None => Did::Close,
            });
        }
        if let Some(did) = did {
            self.server_rooms_did(did);
        }
    }

    fn server_rooms_did(&mut self, did: Did) {
        let form = &mut self.server_rooms;
        match did {
            Did::Close => {
                let opener = form.opener.take();
                self.server_rooms = ServerRooms::default();
                self.give_focus_back(opener);
            }
            Did::Back => {
                // What is still on its way belongs to the page that is closed.
                form.asked = None;
                form.says.clear();
                if form.keeping.take().is_some() {
                    form.focus_to = Some(Focus::Keeping);
                    return;
                }
                form.focus_to = form.looking.take().map(|looking| Focus::Room(looking.room.room));
            }
            Did::List { older } => {
                let after = form.rooms.last().filter(|_| older).map(|one| one.room.clone()).unwrap_or_default();
                let contains = if older { form.listed.clone().unwrap_or_default() } else { form.words.trim().to_owned() };
                form.says.clear();
                form.focus_to = (!older).then_some(Focus::Words);
                let action = form.ask(AdminAct::Rooms { contains, after });
                self.actions.push(action);
            }
            Did::Open(room) => {
                form.says.clear();
                form.focus_to = Some(Focus::Back);
                let act = AdminAct::RoomPeople { room: room.room.clone() };
                form.looking = Some(Looking { room, people: None, more: false, changing: None });
                let action = form.ask(act);
                self.actions.push(action);
            }
            Did::Change(person) => {
                form.says.clear();
                form.focus_to = Some(Focus::Choice);
                if let Some(looking) = &mut form.looking {
                    looking.changing = Some(Changing { person, question: None });
                }
            }
            Did::Ask(change) => {
                form.focus_to = Some(Focus::Choice);
                if let Some(changing) = form.looking.as_mut().and_then(|looking| looking.changing.as_mut()) {
                    changing.question = Some(change);
                }
            }
            Did::Keeping => {
                form.says.clear();
                form.focus_to = Some(Focus::Back);
                let page = Page::new(form.looking.as_ref().map(|looking| (looking.room.room.clone(), looking.room.name.clone())));
                let look = page.look();
                form.keeping = Some(page);
                let action = form.ask(look);
                self.actions.push(action);
            }
            Did::KeepFor { keep, now } => {
                let Some(act) = form.keeping.as_ref().map(|page| page.act(keep, now)) else { return };
                form.says.clear();
                let action = form.ask(act);
                self.actions.push(action);
            }
            Did::BadDays => {
                form.says = bad_days();
                form.focus_to = Some(Focus::Days);
            }
            Did::Keep if form.keeping.is_some() => {
                if let Some(page) = &mut form.keeping {
                    page.unask();
                }
                form.focus_to = Some(Focus::Save);
            }
            Did::Keep => {
                let changing = form.looking.as_mut().and_then(|looking| looking.changing.take());
                form.focus_to = changing.map(|changing| Focus::Change(changing.person));
            }
            Did::Make(change) => {
                let Some(Looking { room, people: Some(people), changing: Some(changing), .. }) = &form.looking else { return };
                let Some((person, seen)) = people.iter().find(|(one, _)| *one == changing.person).cloned() else { return };
                let act = AdminAct::RoomMember { room: room.room.clone(), person, change, seen };
                form.says.clear();
                let action = form.ask(act);
                self.actions.push(action);
            }
        }
    }
}

/// A button that can be given the focus and is scrolled to when it has it. Whether it was pressed.
pub(crate) fn button(ui: &mut Ui, text: &str, named: Option<&str>, enabled: bool, focus: Option<(&mut Option<Focus>, Focus)>) -> bool {
    let button = ui.add_enabled(enabled, Button::new(text).wrap());
    if let Some(named) = named {
        ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(format!("{text}: {named}")));
    }
    if let Some((focus_to, focus)) = focus.filter(|_| enabled) {
        focus_if(focus_to, focus, &button);
    }
    if button.gained_focus() {
        button.scroll_to_me(None);
    }
    button.clicked()
}

fn rooms_ui(ui: &mut Ui, form: &mut ServerRooms, says_how_long: bool, height: f32) -> Option<Did> {
    let mut did = None;
    let waits = form.asked.is_some();
    ui.heading("Rooms of this server");
    let text = "You are an administrator. You see who is in a room, and nothing that is written there. Looking and what you change are written to the server's audit log with your name.";
    ui.add(Label::new(text).wrap());
    ui.add_space(4.0);
    let label = ui.add(Label::new("Part of a room's name, or of the address of somebody in it (optional)").wrap());
    ui.horizontal(|ui| {
        let words = crate::one_line(&mut form.words).char_limit(MAX_CONTAINS / 4).desired_width((ui.available_width() - 110.0).max(80.0));
        let words = ui.add(words).labelled_by(label.id);
        focus_if(&mut form.focus_to, Focus::Words, &words);
        let enter = words.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        if ui.add_enabled(!waits, Button::new("List rooms")).clicked() || (enter && !waits) {
            did = Some(Did::List { older: false });
        }
    });
    let says = match (&form.listed, form.rooms.len()) {
        _ if !form.says.is_empty() => form.says.clone(),
        _ if waits => "Asking the server…".to_owned(),
        (None, _) => String::new(),
        (Some(_), 0) => "There is no such room. Direct messages and archives are not listed.".to_owned(),
        (Some(_), 1) => "1 room.".to_owned(),
        (Some(_), count) if form.more => format!("The first {count} rooms."),
        (Some(_), count) => format!("{count} rooms."),
    };
    live_label(ui, "crewcraft-server-rooms-says", RichText::new(says));
    let height = (height - 330.0 - if says_how_long { ui.spacing().interact_size.y } else { 0.0 }).max(80.0);
    let list = ScrollArea::vertical().id_salt("server-rooms").max_height(height).min_scrolled_height(height).auto_shrink([false, true]);
    list.show(ui, |ui| {
        for room in &form.rooms {
            part(ui, ("server-room", &room.room), |ui| {
                let button = ui.add_enabled(!waits, Button::new(room_line(room)).wrap().min_size(vec2(0.0, TOUCH_TARGET)));
                focus_if(&mut form.focus_to, Focus::Room(room.room.clone()), &button);
                if button.gained_focus() {
                    button.scroll_to_me(None);
                }
                if button.clicked() {
                    did = Some(Did::Open(room.clone()));
                }
            });
        }
        if form.more && button(ui, "Show more rooms", None, !waits, None) {
            did = Some(Did::List { older: true });
        }
    });
    ui.add_space(8.0);
    if says_how_long && button(ui, "How long messages are kept", None, !waits, Some((&mut form.focus_to, Focus::Keeping))) {
        did = Some(Did::Keeping);
    }
    if ui.button("Done").clicked() {
        did = Some(Did::Close);
    }
    did
}

fn room_ui(ui: &mut Ui, form: &mut ServerRooms, says_how_long: bool, height: f32) -> Option<Did> {
    let mut did = None;
    let waits = form.asked.is_some();
    let Some(Looking { room, people, more, changing }) = &form.looking else { return None };
    let name = author_text(&room.name);
    ui.add(Label::new(RichText::new(&*name).heading()).wrap());
    let archived = if room.archived { " It is archived." } else { "" };
    ui.add(
        Label::new(format!("Its short name is {}.{archived} The room gets a line for each change, with your name.", author_text(&room.room))).wrap(),
    );
    let says = match people {
        _ if !form.says.is_empty() => form.says.clone(),
        _ if waits => "Asking the server…".to_owned(),
        Some(people) if *more => format!("The first {} people, by address.", people.len()),
        Some(people) if people.len() == 1 => "1 person.".to_owned(),
        Some(people) => format!("{} people, by address.", people.len()),
        None => String::new(),
    };
    live_label(ui, "crewcraft-server-rooms-says", RichText::new(says));
    let height = (height - 230.0 - if says_how_long { ui.spacing().interact_size.y } else { 0.0 }).max(80.0);
    let list = ScrollArea::vertical().id_salt(("server-room-people", &room.room)).max_height(height).min_scrolled_height(height);
    list.auto_shrink([false, true]).show(ui, |ui| {
        for (person, role) in people.iter().flatten() {
            part(ui, ("server-room-person", person), |ui| {
                let changing = changing.as_ref().filter(|changing| changing.person == *person);
                did = member_ui(ui, (&name, person, *role), changing, waits, &mut form.focus_to).or(did.take());
            });
        }
    });
    ui.add_space(8.0);
    if says_how_long && button(ui, "How long messages are kept", None, !waits, Some((&mut form.focus_to, Focus::Keeping))) {
        did = Some(Did::Keeping);
    }
    ui.horizontal(|ui| {
        if button(ui, "Back to the rooms", None, true, Some((&mut form.focus_to, Focus::Back))) {
            did = Some(Did::Back);
        }
        if ui.button("Done").clicked() {
            did = Some(Did::Close);
        }
    });
    did
}

/// Somebody in the room, with what is being done with them.
fn member_ui(
    ui: &mut Ui,
    (room, person, role): (&str, &str, MemberRole),
    changing: Option<&Changing>,
    waits: bool,
    focus_to: &mut Option<Focus>,
) -> Option<Did> {
    let mut did = None;
    let shown = author_text(person);
    ui.add(Label::new(format!("{shown}: {}", role_word(role))).wrap());
    let Some(changing) = changing else {
        // Services are looked after on the server.
        if crewcraft_proto::service::name_of(person).is_none()
            && button(ui, "Change", Some(&shown), !waits, Some((focus_to, Focus::Change(person.to_owned()))))
        {
            did = Some(Did::Change(person.to_owned()));
        }
        ui.add_space(4.0);
        return did;
    };
    if let Some(change) = changing.question {
        let text = match change {
            MemberChange::MakeOwner => format!("Make {shown} an owner of {room}? They can then change everything about it and add people."),
            _ => format!("Remove {shown} from {room}? They can no longer read it. What they wrote stays."),
        };
        live_label(ui, "crewcraft-server-rooms-question", RichText::new(text));
        ui.horizontal_wrapped(|ui| {
            if button(ui, "Keep", None, true, Some((focus_to, Focus::Choice))) {
                did = Some(Did::Keep);
            }
            if button(ui, if change == MemberChange::Remove { "Remove" } else { choice_word(change) }, Some(&shown), !waits, None) {
                did = Some(Did::Make(change));
            }
        });
    } else {
        ui.horizontal_wrapped(|ui| {
            for change in choices(role) {
                if button(ui, choice_word(change), Some(&shown), !waits, Some((focus_to, Focus::Choice))) {
                    did = Some(if members::asks_first(change, false) { Did::Ask(change) } else { Did::Make(change) });
                }
            }
            if button(ui, "Keep", None, true, None) {
                did = Some(Did::Keep);
            }
        });
    }
    ui.add_space(4.0);
    did
}
