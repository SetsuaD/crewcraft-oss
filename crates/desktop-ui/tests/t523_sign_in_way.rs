//! T523: who signs in through their organization is asked for the email address only, and can still use a password.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ORGANIZATION: &str = "Sign in with your organization";
const PASSWORD_INSTEAD: &str = "Use a password instead";
const NEW_LINK: &str = "Use a new invitation link";
const ANA: &str = "ana@example.org";

/// The form as it is after a start of the app, for someone who last signed in that way.
fn form(by_organization: bool) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([390.0, 760.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let way = by_organization.then_some(Update::OrganizationSignIn(true));
    let start = [Update::Enrolled { server: "chat.example.org".to_owned() }, Update::LastEmail(ANA.to_owned())];
    way.into_iter().chain(start).for_each(|update| h.state_mut().apply(update));
    h.run();
    h
}

fn asks_for_password(h: &Harness<'_, Window>) -> bool {
    let shown = ["Password", "Authenticator code", "Sign in"].map(|label| h.query_by_label(label).is_some());
    assert!(shown.iter().all(|one| *one == shown[0]), "{shown:?}");
    shown[0]
}

fn press(h: &mut Harness<'_, Window>, label: &str) {
    h.get_by_label(label).click();
    h.run();
}

fn by_organization() -> Vec<Action> {
    vec![Action::SignInExternal { email: ANA.to_owned() }]
}

#[test]
fn only_the_address_is_asked_for() {
    let mut h = form(true);
    assert!(!asks_for_password(&h));
    press(&mut h, ORGANIZATION);
    assert_eq!(h.state_mut().take_actions(), by_organization());
    h.state_mut().apply(Update::WaitingForBrowser);
    h.run();
    assert!(!asks_for_password(&h) && h.query_by_label(PASSWORD_INSTEAD).is_none());
    h.get_by_label("Cancel");

    // Enter in the address does what the one button does.
    let mut h = form(true);
    h.get_by_label("Email").focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state_mut().take_actions(), by_organization());

    // Everybody else sees both ways, as before.
    let h = form(false);
    assert!(asks_for_password(&h) && h.query_by_label(PASSWORD_INSTEAD).is_none());
    h.get_by_label(ORGANIZATION);
}

#[test]
fn a_password_can_be_used_instead() {
    let mut h = form(true);
    h.get_by_label(PASSWORD_INSTEAD).focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(asks_for_password(&h) && h.query_by_label(PASSWORD_INSTEAD).is_none());
    assert!(h.get_by_label("Password").is_focused(), "the button that had the focus is gone");
    h.get_by_label(ORGANIZATION);

    // Only this once: after another screen the form is short again.
    press(&mut h, NEW_LINK);
    press(&mut h, "Back to sign-in");
    assert!(!asks_for_password(&h));

    // Who got in with a password is asked for it from then on.
    h.state_mut().apply(Update::OrganizationSignIn(false));
    h.run();
    assert!(asks_for_password(&h));
}

#[test]
fn the_form_stays_short_after_signing_out() {
    let mut h = form(true);
    h.state_mut().apply(Update::SignedIn { email: ANA.to_owned(), rooms: Vec::new() });
    h.run();
    h.state_mut().apply(Update::SignedOut);
    h.state_mut().apply(Update::Failed("The connection was lost. Sign in again.".to_owned()));
    h.run();
    assert!(!asks_for_password(&h));
    h.get_by_label("The connection was lost. Sign in again.");
}
