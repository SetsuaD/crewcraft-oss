//! T483 in the window: who writes in the open room is said above the message box, without moving it, and the window says
//! now and then that the person writes, not while a draft only stands there.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";

/// In the steps that `window` takes.
const FOUR_SECONDS: usize = 80;

type Harnessed = Harness<'static, Window>;

/// Signed in, with the room `general` open.
fn window(size: [f32; 2]) -> Harnessed {
    let mut h = Harness::builder()
        .with_size(size)
        .with_step_dt(0.05)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".into(), rooms: ["general", "other"].map(str::to_owned).to_vec() });
    h.state_mut().apply(Update::WritingOffered(true));
    h.run();
    // A phone shows the rooms first.
    if h.query_by_label("Message").is_none() {
        h.get_by_label("general").click();
        h.run();
    }
    h.state_mut().take_actions();
    h
}

fn told(h: &mut Harnessed, room: &str, people: &[&str]) {
    h.state_mut().apply(Update::Writing { room: room.into(), people: people.iter().map(|person| (*person).to_owned()).collect() });
    h.run();
}

/// How often the window said since the last call that the person writes in `room`.
fn said(h: &mut Harnessed, room: &str) -> usize {
    let actions = h.state_mut().take_actions();
    actions.iter().filter(|action| matches!(action, Action::Room(Command::Writing { room: of }) if of == room)).count()
}

fn write(h: &mut Harnessed, text: &str) {
    h.get_by_label("Message").type_text(text);
    h.run();
}

#[test]
fn who_writes_is_said_above_the_message_box() {
    for size in [[1100.0, 800.0], [390.0, 800.0]] {
        let mut h = window(size);
        let line = |cursor| Line { cursor, author: BO.into(), html: format!("<p>message {cursor}</p>"), edited: false };
        let shown = (1..=30).map(|cursor| Shown::Line(line(cursor))).collect();
        h.state_mut().apply(Update::Snapshot { room: "general".into(), shown });
        h.run();
        let places = |h: &Harnessed| ["message 30", "Message"].map(|label| h.get_by_label(label).rect());
        let before = places(&h);
        told(&mut h, "general", &[BO]);
        let line = h.get_by_label(&format!("{BO} is writing")).rect();
        assert!(line.bottom() <= before[1].top() && line.center().x < size[0] / 2.0, "{line:?} {before:?}");
        assert_eq!(places(&h), before, "nothing moves");
        told(&mut h, "general", &[BO, CY]);
        h.get_by_label(&format!("{BO} and {CY} are writing"));
        told(&mut h, "general", &[BO, CY, "dee@example.org"]);
        h.get_by_label("3 people are writing");
        told(&mut h, "other", &[BO]);
        assert!(h.query_by_label_contains("writing").is_none(), "it is another room");
        told(&mut h, "general", &[]);
        assert!(h.query_by_label_contains("writing").is_none());
    }
}

#[test]
fn the_window_says_now_and_then_that_the_person_writes() {
    let mut h = window([1100.0, 800.0]);
    h.get_by_label("Message").focus();
    h.run();
    assert_eq!(said(&mut h, "general"), 0, "looking at the box is not writing");
    write(&mut h, " ");
    assert_eq!(said(&mut h, "general"), 0);
    write(&mut h, "The");
    write(&mut h, " plans");
    assert_eq!(said(&mut h, "general"), 1);
    h.run_steps(FOUR_SECONDS);
    assert_eq!(said(&mut h, "general"), 0, "a draft that nobody changes is not writing");
    write(&mut h, " are");
    assert_eq!(said(&mut h, "general"), 1);

    // What is written after a message was sent is said at once.
    h.key_press(Key::Enter);
    h.run();
    h.state_mut().take_actions();
    write(&mut h, "And");
    assert_eq!(said(&mut h, "general"), 1);

    h.state_mut().apply(Update::WritingOffered(false));
    h.run_steps(FOUR_SECONDS);
    write(&mut h, " more");
    assert_eq!(said(&mut h, "general"), 0);
}
