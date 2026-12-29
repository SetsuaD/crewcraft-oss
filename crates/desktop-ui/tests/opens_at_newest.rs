//! A room opens at its newest message, whatever was scrolled before it: the list of rooms, which on a phone is on the
//! same screen, or another room. A list or a thread likewise starts at its own beginning.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Update, Window, fonts};
use crewcraft_proto::request::{ListedFile, SavedMessage};
use egui::{Event, Modifiers, MouseWheelSource, MouseWheelUnit, TouchPhase, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const DESKTOP: [f32; 2] = [1100.0, 640.0];
const PHONE: [f32; 2] = [390.0, 700.0];

/// Rooms "design" and "site" of 60 messages each, "site 1" to "site 60", and enough others for the list to scroll.
fn window(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    sign_in(&mut h);
    h
}

fn sign_in(h: &mut Harness<'_, Window>) {
    let mut rooms = vec!["design".to_owned(), "site".to_owned()];
    rooms.extend((10..40).map(|n| format!("team {n}")));
    h.state_mut().apply(Update::SignedIn { email: ME.into(), rooms });
    for room in ["design", "site"] {
        let line = |cursor| Shown::Line(Line { cursor, author: BO.into(), html: format!("<p>{room} {cursor}</p>"), edited: false });
        h.state_mut().apply(Update::Snapshot { room: room.into(), shown: (1..=60).map(line).collect() });
    }
    h.run_steps(4);
}

fn in_view(h: &Harness<'_, Window>, label: &str) -> bool {
    h.query_by_label(label).is_some_and(|node| h.ctx.content_rect().shrink(20.0).contains(node.rect().center()))
}

fn click(h: &mut Harness<'_, Window>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(6);
}

/// Turn the wheel over the middle of what is on the right, or of a phone's screen.
fn scroll(h: &mut Harness<'_, Window>, lines: f32) {
    let rect = h.ctx.content_rect();
    let at = if rect.width() > 600.0 { rect.center() + vec2(200.0, 0.0) } else { rect.center() };
    h.event(Event::PointerMoved(at));
    let wheel = Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: vec2(0.0, lines * 20.0),
        phase: TouchPhase::Move,
        source: MouseWheelSource::Unknown,
        modifiers: Modifiers::NONE,
    };
    h.event(wheel);
    h.run_steps(20);
}

#[test]
fn a_room_opens_at_its_newest_message() {
    for size in [DESKTOP, PHONE] {
        let mut h = window(size);
        let phone = size == PHONE;
        let open = |h: &mut Harness<'_, Window>, room: &str| {
            if phone && h.query_by_label("< Chats").is_some() {
                click(h, "< Chats");
            }
            click(h, room);
        };
        open(&mut h, "site");
        assert!(in_view(&h, "site 60"), "{size:?}: the first room opened");
        // Reading older messages, then another room and back.
        scroll(&mut h, 40.0);
        assert!(!in_view(&h, "site 60"), "{size:?}: scrolled up");
        open(&mut h, "design");
        assert!(in_view(&h, "design 60"), "{size:?}: another room");
        open(&mut h, "site");
        assert!(in_view(&h, "site 60"), "{size:?}: back in the first");
    }
}

#[test]
fn signing_in_again_opens_the_room_at_its_newest_message() {
    let mut h = window(DESKTOP);
    assert!(in_view(&h, "design 60"));
    scroll(&mut h, 40.0);
    assert!(!in_view(&h, "design 60"));
    click(&mut h, "Sign out");
    h.state_mut().apply(Update::SignedOut);
    h.run_steps(4);
    sign_in(&mut h);
    assert!(in_view(&h, "design 60"));
}

#[test]
fn what_is_being_read_stays_while_the_room_is_open() {
    let mut h = window(DESKTOP);
    click(&mut h, "site");
    scroll(&mut h, 40.0);
    let reading = (1..=60).map(|n| format!("site {n}")).find(|label| in_view(&h, label)).unwrap();
    // Another pane, and back to the chat.
    click(&mut h, "Saved");
    click(&mut h, "Chat");
    assert!(in_view(&h, &reading), "{reading}");
}

#[test]
fn a_list_starts_at_its_beginning_whatever_was_scrolled_before() {
    let mut h = window(DESKTOP);
    let file = |n: u8| ListedFile {
        file: [n; 16],
        room: "site".into(),
        cursor: 1,
        uploader: BO.into(),
        name: format!("plan-{n}.pdf"),
        size: 12,
        image: None,
    };
    click(&mut h, "Files");
    h.state_mut().apply(Update::Files { files: (1..=80).map(file).collect() });
    h.run_steps(4);
    scroll(&mut h, -30.0);
    assert!(!in_view(&h, "Save plan-1.pdf"));
    click(&mut h, "Saved");
    let saved = |n: u64| SavedMessage { room: "site".into(), cursor: n, author: BO.into(), html: format!("<p>kept {n}</p>"), edited: false };
    h.state_mut().apply(Update::SavedMessages { messages: (1..=40).map(saved).collect() });
    h.run_steps(4);
    assert!(in_view(&h, "kept 1"));
}
