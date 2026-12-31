//! What a search over all messages found (task T492): page after page, in all rooms, only the active ones, only the archive
//! or only one room.
//!
//! Owns: the page and what it lists. Called by `lib.rs`, whose title bar has the search box on a wide window, and which
//! draws the page and passes the server's answers on; on a phone the page has its own box. A server without it answers
//! `Command::Search` instead, whose results `lib.rs` shows.

use crewcraft_client_core::find::{Ask, Found, Scope};
use crewcraft_ui_model::Command;
use egui::{Button, Key, RichText, ScrollArea, Ui, vec2};

use crate::{Action, MAX_SEARCH_BYTES, PhonePane, Return, TOUCH_TARGET, Window, author_text, live_label, shown_time};

#[derive(Default)]
pub(crate) struct Find {
    /// Whether the server searches page after page.
    pub(crate) offered: bool,
    pub(crate) open: bool,
    /// What was asked last; without a query nothing was.
    ask: Ask,
    found: Vec<Found>,
    /// The first page came.
    read: bool,
    /// There are messages after these.
    more: bool,
    /// Older messages were asked for, and whether the keyboard was on the button that did.
    asked: Option<bool>,
    /// Why they could not be read.
    failed: Option<String>,
    /// The message that gets the focus: the first of the older ones that came.
    focus: Option<usize>,
    /// Give the page's own search box the focus.
    focus_box: bool,
}

impl Window {
    /// Search for `query` in all rooms.
    pub(crate) fn find_messages(&mut self, query: &str) {
        self.show_chat();
        self.results = None;
        self.find_again(Ask { query: query.to_owned(), ..Ask::default() });
    }

    fn find_again(&mut self, ask: Ask) {
        self.actions.push(Action::Room(Command::Find(ask.clone())));
        self.find = Find { offered: true, open: true, ask, ..Find::default() };
    }

    /// The page with its own search box, for a phone.
    pub(crate) fn open_find(&mut self) {
        self.show_chat();
        self.phone_pane = PhonePane::Chats;
        self.message_query.clear();
        self.find = Find { offered: true, open: true, focus_box: true, ..Find::default() };
    }

    pub(crate) fn close_find(&mut self) {
        self.find = Find { offered: self.find.offered, ..Find::default() };
        self.focus_to = self.search_opener.take().or(Some(Return::Find));
    }

    /// An answer; one to an earlier question is not shown.
    pub(crate) fn found(&mut self, ask: &Ask, answer: Result<(Vec<Found>, bool), String>) {
        let find = &mut self.find;
        if !find.open || *ask != find.ask {
            return;
        }
        let by_keyboard = find.asked.take();
        match answer {
            Ok((found, more)) => {
                find.focus = (by_keyboard == Some(true)).then_some(find.found.len());
                find.found.extend(found);
                (find.read, find.more, find.failed) = (true, more, None);
            }
            Err(why) => find.failed = Some(why),
        }
    }

    pub(crate) fn find_page_ui(&mut self, ui: &mut Ui, phone: bool) {
        let mut close = false;
        egui::Panel::top("crewcraft-find-header").show(ui, |ui| {
            if phone {
                self.find_box(ui);
            } else {
                ui.add(egui::Label::new(RichText::new(format!("Messages matching \"{}\"", self.find.ask.query)).heading()).truncate());
            }
            ui.horizontal_wrapped(|ui| {
                self.scopes(ui);
                close = ui.add(Button::new("Close search").min_size(vec2(0.0, TOUCH_TARGET))).clicked();
            });
        });
        if close {
            self.close_find();
            return;
        }
        let mut open = None;
        egui::CentralPanel::default_margins().show(ui, |ui| self.found_ui(ui, &mut open));
        // The room opens on the message (T321): a reply opens its thread, on its parent.
        if let Some((room, cursor)) = open {
            self.open_message(&room, cursor);
        }
    }

    fn find_box(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let label = ui.label("Search messages");
            let width = (ui.available_width() - 80.0).max(80.0);
            let words = ui.add(crate::one_line(&mut self.message_query).desired_width(width)).labelled_by(label.id);
            if std::mem::take(&mut self.find.focus_box) {
                words.request_focus();
            }
            let enter = words.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
            let query = self.message_query.trim();
            if (ui.button("Search").clicked() || enter) && !query.is_empty() && query.len() <= MAX_SEARCH_BYTES {
                let ask = Ask { query: query.to_owned(), after: None, ..self.find.ask.clone() };
                self.find_again(ask);
            }
        });
    }

    /// Where to look. Another choice asks again.
    fn scopes(&mut self, ui: &mut Ui) {
        let now = &self.find.ask;
        let mut choices = vec![("All rooms".to_owned(), Scope::All, None)];
        if !self.archived.is_empty() {
            choices.extend([("Active rooms".to_owned(), Scope::Active, None), ("Archived rooms".to_owned(), Scope::Archive, None)]);
        }
        if let Some(room) = now.room.as_deref().or(self.rooms.selected()) {
            choices.push((format!("Only in {}", self.label(room)), Scope::All, Some(room.to_owned())));
        }
        let mut chosen = None;
        for (label, scope, room) in choices {
            let is = now.scope == scope && now.room == room;
            let button = ui.add(Button::selectable(is, label).truncate().min_size(vec2(0.0, TOUCH_TARGET)));
            crate::focus_if(&mut self.focus_to, crate::Return::Area, &button);
            if button.clicked() && !is {
                chosen = Some(Ask { query: now.query.clone(), scope, room, after: None });
            }
        }
        match chosen {
            // On a phone before the first search: it is for the search that follows.
            Some(ask) if ask.query.is_empty() => self.find.ask = ask,
            Some(ask) => self.find_again(ask),
            None => {}
        }
    }

    fn found_ui(&mut self, ui: &mut Ui, open: &mut Option<(String, u64)>) {
        let find = &self.find;
        if find.ask.query.is_empty() {
            return;
        }
        let says = match (&find.failed, find.found.len()) {
            (Some(why), _) => why.clone(),
            (None, _) if !find.read => "Searching…".to_owned(),
            (None, 0) => "No messages match.".to_owned(),
            (None, 1) => "1 message.".to_owned(),
            (None, count) if find.more => format!("The newest {count} messages."),
            (None, count) => format!("{count} messages."),
        };
        live_label(ui, "crewcraft-find-says", RichText::new(says));
        let again = find.failed.is_some() && ui.add(Button::new("Try again").min_size(vec2(0.0, TOUCH_TARGET))).clicked();
        let focus = self.find.focus.take();
        let mut older = None;
        ScrollArea::vertical().id_salt("crewcraft-found").auto_shrink(false).show(ui, |ui| {
            for (index, message) in self.find.found.iter().enumerate() {
                let place = &message.place;
                let who = if message.author.is_empty() { String::new() } else { format!("{} ", author_text(&message.author)) };
                let archive = if self.archived.contains(&place.room) { " (archive)" } else { "" };
                let when = if place.sent_ms == 0 { String::new() } else { format!(", {}", shown_time(self.clock, place.sent_ms)) };
                let text = format!("{who}in {}{archive}{when}: {}", self.label(&place.room), message.snippet);
                let button = ui.add(Button::new(text).wrap().min_size(vec2(0.0, TOUCH_TARGET)));
                if focus == Some(index) {
                    button.request_focus();
                }
                if button.gained_focus() {
                    button.scroll_to_me(None);
                }
                if button.clicked() {
                    *open = Some((place.room.clone(), place.cursor));
                }
            }
            if self.find.more {
                let button = ui.add_enabled(self.find.asked.is_none(), Button::new("Show older messages").min_size(vec2(0.0, TOUCH_TARGET)));
                if button.gained_focus() {
                    button.scroll_to_me(None);
                }
                older = button.clicked().then(|| button.has_focus());
            }
        });
        if let Some(by_keyboard) = older {
            self.find.asked = Some(by_keyboard);
            self.find.ask.after = self.find.found.last().map(|message| message.place.clone());
        }
        if older.is_some() || again {
            self.find.failed = None;
            self.actions.push(Action::Room(Command::Find(self.find.ask.clone())));
        }
        if again {
            self.focus_to = Some(crate::Return::Area);
        }
    }
}
