//! Small groups in the call (task T652, REQUIREMENTS 2.5): the dialog in which whoever leads the call splits it, moves people
//! and brings everybody back; and what everybody reads of the groups, with the button that leaves one's own.
//!
//! Called by `call_acts.rs` (the buttons, the line and what is said when something changes), `go_to.rs` and `lib.rs` (the
//! dialog). The server keeps the groups and the time, and the media server keeps them apart: here they are only asked for.

use std::collections::BTreeMap;

use crewcraft_client_core::call_acts::{CallAct, CallNow};
use crewcraft_client_core::call_groups::{CallGroups, MAX_GROUPS};
use egui::{Align2, Button, ComboBox, Id, Label, ScrollArea, Ui, vec2};

use crate::new_room::part;
use crate::{Window, focus_if, list_height, scrolled, touch_sized};

/// After how many minutes everybody can be brought back by itself; 0 for when somebody says so.
const TIMES: [u16; 6] = [0, 5, 10, 15, 30, 60];

#[derive(Default)]
pub(crate) struct Groups {
    pub(crate) offered: bool,
    pub(crate) open: bool,
    /// How many groups there are to be, until when, and who is in which; who is not named in none.
    count: u8,
    minutes: u16,
    plan: BTreeMap<String, u8>,
    focus: Option<()>,
    /// The dialog is closed: its button takes the focus.
    focus_button: bool,
}

impl Groups {
    pub(crate) fn clear(&mut self) {
        *self = Self { offered: self.offered, ..Self::default() };
    }

    /// Put `people` into the groups in turn.
    fn deal(&mut self, count: u8, people: &[String]) {
        self.count = count;
        self.plan = dealt(people, count).into_iter().collect();
    }
}

/// `people` in `count` groups, as even as can be.
pub fn dealt(people: &[String], count: u8) -> Vec<(String, u8)> {
    people.iter().cloned().zip((1..=count.clamp(1, MAX_GROUPS)).cycle()).collect()
}

/// What everybody in a split call reads; `called` says what a person is called.
pub fn groups_text(groups: &CallGroups, me: &str, called: &dyn Fn(&str) -> String) -> String {
    let mine = groups.of(me);
    let with: Vec<_> = groups.places.iter().filter(|(person, group)| *group == mine && person != me).map(|(person, _)| called(person)).collect();
    let place = match mine {
        0 => "The call is split into small groups, and you are in none.".to_owned(),
        mine if with.is_empty() => format!("You are alone in group {mine}."),
        mine => format!("You are in group {mine} with {}. Only this group hears and sees you.", with.join(", ")),
    };
    match groups.minutes {
        0 => place,
        1 => place + " Everybody is together again in 1 minute.",
        minutes => format!("{place} Everybody is together again in {minutes} minutes."),
    }
}

/// What is said when the groups are not as `before` any more, as far as it is about `me`.
pub fn groups_changed(before: Option<&CallGroups>, now: Option<&CallGroups>, me: &str, called: &dyn Fn(&str) -> String) -> Option<String> {
    match (before, now) {
        (Some(_), None) => Some("Everybody is together again.".to_owned()),
        (None, Some(now)) => Some(groups_text(now, me, called)),
        (Some(before), Some(now)) if before.of(me) != now.of(me) => Some(groups_text(now, me, called)),
        (Some(before), Some(now)) if before.minutes > 1 && now.minutes == 1 => Some("The small groups have 1 minute left.".to_owned()),
        _ => None,
    }
}

fn group_name(group: u8) -> String {
    if group == 0 { "In no group".to_owned() } else { format!("Group {group}") }
}

fn time_name(minutes: u16) -> String {
    if minutes == 0 { "Until I bring everybody back".to_owned() } else { format!("{minutes} minutes") }
}

impl Window {
    /// Whether the person may split the call, and move people while it is.
    pub(crate) fn can_split(&self) -> bool {
        self.groups.offered && self.leads_call()
    }

    pub(crate) fn in_group(&self) -> bool {
        self.call_news().is_some_and(|now| now.group(&self.email) != 0)
    }

    pub(crate) fn leave_group(&mut self) {
        self.call_act(CallAct::Place { person: self.email.clone(), group: 0 });
    }

    pub(crate) fn groups_button(&mut self, ui: &mut Ui, height: f32) {
        if !self.can_split() {
            return;
        }
        let button = ui.add(Button::new("Small groups").min_size(vec2(0.0, height)));
        if std::mem::take(&mut self.groups.focus_button) {
            button.request_focus();
        }
        if button.on_hover_text("Split the call into small groups, and bring everybody back").clicked() {
            self.open_groups();
        }
    }

    /// The groups of the call, for everybody in it, and the way out of one's own; `stays` takes the focus from that button.
    pub(crate) fn groups_row(&mut self, ui: &mut Ui, now: &CallNow, height: f32, stays: Option<Id>) {
        let Some(groups) = &now.groups else { return };
        let text = groups_text(groups, &self.email, &|person| self.in_call_as(person).to_owned());
        ui.add(Label::new(text).wrap());
        if self.in_group() {
            part(ui, ("call-groups", "leave"), |ui| {
                let leave = ui.add(Button::new("Leave the group").min_size(vec2(0.0, height)));
                if leave.clicked() {
                    if let Some(stays) = stays.filter(|_| leave.has_focus()) {
                        ui.memory_mut(|memory| memory.request_focus(stays));
                    }
                    self.leave_group();
                }
            });
        }
    }

    /// Everybody else in the call, guests too.
    fn to_place(&self) -> Vec<String> {
        let guests = self.in_call.as_ref().and_then(|(room, _)| self.call_guests.get(room));
        self.others_in_call().into_iter().chain(guests.into_iter().flat_map(|guests| guests.keys().cloned())).collect()
    }

    pub(crate) fn open_groups(&mut self) {
        let people = self.to_place();
        self.groups.clear();
        self.groups.deal(2, &people);
        (self.groups.open, self.groups.focus) = (true, Some(()));
        // The dialog is in the first window.
        self.call_window.raise = self.call_popped_out() == Some(true);
    }

    pub(crate) fn groups_ui(&mut self, ui: &mut Ui) {
        if !self.groups.open {
            return;
        }
        if !self.can_split() {
            return self.groups.clear();
        }
        let split = self.call_news().and_then(|now| now.groups.clone());
        let others = self.to_place();
        let people: Vec<(String, String)> = others.iter().map(|person| (person.clone(), self.in_call_as(person).to_owned())).collect();
        let people: Vec<_> = people.into_iter().chain([(self.email.clone(), "You".to_owned())]).collect();
        let form = &mut self.groups;
        let screen = ui.ctx().content_rect().size();
        let id = Id::unique("crewcraft-call-groups");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let (mut acts, mut close) = (Vec::new(), false);
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(460.0));
            touch_sized(ui);
            scrolled(ui, |ui| {
                ui.heading("Small groups");
                ui.label("The people in a group hear and see only each other. Put yourself into a group to visit it.");
                // While the call is split there is always one group more to choose, so that a new one can be made.
                let last = split.as_ref().map_or(form.count, |split| split.last().saturating_add(1).min(MAX_GROUPS));
                if split.is_none() {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(if form.count == 1 { "1 group".to_owned() } else { format!("{} groups", form.count) });
                        let fewer = ui.add_enabled(form.count > 1, Button::new("Fewer groups"));
                        let most = MAX_GROUPS.min(u8::try_from(others.len()).unwrap_or(MAX_GROUPS));
                        let more = ui.add_enabled(form.count < most, Button::new("More groups"));
                        focus_if(&mut form.focus, (), if form.count < most { &more } else { &fewer });
                        if fewer.clicked() {
                            form.deal(form.count - 1, &others);
                        } else if more.clicked() {
                            form.deal(form.count + 1, &others);
                        }
                    });
                    let label = ui.label("How long");
                    ComboBox::from_id_salt("crewcraft-groups-time")
                        .selected_text(time_name(form.minutes))
                        .show_ui(ui, |ui| {
                            touch_sized(ui);
                            for minutes in TIMES {
                                ui.selectable_value(&mut form.minutes, minutes, time_name(minutes));
                            }
                        })
                        .response
                        .labelled_by(label.id);
                }
                ScrollArea::vertical().id_salt("crewcraft-groups").max_height(list_height(ui, 260.0)).auto_shrink([false, true]).show(ui, |ui| {
                    for (person, called) in &people {
                        let is = split.as_ref().map_or_else(|| form.plan.get(person).copied().unwrap_or(0), |split| split.of(person));
                        let mut group = is;
                        part(ui, ("call-group", person), |ui| {
                            let label = ui.add(Label::new(called).truncate());
                            let choice = ComboBox::from_id_salt("group").selected_text(group_name(group)).show_ui(ui, |ui| {
                                touch_sized(ui);
                                for of in 0..=last {
                                    ui.selectable_value(&mut group, of, group_name(of));
                                }
                            });
                            let choice = choice.response.labelled_by(label.id);
                            if choice.gained_focus() {
                                choice.scroll_to_me(None);
                            }
                        });
                        if group != is && split.is_some() {
                            acts.push(CallAct::Place { person: person.clone(), group });
                        } else if group != is {
                            form.plan.insert(person.clone(), group);
                        }
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    if split.is_some() {
                        let together = ui.button("Bring everybody back");
                        focus_if(&mut form.focus, (), &together);
                        if together.clicked() {
                            acts.push(CallAct::Split { minutes: 0, places: Vec::new() });
                            close = true;
                        }
                    } else {
                        // Somebody may have left since they were put into one.
                        let there = |person: &String| people.iter().any(|(who, _)| who == person);
                        let places: Vec<_> =
                            form.plan.iter().filter(|(who, group)| **group != 0 && there(who)).map(|(who, at)| (who.clone(), *at)).collect();
                        if ui.add_enabled(!places.is_empty(), Button::new("Split the call")).clicked() {
                            acts.push(CallAct::Split { minutes: form.minutes, places });
                            close = true;
                        }
                    }
                    close |= ui.button("Close").clicked();
                });
            });
        });
        acts.into_iter().for_each(|act| self.call_act(act));
        if close || dialog.should_close() {
            self.groups.clear();
            self.groups.focus_button = true;
        }
    }
}
