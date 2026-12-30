//! Who will speak, show a camera and share a screen in a meeting, chosen before it begins (task T566): a page of the Calendar
//! area, opened from a meeting that nobody has joined yet.
//!
//! Owns: `Choosing` (whether the server offers it, and the page). Called by: `calendar` and `Window::apply`. Calls:
//! `Command::MeetingRoles`, and `call_roles` for the choices, which are those of the panel in a call. What the page shows is
//! what the server answered last, so a choice that it refused is not shown as made.

use crewcraft_client_core::call_acts::CallAct;
use crewcraft_client_core::call_roles::{CallRoles, EVERYTHING, MeetingRoles, in_words};
use crewcraft_proto::meeting::Meeting;
use crewcraft_proto::members::{MemberRole, Members};
use crewcraft_ui_model::Command;
use egui::{RichText, Ui};

use crate::call_roles::{everybody_may, limits_text, who_presents};
use crate::{Action, PHONE_MAX_WIDTH, TOUCH_TARGET, Window, live_label};

#[derive(Default)]
pub(crate) struct Choosing {
    /// Whether the server lets this be chosen.
    pub(crate) offered: bool,
    pub(crate) page: Option<Page>,
}

pub(crate) struct Page {
    meeting: Meeting,
    /// `None` until the server has answered.
    roles: Option<MeetingRoles>,
    /// The people of the room who do not lead the meeting's call anyway, and whether the room has more than were listed.
    people: Vec<String>,
    more: bool,
    /// Why the last thing asked did not work.
    says: Option<String>,
    /// Give the first button the keyboard focus: the page just opened.
    focus: bool,
}

impl Page {
    fn ask(&self, act: CallAct) -> Action {
        Action::Room(Command::MeetingRoles { room: self.meeting.room.clone(), meeting: self.meeting.id, act })
    }

    /// Who can be made a presenter, or was.
    fn choices(&self, roles: &CallRoles) -> Vec<String> {
        let gone = roles.presenters.iter().filter(|person| !self.people.contains(person));
        self.people.iter().chain(gone).cloned().collect()
    }
}

impl Window {
    /// Ask for the roles of `meeting` and show them.
    pub(crate) fn open_meeting_roles(&mut self, meeting: Meeting) {
        let page = Page { meeting, roles: None, people: Vec::new(), more: false, says: None, focus: true };
        self.actions.push(page.ask(CallAct::Look));
        self.meeting_roles.page = Some(page);
    }

    /// The server's answer about `meeting`, with its room's `members` when they were asked for too.
    pub(crate) fn meeting_roles_told(&mut self, meeting: u64, answer: Result<MeetingRoles, String>, members: Option<Members>) {
        let Some(page) = self.meeting_roles.page.as_mut().filter(|page| page.meeting.id == meeting) else { return };
        if let Some(members) = members {
            page.more = members.more;
            let others = members.people.into_iter().filter(|(person, role)| *role < MemberRole::Admin && *person != page.meeting.owner);
            page.people = others.map(|(person, _)| person).collect();
        }
        match answer {
            Ok(roles) => (page.roles, page.says) = (Some(roles), None),
            Err(why) => page.says = Some(why),
        }
    }

    /// Close the page: the meeting it was about.
    pub(crate) fn close_meeting_roles(&mut self) -> Option<u64> {
        self.meeting_roles.page.take().map(|page| page.meeting.id)
    }

    /// The page. The meeting's id when it was closed.
    pub(crate) fn meeting_roles_ui(&mut self, ui: &mut Ui) -> Option<u64> {
        let page = self.meeting_roles.page.as_mut()?;
        let height = if ui.ctx().content_rect().width() < PHONE_MAX_WIDTH { TOUCH_TARGET } else { 0.0 };
        let (mut close, mut acts) = (false, Vec::new());
        ui.heading(format!("Presenters of {}", page.meeting.title));
        let says = match (&page.says, &page.roles) {
            (Some(why), _) => why.clone(),
            (None, None) => "Reading who may do what…".to_owned(),
            (None, Some(now)) => limits_text(&now.roles, &self.email).unwrap_or_else(|| format!("Everybody may {}.", in_words(EVERYTHING))),
        };
        live_label(ui, "crewcraft-meeting-roles-says", RichText::new(says));
        ui.horizontal_wrapped(|ui| {
            let back = ui.button("Back to the calendar");
            if std::mem::take(&mut page.focus) {
                back.request_focus();
            }
            close = back.clicked();
            if page.says.is_some() && ui.button("Read again").clicked() {
                acts.push(CallAct::Look);
            }
        });
        if let Some(now) = &page.roles {
            let owner = if page.meeting.owner == self.email { "You" } else { &page.meeting.owner };
            ui.label(format!("{owner} and the admins of the room may always do everything, and can change this in the call."));
            if now.may {
                acts.extend(everybody_may(ui, "meeting-roles", &now.roles, height));
                if now.roles.only != 0 {
                    acts.extend(who_presents(ui, "meeting-presents", &now.roles, page.choices(&now.roles), height));
                    if page.more {
                        ui.label("The room has more people than can be listed here.");
                    }
                }
            } else {
                ui.label("Until somebody joins, only they can change it.");
                for person in now.roles.presenters.iter().filter(|_| now.roles.only != 0) {
                    ui.label(format!("{person} presents"));
                }
            }
        }
        self.actions.extend(acts.into_iter().map(|act| page.ask(act)));
        if close { self.close_meeting_roles() } else { None }
    }
}
