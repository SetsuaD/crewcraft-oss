//! T484 in the window: the app is told what the person reads as it arrives: the open room up to its newest message, while
//! that is in view and the window has the keyboard, and nothing otherwise.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::{Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, TouchPhase, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

type Harnessed = Harness<'static, Window>;

/// `room` has messages 1 to `newest`.
fn messages(h: &mut Harnessed, room: &str, newest: u64) {
    let line = |cursor| Line { cursor, author: "bo@example.org".into(), html: format!("<p>message {cursor}</p>"), edited: false };
    h.state_mut().apply(Update::Snapshot { room: room.into(), shown: (1..=newest).map(|cursor| Shown::Line(line(cursor))).collect() });
}

/// Signed in, with the first of two rooms of 60 messages open.
fn window(size: [f32; 2], offered: bool) -> Harnessed {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".into(), rooms: ["general", "other"].map(str::to_owned).to_vec() });
    h.state_mut().apply(Update::PresenceOffered(offered));
    for room in ["general", "other"] {
        messages(&mut h, room, 60);
    }
    h.run_steps(6);
    h
}

fn click(h: &mut Harnessed, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(6);
}

/// Turn the wheel over the conversation.
fn scroll(h: &mut Harnessed, points: f32) {
    let rect = h.ctx.content_rect();
    h.event(Event::PointerMoved(if rect.width() > 600.0 { rect.center() + vec2(200.0, 0.0) } else { rect.center() }));
    h.event(Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: vec2(0.0, points),
        phase: TouchPhase::Move,
        source: MouseWheelSource::Unknown,
        modifiers: Modifiers::NONE,
    });
    h.run_steps(20);
}

/// What the window said since the last call that the person looks at.
fn named(h: &mut Harnessed) -> Vec<Option<(String, u64)>> {
    let actions = h.state_mut().take_actions();
    actions.into_iter().filter_map(|action| if let Action::Room(Command::Looking { at }) = action { Some(at) } else { None }).collect()
}

fn general(through: u64) -> Vec<Option<(String, u64)>> {
    vec![Some(("general".to_owned(), through))]
}

#[test]
fn the_app_knows_which_room_is_being_read() {
    for size in [[1100.0, 800.0], [390.0, 800.0]] {
        let mut h = window(size, true);
        let phone = size[0] < 600.0;
        if phone {
            assert!(named(&mut h).is_empty(), "the list of rooms is in front");
            click(&mut h, "general");
        }
        assert_eq!(named(&mut h), general(60));
        h.run_steps(6);
        assert!(named(&mut h).is_empty(), "said once");

        messages(&mut h, "general", 61);
        h.run_steps(6);
        assert_eq!(named(&mut h).pop(), general(61).pop());

        scroll(&mut h, 400.0);
        assert_eq!(named(&mut h), [None], "the newest messages are out of view");
        messages(&mut h, "general", 62);
        h.run_steps(6);
        assert!(named(&mut h).is_empty(), "nor is one that arrives there");
        scroll(&mut h, -4000.0);
        assert_eq!(named(&mut h), general(62));

        h.input_mut().focused = false;
        h.run_steps(3);
        assert_eq!(named(&mut h), [None], "another program has the keyboard");
        h.input_mut().focused = true;
        h.run_steps(3);
        assert_eq!(named(&mut h), general(62));

        if phone {
            h.key_press(Key::BrowserBack);
            h.run_steps(6);
        } else {
            click(&mut h, "Calendar");
        }
        assert_eq!(named(&mut h), [None], "something else is in front");
        assert!(named(&mut window(size, false)).is_empty(), "a server that does not say who is there");
    }
}
