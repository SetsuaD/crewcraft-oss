//! Groups of people, kept by an administrator of the server (task T657, REQUIREMENTS 2.12): which there are, who is in one, and
//! putting somebody in or taking them out.
//!
//! Owns: the dialog, and the words for a group, which the command line says too. Called by: `lib.rs`, `go_to` and
//! `administration` (the server's answers). What a group is good for is elsewhere: a message mentions it (`mentions`), and
//! rules (`server_rules`) and themes (`server_look`) can be for it. The server decides who may change one.

use crewcraft_client_core::administration::AdminAct;
use crewcraft_client_core::people_groups::{GroupAct, GroupsNow};
use crewcraft_ui_model::Command;
use crewcraft_ui_model::administration::Administered;
use egui::{Align2, Button, Id, Key, Label, RichText, Ui, vec2};

use crate::new_room::part;
use crate::{Action, PHONE_MAX_WIDTH, TOUCH_TARGET, Window, author_text, focus_if, form_field, live_label, one_line, scrolled};

/// The longest address and the longest name that can be typed, in characters.
const MAX_ADDRESS: usize = 320;
const MAX_NAME: usize = 32;

#[derive(Default)]
pub(crate) struct ServerGroups {
    /// The server lets an administrator change them from the app.
    pub(crate) offered: bool,
    pub(crate) open: bool,
    opener: Option<Id>,
    /// What the server was asked and has not answered yet.
    asked: Option<AdminAct>,
    /// All groups and how many people each has; `None` before the first answer.
    groups: Option<Vec<(String, u32)>>,
    /// The group whose people are shown, and who they are; `None` until the server said.
    page: Option<(String, Option<Vec<String>>)>,
    /// The name of a group to make, and the address of somebody to put in it or in the one that is shown.
    name: String,
    address: String,
    /// What the last change did, or why something was not done.
    says: String,
    focus_to: Option<Focus>,
}

/// A control of the dialog that keyboard focus moves to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Focus {
    Group(String),
    Name,
    Address,
    Back,
    Done,
}

/// What the administrator pressed.
enum Did {
    Open(String),
    /// Put the address that is typed in the group that is shown or named.
    PutIn,
    TakeOut(String),
    Back,
    Close,
}

pub fn people_line(people: usize) -> String {
    if people == 1 { "1 person".to_owned() } else { format!("{people} people") }
}

/// A group in one line.
pub fn group_line(group: &str, people: u32) -> String {
    format!("{group}: {}", people_line(usize::try_from(people).unwrap_or(usize::MAX)))
}

impl ServerGroups {
    fn ask(&mut self, act: GroupAct) -> Action {
        let act = AdminAct::Groups(act);
        self.asked = Some(act.clone());
        Action::Room(Command::Administer(act))
    }

    /// `people` are in `group`: show it in the list too, where a group that nobody is in is not.
    fn has(&mut self, group: &str, people: usize) {
        let groups = self.groups.get_or_insert_default();
        groups.retain(|(name, _)| name != group);
        if people > 0 {
            groups.push((group.to_owned(), u32::try_from(people).unwrap_or(u32::MAX)));
            groups.sort();
        }
    }
}

impl Window {
    /// Whether this person can change the groups of people here.
    pub(crate) fn changes_groups(&self) -> bool {
        self.administration.offered && self.server_groups.offered
    }

    /// The button in a phone's Account pane.
    pub(crate) fn server_groups_button(&mut self, ui: &mut Ui) {
        if self.changes_groups() {
            let button = ui.add_sized([ui.available_width(), TOUCH_TARGET], Button::new("Groups of people"));
            if button.clicked() {
                self.open_server_groups(Some(button.id));
            }
        }
    }

    pub(crate) fn open_server_groups(&mut self, opener: Option<Id>) {
        let mut form = ServerGroups { offered: true, open: true, opener, focus_to: Some(Focus::Done), ..ServerGroups::default() };
        self.actions.push(form.ask(GroupAct::Read { group: None }));
        self.server_groups = form;
    }

    /// The server's answer about the groups. One that nobody waits for any more is not shown.
    pub(crate) fn groups_administered(&mut self, act: &AdminAct, answer: Result<Administered, String>) {
        let form = &mut self.server_groups;
        if !form.open || form.asked.as_ref() != Some(act) {
            return;
        }
        form.asked = None;
        let now = match answer {
            Ok(Administered::Groups(now)) => now,
            other => {
                form.says = other.err().unwrap_or_else(|| "The server's answer was not understood.".to_owned());
                form.focus_to = Some(match &form.page {
                    Some((_, None)) => Focus::Back,
                    Some(_) => Focus::Address,
                    None if form.groups.is_some() => Focus::Name,
                    None => Focus::Done,
                });
                return;
            }
        };
        let (group, people) = match now {
            GroupsNow::All(groups) => {
                form.focus_to = Some(groups.first().map_or(Focus::Name, |(first, _)| Focus::Group(first.clone())));
                form.groups = Some(groups);
                return;
            }
            GroupsNow::One { group, people } => (group, people),
        };
        form.has(&group, people.len());
        form.focus_to = Some(Focus::Address);
        match act {
            AdminAct::Groups(GroupAct::PutIn { person, .. }) => {
                form.says = format!("{} is in {group} now.", author_text(person));
                form.name.clear();
                form.address.clear();
            }
            AdminAct::Groups(GroupAct::TakeOut { person, .. }) => form.says = format!("{} is not in {group} any more.", author_text(person)),
            _ => {}
        }
        if people.is_empty() {
            form.says = format!("{group} is gone: nobody is in it.");
            form.page = None;
            form.focus_to = Some(Focus::Name);
        } else {
            form.page = Some((group, Some(people)));
        }
    }

    /// The dialog, over whatever the window shows. Esc goes back to the list of groups, then closes it.
    pub(crate) fn server_groups_ui(&mut self, ui: &mut Ui) {
        if !self.server_groups.open {
            return;
        }
        let for_rules = self.sets_rules();
        let form = &mut self.server_groups;
        let mut did = None;
        let screen = ui.ctx().content_rect().size();
        let id = Id::unique("crewcraft-server-groups");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(560.0));
            if screen.x < PHONE_MAX_WIDTH {
                ui.spacing_mut().interact_size.y = TOUCH_TARGET;
            }
            did = scrolled(ui, |ui| if form.page.is_some() { page_ui(ui, form) } else { list_ui(ui, form, for_rules) });
        });
        if dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape)) {
            did = Some(if form.page.is_some() { Did::Back } else { Did::Close });
        }
        if let Some(did) = did {
            self.server_groups_did(did);
        }
    }

    fn server_groups_did(&mut self, did: Did) {
        let form = &mut self.server_groups;
        form.says.clear();
        let act = match did {
            Did::Close => {
                let opener = form.opener.take();
                self.server_groups = ServerGroups { offered: form.offered, ..ServerGroups::default() };
                return self.give_focus_back(opener);
            }
            Did::Back => {
                // What is still on its way belongs to the page that is closed.
                form.asked = None;
                form.address.clear();
                form.focus_to = form.page.take().map(|(group, _)| Focus::Group(group));
                return;
            }
            Did::Open(group) => {
                form.address.clear();
                form.focus_to = Some(Focus::Back);
                form.page = Some((group.clone(), None));
                GroupAct::Read { group: Some(group) }
            }
            Did::PutIn => {
                let named = || form.name.trim().trim_start_matches('@').to_lowercase();
                let group = form.page.as_ref().map_or_else(named, |(group, _)| group.clone());
                GroupAct::PutIn { group, person: form.address.trim().to_owned() }
            }
            Did::TakeOut(person) => match &form.page {
                Some((group, _)) => GroupAct::TakeOut { group: group.clone(), person },
                None => return,
            },
        };
        let action = form.ask(act);
        self.actions.push(action);
    }
}

fn says(ui: &mut Ui, form: &ServerGroups) {
    let waits = if form.asked.is_some() { "Asking the server…" } else { "" };
    live_label(ui, "crewcraft-server-groups-says", RichText::new(if form.says.is_empty() { waits } else { &form.says }));
}

/// The field for somebody's address. Whether Enter was pressed in it.
fn address_ui(ui: &mut Ui, form: &mut ServerGroups, label: &str) -> bool {
    let label = ui.add(Label::new(label).wrap());
    let field = form_field(ui, one_line(&mut form.address).char_limit(MAX_ADDRESS)).labelled_by(label.id);
    focus_if(&mut form.focus_to, Focus::Address, &field);
    field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter))
}

fn list_ui(ui: &mut Ui, form: &mut ServerGroups, for_rules: bool) -> Option<Did> {
    let mut did = None;
    let waits = form.asked.is_some();
    ui.heading("Groups of people");
    let rules = if for_rules { " What people may do can be for groups too." } else { "" };
    let text = format!(
        "You are an administrator. A message with @ and the name of a group mentions its people who are in the room.{rules} A group puts nobody in a room. What you change is written to the server's audit log with your name."
    );
    ui.add(Label::new(text).wrap());
    ui.add_space(4.0);
    says(ui, form);
    if let Some(groups) = &form.groups {
        if groups.is_empty() {
            ui.label("There are no groups yet.");
        }
        for (group, people) in groups {
            part(ui, ("server-group", group), |ui| {
                let button = ui.add_enabled(!waits, Button::new(group_line(group, *people)).wrap());
                if !waits {
                    focus_if(&mut form.focus_to, Focus::Group(group.clone()), &button);
                }
                if button.gained_focus() {
                    button.scroll_to_me(None);
                }
                if button.clicked() {
                    did = Some(Did::Open(group.clone()));
                }
            });
        }
        ui.add_space(12.0);
        ui.strong("Make a group");
        let label = ui.add(Label::new("Its name, such as on-call").wrap());
        let name = form_field(ui, one_line(&mut form.name).char_limit(MAX_NAME + 1)).labelled_by(label.id);
        focus_if(&mut form.focus_to, Focus::Name, &name);
        let enter = address_ui(ui, form, "The address of the first person in it");
        let ready = !waits && !form.name.trim().is_empty() && !form.address.trim().is_empty();
        if ui.add_enabled(ready, Button::new("Make the group")).clicked() || enter && ready {
            did = Some(Did::PutIn);
        }
        ui.add_space(8.0);
    }
    let done = ui.button("Done");
    focus_if(&mut form.focus_to, Focus::Done, &done);
    if done.gained_focus() {
        done.scroll_to_me(None);
    }
    if done.clicked() {
        did = Some(Did::Close);
    }
    did
}

/// The page of one group.
fn page_ui(ui: &mut Ui, form: &mut ServerGroups) -> Option<Did> {
    let mut did = None;
    let waits = form.asked.is_some();
    let (group, people) = form.page.clone()?;
    ui.add(Label::new(RichText::new(&group).heading()).wrap());
    says(ui, form);
    if let Some(people) = people {
        let enter = address_ui(ui, form, "The address of somebody to put in this group");
        let ready = !waits && !form.address.trim().is_empty();
        if ui.add_enabled(ready, Button::new("Put in the group")).clicked() || enter && ready {
            did = Some(Did::PutIn);
        }
        ui.add_space(8.0);
        ui.strong(people_line(people.len()));
        if people.len() == 1 {
            ui.add(Label::new("The group is gone when nobody is in it.").wrap());
        }
        for person in &people {
            part(ui, ("server-group-person", person), |ui| {
                let shown = author_text(person);
                ui.horizontal(|ui| {
                    let button = ui.add_enabled(!waits, Button::new("Take out"));
                    ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(format!("Take out: {shown}")));
                    if button.gained_focus() {
                        button.scroll_to_me(None);
                    }
                    if button.clicked() {
                        did = Some(Did::TakeOut(person.clone()));
                    }
                    ui.add(Label::new(&*shown).wrap());
                });
            });
        }
        ui.add_space(8.0);
    }
    ui.horizontal_wrapped(|ui| {
        let back = ui.button("Back to the groups");
        focus_if(&mut form.focus_to, Focus::Back, &back);
        if back.clicked() {
            did = Some(Did::Back);
        }
        if ui.button("Done").clicked() {
            did = Some(Did::Close);
        }
    });
    did
}
