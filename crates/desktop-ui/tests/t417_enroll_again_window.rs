//! T417: a device that is enrolled already can enroll again. The sign-in screen has a button that leads to the enrollment
//! form, and the form has a way back. Driven headless through egui's accessibility tree.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_desktop_ui::{Action, Screen, Update, Window, fonts};
use egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use zeroize::Zeroizing;

const AGAIN: &str = "Use a new invitation link";
const BACK: &str = "Back to sign-in";

fn window() -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([390.0, 800.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.run();
    h
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    h.run();
}

fn enrolled() -> Update {
    Update::Enrolled { server: "chat.example.org:7443".into() }
}

fn invitation(text: &str) -> Update {
    Update::InvitationLink(Zeroizing::new(text.to_owned()))
}

/// Move the keyboard to the control called `label` with Tab alone, and press it.
fn press(h: &mut Harness<'_, Window>, label: &str) {
    for _ in 0..12 {
        h.key_press(Key::Tab);
        h.run();
        if h.get_by_label(label).accesskit_node().is_focused() {
            h.key_press(Key::Enter);
            h.run();
            return;
        }
    }
    panic!("the keyboard does not reach {label}");
}

/// Press Enroll with your organization, and return the links the window asked to enroll with.
fn enroll(h: &mut Harness<'_, Window>) -> Vec<String> {
    h.get_by_label("Enroll with your organization").click();
    h.run();
    let links = h.state_mut().take_actions().into_iter().filter_map(|action| match action {
        Action::EnrollExternal { link } => Some(link.to_string()),
        _ => None,
    });
    links.collect()
}

#[test]
fn an_enrolled_device_gets_to_the_enrollment_form_and_back_by_keyboard() {
    let mut h = window();
    assert!(h.query_by_label(BACK).is_none(), "a device that was never enrolled has nothing to go back to");
    apply(&mut h, enrolled());
    press(&mut h, AGAIN);
    assert_eq!(h.state().screen(), Screen::Enroll);

    // What was typed there does not wait for the next time.
    h.get_by_label("Invitation link").click();
    h.run();
    h.get_by_label("Invitation link").type_text("half a link");
    h.run();
    press(&mut h, BACK);
    assert_eq!(h.state().screen(), Screen::SignIn);
    press(&mut h, AGAIN);
    assert!(h.state_mut().take_actions().is_empty(), "looking asks for nothing");
    assert!(enroll(&mut h).is_empty(), "the link field is empty again");
}

#[test]
fn a_link_is_taken_once_the_person_is_at_the_form_and_a_sign_in_is_not_interrupted() {
    let mut h = window();
    apply(&mut h, enrolled());
    // A web page can open a link at any time: at the sign-in screen it changes nothing.
    apply(&mut h, invitation("a link nobody asked for"));
    assert_eq!(h.state().screen(), Screen::SignIn);
    h.get_by_label(AGAIN).click();
    h.run();
    assert!(enroll(&mut h).is_empty(), "that link was not kept");
    apply(&mut h, invitation("the new link"));
    assert_eq!(enroll(&mut h), ["the new link"]);

    // The enrollment failed: the form is still there, and so is the way back.
    apply(&mut h, Update::NeedsEnrollment);
    apply(&mut h, Update::Failed("That invitation was used already.".into()));
    h.get_by_label(BACK).click();
    h.run();

    // During a sign-in the button does nothing.
    h.get_by_label("Email").click();
    h.run();
    h.get_by_label("Email").type_text("ana@example.org");
    h.run();
    h.get_by_label("Sign in with your organization").click();
    h.run();
    h.get_by_label(AGAIN).click();
    h.run();
    assert_eq!(h.state().screen(), Screen::SignIn);
}
