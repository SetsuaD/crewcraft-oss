//! T524: on a phone every box and button of the enrollment and sign-in forms is large enough for a finger, and none lies
//! over another.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_desktop_ui::{TOUCH_TARGET, Update, Window, fonts};
use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const PHONE: [f32; 2] = [360.0, 720.0];

fn window(size: [f32; 2], updates: Vec<Update>) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    updates.into_iter().for_each(|update| h.state_mut().apply(update));
    h.run();
    h
}

/// The boxes and buttons, from the top down: what each is called and where it is.
fn controls(h: &Harness<'_, Window>) -> Vec<(String, egui::Rect)> {
    let is_control = |role| [Role::Button, Role::TextInput, Role::PasswordInput].contains(&role);
    let nodes = h.query_all_by(|node| is_control(node.role()));
    let mut found: Vec<_> = nodes.map(|node| (node.accesskit_node().label().unwrap_or_default(), node.rect())).collect();
    found.sort_by(|one, other| one.1.top().total_cmp(&other.1.top()));
    found
}

fn enrolled() -> Update {
    Update::Enrolled { server: "chat.example.org".to_owned() }
}

/// Every form there is before the chat, and how many boxes and buttons it has at least.
fn forms() -> Vec<(&'static str, Vec<Update>, usize)> {
    let setup = || Update::AuthenticatorSetup { otpauth_uri: "otpauth://totp/synthetic".to_owned() };
    vec![
        ("enroll", vec![Update::NeedsEnrollment], 4),
        ("enroll again", vec![enrolled(), Update::NeedsEnrollment], 5),
        ("authenticator", vec![setup()], 4),
        ("known person", vec![Update::ExistingAccount], 2),
        ("sign in", vec![enrolled()], 6),
        ("sign in through the organization", vec![Update::OrganizationSignIn(true), enrolled()], 4),
    ]
}

#[test]
fn a_finger_meets_every_box_and_button() {
    for (form, updates, least) in forms() {
        let h = window(PHONE, updates);
        let controls = controls(&h);
        assert!(controls.len() >= least, "{form}: {controls:?}");
        for (label, place) in &controls {
            assert!(place.height() >= TOUCH_TARGET && place.width() >= TOUCH_TARGET, "{form}: {label} {place:?}");
            assert!(place.left() >= 0.0 && place.right() <= PHONE[0], "{form}: {label} {place:?}");
        }
        for pair in controls.windows(2) {
            assert!(pair[0].1.bottom() <= pair[1].1.top(), "{form}: {pair:?}");
        }
    }
}

#[test]
fn a_computer_keeps_the_compact_form_and_its_boxes_are_equally_wide() {
    let h = window([960.0, 640.0], vec![enrolled()]);
    let button = h.get_by_label("Use a new invitation link").rect();
    assert!(button.height() < TOUCH_TARGET);
    let [email, password] = ["Email", "Password"].map(|label| h.get_by_label(label).rect());
    assert_eq!((email.left(), email.right()), (password.left(), password.right()));
}
