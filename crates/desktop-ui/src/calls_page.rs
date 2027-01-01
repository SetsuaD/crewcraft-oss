//! The Calls page (task T480): the calls the person had and missed, with a way to call back, and the people they write to
//! directly, to call one of them.
//!
//! Owns: the page and what it lists. Called by `lib.rs`, which draws its button and the page and passes the server's
//! answers on, and by `go_to.rs`. A call is started as the room's own buttons do it, with the room open beside it.

use std::collections::{BTreeMap, BTreeSet};

use crewcraft_client_core::call_history::PastCall;
use crewcraft_ui_model::Command;
use egui::{Button, Frame, RichText, Role, ScrollArea, Ui, WidgetInfo, vec2};

use crate::{Action, Clock, PhonePane, Return, TOUCH_TARGET, Window, live_label, shown_time};

/// What the page lists.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Show {
    #[default]
    All,
    Missed,
    People,
}

#[derive(Default)]
pub(crate) struct CallsPage {
    /// Whether the server lists calls.
    pub(crate) offered: bool,
    pub(crate) open: bool,
    show: Show,
    /// The calls read so far, by id: a newer call has a higher one.
    calls: BTreeMap<u64, PastCall>,
    /// The newest calls were read.
    read: bool,
    /// The server has calls older than these.
    older: bool,
    /// Older calls were asked for, and whether the keyboard was on the button that did.
    asked: Option<bool>,
    /// Why they could not be read.
    failed: Option<String>,
    /// The call that gets the focus: the first of the older ones that came.
    focus: Option<u64>,
}

/// What to do with a row's room.
#[derive(Clone, Copy)]
enum Pick {
    Call { video: bool },
    Join(u64),
    Open,
}

impl CallsPage {
    fn told(&mut self, missed: bool, before: u64, answer: Result<(Vec<PastCall>, bool), String>) {
        let shown = match self.show {
            Show::All => !missed,
            Show::Missed => missed,
            Show::People => false,
        };
        if !self.open || !shown {
            return;
        }
        let by_keyboard = if before == 0 { None } else { self.asked.take() };
        let (calls, more) = match answer {
            Ok(read) => read,
            Err(why) => {
                self.failed = Some(why);
                return;
            }
        };
        self.failed = None;
        if by_keyboard == Some(true) {
            self.focus = calls.first().map(|call| call.call);
        }
        // The newest calls again, after one began or ended: they join the ones read before, unless some between are missing.
        let meets = calls.last().is_none_or(|oldest| self.calls.last_key_value().is_some_and(|(newest, _)| *newest >= oldest.call));
        if before == 0 && !(self.read && (meets || !more)) {
            self.calls.clear();
            self.older = more;
        } else if before != 0 {
            self.older = more;
        }
        self.read = true;
        self.calls.extend(calls.into_iter().map(|call| (call.call, call)));
    }
}

impl Window {
    pub(crate) fn open_calls_page(&mut self) {
        self.show_chat();
        self.phone_pane = PhonePane::Chats;
        self.calls_page = CallsPage { offered: self.calls_page.offered, open: true, ..CallsPage::default() };
        self.read_calls(0);
    }

    pub(crate) fn past_calls(&mut self, missed: bool, before: u64, answer: Result<(Vec<PastCall>, bool), String>) {
        self.calls_page.told(missed, before, answer);
    }

    /// A call began or ended somewhere, or its people changed.
    pub(crate) fn calls_changed(&mut self) {
        if self.calls_page.open {
            self.read_calls(0);
        }
    }

    fn read_calls(&mut self, before: u64) {
        let missed = self.calls_page.show == Show::Missed;
        if self.calls_page.show != Show::People {
            self.actions.push(Action::Room(Command::ListCalls { missed, before }));
        }
    }

    pub(crate) fn calls_page_ui(&mut self, ui: &mut Ui) {
        let mut show = None;
        let mut close = false;
        egui::Panel::top("crewcraft-calls-header").show(ui, |ui| {
            ui.heading("Calls");
            ui.horizontal_wrapped(|ui| {
                for (choice, label) in [(Show::All, "All calls"), (Show::Missed, "Missed"), (Show::People, "People")] {
                    let chosen = self.calls_page.show == choice;
                    let button = ui.add(Button::selectable(chosen, label).min_size(vec2(0.0, TOUCH_TARGET)));
                    crate::focus_if(&mut self.focus_to, Return::Area, &button);
                    if button.clicked() && !chosen {
                        show = Some(choice);
                    }
                }
                close = ui.add(Button::new("Close calls").min_size(vec2(0.0, TOUCH_TARGET))).clicked();
            });
        });
        if close {
            self.calls_page.open = false;
            self.focus_to = Some(Return::Calls);
            return;
        }
        if let Some(show) = show {
            self.calls_page = CallsPage { offered: true, open: true, show, ..CallsPage::default() };
            self.read_calls(0);
        }
        let mut picked = None;
        egui::CentralPanel::default_margins()
            .show(ui, |ui| if self.calls_page.show == Show::People { self.people_ui(ui, &mut picked) } else { self.past_calls_ui(ui, &mut picked) });
        let Some((room, pick)) = picked else { return };
        self.go_to_room(&room);
        self.back_to_box();
        match pick {
            Pick::Open => {}
            Pick::Join(call) => self.actions.push(Action::Room(Command::CallJoin { room, call })),
            Pick::Call { video } => {
                if video {
                    self.video_call_started(&room);
                }
                self.actions.push(Action::Room(Command::CallStart { room, video }));
            }
        }
    }

    fn past_calls_ui(&mut self, ui: &mut Ui, picked: &mut Option<(String, Pick)>) {
        let page = &self.calls_page;
        // A room the person left goes from the list at once, and its calls with it.
        let rooms = self.my_rooms();
        let calls: Vec<PastCall> = page.calls.values().rev().filter(|call| rooms.contains(&call.room)).cloned().collect();
        let says = match &page.failed {
            Some(why) => why.as_str(),
            None if !page.read => "Reading the calls…",
            None if calls.is_empty() && !page.older && page.show == Show::Missed => "You missed no calls.",
            None if calls.is_empty() && !page.older => "No calls yet.",
            None => "",
        };
        if !says.is_empty() {
            live_label(ui, "crewcraft-calls-says", RichText::new(says));
        }
        if page.failed.is_some() && ui.add(Button::new("Try again").min_size(vec2(0.0, TOUCH_TARGET))).clicked() {
            self.calls_page.failed = None;
            self.focus_to = Some(Return::Area);
            self.read_calls(0);
        }
        let oldest = self.calls_page.calls.first_key_value().map(|(call, _)| *call);
        let focus = self.calls_page.focus.take();
        let mut earlier = None;
        ScrollArea::vertical().id_salt("calls").auto_shrink(false).show(ui, |ui| {
            for call in &calls {
                let label = self.label(&call.room);
                ui.push_id(call.call, |ui| {
                    Frame::group(ui.style()).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.strong(&label);
                        ui.label(call_words(call, &self.email, &label));
                        ui.weak(call_when(self.clock, call));
                        let take_focus = focus == Some(call.call);
                        if let Some(pick) = self.call_buttons(ui, &call.room, &label, take_focus) {
                            *picked = Some((call.room.clone(), pick));
                        }
                    });
                });
            }
            if self.calls_page.older {
                let button = ui.add_enabled(self.calls_page.asked.is_none(), Button::new("Show earlier calls").min_size(vec2(0.0, TOUCH_TARGET)));
                if button.gained_focus() {
                    button.scroll_to_me(None);
                }
                if button.clicked() {
                    earlier = oldest.map(|oldest| (oldest, button.has_focus()));
                }
            }
        });
        if let Some((oldest, by_keyboard)) = earlier {
            self.calls_page.asked = Some(by_keyboard);
            self.read_calls(oldest);
        }
    }

    /// Every room the person is in, also those they hid from the list.
    fn my_rooms(&self) -> BTreeSet<String> {
        self.rooms.rows().into_iter().chain(self.rooms.hidden_rows()).map(|row| row.name).collect()
    }

    fn people_ui(&self, ui: &mut Ui, picked: &mut Option<(String, Pick)>) {
        // A room with only the person in it is labelled with words, not with an address.
        let rooms = self.my_rooms();
        let people: Vec<&String> =
            self.room_labels.iter().filter(|(room, label)| label.contains('@') && rooms.contains(*room)).map(|(room, _)| room).collect();
        if people.is_empty() {
            ui.label("Nobody yet. The people you write direct messages to are listed here.");
        }
        ScrollArea::vertical().id_salt("call-people").auto_shrink(false).show(ui, |ui| {
            for room in people {
                let label = self.label(room);
                ui.push_id(room, |ui| {
                    Frame::group(ui.style()).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.strong(&label);
                        self.status_line(ui, room);
                        if let Some(pick) = self.call_buttons(ui, room, &label, false) {
                            *picked = Some((room.clone(), pick));
                        }
                    });
                });
            }
        });
    }

    /// The buttons of a row, each named with its room for those who cannot see which row it is in.
    fn call_buttons(&self, ui: &mut Ui, room: &str, label: &str, take_focus: bool) -> Option<Pick> {
        let mut picked = None;
        let mut picks = Vec::new();
        match self.open_calls.get(room) {
            Some(open) if self.in_call.as_ref().is_some_and(|(_, call)| *call == open.call) => {}
            Some(open) if self.held.has(open.call) => picks.push(("Resume call", Pick::Join(open.call))),
            Some(open) => picks.push(("Join call", Pick::Join(open.call))),
            None if self.archived.contains(room) => {}
            None => picks.extend([("Call", Pick::Call { video: false }), ("Video call", Pick::Call { video: true })]),
        }
        picks.push(("Open room", Pick::Open));
        ui.horizontal_wrapped(|ui| {
            for (index, (text, pick)) in picks.into_iter().enumerate() {
                let button = ui.add(Button::new(text).min_size(vec2(0.0, TOUCH_TARGET)));
                button.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("{text} {label}")));
                if take_focus && index == 0 {
                    button.request_focus();
                }
                if button.gained_focus() {
                    button.scroll_to_me(None);
                }
                if button.clicked() {
                    picked = Some(pick);
                }
            }
        });
        picked
    }
}

/// What kind of call it was for the person at `email`, and whose when `label`, its room's name, does not say so.
pub fn call_words(call: &PastCall, email: &str, label: &str) -> String {
    let (what, begins) = if call.video { ("video call", "Video call") } else { ("call", "Call") };
    let mine = call.started_by.eq_ignore_ascii_case(email);
    let from = if mine || call.started_by.eq_ignore_ascii_case(label) { String::new() } else { format!(" from {}", call.started_by) };
    if call.missed {
        format!("Missed {what}{from}")
    } else if mine {
        format!("You started a {what}")
    } else {
        format!("{begins}{from}")
    }
}

/// When it began, how long it lasted and how many were in it.
pub fn call_when(clock: Option<Clock>, call: &PastCall) -> String {
    let began = shown_time(clock, call.started_ms);
    let lasted = match call.ended_ms {
        None => return format!("{began}, still going"),
        Some(ended) => match ended.saturating_sub(call.started_ms) / 60_000 {
            0 => "under a minute".to_owned(),
            minutes @ 1..=59 => format!("{minutes} min"),
            minutes => format!("{} h {} min", minutes / 60, minutes % 60),
        },
    };
    match call.people {
        0 | 1 => format!("{began}, {lasted}, nobody else joined"),
        people => format!("{began}, {lasted}, {people} people"),
    }
}
