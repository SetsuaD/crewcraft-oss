//! T644: a picture of a message or of the Files area as large as the window: fetched whole, closer and further away, the
//! others of the same place before and after it, by mouse and by keyboard.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::file_pages::{PagedFile, Place};
use crewcraft_client_core::find::Place as Message;
use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, FileChip, Update, Window, fonts};
use crewcraft_ui_model::{Command, MAX_PREVIEW_BYTES, MAX_VIEW_BYTES};
use egui::{Key, Rect};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable};
use image::{ImageFormat, RgbImage};

const ROOM: &str = "general";
const BO: &str = "bo@example.org";

type Harnessed = Harness<'static, Window>;

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    RgbImage::new(width, height).write_to(&mut out, ImageFormat::Png).unwrap();
    out.into_inner()
}

fn chip(file: u8, name: &str, size: u64) -> FileChip {
    FileChip { file: [file; 16], name: name.into(), size }
}

/// A room with three messages: a picture with a document, a picture too large to stand under its message, and one of them
/// that is too large for anything.
fn window(size: [f32; 2]) -> Harnessed {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".into(), rooms: vec![ROOM.into()] });
    let line = |cursor, text: &str| Shown::Line(Line { cursor, author: BO.into(), html: format!("<p>{text}</p>"), edited: false });
    h.state_mut().apply(Update::Snapshot { room: ROOM.into(), shown: vec![line(5, "the gate"), line(6, "the yard"), line(7, "the map")] });
    let files = vec![
        (5, vec![chip(1, "gate.png", 700), chip(9, "plan.pdf", 700)]),
        (6, vec![chip(2, "yard.jpg", MAX_PREVIEW_BYTES + 1)]),
        (7, vec![chip(3, "map.png", MAX_VIEW_BYTES + 1)]),
    ];
    h.state_mut().apply(Update::Attachments { room: ROOM.into(), files });
    h.run();
    if size != [1000.0, 700.0] {
        assert!(h.state_mut().open_notified(ROOM));
        h.run();
    }
    fetched(&mut h, 1, png(1600, 1200));
    h.state_mut().take_actions();
    h
}

fn fetched(h: &mut Harnessed, file: u8, bytes: Vec<u8>) {
    h.state_mut().apply(Update::Preview { file: [file; 16], bytes });
    h.run();
}

fn press(h: &mut Harnessed, label: &str) {
    h.get_by_label(label).focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
}

/// The files that were asked for to be shown.
fn asked(h: &mut Harnessed) -> Vec<u8> {
    let fetches = |action| if let Action::Room(Command::Preview { file, .. }) = action { Some(file[0]) } else { None };
    h.state_mut().take_actions().into_iter().filter_map(fetches).collect()
}

/// Where the largest picture with this name is.
fn picture(h: &Harnessed, name: &str) -> Rect {
    let all = h.get_all_by_label(name).filter(|node| node.accesskit_node().role() == egui::accesskit::Role::Image);
    all.map(|node| node.rect()).max_by(|a, b| a.area().total_cmp(&b.area())).unwrap()
}

#[test]
fn a_picture_fills_the_window_and_the_others_follow() {
    let mut h = window([1000.0, 700.0]);
    let small = picture(&h, "gate.png");
    assert!(h.query_by_label("View plan.pdf").is_none() && h.query_by_label("View map.png").is_none());
    press(&mut h, "View gate.png");
    assert_eq!(asked(&mut h), [1], "whole, as the small one is not kept so");
    assert!(h.query_by_label("gate.png, 1 of 2").is_some() && h.query_by_label("Opening the picture...").is_some());
    fetched(&mut h, 1, png(1600, 1200));
    let whole = picture(&h, "gate.png");
    assert!(whole.width() > small.width() * 1.5 && h.ctx.content_rect().contains_rect(whole));
    assert!((whole.aspect_ratio() - 4.0 / 3.0).abs() < 0.01);

    press(&mut h, "Next");
    assert_eq!(asked(&mut h), [2], "also one that is too large to stand under its message");
    fetched(&mut h, 2, b"nothing".to_vec());
    assert!(h.query_by_label_contains("cannot be shown here").is_some());
    press(&mut h, "Next");
    assert!(h.query_by_label("gate.png, 1 of 2").is_some() && asked(&mut h) == [1], "round again");
    // What was fetched for the one before is not taken for this one.
    fetched(&mut h, 2, png(30, 30));
    assert!(h.query_by_label("Opening the picture...").is_some());

    press(&mut h, "Save");
    let saves = |action| if let Action::Room(Command::Save { name, .. }) = action { Some(name) } else { None };
    assert_eq!(h.state_mut().take_actions().into_iter().find_map(saves).as_deref(), Some("gate.png"));
    h.key_press(Key::Escape);
    h.run();
    assert!(h.query_by_label("Zoom in").is_none() && h.get_by_label("View gate.png").is_focused());
}

#[test]
fn closer_with_the_buttons_and_about_with_the_arrows() {
    let mut h = window([1000.0, 700.0]);
    // A click on the small one opens it too.
    h.get_by_label("gate.png").click();
    h.run();
    fetched(&mut h, 1, png(1600, 1200));
    let whole = picture(&h, "gate.png");
    press(&mut h, "Zoom out");
    assert_eq!(picture(&h, "gate.png"), whole, "no smaller than the whole of it");
    press(&mut h, "Zoom in");
    press(&mut h, "Zoom in");
    let close = picture(&h, "gate.png");
    assert!(close.width() > whole.width() * 2.0);
    assert!(close.center().distance(whole.center()) < 2.0, "what was in the middle stays there: {whole:?} {close:?}");
    let middle = h.get_all_by_label("gate.png").last().unwrap();
    middle.focus();
    h.run();
    h.key_press(Key::ArrowRight);
    h.key_press(Key::ArrowDown);
    h.run();
    let moved = picture(&h, "gate.png");
    assert!(moved.left() < close.left() && moved.top() < close.top(), "{close:?} {moved:?}");
    press(&mut h, "Zoom out");
    press(&mut h, "Zoom out");
    assert_eq!(picture(&h, "gate.png"), whole);
}

#[test]
fn on_a_phone_it_fits_between_the_edges() {
    for size in [[360.0, 740.0], [780.0, 380.0]] {
        let mut h = window(size);
        press(&mut h, "View gate.png");
        fetched(&mut h, 1, png(1600, 1200));
        let (screen, whole, close) = (h.ctx.content_rect(), picture(&h, "gate.png"), h.get_by_label("Close").rect());
        assert!(screen.contains_rect(whole) && screen.contains_rect(close) && close.height() >= 44.0, "{size:?} {whole:?} {close:?}");
        assert!(!whole.intersects(close));
        h.key_press(Key::BrowserBack);
        h.run();
        assert!(h.query_by_label("Zoom in").is_none());
    }
}

#[test]
fn the_files_area_shows_its_pictures() {
    let mut h = window([1000.0, 700.0]);
    h.state_mut().apply(Update::FilePagesOffered(true));
    h.run();
    press(&mut h, "Files");
    let ask =
        h.state_mut().take_actions().into_iter().find_map(|action| if let Action::Room(Command::FindFiles(ask)) = action { Some(ask) } else { None });
    let file = |cursor: u8, name: &str| {
        let message = Message { sent_ms: 1_800_000_000_000, room: ROOM.into(), cursor: cursor.into() };
        PagedFile { place: Place { message, nth: 0 }, file: [cursor; 16], sender: BO.into(), name: name.into(), size: 2048 }
    };
    let found = vec![file(21, "roof.webp"), file(22, "list.txt"), file(23, "door.png")];
    h.state_mut().apply(Update::FilePage { ask: ask.unwrap(), answer: Ok((found, false)) });
    h.run();
    assert!(h.query_by_label("View list.txt").is_none());
    press(&mut h, "View door.png");
    assert!(h.query_by_label("door.png, 2 of 2").is_some());
    press(&mut h, "Previous");
    assert_eq!(asked(&mut h), [23, 21]);
    press(&mut h, "Close");
    assert!(h.get_by_label("View door.png").is_focused());
}

#[test]
fn a_drag_moves_it_and_the_next_is_whole_again() {
    let mut h = window([1000.0, 700.0]);
    press(&mut h, "View gate.png");
    fetched(&mut h, 1, png(1600, 1200));
    press(&mut h, "Zoom in");
    let close = picture(&h, "gate.png");
    let from = h.ctx.content_rect().center();
    h.drag_at(from);
    h.step();
    h.hover_at(from + egui::vec2(-60.0, -40.0));
    h.step();
    h.drop_at(from + egui::vec2(-60.0, -40.0));
    h.run();
    let moved = picture(&h, "gate.png").center() - close.center();
    assert!(moved.x < -20.0 && moved.y < -20.0, "{moved:?}");
    // The next one is whole again.
    press(&mut h, "Next");
    fetched(&mut h, 2, png(1600, 1200));
    assert!(h.ctx.content_rect().contains_rect(picture(&h, "yard.jpg")));
}

#[test]
fn what_arrives_for_the_message_serves_both() {
    let mut h = window([1000.0, 700.0]);
    h.state_mut().apply(Update::Attachments { room: ROOM.into(), files: vec![(7, vec![chip(4, "late.png", 700)])] });
    h.run();
    press(&mut h, "View late.png");
    fetched(&mut h, 4, png(1600, 1200));
    assert!(picture(&h, "late.png").width() > 400.0);
    press(&mut h, "Close");
    assert!(picture(&h, "late.png").width() > 100.0, "and under its message");
}
