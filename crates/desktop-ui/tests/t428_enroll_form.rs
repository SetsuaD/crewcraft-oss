//! T428: after an enrollment the sign-in form holds the address the device was enrolled for, and the enrollment screen
//! asks for a password only where one is needed.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_desktop_ui::{Update, Window, fonts};
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::invitation::PREFIX;
use crewcraft_enroll::server_trust::RootFingerprint;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

fn harness() -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([390.0, 844.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.run();
    h
}

fn enrolled_for(h: &mut Harness<'_, Window>, person: &str) {
    h.state_mut().apply(Update::NeedsEnrollment);
    h.state_mut().apply(Update::LastEmail(person.to_owned()));
    h.state_mut().apply(Update::Enrolled { server: "chat.example.org".to_owned() });
    h.run();
}

fn email(h: &Harness<'_, Window>) -> Option<String> {
    h.get_by_label("Email").value()
}

#[test]
fn the_sign_in_form_holds_the_address_the_device_was_enrolled_for() {
    let mut h = harness();
    enrolled_for(&mut h, "ana@example.org");
    assert_eq!(email(&h).as_deref(), Some("ana@example.org"));
    enrolled_for(&mut h, "bo@example.org");
    assert_eq!(email(&h).as_deref(), Some("bo@example.org"), "the device is another person's now");
    h.state_mut().apply(Update::LastEmail("ana@example.org".to_owned()));
    h.run();
    assert_eq!(email(&h).as_deref(), Some("bo@example.org"), "what is in the form stays");
}

#[test]
fn an_organizations_link_speaks_of_no_password_to_choose() {
    let mut h = harness();
    let (code, root) = (EnrollmentCode::from_bytes([7; 20]).to_display(), RootFingerprint::from_der(b"synthetic root certificate bytes"));
    h.get_by_label_contains("choose a password");
    h.get_by_label("Invitation link").focus();
    h.run();
    h.get_by_label("Invitation link").type_text(&format!("{PREFIX}server=chat.example.org:7443&code={code}&root_sha256={root}&signin=org"));
    h.run();
    assert!(h.query_by_label_contains("choose a password").is_none());
    h.get_by_label("Enroll with your organization");
}
