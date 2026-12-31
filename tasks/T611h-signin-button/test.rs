//! T611h: the sign-in screen's "Sign in with your organization" button, the wait for the browser and its Cancel,
//! driven headless through egui's accessibility tree.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_desktop_ui::{Action, Screen, Update, Window, fonts};
use egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const BUTTON: &str = "Sign in with your organization";
const WAITING: &str = "Finish signing in on the page that opened in your browser.";

fn sign_in_screen() -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([900.0, 600.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::Enrolled { server: "chat.example.org".to_owned() });
    h.run();
    assert_eq!(h.state().screen(), Screen::SignIn);
    h
}

fn type_into(h: &mut Harness<'_, Window>, label: &str, text: &str) {
    h.get_by_label(label).click();
    h.run();
    h.get_by_label(label).type_text(text);
    h.run();
}

#[test]
fn the_button_needs_only_the_email_and_sends_one_action() {
    let mut h = sign_in_screen();
    h.get_by_label(BUTTON).click();
    h.run();
    assert!(h.state_mut().take_actions().is_empty(), "no email, no sign-in");

    type_into(&mut h, "Email", "  ana@example.org ");
    h.get_by_label(BUTTON).click();
    h.run();
    assert_eq!(h.state_mut().take_actions(), vec![Action::SignInExternal { email: "ana@example.org".to_owned() }]);
    // While the sign-in runs, neither button starts another.
    h.get_by_label(BUTTON).click();
    h.get_by_label("Sign in").click();
    h.run();
    assert!(h.state_mut().take_actions().is_empty());
    assert_eq!(format!("{:?}", Action::SignInExternal { email: "ana@example.org".to_owned() }), "SignInExternal { email: \"ana@example.org\" }");
}

#[test]
fn waiting_for_the_browser_offers_cancel_until_the_app_answers() {
    let mut h = sign_in_screen();
    type_into(&mut h, "Email", "ana@example.org");
    h.get_by_label(BUTTON).click();
    h.run();
    h.state_mut().take_actions();

    h.state_mut().apply(Update::WaitingForBrowser);
    h.run();
    assert!(h.state().waiting_for_browser());
    h.get_by_label(WAITING);
    assert!(h.query_by_label(BUTTON).is_none());
    h.get_by_label("Cancel").click();
    h.run();
    assert_eq!(h.state_mut().take_actions(), vec![Action::CancelSignIn]);

    // The app's answer (here the cancel) ends the wait and gives the button back.
    h.state_mut().apply(Update::Failed("Sign-in cancelled.".to_owned()));
    h.run();
    assert!(!h.state().waiting_for_browser());
    assert!(h.query_by_label(WAITING).is_none());
    h.get_by_label("Sign-in cancelled.");
    h.get_by_label(BUTTON).click();
    h.run();
    assert_eq!(h.state_mut().take_actions(), vec![Action::SignInExternal { email: "ana@example.org".to_owned() }]);
}

#[test]
fn a_stray_waiting_update_changes_nothing() {
    let mut h = sign_in_screen();
    h.state_mut().apply(Update::WaitingForBrowser);
    h.run();
    assert!(!h.state().waiting_for_browser(), "no sign-in is in progress");
    h.get_by_label(BUTTON);
    assert!(h.query_by_label("Cancel").is_none());
    assert_eq!(format!("{:?}", Update::WaitingForBrowser), "WaitingForBrowser");
}

#[test]
fn it_works_by_keyboard_and_the_keyboard_is_never_lost() {
    for size in [[900.0, 600.0], [390.0, 844.0]] {
        let mut h = sign_in_screen();
        h.set_size(size.into());
        h.run();
        h.get_by_label("Email").focus();
        h.run();
        h.get_by_label("Email").type_text("ana@example.org");
        h.run();
        tab_to(&mut h, BUTTON);
        h.key_press(Key::Enter);
        h.run();
        assert_eq!(h.state_mut().take_actions(), [Action::SignInExternal { email: "ana@example.org".to_owned() }]);
        h.state_mut().apply(Update::WaitingForBrowser);
        h.run();
        assert!(h.get_by_label("Cancel").is_focused(), "{size:?}");
        h.key_press(Key::Enter);
        h.run();
        assert_eq!(h.state_mut().take_actions(), [Action::CancelSignIn]);
        h.state_mut().apply(Update::Failed("Sign-in cancelled.".to_owned()));
        h.run();
        assert!(h.get_by_label(BUTTON).is_focused(), "{size:?}");
    }
}

fn tab_to(h: &mut Harness<'_, Window>, label: &str) {
    for _ in 0..10 {
        h.key_press(Key::Tab);
        h.run();
        if h.get_by_label(label).is_focused() {
            return;
        }
    }
    panic!("Tab does not reach {label}");
}

/// A wrong password or code empties both boxes, so the next try starts at the password. A phone's keyboard stays down: it
/// would cover what went wrong.
#[test]
fn after_a_failed_try_the_person_types_on_and_a_phone_keeps_its_keyboard_down() {
    for (size, at_once) in [([900.0, 600.0], true), ([390.0, 844.0], false)] {
        let mut h = sign_in_screen();
        h.set_size(size.into());
        h.run();
        type_into(&mut h, "Email", "ana@example.org");
        for (elsewhere, focused) in [(false, at_once), (true, false)] {
            type_into(&mut h, "Password", "wrong");
            type_into(&mut h, "Authenticator code", "123456");
            h.key_press(Key::Enter);
            h.run();
            assert_eq!(h.state_mut().take_actions().len(), 1);
            if elsewhere {
                h.get_by_label("Email").focus();
                h.run();
            }
            h.state_mut().apply(Update::Failed("That did not work.".to_owned()));
            h.run();
            h.get_by_label("That did not work.");
            assert_eq!(h.get_by_label("Password").is_focused(), focused, "{size:?} {elsewhere}");
        }
    }
}
