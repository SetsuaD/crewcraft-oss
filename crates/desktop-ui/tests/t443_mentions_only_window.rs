//! T443: choosing what a room notifies of, and that the window asks for no more than was chosen. Headless, through egui's
//! accessibility tree and from the keyboard.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::{RoomSetting, RoomSettings};
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, Notification, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::Key;
use egui::accesskit::{Role, Toggled};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const DESKTOP: [f32; 2] = [1100.0, 760.0];
const PHONE: [f32; 2] = [390.0, 844.0];
const CHOICES: [&str; 3] = ["All messages", "Mentions", "Nothing"];

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    h.run();
    h.run();
}

fn press(h: &mut Harness<'_, Window>, key: Key) {
    h.key_press(key);
    h.run();
    h.run();
}

fn line(cursor: u64, author: &str) -> Line {
    Line { cursor, author: author.into(), html: format!("<p>message {cursor}</p>"), edited: false }
}

fn newest(h: &mut Harness<'_, Window>, room: &str, cursor: u64) {
    apply(h, Update::Newest { room: room.into(), line: line(cursor, BO) });
}

fn mention(h: &mut Harness<'_, Window>, room: &str, cursor: u64, author: &str) {
    apply(h, Update::Mention { room: room.into(), line: line(cursor, author) });
}

fn set(h: &mut Harness<'_, Window>, room: &str, muted: bool, mentions_only: bool) {
    apply(h, Update::RoomSettings { room: room.into(), settings: RoomSettings { muted, mentions_only, ..RoomSettings::default() } });
}

/// The rooms the window asked the system to notify of, with the words.
fn shown(h: &mut Harness<'_, Window>) -> Vec<(String, String)> {
    let asked = h.state_mut().take_notifications().into_iter().filter_map(|notification| match notification {
        Notification::Show { room, body, .. } => Some((room, body)),
        Notification::Clear { .. } => None,
    });
    asked.collect()
}

/// Ana with `general` open, and `site` and a direct message with Bo beside it.
fn chat(size: [f32; 2], offered: bool) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    apply(&mut h, Update::MentionsOnlyOffered(offered));
    apply(&mut h, Update::Directs { offered: true, labels: [("pair".to_owned(), BO.to_owned())].into() });
    apply(&mut h, Update::SignedIn { email: ME.into(), rooms: vec!["general".into(), "pair".into(), "site".into()] });
    open(&mut h, "general");
    h.state_mut().take_actions();
    h
}

fn open(h: &mut Harness<'_, Window>, room: &str) {
    h.state_mut().open_notified(room);
    h.run();
    if h.query_by_label("Options").is_some() && h.query_by_label("Pin to top").is_none() {
        h.get_by_label("Options").click();
    }
    h.run();
    h.run();
}

/// Which of the three is chosen.
fn chosen(h: &Harness<'_, Window>) -> Vec<bool> {
    let on = |label| h.get_by_role_and_label(Role::RadioButton, label).accesskit_node().toggled() == Some(Toggled::True);
    CHOICES.map(on).to_vec()
}

#[test]
fn the_three_choices_say_which_is_on_and_ask_the_server() {
    for size in [DESKTOP, PHONE] {
        let mut h = chat(size, true);
        for (now, expected) in [((false, false), 0), ((false, true), 1), ((true, false), 2), ((true, true), 2)] {
            set(&mut h, "general", now.0, now.1);
            h.state_mut().take_actions();
            assert_eq!(chosen(&h), [0, 1, 2].map(|at| at == expected), "{now:?} {size:?}");
            for (at, setting, on) in [(0, RoomSetting::MentionsOnly, false), (1, RoomSetting::MentionsOnly, true), (2, RoomSetting::Muted, true)] {
                h.get_by_role_and_label(Role::RadioButton, CHOICES[at]).focus();
                h.run();
                press(&mut h, Key::Space);
                let asked = h.state_mut().take_actions();
                let command = Action::Room(Command::SetRoomSetting { room: "general".into(), setting, on });
                assert_eq!(asked, if at == expected { vec![] } else { vec![command] }, "{at} from {now:?} {size:?}");
                // It moves when the server says so, not before.
                assert_eq!(chosen(&h), [0, 1, 2].map(|at| at == expected));
            }
        }
        assert!(h.query_by_label("Mute").is_none() && h.query_by_label("Unmute").is_none());
    }
}

#[test]
fn a_direct_message_and_an_older_server_have_only_mute() {
    for size in [DESKTOP, PHONE] {
        let mut h = chat(size, true);
        open(&mut h, "pair");
        assert!(h.query_by_label("Mentions").is_none() && h.query_by_label("Mute").is_some(), "{size:?}");
        let h = chat(size, false);
        assert!(h.query_by_label("Mentions").is_none(), "{size:?}");
        assert!(h.query_by_label("Mute").is_some(), "{size:?}");
    }
}

#[test]
fn only_a_mention_notifies_where_that_was_chosen() {
    let mut h = chat(DESKTOP, true);
    for room in ["site", "pair"] {
        set(&mut h, room, false, true);
    }
    assert!(h.query_by_label("site  mentions only").is_some(), "the list says it in words");
    newest(&mut h, "site", 1);
    assert!(shown(&mut h).is_empty());
    // Three at once, and the one in the middle is for her.
    mention(&mut h, "site", 3, BO);
    newest(&mut h, "site", 4);
    assert_eq!(shown(&mut h), [("site".to_owned(), format!("{BO}: message 3"))]);
    // The same one told again, and one she wrote herself.
    mention(&mut h, "site", 3, BO);
    mention(&mut h, "site", 5, ME);
    assert!(shown(&mut h).is_empty());
    // Everything in a direct message is for her.
    newest(&mut h, "pair", 1);
    assert_eq!(shown(&mut h), [("pair".to_owned(), "message 1".to_owned())]);
    // The room in front of her, and one that is muted on top.
    set(&mut h, "general", false, true);
    mention(&mut h, "general", 1, BO);
    set(&mut h, "site", true, true);
    mention(&mut h, "site", 6, BO);
    assert!(shown(&mut h).is_empty());
    assert!(h.query_by_label("site  muted").is_some());
    // Back to everything.
    set(&mut h, "site", false, false);
    newest(&mut h, "site", 7);
    assert_eq!(shown(&mut h).len(), 1);
}

#[test]
fn an_urgent_message_notifies_there_once() {
    let mut h = chat(DESKTOP, true);
    set(&mut h, "site", false, true);
    apply(&mut h, Update::Urgent { room: "site".into(), line: Some(line(1, BO)) });
    mention(&mut h, "site", 1, BO);
    newest(&mut h, "site", 1);
    assert_eq!(shown(&mut h).len(), 1);
}
