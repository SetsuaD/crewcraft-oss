//! Links to a room or a message, in the window (T498): copying one, and opening one that stands in a message or was opened
//! from another program. Links to a document (T547) come the same way; `library_page::links` opens them.
//!
//! Owns: a link that waits until the person is signed in. The format is `crewcraft_enroll::place_link`. A link opens
//! nothing the person could not open from their room list: it is looked up there, and the window says so when it is not
//! there or leads to another server. Called by `lib.rs` (the buttons, a link that was pressed, signing in) and by the app
//! (`Window::open_place`).

use crewcraft_enroll::place_link::PlaceLink;
use crewcraft_enroll::share_link::ShareLink;
use egui::Context;

use crate::{Action, PhonePane, Screen, Window};

/// What a link leads to that opens in the window.
pub(crate) enum Leads {
    Place(PlaceLink),
    Document(ShareLink),
}

/// Whether `address`, which a link in a message leads to, opens in the window and not in a browser.
pub(crate) fn opens_here(address: &str) -> bool {
    [crewcraft_enroll::place_link::PREFIX, crewcraft_enroll::share_link::PREFIX].iter().any(|prefix| address.starts_with(prefix))
}

impl Window {
    /// Put a link to `room`, or to the message at `cursor` in it, on the clipboard.
    pub(crate) fn copy_place(&mut self, ctx: &Context, room: &str, cursor: Option<u64>) {
        match PlaceLink::new(&self.server, room, cursor) {
            Ok(link) => {
                ctx.copy_text(link.to_string());
                self.announce("Link copied.".to_owned());
            }
            Err(_) => self.announce("There is no link to this room.".to_owned()),
        }
    }

    /// A link in a message was pressed: a place in CrewCraft opens here, anything else in the browser.
    pub(crate) fn follow_link(&mut self, address: String) {
        if opens_here(&address) {
            self.open_place(&address);
        } else {
            self.actions.push(Action::OpenLink { address });
        }
    }

    /// Open the room, message or document `link` leads to; once signed in, when nobody is yet. `false`, and nothing changes,
    /// for a text that is no such link.
    pub fn open_place(&mut self, link: &str) -> bool {
        let place = PlaceLink::parse(link).map(Leads::Place).ok();
        let Some(leads) = place.or_else(|| ShareLink::parse(link).map(Leads::Document).ok()) else { return false };
        self.place = Some(leads);
        if self.screen() == Screen::Chat {
            self.open_waiting_place();
        }
        true
    }

    /// The person signed in and their rooms are listed: open what a link was waiting for.
    pub(crate) fn open_waiting_place(&mut self) {
        match self.place.take() {
            Some(Leads::Place(place)) => self.go_to_place(&place),
            Some(Leads::Document(link)) => self.open_share_link(&link),
            None => {}
        }
    }

    fn go_to_place(&mut self, place: &PlaceLink) {
        let room = place.room();
        self.announcement = None;
        if !place.is_on(&self.server) {
            self.notice = Some(format!("This link leads to another server, {}.", place.server()));
        } else if !self.rooms.has(room) {
            self.notice = Some("You are not in the room this link leads to, or it is no longer there.".to_owned());
        } else {
            self.list_all_rooms();
            if let Some(cursor) = place.message() {
                self.open_message(room, cursor);
            } else {
                self.results = None;
                self.show_chat();
                self.open_room(room, true);
                self.phone_pane = PhonePane::Conversation;
                self.focus_room = Some(room.to_owned());
            }
            self.announce(format!("Opened {}.", self.label(room)));
        }
    }
}
