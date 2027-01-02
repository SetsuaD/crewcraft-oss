//! A chat in a window of its own (task T634): its messages and the box to write in, beside the other
//! window and above those of other apps if the person likes.
//!
//! Called by `lib.rs` in every frame and for the button among a room's options, by `notifications.rs` for whether such a
//! window is in front of the person, and by whatever closes a room. It can be had where the call can have a window
//! (`call_window.rs`), so not on a phone, and lives as long as the first one, with which it is drawn.
//!
//! The conversation is the one the first window draws, and so is the message being written: both windows may show the same
//! room. What takes more room than this window has, such as a thread or the words of an edited message, opens in the first
//! one.

use crewcraft_ui_model::Command;
use egui::{
    CentralPanel, Context, Id, Key, Label, Panel, RichText, TextEdit, Ui, UiBuilder, ViewportBuilder, ViewportCommand, ViewportId, WindowLevel,
};

use crate::{Action, Drawn, MessageAction, Return, Spot, View, Window, direct, enter_sends, focus_if, live_label, reading};

const SIZE: [f32; 2] = [440.0, 560.0];
const LEAST: [f32; 2] = [320.0, 300.0];
/// Each of them is read from the server as often as the open room.
const MOST: usize = 8;

struct ChatWindow {
    room: String,
    on_top: bool,
    /// Goes up with each window opened: how far a conversation is scrolled is kept for one.
    visit: u64,
    /// Whether it had the keyboard when it was last drawn, and showed the end of the conversation.
    focused: bool,
    at_end: bool,
    /// The message being read, unless the conversation follows its end, and the one to go back to.
    reading: Option<Spot>,
    keep: Option<Spot>,
    /// What the first window has one of for its own conversation; see `Window::exchange`.
    selected: Option<u64>,
    thread: Option<(String, u64)>,
    confirming: bool,
    focus_to: Option<Return>,
    /// What a screen reader says here next.
    heard: Vec<String>,
    /// It comes to the front.
    raise: bool,
}

#[derive(Default)]
pub(crate) struct ChatWindows {
    open: Vec<ChatWindow>,
    visits: u64,
    /// The rooms the app was told of.
    told: Vec<String>,
}

impl ChatWindows {
    pub(crate) fn rooms(&self) -> impl Iterator<Item = &str> {
        self.open.iter().map(|chat| chat.room.as_str())
    }

    /// The room of the window that has the keyboard, and whether the end of its conversation shows.
    pub(crate) fn in_front(&self) -> Option<(&str, bool)> {
        self.open.iter().find(|chat| chat.focused).map(|chat| (chat.room.as_str(), chat.at_end))
    }

    pub(crate) fn close(&mut self, room: &str) {
        self.open.retain(|chat| chat.room != room);
    }

    pub(crate) fn signed_out(&mut self) {
        self.open.clear();
    }

    /// The app forgot which rooms it was told of.
    pub(crate) fn signed_in(&mut self, rooms: &[String]) {
        self.open.retain(|chat| rooms.contains(&chat.room));
        self.told.clear();
    }

    /// None of them can be seen now.
    pub(crate) fn undrawn(&mut self) {
        self.open.iter_mut().for_each(|chat| chat.focused = false);
    }

    /// The conversation of `room` may have changed above what is being read there: go back to it.
    pub(crate) fn keep_reading(&mut self, room: &str) {
        for chat in self.open.iter_mut().filter(|chat| chat.room == room) {
            chat.keep = chat.reading.take().or(chat.keep);
        }
    }
}

impl Window {
    /// Say `text` where `room` is in front of the person: a screen reader reads the window that has the keyboard.
    pub(crate) fn hear_in(&mut self, room: &str, text: String) {
        match self.chat_windows.open.iter_mut().find(|chat| chat.focused && chat.room == room) {
            Some(chat) => chat.heard.push(text),
            None => self.hear(text),
        }
    }

    /// The button that opens the window of `room`, or brings it to the front.
    pub(crate) fn chat_window_button(&mut self, ui: &mut Ui, room: &str) {
        if self.call_window.offer.is_none() {
            return;
        }
        let open = self.chat_windows.open.iter().position(|chat| chat.room == room);
        if !ui.button(if open.is_some() { "Show its window" } else { "Open in its own window" }).clicked() {
            return;
        }
        if let Some(chat) = open.and_then(|at| self.chat_windows.open.get_mut(at)) {
            chat.raise = true;
        } else if self.chat_windows.open.len() >= MOST {
            self.notice = Some(format!("At most {MOST} chats can have a window. Close one of them first."));
        } else {
            self.chat_windows.visits += 1;
            self.chat_windows.open.push(ChatWindow {
                room: room.to_owned(),
                on_top: false,
                visit: self.chat_windows.visits,
                focused: false,
                at_end: false,
                reading: None,
                keep: None,
                selected: None,
                thread: None,
                confirming: false,
                focus_to: Some(Return::Composer),
                heard: Vec::new(),
                raise: false,
            });
        }
    }

    pub(crate) fn chat_windows_ui(&mut self, ui: &Ui) {
        let mut open = std::mem::take(&mut self.chat_windows.open);
        open.retain_mut(|chat| self.chat_window_ui(ui.ctx(), chat));
        self.chat_windows.open = open;
        if !self.chat_windows.rooms().eq(self.chat_windows.told.iter().map(String::as_str)) {
            let rooms: Vec<String> = self.chat_windows.rooms().map(str::to_owned).collect();
            self.chat_windows.told.clone_from(&rooms);
            self.actions.push(Action::Room(Command::Beside { rooms }));
        }
    }

    /// Draw one of them. False when it closes.
    fn chat_window_ui(&mut self, context: &Context, chat: &mut ChatWindow) -> bool {
        let id = ViewportId::from_hash_of(("crewcraft-chat", &chat.room));
        let level = if chat.on_top { WindowLevel::AlwaysOnTop } else { WindowLevel::Normal };
        let mut window = ViewportBuilder::default()
            .with_title(format!("{} - CrewCraft", self.rooms.label(&chat.room)))
            .with_app_id("crewcraft")
            .with_inner_size(SIZE)
            .with_min_inner_size(LEAST)
            .with_window_level(level);
        if let Some(icon) = self.call_window.offer.as_ref().and_then(|offer| offer.icon.clone()) {
            window = window.with_icon(icon);
        }
        if std::mem::take(&mut chat.raise) {
            context.send_viewport_cmd_to(id, ViewportCommand::Minimized(false));
            context.send_viewport_cmd_to(id, ViewportCommand::Focus);
        }
        context.show_viewport_immediate(id, window, |ui, class| {
            self.size_keys(ui);
            chat.focused = ui.input(|input| input.focused);
            if !chat.heard.is_empty() {
                reading::say(ui.ctx(), std::mem::take(&mut chat.heard).join(" "));
            }
            // The two windows may show the same room, and what is in them has ids of its own in each.
            let scope = Id::unique(("crewcraft-chat-window", &chat.room));
            self.exchange(chat);
            let (action, back) = ui.scope_builder(UiBuilder::new().scope_id(scope), |ui| self.chat_window_contents(ui, chat)).inner;
            let closed = class != egui::ViewportClass::EmbeddedWindow && ui.input(|input| input.viewport().close_requested());
            let elsewhere = action.as_ref().is_some_and(in_the_first_window);
            if !elsewhere {
                self.message_action(&chat.room, action);
                self.exchange(chat);
            } else {
                let selected = self.selected_message.take();
                self.exchange(chat);
                self.show_in_first_window(context, &chat.room);
                self.selected_message = selected;
                self.message_action(&chat.room, action);
            }
            if back {
                self.show_in_first_window(context, &chat.room);
            }
            !(back || closed)
        })
    }

    /// The first window and `chat` each have a message that is chosen and a control that gets the keyboard next. The code of
    /// a conversation knows one: this window's stand in for the first one's while it is drawn.
    fn exchange(&mut self, chat: &mut ChatWindow) {
        std::mem::swap(&mut self.selected_message, &mut chat.selected);
        std::mem::swap(&mut self.selected_thread, &mut chat.thread);
        std::mem::swap(&mut self.confirm_delete, &mut chat.confirming);
        std::mem::swap(&mut self.focus_to, &mut chat.focus_to);
    }

    fn show_in_first_window(&mut self, context: &Context, room: &str) {
        self.open_notified(room);
        context.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Visible(true));
        context.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Minimized(false));
        context.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Focus);
    }

    /// What was pressed at a message, and whether the chat goes back to the first window.
    fn chat_window_contents(&mut self, ui: &mut Ui, chat: &mut ChatWindow) -> (Option<MessageAction>, bool) {
        let room = chat.room.clone();
        let mut back = false;
        Panel::top("crewcraft-chat-window-top").show(ui, |ui| {
            direct::room_heading(ui, RichText::new(self.rooms.label(&room)).heading(), 1.0);
            ui.horizontal_wrapped(|ui| {
                back = ui.button("Back to the main window").clicked();
                if self.call_window.offer.as_ref().is_some_and(|offer| offer.stays_on_top) {
                    ui.checkbox(&mut chat.on_top, "Keep on top");
                }
            });
            self.gap_ui(ui, &room);
        });
        let place = ui.unique_id();
        Panel::bottom("crewcraft-chat-window-bottom").show(ui, |ui| {
            reading::read_last(ui, place);
            self.chat_window_box(ui, &room, chat.focused);
        });
        if self.selected_message.is_some() && ui.input(|input| input.key_pressed(Key::Escape)) {
            self.focus_to = self.selected_message.take().map(Return::Message);
            self.confirm_delete = false;
        }
        let view = View {
            window: chat.visit,
            visit: chat.visit,
            selected: self.chosen(false),
            confirming: self.confirm_delete,
            focus: None,
            focus_scrolled: true,
        };
        let place = self.place_from(&room, chat.keep.take());
        let mut focus_to = self.focus_to.take();
        let drawn = CentralPanel::default_margins().show(ui, |ui| self.conversation_ui(ui, &room, &view, place, &mut focus_to));
        self.focus_to = focus_to;
        let Drawn { place, action, .. } = drawn.inner;
        (chat.reading, chat.at_end) = (place.seen, place.at_end);
        if self.takes_posts(&room) {
            self.take_dropped_files(ui, &room);
        }
        (action, back)
    }

    /// The box to write in, with what the message being written has besides its words.
    fn chat_window_box(&mut self, ui: &mut Ui, room: &str, in_front: bool) {
        if let Some(notice) = self.notice.as_ref().filter(|_| in_front) {
            live_label(ui, "crewcraft-chat-window-notice", RichText::new(notice).color(ui.visuals().warn_fg_color));
        }
        let closed = if self.archived.contains(room) { Some(self.archive_words(room)) } else { self.posting_words(room) };
        if let Some(words) = closed {
            ui.add_space(6.0);
            ui.add(Label::new(RichText::new(words).weak()).wrap());
            ui.add_space(6.0);
            return;
        }
        self.quoting_ui(ui, room);
        let files: Vec<String> = self.pending_files(room).iter().map(crate::FileChip::label).collect();
        if !files.is_empty() {
            ui.add(Label::new(format!("With it: {}", files.join(", "))).wrap());
        }
        self.phone_files.adding_ui(ui, room);
        let id = Id::unique(("crewcraft-chat-window-box", room));
        let ready = self.phone_files.adding_to(room) == 0 && !self.voice.records_for(room);
        ui.horizontal(|ui| {
            let enter = enter_sends(ui, id);
            let mut text = self.composer.draft(room).to_owned();
            let what = if self.teams.of(room).is_some() { "Start a post" } else { "Write a message" };
            let width = ui.available_width() - 80.0;
            let edit = ui.add(TextEdit::multiline(&mut text).id(id).desired_rows(2).hint_text(what).desired_width(width));
            ui.ctx().accesskit_node_builder(edit.id, |node| node.set_label("Message"));
            focus_if(&mut self.focus_to, Return::Composer, &edit);
            if edit.changed() {
                self.composer.set(room, &text);
                self.say_writing(ui, room);
                if self.box_shows_draft(room) {
                    self.back_to_draft(room);
                }
            }
            let pressed = ui.add_enabled(ready, egui::Button::new("Send")).clicked();
            if pressed {
                self.focus_to = Some(Return::Composer);
            }
            if pressed || (enter && ready) {
                self.send(room, None);
            }
        });
    }
}

/// Whether `action` opens something that only the first window has.
fn in_the_first_window(action: &MessageAction) -> bool {
    matches!(
        action,
        MessageAction::OpenThread(..)
            | MessageAction::Edit(..)
            | MessageAction::Forward(_)
            | MessageAction::KeepFile(..)
            | MessageAction::MakeSticker(..)
            | MessageAction::View(_)
            | MessageAction::Report(..)
            | MessageAction::Versions(..)
            | MessageAction::OpenQuoted(_)
    )
}
