//! T586: what the chat says at its edge moves nothing in the wide window, an announcement goes after a while in which
//! the person could read it, and a problem stays until it is dismissed.
#![allow(clippy::unwrap_used)]

use crewcraft_desktop_ui::{Update, Window, fonts};
use egui::{Event, Key};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const NEWS: &str = "New messages in general: 2 unread";
const PROBLEM: &str = "The microphone cannot be used: no input device was found on this computer.";

fn chat(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".to_owned(), rooms: vec!["general".to_owned(), "design".to_owned()] });
    h.run();
    h
}

fn news(h: &mut Harness<'_, Window>) {
    h.state_mut().apply(Update::Unread { room: "general".into(), unread: 2 });
    h.run();
    h.get_by_label(NEWS);
}

/// Let `seconds` pass, with the frames the window asks for.
fn wait(h: &mut Harness<'_, Window>, seconds: u32) {
    for _ in 0..seconds {
        let time = h.ctx.time();
        h.input_mut().time = Some(time + 1.0);
        h.step();
    }
}

#[test]
fn nothing_moves_when_something_is_said() {
    let mut h = chat([1100.0, 700.0]);
    let place = |h: &Harness<'_, Window>| (h.get_by_label("Message").rect(), h.get_by_label("Search").rect());
    let before = place(&h);
    news(&mut h);
    h.state_mut().apply(Update::Failed(PROBLEM.to_owned()));
    h.run();
    assert_eq!(place(&h), before);
    // All of it is over the tabs and the room list, not over what the person writes.
    let attach = h.get_by_label("Attach file").rect();
    for said in [h.get_by_label(PROBLEM).rect(), h.get_by_label("Dismiss").rect(), h.get_by_label(NEWS).rect()] {
        assert!(said.right() < attach.left(), "{said:?} {attach:?}");
    }
}

#[test]
fn an_announcement_goes_once_it_could_be_read() {
    let mut h = chat([1100.0, 700.0]);
    news(&mut h);
    wait(&mut h, 5);
    assert_eq!(h.state().announcement(), Some(NEWS), "too soon to have read it");
    // Without the keyboard the person may be looking elsewhere, and out of sight nothing is drawn.
    h.event(Event::WindowFocused(false));
    h.input_mut().focused = false;
    wait(&mut h, 30);
    h.input_mut().focused = true;
    let time = h.ctx.time();
    h.input_mut().time = Some(time + 600.0);
    h.step();
    assert_eq!(h.state().announcement(), Some(NEWS), "it went unread");
    wait(&mut h, 10);
    assert_eq!(h.state().announcement(), None);
    h.run();
    assert!(h.query_by_label(NEWS).is_none());
}

#[test]
fn an_announcement_stays_while_the_pointer_is_on_it() {
    let mut h = chat([1100.0, 700.0]);
    news(&mut h);
    h.get_by_label(NEWS).hover();
    h.run();
    wait(&mut h, 30);
    assert_eq!(h.state().announcement(), Some(NEWS));
}

#[test]
fn a_problem_stays_until_it_is_dismissed_by_keyboard() {
    for size in [[1100.0, 700.0], [390.0, 844.0]] {
        let mut h = chat(size);
        h.state_mut().apply(Update::Failed(PROBLEM.to_owned()));
        h.run();
        wait(&mut h, 60);
        assert_eq!(h.state().notice(), Some(PROBLEM));
        h.get_by_label("Dismiss").focus();
        h.run();
        h.key_press(Key::Enter);
        h.run();
        assert_eq!(h.state().notice(), None);
        assert!(h.query_by_label("Dismiss").is_none());
        if size[0] > 600.0 {
            assert!(h.get_by_label("Message").is_focused(), "the keyboard went nowhere");
        }
    }
}

#[test]
fn on_a_phone_the_button_is_large_enough_and_covers_nothing() {
    let mut h = chat([390.0, 844.0]);
    let before = h.get_by_label("design").rect();
    h.state_mut().apply(Update::Failed(PROBLEM.to_owned()));
    h.run();
    let dismiss = h.get_by_label("Dismiss").rect();
    assert!(dismiss.height() >= 44.0 && dismiss.width() > dismiss.height(), "{dismiss:?}");
    assert!(dismiss.right() < 390.0);
    assert!(h.get_by_label("design").rect().top() > before.top());
}
