//! T634: a chat in a window of its own, driven headless through egui's accessibility tree. egui draws the second window
//! inside the first one here, as it does where a system has no second window; that it is one of the system's, and stays
//! above others, is tried by hand.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, CallWindowOffer, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";

struct Chats(Harness<'static, Window>);

impl Chats {
    /// Signed in to these rooms, with the first of them open.
    fn new(rooms: &[&str], offered: bool) -> Self {
        let mut h = Harness::builder()
            .with_size([1300.0, 900.0])
            .with_context_setup(|ctx| ctx.set_fonts(fonts()))
            .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
        if offered {
            h.state_mut().offer_call_window(CallWindowOffer { icon: None, stays_on_top: true });
        }
        let mut chats = Self(h);
        chats.apply(Update::SignedIn { email: ME.into(), rooms: rooms.iter().map(|room| (*room).to_owned()).collect() });
        chats.apply(Update::PresenceOffered(true));
        for room in rooms {
            chats.says(room, 2);
        }
        chats
    }

    fn apply(&mut self, update: Update) {
        self.0.state_mut().apply(update);
        self.0.run_steps(6);
    }

    /// Bo wrote messages 1 to `newest` in `room`.
    fn says(&mut self, room: &str, newest: u64) {
        let shown = (1..=newest).map(|cursor| Shown::Line(line(room, cursor))).collect();
        self.apply(Update::Snapshot { room: room.into(), shown });
    }

    /// With the keyboard, as one window lies over the other here. Of two with that name, the one in the chat's window.
    fn press(&mut self, label: &str) {
        let Some(node) = self.0.query_all_by_label(label).last() else { panic!("no {label}") };
        node.focus();
        self.0.run_steps(2);
        self.0.key_press(Key::Enter);
        self.0.run_steps(6);
    }

    /// Open `room` in the first window.
    fn go(&mut self, room: &str) {
        assert!(self.0.state_mut().open_notified(room));
        self.0.run_steps(6);
    }

    /// Give the open room a window.
    fn pop_out(&mut self) {
        if self.0.query_by_label("Open in its own window").is_none() {
            self.press("Options");
        }
        self.press("Open in its own window");
    }

    fn commands(&mut self) -> Vec<Command> {
        let actions = self.0.state_mut().take_actions();
        actions.into_iter().filter_map(|action| if let Action::Room(command) = action { Some(command) } else { None }).collect()
    }

    fn shows(&self, text: &str) -> usize {
        self.0.query_all_by_label_contains(text).count()
    }

    /// The message boxes of the first window and the chat's, by what is in them.
    fn boxes(&self) -> Vec<String> {
        let boxes = self.0.query_all_by_role(egui::accesskit::Role::MultilineTextInput);
        boxes.map(|node| node.accesskit_node().value().unwrap_or_default()).collect()
    }

    fn windows(&self) -> usize {
        self.0.query_all_by_label("Back to the main window").count()
    }
}

fn line(room: &str, cursor: u64) -> Line {
    Line { cursor, author: "bo@example.org".into(), html: format!("<p>{room} message {cursor}</p>"), edited: false }
}

#[test]
fn a_chat_goes_on_beside_another_room() {
    let mut chats = Chats::new(&["general", "other"], true);
    chats.pop_out();
    assert!(chats.commands().contains(&Command::Beside { rooms: vec!["general".into()] }));
    assert_eq!(chats.shows("general message 2"), 2, "in both windows");

    // The keyboard is in the new window's box, and both boxes show the one message being written.
    chats.0.event(egui::Event::Text("Hello".into()));
    chats.0.run_steps(4);
    assert_eq!(chats.boxes(), ["Hello", "Hello"]);

    chats.go("other");
    assert_eq!((chats.shows("general message 2"), chats.shows("other message 2")), (1, 1));
    assert_eq!(chats.0.state().unsent_rooms(), [("general", "Hello")]);
    chats.commands();
    // Enter sends from the box that has the keyboard.
    chats.0.query_all_by_label("Message").last().unwrap().focus();
    chats.0.run_steps(4);
    chats.0.key_press(Key::Enter);
    chats.0.run_steps(6);
    assert!(chats.commands().contains(&Command::Post { room: "general".into(), text: "Hello".into() }));
    assert_eq!(chats.boxes(), ["", ""]);

    chats.press("Back to the main window");
    assert_eq!((chats.windows(), chats.shows("general message 2"), chats.shows("other message 2")), (0, 1, 0));
    assert!(chats.commands().contains(&Command::Beside { rooms: Vec::new() }));
}

#[test]
fn what_arrives_in_it_is_read_and_not_notified() {
    let mut chats = Chats::new(&["general", "other"], true);
    chats.pop_out();
    chats.go("other");
    chats.0.state_mut().take_notifications();
    chats.commands();
    chats.says("general", 3);
    chats.apply(Update::Newest { room: "general".into(), line: line("general", 3) });
    assert!(chats.0.state_mut().take_notifications().is_empty(), "it is in front of her");
    assert!(chats.commands().contains(&Command::Looking { at: Some(("general".into(), 3)) }));
    assert!(chats.0.query_by_label("bo@example.org: general message 3").is_some(), "a screen reader hears it");

    chats.0.state_mut().undrawn(&egui::Context::default(), 0.0);
    chats.0.state_mut().out_of_sight();
    chats.0.state_mut().apply(Update::Newest { room: "general".into(), line: line("general", 4) });
    assert_eq!(chats.0.state_mut().take_notifications().len(), 1, "no window can be seen");
}

#[test]
fn a_message_is_acted_on_there_and_a_thread_opens_in_the_main_window() {
    let mut chats = Chats::new(&["general", "other"], true);
    chats.pop_out();
    chats.press("general message 2");
    assert_eq!(chats.shows("Save message"), 1, "chosen in one window, not in the other, which shows the same room");
    chats.go("other");
    chats.commands();

    chats.press("general message 1");
    assert_eq!(chats.0.query_all_by_label("Quote").count(), 0, "not offered by this server");
    chats.press("Save message");
    assert!(chats.commands().contains(&Command::SaveMessage { room: "general".into(), target: 1, on: true }));
    assert_eq!(chats.shows("other message 1"), 1, "the main window stays where it is");

    chats.press("general message 1");
    chats.press("Reply");
    assert_eq!(chats.shows("other message 1"), 0);
    assert_eq!(chats.0.query_all_by_label_contains("Close thread").count(), 1);
    assert_eq!(chats.windows(), 1, "the chat keeps its window");
}

#[test]
fn it_goes_with_the_room_and_with_the_session() {
    let mut chats = Chats::new(&["general", "other"], true);
    chats.pop_out();
    chats.go("other");
    chats.pop_out();
    assert_eq!(chats.windows(), 2);
    chats.commands();
    // Connected again: the app is told anew.
    chats.apply(Update::SignedIn { email: ME.into(), rooms: vec!["general".into(), "other".into()] });
    assert!(chats.commands().contains(&Command::Beside { rooms: vec!["general".into(), "other".into()] }));
    chats.apply(Update::RoomGone { room: "general".into() });
    assert_eq!(chats.windows(), 1);
    chats.apply(Update::SignedOut);
    chats.apply(Update::SignedIn { email: ME.into(), rooms: vec!["other".into()] });
    assert_eq!(chats.windows(), 0);
}

#[test]
fn a_phone_has_none_and_a_computer_a_few() {
    let mut phone = Chats::new(&["general"], false);
    phone.press("Options");
    assert!(phone.0.query_by_label("Open in its own window").is_none());

    let names: Vec<String> = (1..=9).map(|number| format!("room-{number}")).collect();
    let mut chats = Chats::new(&names.iter().map(String::as_str).collect::<Vec<_>>(), true);
    for name in &names {
        chats.go(name);
        chats.pop_out();
    }
    assert_eq!(chats.windows(), 8);
    assert!(chats.shows("At most 8 chats can have a window.") > 0);
}
