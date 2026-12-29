//! T472: a picture pasted into the message box, such as a screenshot, is attached to the message; pasted anywhere else, the
//! window says where it goes.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::pasted::png;
use crewcraft_desktop_ui::{Action, Clock, FileChip, Update, Window, decode_preview, fonts};
use crewcraft_ui_model::Command;
use egui::accesskit::Role;
use egui::{Color32, ColorImage, Event};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ROOM: &str = "general";
const ONLY_NEW: &str = "A picture can be pasted only into a new message.";

fn chat() -> Harness<'static, Window> {
    let mut window = Window::new();
    // 2026-12-27 20:07:05 UTC, six hours behind it.
    window.set_clock(Clock { now_ms: || 1_798_402_025_000, offset_seconds: |_| -6 * 3600 });
    window.apply(Update::SignedIn { email: "ana@example.org".into(), rooms: vec![ROOM.into()] });
    let builder = Harness::builder().with_size([1100.0, 700.0]).with_context_setup(|ctx| ctx.set_fonts(fonts()));
    let mut h = builder.build_ui_state(|ui, window: &mut Window| window.ui(ui), window);
    h.run();
    h.state_mut().take_actions();
    h
}

fn picture() -> Arc<ColorImage> {
    Arc::new(ColorImage::filled([4, 3], Color32::from_rgb(10, 200, 30)))
}

fn paste(h: &mut Harness<'_, Window>) -> Vec<Action> {
    h.event(Event::PasteImage(picture()));
    h.run();
    h.state_mut().take_actions()
}

fn attached(n: u8) -> Update {
    Update::Uploaded { room: ROOM.into(), file: FileChip { file: [n; 16], name: "picture.png".into(), size: 900 } }
}

#[test]
fn a_pasted_picture_goes_with_the_message() {
    let mut h = chat();
    let composer = h.get_by_label("Message");
    composer.focus();
    composer.type_text("look");
    h.run();
    let wanted = Action::AttachPicture { room: ROOM.into(), name: "picture-2026-12-27-140705.png".into(), picture: picture() };
    assert_eq!(paste(&mut h), [wanted]);
    assert!(h.get_by_label("Message").is_focused());
    // The message waits for it.
    h.get_by_label("Adding 1 file…");
    assert!(h.get_by_role_and_label(Role::Button, "Send").accesskit_node().is_disabled());
    h.state_mut().apply(attached(1));
    h.run();
    assert!(h.query_by_label("Adding 1 file…").is_none());
    h.get_by_label("Remove picture.png");
    h.get_by_role_and_label(Role::Button, "Send").click();
    h.run();
    let post = Command::PostFiles { room: ROOM.into(), text: "look".into(), files: vec![[1; 16]] };
    assert_eq!(h.state_mut().take_actions(), [Action::Room(post)]);
}

#[test]
fn pasted_elsewhere_it_goes_nowhere_and_the_window_says_so() {
    let mut h = chat();
    // With the focus on no text it is meant for the message.
    assert_eq!(paste(&mut h).len(), 1);
    h.state_mut().apply(attached(1));
    h.get_by_label("Search messages").focus();
    h.run();
    assert_eq!(paste(&mut h), []);
    h.get_by_label(ONLY_NEW);
}

#[test]
fn a_message_being_edited_takes_no_picture() {
    let mut h = chat();
    let line = Line { cursor: 5, author: "ana@example.org".into(), html: "<p>my first try</p>".into(), edited: false };
    h.state_mut().apply(Update::Snapshot { room: ROOM.into(), shown: vec![Shown::Line(line)] });
    h.run();
    h.get_by_label("my first try").click();
    h.run();
    h.get_by_label("Edit").click();
    h.run();
    h.state_mut().take_actions();
    h.get_by_label("Message").focus();
    h.run();
    assert_eq!(paste(&mut h), []);
    h.get_by_label(ONLY_NEW);
}

#[test]
fn a_message_that_is_full_takes_no_more() {
    let mut h = chat();
    for n in 0..9 {
        h.state_mut().apply(attached(n));
    }
    h.run();
    assert_eq!(paste(&mut h).len(), 1);
    // The one on its way counts.
    assert_eq!(paste(&mut h), []);
    h.get_by_label("A message takes at most 10 files.");
}

#[test]
fn the_file_has_the_same_pixels() {
    for corner in [Color32::RED, Color32::TRANSPARENT, Color32::from_rgba_unmultiplied(255, 0, 0, 128)] {
        let mut image = ColorImage::filled([5, 2], Color32::from_rgb(1, 2, 3));
        image.pixels_mut()[0] = corner;
        assert_eq!(decode_preview(&png(&image).unwrap()).unwrap().pixels(), image.pixels());
    }
    assert!(png(&ColorImage::filled([0, 0], Color32::RED)).is_none());
}
