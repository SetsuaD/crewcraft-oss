//! T490: what the tray and the app's icon ask of the window: how many messages wait, whether the sounds are muted, and
//! the version to update to. Driven headless through egui's accessibility tree. The icon and the menu themselves are
//! tested in `apps/crewcraft/src/badge.rs` and `tray.rs`, the file and the command in
//! `apps/crewcraft/tests/t490_mute_sounds.rs`.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::{OpenCall, RoomSettings};
use crewcraft_desktop_ui::{Action, NewerApp, Notification, Update, Window, fonts};
use crewcraft_ui_model::DeviceChoice;
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";

fn chat(sounds: bool) -> Harness<'static, Window> {
    let mut window = Window::new();
    if sounds {
        window.set_sound_choice(DeviceChoice::default());
    }
    let mut h = Harness::builder()
        .with_size([1100.0, 700.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), window);
    apply(&mut h, Update::SignedIn { email: ANA.into(), rooms: vec!["general".into(), "plans".into(), "yard".into()] });
    h.state_mut().take_actions();
    h
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    h.run_steps(4);
}

fn rings(h: &mut Harness<'_, Window>, call: u64) {
    let open = OpenCall { call, video: false, started_by: BO.into(), started_ms: 0, participants: vec![BO.into()] };
    apply(h, Update::Calls { room: "plans".into(), open: Some(open), lines: Vec::new() });
    apply(h, Update::Ring { room: "plans".into(), call });
}

#[test]
fn what_waits_is_counted_without_muted_and_hidden_rooms() {
    let mut h = chat(true);
    assert_eq!(h.state().unread(), 0);
    for (room, unread) in [("plans", 3), ("yard", 40)] {
        apply(&mut h, Update::ReadState { room: room.into(), unread });
    }
    assert_eq!(h.state().unread(), 43);
    apply(&mut h, Update::RoomSettings { room: "yard".into(), settings: RoomSettings { muted: true, ..RoomSettings::default() } });
    assert_eq!(h.state().unread(), 3);
    apply(&mut h, Update::RoomSettings { room: "plans".into(), settings: RoomSettings { hidden: true, ..RoomSettings::default() } });
    assert_eq!(h.state().unread(), 0);
    apply(&mut h, Update::RoomSettings { room: "plans".into(), settings: RoomSettings::default() });
    apply(&mut h, Update::SignedOut);
    assert_eq!(h.state().unread(), 0, "nothing is said of the rooms of someone who signed out");
}

#[test]
fn muted_sounds_leave_the_call_its_bar_and_its_notification() {
    let mut h = chat(true);
    let muted = DeviceChoice { silent: true, ..DeviceChoice::default() };
    // As the tray does it.
    h.state_mut().toggle_sounds();
    h.run_steps(3);
    assert_eq!(h.state_mut().take_actions(), [Action::UseSoundDevices(muted)]);
    assert_eq!(h.state().sounds_muted(), Some(true));
    assert!(h.query_by_label("The sounds of CrewCraft are off.").is_some());
    rings(&mut h, 7);
    assert_eq!((h.query_by_label("Not now").is_some(), h.state().ringing()), (true, None));
    assert!(matches!(&h.state_mut().take_notifications()[..], [Notification::Show { room, .. }] if room == "plans"));

    // By keyboard: Ctrl+K, and the dialog, where the tone cannot be chosen meanwhile.
    let command = |h: &mut Harness<'_, Window>, words: &str| {
        h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::K);
        h.run_steps(4);
        h.event(egui::Event::Text(words.into()));
        h.run_steps(4);
        h.key_press(Key::Enter);
        h.run_steps(6);
    };
    command(&mut h, "speaker for calls");
    let disabled = |h: &Harness<'_, Window>| h.get_by_label("Play a tone when someone calls").accesskit_node().is_disabled();
    assert!(disabled(&h));
    h.get_by_label("Mute all sounds, except in a call").click();
    h.run_steps(4);
    assert!(!disabled(&h));
    assert_eq!((h.state().sounds_muted(), h.state().ringing()), (Some(false), Some(7)));
    h.key_press(Key::Escape);
    h.run_steps(4);
    command(&mut h, "mute sounds");
    assert_eq!((h.state().sounds_muted(), h.state().ringing()), (Some(true), None));
}

#[test]
fn an_app_without_sounds_of_its_own_offers_no_mute() {
    let mut h = chat(false);
    h.state_mut().toggle_sounds();
    h.run_steps(3);
    assert_eq!(h.state().sounds_muted(), None);
    assert!(h.state_mut().take_actions().is_empty());
}

#[test]
fn the_newer_version_is_named_and_its_page_opened() {
    let mut h = chat(true);
    assert_eq!(h.state().newer_version(), None);
    h.state_mut().update_app();
    assert!(h.state_mut().take_actions().is_empty());
    let newer = |link: &str| {
        Update::AppVersion(Some(NewerApp { current: "2026.12.1".into(), newest: "2027.1.1".into(), required: false, link: link.into() }))
    };
    apply(&mut h, newer(""));
    assert_eq!(h.state().newer_version(), Some("2027.1.1"));
    h.state_mut().update_app();
    assert!(h.state_mut().take_actions().is_empty(), "the server names no page: the window says whom to ask");
    apply(&mut h, newer("https://example.org/get"));
    h.state_mut().update_app();
    assert_eq!(h.state_mut().take_actions(), [Action::GetApp { link: "https://example.org/get".into() }]);
}
