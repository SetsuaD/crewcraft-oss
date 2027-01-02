//! What people may do on this server (task T656, REQUIREMENTS 2.12 "Policies"): what the window leaves out for somebody whom a
//! rule keeps from it, and the dialog where an administrator sets the rules and sees what one person may do, and why.
//!
//! Owns: `may`, the dialog, and the words for a rule, which the command line says too. Called by: `lib.rs`, `go_to`,
//! `administration` (the server's answers), and wherever the window offers what a rule can be about. The server keeps to the
//! rules whatever this window shows; it asks the server again all the time, so a change is seen within seconds.

use crewcraft_client_core::administration::AdminAct;
use crewcraft_client_core::rules::{Barred, Doing, RuleAct, RulesNow, Who};
use crewcraft_ui_model::Command;
use crewcraft_ui_model::administration::Administered;
use egui::{Align2, Button, Id, Key, Label, RichText, Ui, vec2};

use crate::{Action, PHONE_MAX_WIDTH, TOUCH_TARGET, Window, focus_if, form_field, live_label, one_line, scrolled};

/// The longest address somebody is looked up by, in characters.
const MAX_ADDRESS: usize = 320;

#[derive(Default)]
pub(crate) struct ServerRules {
    /// The server can have rules.
    pub(crate) offered: bool,
    pub(crate) open: bool,
    opener: Option<Id>,
    /// What the server was asked and has not answered yet.
    asked: Option<AdminAct>,
    /// How it is on the server; `None` before the first answer.
    now: Option<RulesNow>,
    /// The rule that is being changed.
    page: Option<Page>,
    /// The address of somebody to look up, and who was looked up with the groups they are in.
    address: String,
    about: Option<(String, Vec<String>)>,
    /// What the last change did, or why something was not done.
    says: String,
    focus_to: Option<Focus>,
}

struct Page {
    doing: Doing,
    how: How,
    chosen: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum How {
    Everybody,
    Only,
    Except,
    Nobody,
}

impl Page {
    fn of(doing: Doing, who: &Who) -> Self {
        let how = match who {
            Who::Everybody => How::Everybody,
            Who::Only(groups) if groups.is_empty() => How::Nobody,
            Who::Only(_) => How::Only,
            Who::Except(_) => How::Except,
        };
        Self { doing, how, chosen: who.groups().to_vec() }
    }

    /// The rule as it is chosen; `None` while it is about groups and none is.
    fn who(&self) -> Option<Who> {
        let chosen = || Some(self.chosen.clone()).filter(|chosen| !chosen.is_empty());
        match self.how {
            How::Everybody => Some(Who::Everybody),
            How::Nobody => Some(Who::Only(Vec::new())),
            How::Only => chosen().map(Who::Only),
            How::Except => chosen().map(Who::Except),
        }
    }
}

/// A control of the dialog that keyboard focus moves to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Change(Doing),
    /// What is chosen on the page of a rule.
    Chosen,
    Address,
    Done,
}

/// What the administrator pressed.
enum Did {
    Change(Doing),
    Save,
    Back,
    LookUp,
    Close,
}

/// What `doing` is called where an administrator sets it.
pub fn called(doing: Doing) -> &'static str {
    match doing {
        Doing::EditMessages => "Change messages they sent",
        Doing::DeleteMessages => "Delete messages they sent",
        Doing::CreateRooms => "Make rooms, teams and channels",
        Doing::UrgentMessages => "Send urgent messages",
        Doing::SendFiles => "Send files and voice messages",
        Doing::StartCalls => "Start calls and schedule meetings",
        Doing::InviteGuests => "Invite guests to meetings",
    }
}

/// Whom a rule is for, in words.
pub fn for_whom(who: &Who) -> String {
    match who {
        Who::Everybody => "everybody".to_owned(),
        Who::Only(groups) if groups.is_empty() => "nobody".to_owned(),
        Who::Only(groups) => format!("only {}", groups.join(", ")),
        Who::Except(groups) => format!("everybody except {}", groups.join(", ")),
    }
}

/// Whether somebody who is in the groups `theirs` may, by the rule `who`, and why.
pub fn why_line(who: &Who, theirs: &[String]) -> String {
    let may = who.includes(|group| theirs.iter().any(|one| one == group));
    let of_rule: Vec<&str> = who.groups().iter().filter(|group| theirs.contains(group)).map(String::as_str).collect();
    let says = if may { "Yes" } else { "No" };
    match (who, of_rule.is_empty()) {
        (Who::Everybody, _) => format!("{says}, everybody may"),
        (Who::Only(groups), _) if groups.is_empty() => format!("{says}, nobody may"),
        (_, false) => format!("{says}, because they are in {} ({})", of_rule.join(", "), for_whom(who)),
        (_, true) => format!("{says}, because they are in none of these groups ({})", for_whom(who)),
    }
}

impl ServerRules {
    fn ask(&mut self, act: RuleAct) -> Action {
        let act = AdminAct::Rules(act);
        self.asked = Some(act.clone());
        Action::Room(Command::Administer(act))
    }
}

impl Window {
    /// Whether the organization lets this person do `doing`. The server decides; this is what it said last.
    pub(crate) fn may(&self, doing: Doing) -> bool {
        !self.barred.has(doing)
    }

    /// What the organization does not let this person do, from now on. What they had begun to do goes away.
    pub(crate) fn now_barred(&mut self, barred: Barred) {
        self.barred = barred;
        if !self.may(Doing::SendFiles) {
            self.attach_path = None;
        }
        if !self.may(Doing::UrgentMessages) {
            self.marks.nothing_urgent();
        }
    }

    /// Whether this person can say what people may do here.
    pub(crate) fn sets_rules(&self) -> bool {
        self.administration.offered && self.server_rules.offered
    }

    /// The button in a phone's Account pane.
    pub(crate) fn server_rules_button(&mut self, ui: &mut Ui) {
        if self.sets_rules() {
            let button = ui.add_sized([ui.available_width(), TOUCH_TARGET], Button::new("What people may do"));
            if button.clicked() {
                self.open_server_rules(Some(button.id));
            }
        }
    }

    pub(crate) fn open_server_rules(&mut self, opener: Option<Id>) {
        let mut form = ServerRules { offered: true, open: true, opener, focus_to: Some(Focus::Done), ..ServerRules::default() };
        self.actions.push(form.ask(RuleAct::Read { person: None }));
        self.server_rules = form;
    }

    /// The server's answer about the rules. One that nobody waits for any more is not shown.
    pub(crate) fn rules_administered(&mut self, act: &AdminAct, answer: Result<Administered, String>) {
        let form = &mut self.server_rules;
        if !form.open || form.asked.as_ref() != Some(act) {
            return;
        }
        form.asked = None;
        match (act, answer) {
            (AdminAct::Rules(act), Ok(Administered::Rules(now))) => {
                match act {
                    RuleAct::Read { person: None } => form.focus_to = Some(Focus::Change(Doing::ALL[0])),
                    RuleAct::Read { person: Some(person) } => {
                        form.says = format!("This is what {person} may do.");
                        form.about = Some((person.clone(), now.theirs.clone()));
                    }
                    RuleAct::Set { doing, .. } => {
                        form.says = format!("Saved. {}: {}.", called(*doing), for_whom(&now.who(*doing)));
                        form.page = None;
                        form.focus_to = Some(Focus::Change(*doing));
                    }
                }
                form.now = Some(now);
            }
            (_, Ok(_)) => form.says = "The server's answer was not understood.".to_owned(),
            (act, Err(why)) => {
                form.says = why;
                form.focus_to = Some(match act {
                    AdminAct::Rules(RuleAct::Read { person: Some(_) }) => Focus::Address,
                    _ if form.page.is_some() => Focus::Chosen,
                    _ => Focus::Done,
                });
            }
        }
    }

    /// The dialog, over whatever the window shows. Esc goes back to the list of rules, then closes it.
    pub(crate) fn server_rules_ui(&mut self, ui: &mut Ui) {
        if !self.server_rules.open {
            return;
        }
        let form = &mut self.server_rules;
        let mut did = None;
        let screen = ui.ctx().content_rect().size();
        let id = Id::unique("crewcraft-server-rules");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(560.0));
            if screen.x < PHONE_MAX_WIDTH {
                ui.spacing_mut().interact_size.y = TOUCH_TARGET;
            }
            did = scrolled(ui, |ui| if form.page.is_some() { page_ui(ui, form) } else { list_ui(ui, form) });
        });
        if dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape)) {
            did = Some(if form.page.is_some() { Did::Back } else { Did::Close });
        }
        if let Some(did) = did {
            self.server_rules_did(did);
        }
    }

    fn server_rules_did(&mut self, did: Did) {
        let form = &mut self.server_rules;
        form.says.clear();
        let act = match did {
            Did::Close => {
                let opener = form.opener.take();
                self.server_rules = ServerRules { offered: form.offered, ..ServerRules::default() };
                return self.give_focus_back(opener);
            }
            Did::Back => {
                // What is still on its way belongs to the page that is closed.
                form.asked = None;
                form.focus_to = form.page.take().map(|page| Focus::Change(page.doing));
                return;
            }
            Did::Change(doing) => {
                form.page = form.now.as_ref().map(|now| Page::of(doing, &now.who(doing)));
                form.focus_to = Some(Focus::Chosen);
                return;
            }
            Did::LookUp => RuleAct::Read { person: Some(form.address.trim().to_owned()) },
            Did::Save => match form.page.as_ref().map(|page| (page.doing, page.who())) {
                Some((doing, Some(who))) => RuleAct::Set { doing, who },
                Some((_, None)) => {
                    form.says = "Choose at least one group.".to_owned();
                    return;
                }
                None => return,
            },
        };
        let action = form.ask(act);
        self.actions.push(action);
    }
}

fn says(ui: &mut Ui, form: &ServerRules) {
    let waits = if form.asked.is_some() { "Asking the server…" } else { "" };
    live_label(ui, "crewcraft-server-rules-says", RichText::new(if form.says.is_empty() { waits } else { &form.says }));
}

fn list_ui(ui: &mut Ui, form: &mut ServerRules) -> Option<Did> {
    let mut did = None;
    let waits = form.asked.is_some();
    ui.heading("What people may do");
    let text = "You are an administrator. Each rule is for everybody on this server, administrators too, and counts as soon as you save it. What was made or sent before stays. What you change is written to the server's audit log with your name.";
    ui.add(Label::new(text).wrap());
    ui.add_space(8.0);
    says(ui, form);
    if let Some(now) = &form.now {
        for doing in Doing::ALL {
            ui.add_space(4.0);
            ui.push_id(doing.code(), |ui| {
                ui.add(Label::new(RichText::new(called(doing)).strong()).wrap());
                ui.horizontal_wrapped(|ui| {
                    let change = ui.add_enabled(!waits, Button::new("Change"));
                    ui.ctx().accesskit_node_builder(change.id, |node| node.set_label(format!("Change: {}", called(doing))));
                    if !waits {
                        focus_if(&mut form.focus_to, Focus::Change(doing), &change);
                    }
                    if change.gained_focus() {
                        change.scroll_to_me(None);
                    }
                    if change.clicked() {
                        did = Some(Did::Change(doing));
                    }
                    ui.add(Label::new(for_whom(&now.who(doing))).wrap());
                });
            });
        }
        ui.add_space(12.0);
        ui.strong("What one person may do");
        let label = ui.label("Their address");
        let field = form_field(ui, one_line(&mut form.address).char_limit(MAX_ADDRESS)).labelled_by(label.id);
        focus_if(&mut form.focus_to, Focus::Address, &field);
        let enter = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        let ready = !waits && !form.address.trim().is_empty();
        if ui.add_enabled(ready, Button::new("Look them up")).clicked() || enter && ready {
            did = Some(Did::LookUp);
        }
        if let Some((person, theirs)) = &form.about {
            ui.add_space(4.0);
            let groups = if theirs.is_empty() { "in no group".to_owned() } else { format!("in {}", theirs.join(", ")) };
            ui.add(Label::new(format!("{person} is {groups}.")).wrap());
            for doing in Doing::ALL {
                ui.add(Label::new(format!("{}: {}.", called(doing), why_line(&now.who(doing), theirs))).wrap());
            }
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

/// The page of one rule.
fn page_ui(ui: &mut Ui, form: &mut ServerRules) -> Option<Did> {
    let waits = form.asked.is_some();
    let known = form.now.as_ref().map(|now| now.groups.clone()).unwrap_or_default();
    let page = form.page.as_mut()?;
    ui.add(Label::new(RichText::new(called(page.doing)).heading()).wrap());
    ui.add_space(4.0);
    // A group is gone with the last of its people, and its rule waits for it to come back.
    let gone: Vec<String> = page.chosen.iter().filter(|group| !known.contains(group)).cloned().collect();
    let no_groups = known.is_empty() && gone.is_empty();
    let hows = [
        (How::Everybody, "Everybody"),
        (How::Only, "Only the people of these groups"),
        (How::Except, "Everybody except the people of these groups"),
        (How::Nobody, "Nobody"),
    ];
    for (how, label) in hows.into_iter().filter(|(how, _)| !no_groups || !matches!(how, How::Only | How::Except)) {
        let radio = ui.radio_value(&mut page.how, how, label);
        if how == page.how {
            focus_if(&mut form.focus_to, Focus::Chosen, &radio);
        }
        if radio.changed() {
            form.says.clear();
        }
        if page.how == how && matches!(how, How::Only | How::Except) {
            ui.indent(("crewcraft-rule-groups", label), |ui| {
                for group in known.iter().chain(&gone) {
                    let mut is = page.chosen.contains(group);
                    let label = if known.contains(group) { group.clone() } else { format!("{group} (nobody is in it)") };
                    if ui.checkbox(&mut is, label).changed() {
                        page.chosen.retain(|other| other != group);
                        page.chosen.extend(is.then(|| group.clone()));
                    }
                }
            });
        }
    }
    if no_groups {
        ui.add(
            Label::new("There are no groups of people here yet. An administrator makes them under Groups of people, or the operator on the server.")
                .wrap(),
        );
    }
    ui.add_space(4.0);
    says(ui, form);
    let mut did = None;
    ui.horizontal_wrapped(|ui| {
        if ui.add_enabled(!waits, Button::new("Save")).clicked() {
            did = Some(Did::Save);
        }
        if ui.button("Back").clicked() {
            did = Some(Did::Back);
        }
    });
    did
}
