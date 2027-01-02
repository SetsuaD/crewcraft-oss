//! Places to meet (task T648): the page of the Calendar area that books one for a meeting, and the one that lists them, on which an
//! administrator changes them.
//!
//! Owns: `Venues` (what the server told last, and both pages). Called by: `calendar` and `Window::apply`; `seats_words` and
//! `meetings_words` also by the command line. Calls: `Command::Venues`. What a page shows is what the server told last, so a place that
//! somebody else was faster to book is not shown as booked.

use std::collections::BTreeMap;

use crewcraft_client_core::venues::{Venue, VenueAnswer, VenueAsk};
use crewcraft_proto::meeting::Meeting;
use crewcraft_ui_model::Command;
use egui::{RichText, Ui};

use crate::new_room::part;
use crate::{Action, Window, dated_time, entered, live_label, one_line};

#[derive(Default)]
pub(crate) struct Venues {
    /// Whether the server has places to meet.
    offered: bool,
    /// Whether the person may change them.
    may_change: bool,
    /// All of them, by name.
    all: Vec<Venue>,
    /// Which place each meeting has, of those that were asked about.
    booked: BTreeMap<u64, u32>,
    pub(crate) page: Option<Page>,
    pub(crate) list: Option<List>,
}

/// The page that books a place for a meeting.
pub(crate) struct Page {
    meeting: Meeting,
    /// It is also about the meetings after it in its series.
    following: bool,
    /// For how many of the meetings each is free. `None` until the server has answered.
    free: Option<BTreeMap<u32, u16>>,
    /// Why the last thing asked did not work.
    says: Option<String>,
    /// Give the first button the keyboard focus: the page just opened.
    focus: bool,
}

/// The page that lists them.
#[derive(Default)]
pub(crate) struct List {
    /// The one that is being changed; `None`: a new one is written.
    changing: Option<u32>,
    name: String,
    seats: String,
    /// The one about which the page asks whether it should go.
    removing: Option<u32>,
    says: Option<String>,
    focus_to: Option<Control>,
}

/// A control of the list that the keyboard focus moves to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Control {
    Back,
    Name,
    Change(u32),
    Remove(u32),
    Keep,
}

impl List {
    fn focus_if(&mut self, control: Control, response: &egui::Response) {
        if self.focus_to == Some(control) {
            response.request_focus();
            self.focus_to = None;
        }
    }

    /// Write a new one.
    fn clear(&mut self) {
        (self.changing, self.name, self.seats) = (None, String::new(), String::new());
    }
}

impl Venues {
    pub(crate) fn offered(offered: bool) -> Self {
        Self { offered, ..Self::default() }
    }

    /// The name of the place that `meeting` has.
    pub(crate) fn of(&self, meeting: u64) -> Option<&str> {
        let venue = self.booked.get(&meeting)?;
        self.named(*venue)
    }

    fn named(&self, venue: u32) -> Option<&str> {
        self.all.iter().find(|one| one.id == venue).map(|one| one.name.as_str())
    }

    /// Whether there is one that could be booked.
    pub(crate) fn some(&self) -> bool {
        self.offered && !self.all.is_empty()
    }

    /// Whether the list is of use to the person.
    pub(crate) fn listed(&self) -> bool {
        self.some() || (self.offered && self.may_change)
    }
}

fn ask(ask: VenueAsk) -> Action {
    Action::Room(Command::Venues { ask })
}

/// `, 8 seats`; empty when nobody said how many.
pub fn seats_words(seats: u16) -> String {
    match seats {
        0 => String::new(),
        1 => ", 1 seat".to_owned(),
        _ => format!(", {seats} seats"),
    }
}

/// `3 meetings to come`
pub fn meetings_words(booked: u32) -> String {
    match booked {
        0 => "no meetings to come".to_owned(),
        1 => "1 meeting to come".to_owned(),
        _ => format!("{booked} meetings to come"),
    }
}

/// How many seats somebody wrote, and nothing for 0; `None` when it is not a number.
pub fn read_seats(text: &str) -> Option<u16> {
    let text = text.trim();
    if text.is_empty() { Some(0) } else { text.parse().ok() }
}

impl Window {
    /// Show the places for `meeting`.
    pub(crate) fn open_venues_for(&mut self, meeting: Meeting) {
        self.ask_following(meeting.id);
        self.venues.page = Some(Page { meeting, following: false, free: None, says: None, focus: true });
        self.ask_free();
    }

    /// The meetings that the page is about.
    fn venue_meetings(&self) -> Vec<u64> {
        let Some(page) = &self.venues.page else { return Vec::new() };
        let after = if page.following { self.calendar.series.those_after(page.meeting.id) } else { Vec::new() };
        [page.meeting.id].into_iter().chain(after).collect()
    }

    /// Ask which places are free for them, and which they have.
    fn ask_free(&mut self) {
        let meetings = self.venue_meetings();
        self.actions.extend([VenueAsk::List, VenueAsk::Of { meetings: meetings.clone() }, VenueAsk::Free { meetings }].map(ask));
    }

    /// Close the page: the meeting it was about.
    pub(crate) fn close_venues_for(&mut self) -> Option<u64> {
        self.venues.page.take().map(|page| page.meeting.id)
    }

    /// The server's answer to `asked`, or why there is none.
    pub(crate) fn venues_told(&mut self, asked: VenueAsk, answer: Result<VenueAnswer, String>) {
        let about = self.venue_meetings();
        let venues = &mut self.venues;
        let answer = match answer {
            Ok(answer) => answer,
            Err(why) => {
                match asked {
                    // What goes with the week is not missed by somebody who asked for the week.
                    VenueAsk::List | VenueAsk::Between { .. } => {}
                    VenueAsk::Add { .. } | VenueAsk::Change { .. } | VenueAsk::Remove { .. } if venues.list.is_some() => {
                        if let Some(list) = &mut venues.list {
                            list.says = Some(why);
                        }
                    }
                    VenueAsk::Of { .. } | VenueAsk::Book { .. } | VenueAsk::Free { .. } if venues.page.is_some() => {
                        if let Some(page) = &mut venues.page {
                            page.says = Some(why);
                        }
                        // Somebody else was faster.
                        if matches!(asked, VenueAsk::Book { .. }) {
                            self.actions.push(ask(VenueAsk::Free { meetings: about }));
                        }
                    }
                    _ => self.notice = Some(why),
                }
                return;
            }
        };
        match (asked, answer) {
            (asked, VenueAnswer::All { venues: all, may_change }) => {
                let done = match &asked {
                    VenueAsk::Add { name, .. } => Some((format!("Added {name}."), Control::Name)),
                    VenueAsk::Change { venue, name, .. } => Some((format!("Saved {name}."), Control::Change(*venue))),
                    VenueAsk::Remove { .. } => Some(("The place is removed.".to_owned(), Control::Name)),
                    _ => None,
                };
                venues.booked.retain(|_, venue| all.iter().any(|one| one.id == *venue));
                (venues.all, venues.may_change) = (all, may_change);
                if let Some(list) = &mut venues.list {
                    if let Some((says, focus)) = done {
                        list.clear();
                        (list.says, list.focus_to) = (Some(says), Some(focus));
                    }
                    list.removing = list.removing.filter(|venue| venues.all.iter().any(|one| one.id == *venue));
                }
            }
            (VenueAsk::Between { .. }, VenueAnswer::Booked(all)) => venues.booked = all.into_iter().collect(),
            (asked @ (VenueAsk::Of { .. } | VenueAsk::Book { .. }), VenueAnswer::Booked(all)) => {
                let (meetings, chosen) = match asked {
                    VenueAsk::Book { venue, meetings } => (meetings, Some(venue)),
                    VenueAsk::Of { meetings } => (meetings, None),
                    _ => return,
                };
                venues.booked.retain(|meeting, _| !meetings.contains(meeting));
                venues.booked.extend(all.iter().copied());
                let Some(chosen) = chosen else { return };
                let of = meetings.len();
                let says = match chosen.and_then(|venue| Some((venue, venues.named(venue)?))) {
                    None if of == 1 => "The meeting has no place.".to_owned(),
                    None => format!("The {of} meetings have no place."),
                    Some((_, name)) if of == 1 => format!("The meeting is in {name}."),
                    Some((venue, name)) => {
                        let have = all.iter().filter(|(_, has)| *has == venue).count();
                        let rest = if have < of { ", because it is taken at the time of the rest".to_owned() } else { String::new() };
                        format!("{have} of {of} meetings are in {name}{rest}.")
                    }
                };
                match &mut venues.page {
                    Some(page) => page.says = Some(says),
                    None => self.announcement = Some(says),
                }
            }
            (VenueAsk::Free { meetings }, VenueAnswer::Free(all)) if meetings == about => {
                if let Some(page) = &mut venues.page {
                    page.free = Some(all.into_iter().collect());
                }
            }
            _ => {}
        }
    }

    /// The page that books a place. The meeting's id when it was closed.
    pub(crate) fn venues_for_ui(&mut self, ui: &mut Ui) -> Option<u64> {
        let meetings = self.venue_meetings();
        let after = self.calendar.series.after(self.venues.page.as_ref()?.meeting.id);
        let venues = &mut self.venues;
        let page = venues.page.as_mut()?;
        let (mut close, mut acts, mut following) = (false, Vec::new(), page.following);
        ui.heading(format!("Place for {}", page.meeting.title));
        let says = page.says.as_deref().unwrap_or(if page.free.is_none() { "Reading which places are free…" } else { "" });
        live_label(ui, "crewcraft-venue", RichText::new(says));
        let when = dated_time(self.clock, page.meeting.start_ms);
        ui.label(format!("{when}, {} min, in {}", page.meeting.duration, self.rooms.label(&page.meeting.room)));
        ui.horizontal_wrapped(|ui| {
            let back = ui.button("Back to the calendar");
            if std::mem::take(&mut page.focus) {
                back.request_focus();
            }
            close = back.clicked();
        });
        part(ui, ("crewcraft-venue", "following"), |ui| {
            if after > 0 {
                ui.horizontal_wrapped(|ui| {
                    ui.radio_value(&mut following, false, "Only this meeting");
                    ui.radio_value(&mut following, true, format!("This meeting and the {after} after it"));
                });
            }
        });
        if let Some(free) = &page.free {
            ui.add_space(6.0);
            ui.label("Where do you meet?");
            let many = meetings.len();
            let has = |venue: Option<u32>| meetings.iter().all(|meeting| venues.booked.get(meeting).copied() == venue);
            if ui.radio(has(None), "No place").clicked() && !has(None) {
                acts.push(VenueAsk::Book { venue: None, meetings: meetings.clone() });
            }
            for venue in &venues.all {
                let free = usize::from(free.get(&venue.id).copied().unwrap_or_default());
                let says = match free {
                    0 => "taken".to_owned(),
                    _ if free >= many => "free".to_owned(),
                    _ => format!("free for {free} of {many}"),
                };
                let mine = has(Some(venue.id));
                let says = if mine { "booked".to_owned() } else { says };
                let label = format!("{}{}: {says}", venue.name, seats_words(venue.seats));
                part(ui, ("crewcraft-venue", &venue.id.to_string()), |ui| {
                    if ui.add_enabled(free > 0, egui::RadioButton::new(mine, label)).clicked() && !mine {
                        acts.push(VenueAsk::Book { venue: Some(venue.id), meetings: meetings.clone() });
                    }
                });
            }
            ui.label("If the meeting is moved, the place goes along when it is free then.");
        }
        let turned = std::mem::replace(&mut page.following, following) != following;
        if turned {
            (page.free, page.says) = (None, None);
        } else if !acts.is_empty() {
            page.says = None;
        }
        self.actions.extend(acts.into_iter().map(ask));
        if turned {
            self.ask_free();
        }
        if close { self.close_venues_for() } else { None }
    }

    /// Show the list.
    pub(crate) fn open_venues(&mut self) {
        self.venues.list = Some(List { focus_to: Some(Control::Back), ..List::default() });
        self.actions.push(ask(VenueAsk::List));
    }

    /// Close the innermost thing of the list: whether it was open, and whether it is closed now.
    pub(crate) fn venues_escape(&mut self) -> Option<bool> {
        let list = self.venues.list.as_mut()?;
        if let Some(venue) = list.removing.take() {
            list.focus_to = Some(Control::Remove(venue));
        } else if let Some(venue) = list.changing {
            list.clear();
            list.focus_to = Some(Control::Change(venue));
        } else {
            self.venues.list = None;
        }
        Some(self.venues.list.is_none())
    }

    /// The list. Whether it was closed.
    pub(crate) fn venues_ui(&mut self, ui: &mut Ui) -> bool {
        let venues = &mut self.venues;
        let Some(list) = venues.list.as_mut() else { return false };
        let (mut close, mut acts) = (false, Vec::new());
        ui.heading("Places to meet");
        live_label(ui, "crewcraft-venues", RichText::new(list.says.as_deref().unwrap_or_default()));
        ui.horizontal_wrapped(|ui| {
            let back = ui.button("Back to the calendar");
            list.focus_if(Control::Back, &back);
            close = back.clicked();
        });
        if venues.all.is_empty() {
            ui.label("There are none yet.");
        }
        for venue in &venues.all {
            part(ui, ("crewcraft-venues", &venue.id.to_string()), |ui| {
                ui.add_space(6.0);
                ui.label(format!("{}{}, {}", venue.name, seats_words(venue.seats), meetings_words(venue.booked)));
                if !venues.may_change {
                    return;
                }
                if list.removing == Some(venue.id) {
                    let lose = match venue.booked {
                        0 => String::new(),
                        1 => " 1 meeting to come then has no place.".to_owned(),
                        booked => format!(" {booked} meetings to come then have no place."),
                    };
                    ui.label(format!("Remove {}?{lose}", venue.name));
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Yes, remove it").clicked() {
                            acts.push(VenueAsk::Remove { venue: venue.id });
                        }
                        let keep = ui.button("Keep it");
                        list.focus_if(Control::Keep, &keep);
                        if keep.clicked() {
                            (list.removing, list.focus_to) = (None, Some(Control::Remove(venue.id)));
                        }
                    });
                    return;
                }
                ui.horizontal_wrapped(|ui| {
                    let change = ui.button(format!("Change {}", venue.name));
                    list.focus_if(Control::Change(venue.id), &change);
                    if change.clicked() {
                        let seats = if venue.seats == 0 { String::new() } else { venue.seats.to_string() };
                        (list.changing, list.name, list.seats) = (Some(venue.id), venue.name.clone(), seats);
                        (list.says, list.focus_to) = (None, Some(Control::Name));
                    }
                    let remove = ui.button(format!("Remove {}", venue.name));
                    list.focus_if(Control::Remove(venue.id), &remove);
                    if remove.clicked() {
                        (list.removing, list.says, list.focus_to) = (Some(venue.id), None, Some(Control::Keep));
                    }
                });
            });
        }
        if venues.may_change {
            part(ui, ("crewcraft-venues", "write"), |ui| {
                ui.add_space(12.0);
                let changed = list.changing.and_then(|venue| venues.all.iter().find(|one| one.id == venue));
                ui.label(RichText::new(changed.map_or("Add a place".to_owned(), |venue| format!("Change {}", venue.name))).strong());
                let label = ui.label("Name");
                let name = ui.add(one_line(&mut list.name).desired_width(crate::FORM_WIDTH)).labelled_by(label.id);
                list.focus_if(Control::Name, &name);
                let label = ui.label("Seats (if you know)");
                let seats = ui.add(one_line(&mut list.seats).desired_width(crate::FORM_WIDTH)).labelled_by(label.id);
                let typed = !list.name.trim().is_empty();
                let enter = entered(ui, &[name, seats], typed);
                // Enter takes the keyboard out of the field, where this one is corrected.
                if enter {
                    list.focus_to = Some(Control::Name);
                }
                ui.horizontal_wrapped(|ui| {
                    let word = if changed.is_some() { "Save" } else { "Add" };
                    if ui.add_enabled(typed, egui::Button::new(word)).clicked() || enter {
                        let name = list.name.trim().to_owned();
                        match (read_seats(&list.seats), changed) {
                            (None, _) => list.says = Some("Write how many seats it has as a number, or nothing.".to_owned()),
                            (Some(seats), None) => acts.push(VenueAsk::Add { name, seats }),
                            (Some(seats), Some(venue)) => acts.push(VenueAsk::Change { venue: venue.id, name, seats }),
                        }
                    }
                    if let Some(venue) = changed
                        && ui.button("Do not change it").clicked()
                    {
                        list.clear();
                        (list.says, list.focus_to) = (None, Some(Control::Change(venue.id)));
                    }
                });
            });
        }
        self.actions.extend(acts.into_iter().map(ask));
        if close {
            self.venues.list = None;
        }
        close
    }
}
