//! T514 in the window: a file saved on a computer can be opened or shown in its folder, from the corner that names it and
//! from the Ctrl+K box. A file the app does not open says so and has no Open.
#![allow(clippy::unwrap_used)]

use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

type Harnessed = Harness<'static, Window>;

fn window(size: [f32; 2]) -> Harnessed {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".to_owned(), rooms: vec!["general".to_owned(), "plans".to_owned()] });
    h.run();
    if size[0] < 600.0 {
        press(&mut h, "general");
    }
    h.state_mut().take_actions();
    h
}

fn saved(h: &mut Harnessed, name: &str, opens: bool) {
    h.state_mut().apply(Update::Done(format!("Saved to /home/ana/Downloads/{name}")));
    h.state_mut().apply(Update::FileSaved { name: name.to_owned(), opens });
    h.run();
    h.state_mut().take_actions();
}

fn press(h: &mut Harnessed, label: &str) {
    h.get_by_label(label).click();
    h.run();
}

/// What Ctrl+K offers for `typed`, by its whole text, and whether pressing Enter there asked for something.
fn command(h: &mut Harnessed, typed: &str) -> Vec<Action> {
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::CTRL, Key::K);
    h.run();
    h.get_by_label("Room, person or command").type_text(typed);
    h.run();
    h.key_press(Key::Enter);
    h.run();
    let actions = h.state_mut().take_actions();
    h.key_press(Key::Escape);
    h.run();
    actions
}

#[test]
fn a_saved_file_is_opened_or_shown_in_its_folder() {
    let mut h = window([1000.0, 640.0]);
    assert_eq!(command(&mut h, "file you saved last"), [], "nothing was saved yet");
    h.get_by_label("Message").focus();
    h.run();

    saved(&mut h, "plan.pdf", true);
    assert!(h.get_by_label("Message").is_focused(), "a save does not take the keyboard away");
    h.get_by_label("Saved to /home/ana/Downloads/plan.pdf");
    press(&mut h, "Open plan.pdf");
    press(&mut h, "Show in folder, plan.pdf");
    assert_eq!(h.state_mut().take_actions(), [Action::OpenSaved, Action::ShowSaved]);

    // By keyboard.
    h.get_by_label("Open plan.pdf").focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state_mut().take_actions(), [Action::OpenSaved]);

    // Put away, the row is gone and the keyboard goes on in the message box; the commands stay.
    h.get_by_label("Close, plan.pdf").focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(h.query_by_label("Open plan.pdf").is_none());
    assert!(h.get_by_label("Message").is_focused());
    assert_eq!(command(&mut h, "Open the file you saved last"), [Action::OpenSaved]);
    assert_eq!(command(&mut h, "Show the file you saved last"), [Action::ShowSaved]);

    // The next one is the newest, until the person goes to another room or signs out.
    saved(&mut h, "map.png", true);
    h.get_by_label("Open map.png");
    press(&mut h, "plans");
    assert!(h.query_by_label("Open map.png").is_none());

    // A line that comes above the row does not take the keyboard off it.
    h.state_mut().apply(Update::FileSaved { name: "roof.pdf".to_owned(), opens: true });
    h.run();
    h.get_by_label("Open roof.pdf").focus();
    h.run();
    h.state_mut().apply(Update::Done("Something else.".to_owned()));
    h.run();
    assert!(h.get_by_label("Open roof.pdf").is_focused());
    h.state_mut().take_actions();
    h.state_mut().apply(Update::SignedOut);
    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".to_owned(), rooms: vec!["general".to_owned()] });
    h.run();
    h.state_mut().take_actions();
    assert_eq!(command(&mut h, "Open the file you saved last"), [], "somebody else may sign in here");
}

/// A save moves nothing in a wide window, however long the file's name is, and covers nothing of the message box.
#[test]
fn a_save_moves_nothing_in_a_wide_window() {
    let mut h = window([1000.0, 640.0]);
    let place = |h: &Harnessed| (h.get_by_label("Message").rect(), h.get_by_label("Search").rect());
    let before = place(&h);
    let name = format!("{}.pdf", "minutes of the meeting about the roof ".repeat(5));
    for opens in [true, false] {
        saved(&mut h, &name, opens);
        assert_eq!(place(&h), before);
        let attach = h.get_by_label("Attach file").rect();
        assert!(h.get_by_label(&name).rect().right() < attach.left(), "the name is cut short");
        for part in ["Show in folder,", "Close,"] {
            let button = h.get_by_label(&format!("{part} {name}")).rect();
            assert!(button.right() < attach.left() && button.width() > button.height(), "{part} {button:?} {attach:?}");
        }
    }
    // The words go after a while. What can be done with the file stays until it is put away.
    for _ in 0..30 {
        let time = h.ctx.time();
        h.input_mut().time = Some(time + 1.0);
        h.step();
    }
    assert_eq!(h.state().announcement(), None);
    assert_eq!(place(&h), before);
    press(&mut h, &format!("Close, {name}"));
    assert!(h.query_by_label(&format!("Show in folder, {name}")).is_none());
}

#[test]
fn a_file_the_app_does_not_open_has_only_its_folder() {
    let mut h = window([1000.0, 640.0]);
    saved(&mut h, "plan.pdf", true);
    saved(&mut h, "setup.exe", false);
    assert!(h.query_by_label("Open setup.exe").is_none() && h.query_by_label("Open plan.pdf").is_none());
    h.get_by_label("CrewCraft does not open this kind of file itself.");
    assert_eq!(command(&mut h, "Open the file you saved last"), []);
    press(&mut h, "Show in folder, setup.exe");
    assert_eq!(h.state_mut().take_actions(), [Action::ShowSaved]);
}

#[test]
fn a_long_name_leaves_the_buttons_in_a_narrow_window() {
    let mut h = window([390.0, 760.0]);
    let name = format!("{}.pdf", "minutes of the meeting about the roof ".repeat(5));
    saved(&mut h, &name, true);
    for button in ["Open", "Show in folder,", "Close,"] {
        let place = h.get_by_label(&format!("{button} {name}")).rect();
        assert!(place.left() >= 0.0 && place.right() <= 390.0, "{button} {place}");
    }
}
