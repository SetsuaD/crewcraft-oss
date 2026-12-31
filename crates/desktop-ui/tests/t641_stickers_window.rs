//! T641 in the window: a sticker is found and put on the next message by keyboard, one is made from a picture in a message, and
//! one is taken away after a question. Only the pictures that can be seen are asked for.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::stickers::{Kind, Sticker};
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, FileChip, Update, Window, fonts};
use crewcraft_ui_model::Command;
use crewcraft_ui_model::library;
use crewcraft_ui_model::stickers::{Ask, News};
use egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ROOM: &str = "general";

type Harnessed = Harness<'static, Window>;

fn sticker(number: u8, name: &str, may_remove: bool) -> Sticker {
    let by = "bo@example.org".into();
    Sticker { file: [number; 16], name: name.into(), kind: Kind::Gif, by, size: 700, width: 40, height: 30, may_remove }
}

fn some() -> Vec<Sticker> {
    vec![sticker(1, "Coffee", false), sticker(2, "Party", true), sticker(3, "Thanks", true)]
}

/// Message 1 of the room has a picture and a text file.
fn window(size: [f32; 2], offered: bool) -> Harnessed {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let chip = |number, name: &str| FileChip { file: [number; 16], name: name.into(), size: 900 };
    let line = Shown::Line(Line { cursor: 1, author: "bo@example.org".into(), html: "<p>Look</p>".into(), edited: false });
    for update in [
        Update::SignedIn { email: "ana@example.org".into(), rooms: vec![ROOM.into()] },
        Update::Stickers(News::Offered(offered)),
        Update::Snapshot { room: ROOM.into(), shown: vec![line] },
        Update::Attachments { room: ROOM.into(), files: vec![(1, vec![chip(80, "north gate.png"), chip(81, "list.txt")])] },
    ] {
        h.state_mut().apply(update);
    }
    h.run();
    if size[0] < 600.0 {
        assert!(h.state_mut().open_notified(ROOM));
        h.run();
    }
    h.state_mut().take_actions();
    h
}

fn tell(h: &mut Harnessed, news: News) {
    h.state_mut().apply(Update::Stickers(news));
    h.run();
}

fn press(h: &mut Harnessed, label: &str) {
    h.get_by_label(label).focus();
    h.run();
    key(h, Key::Enter);
}

fn key(h: &mut Harnessed, key: Key) {
    h.key_press(key);
    h.run();
}

fn asked(h: &mut Harnessed) -> Vec<Command> {
    let command = |action| if let Action::Room(command) = action { Some(command) } else { None };
    h.state_mut().take_actions().into_iter().filter_map(command).collect()
}

fn picker(size: [f32; 2], all: Vec<Sticker>) -> Harnessed {
    let mut h = window(size, true);
    press(&mut h, "Stickers");
    assert!(asked(&mut h).contains(&Command::Stickers(Ask::List)));
    tell(&mut h, News::All(Ok(all)));
    h
}

#[test]
fn a_sticker_is_found_and_put_on_the_message_by_keyboard() {
    let mut h = picker([1000.0, 700.0], some());
    assert!(h.get_by_label("Find").is_focused());
    h.get_by_label("Find").type_text("par");
    h.run();
    assert!(h.query_by_label("Coffee").is_none());
    asked(&mut h);
    key(&mut h, Key::Tab);
    assert!(h.get_by_label("Party").is_focused());
    key(&mut h, Key::Enter);
    let attach = library::Ask::Attach { room: ROOM.into(), file: [2; 16], name: "Party.gif".into(), size: 700 };
    assert_eq!(asked(&mut h), [Command::Library(attach)]);
    assert!(h.query_by_label("Find").is_none(), "the dialog is closed");
    assert!(h.state().announcement().unwrap().contains("Party"));
    assert!(h.get_by_label("Message").is_focused());
}

#[test]
fn a_picture_in_a_message_becomes_a_sticker_and_a_text_file_does_not() {
    let mut h = window([1000.0, 700.0], true);
    h.get_by_label_contains("Look").focus();
    h.run();
    key(&mut h, Key::Enter);
    assert!(h.query_by_label("Make a sticker of list.txt").is_none());
    press(&mut h, "Make a sticker of north gate.png");
    assert!(h.get_by_label("Name").is_focused());
    h.key_press_modifiers(egui::Modifiers::CTRL | egui::Modifiers::COMMAND, Key::A);
    h.get_by_label("Name").type_text("a/b");
    h.run();
    asked(&mut h);
    key(&mut h, Key::Enter);
    assert_eq!(asked(&mut h), [], "that is no name");
    assert!(h.query_by_label_contains("Write a name without").is_some());
    h.key_press_modifiers(egui::Modifiers::CTRL | egui::Modifiers::COMMAND, Key::A);
    h.get_by_label("Name").type_text("Gate");
    h.run();
    key(&mut h, Key::Enter);
    let add = Command::Stickers(Ask::Add { file: [80; 16], name: "Gate".into() });
    assert_eq!(asked(&mut h), std::slice::from_ref(&add));
    // Refused: what was written stays, to be mended.
    tell(&mut h, News::Added(Err("There is a sticker with that name.".into())));
    assert!(h.query_by_label("There is a sticker with that name.").is_some() && h.get_by_label("Name").is_focused());
    press(&mut h, "Make it");
    assert_eq!(asked(&mut h), [add]);
    tell(&mut h, News::Added(Ok(())));
    assert!(h.query_by_label("Name").is_none());
    assert_eq!(h.state().announcement(), Some("Gate is a sticker now."));
}

#[test]
fn one_is_taken_away_after_a_question_and_only_by_who_may() {
    let mut h = picker([1000.0, 700.0], some());
    press(&mut h, "Take some away");
    asked(&mut h);
    h.get_by_label("Coffee, take away").click();
    h.run();
    assert!(h.query_by_label("Take it away").is_none(), "that one is somebody else's");
    press(&mut h, "Party, take away");
    assert!(h.get_by_label("Keep it").is_focused());
    key(&mut h, Key::Enter);
    assert!(asked(&mut h).is_empty() && h.get_by_label("Party, take away").is_focused());
    key(&mut h, Key::Enter);
    press(&mut h, "Take it away");
    assert_eq!(asked(&mut h), [Command::Stickers(Ask::Remove { file: [2; 16] })]);
    tell(&mut h, News::Removed(Ok(())));
    tell(&mut h, News::All(Ok(vec![sticker(1, "Coffee", false)])));
    assert!(h.query_by_label("It is not a sticker any more.").is_some() && h.query_by_label("Party, take away").is_none());
    press(&mut h, "Stop taking away");
    assert!(h.query_by_label("Take some away").is_none(), "there is none that they may");
    key(&mut h, Key::Escape);
    assert!(h.query_by_label("Find").is_none() && h.get_by_label("Stickers").is_focused());
}

#[test]
fn only_the_pictures_that_are_seen_are_asked_for_and_they_go_with_the_dialog() {
    let many: Vec<Sticker> = (1..=60).map(|number| sticker(number, &format!("n{number:02}"), false)).collect();
    let mut h = picker([1000.0, 600.0], many);
    let wanted = |h: &mut Harnessed| {
        let of = |command: Command| if let Command::Preview { file, size: 700 } = command { Some(file[0]) } else { None };
        asked(h).into_iter().filter_map(of).collect::<Vec<u8>>()
    };
    let first = wanted(&mut h);
    assert!(first.contains(&1) && !first.contains(&60), "{first:?}");
    h.get_by_label("n60").focus();
    h.run();
    h.run();
    let next = wanted(&mut h);
    assert!(next.contains(&60) && !next.contains(&1), "nothing is asked for twice: {next:?}");
    assert_eq!(h.state().sticker_pictures().len(), first.len() + next.len());
    key(&mut h, Key::Escape);
    assert!(h.state().sticker_pictures().is_empty() && !h.state().previewed(&[1; 16]));
    press(&mut h, "Stickers");
    tell(&mut h, News::All(Ok(some())));
    assert!(wanted(&mut h).contains(&1), "and are asked for again");
}

#[test]
fn a_full_message_takes_no_sticker_and_an_error_and_an_empty_list_are_said() {
    let mut h = window([1000.0, 700.0], true);
    for number in 100..100 + crewcraft_proto::push::MAX_ATTACHMENTS as u8 {
        let file = FileChip { file: [number; 16], name: format!("{number}.txt"), size: 1 };
        h.state_mut().apply(Update::Uploaded { room: ROOM.into(), file });
    }
    h.run();
    press(&mut h, "Stickers");
    assert!(h.query_by_label("Loading stickers...").is_some());
    tell(&mut h, News::All(Ok(some())));
    asked(&mut h);
    press(&mut h, "Party");
    assert!(asked(&mut h).is_empty() && h.query_by_label_contains("files already").is_some());
    key(&mut h, Key::Escape);
    press(&mut h, "Stickers");
    tell(&mut h, News::All(Err("Not connected.".into())));
    assert!(h.query_by_label("Not connected.").is_some() && h.query_by_label("Loading stickers...").is_none());
    tell(&mut h, News::All(Ok(Vec::new())));
    assert!(h.query_by_label_contains("There are none yet").is_some());
}

#[test]
fn a_phone_has_them_and_a_server_without_them_shows_nothing_of_them() {
    let mut h = picker([390.0, 780.0], some());
    let (coffee, screen) = (h.get_by_label("Coffee").rect(), h.ctx.content_rect());
    assert!(screen.contains_rect(coffee) && coffee.height() >= 44.0);
    h.get_by_label("Thanks").click();
    h.run();
    assert!(asked(&mut h).iter().any(|command| matches!(command, Command::Library(library::Ask::Attach { file, .. }) if *file == [3; 16])));
    let mut h = window([1000.0, 700.0], false);
    h.get_by_label_contains("Look").focus();
    h.run();
    key(&mut h, Key::Enter);
    assert!(h.query_by_label("Stickers").is_none() && h.query_by_label("Make a sticker of north gate.png").is_none());
}

fn gif() -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = image::codecs::gif::GifEncoder::new(&mut out);
    for color in [[255, 0, 0, 255], [0, 0, 255, 255]] {
        let delay = image::Delay::from_numer_denom_ms(50, 1);
        encoder.encode_frame(image::Frame::from_parts(image::RgbaImage::from_pixel(40, 30, image::Rgba(color)), 0, 0, delay)).unwrap();
    }
    drop(encoder);
    out
}

#[test]
fn a_sticker_moves_only_while_the_keyboard_is_on_it() {
    let mut h = picker([1000.0, 700.0], some());
    h.state_mut().apply(Update::Preview { file: [2; 16], bytes: gif() });
    let watch = |h: &mut Harnessed| {
        let before = h.state().picture_moves(&[2; 16]).unwrap().0;
        for _ in 0..20 {
            h.step();
        }
        h.state().picture_moves(&[2; 16]).unwrap().0 - before
    };
    h.step();
    assert_eq!(watch(&mut h), 0);
    h.get_by_label("Party").focus();
    h.step();
    assert!(watch(&mut h) > 1);
}
