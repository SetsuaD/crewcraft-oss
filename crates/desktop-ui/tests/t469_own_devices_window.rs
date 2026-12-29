//! The dialog with the person's own devices (T469): what it lists, asking before one is removed, and where the keyboard is.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::devices::{EndDevice, OwnDevice};
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::accesskit::Role;
use egui::{Key, Modifiers};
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
    apply(&mut h, Update::SignedIn { email: "ana@example.org".into(), rooms: vec!["plans".into()] });
    h
}

/// The commands about devices the window asked for since the last call.
fn asked(h: &mut Harness<'_, Window>) -> Vec<Command> {
    let commands =
        h.state_mut().take_actions().into_iter().filter_map(|action| if let Action::Room(command) = action { Some(command) } else { None });
    commands.filter(|command| matches!(command, Command::ListDevices | Command::EndDevice { .. })).collect()
}

fn end(end: EndDevice) -> Vec<Command> {
    vec![Command::EndDevice { end }]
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

#[test]
fn a_device_is_signed_out_and_the_dialog_says_so_when_it_is() {
    let mut h = open(WIDE);
    assert!(h.query_by_label("Laptop (this device)").is_some());
    let rect = |name| h.get_by_role_and_label(Role::Button, name).rect();
    assert!(rect("Done").top() > rect("Sign out all other devices").bottom(), "the whole list is in view at once");
    assert!(h.query_by_label("Sign out: Laptop, device 3").is_none() && h.query_by_label("Remove: Laptop, device 3").is_none());
    assert!(h.query_by_label("Sign out: Phone, device 8").is_none(), "it is signed out");
    click(&mut h, "Sign out: Phone, device 5");
    assert_eq!(asked(&mut h), end(EndDevice::SignOut(5)));
    // One at a time, and nothing is said before the server did it.
    click(&mut h, "Sign out all other devices");
    assert_eq!(asked(&mut h), []);
    assert!(h.query_by_label("Phone is signed out.").is_none());
    apply(&mut h, Update::OwnDevices(vec![device(3, "Laptop", true, true), device(5, "Phone", false, false)]));
    assert!(h.query_by_label("Phone is signed out.").is_some());
    assert_focused(&h, "Done");
    assert!(h.query_by_label("Sign out all other devices").is_none(), "none is signed in");

    apply(&mut h, Update::OwnDevices(mine()));
    click(&mut h, "Sign out all other devices");
    assert_eq!(asked(&mut h), end(EndDevice::SignOutOthers));
    apply(&mut h, Update::OwnDevicesFailed("It was not done.".into()));
    apply(&mut h, Update::OwnDevices(mine()));
    assert!(h.query_by_label("It was not done.").is_some(), "the list that follows does not claim that it was");
}

#[test]
fn a_device_is_removed_only_after_a_question_that_the_keyboard_can_answer() {
    let mut h = open(WIDE);
    click(&mut h, "Remove: Phone, device 8");
    assert_eq!(asked(&mut h), []);
    assert_focused(&h, "Remove: Phone, device 8");
    assert!(h.query_by_label_contains("you need a new invitation").is_some());
    h.key_press(Key::Escape);
    settle(&mut h);
    assert!(h.query_by_label("Keep: Phone, device 8").is_none(), "the question is gone, the dialog is not");
    assert_focused(&h, "Remove: Phone, device 8");
    h.key_press(Key::Enter);
    settle(&mut h);
    h.key_press(Key::Enter);
    settle(&mut h);
    assert_eq!(asked(&mut h), end(EndDevice::Remove(8)));

    h.key_press(Key::Escape);
    settle(&mut h);
    assert!(h.query_by_label("Laptop (this device)").is_none());
    assert_focused(&h, "Your devices");
}

#[test]
fn a_phone_has_it_in_the_account_pane_with_controls_a_finger_can_hit() {
    let h = open(PHONE);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, PHONE.into());
    for name in ["Sign out: Phone, device 5", "Remove: Phone, device 5", "Remove: Phone, device 8", "Done"] {
        let rect = h.get_by_role_and_label(Role::Button, name).rect();
        assert!(rect.height() >= 44.0 && screen.x_range().contains(rect.left()) && screen.x_range().contains(rect.right()), "{name} {rect:?}");
    }
    assert!(screen.contains_rect(h.get_by_role_and_label(Role::Button, "Done").rect()));
}

#[test]
fn it_is_found_by_its_name_and_not_offered_by_a_server_without_it() {
    let mut h = chat(WIDE);
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::K);
    settle(&mut h);
    h.get_by_label("Room, person or command").type_text("your devices");
    settle(&mut h);
    h.key_press(Key::Enter);
    settle(&mut h);
    assert_eq!(asked(&mut h), [Command::ListDevices]);
    // A list that cannot be read is not shown as "no devices".
    apply(&mut h, Update::OwnDevicesFailed("The app is not connected.".into()));
    assert!(h.query_by_label("The app is not connected.").is_some() && h.query_by_label("The list could not be read.").is_some());

    let mut h = chat(WIDE);
    apply(&mut h, Update::OwnDevicesOffered(false));
    assert!(h.query_by_label("Your devices").is_none());
}
