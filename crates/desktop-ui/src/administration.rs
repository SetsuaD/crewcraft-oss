//! An administrator looks after the people of the server (task T572): who there is, somebody's devices, and what lets them in.
//!
//! Owns: the dialog. The server decides what an administrator may do and writes each change to its audit log. People with a role
//! of their own are looked after on the server, so the dialog only shows them. An invitation is shown once and kept nowhere:
//! closing the dialog or going back to the list forgets it.

use crewcraft_client_core::administration::{AdminAct, Farewell, Listed, MAX_CONTAINS, Standing};
use crewcraft_client_core::devices::OwnDevice;
use crewcraft_ui_model::Command;
use crewcraft_ui_model::administration::{Administered, Invited};
use egui::{Align2, Button, Id, Key, Label, RichText, ScrollArea, TextEdit, Ui, vec2};

use crate::farewell::{Leaving, leaving_ui, lines_ui};
use crate::new_room::part;
use crate::{Action, Clock, PHONE_MAX_WIDTH, TOUCH_TARGET, Window, author_text, focus_if, live_label, qr, shown_time};

pub(crate) const MAX_ADDRESS_CHARS: usize = 254;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Focus {
    Words,
    Newcomer,
    /// This person in the list.
    Person(String),
    Back,
    /// The Remove button of the device with this number, or the one that says it again.
    Remove(u64),
    /// The button that lets the person start over, or the one that says it again.
    StartOver,
    Invite,
    Copy,
    /// The button that asks about somebody who left, the field for a colleague, and the button that does it.
    Leaves,
    Successor,
    TakeOut,
}

/// What is asked before it is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Question {
    Remove(u64),
    StartOver,
    /// They left (task T573).
    Leaves,
}

/// The person whose page is open.
struct Looking {
    who: Listed,
    /// `None` until the server listed them.
    devices: Option<Vec<OwnDevice>>,
    question: Option<Question>,
    invited: Option<Invited>,
    leaving: Leaving,
    /// What it meant that they were taken out: there is nothing more to do for them.
    gone: Option<Farewell>,
}

impl Looking {
    fn new(who: Listed) -> Self {
        Self { who, devices: None, question: None, invited: None, leaving: Leaving::default(), gone: None }
    }
}

#[derive(Default)]
pub(crate) struct Administration {
    /// Whether this person was an administrator when they signed in.
    pub(crate) offered: bool,
    pub(crate) open: bool,
    opener: Option<Id>,
    words: String,
    newcomer: String,
    /// What the server was asked and has not answered yet.
    asked: Option<AdminAct>,
    /// The part of an address the list is of; `None` before the first list.
    listed: Option<String>,
    people: Vec<Listed>,
    more: bool,
    looking: Option<Looking>,
    /// What the last change did, or why something was not done.
    says: String,
    focus_to: Option<Focus>,
}

impl Administration {
    fn ask(&mut self, act: AdminAct) -> Action {
        self.asked = Some(act.clone());
        Action::Room(Command::Administer(act))
    }

    /// Open the page of `who`.
    fn look_at(&mut self, who: Listed) -> Action {
        let person = who.address.clone();
        self.looking = Some(Looking::new(who));
        self.focus_to = Some(Focus::Back);
        self.ask(AdminAct::Devices { person })
    }

    /// The person whose page is open has `standing` and `devices` now, in the list too.
    fn is_now(&mut self, standing: Standing, devices: usize) {
        let Some(looking) = &mut self.looking else { return };
        (looking.who.standing, looking.who.devices) = (standing, u16::try_from(devices).unwrap_or(u16::MAX));
        match self.people.iter_mut().find(|one| one.address == looking.who.address) {
            Some(one) => *one = looking.who.clone(),
            // Somebody new, where the server lists them.
            None if self.listed.as_ref().is_some_and(|words| looking.who.address.contains(&words.to_lowercase())) => {
                let at = self.people.partition_point(|one| one.address < looking.who.address);
                if at < self.people.len() || !self.more {
                    self.people.insert(at, looking.who.clone());
                }
            }
            None => {}
        }
    }
}

impl Window {
    /// The button in a phone's Account pane.
    pub(crate) fn administration_button(&mut self, ui: &mut Ui) {
        if self.administration.offered {
            let button = ui.add_sized([ui.available_width(), TOUCH_TARGET], Button::new("People of this server"));
            if button.clicked() {
                self.open_administration(Some(button.id));
            }
        }
    }

    pub(crate) fn open_administration(&mut self, opener: Option<Id>) {
        let mut form = Administration { offered: self.administration.offered, open: true, opener, ..Administration::default() };
        form.focus_to = Some(Focus::Words);
        self.actions.push(form.ask(AdminAct::People { contains: String::new(), after: String::new() }));
        self.administration = form;
    }

    fn close_administration(&mut self) {
        let opener = self.administration.opener.take();
        self.administration = Administration { offered: self.administration.offered, ..Administration::default() };
        self.give_focus_back(opener);
    }

    /// The server's answer. One that nobody waits for any more is not shown.
    pub(crate) fn administered(&mut self, act: &AdminAct, answer: Result<Administered, String>) {
        if matches!(
            act,
            AdminAct::Rooms { .. } | AdminAct::RoomPeople { .. } | AdminAct::RoomMember { .. } | AdminAct::Kept { .. } | AdminAct::KeepFor { .. }
        ) {
            return self.rooms_administered(act, answer);
        }
        if matches!(act, AdminAct::Look(_)) {
            return self.look_administered(act, answer);
        }
        if matches!(act, AdminAct::Groups(_)) {
            return self.groups_administered(act, answer);
        }
        if matches!(act, AdminAct::Rules(_)) {
            return self.rules_administered(act, answer);
        }
        let form = &mut self.administration;
        if !form.open || form.asked.as_ref() != Some(act) {
            return;
        }
        form.asked = None;
        let done = match answer {
            Ok(done) => done,
            Err(why) => {
                form.says = why;
                return;
            }
        };
        match (act, done) {
            (AdminAct::People { contains, after }, Administered::People { people, more }) => {
                if after.is_empty() {
                    form.people.clear();
                    form.listed = Some(contains.clone());
                } else {
                    form.focus_to = people.first().map(|first| Focus::Person(first.address.clone()));
                }
                form.people.extend(people);
                form.more = more;
            }
            (AdminAct::Devices { .. }, Administered::Devices(devices)) => {
                let count = devices.len();
                let joined = form.looking.as_ref().is_some_and(|looking| looking.who.standing != Standing::ToCome);
                if let Some(looking) = &mut form.looking {
                    looking.devices = Some(devices);
                }
                let standing = match (joined, count) {
                    (false, 0) => Standing::ToCome,
                    (true, 0) => Standing::NoDevice,
                    _ => Standing::Active,
                };
                form.is_now(standing, count);
            }
            (AdminAct::Add { person }, Administered::Done(added)) => {
                form.newcomer.clear();
                form.says = if added == 0 {
                    format!("{person} was added already.")
                } else {
                    format!("{person} is added: others can write to them now. An invitation lets them in.")
                };
                let who = Listed { address: person.clone(), standing: Standing::ToCome, devices: 0, moderator: false, administrator: false };
                form.looking = Some(Looking { devices: Some(Vec::new()), ..Looking::new(who) });
                form.is_now(Standing::ToCome, 0);
                form.focus_to = Some(Focus::Invite);
            }
            (AdminAct::Invite { person }, Administered::Invited(invited)) => {
                form.says = format!("Here is an invitation for {person}. Any earlier one no longer works.");
                if let Some(looking) = &mut form.looking {
                    looking.invited = Some(invited);
                    if looking.who.standing == Standing::ToCome {
                        form.is_now(Standing::ToCome, 0);
                    }
                }
                form.focus_to = Some(Focus::Copy);
            }
            (AdminAct::RemoveDevice { device, .. }, Administered::Done(_)) => {
                form.says = "The device is removed. It is never let in again.".to_owned();
                if let Some(looking) = &mut form.looking {
                    let left = looking.devices.get_or_insert_default();
                    left.retain(|one| one.number != *device);
                    let left = left.len();
                    form.is_now(if left == 0 { Standing::NoDevice } else { Standing::Active }, left);
                }
                form.focus_to = Some(Focus::Back);
            }
            (AdminAct::StartOver { person }, Administered::Done(_)) => {
                form.says =
                    format!("{person} starts over: none of their devices works any more. They are not listed until you make a new invitation.");
                if let Some(looking) = &mut form.looking {
                    (looking.who.standing, looking.who.devices) = (Standing::ToCome, 0);
                    (looking.devices, looking.invited) = (Some(Vec::new()), None);
                }
                form.people.retain(|one| one.address != *person);
                form.focus_to = Some(Focus::Invite);
            }
            (AdminAct::Leaves { successor, now: false, .. }, Administered::Farewell(farewell)) => {
                form.says = "Nothing is changed yet. See what it means.".to_owned();
                if let Some(looking) = &mut form.looking {
                    looking.leaving.seen = Some((successor.clone(), farewell));
                }
                form.focus_to = Some(Focus::TakeOut);
            }
            (AdminAct::Leaves { person, now: true, .. }, Administered::Farewell(farewell)) => {
                form.says = format!("{person} is taken out.");
                if let Some(looking) = &mut form.looking {
                    (looking.question, looking.gone) = (None, Some(farewell));
                }
                form.people.retain(|one| one.address != *person);
                form.focus_to = Some(Focus::Back);
            }
            _ => form.says = "The server's answer was not understood.".to_owned(),
        }
    }

    /// The dialog, over whatever the window shows. Esc takes back a question, then goes back to the list, then closes it.
    pub(crate) fn administration_ui(&mut self, ui: &mut Ui) {
        if !self.administration.open {
            return;
        }
        let clock = self.clock;
        let form = &mut self.administration;
        let mut did = None;
        let screen = ui.ctx().content_rect().size();
        let id = Id::unique("crewcraft-administration");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(560.0));
            if screen.x < PHONE_MAX_WIDTH {
                ui.spacing_mut().interact_size.y = TOUCH_TARGET;
            }
            did = if form.looking.is_some() { person_ui(ui, form, clock, screen.y) } else { people_ui(ui, form, screen.y) };
        });
        if dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape)) {
            did = Some(match &form.looking {
                Some(Looking { question: Some(_), .. }) => Did::Keep,
                Some(_) => Did::Back,
                None => Did::Close,
            });
        }
        if let Some(did) = did {
            self.administration_did(did);
        }
    }

    fn administration_did(&mut self, did: Did) {
        let form = &mut self.administration;
        let question = |form: &mut Administration, asks: Option<Question>| {
            let Some(looking) = &mut form.looking else { return };
            let about = asks.or(looking.question);
            looking.question = asks;
            form.focus_to = about.map(|about| match about {
                Question::Remove(number) => Focus::Remove(number),
                Question::StartOver => Focus::StartOver,
                Question::Leaves if asks.is_some() => Focus::Successor,
                Question::Leaves => Focus::Leaves,
            });
            if asks.is_some() {
                looking.leaving = Leaving::default();
            }
        };
        match did {
            Did::Close => self.close_administration(),
            Did::Back => {
                // What is still on its way belongs to the page that is closed.
                form.asked = None;
                form.says.clear();
                form.focus_to = form.looking.take().map(|looking| Focus::Person(looking.who.address));
                if !matches!(&form.focus_to, Some(Focus::Person(address)) if form.people.iter().any(|one| one.address == *address)) {
                    form.focus_to = Some(Focus::Words);
                }
            }
            Did::Keep => question(form, None),
            Did::Question(asks) => question(form, Some(asks)),
            Did::List { older } => {
                let after = form.people.last().filter(|_| older).map(|one| one.address.clone()).unwrap_or_default();
                let contains = if older { form.listed.clone().unwrap_or_default() } else { form.words.trim().to_owned() };
                form.says.clear();
                let action = form.ask(AdminAct::People { contains, after });
                self.actions.push(action);
            }
            Did::Open(who) => {
                form.says.clear();
                let action = form.look_at(who);
                self.actions.push(action);
            }
            Did::Act(act) => {
                form.says.clear();
                // Somebody who left is asked about in two steps, and may have to be asked about again.
                if let Some(looking) = form.looking.as_mut().filter(|_| !matches!(act, AdminAct::Leaves { .. })) {
                    looking.question = None;
                }
                let action = form.ask(act);
                self.actions.push(action);
            }
            Did::Say(what) => form.says = what.to_owned(),
        }
    }
}

/// What the administrator pressed.
pub(crate) enum Did {
    List { older: bool },
    Open(Listed),
    Back,
    Close,
    Question(Question),
    Keep,
    Act(AdminAct),
    Say(&'static str),
}

/// How far somebody is, and their roles.
fn about(person: &Listed) -> String {
    let standing = match (person.standing, person.devices) {
        (Standing::ToCome, _) => "has not joined yet".to_owned(),
        (Standing::NoDevice, _) => "no device".to_owned(),
        (Standing::Active, 1) => "1 device".to_owned(),
        (Standing::Active, count) => format!("{count} devices"),
    };
    let administrator = if person.administrator { ", administrator" } else { "" };
    let moderator = if person.moderator { ", moderator" } else { "" };
    format!("{standing}{administrator}{moderator}")
}

fn people_ui(ui: &mut Ui, form: &mut Administration, height: f32) -> Option<Did> {
    let mut did = None;
    let waits = form.asked.is_some();
    ui.heading("People of this server");
    ui.add(Label::new("You are an administrator. What you change here is written to the server's audit log with your name.").wrap());
    ui.add_space(4.0);
    let label = ui.label("Part of an address (optional)");
    ui.horizontal(|ui| {
        let words = crate::one_line(&mut form.words).char_limit(MAX_CONTAINS / 4).desired_width((ui.available_width() - 110.0).max(80.0));
        let words = ui.add(words).labelled_by(label.id);
        focus_if(&mut form.focus_to, Focus::Words, &words);
        let enter = words.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        if ui.add_enabled(!waits, Button::new("List people")).clicked() || (enter && !waits) {
            did = Some(Did::List { older: false });
        }
    });
    let says = match (&form.listed, form.people.len()) {
        _ if !form.says.is_empty() => form.says.clone(),
        _ if waits => "Asking the server…".to_owned(),
        (None, _) => String::new(),
        (Some(_), 0) => "There is nobody with such an address.".to_owned(),
        (Some(_), 1) => "1 person.".to_owned(),
        (Some(_), count) if form.more => format!("The first {count} people, by address."),
        (Some(_), count) => format!("{count} people, by address."),
    };
    live_label(ui, "crewcraft-administration-says", RichText::new(says));
    let height = (height - 380.0).max(80.0);
    let list = ScrollArea::vertical().id_salt("administration-people").max_height(height).min_scrolled_height(height).auto_shrink([false, true]);
    list.show(ui, |ui| {
        for person in &form.people {
            part(ui, ("administration-person", &person.address), |ui| {
                let text = format!("{}: {}", author_text(&person.address), about(person));
                let button = ui.add_enabled(!waits, Button::new(text).wrap().min_size(vec2(0.0, TOUCH_TARGET)));
                focus_if(&mut form.focus_to, Focus::Person(person.address.clone()), &button);
                if button.gained_focus() {
                    button.scroll_to_me(None);
                }
                if button.clicked() {
                    did = Some(Did::Open(person.clone()));
                }
            });
        }
        if form.more {
            let more = ui.add_enabled(!waits, Button::new("Show more people").min_size(vec2(0.0, TOUCH_TARGET)));
            if more.gained_focus() {
                more.scroll_to_me(None);
            }
            if more.clicked() {
                did = Some(Did::List { older: true });
            }
        }
    });
    ui.add_space(8.0);
    let label = ui.label("Address of somebody new");
    ui.horizontal(|ui| {
        let newcomer = crate::one_line(&mut form.newcomer).char_limit(MAX_ADDRESS_CHARS).desired_width((ui.available_width() - 110.0).max(80.0));
        let newcomer = ui.add(newcomer).labelled_by(label.id);
        focus_if(&mut form.focus_to, Focus::Newcomer, &newcomer);
        let enter = newcomer.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        let address = form.newcomer.trim().to_lowercase();
        let ready = !waits && !address.is_empty();
        if ui.add_enabled(ready, Button::new("Add")).clicked() || (enter && ready) {
            did = Some(Did::Act(AdminAct::Add { person: address }));
        }
    });
    ui.add_space(4.0);
    if ui.button("Done").clicked() {
        did = Some(Did::Close);
    }
    did
}

fn person_ui(ui: &mut Ui, form: &mut Administration, clock: Option<Clock>, height: f32) -> Option<Did> {
    let mut did = None;
    let waits = form.asked.is_some();
    let Some(Looking { who, devices, question, invited, leaving, gone }) = &mut form.looking else { return None };
    let person = &who.address;
    ui.add(Label::new(RichText::new(author_text(person)).heading()).wrap());
    let mut state = if gone.is_some() { "no longer on this server".to_owned() } else { about(who) };
    if let Some(first) = state.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    ui.add(Label::new(format!("{state}.")).wrap());
    let says = if form.says.is_empty() && waits { "Asking the server…".to_owned() } else { form.says.clone() };
    live_label(ui, "crewcraft-administration-says", RichText::new(says));
    let has_role = who.administrator || who.moderator;
    let height = (height - 230.0).max(80.0);
    let list = ScrollArea::vertical().id_salt(("administration-page", person)).max_height(height).min_scrolled_height(height);
    list.auto_shrink([false, true]).show(ui, |ui| {
        if let Some(gone) = gone {
            lines_ui(ui, gone);
            return;
        }
        for device in devices.iter().flatten() {
            part(ui, ("administration-device", &device.number.to_string()), |ui| {
                let asks = *question == Some(Question::Remove(device.number));
                did = device_ui(ui, person, device, (asks, !waits && !has_role), &mut form.focus_to, clock).or(did.take());
            });
        }
        if has_role {
            ui.add(Label::new("People who are administrators or moderators are looked after with the commands on the server.").wrap());
            return;
        }
        part(ui, ("administration-invite", person), |ui| {
            if let Some(invited) = invited {
                did = invited_ui(ui, invited, &mut form.focus_to, clock).or(did.take());
            } else if ui_button(ui, "Make an invitation", !waits, &mut form.focus_to, Focus::Invite) {
                did = Some(Did::Act(AdminAct::Invite { person: person.clone() }));
            }
        });
        ui.add_space(8.0);
        part(ui, ("administration-start-over", person), |ui| {
            if *question != Some(Question::StartOver) {
                if ui_button(ui, "Let them start over…", !waits, &mut form.focus_to, Focus::StartOver) {
                    did = Some(Did::Question(Question::StartOver));
                }
                return;
            }
            let text = "Let them start over? None of their devices works any more, and how they sign in is forgotten. Their rooms and messages stay. They need a new invitation. Do this when they lost their password or authenticator, and make sure first that it is really them who asks.";
            ui.add(Label::new(text).wrap());
            ui.horizontal_wrapped(|ui| {
                if ui_button(ui, "Start over", !waits, &mut form.focus_to, Focus::StartOver) {
                    did = Some(Did::Act(AdminAct::StartOver { person: person.clone() }));
                }
                if ui.button("Keep").clicked() {
                    did = Some(Did::Keep);
                }
            });
        });
        ui.add_space(8.0);
        part(ui, ("administration-leaves", person), |ui| {
            did = leaving_ui(ui, person, leaving, (*question == Some(Question::Leaves), waits), &mut form.focus_to).or(did.take());
        });
    });
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui_button(ui, "Back to the people", true, &mut form.focus_to, Focus::Back) {
            did = Some(Did::Back);
        }
        if ui.button("Done").clicked() {
            did = Some(Did::Close);
        }
    });
    did
}

/// A button that can be given the focus. Whether it was pressed.
pub(crate) fn ui_button(ui: &mut Ui, text: &str, enabled: bool, focus_to: &mut Option<Focus>, focus: Focus) -> bool {
    let button = ui.add_enabled(enabled, Button::new(text));
    if enabled {
        focus_if(focus_to, focus, &button);
    }
    if button.gained_focus() {
        button.scroll_to_me(None);
    }
    button.clicked()
}

/// One device. `(asks, can)`: whether it is to be removed once that is said again, and whether it can be now.
fn device_ui(
    ui: &mut Ui,
    person: &str,
    device: &OwnDevice,
    (asks, can): (bool, bool),
    focus_to: &mut Option<Focus>,
    clock: Option<Clock>,
) -> Option<Did> {
    let mut did = None;
    let (name, number) = (author_text(&device.name), device.number);
    ui.add(Label::new(RichText::new(&*name).strong()).wrap());
    let state = if device.signed_in { "Signed in" } else { "Signed out" };
    ui.add(Label::new(format!("{state}. Last known use: {}. Device {number}.", shown_time(clock, device.seen_ms))).wrap());
    if asks {
        ui.add(Label::new(format!("Remove {name}? It is never let in again.")).wrap());
    }
    ui.horizontal_wrapped(|ui| {
        let mut button = |ui: &mut Ui, text: &str, focus: bool| {
            let button = ui.add_enabled(can, Button::new(text));
            ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(format!("{text}: {name}, device {number}")));
            if focus && can {
                focus_if(focus_to, Focus::Remove(number), &button);
            }
            if button.gained_focus() {
                button.scroll_to_me(None);
            }
            button.clicked()
        };
        if button(ui, "Remove", true) {
            did = Some(if asks {
                Did::Act(AdminAct::RemoveDevice { person: person.to_owned(), device: number })
            } else {
                Did::Question(Question::Remove(number))
            });
        }
        if asks && button(ui, "Keep", false) {
            did = Some(Did::Keep);
        }
    });
    ui.add_space(8.0);
    did
}

fn invited_ui(ui: &mut Ui, invited: &Invited, focus_to: &mut Option<Focus>, clock: Option<Clock>) -> Option<Did> {
    let until = shown_time(clock, invited.expires_ms);
    ui.add(
        Label::new(format!("Send them this link in a way only they can read. Whoever has it can use it, once, until {until}. It is shown only now."))
            .wrap(),
    );
    link_ui(ui, &invited.link, |button| focus_if(focus_to, Focus::Copy, button)).then_some(Did::Say("The link is copied."))
}

/// The link of an invitation: a button that copies it, which `focus` may give the keyboard, a picture for a phone's camera, and
/// the text. True when it was copied.
pub(crate) fn link_ui(ui: &mut Ui, link: &str, focus: impl FnOnce(&egui::Response)) -> bool {
    let copy = ui.button("Copy the link");
    focus(&copy);
    if copy.gained_focus() {
        copy.scroll_to_me(None);
    }
    if copy.clicked() {
        ui.ctx().copy_text(link.to_owned());
    }
    ui.label("A phone can read it with its camera:");
    qr::picture(ui, "The link as a picture for a camera", link);
    let mut shown = link;
    let field = ui.add(TextEdit::multiline(&mut shown).desired_rows(3).desired_width(f32::INFINITY));
    ui.ctx().accesskit_node_builder(field.id, |node| node.set_label("Invitation link"));
    copy.clicked()
}
