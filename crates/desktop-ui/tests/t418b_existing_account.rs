//! T418b: enrolling another device of someone who has an account: the window asks for a code of the authenticator they
//! have, by keyboard, and offers no new authenticator entry. Driven headless through egui's accessibility tree.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_desktop_ui::{Action, Screen, Update, Window, fonts};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

#[test]
fn the_window_asks_for_a_code_of_the_authenticator_they_have() {
    let mut h = Harness::builder()
        .with_size([900.0, 600.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    // An enrollment that was begun as a new person's leaves nothing of its entry behind.
    h.state_mut().apply(Update::AuthenticatorSetup { otpauth_uri: "otpauth://totp/CrewCraft:a?secret=GEZDGNBV".into() });
    h.run();
    assert!(h.query_by_label("Authenticator entry").is_some());
    h.state_mut().apply(Update::ExistingAccount);
    h.run();
    assert_eq!(h.state().screen(), Screen::Authenticator);
    assert!(h.query_by_label("Confirm that it is you").is_some());
    assert!(h.query_by_label("Authenticator entry").is_none() && h.query_by_label("Copy entry").is_none());

    h.get_by_label("Authenticator code").focus();
    h.run();
    h.get_by_label("Authenticator code").type_text("123456");
    h.run();
    h.key_press(egui::Key::Enter);
    h.run();
    let actions = h.state_mut().take_actions();
    let [Action::ConfirmAuthenticator { code }] = actions.as_slice() else { panic!("unexpected {actions:?}") };
    assert_eq!(code.as_str(), "123456");
}
