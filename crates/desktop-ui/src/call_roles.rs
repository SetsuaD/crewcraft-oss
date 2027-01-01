//! Who may speak, show a camera and share a screen in the call (task T565): everybody, or only presenters and whoever
//! leads the call, who chooses that here.
//!
//! Called by `call_acts.rs`, whose `CallNow` has the roles and whose rows these are drawn with; and by `call_bar.rs`,
//! `call_stage.rs` and `share.rs` before they turn something on; the choices and the words also by `meeting_roles.rs`, where
//! they are for a meeting that has not begun (task T566). The media server passes nothing on that a person may not
//! send. Here it is said to them, so that nobody speaks and is not heard.

use crewcraft_client_core::call_acts::{CallAct, CallNow};
use crewcraft_client_core::call_roles::{CallRoles, EVERYTHING, SHARE, SHOW, SPEAK, in_words};
use egui::{Button, ScrollArea, Ui, vec2};

use crate::new_room::part;
use crate::{TOUCH_TARGET, Window};

/// The rows of the list of presenters that show without scrolling.
const ROWS: f32 = 4.0;
/// The most presenters everybody reads by name, so that the line stays short.
const NAMED: usize = 3;

#[derive(Default)]
pub(crate) struct Roles {
    /// Whether the choice shows.
    open: bool,
    /// The button that shows it takes the focus in the next frame.
    focus: bool,
}

impl Window {
    /// Whether the person may do `part`, a bit of `call_roles`, in the call; if not, that is said.
    pub(crate) fn may_in_call(&mut self, part: u8) -> bool {
        let may = self.call_news().is_none_or(|now| now.allows(&self.email) & part != 0);
        if !may {
            self.announce_of_call(format!("Only presenters may {} in this call. Raise your hand to ask.", in_words(part)));
        }
        may
    }

    /// Whether the person may choose who presents.
    pub(crate) fn chooses_presenters(&self) -> bool {
        self.leads_call() && self.call_news().is_some_and(|now| now.roles.is_some())
    }

    /// Show the choice, with the focus on its button.
    pub(crate) fn open_presenters(&mut self) {
        self.call_roles = Roles { open: true, focus: true };
    }

    pub(crate) fn presenters_button(&mut self, ui: &mut Ui, height: f32) {
        if !self.chooses_presenters() {
            return;
        }
        let open = self.call_roles.open;
        let button = ui.add(Button::new("Presenters").selected(open).frame_when_inactive(true).min_size(vec2(0.0, height)));
        if std::mem::take(&mut self.call_roles.focus) {
            button.request_focus();
        }
        if button.on_hover_text("Who may speak, show a camera and share a screen").clicked() {
            self.call_roles.open = !open;
        }
    }

    /// The choice, for whoever leads the call.
    pub(crate) fn presenters_rows(&mut self, ui: &mut Ui, roles: &CallRoles, height: f32) {
        if !self.call_roles.open || !self.chooses_presenters() {
            return;
        }
        let mut acts = everybody_may(ui, "call-roles", roles, height);
        let people = self.others_in_call();
        if roles.only != 0 && !people.is_empty() {
            let row = if height > 0.0 { TOUCH_TARGET } else { ui.spacing().interact_size.y } + ui.spacing().item_spacing.y;
            ScrollArea::vertical().id_salt("crewcraft-call-presenters").max_height(ROWS * row).show(ui, |ui| {
                acts.extend(who_presents(ui, "call-presents", roles, people, height));
            });
        }
        acts.into_iter().for_each(|act| self.call_act(act));
    }

    /// Everybody in the call but this person.
    pub(crate) fn others_in_call(&self) -> Vec<String> {
        let open = self.in_call.as_ref().and_then(|(room, call)| self.open_calls.get(room).filter(|open| open.call == *call));
        let others = open.into_iter().flat_map(|open| &open.participants).filter(|who| !who.eq_ignore_ascii_case(&self.email));
        others.cloned().collect()
    }
}

/// What everybody may do: a checkbox for each part, and what was chosen with them.
pub(crate) fn everybody_may(ui: &mut Ui, id: &str, roles: &CallRoles, height: f32) -> Vec<CallAct> {
    let mut acts = Vec::new();
    part(ui, (id, "all"), |ui| {
        if height > 0.0 {
            ui.spacing_mut().interact_size.y = TOUCH_TARGET;
        }
        ui.horizontal_wrapped(|ui| {
            for what in [SPEAK, SHOW, SHARE] {
                let mut everybody = roles.only & what == 0;
                if ui.checkbox(&mut everybody, format!("Everybody may {}", in_words(what))).changed() {
                    acts.push(CallAct::OnlyPresenters(roles.only ^ what));
                }
            }
        });
    });
    acts
}

/// Who of `people` presents: a checkbox for each, and what was chosen with them.
pub(crate) fn who_presents(ui: &mut Ui, id: &str, roles: &CallRoles, people: Vec<String>, height: f32) -> Vec<CallAct> {
    let mut acts = Vec::new();
    for person in people {
        let mut presents = roles.presenters.contains(&person);
        // A name of its own, so that the focus stays on it when somebody before it comes or goes.
        let shown = part(ui, (id, &person), |ui| {
            if height > 0.0 {
                ui.spacing_mut().interact_size.y = TOUCH_TARGET;
            }
            ui.checkbox(&mut presents, format!("{person} presents"))
        });
        if shown.gained_focus() {
            shown.scroll_to_me(None);
        }
        if shown.changed() {
            acts.push(if presents { CallAct::Present(person) } else { CallAct::StopPresenting(person) });
        }
    }
    acts
}

/// What everybody in the call reads about the roles, while there are any.
pub(crate) fn roles_text(now: &CallNow, me: &str) -> Option<String> {
    limits_text(now.roles.as_ref()?, me)
}

/// What only presenters may do, and who they are; `None` while everybody may do everything.
pub(crate) fn limits_text(roles: &CallRoles, me: &str) -> Option<String> {
    if roles.only == 0 {
        return None;
    }
    let (mine, others): (Vec<&str>, Vec<&str>) = roles.presenters.iter().map(String::as_str).partition(|person| *person == me);
    let mut named: Vec<String> = mine.iter().map(|_| "you".to_owned()).chain(others.into_iter().map(str::to_owned)).collect();
    let more = named.len().saturating_sub(NAMED);
    named.truncate(NAMED);
    let who = match (named.join(", "), more) {
        (names, _) if names.is_empty() => String::new(),
        (names, 0) => format!(" Presenters: {names}."),
        (names, more) => format!(" Presenters: {names} and {more} more."),
    };
    Some(format!("Only presenters may {}.{who}", in_words(roles.only)))
}

/// What changed for this person between two answers of the server: what they may not do any more, and what they may again.
pub(crate) fn changed(before: Option<&CallNow>, now: &CallNow, me: &str) -> (u8, u8) {
    let (could, can) = (before.map_or(EVERYTHING, |before| before.allows(me)), now.allows(me));
    (could & !can, can & !could)
}
