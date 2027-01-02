//! Adding another device from the dialog with one's own (T630): what is asked, where the keyboard is, and that the link is gone
//! with the dialog.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::devices::{AuthenticatorCode, OwnDevice};
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::Command;
use crewcraft_ui_model::administration::{Invited, NotInvited};
use egui::Key;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const WIDE: [f32; 2] = [1100.0, 800.0];
const PHONE: [f32; 2] = [360.0, 640.0];
const T0: u64 = 1_800_000_000_000;

fn device(number: u64, name: &str, this: bool, signed_in: bool) -> OwnDevice {
    OwnDevice { number, name: name.into(), this, signed_in, added_ms: T0, seen_ms: T0 + 86_400_000 }
}

fn mine() -> Vec<OwnDevice> {
    vec![device(3, "Laptop", true, true), device(5, "Phone", false, true), device(8, "Phone", false, false)]
}

fn settle(h: &mut Harness<'_, Window>) {
    h.run();
    h.run();
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    settle(h);
}

fn click(h: &mut Harness<'_, Window>, name: &str) {
    h.get_by_role_and_label(Role::Button, name).click();
    settle(h);
}

fn chat(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    apply(&mut h, Update::OwnDevicesOffered(true));
    apply(&mut h, Update::DeviceCodesOffered(true));
    apply(&mut h, Update::SignedIn { email: "ana@example.org".into(), rooms: vec!["plans".into()] });
    h
}

/// The commands about devices the window asked for since the last call.
fn asked(h: &mut Harness<'_, Window>) -> Vec<Command> {
    let commands =
        h.state_mut().take_actions().into_iter().filter_map(|action| if let Action::Room(command) = action { Some(command) } else { None });
    commands.filter(|command| matches!(command, Command::ListDevices | Command::InviteDevice { .. })).collect()
}

#[track_caller]
fn assert_focused(h: &Harness<'_, Window>, name: &str) {
    assert!(h.get_by_role_and_label(Role::Button, name).accesskit_node().is_focused(), "{name} has no focus");
}

/// With the dialog open and listing `mine`.
fn open(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = chat(size);
    if size == PHONE {
        click(&mut h, "Account");
    }
    click(&mut h, "Your devices");
    assert_eq!(asked(&mut h), [Command::ListDevices]);
    apply(&mut h, Update::OwnDevices(mine()));
    h
}

const LINK: &str = "crewcraft://enroll?server=chat.example.org:7443&code=made-up";
const PICTURE: &str = "The link as a picture for a camera";

fn link() -> Update {
    Update::DeviceInvited(Ok(Invited { link: LINK.into(), expires_ms: T0 + 90_000_000 }))
}

#[test]
fn a_link_for_another_device_comes_after_a_code_and_goes_with_the_dialog() {
    let mut h = open(WIDE);
    click(&mut h, "Add another device");
    assert_eq!(asked(&mut h), [Command::InviteDevice { code: None }]);
    apply(&mut h, Update::DeviceInvited(Err(NotInvited::CodeNeeded)));
    // With the keyboard alone: too little is not sent.
    let field = |h: &Harness<'_, Window>| h.get_by_role_and_label(Role::TextInput, "Authenticator code").accesskit_node().is_focused();
    assert!(field(&h));
    let typed = |h: &mut Harness<'_, Window>, text: &str| {
        h.get_by_role_and_label(Role::TextInput, "Authenticator code").type_text(text);
        settle(h);
        h.key_press(Key::Enter);
        settle(h);
        asked(h)
    };
    assert_eq!(typed(&mut h, "12345"), []);
    assert!(field(&h));
    let sent = [Command::InviteDevice { code: AuthenticatorCode::new("123456") }];
    assert_eq!(typed(&mut h, "6"), sent);
    assert!(!format!("{sent:?}").contains("123456"));
    apply(&mut h, Update::DeviceInvited(Err(NotInvited::CodeWrong)));
    assert!(field(&h) && h.query_by_label_contains("That code was not accepted").is_some());
    assert_eq!(typed(&mut h, "654321"), [Command::InviteDevice { code: AuthenticatorCode::new("654321") }]);

    assert!(!format!("{:?}", link()).contains("made-up"));
    apply(&mut h, link());
    assert!(h.query_by_role_and_label(Role::Image, PICTURE).is_some());
    assert_eq!(h.get_by_role_and_label(Role::MultilineTextInput, "Invitation link").value().as_deref(), Some(LINK));
    assert!(h.query_by_label_contains("ask you to sign in again").is_some());
    assert_focused(&h, "Copy the link");
    assert!(h.query_by_label("Laptop (this device)").is_none(), "the link has the dialog to itself");
    h.get_by_role_and_label(Role::Button, "Copy the link").click();
    h.step();
    let copied = h.output().platform_output.commands.iter().any(|command| matches!(command, egui::OutputCommand::CopyText(text) if text == LINK));
    assert!(copied);
    settle(&mut h);

    h.key_press(Key::Escape);
    settle(&mut h);
    click(&mut h, "Your devices");
    assert!(h.query_by_role_and_label(Role::Image, PICTURE).is_none() && h.query_by_label("Add another device").is_some());
    // An answer that comes when the dialog was closed meanwhile is not shown either.
    apply(&mut h, link());
    assert!(h.query_by_role_and_label(Role::Image, PICTURE).is_none());
}

#[test]
fn a_reason_is_said_and_a_server_without_the_feature_offers_nothing() {
    let mut h = open(WIDE);
    click(&mut h, "Add another device");
    apply(&mut h, Update::DeviceInvited(Err(NotInvited::Because("You have as many devices as you can have.".into()))));
    assert!(h.query_by_label("You have as many devices as you can have.").is_some() && h.query_by_label("Add another device").is_some());
    assert_focused(&h, "Done");
    apply(&mut h, Update::DeviceCodesOffered(false));
    assert!(h.query_by_label("Add another device").is_none() && h.query_by_label("Laptop (this device)").is_some());
}
